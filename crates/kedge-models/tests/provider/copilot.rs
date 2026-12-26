//! The runtime, the sign-in and the model list.

use std::{env, fs, path::Path, process::Command, time::Duration};

use kedge_models::copilot::{Account, Copilot, DeviceCode, Options, SignIn, SignInSource};
use serde_json::Value;
use tempfile::TempDir;

use super::{
    replies::stream,
    scenario::{LOG, SCENARIO, Scenario},
    server::*,
    *,
};

/// A computer with the fake runtime.
struct Computer {
    folder: TempDir,
}

fn signed_in() -> Scenario {
    Scenario {
        protocol: 4,
        models: serde_json::from_str(include_str!("models.json")).unwrap(),
        url: "http://127.0.0.1:1".into(),
        tokens: vec!["gho_first".into(), "gho_second".into()],
        copilot_cli: Some("octo-user".into()),
        keyring: true,
        ..Scenario::default()
    }
}

impl Computer {
    fn new(scenario: Scenario) -> Self {
        logs::watch();
        let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        // A link, because Linux may refuse to start a program that was only just written.
        let program = env!("CARGO_BIN_EXE_fake-copilot-runtime");
        fs::hard_link(program, folder.path().join(PROGRAM)).unwrap();
        let computer = Self { folder };
        computer.set(scenario);
        computer
    }

    fn set(&self, scenario: Scenario) {
        let scenario = serde_json::to_vec(&scenario).unwrap();
        fs::write(self.folder.path().join(SCENARIO), scenario).unwrap();
    }

    fn options(&self) -> Options {
        options(self.folder.path())
    }

    fn copilot(&self) -> Copilot {
        Copilot::with_options(self.options())
    }

