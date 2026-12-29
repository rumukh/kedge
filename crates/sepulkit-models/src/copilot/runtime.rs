//! The official Copilot runtime, always in a process of its own.

use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use sepulkit_core::model::{ModelError, ModelErrorKind};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, ChildStderr, Command},
    task::JoinHandle,
    time::timeout,
};

use super::rpc::{Rpc, RpcError, Sent};
use crate::error::{error, shorten};

/// Variables that would replace the stored sign-in or change what the runtime does. Sepulkit may
/// well be started from a program that has them.
const NOT_INHERITED: [&str; 4] = ["COPILOT_", "GH_", "GITHUB_", "CAPI_"];

/// These only say where the user's Copilot programs keep their things.
const PLACES: [&str; 2] = ["COPILOT_HOME", "COPILOT_CACHE_HOME"];

/// Where the runtime finds the sign-in.
#[derive(Clone, Copy)]
pub(super) enum Home<'a> {
    /// Where the user's Copilot programs have theirs.
    User,
    /// Where they'd have it if the user hadn't [moved it](moved_home).
    Default,
    /// In a folder that belongs to Sepulkit.
    Own(&'a Path),
}

/// The folder of the user's Copilot programs, if it isn't in the usual place.
pub(super) fn moved_home() -> Option<OsString> {
    std::env::var_os(PLACES[0]).filter(|place| !place.is_empty())
}

/// The version of the protocol that this code speaks.
const PROTOCOL: u64 = 4;

pub(super) struct Runtime {
    child: Child,
    rpc: Rpc,
    session: Option<String>,
    /// Waits for the last line of its error output.
    last_words: Option<JoinHandle<String>>,
    patience: Duration,
    /// It has ended or doesn't answer any more.
    is_lost: bool,
}

/// Who's signed in, in the runtime's words.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AuthStatus {
    pub is_authenticated: bool,
    pub auth_type: Option<String>,
    pub host: Option<String>,
    pub login: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurrentAuth {
    #[serde(default)]
    auth_errors: Vec<String>,
}

/// An account that the runtime has saved.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedAccount {
    pub account_id: String,
    pub host: String,
    pub login: String,
    health: Option<String>,
}

impl SavedAccount {
    /// Then they also share the token in the keyring.
    pub fn is_same(&self, other: &Self) -> bool {
        self.account_id == other.account_id
    }
}

/// How to call a model. It has the user's token, so it can't be printed.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProviderEndpoint {
    pub r#type: String,
    pub wire_api: Option<String>,
    pub base_url: String,
    pub api_key: Option<String>,
    pub headers: HashMap<String, String>,
    pub session_token: Option<SessionToken>,
}

#[derive(Deserialize)]
pub(super) struct SessionToken {
    pub header: String,
    pub token: String,
}

/// What comes next while signing in.
#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub(super) enum SignInStep {
    DeviceCode {
        user_code: String,
        verification_uri: String,
        expires_in: u64,
    },
    PlaintextConsentRequired,
    Completed {
        account: SavedAccount,
    },
    Failed {
        reason: String,
        message: String,
    },
    OpenUrl {},
}

impl Runtime {
    pub async fn start(
        program: &Path,
        home: Home<'_>,
        patience: Duration,
    ) -> Result<Self, ModelError> {
        let mut child = command(program, home)
            .spawn()
            .map_err(|reason| broken(&format!("doesn't start: {reason}")))?;
        let (Some(input), Some(output), Some(errors)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(broken("has no input or output"));
        };
        let mut runtime = Self {
            child,
            rpc: Rpc::new(input, output),
            session: None,
            last_words: Some(tokio::spawn(last_line(errors))),
            patience,
            is_lost: false,
        };

        let hello: Value = runtime
            .call(
                "connect",
                json!({"clientInfo": {
                    "editorName": "sepulkit",
                    "editorVersion": env!("CARGO_PKG_VERSION"),
                }}),
            )
            .await?;
        if hello["protocolVersion"].as_u64() != Some(PROTOCOL) {
            return Err(error(
                ModelErrorKind::Protocol,
                "Sepulkit doesn't know this version of the Copilot runtime.",
            ));
        }
        tracing::debug!(version = %hello["version"], "the Copilot runtime has started");
        Ok(runtime)
    }

