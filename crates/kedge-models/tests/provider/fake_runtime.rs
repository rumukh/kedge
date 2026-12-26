//! Behaves like `copilot-runtime`, as far as Kedge uses it. A file next to the program says what
//! should happen, and another one keeps what did.

mod scenario;

use std::{
    env, fs,
    fs::OpenOptions,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    process, thread,
    time::Duration,
};

use scenario::{LOG, SCENARIO, Scenario};
use serde_json::{Value, json};

fn main() {
    let folder = PathBuf::from(env::args().next().unwrap());
    let folder = folder.parent().unwrap().to_owned();
    let scenario = fs::read(folder.join(SCENARIO)).unwrap();
    let mut runtime = Runtime {
        scenario: serde_json::from_slice(&scenario).unwrap(),
        starts: read_log(&folder)
            .filter(|entry| entry["start"].is_object())
            .count(),
        home: env::var_os("COPILOT_HOME").map(PathBuf::from),
        folder,
        steps: 0,
    };
    let variables: Vec<_> = env::vars()
        .filter(|(name, _)| {
            let name = name.to_uppercase();
            ["COPILOT_", "GH_", "GITHUB_", "CAPI_"]
                .iter()
                .any(|start| name.starts_with(start))
        })
        .map(|(name, _)| name)
        .collect();
    runtime.log(json!({"start": {
        "arguments": env::args().skip(1).collect::<Vec<_>>(),
        "variables": variables,
        "own": runtime.home.is_some(),
    }}));
    while let Some(message) = read() {
        let method = message["method"].as_str().unwrap().to_owned();
        runtime.log(
            json!({"call": method, "params": message["params"], "own": runtime.home.is_some()}),
        );
        let is_at = |place: &Option<String>| {
            let place = place.as_deref();
            place.is_some_and(|place| method == place || message["params"]["modelId"] == place)
        };
        if is_at(&runtime.scenario.dies_at) {
            eprintln!("panicked, and gho_madeup must not get out");
            process::exit(3);
        }
        if is_at(&runtime.scenario.hangs_at) {
            thread::sleep(Duration::from_secs(600));
        }
        let mut answer = json!({"jsonrpc": "2.0", "id": message["id"]});
        match runtime.answer(&method, &message["params"]) {
            Ok(result) => answer["result"] = result,
            Err(error) => answer["error"] = error,
        }
        write(&json!({"jsonrpc": "2.0", "method": "session.event", "params": {"any": "thing"}}));
        write(&answer);
        if method == "runtime.shutdown" {
            break;
        }
    }
    runtime.log(json!({"end": true}));
}

struct Runtime {
    folder: PathBuf,
    scenario: Scenario,
    /// How often the runtime was started before.
    starts: usize,
    home: Option<PathBuf>,
    steps: usize,
}

fn failed(message: impl Into<String>) -> Value {
    json!({"code": -32603, "message": message.into()})
}

impl Runtime {
    fn answer(&mut self, method: &str, params: &Value) -> Result<Value, Value> {
        let scenario = &self.scenario;
        Ok(match method {
            "connect" => {
                assert_eq!(params["clientInfo"]["editorName"], "kedge");
                json!({"ok": true, "protocolVersion": scenario.protocol, "version": "0.0.0"})
            }
            "auth.getStatus" => match self.login() {
                Some((login, kind)) if !scenario.offline && !scenario.revoked => json!({
                    "isAuthenticated": true, "authType": kind, "host": "https://github.com",
                    "login": login, "statusMessage": login,
                }),
                _ => json!({"isAuthenticated": false, "statusMessage": "Not authenticated"}),
            },
            "account.getCurrentAuth" => match self.login() {
                Some(_) if scenario.offline => {
                    json!({"authErrors": ["Failed to fetch user login: network fetch failed"]})
                }
                Some(_) if scenario.revoked => {
                    json!({"authErrors": ["Failed to fetch OAuth user login (401): Bad credentials"]})
                }
                _ => json!({}),
            },
            "account.list" => {
                let health = match () {
                    () if scenario.offline => "warning",
                    () if scenario.revoked => "error",
                    () => "available",
                };
                let saved = self.login().filter(|(_, kind)| *kind == "user");
                let account = |(login, _): (String, _)| {
                    json!({
                        "accountId": format!("https://github.com:{login}"), "login": login,
                        "host": "https://github.com", "kind": "gitHub", "health": health,
                    })
                };
                Value::Array(saved.into_iter().map(account).collect())
            }
            "models.list" if scenario.network_fails => {
                return Err(failed(
                    r#"GenericFailure, {"kind":"network","message":"x"}"#,
                ));
            }
            "models.list" => scenario.models.clone(),
            "sessionFs.setProvider" => json!({"success": true}),
            "session.create" => {
                self.use_storage();
                json!({"sessionId": "helper"})
            }
            "session.provider.getEndpoint" => {
                assert_eq!(params["sessionId"], "helper");
                return self.endpoint(params["modelId"].as_str().unwrap());
            }
            "account.authenticate.begin" => {
                assert_eq!(*params, json!({"kind": "gitHub", "method": "device-code"}));
                json!({"flowId": "flow"})
            }
            "account.authenticate.advance" => {
                let step = scenario.sign_in[self.steps].clone();
                self.steps += 1;
                if let Some(login) = step["account"]["login"].as_str() {
                    let home = self.home.as_ref().expect("a sign-in needs its own folder");
                    fs::write(
                        home.join("config.json"),
                        json!({"login": login}).to_string(),
                    )
                    .unwrap();
                }
                step
            }
            "account.logout" if scenario.keyring => Value::Null,
            "account.logout" => {
                return Err(failed("Failed to remove token: Keychain error"));
            }
            "runtime.shutdown" => Value::Null,
            other => return Err(failed(format!("no such method: {other}"))),
        })
    }

