//! A host with a scripted model and harmless tools. Everything else is the real one.

use std::{fs, process::ExitCode, sync::Arc, time::Duration};

use kedge_host::Parts;
use kedge_instructions::UserFolders;
use kedge_tests::{COPILOT, FakeAccount, LINGER, hosts, script::ScriptedModel, tools};

fn main() -> ExitCode {
    kedge_host::main_with(|place, _| {
        hosts::write_down(&place.folder).map_err(|error| error.to_string())?;
        let program = std::env::current_exe().map_err(|error| error.to_string())?;
        let probe =
            program.with_file_name(format!("kedge-test-probe{}", std::env::consts::EXE_SUFFIX));
        // Cargo doesn't always put all programs into the same folder.
        let probe = std::env::var_os("KEDGE_TEST_PROBE").map_or(probe, Into::into);
        let crash = place.folder.join("crash");
        Ok(Parts {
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
            linger: std::env::var(LINGER).map_or(kedge_host::LINGER, |ms| {
                Duration::from_millis(ms.parse().expect("a number"))
            }),
        })
    })
}
