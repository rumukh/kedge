//! The runtime and the model list.

use std::{fs, path::Path, time::Duration};

use sepulkit_models::copilot::{Copilot, Options};
use serde_json::Value;
use tempfile::TempDir;

use super::{
    replies::stream,
    scenario::{KEYRING, LOG, RELEASE, SCENARIO, Scenario},
    server::*,
    *,
};

/// A computer with the fake runtime.
pub struct Computer {
    pub folder: TempDir,
}

pub fn signed_in() -> Scenario {
    Scenario {
        protocol: 4,
        models: serde_json::from_str(include_str!("models.json")).unwrap(),
        url: "http://127.0.0.1:1".into(),
        tokens: vec!["gho_first".into(), "gho_second".into()],
        copilot_cli: Some("octo-user".into()),
        ..Scenario::default()
    }
}

impl Computer {
    pub fn new(scenario: Scenario) -> Self {
        logs::watch();
        let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        // A link, because Linux may refuse to start a program that was only just written.
        let program = env!("CARGO_BIN_EXE_fake-copilot-runtime");
        fs::hard_link(program, folder.path().join(PROGRAM)).unwrap();
        let computer = Self { folder };
        computer.set_keyring(scenario.copilot_cli.as_slice());
        computer.set(scenario);
        computer
    }

    pub fn set(&self, scenario: Scenario) {
        let scenario = serde_json::to_vec(&scenario).unwrap();
        fs::write(self.folder.path().join(SCENARIO), scenario).unwrap();
    }

    pub fn options(&self) -> Options {
        options(self.folder.path())
    }

    pub fn copilot(&self) -> Copilot {
        Copilot::with_options(self.options())
    }

    /// Everything that happened in the runtime.
    fn log(&self) -> Vec<Value> {
        let log = fs::read_to_string(self.folder.path().join(LOG)).unwrap_or_default();
        log.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn starts(&self) -> Vec<Value> {
        let log = self.log().into_iter();
        log.filter(|entry| !entry["start"].is_null())
            .map(|entry| entry["start"].clone())
            .collect()
    }

    pub fn calls(&self, method: &str) -> Vec<Value> {
        self.log()
            .into_iter()
            .filter(|entry| entry["call"] == method)
            .collect()
    }

    /// The logins that have a token in the keyring.
    pub fn keyring(&self) -> Vec<String> {
        let keyring = fs::read_to_string(self.folder.path().join(KEYRING)).unwrap();
        keyring.lines().map(str::to_owned).collect()
    }

    pub fn set_keyring(&self, logins: &[String]) {
        fs::write(self.folder.path().join(KEYRING), logins.join("\n")).unwrap();
    }

    /// The names of what Sepulkit keeps.
    pub fn kept(&self) -> Vec<String> {
        let kept = fs::read_dir(self.folder.path().join(KEPT));
        let kept = kept
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name());
        let mut kept: Vec<_> = kept.map(|name| name.into_string().unwrap()).collect();
        kept.sort();
        kept
    }
}

const PROGRAM: &str = "copilot-runtime.exe";
pub const KEPT: &str = "sepulkit";