    /// Who's signed in, and how. In a folder of its own, the runtime finds only what's saved
    /// there, or the sign-in of the GitHub CLI.
    fn login(&self) -> Option<(String, &'static str)> {
        let copilot = match &self.home {
            Some(home) => fs::read(home.join("config.json")).ok().map(|config| {
                let config: Value = serde_json::from_slice(&config).unwrap();
                config["login"].as_str().unwrap().to_owned()
            }),
            None => self.scenario.copilot_cli.clone(),
        };
        let copilot = copilot.map(|login| (login, "user"));
        copilot.or_else(|| Some((self.scenario.github_cli.clone()?, "gh-cli")))
    }

    fn endpoint(&self, model: &str) -> Result<Value, Value> {
        if self.login().is_none() {
            return Err(failed("Session is not authenticated"));
        }
        let (kind, wire_api) = match model {
            _ if model.starts_with("claude") => ("anthropic", Value::Null),
            _ if model.starts_with("gpt") => ("openai", json!("responses")),
            _ if model.starts_with("gemini") => ("openai", json!("completions")),
            _ if model.starts_with("new") => ("telepathy", Value::Null),
            _ => return Err(failed("no endpoint for this model")),
        };
        let tokens = &self.scenario.tokens;
        let token = &tokens[self.starts.min(tokens.len() - 1)];
        Ok(json!({
            "type": kind, "wireApi": wire_api, "baseUrl": self.scenario.url, "apiKey": token,
            "headers": {
                "Authorization": format!("Bearer {token}"),
                "Copilot-Integration-Id": "copilot-sdk",
            },
        }))
    }

    /// Does with the session's files what the real one does, and checks the answers.
    fn use_storage(&self) {
        for (method, path, expected) in [
            ("sessionFs.readFile", "/kedge/settings.json", "ENOENT"),
            ("sessionFs.mkdir", "/kedge/files", ""),
            ("sessionFs.writeFile", "/kedge/workspace.yaml.tmp", ""),
            ("sessionFs.rename", "", ""),
            ("sessionFs.readdirWithTypes", "/kedge/files", ""),
            ("sessionFs.stat", "/kedge/events.jsonl", "ENOENT"),
        ] {
            write(
                &json!({"jsonrpc": "2.0", "id": path, "method": method, "params": {"path": path}}),
            );
            // Kedge doesn't call anything else while the session is being created.
            let answer = read().expect("no answer about a file");
            assert_eq!(answer["id"], path);
            assert_eq!(
                answer["result"]["error"]["code"]
                    .as_str()
                    .unwrap_or_default(),
                expected
            );
        }
    }

    fn log(&self, entry: Value) {
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.folder.join(LOG))
            .unwrap();
        log.write_all(format!("{entry}\n").as_bytes()).unwrap();
    }
}

fn read_log(folder: &Path) -> impl Iterator<Item = Value> {
    let log = fs::read_to_string(folder.join(LOG)).unwrap_or_default();
    let entries: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    entries.into_iter()
}

fn read() -> Option<Value> {
    let mut input = io::stdin().lock();
    let mut length = 0;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).unwrap() == 0 {
            return None;
        }
        match line.trim().split_once(": ") {
            Some(("Content-Length", value)) => length = value.parse().unwrap(),
            Some(_) => {}
            None => break,
        }
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body).unwrap();
    Some(serde_json::from_slice(&body).unwrap())
}

fn write(message: &Value) {
    let body = message.to_string();
    let mut output = io::stdout().lock();
    // Fails if Kedge has already left.
    let _ = write!(output, "Content-Length: {}\r\n\r\n{body}", body.len());
    let _ = output.flush();
}
