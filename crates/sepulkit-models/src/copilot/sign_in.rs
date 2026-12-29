//! Sepulkit's own sign-in.
//!
//! It's a folder that the runtime takes for the one of the user's Copilot programs. The token is
//! in the computer's keyring, or in the folder if there's no keyring.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use async_trait::async_trait;
use sepulkit_core::model::{ModelError, ModelErrorKind};
use tokio::{fs, sync::MutexGuard, task::spawn_blocking};

use super::{
    Account, Shared, SignInSource,
    folders::{create_private, remove, rename},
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

/// Starts the names of all folders except for the one in use.
const LEFTOVER: &str = "home-";

impl Shared {
    /// The folder with the sign-in. It exists only if there is one.
    pub fn own_home(&self) -> PathBuf {
        self.options.folder.join("home")
    }

    /// Where a new sign-in is made. It becomes [`Shared::own_home`] when it's complete.
    fn new_home(&self) -> PathBuf {
        self.options.folder.join("home-new")
    }

    /// Where the previous sign-in is while it's being replaced.
    fn old_home(&self) -> PathBuf {
        self.options.folder.join("home-old")
    }

    /// Where a sign-in is while it's being removed.
    fn former_home(&self) -> PathBuf {
        self.options.folder.join("home-former")
    }

    /// Finishes what was interrupted if Sepulkit was killed.
    pub async fn recover_home(&self) -> Result<(), ModelError> {
        let former = self.former_home();
        if let Err(reason) = self.forget(&former).await {
            tracing::warn!(%reason, "can't remove the former sign-in yet");
            self.set_aside(&former).await?;
        }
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
        if let Some(reason) = self.clean_up().await? {
            tracing::warn!(%reason, "the token of an earlier sign-in is still there");
        }

        let new = self.new_home();
        change({
            let new = new.clone();
            move || create_private(&new)
        })
        .await?;
        let mut runtime = match self.start(Home::Own(&new)).await {
            Ok(runtime) => runtime,
            Err(reason) => {
                change(move || remove(&new)).await?;
                return Err(reason);
            }
        };
        let result = authenticate(&mut runtime, user, &new, self.options.patience).await;
        runtime.stop().await;
        let account = match result {
            Ok(account) => account,
            Err(failure) => {
                // The runtime may have saved the token before something went wrong.
                if let Err(reason) = self.forget(&new).await {
                    tracing::warn!(%reason, "can't remove a failed sign-in yet");
                }
                return Err(failure);
            }
        };
        self.replace_own_home().await?;
        Ok(Account {
            login: account.login,
            host: account.host,
            source: SignInSource::Sepulkit,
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

    pub async fn sign_out(&self) -> Result<bool, ModelError> {
        let _signing = self.begin()?;
        // In this order, because an old sign-in may be on its way back.
        if self.leftovers().await?.is_empty() && !exists(&self.own_home()).await {
            return Ok(false);
        }
        let _busy = self.busy.lock().await;
        self.recover_home().await?;
        self.keep(None);
        let left = self.clean_up().await?;
        let own = self.own_home();
        if exists(&own).await {
            // Out of the way in one step, so that nobody uses half a sign-in if Sepulkit is killed.
            let former = self.former_home();
            move_to(&own, &former).await?;
            if let Err(reason) = self.remove_token(&former).await {
                // The token is still there, so the user is still signed in.
                move_to(&former, &own).await?;
                return Err(reason);
            }
            change(move || remove(&former)).await?;
        }
        left.map_or(Ok(true), Err)
    }

    /// Removes what earlier attempts have left behind. If a token can't be removed yet, its
    /// folder stays for the next time, because nothing else knows about it. Then this returns the
    /// reason. Only a folder that's in the way is a failure.
    async fn clean_up(&self) -> Result<Option<ModelError>, ModelError> {
        let in_the_way = [self.new_home(), self.old_home(), self.former_home()];
        let (mut left, mut blocked) = (None, None);
        for home in self.leftovers().await? {
            let Err(reason) = self.forget(&home).await else {
                continue;
            };
            left = Some(reason);
            if in_the_way.contains(&home) {
                blocked = blocked.or(self.set_aside(&home).await.err());
            }
        }
        blocked.map_or(Ok(left), Err)
    }
    async fn leftovers(&self) -> Result<Vec<PathBuf>, ModelError> {
        let mut entries = match fs::read_dir(&self.options.folder).await {
            Err(reason) if reason.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries.map_err(disk)?,
        };
        let mut leftovers = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(disk)? {
            if entry.file_name().to_string_lossy().starts_with(LEFTOVER) {
                leftovers.push(entry.path());
            }
        }
        Ok(leftovers)
    }

    /// Gives a folder a name that nobody needs.
    async fn set_aside(&self, home: &Path) -> Result<(), ModelError> {
        let mut number = 1;
        loop {
            let aside = format!("{LEFTOVER}left-{number}");
            let aside = self.options.folder.join(aside);
            if !exists(&aside).await {
                return move_to(home, &aside).await;
            }
            number += 1;
        }
    }

    /// Removes a sign-in: first its token from the keyring, then its folder.
    async fn forget(&self, home: &Path) -> Result<(), ModelError> {
        if exists(home).await {
            self.remove_token(home).await?;
            let home = home.to_owned();
            change(move || remove(&home)).await?;
        }
        Ok(())
    }

    /// Removes the token of a sign-in from the keyring, if it's there.
    ///
    /// The runtime names the entries of the keyring only after the account. So the token stays if
    /// one of the user's other programs has the same account, or Sepulkit's current sign-in.
    async fn remove_token(&self, home: &Path) -> Result<(), ModelError> {
        if has_plain_text(home).await {
            return Ok(());
        }
        let mut accounts = self.accounts(Home::Own(home)).await?;
        if accounts.is_empty() {
            return Ok(());
        }
        let own = self.own_home();
        let mut others = vec![Home::User];
        if moved_home().is_some() {
            others.push(Home::Default);
        }
        if own != home && exists(&own).await && !has_plain_text(&own).await {
            others.push(Home::Own(&own));
        }
        for other in others {
            let others = self.accounts(other).await?;
            accounts.retain(|account| !others.iter().any(|other| other.is_same(account)));
        }
        if accounts.is_empty() {
            return Ok(());
        }
        let mut runtime = self.start(Home::Own(home)).await?;
        let mut result = Ok(());
        for account in &accounts {
            result = result.and(runtime.sign_out(account).await);
        }
        runtime.stop().await;
        result.map_err(|reason| {
            let message = format!("Can't remove the token from the keyring. {reason}");
            error(ModelErrorKind::Rejected, message)
        })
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

async fn has_plain_text(home: &Path) -> bool {
    exists(&home.join(PLAIN_TEXT)).await
}

async fn move_to(from: &Path, to: &Path) -> Result<(), ModelError> {
    let (from, to) = (from.to_owned(), to.to_owned());
    change(move || rename(&from, &to)).await
}

/// Changes something on disk without blocking.
async fn change(
    change: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> Result<(), ModelError> {
    spawn_blocking(change)
        .await
        .map_err(io::Error::other)
        .flatten()
        .map_err(disk)
}
fn disk(reason: io::Error) -> ModelError {
    error(
        ModelErrorKind::Rejected,
        format!("Can't change Sepulkit's Copilot sign-in on disk: {reason}"),
    )
}
