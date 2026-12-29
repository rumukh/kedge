//! The process that runs one extension. It does nothing but answer the host, one order after the
//! other, see `sepulkit-extension-messages`.
//!
//! The JavaScript in `js` has everything that's about extensions: their states, panels, work and
//! tests. The Rust in here only runs it, with limits.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    io::{self, stdin, stdout},
    time::Duration,
};

use sepulkit_contain::inside;
use sepulkit_extension_messages::{
    FailedTest, Failure, FailureKind, Finish, Reply, Saved, Session, TestTime, Tested, TestedView,
    Thrown, read_json, write, write_json,
};
use serde::Deserialize;

mod engine;

pub use engine::Engine;

/// Answers the host until it hangs up. After a failure, the process ends by itself, because nobody
/// knows any more what's in the engine.
pub fn run() -> io::Result<()> {
    inside::settle_in();
    inside::start_nothing_more();
    let (mut input, mut output) = (stdin().lock(), stdout().lock());
    let mut engine = None;
    while let Some(order) = read_json(&mut input)? {
        match answer(&mut engine, &order) {
            Ok(reply) => write_json(&mut output, &reply)?,
            Err(failure) => {
                let failure = Some(failure);
                write(
                    &mut output,
                    &Reply {
                        failure,
                        ..Reply::default()
                    },
                )?;
                break;
            }
        }
    }
    // It isn't taken apart: the process is about to give everything back anyway.
    std::mem::forget(engine);
    Ok(())
}

/// The part of an order that's for the Rust in here.
#[derive(Deserialize)]
struct Order<'a> {
    #[serde(borrow)]
    order: Cow<'a, str>,
    #[serde(default)]
    javascript: String,
    #[serde(default)]
    saved: Vec<Saved>,
    #[serde(default)]
    sessions: Vec<Session>,
}

/// The reply to an order, as JSON.
pub fn answer(engine: &mut Option<Engine>, json: &str) -> Result<String, Failure> {
    let strange = |error: serde_json::Error| Failure::new(FailureKind::Died, error.to_string());
    let order: Order = serde_json::from_str(json).map_err(strange)?;
    let reply = match &*order.order {
        "load" => {
            let (loaded, manifest) = Engine::load(&order.javascript)?;
            let manifest = serde_json::from_str(&manifest).map_err(|error| {
                let problem = format!("The definition of the extension isn't valid: {error}.");
                Failure::new(FailureKind::Threw, problem)
            })?;
            let log = loaded.take_log();
            *engine = Some(loaded);
            Reply {
                manifest: Some(manifest),
                log,
                ..Reply::default()
            }
        }
        "test" => Reply {
            tested: Some(test(&order)?),
            ..Reply::default()
        },
        // All others go to the JavaScript as they are.
        _ => {
            let nothing = || Failure::new(FailureKind::Died, "nothing has been loaded yet");
            return engine.as_ref().ok_or_else(nothing)?.obey(json);
        }
    };
    serde_json::to_string(&reply).map_err(strange)
}

/// After this, no other test begins.
const ALL_TESTS_TIME: Duration = Duration::from_secs(20);

fn test(order: &Order) -> Result<Tested, Failure> {
    let Order {
        javascript,
        saved,
        sessions,
        ..
    } = order;
    let mut tested = Tested::default();
    let (engine, _) = Engine::load(javascript)?;
    let mut used = Duration::ZERO;
    for name in engine.test_names()? {
        if used > ALL_TESTS_TIME {
            tested.failed.push(FailedTest {
                name,
                thrown: Thrown {
                    message: "It didn't run, because the tests before it took too long.".into(),
                    stack: String::new(),
                },
            });
            break;
        }
        let start = sepulkit_contain::thread_cpu_time();
        let (engine, _) = Engine::load(javascript)?;
        let result = engine.run_test(&name).unwrap_or_else(|failure| {
            Some(Thrown {
                message: failure.message,
                stack: failure.stack,
            })
        });
        let (longest, all) = engine.times();
        tested.times.push(TestTime {
            test: name.clone(),
            longest: longest.as_millis() as u64,
            all: all.as_millis() as u64,
        });
        // An engine that was stopped can't say anything any more.
        let seen = engine.seen().unwrap_or_default().into_iter();
        tested.views.extend(seen.map(|seen| TestedView {
            test: name.clone(),
            panel: seen.panel,
            tree: seen.tree,
            is_last: seen.is_last,
        }));
        match result {
            None => tested.passed += 1,
            Some(thrown) => tested.failed.push(FailedTest { name, thrown }),
        }
        used += sepulkit_contain::thread_cpu_time().saturating_sub(start);
    }

    let mut draw = |saved: &[Saved], sessions: &[Session], with: &str| {
        let (engine, _) = Engine::load(javascript)?;
        let mut trees = BTreeMap::new();
        for (panel, tree) in engine.draw_all(saved, sessions)? {
            match tree {
                Finish::Done(tree) => {
                    trees.insert(panel, tree);
                }
                Finish::Threw(thrown) => tested.failed.push(FailedTest {
                    name: format!("the panel `{panel}` with {with}"),
                    thrown,
                }),
            }
        }
        if let Some(thrown) = engine.lost_errors()? {
            let name = format!("drawing the panels with {with}");
            tested.failed.push(FailedTest { name, thrown });
        }
        Ok::<_, Failure>(trees)
    };
    let panels = draw(&[], &[], "a fresh state")?;
    if saved.iter().any(|saved| saved.state.is_some()) {
        draw(saved, sessions, "the state that's there now")?;
    }
    tested.panels = panels;
    Ok(tested)
}