    /// Everything that happened in the runtime.
    fn log(&self) -> Vec<Value> {
        let log = fs::read_to_string(self.folder.path().join(LOG)).unwrap_or_default();
        log.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn starts(&self) -> Vec<Value> {
        let log = self.log().into_iter();
        log.filter(|entry| !entry["start"].is_null())
            .map(|entry| entry["start"].clone())
            .collect()
    }

    fn calls(&self, method: &str) -> Vec<Value> {
        self.log()
            .into_iter()
            .filter(|entry| entry["call"] == method)
            .collect()
    }

    /// The names of what Kedge keeps.
    fn kept(&self) -> Vec<String> {
        let kept = fs::read_dir(self.folder.path().join(KEPT))
            .into_iter()
            .flatten();
        kept.map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

const PROGRAM: &str = "copilot-runtime.exe";
const KEPT: &str = "kedge";

fn options(folder: &Path) -> Options {
    Options {
        runtime: Some(folder.join(PROGRAM)),
        ..Options::new(folder.join(KEPT))
    }
}

fn account(login: &str, source: SignInSource) -> Account {
    Account {
        login: login.into(),
        host: "https://github.com".into(),
        source,
    }
}

#[tokio::test]
async fn models_that_cannot_be_called_are_left_out() {
    let computer = Computer::new(signed_in());
    let copilot = computer.copilot();

    let models = copilot.models().await.unwrap();

    let found: Vec<_> = models
        .iter()
        .map(|m| (m.info.id.as_str(), m.endpoint.api()))
        .collect();
    assert_eq!(
        found,
        [
            ("claude-opus-5.6", Api::Messages),
            ("claude-haiku-4.5", Api::Messages),
            ("gpt-6-luna", Api::Responses),
            ("gemini-4-neon", Api::ChatCompletions),
        ]
    );
    let efforts = ["low", "medium", "high", "xhigh", "max"].map(String::from);
    assert_eq!(
        models[0].info,
        ModelInfo {
            id: "claude-opus-5.6".into(),
            name: "Claude Opus 5.6".into(),
            vendor: "Anthropic".into(),
            max_input_tokens: 1_000_000,
            max_output_tokens: 128_000,
            efforts: efforts.into(),
            accepts_images: true,
        }
    );
    assert!(models[0].adaptive_thinking && !models[1].adaptive_thinking);

    // One answer is enough for everything, and then the runtime has to go.
    copilot.model("gpt-6-luna").await.unwrap();
    copilot.models().await.unwrap();
    assert_eq!(computer.starts().len(), 1);
    assert_eq!(computer.log().last().unwrap()["end"], true);
    let unknown = copilot.model("auto").await.err().unwrap();
    assert_eq!(unknown.kind, ModelErrorKind::Rejected);
}

#[tokio::test]
async fn requests_are_sent_the_way_the_runtime_says() {
    let refused = Answer::new(
        401,
        "text/plain",
        "unauthorized: token authentication failed\n",
    );
    let server = Server::start([refused, Answer::stream(stream("claude-tools"))]).await;
    let computer = Computer::new(Scenario {
        url: server.url.clone(),
        ..signed_in()
    });
    let provider = Provider::new(computer.copilot(), Arc::new(TestBlobs::default())).unwrap();
    let request = ModelRequest {
        model: "claude-opus-5.6".into(),
        ..hello(Api::Messages)
    };

    let reply = read(provider.reply(request).await.unwrap())
        .await
        .1
        .unwrap();

    assert_eq!(reply.model, "claude-opus-5.6");
    let sent = server.requests();
    let tokens = [&sent[0], &sent[1]].map(|request| request.header("authorization").unwrap());
    assert_eq!(tokens, ["Bearer gho_first", "Bearer gho_second"]);
    assert_eq!(
        sent[1].header("copilot-integration-id"),
        Some("copilot-sdk")
    );
    assert!(sent[0].body == sent[1].body);
    assert_eq!(computer.starts().len(), 2);
    assert!(logs::lines() > 0);
}

#[tokio::test]
async fn refused_requests_share_a_renewal() {
    let computer = Computer::new(signed_in());
    let copilot = computer.copilot();
    let model = copilot.model("gpt-6-luna").await.unwrap();

    let (one, two) = tokio::join!(copilot.renew(&model), copilot.renew(&model));

    assert!(Arc::ptr_eq(&one.unwrap(), &two.unwrap()));
    assert_eq!(computer.starts().len(), 2);
}

#[tokio::test]
async fn it_is_clear_whether_signing_in_would_help() {
    let nobody = Scenario {
        copilot_cli: None,
        ..signed_in()
    };
    let revoked = Scenario {
        revoked: true,
        ..signed_in()
    };
    let offline = Scenario {
        offline: true,
        ..signed_in()
    };
    let suddenly_offline = Scenario {
        network_fails: true,
        ..signed_in()
    };
    for (scenario, kind) in [
        (nobody, ModelErrorKind::SignInNeeded),
        (revoked, ModelErrorKind::SignInNeeded),
        (offline, ModelErrorKind::Connection),
        (suddenly_offline, ModelErrorKind::Connection),
    ] {
        let computer = Computer::new(scenario);
        let reason = computer.copilot().models().await.err().unwrap();
        assert_eq!(reason.kind, kind, "{reason}");
    }
}
#[tokio::test]
async fn an_old_list_is_better_than_none() {
    let computer = Computer::new(signed_in());
    let copilot = Copilot::with_options(Options {
        refresh_after: Duration::ZERO,
        ..computer.options()
    });
    let count = copilot.models().await.unwrap().len();

    computer.set(Scenario {
        offline: true,
        ..signed_in()
    });
    assert_eq!(copilot.models().await.unwrap().len(), count);

    // But it's worthless without a sign-in.
    computer.set(Scenario {
        copilot_cli: None,
        ..signed_in()
    });
    for _ in 0..2 {
        let reason = copilot.models().await.err().unwrap();
        assert_eq!(reason.kind, ModelErrorKind::SignInNeeded);
    }
}

const STEPS: [&str; 6] = [
    "connect",
    "auth.getStatus",
    "models.list",
    "session.create",
    "session.provider.getEndpoint",
    // An incomplete list would look like a complete one.
    "gemini-4-neon",
];

#[tokio::test]
async fn a_runtime_that_ends_too_early_is_started_again_next_time() {
    for step in STEPS {
        let computer = Computer::new(Scenario {
            dies_at: Some(step.into()),
            ..signed_in()
        });
        let copilot = computer.copilot();

        let reason = copilot.models().await.err().unwrap();

        assert_eq!(reason.kind, ModelErrorKind::Unavailable, "{step}");
        assert!(
            reason
                .message
                .contains("panicked, and <hidden> must not get out"),
            "{reason}"
        );
        computer.set(signed_in());
        assert_eq!(copilot.models().await.unwrap().len(), 4, "{step}");
    }
}

#[tokio::test]
async fn a_runtime_that_hangs_is_not_waited_for() {
    for step in STEPS {
        let computer = Computer::new(Scenario {
            hangs_at: Some(step.into()),
            ..signed_in()
        });
        let copilot = Copilot::with_options(Options {
            patience: Duration::from_millis(500),
            ..computer.options()
        });

        let reason = copilot.models().await.err().unwrap();

        assert_eq!(
            reason.message, "The Copilot runtime doesn't answer.",
            "{step}"
        );
        assert_eq!(reason.kind, ModelErrorKind::Unavailable);
    }
}

#[tokio::test]
async fn another_kind_of_runtime_is_refused() {
    let computer = Computer::new(Scenario {
        protocol: 5,
        ..signed_in()
    });
    let reason = computer.copilot().models().await.err().unwrap();
    assert_eq!(reason.kind, ModelErrorKind::Protocol);
}

#[tokio::test]
async fn variables_meant_for_other_programs_are_not_used() {
    let computer = Computer::new(signed_in());
    let mut other = Command::new(env::current_exe().unwrap());
    other
        .args(["--exact", "copilot::with_variables", "--ignored"])
        .env(FOLDER, computer.folder.path())
        .env("GH_TOKEN", "gho_other")
        .env("github_token", "gho_other")
        .env("COPILOT_GITHUB_TOKEN", "gho_other")
        .env("COPILOT_HOME", "nowhere")
        .env("CAPI_HMAC_KEY", "x");
    let other = tokio::task::spawn_blocking(move || other.output().unwrap())
        .await
        .unwrap();

    assert!(other.status.success(), "{other:?}");
    let start = &computer.starts()[0];
    let mut variables: Vec<String> = serde_json::from_value(start["variables"].clone()).unwrap();
    variables.sort();
    assert_eq!(
        variables,
        [
            "COPILOT_ALLOW_GET_PROVIDER_ENDPOINT",
            "COPILOT_TELEMETRY_DISABLED"
        ]
    );
    assert_eq!(
        start["arguments"],
        json!(["--server", "--stdio", "--no-auto-update"])
    );
}

const FOLDER: &str = "KEDGE_TEST_FOLDER";

#[tokio::test]
#[ignore = "is started by variables_meant_for_other_programs_are_not_used"]
async fn with_variables() {
    let folder = env::var(FOLDER).unwrap();
    let copilot = Copilot::with_options(options(Path::new(&folder)));
    copilot.models().await.unwrap();
}

/// Somebody who signs in.
#[derive(Default)]
struct User {
    codes: Vec<DeviceCode>,
    allows_plain_text: bool,
}

#[async_trait]
impl SignIn for User {
    async fn show(&mut self, code: DeviceCode) {
        self.codes.push(code);
    }

    async fn allow_plain_text(&mut self) -> bool {
        self.allows_plain_text
    }
}

fn code() -> Value {
    json!({
        "kind": "device-code", "userCode": "ABCD-1234", "expiresIn": 899,
        "verificationUri": "https://github.com/login/device",
    })
}

fn completed(login: &str) -> Value {
    let account = json!({
        "accountId": format!("https://github.com:{login}"), "login": login,
        "host": "https://github.com", "kind": "gitHub", "supportsInference": true,
    });
    json!({"kind": "completed", "account": account})
}

fn failed(reason: &str, message: &str) -> Value {
    json!({"kind": "failed", "reason": reason, "message": message})
}

#[tokio::test]
async fn a_sign_in_belongs_to_kedge_alone() {
    let computer = Computer::new(Scenario {
        sign_in: vec![code(), completed("octo-kedge")],
        ..signed_in()
    });
    let copilot = computer.copilot();
    let of_copilot = account("octo-user", SignInSource::Copilot);
    assert_eq!(copilot.account().await.unwrap(), of_copilot);
    copilot.models().await.unwrap();

    let mut user = User::default();
    let own = copilot.sign_in(&mut user).await.unwrap();

    assert_eq!(own, account("octo-kedge", SignInSource::Kedge));
    let shown = DeviceCode {
        url: "https://github.com/login/device".into(),
        code: "ABCD-1234".into(),
        expires_in: Duration::from_secs(899),
    };
    assert_eq!(user.codes, [shown]);
    assert_eq!(computer.kept(), ["home"]);
    copilot.models().await.unwrap();
    assert_eq!(computer.starts().last().unwrap()["own"], true);

    copilot.sign_out().await.unwrap();

    assert_eq!(copilot.account().await.unwrap(), of_copilot);
    assert!(computer.kept().is_empty());
    let sign_outs = computer.calls("account.logout");
    let [sign_out] = &sign_outs[..] else {
        panic!("{sign_outs:?}");
    };
    assert_eq!(sign_out["own"], true);
    assert_eq!(
        sign_out["params"]["accountId"],
        "https://github.com:octo-kedge"
    );
    copilot.models().await.unwrap();
    assert_eq!(computer.starts().last().unwrap()["own"], false);
}

/// The keyring has only one entry for each account.
#[tokio::test]
async fn signing_out_leaves_the_entry_of_the_copilot_cli() {
    let computer = Computer::new(Scenario {
        sign_in: vec![completed("octo-user")],
        ..signed_in()
    });
    let copilot = computer.copilot();
    copilot.sign_in(&mut User::default()).await.unwrap();

    copilot.sign_out().await.unwrap();

    assert!(computer.calls("account.logout").is_empty());
    assert!(computer.kept().is_empty());
}

#[tokio::test]
async fn a_headless_server_has_neither_a_keyring_nor_always_a_network() {
    for github_cli in [None, Some("octo-gh")] {
        let server = Scenario {
            sign_in: vec![
                code(),
                json!({"kind": "plaintext-consent-required"}),
                completed("me"),
            ],
            copilot_cli: None,
            github_cli: github_cli.map(str::to_owned),
            keyring: false,
            ..signed_in()
        };
        let computer = Computer::new(server.clone());
        let copilot = computer.copilot();
        let mut user = User {
            allows_plain_text: true,
            ..User::default()
        };
        copilot.sign_in(&mut user).await.unwrap();
        let steps = computer.calls("account.authenticate.advance");
        assert_eq!(
            steps[2]["params"],
            json!({"flowId": "flow", "allowPlaintext": true})
        );

        computer.set(Scenario {
            offline: true,
            ..server.clone()
        });
        copilot.sign_out().await.unwrap();

        assert!(computer.kept().is_empty());
        computer.set(server);
        match (copilot.account().await, github_cli) {
            (Ok(left), Some(login)) => assert_eq!(left, account(login, SignInSource::GitHubCli)),
            (Err(reason), None) => assert_eq!(reason.kind, ModelErrorKind::SignInNeeded),
            (other, _) => panic!("{other:?}"),
        }
    }
}
#[tokio::test]
async fn a_failed_sign_in_changes_nothing() {
    let first = Scenario {
        sign_in: vec![completed("first")],
        ..signed_in()
    };
    let computer = Computer::new(first.clone());
    let copilot = computer.copilot();
    copilot.sign_in(&mut User::default()).await.unwrap();

    let sent = "GenericFailure, request failed: error sending request for url (https://github.com)";
    let offline = "The sign-in failed, because GitHub can't be reached.";
    for (step, kind, said) in [
        (
            failed("other", "The code gho_madeup has expired."),
            ModelErrorKind::SignInNeeded,
            "The sign-in failed: The code <hidden> has expired.",
        ),
        (failed("other", sent), ModelErrorKind::Connection, offline),
        (
            failed("github-verification-unavailable", "x"),
            ModelErrorKind::Connection,
            offline,
        ),
    ] {
        computer.set(Scenario {
            sign_in: vec![code(), step],
            ..first.clone()
        });
        let reason = copilot.sign_in(&mut User::default()).await.err().unwrap();
        assert_eq!((reason.kind, reason.message.as_str()), (kind, said));
        assert_eq!(computer.kept(), ["home"]);
        assert_eq!(copilot.account().await.unwrap().login, "first");
    }
}

#[tokio::test]
async fn a_sign_in_can_be_cancelled() {
    let computer = Computer::new(Scenario {
        hangs_at: Some("account.authenticate.advance".into()),
        ..signed_in()
    });
    let copilot = computer.copilot();
    let waiting = async {
        while computer.calls("account.authenticate.advance").is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let mut user = User::default();
    tokio::select! {
        end = copilot.sign_in(&mut user) => panic!("{end:?}"),
        () = waiting => {}
    }
    assert_eq!(computer.kept(), ["home-new"]);
    assert_eq!(copilot.account().await.unwrap().login, "octo-user");

    copilot.sign_out().await.unwrap();

    assert!(computer.kept().is_empty());
}
