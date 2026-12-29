//! The test: plays scenarios with real processes and checks what's left on disk. See docs/gates/self-handover.md.
//!
//! `gate list` lists the scenarios, `gate build` builds all versions they need. `gate [filter]...` plays the scenarios
//! whose name contains one of the filters, or all of them, and builds what's missing first.

mod check;
mod client;
mod rig;

use std::fs;
use std::io::Write;
use std::pin::pin;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use self_handover::journal::{Record, Stage};
use self_handover::store::{Next, Reply, Store};
use self_handover::{Settings, install, program_name};
use serde_json::{Map, Value, json};
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};

use client::Client;
use rig::{Result, Rig, Who, build, target};

const SOAK: usize = 50;

#[derive(Clone)]
enum Plan {
    Handover,
    Escape,
    /// `answer` is what the user says when asked: interrupt or not. Without one, nobody answers.
    Long {
        grace_ms: u64,
        command_ms: u64,
        answer: Option<bool>,
    },
    /// The user needs longer to decide than any limit of the supervisor allows for anything else.
    LongDecision,
    SameStep,
    Broken {
        build: &'static str,
        reason: &'static str,
    },
    NotAProgram,
    Damaged,
    /// Windows never comes back from starting the new version.
    StartHangs,
    /// The new version is fine, but waits 8 seconds for the disk while it's on probation. That's no reason to go back.
    SlowDisk,
    /// A process ends exactly at this point in its code.
    Kill {
        point: &'static str,
        build: &'static str,
        ends_on: &'static str,
    },
    /// Processes are killed from outside while the handover is at this stage.
    KillAt {
        stage: Stage,
        who: &'static [Who],
        ends_on: &'static str,
    },
    /// The host saves a prompt and dies before it can say so.
    LostAnswer {
        stage: Stage,
        ends_on: &'static str,
    },
    /// The model is in the middle of an answer. With a short grace period, the next version has to ask again.
    Thinking {
        grace_ms: u64,
        think_ms: u64,
    },
    SameVersion,
    TwoRequests,
    /// The new version passes its probation and crashes later, again and again.
    CrashLater,
    /// While on probation, the new version gets the next request. Then it dies.
    AskAgain,
    /// The host dies at this point during normal work. After that, a handover as usual.
    CrashFirst {
        point: &'static str,
    },
    /// The supervisor is replaced while sessions run. After that, a handover as usual.
    NewSupervisor,
    /// Someone starts a second host and a second supervisor by hand.
    Intruders,
    /// A session that nobody has looked at since an old handover request was left open in it.
    LateSession,
    /// The file of a session with unfinished work is damaged. Everything else must go on, updates included.
    DamagedSession,
    /// Something keeps locking random files for a moment, as a virus scanner might.
    #[cfg(windows)]
    RoughScanner,
    SelfBuild,
    ManySessions(usize),
    Soak {
        count: usize,
        high_priority: bool,
    },
    Chaos(usize),
    /// The host breaks a rule. Passes only if the checks notice.
    Caught {
        build: &'static str,
        complaint: &'static str,
    },
}

fn plans() -> Vec<(String, Plan)> {
    use Stage::{Draining, Preflight, Probation, Releasing, TakingOver};
    use Who::{New, Old, Supervisor};

    let mut plans = vec![
        ("handover".to_owned(), Plan::Handover),
        ("escape from the job".into(), Plan::Escape),
        (
            "long command ends in time".into(),
            Plan::Long {
                grace_ms: 60_000,
                command_ms: 6_000,
                answer: None,
            },
        ),
        (
            "long command, real 60 s, user waits".into(),
            Plan::Long {
                grace_ms: 60_000,
                command_ms: 66_000,
                answer: Some(false),
            },
        ),
        (
            "long command, user waits".into(),
            Plan::Long {
                grace_ms: 1_000,
                command_ms: 6_000,
                answer: Some(false),
            },
        ),
        (
            "long command, user interrupts".into(),
            Plan::Long {
                grace_ms: 1_000,
                command_ms: 60_000,
                answer: Some(true),
            },
        ),
        (
            "long command, nobody answers".into(),
            Plan::Long {
                grace_ms: 1_000,
                command_ms: 6_000,
                answer: None,
            },
        ),
        ("long command in the same step".into(), Plan::SameStep),
        ("long command, user decides late".into(), Plan::LongDecision),
        ("broken, not a program".into(), Plan::NotAProgram),
        ("broken, damaged file".into(), Plan::Damaged),
        ("broken, start never returns".into(), Plan::StartHangs),
        (
            "model is answering, ends in time".into(),
            Plan::Thinking {
                grace_ms: 60_000,
                think_ms: 4_000,
            },
        ),
        (
            "model is answering, asked again".into(),
            Plan::Thinking {
                grace_ms: 1_000,
                think_ms: 6_000,
            },
        ),
        ("handover to the running version".into(), Plan::SameVersion),
        ("two sessions ask at once".into(), Plan::TwoRequests),
        ("slow disk on probation".into(), Plan::SlowDisk),
        ("broken, crash after probation".into(), Plan::CrashLater),
        ("asks again, then the first one dies".into(), Plan::AskAgain),
        (
            "crash at host-indexed, then handover".into(),
            Plan::CrashFirst {
                point: "host-indexed",
            },
        ),
        (
            "crash at host-command-saved, then handover".into(),
            Plan::CrashFirst {
                point: "host-command-saved",
            },
        ),
        (
            "crash at host-result-saved, then handover".into(),
            Plan::CrashFirst {
                point: "host-result-saved",
            },
        ),
        ("new supervisor, then handover".into(), Plan::NewSupervisor),
        ("second host and supervisor".into(), Plan::Intruders),
        ("session opened late, old request".into(), Plan::LateSession),
        ("damaged session file".into(), Plan::DamagedSession),
        #[cfg(windows)]
        ("rough virus scanner".into(), Plan::RoughScanner),
        ("self build".into(), Plan::SelfBuild),
        ("many sessions".into(), Plan::ManySessions(250)),
        (
            "ten in a row, normal priority".into(),
            Plan::Soak {
                count: 10,
                high_priority: false,
            },
        ),
        (
            "ten in a row, high priority".into(),
            Plan::Soak {
                count: 10,
                high_priority: true,
            },
        ),
        (
            "soak".into(),
            Plan::Soak {
                count: SOAK,
                high_priority: false,
            },
        ),
        ("chaos".into(), Plan::Chaos(100)),
        (
            "caught, runs a command again".into(),
            Plan::Caught {
                build: "wrong-reruns",
                complaint: "ran 2 times",
            },
        ),
        (
            "caught, forgets a prompt".into(),
            Plan::Caught {
                build: "wrong-forgets",
                complaint: "was acknowledged and is lost",
            },
        ),
        (
            "caught, accepts a prompt twice".into(),
            Plan::Caught {
                build: "wrong-repeats",
                complaint: "was never sent",
            },
        ),
    ];
    for (build, reason) in [
        ("crash-at-start", "crash at start"),
        ("hang-at-start", "didn't report in time"),
        ("unhealthy", "the health check fails"),
        ("hang-in-takeover", "didn't take over in time"),
        ("crash-soon", "crash soon after taking over"),
        ("hang-soon", "its main loop hangs"),
    ] {
        plans.push((format!("broken, {build}"), Plan::Broken { build, reason }));
    }

    for point in [
        "supervisor-before-requested",
        "supervisor-after-requested",
        "supervisor-before-preflight",
        "supervisor-after-preflight",
        "supervisor-host-started",
        "supervisor-host-saved",
        "supervisor-before-draining",
        "supervisor-after-draining",
        "supervisor-before-releasing",
        "supervisor-after-releasing",
        "supervisor-before-takingover",
        "supervisor-after-takingover",
        "supervisor-before-probation",
        "supervisor-after-probation",
        "supervisor-before-finished",
        "supervisor-after-finished",
        "host-handover-saved",
        "old-draining",
        "old-releasing",
        "old-closed",
    ] {
        plans.push((
            format!("kill at {point}"),
            Plan::Kill {
                point,
                build: "next",
                ends_on: "v2",
            },
        ));
    }
    for point in ["new-ready", "new-locked", "new-opened", "new-serving"] {
        plans.push((
            format!("kill at {point}"),
            Plan::Kill {
                point,
                build: "next",
                ends_on: "v1",
            },
        ));
    }
    // The way back must survive a kill as well.
    for point in [
        "supervisor-before-rollingback",
        "supervisor-after-rollingback",
        "supervisor-before-finished",
        "supervisor-after-finished",
    ] {
        plans.push((
            format!("kill at {point}, going back"),
            Plan::Kill {
                point,
                build: "unhealthy",
                ends_on: "v1",
            },
        ));
    }

    let all: &[Who] = &[Supervisor, Old, New];
    for (stage, who, ends_on) in [
        (Preflight, &[Supervisor] as &[Who], "v2"),
        (Preflight, &[Old], "v2"),
        (Preflight, &[New], "v1"),
        (Preflight, all, "v2"),
        (Draining, &[Supervisor], "v2"),
        (Draining, &[Old], "v2"),
        (Draining, &[New], "v1"),
        (Draining, &[Supervisor, Old], "v2"),
        (Draining, all, "v1"),
        (Releasing, all, "v1"),
        (TakingOver, all, "v1"),
        (Probation, &[Supervisor], "v2"),
        (Probation, &[New], "v1"),
        (Probation, all, "v1"),
    ] {
        plans.push((
            format!("kill {who:?} while {stage:?}"),
            Plan::KillAt {
                stage,
                who,
                ends_on,
            },
        ));
    }
    plans.push((
        "lost answer from the old host".into(),
        Plan::LostAnswer {
            stage: Preflight,
            ends_on: "v2",
        },
    ));
    plans.push((
        "lost answer from the new host".into(),
        Plan::LostAnswer {
            stage: Probation,
            ends_on: "v1",
        },
    ));
    plans
}

