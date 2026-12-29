//! Signing in and out.

use std::{env, fs, path::PathBuf, process::Command, time::Duration};

use sepulkit_models::copilot::{Account, Copilot, DeviceCode, Options, SignIn, SignInSource};
use serde_json::Value;
use tokio::{task::spawn_blocking, time::timeout};

use super::{
    copilot::{Computer, KEPT, options, signed_in},
    scenario::{ACCOUNT, Keyring, SCENARIO, Scenario},
    *,
};

fn account(login: &str, source: SignInSource) -> Account {
    Account {
        login: login.into(),
        host: "https://github.com".into(),
        source,
    }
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

fn code(expires_in: u64) -> Value {
    json!({
        "kind": "device-code", "userCode": "ABCD-1234", "expiresIn": expires_in,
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

async fn sign_in(computer: &Computer, copilot: &Copilot, login: &str) {
    computer.set(Scenario {
        sign_in: vec![code(899), completed(login)],
        ..signed_in()
    });
    let account = copilot.sign_in(&mut User::default()).await.unwrap();
    assert_eq!(account.login, login);
}

#[tokio::test]
async fn a_sign_in_belongs_to_sepulkit_alone() {
    let computer = Computer::new(Scenario {
        sign_in: vec![code(899), completed("octo-sepulkit")],
        ..signed_in()
    });
    let copilot = computer.copilot();
    let of_copilot = account("octo-user", SignInSource::Copilot);
    assert_eq!(copilot.account().await.unwrap(), of_copilot);
    copilot.models().await.unwrap();

    let mut user = User::default();
    let own = copilot.sign_in(&mut user).await.unwrap();

    assert_eq!(own, account("octo-sepulkit", SignInSource::Sepulkit));
    let shown = DeviceCode {
        url: "https://github.com/login/device".into(),
        code: "ABCD-1234".into(),
        expires_in: Duration::from_secs(899),
    };
    assert_eq!(user.codes, [shown]);
    assert_eq!(copilot.account().await.unwrap(), own);
    assert_eq!(computer.kept(), ["home"]);
    // The list isn't from the other account any more.
    let starts = computer.starts().len();
    copilot.models().await.unwrap();
    assert_eq!(computer.starts().len(), starts + 1);

    copilot.sign_out().await.unwrap();

    assert_eq!(copilot.account().await.unwrap(), of_copilot);
    assert_eq!(computer.keyring(), ["octo-user"]);
    assert!(computer.kept().is_empty());
}

/// The keyring has only one token for each account.
#[tokio::test]
async fn the_token_of_another_program_stays() {
    let computer = Computer::new(signed_in());
    let copilot = computer.copilot();
    sign_in(&computer, &copilot, "octo-user").await;

    copilot.sign_out().await.unwrap();

    let of_copilot = account("octo-user", SignInSource::Copilot);
    assert_eq!(copilot.account().await.unwrap(), of_copilot);
    assert!(computer.kept().is_empty());
}

#[tokio::test]
async fn a_new_sign_in_replaces_the_previous_one() {
    let computer = Computer::new(signed_in());
    let copilot = computer.copilot();
    for login in ["first", "second", "second"] {
        sign_in(&computer, &copilot, login).await;

        let mut expected = ["octo-user", login];
        expected.sort();
        assert_eq!(computer.keyring(), expected);
        assert_eq!(computer.kept(), ["home"]);
        assert_eq!(copilot.account().await.unwrap().login, login);
    }
}

/// A folder as Sepulkit leaves it if it gets killed.
fn leave_behind(computer: &Computer, name: &str, login: &str) {
    let folder = computer.folder.path().join(KEPT).join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(ACCOUNT), login).unwrap();
    let mut keyring = computer.keyring();
    keyring.push(login.into());
    computer.set_keyring(&keyring);
}

#[tokio::test]
async fn an_interrupted_sign_in_leaves_no_token() {
    for signs_in_again in [true, false] {
        let computer = Computer::new(signed_in());
        let copilot = computer.copilot();
        leave_behind(&computer, "home-new", "lost");
        leave_behind(&computer, "home-left-1", "lost-before");

        if signs_in_again {
            sign_in(&computer, &copilot, "octo-sepulkit").await;
            assert_eq!(computer.keyring(), ["octo-sepulkit", "octo-user"]);
            assert_eq!(computer.kept(), ["home"]);
        } else {
            copilot.sign_out().await.unwrap();
            assert_eq!(computer.keyring(), ["octo-user"]);
            assert!(computer.kept().is_empty());
        }
    }
}

#[tokio::test]
async fn a_failed_sign_in_leaves_no_token() {
    let computer = Computer::new(Scenario {
        sign_in: vec![json!({"kind": "failed", "reason": "other", "message": "", "saved": "lost"})],
        ..signed_in()
    });
    let copilot = computer.copilot();

    copilot.sign_in(&mut User::default()).await.unwrap_err();

    assert_eq!(computer.keyring(), ["octo-user"]);
    assert!(computer.kept().is_empty());
}

#[tokio::test]
async fn a_sign_in_that_does_not_even_start_leaves_nothing() {
    let computer = Computer::new(Scenario {
        dies_at: Some("connect".into()),
        ..signed_in()
    });
    let copilot = computer.copilot();
    copilot.sign_in(&mut User::default()).await.unwrap_err();
    assert!(computer.kept().is_empty());
}

#[tokio::test]
async fn an_interrupted_sign_out_is_finished_at_the_next_start() {
    let computer = Computer::new(signed_in());
    leave_behind(&computer, "home-former", "octo-sepulkit");

    let account = computer.copilot().account().await.unwrap();

    assert_eq!(account.source, SignInSource::Copilot);
    assert_eq!(computer.keyring(), ["octo-user"]);
    assert!(computer.kept().is_empty());
}

/// Otherwise the previous sign-in would come back after signing out. Only Windows refuses to move
/// a folder because somebody has opened a file in it.
#[cfg(windows)]
#[tokio::test]
async fn nobody_is_signed_out_while_the_previous_sign_in_is_in_the_way() {
    use std::os::windows::fs::OpenOptionsExt;

    let computer = Computer::new(signed_in());
    let copilot = computer.copilot();
    leave_behind(&computer, "home", "octo-sepulkit");
    leave_behind(&computer, "home-old", "previous");
    let file = computer.folder.path().join(KEPT).join("home-old");
    let file = file.join(ACCOUNT);
    let open = fs::OpenOptions::new().read(true).share_mode(0).open(file);

    copilot.sign_out().await.unwrap_err();
    assert_eq!(copilot.account().await.unwrap().login, "octo-sepulkit");

    drop(open.unwrap());
    copilot.sign_out().await.unwrap();
    assert!(computer.kept().is_empty());
    assert_eq!(computer.keyring(), ["octo-user"]);
}
/// Over SSH, the keyring of the desktop can't be reached.
#[tokio::test]
async fn a_token_that_cannot_be_removed_yet_is_not_forgotten() {
    let over_ssh = Scenario {
        sign_in: vec![
            json!({"kind": "plaintext-consent-required"}),
            completed("octo-sepulkit"),
        ],
        keyring: Keyring::Missing,
        ..signed_in()
    };
    let computer = Computer::new(signed_in());
    let copilot = computer.copilot();
    leave_behind(&computer, "home-new", "lost");
    leave_behind(&computer, "home", "octo-sepulkit");
    let mut user = User {
        allows_plain_text: true,
        ..User::default()
    };

    // The same account, but this time the token is in the folder.
    computer.set(over_ssh);
    copilot.sign_in(&mut user).await.unwrap();
    assert_eq!(computer.kept(), ["home", "home-left-1", "home-old"]);

    // It works for the current sign-in, although the others are still there.
    let reason = copilot.sign_out().await.unwrap_err();
    assert!(
        reason
            .message
            .starts_with("Can't remove the token from the keyring"),
        "{reason}"
    );
    assert_eq!(
        copilot.account().await.unwrap().source,
        SignInSource::Copilot
    );
    assert_eq!(computer.kept(), ["home-left-1", "home-left-2"]);

    computer.set(signed_in());
    copilot.sign_out().await.unwrap();
    assert_eq!(computer.keyring(), ["octo-user"]);
    assert!(computer.kept().is_empty());
}
#[tokio::test]
async fn a_sign_in_survives_if_its_replacement_is_interrupted() {
    let computer = Computer::new(signed_in());
    let copilot = computer.copilot();
    sign_in(&computer, &copilot, "octo-sepulkit").await;
    let kept = computer.folder.path().join(KEPT);
    fs::rename(kept.join("home"), kept.join("home-old")).unwrap();

    let own = account("octo-sepulkit", SignInSource::Sepulkit);
    assert_eq!(computer.copilot().account().await.unwrap(), own);
}

#[tokio::test]
async fn nobody_is_signed_out_while_the_token_is_still_there() {
    let computer = Computer::new(signed_in());
    let copilot = computer.copilot();
    sign_in(&computer, &copilot, "octo-sepulkit").await;
    computer.set(Scenario {
        keyring: Keyring::Locked,
        ..signed_in()
    });

    let reason = copilot.sign_out().await.unwrap_err();

    assert!(
        reason
            .message
            .starts_with("Can't remove the token from the keyring"),
        "{reason}"
    );
    assert_eq!(copilot.account().await.unwrap().login, "octo-sepulkit");
    assert_eq!(computer.kept(), ["home"]);
    computer.set(signed_in());
    copilot.sign_out().await.unwrap();
    assert_eq!(computer.keyring(), ["octo-user"]);
}

#[tokio::test]
async fn a_headless_server_has_neither_a_keyring_nor_always_a_network() {
    for github_cli in [None, Some("octo-gh")] {
        let server = Scenario {
            sign_in: vec![
                code(899),
                json!({"kind": "plaintext-consent-required"}),
                completed("me"),
            ],
            copilot_cli: None,
            github_cli: github_cli.map(str::to_owned),
            keyring: Keyring::Missing,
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
    let computer = Computer::new(signed_in());
    let copilot = computer.copilot();
    sign_in(&computer, &copilot, "first").await;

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
            sign_in: vec![code(899), step],
            ..signed_in()
        });
        let reason = copilot.sign_in(&mut User::default()).await.err().unwrap();
        assert_eq!((reason.kind, reason.message.as_str()), (kind, said));
        assert_eq!(computer.kept(), ["home"]);
        assert_eq!(copilot.account().await.unwrap().login, "first");
    }
}

/// The runtime should say when a code has expired. Perhaps it doesn't.
#[tokio::test]
async fn nobody_waits_forever_for_a_code() {
    let computer = Computer::new(Scenario {
        sign_in: vec![code(0), json!({"kind": "silence"})],
        ..signed_in()
    });
    let copilot = Copilot::with_options(Options {
        patience: Duration::from_millis(500),
        ..computer.options()
    });

    let reason = copilot.sign_in(&mut User::default()).await.unwrap_err();

    assert_eq!(reason.message, "The Copilot runtime doesn't answer.");
}

/// The user may need minutes for the code.
#[tokio::test]
async fn the_others_go_on_while_somebody_signs_in() {
    let computer = Computer::new(Scenario {
        hangs_at: Some("account.authenticate.advance".into()),
        ..signed_in()
    });
    let copilot = computer.copilot();
    let model = copilot.model("gpt-6-luna").await.unwrap();
    let waiting = async {
        while computer.calls("account.authenticate.advance").is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let others = async {
        waiting.await;
        copilot.renew(&model).await.unwrap();
        assert_eq!(copilot.account().await.unwrap().login, "octo-user");
        for refused in [
            copilot.sign_in(&mut User::default()).await.map(drop),
            copilot.sign_out().await.map(drop),
        ] {
            let reason = refused.unwrap_err();
            assert_eq!(reason.message, "Somebody is already signing in or out.");
        }
    };
    let mut user = User::default();
    tokio::select! {
        end = copilot.sign_in(&mut user) => panic!("{end:?}"),
        end = timeout(Duration::from_secs(120), others) => end.expect("they wait for the sign-in"),
    }

    // It's cancelled now.
    assert_eq!(computer.kept(), ["home-new"]);
    copilot.sign_out().await.unwrap();
    assert!(computer.kept().is_empty());
}

/// The others may be waiting for the runtime itself, which is a large download.
#[tokio::test]
async fn nobody_waits_if_there_is_nothing_to_sign_out() {
    let computer = Computer::new(Scenario {
        hangs_at: Some("auth.getStatus".into()),
        ..signed_in()
    });
    let copilot = computer.copilot();
    let sign_out = async {
        while computer.calls("auth.getStatus").is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!copilot.sign_out().await.unwrap());
    };
    tokio::select! {
        end = copilot.models() => panic!("{end:?}"),
        end = timeout(Duration::from_secs(120), sign_out) => end.expect("it waits for the others"),
    }
    assert_eq!(computer.starts().len(), 1);
}

const FOLDER: &str = "SEPULKIT_TEST_FOLDER";

#[tokio::test]
async fn variables_of_other_programs_only_say_where_they_keep_their_things() {
    let computer = Computer::new(signed_in());
    let moved = computer.folder.path().join("moved");
    fs::create_dir(&moved).unwrap();
    fs::write(moved.join(ACCOUNT), "octo-moved").unwrap();
    computer.set_keyring(&["octo-moved", "octo-user"].map(String::from));
    let mut other = Command::new(env::current_exe().unwrap());
    other
        .args(["--exact", "sign_in::with_variables", "--ignored"])
        .env(FOLDER, computer.folder.path())
        .env("GH_TOKEN", "gho_other")
        .env("github_token", "gho_other")
        .env("COPILOT_GITHUB_TOKEN", "gho_other")
        .env("COPILOT_HOME", moved)
        .env("CAPI_HMAC_KEY", "x");
    let other = spawn_blocking(move || other.output().unwrap())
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
            "COPILOT_HOME",
            "COPILOT_TELEMETRY_DISABLED"
        ]
    );
    assert_eq!(
        start["arguments"],
        json!(["--server", "--stdio", "--no-auto-update"])
    );
    assert_eq!(computer.keyring(), ["octo-moved", "octo-user"]);
}

#[tokio::test]
#[ignore = "is started by variables_of_other_programs_only_say_where_they_keep_their_things"]
async fn with_variables() {
    let folder = PathBuf::from(env::var(FOLDER).unwrap());
    let copilot = Copilot::with_options(options(&folder));
    let moved = account("octo-moved", SignInSource::Copilot);
    assert_eq!(copilot.account().await.unwrap(), moved);
    // Neither of these tokens is Sepulkit's, although it signs in with the same accounts.
    for login in ["octo-moved", "octo-user"] {
        let scenario = Scenario {
            sign_in: vec![completed(login)],
            ..signed_in()
        };
        fs::write(
            folder.join(SCENARIO),
            serde_json::to_vec(&scenario).unwrap(),
        )
        .unwrap();
        copilot.sign_in(&mut User::default()).await.unwrap();
        copilot.sign_out().await.unwrap();
    }
}