    /// Fails if nobody is signed in or if that can't be checked.
    pub async fn status(&mut self) -> Result<AuthStatus, ModelError> {
        let status: AuthStatus = self.call("auth.getStatus", json!({})).await?;
        if status.is_authenticated {
            return Ok(status);
        }
        let current: CurrentAuth = self.call("account.getCurrentAuth", json!({})).await?;
        let accounts = self.accounts().await?;
        let health: Vec<_> = accounts.iter().map(|it| it.health.as_deref()).collect();
        Err(why_nobody(&current.auth_errors, &health))
    }
    pub async fn accounts(&mut self) -> Result<Vec<SavedAccount>, ModelError> {
        self.call("account.list", json!({})).await
    }

    /// The model list as Copilot gives it.
    pub async fn models(&mut self) -> Result<Value, ModelError> {
        // The session takes a moment, and doesn't depend on the list.
        let models = self.send("models.list", json!({})).await?;
        self.open_session().await?;
        self.answer(models).await
    }

    /// Endpoints belong to a session, so there has to be one. Its files are never stored, see
    /// [`Rpc`].
    async fn open_session(&mut self) -> Result<(), ModelError> {
        let storage = json!({
            "initialCwd": "/",
            "sessionStatePath": "/sepulkit",
            "conventions": "posix",
        });
        let _: Value = self.call("sessionFs.setProvider", storage).await?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Created {
            session_id: String,
        }
        let created: Created = self
            .call(
                "session.create",
                json!({
                    "clientName": "sepulkit",
                    "workingDirectory": "/",
                    "availableTools": [],
                }),
            )
            .await?;
        self.session = Some(created.session_id);
        Ok(())
    }

    /// How to call each of these models, or why that's not possible. Has to come after
    /// [`Runtime::models`].
    pub async fn endpoints(
        &mut self,
        models: &[&str],
    ) -> Result<Vec<Result<ProviderEndpoint, ModelError>>, ModelError> {
        let mut sent = Vec::new();
        for model in models {
            let params = json!({"sessionId": self.session, "modelId": model});
            sent.push(self.send("session.provider.getEndpoint", params).await?);
        }
        let mut endpoints = Vec::new();
        for sent in sent {
            match self.answer(sent).await {
                Err(reason) if self.is_lost => return Err(reason),
                endpoint => endpoints.push(endpoint),
            }
        }
        Ok(endpoints)
    }