fn main() -> ExitCode {
    let mut filters: Vec<String> = std::env::args().skip(1).collect();
    let plans = plans();
    let only_build = filters.first().is_some_and(|filter| filter == "build");
    if only_build {
        filters.clear();
    }
    if filters.first().is_some_and(|filter| filter == "list") {
        plans.iter().for_each(|(name, _)| println!("{name}"));
        return ExitCode::SUCCESS;
    }
    let chosen: Vec<_> = plans
        .iter()
        .filter(|(name, _)| {
            filters.is_empty() || filters.iter().any(|filter| name.contains(filter))
        })
        .collect();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build();
    let result = prepare(&chosen).and_then(|()| {
        if only_build {
            return Ok(true);
        }
        let runtime = runtime?;
        let mut failed = Vec::new();
        for (name, plan) in &chosen {
            if !runtime.block_on(run(name, plan))? {
                failed.push(name.as_str());
            }
        }
        println!(
            "{} of {} scenarios passed",
            chosen.len() - failed.len(),
            chosen.len()
        );
        failed.iter().for_each(|name| println!("FAILED {name}"));
        Ok(failed.is_empty())
    });
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("the test itself failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn prepare(chosen: &[&(String, Plan)]) -> Result<()> {
    let mut versions: Vec<(String, &str)> = [
        ("base", "base"),
        ("next", "next"),
        ("crash-at-start", "crash-at-start"),
        ("hang-at-start", "hang-at-start"),
        ("unhealthy", "unhealthy"),
        ("hang-in-takeover", "hang-in-takeover"),
        ("crash-soon", "crash-soon"),
        ("hang-soon", "hang-soon"),
        ("crash-later", "crash-later"),
        ("wrong-reruns", "wrong-reruns"),
        ("wrong-forgets", "wrong-forgets"),
        ("wrong-repeats", "wrong-repeats"),
    ]
    .map(|(name, flavour)| (name.to_owned(), flavour))
    .into();
    let many = chosen
        .iter()
        .filter_map(|(_, plan)| {
            if let Plan::Soak { count, .. } = plan {
                Some(*count)
            } else {
                None
            }
        })
        .max();
    versions.extend((1..=many.unwrap_or(0)).map(|number| (format!("n{number}"), "next")));
    build(&versions)
}

/// Plays one scenario, then stops everything without warning and checks what's on disk.
async fn run(name: &str, plan: &Plan) -> Result<bool> {
    let mut settings = Settings {
        probation_ms: 1_500,
        ping_ms: 200,
        ..Settings::default()
    };
    let mut limit = 180;
    match plan {
        Plan::Long { grace_ms, .. } => settings.grace_ms = *grace_ms,
        Plan::Broken { .. } => (settings.preflight_ms, settings.takeover_ms) = (15_000, 5_000),
        Plan::Thinking { grace_ms, .. } => settings.grace_ms = *grace_ms,
        Plan::StartHangs => settings.preflight_ms = 5_000,
        Plan::LongDecision => {
            (settings.preflight_ms, settings.takeover_ms) = (12_000, 6_000);
            (settings.grace_ms, settings.ping_ms) = (1_000, 10);
        }
        Plan::AskAgain => settings.probation_ms = 20_000,
        Plan::Soak { high_priority, .. } => {
            (settings.probation_ms, settings.high_priority, limit) = (1_000, *high_priority, 1_800);
        }
        Plan::Chaos(_) => (settings.probation_ms, limit) = (1_000, 7_200),
        _ => {}
    }
    let start = Instant::now();
    let rig = Rig::new(name, settings)?;
    if let Plan::Caught { build, .. } = plan {
        fs::remove_dir_all(rig.root.version("v1"))?;
        rig.install("v1", build)?;
    }
    if let Plan::ManySessions(count) = plan {
        fill(&rig, *count)?;
    }
    if let Plan::DamagedSession = plan {
        fs::write(
            rig.root.sessions().join("broken.db"),
            "this was a session once. ".repeat(1000),
        )?;
    }
    rig.start_supervisor();
    // The second one only watches, like the same session open on another device.
    let (client, viewer) = (rig.client(), rig.client());
    for session in ["agent", "other", "typing", "long"] {
        client.follow(session);
        viewer.follow(session);
    }

    let mut metrics = Map::new();
    let mut problems = Vec::new();
    match timeout(
        Duration::from_secs(limit),
        play(&rig, plan, &client, &mut metrics),
    )
    .await
    {
        // Typing may have left a queue behind. Every prompt in it must run as well.
        Ok(Ok(())) => {
            let patience = if matches!(plan, Plan::Caught { .. }) {
                0
            } else {
                180
            };
            if let Err(error) = rig
                .until("everything typed is done", patience, || {
                    client.seen().open() == 0
                })
                .await
            {
                problems.push(error.to_string());
            }
        }
        Ok(Err(error)) => problems.push(error.to_string()),
        Err(_) => problems.push(format!("not done after {limit} s")),
    }
    let load = rig.load();
    let retries = rig.retries();
    let seen = [client.stop(), viewer.stop()];
    rig.pull_the_plug()?;
    let (totals, broken) = check::check(&rig.root, &seen)?;
    problems.extend(broken);
    if let Plan::Caught { complaint, .. } = plan {
        let caught = problems.iter().any(|problem| problem.contains(complaint));
        problems = if caught {
            Vec::new()
        } else {
            vec![format!("the checks didn't notice: {problems:?}")]
        };
    }

    let seconds = start.elapsed().as_secs_f32();
    let ok = problems.is_empty();
    let record = json!({
        "scenario": name, "ok": ok, "seconds": seconds, "cpu_load": load, "problems": problems,
        "totals": totals, "file_retries": retries, "metrics": metrics,
    });
    let results = target()?.join("gate").join("results.jsonl");
    writeln!(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(results)?,
        "{record}"
    )?;

    println!(
        "{} {name} ({seconds:.1} s, CPU {:.0} %) {}",
        if ok { "ok    " } else { "FAILED" },
        load * 100.0,
        brief(&metrics)
    );
    if ok {
        self_handover::retry("clean up", || fs::remove_dir_all(&rig.root.0))?;
    } else {
        problems
            .iter()
            .take(20)
            .for_each(|problem| println!("         {problem}"));
        println!(
            "         kept: {}",
            rig.root.0.file_name().unwrap_or_default().display()
        );
    }
    Ok(ok)
}

fn brief(metrics: &Map<String, Value>) -> String {
    let text = |(name, value): (&String, &Value)| match value {
        Value::Array(_) => None,
        Value::String(text) => Some(format!("{name}: {text}")),
        Value::Object(parts) => Some(format!(
            "{name}: {}",
            parts
                .iter()
                .map(|(part, value)| format!("{part} {value}"))
                .collect::<Vec<_>>()
                .join(" ")
        )),
        _ => Some(format!("{name}: {value}")),
    };
    metrics
        .iter()
        .filter_map(text)
        .collect::<Vec<_>>()
        .join("; ")
}

async fn play(
    rig: &Rig,
    plan: &Plan,
    client: &Client,
    metrics: &mut Map<String, Value>,
) -> Result<()> {
    rig.until("the first host", 60, || !client.seen().links.is_empty())
        .await?;
    let busy: &[&str] = &["probe effect && probe sleep 40"];
    client.prompt("other", &script(&[busy; 10]));

    let ask: &[&str] = &["probe effect && sepulkit handover v2"];
    let quick: &[&str] = &["probe effect"];
    match plan {
        Plan::Handover => {
            rig.install("v2", "next")?;
            while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick, quick]));
                settle(rig, client, 1).await
            })
            .await?;
            expect(rig, client, "v2", "")?;
            continued(client)?;
        }
        Plan::Escape => {
            let escape = if cfg!(windows) {
                "probe effect && probe escape escaped 500"
            } else {
                "probe effect"
            };
            client.prompt(
                "agent",
                &script(&[&[escape, "probe effect && probe detach detached 500"]]),
            );
            rig.until("the commands", 60, || client.seen().open() == 0)
                .await?;
            sleep(Duration::from_millis(1500)).await;
            // On Linux a command can leave its group on purpose. A process that is just detached can't.
            let refused = cfg!(not(windows))
                || client.seen().has("agent", |event| {
                    event.kind == "call_finished"
                        && event.body["result"]["output"]
                            .to_string()
                            .contains("escape refused: error 5")
                });
            let escaped = check::ledger(&rig.root)
                .keys()
                .any(|label| label == "escaped" || label == "detached");
            if !refused || escaped {
                return Err(format!(
                    "escape refused: {refused}, something survived the command: {escaped}"
                )
                .into());
            }
        }
        Plan::Long {
            grace_ms,
            command_ms,
            answer,
        } => {
            rig.install("v2", "next")?;
            let long =
                format!("probe effect && probe sleep {command_ms} && probe effect long-done");
            client.prompt("long", &script(&[&[long.as_str()], quick]));
            rig.until("the long command", 60, || started(client, "long"))
                .await?;
            let asked_at = Instant::now();
            let played = while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick]));
                if grace_ms < command_ms {
                    rig.until("the question", grace_ms / 1000 + 60, || {
                        !client.seen().questions.is_empty()
                    })
                    .await?;
                    let question = client.seen().questions[0].clone();
                    metrics.insert(
                        "question_after_ms".into(),
                        json!((question.at - asked_at).as_millis() as u64),
                    );
                    if question.commands.len() != 1 || question.commands[0].session != "long" {
                        return Err(format!(
                            "asked about the wrong commands: {:?}",
                            question.commands
                        )
                        .into());
                    }
                    if let Some(interrupt) = answer {
                        client.decide(&question.swap, *interrupt);
                    }
                }
                settle(rig, client, 1).await
            })
            .await;
            played?;
            expect(rig, client, "v2", "")?;
            continued(client)?;
            let done = check::ledger(&rig.root)
                .get("long-done")
                .copied()
                .unwrap_or(0);
            let interrupted = *answer == Some(true);
            if done != usize::from(!interrupted)
                || client
                    .seen()
                    .has("long", |event| event.kind == "call_interrupted")
                    != interrupted
            {
                return Err(format!("the long command came to its end {done} times").into());
            }
        }
        Plan::LongDecision => {
            rig.install("v2", "next")?;
            client.prompt(
                "long",
                &script(&[
                    &["probe effect && probe sleep 24000 && probe effect long-done"],
                    quick,
                ]),
            );
            rig.until("the long command", 60, || started(client, "long"))
                .await?;
            while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick]));
                rig.until("the question", 60, || !client.seen().questions.is_empty())
                    .await?;
                let question = client.seen().questions[0].clone();
                sleep(Duration::from_secs(20)).await;
                client.decide(&question.swap, false);
                settle(rig, client, 1).await
            })
            .await?;
            expect(rig, client, "v2", "")?;
            continued(client)?;
            if check::ledger(&rig.root).get("long-done") != Some(&1) {
                return Err("the long command didn't come to its end".into());
            }
        }
        Plan::SameStep => {
            rig.install("v2", "next")?;
            let long = "probe effect && probe sleep 4000 && probe effect long-done";
            while_typing(client, async {
                client.prompt("agent", &script(&[&[long, ask[0]], quick]));
                settle(rig, client, 1).await
            })
            .await?;
            expect(rig, client, "v2", "")?;
            continued(client)?;
            if check::ledger(&rig.root).get("long-done") != Some(&1) {
                return Err("the long command didn't come to its end".into());
            }
        }
        Plan::Broken { build, reason } => {
            rig.install("v2", build)?;
            while_typing(client, async {
                // If the bad version gets to run this step, the command dies with it.
                client.prompt(
                    "agent",
                    &script(&[ask, &["probe effect && probe sleep 4000"], quick]),
                );
                settle(rig, client, 1).await
            })
            .await?;
            expect(rig, client, "v1", reason)?;
            let seen = client.seen();
            let by_bad_version =
                seen.links
                    .iter()
                    .filter(|link| link.version == "v2")
                    .map(|link| {
                        let while_linked =
                            |at| at > link.up && link.down.is_none_or(|down| at < down);
                        seen.prompts
                            .values()
                            .filter_map(|sent| sent.accepted.as_ref())
                            .filter(|accepted| while_linked(accepted.at))
                            .count()
                    });
            metrics.insert(
                "prompts_accepted_by_bad_version".into(),
                json!(by_bad_version.sum::<usize>()),
            );
            // The bad version has changed the files by then. The old one must have gone on with them.
            let from_bad = |event: &self_handover::proto::Event| event.build == *build;
            let events = seen.events.values().flatten();
            let written = events.clone().filter(|event| from_bad(event)).count();
            metrics.insert("events_written_by_bad_version".into(), json!(written));
            let continued = seen.events.values().any(|events| {
                events
                    .iter()
                    .skip_while(|event| !from_bad(event))
                    .any(|event| event.build == "base")
            });
            if ["unhealthy", "crash-soon", "hang-soon"].contains(build) && !continued {
                return Err("the old version didn't have to continue after the bad one, so this proves nothing".into());
            }
        }
        Plan::Thinking { grace_ms, think_ms } => {
            rig.install("v2", "next")?;
            let thoughtful =
                json!({"steps": [{"think_ms": think_ms, "commands": quick}]}).to_string();
            client.prompt("long", &thoughtful);
            rig.until("the model starts", 60, || {
                client
                    .seen()
                    .has("long", |event| event.kind == "prompt_started")
            })
            .await?;
            while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick]));
                settle(rig, client, 1).await
            })
            .await?;
            expect(rig, client, "v2", "")?;
            continued(client)?;
            let answered_by_new = client.seen().has("long", |event| {
                event.kind == "reply"
                    && event.build == "next"
                    && event.body["reply"]["think_ms"] == *think_ms
            });
            if answered_by_new != (grace_ms < think_ms) {
                return Err(format!("the new version asked the model: {answered_by_new}").into());
            }
        }
        Plan::SameVersion => {
            client.prompt(
                "agent",
                &script(&[&["probe effect && sepulkit handover v1"], quick]),
            );
            while_typing(client, settle(rig, client, 1)).await?;
            if rig.finished() != [(true, String::new())]
                || rig.current() != "v1"
                || client.seen().links.len() != 1
            {
                return Err("something changed".into());
            }
        }
        Plan::TwoRequests => {
            rig.install("v2", "next")?;
            rig.install("v3", "next")?;
            while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick]));
                client.prompt(
                    "long",
                    &script(&[&["probe effect && sepulkit handover v3"], quick]),
                );
                settle(rig, client, 2).await
            })
            .await?;
            let arrived = |session: &str| {
                client
                    .seen()
                    .has(session, |event| event.kind == "handover_arrived")
            };
            if rig.finished().iter().any(|(ok, _)| !ok) || !arrived("agent") || !arrived("long") {
                return Err(format!("not both arrived: {:?}", rig.finished()).into());
            }
        }
        Plan::CrashLater => {
            rig.install("v2", "crash-later")?;
            while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick]));
                rig.until("the old version to come back", 120, || {
                    rig.current() == "v1" && rig.finished().len() == 1
                })
                .await?;
                settle(rig, client, 1).await?;
                rig.until("the agent to be told", 60, || {
                    client.seen().has("agent", |event| {
                        event.kind == "handover_undone"
                            && event.body["notice"]
                                .as_str()
                                .is_some_and(|notice| notice.contains("crash after probation"))
                    })
                })
                .await
            })
            .await?;
            if rig.finished() != [(true, String::new())]
                || client
                    .seen()
                    .links
                    .last()
                    .is_none_or(|link| link.version != "v1")
            {
                return Err(format!("not back on v1: {:?}", rig.finished()).into());
            }
        }
        Plan::SlowDisk => {
            rig.install("v2", "next")?;
            rig.arm("disk-stalls")?;
            while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick, quick]));
                settle(rig, client, 1).await
            })
            .await?;
            expect(rig, client, "v2", "")?;
            let probation = rig
                .stages()
                .iter()
                .find(|(name, _)| *name == "probation")
                .map_or(0, |(_, ms)| *ms);
            if !rig.was_hit("disk-stalls") || probation < 7_000 {
                return Err(format!(
                    "probation took {probation} ms, so the disk wasn't slow and this proves nothing"
                )
                .into());
            }
        }
        Plan::AskAgain => {
            rig.install("v2", "next")?;
            rig.install("v3", "next")?;
            while_typing(client, async {
                client.prompt(
                    "agent",
                    &script(&[ask, &["probe effect && sepulkit handover v3"], quick]),
                );
                rig.until("the second request", 60, || {
                    rig.journal()
                        .iter()
                        .filter(|entry| matches!(entry.record, Record::Requested { .. }))
                        .count()
                        == 2
                })
                .await?;
                if !rig.kill(Who::New) {
                    return Err("the new version wasn't there to be killed".into());
                }
                rig.until("both handovers end", 90, || rig.finished().len() == 2)
                    .await?;
                settle(rig, client, 2).await
            })
            .await?;
            let ended: Vec<bool> = rig.finished().iter().map(|(ok, _)| *ok).collect();
            let told = |kind: &str, version: &str| {
                client.seen().has("agent", |event| {
                    event.kind == kind && event.body["version"] == version
                })
            };
            if ended != [false, true]
                || rig.current() != "v3"
                || !told("handover_undone", "v2")
                || !told("handover_arrived", "v3")
            {
                return Err(format!(
                    "ended: {ended:?} on {}, told: {}, {}",
                    rig.current(),
                    told("handover_undone", "v2"),
                    told("handover_arrived", "v3")
                )
                .into());
            }
        }
        Plan::CrashFirst { point } => {
            rig.install("v2", "next")?;
            rig.arm(point)?;
            while_typing(client, async {
                let work: &[&str] = &["probe effect && probe sleep 200"];
                client.prompt("long", &script(&[work; 3]));
                rig.until("the crash", 60, || {
                    rig.was_hit(point) && client.seen().links.len() > 1
                })
                .await?;
                client.prompt("agent", &script(&[ask, quick]));
                settle(rig, client, 1).await
            })
            .await?;
            expect(rig, client, "v2", "")?;
            continued(client)?;
        }
        Plan::NewSupervisor => {
            rig.install("v2", "next")?;
            let folder = rig.root.0.join("supervisor-2");
            fs::create_dir(&folder)?;
            let name = program_name("sepulkit-supervisor");
            fs::copy(
                rig.root.0.join("supervisor").join(&name),
                folder.join(&name),
            )?;
            let arguments = ["--root".to_owned(), rig.root.0.display().to_string()];
            while_typing(client, async {
                client.prompt(
                    "long",
                    &script(&[&["probe effect && probe sleep 3000 && probe effect long-done"]]),
                );
                rig.until("the long command", 60, || started(client, "long"))
                    .await?;
                rig.kill(Who::Supervisor);
                let replacement = rig.launch(&folder.join(&name), &arguments, "supervisor-2")?;
                rig.until("the new supervisor", 30, || {
                    rig.find(Who::Supervisor)
                        .is_some_and(|now| now.pid == replacement.pid)
                })
                .await?;
                client.prompt("agent", &script(&[ask, quick]));
                settle(rig, client, 1).await?;
                if replacement.wait(Some(Duration::ZERO)).is_some() {
                    return Err("the new supervisor didn't stay".into());
                }
                Result::Ok(())
            })
            .await?;
            expect(rig, client, "v2", "")?;
            continued(client)?;
            if check::ledger(&rig.root).get("long-done") != Some(&1)
                || client.seen().links.len() != 2
            {
                return Err("replacing the supervisor disturbed the sessions".into());
            }
        }
        Plan::Intruders => {
            let supervisor = rig
                .root
                .0
                .join("supervisor")
                .join(program_name("sepulkit-supervisor"));
            let root = ["--root".to_owned(), rig.root.0.display().to_string()];
            let second = rig.launch(&supervisor, &root, "second-supervisor")?;
            let mut arguments = root.to_vec();
            arguments.extend(
                ["--instance", "intruder", "--version", "v1", "--supervisor"].map(str::to_owned),
            );
            arguments.push(supervisor.display().to_string());
            let intruder = rig.launch(&rig.root.host_program("v1"), &arguments, "intruder")?;
            while_typing(client, sleep(Duration::from_secs(13))).await;
            let left = second.wait(Some(Duration::ZERO));
            let active = client.seen().links.len();
            intruder.kill();
            let log = fs::read_to_string(rig.root.log("intruder"))?;
            if left != Some(0) || active != 1 || log.contains("TOOK OVER") {
                return Err(format!(
                    "second supervisor ended with {left:?}, client saw {active} hosts, intruder: {log}"
                )
                .into());
            }
        }
        Plan::DamagedSession => {
            rig.install("v2", "next")?;
            while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick]));
                settle(rig, client, 1).await
            })
            .await?;
            expect(rig, client, "v2", "")?;
            continued(client)?;
            // The checks at the end can't read it either.
            fs::remove_file(rig.root.sessions().join("broken.db"))?;
        }
        Plan::LateSession => {
            // Written behind the host's back, so it isn't in the index.
            let mut store = Store::open(&rig.root.sessions().join("late.db"))?;
            store.accept("f-late", "hello")?;
            if let Next::Ask { prompt, .. } = store.next_step()? {
                store.save_reply(&prompt, &Reply::default())?;
            }
            store.save_handover("swap-left-open", "f-late.1.0", "v9")?;
            drop(store);
            client.follow("late");
            client.prompt("late", "are you there?");
            rig.until("an answer", 60, || client.seen().open_in(&["late"]) == 0)
                .await?;
            if !client
                .seen()
                .has("late", |event| event.kind == "handover_undone")
            {
                return Err("the session was never told how its handover ended".into());
            }
        }
        #[cfg(windows)]
        Plan::RoughScanner => {
            let scanner = rough_scanner(rig.root.0.clone());
            let versions: Vec<String> = (1..=5).map(|number| format!("r{number}")).collect();
            for version in &versions {
                rig.install(version, "next")?;
            }
            let steps: Vec<Value> = versions
                .iter()
                .map(|version| json!({"commands": [format!("probe effect && sepulkit handover {version}")]}))
                .collect();
            let played = while_typing(client, async {
                client.prompt("agent", &json!({"steps": steps}).to_string());
                rig.until("the agent is done", 120, || {
                    client.seen().open_in(&["agent", "other"]) == 0 && rig.is_settled()
                })
                .await
            })
            .await;
            // The first one to be replaced. Versions that never ran must stay.
            let old = rig.root.version("v1");
            let gone = rig
                .until("old versions are deleted", 60, || !old.exists())
                .await;
            metrics.insert("locks_held".into(), json!(scanner()));
            metrics.insert("operations_repeated".into(), json!(rig.retries().len()));
            played?;
            gone?;
            // If the scanner locks `sepulkit` itself, the shell can't start it. The agent is told, and that's fine.
            metrics.insert("handovers".into(), json!(rig.finished().len()));
            if rig.finished().iter().any(|(ok, _)| !ok) || rig.finished().len() < 3 {
                return Err(format!("not every handover worked: {:?}", rig.finished()).into());
            }
            if rig.retries().is_empty() {
                return Err("nothing had to be repeated, so this proves nothing".into());
            }
        }
        Plan::Caught { .. } => {
            let long: &[&str] = &["probe effect && probe sleep 3000"];
            client.prompt("agent", &script(&[long, quick]));
            while_typing(client, async {
                rig.until("the long command", 60, || {
                    !check::ledger(&rig.root).is_empty() && started(client, "agent")
                })
                .await?;
                sleep(Duration::from_millis(1500)).await;
                rig.arm("host-prompt-saved")?;
                rig.until("the host to die and come back", 60, || {
                    client.seen().links.len() > 1
                })
                .await?;
                sleep(Duration::from_secs(5)).await;
                Result::Ok(())
            })
            .await?;
            // The backlog can't be emptied: this host loses prompts or runs them twice.
            return Ok(());
        }
        Plan::NotAProgram => {
            let folder = rig.root.0.join("fake");
            fs::create_dir(&folder)?;
            let program = folder.join(program_name("sepulkit-host"));
            fs::write(&program, "this isn't a program")?;
            install(&rig.root, "v2", &[program])?;
            client.prompt("agent", &script(&[ask, quick]));
            while_typing(client, settle(rig, client, 1)).await?;
            expect(
                rig,
                client,
                "v1",
                if cfg!(windows) {
                    "couldn't be started"
                } else {
                    "it ended with code 0x7e"
                },
            )?;
        }
        Plan::StartHangs => {
            rig.install("v2", "next")?;
            rig.arm("supervisor-start-hangs")?;
            client.prompt("agent", &script(&[ask, quick]));
            while_typing(client, settle(rig, client, 1)).await?;
            expect(rig, client, "v1", "didn't report in time")?;
            if !rig.was_hit("supervisor-start-hangs") {
                return Err("the start didn't hang, so this proves nothing".into());
            }
        }
        Plan::Damaged => {
            rig.install("v2", "next")?;
            let program = rig.root.host_program("v2");
            let mut content = fs::read(&program)?;
            content.truncate(content.len() / 2);
            fs::write(&program, content)?;
            client.prompt("agent", &script(&[ask, quick]));
            settle(rig, client, 0).await?;
            let refused = client.seen().has("agent", |event| {
                event.kind == "call_finished"
                    && event.body["result"]["output"]
                        .to_string()
                        .contains("doesn't match the manifest")
            });
            if !refused || rig.current() != "v1" {
                return Err("the damaged version wasn't refused".into());
            }
        }
        Plan::Kill {
            point,
            build,
            ends_on,
        } => {
            rig.install("v2", build)?;
            rig.arm(point)?;
            while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick, quick]));
                settle(rig, client, 1).await
            })
            .await?;
            // The last kill points come after the end of the handover.
            rig.until("the kill point, without it this proves nothing", 10, || {
                rig.was_hit(point)
            })
            .await?;
            rig.until("a supervisor", 30, || rig.find(Who::Supervisor).is_some())
                .await?;
            expect(rig, client, ends_on, "")?;
        }
        Plan::KillAt {
            stage,
            who,
            ends_on,
        } => {
            rig.install("v2", "next")?;
            if *stage == Stage::Draining {
                // Keeps the handover at this stage for a while.
                client.prompt(
                    "long",
                    &script(&[&["probe effect && probe sleep 5000"], quick]),
                );
                rig.until("the long command", 60, || started(client, "long"))
                    .await?;
            }
            let killed = while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick, quick]));
                rig.stage(*stage).await?;
                match stage {
                    Stage::Draining => sleep(Duration::from_millis(300)).await,
                    Stage::Preflight if who.contains(&Who::New) => {
                        rig.until("the new host", 60, || rig.find(Who::New).is_some())
                            .await?;
                    }
                    _ => {}
                }
                let killed: Vec<Who> = who.iter().copied().filter(|who| rig.kill(*who)).collect();
                settle(rig, client, 1).await?;
                Result::Ok(killed)
            })
            .await?;
            // By the time the handover takes over, the old host has already ended.
            if killed.is_empty() || who.len() < 3 && killed != *who {
                return Err(format!("only killed {killed:?}, so this proves nothing").into());
            }
            expect(rig, client, ends_on, "")?;
            if *stage == Stage::Draining {
                let survived = client.seen().has("long", |event| {
                    event.kind == "call_finished"
                        && event.body["result"]["code"] == 0
                        && event.body["id"]
                            .as_str()
                            .is_some_and(|id| id.ends_with(".1.0"))
                });
                if survived == who.contains(&Who::Old) {
                    return Err(format!("the long command survived: {survived}").into());
                }
            }
        }
        Plan::LostAnswer { stage, ends_on } => {
            rig.install("v2", "next")?;
            while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick, quick]));
                rig.stage(*stage).await?;
                rig.until("the new version is connected", 60, || {
                    *stage != Stage::Probation
                        || client
                            .seen()
                            .links
                            .last()
                            .is_some_and(|link| link.version == "v2")
                })
                .await?;
                rig.arm("host-prompt-saved")?;
                settle(rig, client, 1).await
            })
            .await?;
            let repeated: u32 = client
                .seen()
                .prompts
                .values()
                .map(|sent| sent.duplicates)
                .sum();
            if !rig.was_hit("host-prompt-saved") || repeated == 0 {
                return Err("no answer got lost, so this proves nothing".into());
            }
            expect(rig, client, ends_on, "")?;
        }
        Plan::SelfBuild => self_build(rig, client, metrics).await?,
        Plan::ManySessions(count) => {
            rig.install("v2", "next")?;
            while_typing(client, async {
                client.prompt("agent", &script(&[ask, quick]));
                settle(rig, client, 1).await
            })
            .await?;
            expect(rig, client, "v2", "")?;
            metrics.insert("sessions".into(), json!(count));
        }
        Plan::Soak { count, .. } => soak(rig, client, metrics, *count).await?,
        Plan::Chaos(rounds) => chaos(rig, client, metrics, *rounds).await?,
    }

    let stages: Map<String, Value> = rig
        .stages()
        .into_iter()
        .map(|(name, ms)| (name.to_owned(), json!(ms)))
        .collect();
    metrics.insert("stages_ms".into(), stages.into());
    metrics.insert(
        "sent_while_away".into(),
        json!(client.seen().sent_while_away()),
    );
    if !metrics.contains_key("outages") {
        let outages = client.seen().outages();
        let text = |outage: &client::Outage| {
            let accepted = outage
                .accepted
                .map_or("-".into(), |time| time.as_millis().to_string());
            format!(
                "{} after {}/{accepted} ms",
                outage.to,
                outage.connected.as_millis()
            )
        };
        // Connected again, and next prompt accepted.
        metrics.insert(
            "away".into(),
            outages
                .iter()
                .map(text)
                .collect::<Vec<_>>()
                .join(", ")
                .into(),
        );
    }
    Ok(())
}
/// A prompt that makes the fake model take these steps. The commands of one step run at the same time.
fn script(steps: &[&[&str]]) -> String {
    let steps: Vec<Value> = steps
        .iter()
        .map(|commands| json!({"commands": commands}))
        .collect();
    json!({"steps": steps}).to_string()
}

