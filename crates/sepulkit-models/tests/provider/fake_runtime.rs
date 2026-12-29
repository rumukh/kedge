//! Behaves like `copilot-runtime`, as far as Sepulkit uses it. A file next to the program says what
//! should happen, another one keeps what did, and a third one is the computer's keyring.

mod scenario;

use std::{
    env, fs,
    fs::OpenOptions,
    io::{self, BufRead, Read, Write},
    path::PathBuf,
    process, thread,
    time::Duration,
};

use scenario::{ACCOUNT, KEYRING, Keyring, LOG, RELEASE, SCENARIO, Scenario};
use serde_json::{Value, json};

fn main() {
    let folder = PathBuf::from(env::args().next().unwrap());
    let folder = folder.parent().unwrap().to_owned();
    let scenario = fs::read(folder.join(SCENARIO)).unwrap();
    let log = fs::read_to_string(folder.join(LOG)).unwrap_or_default();
    let mut runtime = Runtime {
        scenario: serde_json::from_slice(&scenario).unwrap(),
        starts: log
            .lines()
            .filter(|line| line.starts_with(r#"{"start""#))
            .count(),
        home: env::var_os("COPILOT_HOME").map(PathBuf::from),
        folder,
        steps: 0,
    };
    let is_interesting = |name: &String| {
        let name = name.to_uppercase();
        let starts = ["COPILOT_", "GH_", "GITHUB_", "CAPI_"];
        starts.iter().any(|start| name.starts_with(start))
    };
    let variables = env::vars().map(|(name, _)| name).filter(is_interesting);
    runtime.log(&json!({"start": {
        "arguments": env::args().skip(1).collect::<Vec<_>>(),
        "variables": variables.collect::<Vec<_>>(),
        "home": runtime.home,
    }}));
    while let Some(message) = read() {
        let method = message["method"].as_str().unwrap().to_owned();
        runtime.log(&json!({"call": method, "params": message["params"], "home": runtime.home}));
        let is_at = |place: &Option<String>| {
            let place = place.as_deref();
            place.is_some_and(|place| method == place || message["params"]["modelId"] == place)
        };
        if is_at(&runtime.scenario.dies_at) {
            eprintln!("panicked, and gho_madeup must not get out");
            process::exit(3);
        }
        if is_at(&runtime.scenario.hangs_at) {
            while !runtime.folder.join(RELEASE).exists() {
                thread::sleep(Duration::from_millis(20));
            }
            process::exit(4);
        }
        let mut answer = json!({"jsonrpc": "2.0", "id": message["id"]});
        match runtime.answer(&method, &message["params"]) {
            Ok(result) => answer["result"] = result,
            Err(message) => answer["error"] = json!({"code": -32603, "message": message}),
        }
        write(&json!({"jsonrpc": "2.0", "method": "session.event", "params": {"any": "thing"}}));
        write(&answer);
        if method == "runtime.shutdown" {
            break;
        }
    }
    runtime.log(&json!({"end": true}));
}

struct Runtime {
    folder: PathBuf,
    scenario: Scenario,
    /// How often the runtime was started before.
    starts: usize,
    home: Option<PathBuf>,
    /// How many steps of a sign-in are done.
    steps: usize,
}

impl Runtime {
    fn answer(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let scenario = &self.scenario;
        Ok(match method {
            "connect" => {
                assert_eq!(params["clientInfo"]["editorName"], "sepulkit");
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
            "account.list" => self.accounts(),
            "models.list" if scenario.network_fails => {
                return Err(r#"GenericFailure, {"kind":"network","message":"x"}"#.into());
            }
            "models.list" => scenario.models.clone(),
            "sessionFs.setProvider" => json!({"success": true}),
            "session.create" => {
                use_storage();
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
                if step["kind"] == "silence" {
                    thread::sleep(Duration::from_secs(600));
                }
                let saved = step["account"]["login"].as_str();
                if let Some(login) = saved.or(step["saved"].as_str()) {
                    let home = self.home.as_ref().expect("a sign-in needs its own folder");
                    fs::write(home.join(ACCOUNT), login).unwrap();
                    self.change_keyring(|keyring| keyring.push(login.to_owned()));
                }
                step
            }
            "account.logout" if scenario.keyring != Keyring::Works => {
                return Err("Failed to remove token: Keychain error".into());
            }
            "account.logout" => {
                let account = params["accountId"].as_str().unwrap();
                let login = account.strip_prefix("https://github.com:").unwrap();
                self.change_keyring(|keyring| keyring.retain(|other| other != login));
                Value::Null
            }
            "runtime.shutdown" => Value::Null,
            other => return Err(format!("no such method: {other}")),
        })
    }

    /// Who's signed in, and how. The GitHub CLI only counts if nobody else is.
    fn login(&self) -> Option<(String, &'static str)> {
        let saved = self.saved().filter(|login| {
            self.scenario.keyring == Keyring::Missing || self.keyring().contains(login)
        });
        let saved = saved.map(|login| (login, "user"));
        saved.or_else(|| Some((self.scenario.github_cli.clone()?, "gh-cli")))
    }

    /// The account that's saved in the current Copilot folder.
    fn saved(&self) -> Option<String> {
        match &self.home {
            Some(home) => fs::read_to_string(home.join(ACCOUNT)).ok(),
            None => self.scenario.copilot_cli.clone(),
        }
    }

    /// One entry for each account, without a word about which program has it.
    fn accounts(&self) -> Value {
        let mut logins = Vec::from_iter(self.saved());
        logins.extend(self.scenario.github_cli.clone());
        logins.dedup();
        let health = match () {
            () if self.scenario.offline => "warning",
            () if self.scenario.revoked => "error",
            () => "available",
        };
        let account = |login| {
            json!({
                "accountId": format!("https://github.com:{login}"), "login": login,
                "host": "https://github.com", "kind": "gitHub", "health": health,
            })
        };
        Value::Array(logins.into_iter().map(account).collect())
    }

    fn keyring(&self) -> Vec<String> {
        let keyring = fs::read_to_string(self.folder.join(KEYRING)).unwrap_or_default();
        keyring.lines().map(str::to_owned).collect()
    }

    fn change_keyring(&self, change: impl FnOnce(&mut Vec<String>)) {
        if self.scenario.keyring == Keyring::Works {
            let mut keyring = self.keyring();
            change(&mut keyring);
            keyring.sort();
            keyring.dedup();
            fs::write(self.folder.join(KEYRING), keyring.join("\n")).unwrap();
        }
    }

    fn endpoint(&self, model: &str) -> Result<Value, String> {
        if self.login().is_none() {
            return Err("Session is not authenticated".into());
        }
        let (kind, wire_api) = match model {
            _ if model.starts_with("claude") => ("anthropic", Value::Null),
            _ if model.starts_with("gpt") => ("openai", json!("responses")),
            _ if model.starts_with("gemini") => ("openai", json!("completions")),
            _ if model.starts_with("new") => ("telepathy", Value::Null),
            "offline" => return Err(r#"GenericFailure, {"kind":"network","message":"x"}"#.into()),
            _ => return Err("no endpoint for this model".into()),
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

    fn log(&self, entry: &Value) {
        let log = self.folder.join(LOG);
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        log.write_all(format!("{entry}\n").as_bytes()).unwrap();
    }
}

/// Does with the files of a session what the real runtime does, and checks the answers.
fn use_storage() {
    for (method, path, expected) in [
        ("sessionFs.readFile", "/sepulkit/settings.json", "ENOENT"),
        ("sessionFs.mkdir", "/sepulkit/files", ""),
        ("sessionFs.writeFile", "/sepulkit/workspace.yaml.tmp", ""),
        ("sessionFs.rename", "", ""),
        ("sessionFs.readdirWithTypes", "/sepulkit/files", ""),
        ("sessionFs.stat", "/sepulkit/events.jsonl", "ENOENT"),
    ] {
        write(&json!({"jsonrpc": "2.0", "id": path, "method": method, "params": {"path": path}}));
        // Sepulkit doesn't call anything else while the session is being created.
        let answer = read().expect("no answer about a file");
        assert_eq!(answer["id"], path);
        let error = &answer["result"]["error"]["code"];
        assert_eq!(error.as_str().unwrap_or_default(), expected);
    }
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
    // Fails if Sepulkit has already left.
    let _ = write!(output, "Content-Length: {}\r\n\r\n{body}", body.len());
    let _ = output.flush();
}