    /// Starts signing in with a code that the user enters on any device.
    pub async fn begin_sign_in(&mut self) -> Result<String, ModelError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Flow {
            flow_id: String,
        }
        let params = json!({"kind": "gitHub", "method": "device-code"});
        let flow: Flow = self.call("account.authenticate.begin", params).await?;
        Ok(flow.flow_id)
    }

    /// Waits for the next step of signing in. That can take as long as the user needs for the
    /// code.
    pub async fn sign_in_step(
        &mut self,
        flow: &str,
        allow_plain_text: Option<bool>,
        limit: Duration,
    ) -> Result<SignInStep, ModelError> {
        let mut params = json!({"flowId": flow});
        if let Some(allow) = allow_plain_text {
            params["allowPlaintext"] = allow.into();
        }
        let sent = self.send("account.authenticate.advance", params).await?;
        self.answer_within(limit, sent).await
    }

    pub async fn sign_out(&mut self, account: &SavedAccount) -> Result<(), ModelError> {
        let params = json!({"accountId": account.account_id});
        let _: Value = self.call("account.logout", params).await?;
        Ok(())
    }

    /// Asks the runtime to finish. It also does that if its input closes, for example because
    /// Sepulkit was killed.
    pub async fn stop(mut self) {
        const PATIENCE: Duration = Duration::from_secs(5);
        let asked = !self.is_lost && self.rpc.send("runtime.shutdown", json!({})).await.is_ok();
        drop(self.rpc);
        if !asked || timeout(PATIENCE, self.child.wait()).await.is_err() {
            tracing::warn!("the Copilot runtime didn't stop by itself");
            let _ = self.child.kill().await;
        }
    }

    async fn call<T: DeserializeOwned>(
        &mut self,
        method: &'static str,
        params: Value,
    ) -> Result<T, ModelError> {
        let sent = self.send(method, params).await?;
        self.answer(sent).await
    }

    async fn send(&mut self, method: &'static str, params: Value) -> Result<Sent, ModelError> {
        let sent = self.rpc.send(method, params).await;
        self.explain(sent).await
    }

    async fn answer<T: DeserializeOwned>(&mut self, sent: Sent) -> Result<T, ModelError> {
        self.answer_within(self.patience, sent).await
    }

    async fn answer_within<T: DeserializeOwned>(
        &mut self,
        limit: Duration,
        sent: Sent,
    ) -> Result<T, ModelError> {
        match timeout(limit, self.rpc.answer(sent)).await {
            Ok(answer) => self.explain(answer).await,
            Err(_) => {
                self.is_lost = true;
                Err(broken("doesn't answer"))
            }
        }
    }

    async fn explain_end(&mut self) -> ModelError {
        const PATIENCE: Duration = Duration::from_secs(1);
        let mut end = "has ended unexpectedly".to_owned();
        if let Ok(Ok(status)) = timeout(PATIENCE, self.child.wait()).await {
            end += &format!(" ({status})");
        }
        if let Some(last_words) = self.last_words.take()
            && let Ok(Ok(words)) = timeout(PATIENCE, last_words).await
            && !words.is_empty()
        {
            end += &format!(": {}", shorten(&words));
        }
        broken(&end)
    }

    async fn explain<T>(&mut self, result: Result<T, RpcError>) -> Result<T, ModelError> {
        let reason = match result {
            Ok(value) => return Ok(value),
            Err(reason) => reason,
        };
        Err(match reason {
            RpcError::Unreadable => broken("sent something that Sepulkit doesn't understand"),
            RpcError::Closed => {
                self.is_lost = true;
                self.explain_end().await
            }
            RpcError::Refused(refusal) if refusal.is_about_connection() => error(
                ModelErrorKind::Connection,
                "The Copilot runtime can't reach GitHub.",
            ),
            RpcError::Refused(refusal) => broken(&format!(
                "refused something: {}",
                shorten(&without_tokens(&refusal.message))
            )),
        })
    }
}

/// Why nobody is signed in. `errors` are about the current account, and `health` has a word about
/// each saved one.
///
/// Only a clear answer means that signing in again helps. If GitHub has a problem, or can't be
/// reached, everything may work again in a moment.
fn why_nobody(errors: &[String], health: &[Option<&str>]) -> ModelError {
    let is_unusable = |health: &Option<&str>| matches!(health, Some("error" | "unavailable"));
    let is_refused = errors.iter().any(|error| error.contains("(401)"))
        || (!health.is_empty() && health.iter().all(is_unusable));
    if is_refused {
        error(
            ModelErrorKind::SignInNeeded,
            "GitHub doesn't accept the saved Copilot sign-in any more. Please sign in again.",
        )
    } else if !errors.is_empty() || health.contains(&Some("warning")) {
        error(
            ModelErrorKind::Connection,
            "GitHub can't check the Copilot sign-in right now.",
        )
    } else {
        error(
            ModelErrorKind::SignInNeeded,
            "You aren't signed in to GitHub Copilot.",
        )
    }
}
/// A problem with the runtime itself. It may well work the next time.
fn broken(what: &str) -> ModelError {
    error(
        ModelErrorKind::Unavailable,
        format!("The Copilot runtime {}.", what.trim_end_matches('.')),
    )
}

