//! The official Copilot runtime, always in its own process.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use copilot_sdk::rpc::{AccountLogoutOptions, ProviderGetEndpointRequest};
use copilot_sdk::session::Session;
use copilot_sdk::{CapiSessionOptions, Client, ClientMode, CreateSessionOptions, SessionId};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// Settings that would replace the stored sign-in or change what the runtime does.
const NOT_INHERITED: [&str; 4] = ["COPILOT_", "GH_", "GITHUB_", "CAPI_"];

#[derive(Clone)]
pub struct Options {
    pub program: PathBuf,
    /// Where the runtime keeps its settings, sign-in and cache. The user's own folders if not set.
    pub home: Option<PathBuf>,
    pub allow_endpoint: bool,
}

pub struct Runtime {
    pub client: Client,
    pub version: String,
    /// Until the handshake was done.
    pub connected_in: Duration,
    /// Until there was a session to ask for endpoints.
    pub started_in: Duration,
    child: Child,
    session: Session,
}

/// The `copilot` program 1.0.115-7 didn't answer within three minutes, so waiting needs an end.
const START_LIMIT: Duration = Duration::from_secs(60);

impl Runtime {
    pub async fn start(options: &Options) -> Result<Self, String> {
        tokio::time::timeout(START_LIMIT, Self::start_now(options))
            .await
            .map_err(|_| "the runtime didn't answer in time and was stopped".to_owned())?
    }