/// Does something while a user keeps sending prompts. That's how a gap in service shows.
async fn while_typing<T>(client: &Client, work: impl Future<Output = T>) -> T {
    let mut work = pin!(work);
    let mut keys = interval(Duration::from_millis(50));
    keys.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            result = &mut work => return result,
            // A slow disk must not lead to an endless queue. A real user wouldn't type on either.
            _ = keys.tick() => if client.seen().open_in(&["typing"]) < 20 {
                client.prompt("typing", "hello");
            },
        }
    }
}

/// Waits until this many handovers have ended and the agent is done. What was typed meanwhile follows later.
async fn settle(rig: &Rig, client: &Client, handovers: usize) -> Result<()> {
    rig.until("the handover ends", 90, || {
        rig.finished().len() >= handovers
    })
    .await?;
    rig.until("the sessions finish", 90, || {
        client.seen().open_in(&["agent", "other", "long"]) == 0
    })
    .await
}

fn started(client: &Client, session: &str) -> bool {
    client
        .seen()
        .has(session, |event| event.kind == "call_started")
}

/// Checks which version runs in the end, and that the agent was told why if that's not the one it wanted.
fn expect(rig: &Rig, client: &Client, version: &str, reason: &str) -> Result<()> {
    let ended = rig.finished();
    let [(ok, detail)] = &ended[..] else {
        return Err(format!("{} handovers ended", ended.len()).into());
    };
    let wanted = version != "v1";
    if rig.current() != version || *ok != wanted || !detail.contains(reason) {
        return Err(format!("ended on {}, ok: {ok}, reason: {detail}", rig.current()).into());
    }
    let seen = client.seen();
    let told = seen.has("agent", |event| {
        let notice = event.body["notice"].as_str().unwrap_or_default();
        if wanted {
            event.kind == "handover_arrived"
        } else {
            event.kind == "handover_undone" && notice.contains(detail.as_str())
        }
    });
    if !told {
        return Err("the agent wasn't told how the handover ended".into());
    }
    if seen.links.last().is_none_or(|link| link.version != version) {
        return Err(format!("the client isn't connected to {version}").into());
    }
    Ok(())
}

