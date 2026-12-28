//! A host with a scripted model and harmless tools. Everything else is the real one.

use std::{fs, process::ExitCode, sync::Arc, time::Duration};

use kedge_host::{Parts, Programs};
use kedge_instructions::UserFolders;
use kedge_tests::{
    COPILOT, FakeAccount, KEEP_CONTENT, LINGER, hosts, script::ScriptedModel, tools,
};
use kedge_tools::Tools;

/// In milliseconds.
fn duration(variable: &str) -> Option<Duration> {
    let ms = std::env::var(variable).ok()?;
    Some(Duration::from_millis(ms.parse().expect("a number")))
}

fn main() -> ExitCode {
    kedge_host::main_with(|place, _| {
        hosts::write_down(&place.folder).map_err(|error| error.to_string())?;
        let program = std::env::current_exe().map_err(|error| error.to_string())?;
        let probe =
            program.with_file_name(format!("kedge-test-probe{}", std::env::consts::EXE_SUFFIX));
        // Cargo doesn't always put all programs into the same folder.
        let probe = std::env::var_os("KEDGE_TEST_PROBE").map_or(probe, Into::into);
        let crash = place.folder.join("crash");
        // Tests that need them say where they are.
        let find = |variable, name: &str| {
            std::env::var_os(variable).map_or(program.with_file_name(name), Into::into)
        };
        Ok(Parts {
            programs: Programs {
                engine: find("KEDGE_ENGINE", "kedge-engine"),
                builder: find("KEDGE_BUILDER", "kedge-builder"),
            },
            access: Tools::new(Vec::new())?.access(),
            models: Arc::new(ScriptedModel::new(place.folder.join("requests.jsonl"))),
            account: Arc::new(FakeAccount::default()),
            first_use: "Making up some models.",
            tools: tools::all(place.folder.join("ledger.txt"), probe),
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
            }),
            linger: duration(LINGER).unwrap_or(kedge_host::LINGER),
            keep_content: duration(KEEP_CONTENT).unwrap_or(kedge_host::KEEP_CONTENT),
        })
    })
}