    async fn start_now(options: &Options) -> Result<Self, String> {
        let begin = Instant::now();
        let mut child = spawn(options)?;
        let stdin = child.stdin.take().ok_or("the runtime has no stdin")?;
        let stdout = child.stdout.take().ok_or("the runtime has no stdout")?;
        let stderr = child.stderr.take().ok_or("the runtime has no stderr")?;
        // Unread output would block the runtime. It isn't shown, because it could contain anything.
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(_)) = lines.next_line().await {}
        });

        let client = Client::from_streams(ClientMode::Empty, stdout, stdin, std::env::temp_dir())
            .map_err(|error| format!("client: {error}"))?;
        // The SDK can't pass our name over streams we opened ourselves, so this is its own
        // handshake with the name filled in.
        let hello = client
            .call(
                "connect",
                Some(json!({
                    "clientInfo": {
                        "editorName": "sepulkit",
                        "editorVersion": env!("CARGO_PKG_VERSION"),
                    },
                })),
            )
            .await
            .map_err(|error| format!("handshake: {error}"))?;
        let version = hello["version"].as_str().unwrap_or("unknown").to_owned();

        let connected_in = begin.elapsed();
        let session = client
            .create_session(session_options(None))
            .await
            .map_err(|error| format!("session: {error}"))?;
        Ok(Self {
            client,
            version,
            connected_in,
            started_in: begin.elapsed(),
            child,
            session,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// False once the process has ended or its pipes have closed.
    pub fn is_alive(&mut self) -> bool {
        !self.client.connection_closed().is_cancelled() && matches!(self.child.try_wait(), Ok(None))
    }

    /// The answer of `session.provider.getEndpoint`, credentials included. Never print it.
    pub async fn endpoint(
        &self,
        model: &str,
    ) -> Result<copilot_sdk::rpc::ProviderEndpoint, copilot_sdk::Error> {
        self.session
            .rpc()
            .provider()
            .get_endpoint_with_params(ProviderGetEndpointRequest {
                model_id: Some(model.to_owned()),
            })
            .await
    }

    /// The endpoint of a session that leaves the choice of model to Copilot.
    pub async fn auto_endpoint(&self) -> Result<copilot_sdk::rpc::ProviderEndpoint, String> {
        let session = self
            .client
            .create_session(session_options(Some("auto")))
            .await
            .map_err(|error| error.to_string())?;
        let endpoint = session
            .rpc()
            .provider()
            .get_endpoint()
            .await
            .map_err(|error| error.to_string());
        let id = session.id().clone();
        let _ = session.disconnect().await;
        self.forget(&id).await?;
        endpoint
    }

    /// The endpoint of a session that uses this model itself, with WebSocket allowed or not.
    pub async fn own_endpoint(
        &self,
        model: &str,
        websocket: Option<bool>,
    ) -> Result<copilot_sdk::rpc::ProviderEndpoint, String> {
        let mut options = session_options(Some(model));
        if let Some(allowed) = websocket {
            options.github.capi =
                Some(CapiSessionOptions::new().with_enable_web_socket_responses(allowed));
        }
        let session = self
            .client
            .create_session(options)
            .await
            .map_err(|error| error.to_string())?;
        let endpoint = session
            .rpc()
            .provider()
            .get_endpoint()
            .await
            .map_err(|error| error.to_string());
        let id = session.id().clone();
        let _ = session.disconnect().await;
        self.forget(&id).await?;
        endpoint
    }

    /// Ends the runtime the hard way, as a crash would.
    pub async fn kill(mut self) -> std::io::Result<()> {
        self.child.kill().await
    }

    /// Deletes a session and its folder.
    pub async fn forget(&self, session: &SessionId) -> Result<(), String> {
        self.client
            .delete_session(session)
            .await
            .map_err(|error| format!("couldn't delete the helper session: {error}"))
    }

    /// The three ways the SDK has to sign out. Returns how many saved accounts are left.
    pub async fn sign_out(&self, way: &str) -> Result<usize, copilot_sdk::Error> {
        let rpc = self.client.rpc();
        let account = rpc.account();
        match way {
            "account.logoutCurrent" => {
                account.logout_current().await?;
            }
            "account.logout" => {
                for saved in account.list().await? {
                    let which = AccountLogoutOptions::new().account_id(saved.account_id);
                    account.logout_with_options(which).await?;
                }
            }
            _ => self.session.rpc().account().logout().await?,
        }
        Ok(account.list().await?.len())
    }

    pub fn session(&self) -> SessionId {
        self.session.id().clone()
    }

    /// Asks the runtime to finish and waits for it.
    pub async fn stop(mut self) -> Result<Duration, String> {
        let begin = Instant::now();
        // Even a session that was never used leaves a folder in the user's Copilot history.
        let id = self.session.id().clone();
        let _ = self.session.disconnect().await;
        self.forget(&id).await?;
        let asked = self.client.rpc().runtime().shutdown().await;
        drop(self.session);
        drop(self.client);
        let limit = Duration::from_secs(10);
        match tokio::time::timeout(limit, self.child.wait()).await {
            Ok(Ok(_)) => asked
                .map(|()| begin.elapsed())
                .map_err(|error| error.to_string()),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => {
                let _ = self.child.kill().await;
                Err("it didn't stop within 10 seconds and was killed".to_owned())
            }
        }
    }
}

/// The smallest session there is. It's never used to talk to a model.
fn session_options(model: Option<&str>) -> CreateSessionOptions {
    let mut session = CreateSessionOptions::default();
    session.client_name = Some("sepulkit".to_owned());
    session.working_directory = Some(std::env::temp_dir());
    session.tools.available_tools = Some(Vec::new());
    session.model = model.map(str::to_owned);
    session
}

fn spawn(options: &Options) -> Result<Child, String> {
    let mut command = Command::new(&options.program);
    command
        .args(["--server", "--stdio", "--no-auto-update"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_uppercase();
        if NOT_INHERITED.iter().any(|prefix| upper.starts_with(prefix)) {
            command.env_remove(&name);
        }
    }
    command.env("COPILOT_TELEMETRY_DISABLED", "true");
    // Off by default. Without it, getEndpoint answers: "To enable this API, set
    // COPILOT_ALLOW_GET_PROVIDER_ENDPOINT=true".
    if options.allow_endpoint {
        command.env("COPILOT_ALLOW_GET_PROVIDER_ENDPOINT", "true");
    }
    if let Some(home) = &options.home {
        command.env("COPILOT_HOME", home);
        command.env("COPILOT_CACHE_HOME", home.join("cache"));
    }
    command
        .spawn()
        .map_err(|error| format!("couldn't start {}: {error}", shown(&options.program)))
}

/// Only the last part of a path, so that no user name ends up in saved output.
pub fn shown(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Every copilot-runtime that the Copilot CLI, the desktop app or another SDK program has unpacked
/// for this user. All of them are private folders that may disappear with an update.
pub fn installed() -> Vec<PathBuf> {
    let (platform, name) = if cfg!(windows) {
        ("win32-x64", "copilot-runtime.exe")
    } else {
        ("linux-x64", "copilot-runtime")
    };
    let cache = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))
    };
    let Some(cache) = cache else {
        return Vec::new();
    };
    let inside = Path::new("prebuilds").join(platform);
    let places = [
        (cache.join("copilot").join("pkg").join(platform), inside),
        (cache.join("copilot-sdk").join("cli"), PathBuf::new()),
        (cache.join("copilot-sdk").join("runtime"), PathBuf::new()),
    ];
    let mut found = Vec::new();
    for (folder, inside) in places {
        for version in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let program = version.path().join(&inside).join(name);
            if program.is_file() && program.with_file_name("runtime.node").is_file() {
                found.push(program);
            }
        }
    }
    found
}