/// The step that asked ran on the old version, everything after it on the new one.
fn continued(client: &Client) -> Result<()> {
    let seen = client.seen();
    let steps: Vec<(String, String)> = seen.events["agent"]
        .iter()
        .filter(|event| event.kind == "call_started")
        .map(|event| {
            (
                event.body["id"]
                    .as_str()
                    .unwrap_or_default()
                    .split('.')
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned(),
                event.build.clone(),
            )
        })
        .collect();
    if steps
        .iter()
        .any(|(step, build)| (step == "1") != (build == "base"))
        || !steps.iter().any(|(_, build)| build == "next")
    {
        return Err(format!("steps ran on the wrong versions: {steps:?}").into());
    }
    Ok(())
}

/// Writes session files as they would be after some use.
fn fill(rig: &Rig, count: usize) -> Result<()> {
    for number in 0..count {
        let mut store = Store::open(&rig.root.sessions().join(format!("old-{number}.db")))?;
        for prompt in 0..5 {
            store.accept(&format!("f-{number}-{prompt}"), "hello")?;
            if let Next::Ask { prompt, .. } = store.next_step()? {
                store.save_reply(
                    &prompt,
                    &Reply {
                        say: "a".repeat(2000),
                        ..Reply::default()
                    },
                )?;
            }
        }
    }
    Ok(())
}

