//! A host with a scripted model and harmless tools. Everything else is the real one.

use std::{
    fs,
    process::{self, ExitCode},
    sync::Arc,
    thread,
    time::Duration,
};

use sepulkit_core::agent::Limits;
use sepulkit_host::{Parts, Programs, Source, for_strangers};
use sepulkit_instructions::UserFolders;
use sepulkit_link::place::Place;
use sepulkit_supervisor::run::own_folder;
use sepulkit_tests::{
    COPILOT, FIRST_LOOK, FORGET, FakeAccount, FakeSearch, Flavour, KEEP_CONTENT, LINGER, OVERTIME,
    PATIENCE, REAL_TOOLS, RETRIES, SHORT_LIMIT, SILENCE, allocated, hosts,
    leaks::Leak,
    needs_a_folder,
    script::{COMPANIES, OTHER, OTHER_SOURCE, ScriptedModel},
    tools,
};
use sepulkit_tools::{Tools, keep_limits_up_to};

fn number(name: &str) -> Option<u32> {
    let number = std::env::var(name).ok()?;
    Some(number.parse().expect("a number"))
}

/// In milliseconds, from the environment.
fn duration(name: &str) -> Option<Duration> {
    Some(Duration::from_millis(number(name)?.into()))
}

/// Tests move the clock of automations with a file that says by how many seconds it's wrong.
fn clock(file: std::path::PathBuf) -> sepulkit_host::Clock {
    Box::new(move || {
        let wrong = fs::read_to_string(&file).unwrap_or_default();
        let wrong: i64 = wrong.trim().parse().unwrap_or(0);
        jiff::Timestamp::now() + jiff::SignedDuration::from_secs(wrong)
    })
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

/// Somebody else is where the last host would bring its commands.
fn block_the_way() {
    let Ok(place) = Place::from_env() else { return };
    let mut name = place.pipe.into_os_string();
    name.push("-next");
    #[cfg(windows)]
    {
        use tokio::{net::windows::named_pipe::ServerOptions, runtime::Runtime};
        let runtime = Runtime::new().expect("there are threads");
        let _here = runtime.enter();
        let blocked = ServerOptions::new().first_pipe_instance(true).create(name);
        std::mem::forget(blocked.expect("it's free"));
        drop(_here);
        std::mem::forget(runtime);
    }
    #[cfg(unix)]
    fs::create_dir_all(name).expect("it's free");
}

fn main() -> ExitCode {
    needs_a_folder();
    allocated::tell_if_wanted();
    if Flavour::own() == Flavour::TakesNoCommands {
        block_the_way();
    }
    // It takes over commands long before it has its own tools.
    duration(SHORT_LIMIT)
        .into_iter()
        .for_each(keep_limits_up_to);
    let stay_in_background = hosts::stay_in_background();
    sepulkit_host::main_with_check(check, |place, store, hidden| {
        stay_in_background();
        hosts::write_down(&place.folder).map_err(|error| error.to_string())?;
        let flavour = Flavour::own();
        misbehave(flavour);
        let log = place.folder.join("requests.jsonl");
        let mut models = ScriptedModel::new(log.clone());
        models.is_misunderstood = flavour == Flavour::CantTalkToModels;
        let other = std::env::var_os(OTHER_SOURCE).map(|_| {
            let mut models = ScriptedModel::new(log.clone());
            models.is_other = true;
            Source::new(OTHER.0, OTHER.1, Arc::new(models))
        });
        let companies = std::env::var(COMPANIES).map(|server| {
            let server = Some(&*server);
            sepulkit_host::offers(place, &store.blobs(), server)
        });
        let own = own_folder().map_err(|error| error.to_string())?;
        let probe = own.join(format!(
            "sepulkit-test-probe{}",
            std::env::consts::EXE_SUFFIX
        ));
        // Cargo doesn't always put all programs into the same folder.
        let probe = std::env::var_os("SEPULKIT_TEST_PROBE").map_or(probe, Into::into);
        let crash = place.folder.join("crash");
        let leak = Leak::from_env(&probe).map(Arc::new);
        models.leak.clone_from(&leak);
        let mut strangers = for_strangers(place);
        // Only for tests that say so, also if everybody has it one day: developers run these on their own computers.
        let settings = std::fs::read(place.folder.join("settings.json")).unwrap_or_default();
        let settings: serde_json::Value = serde_json::from_slice(&settings).unwrap_or_default();
        strangers.are_wanted &= settings["lock"] == true;
        let (saved, strangers) = (Some(place.saved()), Some(strangers));
        let real = Tools::with_programs(Vec::new(), &[], saved, strangers, hidden.clone())?;
        real.guard_keys(sepulkit_host::key_files(place));
        let real = Arc::new(real);
        let ongoing = real.ongoing().clone();
        let shell = real.all().iter().find(|it| it.spec().name == "shell");
        let shell = shell.cloned().expect("there's always one");
        let mut tools = tools::all(place.folder.join("ledger.txt"), probe, shell);
        let has_real_tools = std::env::var_os(REAL_TOOLS).is_some();
        if has_real_tools {
            // Two of them have the same names.
            let is_real = |name: &str| real.all().iter().any(|it| it.spec().name == name);
            tools.retain(|tool| !is_real(&tool.spec().name));
            tools.extend(real.all().iter().cloned());
        } else {
            ongoing.look_after(Duration::from_millis(300));
        }
        if let Some(time) = duration(FIRST_LOOK) {
            ongoing.look_after(time);
        }
        // Tests that need them say where they are.
        let find =
            |variable, name: &str| std::env::var_os(variable).map_or(own.join(name), Into::into);
        Ok(Parts {
            programs: Programs {
                engine: find("SEPULKIT_ENGINE", "sepulkit-engine"),
                builder: find("SEPULKIT_BUILDER", "sepulkit-builder"),
                app: std::env::var_os("SEPULKIT_APP").map(Into::into),
            },
            access: real.access(),
            commands: real.commands(),
            clock: clock(place.folder.join(sepulkit_tests::CLOCK)),
            look_at_clock: Duration::from_millis(100),
            models: Arc::new(models),
            sources: other.into_iter().collect(),
            offers: companies.unwrap_or_default(),
            account: Arc::new(FakeAccount::new(log)),
            search: Arc::new(FakeSearch {
                waiting: place.folder.join("searching"),
            }),
            first_use: "Making up some models.",
            tools,
            ongoing,
            locks: real.locks().clone(),
            shell: "none",
            // Not the ones of whoever runs the tests.
            user_folders: UserFolders {
                sepulkit: place.folder.clone(),
                copilot: None,
                shared: None,
            },
            copilot: std::env::var_os(COPILOT).map(Into::into),
            protect: Box::new(|_| {}),
            clean: Box::new({
                let real = real.clone();
                move || real.clean()
            }),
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
            limits: Limits {
                retries: number(RETRIES).unwrap_or(Limits::default().retries),
                ..Limits::default()
            },
            linger: duration(LINGER).unwrap_or(sepulkit_host::LINGER),
            patience: duration(PATIENCE).unwrap_or(sepulkit_host::PATIENCE),
            forget: duration(FORGET).unwrap_or(sepulkit_host::FORGET),
            silence: duration(SILENCE).unwrap_or(sepulkit_host::SILENCE),
            overtime: duration(OVERTIME).unwrap_or(sepulkit_host::OVERTIME),
            keep_content: duration(KEEP_CONTENT).unwrap_or(sepulkit_host::KEEP_CONTENT),
        })
    })
}
