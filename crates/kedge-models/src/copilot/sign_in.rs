//! Kedge's own sign-in.
//!
//! It's a folder that the runtime takes for the one of the user's Copilot programs. The token is
//! in the computer's keyring, or in the folder if there's no keyring.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use async_trait::async_trait;
use kedge_core::model::{ModelError, ModelErrorKind};
use tokio::{fs, sync::MutexGuard, task::spawn_blocking};

use super::{
    Account, Shared, SignInSource,
    install::rename,
    runtime::{Home, Runtime, SavedAccount, SignInStep, moved_home, without_tokens},
};
use crate::error::{error, shorten};

/// What [`Copilot::sign_in`](super::Copilot::sign_in) needs from the user.
#[async_trait]
pub trait SignIn: Send {
    /// Shows the code. The user has to enter it, on this or any other device.
    async fn show(&mut self, code: DeviceCode);

    /// This computer has no keyring. Asks whether the token may be saved as plain text, in a file
    /// that only this user can read. If not, the sign-in fails.
    async fn allow_plain_text(&mut self) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceCode {
    /// The page where the code has to be entered.
    pub url: String,
    pub code: String,
    pub expires_in: Duration,
}

/// Lies in the folder if the token is there too, and not in a keyring.
const PLAIN_TEXT: &str = "token-is-plain-text";

impl Shared {
    /// The folder with the sign-in. It exists only if there is one.
    pub fn own_home(&self) -> PathBuf {
        self.options.folder.join("home")
    }

    /// Where a new sign-in is made. It becomes [`Shared::own_home`] when it's complete.
    fn new_home(&self) -> PathBuf {
        self.options.folder.join("home-new")
    }

    /// Where the previous sign-in is until its token is removed.
    fn old_home(&self) -> PathBuf {
        self.options.folder.join("home-old")
    }

    /// Puts the previous sign-in back if Kedge was killed while it was being replaced.
    pub async fn recover_home(&self) -> Result<(), ModelError> {
        let (own, old) = (self.own_home(), self.old_home());
        if !exists(&own).await && exists(&old).await {
            move_to(&old, &own).await?;
        }
        Ok(())
    }

    /// Only one can sign in or out at a time. The others don't wait, because it can take as long
    /// as the user needs.
    fn begin(&self) -> Result<MutexGuard<'_, ()>, ModelError> {
        self.signing.try_lock().map_err(|_| {
            error(
                ModelErrorKind::Rejected,
                "Somebody is already signing in or out.",
            )
        })
    }

    pub async fn sign_in(&self, user: &mut dyn SignIn) -> Result<Account, ModelError> {
        let _signing = self.begin()?;
        let busy = self.busy.lock().await;
        self.recover_home().await?;
        drop(busy);

        // What an interrupted attempt has left behind.
        for home in [self.new_home(), self.old_home()] {
            if let Err(reason) = self.forget(&home).await {
                tracing::warn!(%reason, "the token of an earlier sign-in stays in the keyring");
                remove(&home).await?;
            }
        }
        let new = self.new_home();
        create_private(&new).await?;
        let mut runtime = self.start(Home::Own(&new)).await?;
        let result = authenticate(&mut runtime, user, &new, self.options.patience).await;
        runtime.stop().await;
        let account = match result {
            Ok(account) => account,
            Err(reason) => {
                remove(&new).await?;
                return Err(reason);
            }
        };
        self.replace_own_home().await?;
        Ok(Account {
            login: account.login,
            host: account.host,
            source: SignInSource::Kedge,
        })
    }

    /// Puts the new sign-in in the place of the previous one, which stays if that fails.
    async fn replace_own_home(&self) -> Result<(), ModelError> {
        let (new, own, old) = (self.new_home(), self.own_home(), self.old_home());
        // Until now, others could go on with the previous sign-in.
        let _busy = self.busy.lock().await;
        self.keep(None);
        let had_one = exists(&own).await;
        if had_one {
            move_to(&own, &old).await?;
        }
        if let Err(reason) = move_to(&new, &own).await {
            if had_one {
                move_to(&old, &own).await?;
            }
            return Err(reason);
        }
        if let Err(reason) = self.forget(&old).await {
            tracing::warn!(%reason, "can't remove the previous sign-in yet");
        }
        Ok(())
    }

    pub async fn sign_out(&self) -> Result<(), ModelError> {
        let _signing = self.begin()?;
        let _busy = self.busy.lock().await;
        self.recover_home().await?;
        self.keep(None);
        // The one in use goes last. If something fails, the user is still signed in.
        for home in [self.new_home(), self.old_home(), self.own_home()] {
            self.forget(&home).await?;
        }
        Ok(())
    }