/// The session changes a copy of this very source, builds it and hands over to the result.
async fn self_build(rig: &Rig, client: &Client, metrics: &mut Map<String, Value>) -> Result<()> {
    let project = env!("CARGO_MANIFEST_DIR");
    let work = target()?.join("flavours");
    let work = work.display();
    let programs = ["sepulkit-host", "sepulkit"]
        .map(|name| format!("\"{work}/release/{}\"", program_name(name)))
        .join(" ");
    let cargo = format!(
        "cargo build --release --locked --offline --bin sepulkit-host --bin sepulkit --target-dir \"{work}\""
    );
    let (copy, change, build) = if cfg!(windows) {
        (
            format!("probe effect && xcopy /q /i /e \"{project}\\src\" work\\src && copy \"{project}\\Cargo.*\" work"),
            "probe effect && powershell -NoProfile -Command \"$f = 'work\\src\\bin\\host.rs'; \
             (Get-Content -Raw $f).Replace('ok: {prompt}', 'changed by the session: {prompt}') | Set-Content $f\""
                .to_owned(),
            format!("probe effect && cd work && set SEPULKIT_BUILD=self-built&& set SEPULKIT_FLAVOUR=next&& {cargo}"),
        )
    } else {
        (
            format!(
                "probe effect && mkdir work && cp -r \"{project}/src\" \"{project}/Cargo.toml\" \"{project}/Cargo.lock\" work"
            ),
            "probe effect && sed -i 's/ok: {prompt}/changed by the session: {prompt}/' work/src/bin/host.rs".to_owned(),
            format!("probe effect && cd work && SEPULKIT_BUILD=self-built SEPULKIT_FLAVOUR=next {cargo}"),
        )
    };
    let hand_over = format!("probe effect && sepulkit install v2 {programs} && sepulkit handover v2");
    let start = Instant::now();
    client.prompt("agent", "before");
    client.prompt(
        "agent",
        &script(&[
            &[&copy],
            &[&change],
            &[&build],
            &[&hand_over],
            &["probe effect"],
        ]),
    );
    client.prompt("agent", "after");
    rig.until("the handover ends", 170, || rig.finished().len() == 1)
        .await?;
    metrics.insert(
        "prompt_to_new_version_s".into(),
        json!(start.elapsed().as_secs()),
    );
    settle(rig, client, 1).await?;
    expect(rig, client, "v2", "")?;
    let said = |text: &str| {
        client.seen().has("agent", |event| {
            event.kind == "reply" && event.body["reply"]["say"] == text
        })
    };
    if !said("ok: before") || !said("changed by the session: after") {
        return Err("the session doesn't run on the version it built".into());
    }
    Ok(())
}