fn command(program: &Path, home: Home) -> Command {
    let mut command = Command::new(program);
    command
        .args(["--server", "--stdio", "--no-auto-update"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_uppercase();
        let is_place = PLACES.contains(&upper.as_str()) && matches!(home, Home::User);
        if !is_place && NOT_INHERITED.iter().any(|prefix| upper.starts_with(prefix)) {
            command.env_remove(&name);
        }
    }
    command.env("COPILOT_TELEMETRY_DISABLED", "true");
    // GitHub doesn't document this one. Without it, the runtime keeps endpoints to itself.
    command.env("COPILOT_ALLOW_GET_PROVIDER_ENDPOINT", "true");
    if let Home::Own(home) = home {
        command.env(PLACES[0], home);
        command.env(PLACES[1], home.join("cache"));
    }
    #[cfg(windows)]
    {
        // Otherwise a console window opens if Sepulkit has none.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Reads what the runtime writes to its error output, because it would block otherwise. Returns
/// the last line, which may say why the runtime has ended.
async fn last_line(errors: ChildStderr) -> String {
    let mut lines = BufReader::new(errors).lines();
    let mut last = String::new();
    while let Ok(Some(line)) = lines.next_line().await {
        if !line.trim().is_empty() {
            last = without_tokens(&line);
        }
    }
    last
}
/// Removes everything that looks like a GitHub token.
pub(super) fn without_tokens(text: &str) -> String {
    const STARTS: [&str; 6] = ["gho_", "ghu_", "ghp_", "ghs_", "ghr_", "github_pat_"];
    let mut rest = text;
    let mut clean = String::with_capacity(text.len());
    while let Some(start) = STARTS.iter().filter_map(|start| rest.find(start)).min() {
        clean.push_str(&rest[..start]);
        clean.push_str("<hidden>");
        let end = rest[start..]
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .map_or(rest.len(), |length| start + length);
        rest = &rest[end..];
    }
    clean.push_str(rest);
    clean
}

/// Where the program of the runtime is.
pub(super) fn program_in(folder: &Path) -> PathBuf {
    folder.join(if cfg!(windows) {
        "copilot-runtime.exe"
    } else {
        "copilot-runtime"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_removed_from_what_the_runtime_says() {
        assert_eq!(
            without_tokens("no gho_madeup1, but ghu_x and github_pat_11A_b."),
            "no <hidden>, but <hidden> and <hidden>."
        );
        assert_eq!(without_tokens("nothing to hide"), "nothing to hide");
    }

    #[test]
    fn only_a_clear_refusal_asks_to_sign_in_again() {
        // The first two are from the real runtime.
        let refused = "Failed to fetch OAuth user login (401): GitHub returned: Bad credentials";
        let failed = "Failed to fetch OAuth user login: network fetch failed: request failed";
        let broken = "Failed to fetch OAuth user login (502): GitHub API error";
        let (available, warning, error) = (Some("available"), Some("warning"), Some("error"));
        for (errors, health, says) in [
            (vec![], vec![], "You aren't signed in"),
            (vec![refused], vec![error], "GitHub doesn't accept"),
            (vec![failed], vec![warning], "GitHub can't check"),
            (vec![broken], vec![warning], "GitHub can't check"),
            (vec![broken], vec![available], "GitHub can't check"),
            // The network came back between the two checks.
            (vec![failed], vec![error], "GitHub doesn't accept"),
            // The other account wasn't checked at all.
            (vec![refused], vec![error, warning], "GitHub doesn't accept"),
            (vec![failed], vec![error, warning], "GitHub can't check"),
        ] {
            let errors: Vec<_> = errors.into_iter().map(str::to_owned).collect();
            let reason = why_nobody(&errors, &health);
            assert!(
                reason.message.starts_with(says),
                "{errors:?} {health:?}: {reason}"
            );
        }
    }
    /// Belongs to `tests/live.rs`, but has to look behind the scenes. It costs nothing.
    #[tokio::test]
    #[ignore = "needs a Copilot sign-in"]
    async fn the_real_runtime_keeps_no_session() {
        let folder = std::env::temp_dir().join("sepulkit-live/runtime");
        let program = super::super::install::install(&folder).await.unwrap();
        let start = || Runtime::start(&program, Home::User, Duration::from_secs(60));

        let mut runtime = start().await.unwrap();
        runtime.models().await.unwrap();
        let session = runtime.session.clone().unwrap();
        runtime.stop().await;

        let copilot = std::env::home_dir().unwrap().join(".copilot/session-state");
        assert!(
            copilot.exists(),
            "Copilot keeps its sessions somewhere else now"
        );
        assert!(!copilot.join(&session).exists());
        let mut runtime = start().await.unwrap();
        let known: Value = runtime.call("session.list", json!({})).await.unwrap();
        runtime.stop().await;
        let known = known["sessions"].as_array().unwrap();
        println!("{} sessions of other programs", known.len());
        assert!(!known.is_empty() && known.iter().all(|other| other["sessionId"] != session));
    }
}