pub fn options(folder: &Path) -> Options {
    Options {
        runtime: Some(folder.join(PROGRAM)),
        ..Options::new(folder.join(KEPT))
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
            max_request_bytes: Some(32 << 20),
            efforts: efforts.into(),
            accepts_images: true,
            accepts_audio: false,
            // Long requests cost the same.
            price_step: None,
            cache_minutes: Some(60),
            cache_minutes_from_start: None,
            cache_renews: true,
            short_cache_minutes: Some(5),
            new_effort_price: None,
            cache_prices: Some(CachePrices {
                found: credits(20),
                forgotten: credits(800),
            }),
            token_prices: None,
        }
    );
    let sizes = models[1..].iter().map(|model| model.info.max_request_bytes);
    let expected = [Some(32 << 20), Some(32 << 20), Some(5 << 20)];
    assert_eq!(sizes.collect::<Vec<_>>(), expected);
    // Haiku 4.5 has no price for an hour, and nobody knows it for Gemini.
    let minutes = models[1..].iter().map(|model| model.info.cache_minutes);
    assert_eq!(minutes.collect::<Vec<_>>(), [Some(5), Some(30), None]);
    let promised = models[1..].iter();
    let promised = promised.map(|model| model.info.cache_minutes_from_start);
    assert_eq!(promised.collect::<Vec<_>>(), [None, Some(720), None]);
    assert!(models[1..].iter().all(|model| !model.info.cache_renews));
    let short = models[1..]
        .iter()
        .map(|model| model.info.short_cache_minutes);
    assert_eq!(short.collect::<Vec<_>>(), [Some(5), None, None]);
    let steps = models[1..].iter().map(|model| model.info.price_step);
    let gpt = PriceStep {
        tokens: 272_000,
        input: 2.0,
        output: 1.5,
    };
    assert_eq!(steps.collect::<Vec<_>>(), [None, Some(gpt), None]);
    assert!(models[0].adaptive_thinking && !models[1].adaptive_thinking);
    let abilities = models.iter().map(|model| {
        let default = model.default_effort.as_deref();
        let can = [
            model.can_change_effort,
            model.has_cache_options,
            model.keeps_thoughts,
        ];
        (default, can)
    });
    assert_eq!(
        abilities.collect::<Vec<_>>(),
        [
            (Some("medium"), [true, false, true]),
            (None, [false, false, false]),
            (Some("medium"), [true, true, true]),
            (Some("medium"), [false, false, false]),
        ]
    );
    let prices = models.iter().map(|model| model.output_price);
    let expected = [2_000, 500, 600, 1_200].map(|price| Some(credits(price)));
    assert_eq!(prices.collect::<Vec<_>>(), expected);
    let prices = models.iter().map(|model| model.short_cache_price);
    let expected = [Some(credits(500)), Some(credits(125)), None, None];
    assert_eq!(prices.collect::<Vec<_>>(), expected);
    // One answer is enough for everything, and then the runtime has to go.
    copilot.model("gpt-6-luna").await.unwrap();
    copilot.models().await.unwrap();
    assert_eq!(computer.starts().len(), 1);
    assert_eq!(computer.log().last().unwrap()["end"], true);
    let unknown = copilot.model("auto").await.err().unwrap();
    assert_eq!(unknown.kind, ModelErrorKind::NoModel);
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

    let reply = read(provider.reply(request, MakeWay::default()).await.unwrap())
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
        longest_wait: Duration::from_secs(120),
        ..computer.options()
    });
    let count = copilot.models().await.unwrap().len();

    let offline = Scenario {
        offline: true,
        ..signed_in()
    };
    let nonsense = Scenario {
        models: json!({}),
        ..signed_in()
    };
    for trouble in [offline, nonsense] {
        computer.set(trouble);
        assert_eq!(copilot.models().await.unwrap().len(), count);
    }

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
async fn nobody_waits_long_for_a_newer_list() {
    let computer = Computer::new(signed_in());
    let copilot = Copilot::with_options(Options {
        refresh_after: Duration::ZERO,
        longest_wait: Duration::from_millis(100),
        ..computer.options()
    });
    copilot.models().await.unwrap();
    computer.set(Scenario {
        hangs_at: Some("models.list".into()),
        ..signed_in()
    });

    for _ in 0..5 {
        assert_eq!(copilot.models().await.unwrap().len(), 4);
    }

    // All of them together have asked only once, so the others don't have to wait long either.
    fs::write(computer.folder.path().join(RELEASE), "").unwrap();
    copilot.account().await.unwrap();
    assert_eq!(computer.starts().len(), 3);
}

/// It would look as if there were fewer models.
#[tokio::test]
async fn a_list_that_is_cut_short_by_the_network_is_no_list() {
    let mut scenario = signed_in();
    let models = scenario.models["models"].as_array_mut().unwrap();
    let mut model = models[1].clone();
    model["id"] = "offline".into();
    models.push(model);

    let reason = Computer::new(scenario)
        .copilot()
        .models()
        .await
        .err()
        .unwrap();

    assert_eq!(reason.kind, ModelErrorKind::Connection);
}
