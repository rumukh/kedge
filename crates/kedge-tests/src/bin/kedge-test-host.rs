//! A host with a scripted model and harmless tools. Everything else is the real one.

use std::{
    fs,
    process::{self, ExitCode},
    sync::Arc,
    thread,
    time::Duration,
};

use kedge_host::{Parts, Programs};
use kedge_instructions::UserFolders;
use kedge_link::place::Place;
use kedge_supervisor::run::own_folder;
use kedge_tests::{
    COPILOT, FakeAccount, Flavour, KEEP_CONTENT, LINGER, PATIENCE, REAL_TOOLS, allocated, hosts,
    leaks::Leak, script::ScriptedModel, tools,
};
use kedge_tools::Tools;

/// In milliseconds, from the environment.
fn duration(name: &str) -> Option<Duration> {
    let millis = std::env::var(name).ok()?;
    Some(Duration::from_millis(millis.parse().expect("a number")))
}

fn check(_: &Place) -> Result<(), String> {
    match Flavour::own() {
        Flavour::FailsItsCheck => Err("This version doesn't like this computer.".into()),
        _ => Ok(()),
    }
}

/// Does what's wrong with this version, except for what others have to do.
fn misbehave(flavour: Flavour) {
    match flavour {
        Flavour::CrashesAtTheStart => process::abort(),
        Flavour::HangsAtTheStart => thread::sleep(Duration::MAX),
        Flavour::CrashesLater => {
            thread::spawn(|| {
                thread::sleep(Duration::from_secs(1));
                process::abort()
            });
        }
        _ => {}
    }
}

fn main() -> ExitCode {
    allocated::tell_if_wanted();
    kedge_host::main_with_check(check, |place, _| {
        hosts::write_down(&place.folder).map_err(|error| error.to_string())?;
        let flavour = Flavour::own();
        misbehave(flavour);
        let mut models = ScriptedModel::new(place.folder.join("requests.jsonl"));
        models.is_misunderstood = flavour == Flavour::CantTalkToModels;
        let own = own_folder().map_err(|error| error.to_string())?;
        let probe = own.join(format!("kedge-test-probe{}", std::env::consts::EXE_SUFFIX));
        // Cargo doesn't always put all programs into the same folder.
        let probe = std::env::var_os("KEDGE_TEST_PROBE").map_or(probe, Into::into);
        let crash = place.folder.join("crash");
        let leak = Leak::from_env(&probe);
        let real = Tools::new(Vec::new())?;
        let mut tools = tools::all(place.folder.join("ledger.txt"), probe);
        let has_real_tools = std::env::var_os(REAL_TOOLS).is_some();
        if has_real_tools {
            // Two of them have the same names.
            let is_real = |name: &str| real.all().iter().any(|it| it.spec().name == name);
            tools.retain(|tool| !is_real(&tool.spec().name));
            tools.extend(real.all().iter().cloned());
        }
        // Tests that need them say where they are.
        let find =
            |variable, name: &str| std::env::var_os(variable).map_or(own.join(name), Into::into);
        Ok(Parts {
            programs: Programs {
                engine: find("KEDGE_ENGINE", "kedge-engine"),
                builder: find("KEDGE_BUILDER", "kedge-builder"),
                app: std::env::var_os("KEDGE_APP").map(Into::into),
            },
            access: real.access(),
            models: Arc::new(models),
            account: Arc::new(FakeAccount::default()),
            first_use: "Making up some models.",
            tools,
            shell: "none",
            // Not the ones of whoever runs the tests.
            user_folders: UserFolders {
                kedge: place.folder.clone(),
                copilot: None,
                shared: None,
            },
            copilot: std::env::var_os(COPILOT).map(Into::into),
            protect: Box::new(|_| {}),
            // On the thread of a session, just before it asks the model.
            warm_up: Box::new(move || {
                let is_wanted = fs::remove_file(&crash).is_ok();
                assert!(!is_wanted, "the test wants a session to crash");
                if has_real_tools {
                    real.warm_up();
                }
                if let Some(leak) = &leak {
                    leak.lose();
                }
            }),
            linger: duration(LINGER).unwrap_or(kedge_host::LINGER),
            patience: duration(PATIENCE).unwrap_or(kedge_host::PATIENCE),
            keep_content: duration(KEEP_CONTENT).unwrap_or(kedge_host::KEEP_CONTENT),
        })
    })
}