/// Opens random files so that nobody else can, each for a moment. Returns a way to stop it and to learn how many.
#[cfg(windows)]
fn rough_scanner(folder: std::path::PathBuf) -> impl FnOnce() -> usize {
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn files(folder: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files(&path, found)
            } else {
                found.push(path)
            }
        }
    }

    let (stop, count) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let threads: Vec<_> = (0..4_u64)
        .map(|thread| {
            let (folder, stop, count) = (folder.clone(), stop.clone(), count.clone());
            std::thread::spawn(move || {
                let mut random = self_handover::now_ms() + thread * 7919;
                while !stop.load(Ordering::Relaxed) {
                    let mut found = Vec::new();
                    files(&folder, &mut found);
                    for _ in 0..20 {
                        random ^= random << 13;
                        random ^= random >> 7;
                        random ^= random << 17;
                        let Some(path) = found.get(random as usize % found.len().max(1)) else {
                            break;
                        };
                        // Fails if the file is in use or gone. Then it's someone else's turn.
                        if let Ok(_held) =
                            fs::OpenOptions::new().read(true).share_mode(0).open(path)
                        {
                            count.fetch_add(1, Ordering::Relaxed);
                            std::thread::sleep(Duration::from_millis(20 + random % 130));
                        }
                    }
                }
            })
        })
        .collect();
    move || {
        stop.store(true, Ordering::Relaxed);
        threads.into_iter().for_each(|thread| drop(thread.join()));
        count.load(Ordering::Relaxed)
    }
}