    /// Removes a sign-in: first its token from the keyring, then its folder.
    ///
    /// The runtime names the entries of the keyring only after the account. So the token stays if
    /// anyone else has the same account.
    async fn forget(&self, home: &Path) -> Result<(), ModelError> {
        if !exists(home).await {
            return Ok(());
        }
        let mut accounts = if exists(&home.join(PLAIN_TEXT)).await {
            Vec::new()
        } else {
            self.accounts(Home::Own(home)).await?
        };
        if !accounts.is_empty() {
            let own = self.own_home();
            let mut others = vec![Home::User];
            if moved_home().is_some() {
                others.push(Home::Default);
            }
            if own != home && exists(&own).await {
                others.push(Home::Own(&own));
            }
            for other in others {
                let others = self.accounts(other).await?;
                accounts.retain(|account| !others.iter().any(|other| other.is_same(account)));
            }
        }
        if !accounts.is_empty() {
            let mut runtime = self.start(Home::Own(home)).await?;
            let mut result = Ok(());
            for account in &accounts {
                result = result.and(runtime.sign_out(account).await);
            }
            runtime.stop().await;
            result.map_err(|reason| {
                let message = format!("Can't remove the token from the keyring. {reason}");
                error(ModelErrorKind::Rejected, message)
            })?;
        }
        remove(home).await
    }

    /// The accounts that are saved in a folder.
    async fn accounts(&self, home: Home<'_>) -> Result<Vec<SavedAccount>, ModelError> {
        let mut runtime = self.start(home).await?;
        let accounts = runtime.accounts().await;
        runtime.stop().await;
        accounts
    }
}

async fn authenticate(
    runtime: &mut Runtime,
    user: &mut dyn SignIn,
    home: &Path,
    patience: Duration,
) -> Result<SavedAccount, ModelError> {
    let flow = runtime.begin_sign_in().await?;
    let mut allow_plain_text = None;
    let mut limit = patience;
    loop {
        let step = runtime.sign_in_step(&flow, allow_plain_text.take(), limit);
        match step.await? {
            SignInStep::DeviceCode {
                user_code,
                verification_uri,
                expires_in,
            } => {
                let expires_in = Duration::from_secs(expires_in);
                limit = patience.saturating_add(expires_in);
                user.show(DeviceCode {
                    url: verification_uri,
                    code: user_code,
                    expires_in,
                })
                .await;
            }
            SignInStep::PlaintextConsentRequired => {
                let allowed = user.allow_plain_text().await;
                if allowed {
                    fs::write(home.join(PLAIN_TEXT), "").await.map_err(disk)?;
                }
                allow_plain_text = Some(allowed);
            }
            SignInStep::Completed { account } => return Ok(account),
            SignInStep::Failed { reason, message } => {
                // Without a network, only the message says so.
                let is_offline = reason == "github-verification-unavailable"
                    || message.contains("error sending request");
                return Err(if is_offline {
                    error(
                        ModelErrorKind::Connection,
                        "The sign-in failed, because GitHub can't be reached.",
                    )
                } else {
                    let message = shorten(&without_tokens(&message));
                    error(
                        ModelErrorKind::SignInNeeded,
                        format!("The sign-in failed: {message}"),
                    )
                });
            }
            SignInStep::OpenUrl {} => {
                return Err(error(
                    ModelErrorKind::Protocol,
                    "The Copilot runtime wants to open a browser instead of showing a code.",
                ));
            }
        }
    }
}

pub(super) async fn exists(path: &Path) -> bool {
    fs::try_exists(path).await.unwrap_or(false)
}

/// Creates a folder that only this user can open. On Windows, that's true for the whole profile.
async fn create_private(folder: &Path) -> Result<(), ModelError> {
    fs::create_dir_all(folder).await.map_err(disk)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let only_owner = std::fs::Permissions::from_mode(0o700);
        fs::set_permissions(folder, only_owner)
            .await
            .map_err(disk)?;
    }
    Ok(())
}

async fn move_to(from: &Path, to: &Path) -> Result<(), ModelError> {
    let (from, to) = (from.to_owned(), to.to_owned());
    spawn_blocking(move || rename(&from, &to))
        .await
        .map_err(io::Error::other)
        .flatten()
        .map_err(disk)
}

async fn remove(folder: &Path) -> Result<(), ModelError> {
    match fs::remove_dir_all(folder).await {
        Err(reason) if reason.kind() != io::ErrorKind::NotFound => Err(disk(reason)),
        _ => Ok(()),
    }
}

fn disk(reason: io::Error) -> ModelError {
    error(
        ModelErrorKind::Rejected,
        format!("Can't change Kedge's Copilot sign-in on disk: {reason}"),
    )
}