/// What may be said about an endpoint: everything but credentials and random IDs.
pub fn describe(endpoint: &copilot_sdk::rpc::ProviderEndpoint) -> Value {
    let mut headers: Vec<(&str, &str)> = endpoint
        .headers
        .iter()
        .map(|(name, value)| (name.as_str(), printable(name, value)))
        .collect();
    headers.sort_unstable();
    let headers: Map<String, Value> = headers
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.into()))
        .collect();
    let bearer = endpoint
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .and_then(|(_, value)| value.split_once(' '))
        .map(|(_, credential)| credential);
    json!({
        "type": endpoint.r#type,
        "wireApi": endpoint.wire_api,
        "transport": endpoint.transport,
        "baseUrl": endpoint.base_url,
        "headers": headers,
        "apiKey": endpoint.api_key.as_deref().map(credential_kind),
        "apiKeySameAsHeader": endpoint.api_key.as_deref() == bearer,
        "sessionToken": endpoint.session_token.as_ref().map(|token| json!({
            "header": token.header,
            "expiresAt": token.expires_at,
            "model": token.model,
            "kind": credential_kind(&token.token),
        })),
    })
}

/// Headers that say who is calling. Any other value stays hidden.
fn printable<'a>(name: &str, value: &'a str) -> &'a str {
    const PUBLIC: [&str; 9] = [
        "content-type",
        "copilot-harness-id",
        "copilot-harness-version",
        "copilot-integration-id",
        "editor-version",
        "openai-intent",
        "user-agent",
        "x-github-api-version",
        "x-initiator",
    ];
    // A long unbroken run is an ID or a key, whatever the header is called.
    let looks_random = value
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part.len() > 20);
    if PUBLIC.contains(&name.to_lowercase().as_str()) && !looks_random {
        value
    } else {
        "<hidden>"
    }
}

/// Names the kind of a credential without giving away any of it.
pub fn credential_kind(credential: &str) -> &'static str {
    match credential {
        c if c.starts_with("gho_") => "GitHub OAuth token",
        c if c.starts_with("ghu_") => "GitHub App user token",
        c if c.starts_with("github_pat_") || c.starts_with("ghp_") => "personal access token",
        c if c.contains(";exp=") || c.starts_with("tid=") => "Copilot token with its own expiry",
        c if c.starts_with("eyJ") => "JSON web token",
        _ => "unknown kind",
    }
}