/// Many handovers in a row, each to a build of its own that this computer hasn't run before.
async fn soak(
    rig: &Rig,
    client: &Client,
    metrics: &mut Map<String, Value>,
    count: usize,
) -> Result<()> {
    for number in 1..=count {
        rig.install(&format!("n{number}"), &format!("n{number}"))?;
    }
    let commands: Vec<[String; 1]> = (1..=count)
        .map(|number| [format!("probe effect && sepulkit handover n{number}")])
        .collect();
    let steps: Vec<Value> = commands
        .iter()
        .map(|commands| json!({"commands": commands}))
        .collect();
    let start = Instant::now();
    while_typing(client, async {
        client.prompt("agent", &json!({"steps": steps}).to_string());
        rig.until("all handovers", 1_700, || rig.finished().len() == count)
            .await?;
        settle(rig, client, count).await
    })
    .await?;
    metrics.insert(
        "minutes".into(),
        json!(start.elapsed().as_secs_f32() / 60.0),
    );
    if rig.finished().iter().any(|(ok, _)| !ok) || rig.current() != format!("n{count}") {
        return Err(format!("not every handover worked: {:?}", rig.finished()).into());
    }
    report_outages(client, metrics);
    Ok(())
}

/// Handovers with kills at random moments.
async fn chaos(
    rig: &Rig,
    client: &Client,
    metrics: &mut Map<String, Value>,
    rounds: usize,
) -> Result<()> {
    let mut random = self_handover::now_ms() | 1;
    metrics.insert("seed".into(), json!(random));
    let mut next = |limit: u64| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        random % limit
    };
    let mut kills = Map::new();
    for round in 1..=rounds {
        let version = format!("c{round}");
        rig.install(&version, "next")?;
        let ask = format!("probe effect && sepulkit handover {version}");
        let moments: Vec<(u64, Who)> = (0..1 + next(3))
            .map(|_| {
                (
                    next(1500),
                    [Who::Supervisor, Who::Old, Who::New][next(3) as usize],
                )
            })
            .collect();
        while_typing(client, async {
            client.prompt(
                "agent",
                &script(&[
                    &[&ask],
                    &["probe effect"],
                    &["probe effect", "probe effect && probe sleep 200"],
                ]),
            );
            for (pause, who) in moments {
                sleep(Duration::from_millis(pause)).await;
                if rig.kill(who) {
                    let count = kills.entry(format!("{who:?}")).or_insert(json!(0));
                    *count = json!(count.as_u64().unwrap_or(0) + 1);
                }
            }
            rig.until(&format!("round {round}"), 120, || {
                client.seen().open_in(&["agent", "other"]) == 0 && rig.is_settled()
            })
            .await
        })
        .await?;
    }
    let ended = rig.finished();
    metrics.insert("kills".into(), kills.into());
    metrics.insert(
        "handovers_completed".into(),
        json!(ended.iter().filter(|(ok, _)| *ok).count()),
    );
    metrics.insert(
        "handovers_undone".into(),
        json!(ended.iter().filter(|(ok, _)| !ok).count()),
    );
    report_outages(client, metrics);
    Ok(())
}

fn report_outages(client: &Client, metrics: &mut Map<String, Value>) {
    let outages = client.seen().outages();
    let mut spread = |name: &str, mut times: Vec<u64>| {
        times.sort_unstable();
        if let Some(last) = times.len().checked_sub(1) {
            let at = |part: f64| times[(last as f64 * part).round() as usize];
            let text = format!(
                "p50 {}, p95 {}, max {} of {}",
                at(0.5),
                at(0.95),
                times[last],
                times.len()
            );
            metrics.insert(name.into(), text.into());
        }
    };
    spread(
        "connected_ms",
        outages
            .iter()
            .map(|outage| outage.connected.as_millis() as u64)
            .collect(),
    );
    spread(
        "accepted_ms",
        outages
            .iter()
            .filter_map(|outage| outage.accepted)
            .map(|time| time.as_millis() as u64)
            .collect(),
    );
    metrics.insert(
        "outages".into(),
        outages
            .iter()
            .map(|outage| json!([outage.to, outage.connected.as_millis() as u64]))
            .collect(),
    );
}
