//! The switch with which Sepulkit starts with Windows, as a command. These tests have lists of their own,
//! see `lists`. With the real ones, `installer/test.ps1` tries it in CI.

#[cfg(windows)]
use std::{env, fs, path::Path};

#[cfg(windows)]
use sepulkit_link::AGENT_MARK;
#[cfg(windows)]
use sepulkit_supervisor::platform::registry::OTHER_LISTS;

#[cfg(not(windows))]
use crate::cli::sepulkit;
use crate::rig::Rig;
#[cfg(windows)]
use crate::{
    cli::{fine, json},
    lists::add_launcher,
    remote::run,
    rig::{CLI, wait_until},
};

#[cfg(windows)]
fn with_a_launcher() -> (Rig, String) {
    let rig = Rig::supervised();
    let command = add_launcher(&rig.place.folder);
    (rig, command)
}

#[cfg(windows)]
#[test]
fn a_command_makes_sepulkit_start_with_windows() {
    let (rig, command) = with_a_launcher();
    let state = || json(&rig, &["autostart"])["autostart"].clone();
    let off = fine(&rig, &["autostart"]);
    assert!(
        off.starts_with("Sepulkit doesn't start with Windows."),
        "{off}"
    );
    let on = fine(&rig, &["autostart", "on"]);
    assert!(on.starts_with("Sepulkit starts with Windows: "), "{on}");
    assert_eq!(rig.lists.command(), Some(command));
    assert_eq!(state(), "on");

    // Somebody has switched it off in the Task Manager.
    rig.lists.mark(3);
    let off = fine(&rig, &["autostart"]);
    assert!(off.contains("Task Manager"), "{off}");
    assert_eq!(state(), "offInWindows");
    fine(&rig, &["autostart", "on"]);
    assert_eq!(state(), "on");

    // Agents may know it, but they don't decide about the user's computer.
    let refused = run(rig.sepulkit(&["autostart", "off"]).env(AGENT_MARK, "1"));
    assert!(refused.err.contains("The user has to"), "{refused:?}");
    assert_eq!(state(), "on");
    fine(&rig, &["autostart", "off"]);
    assert_eq!(state(), "off");
    assert_eq!(rig.lists.command(), None);
    // All of this needs nothing that runs.
    assert!(!rig.is_running());
}

#[cfg(windows)]
#[test]
fn a_lost_entry_is_repaired_at_the_next_start() {
    let (rig, command) = with_a_launcher();
    rig.lists
        .start(r#""C:\nowhere\bin\sepulkit-desktop.exe" --background"#);
    fine(&rig, &["list"]);
    wait_until("the right entry", || {
        rig.lists.command().as_ref() == Some(&command)
    });
}

/// As if somebody had forgotten to give it lists of its own.
#[cfg(windows)]
#[test]
fn an_isolated_copy_never_starts_with_windows() {
    let rig = Rig::new();
    // If that was up to a variable, this is where Sepulkit usually is.
    let there = rig.project().join("Sepulkit");
    let version = there.join(r"versions\first");
    fs::create_dir_all(&version).unwrap();
    fs::copy(CLI, version.join("sepulkit.exe")).unwrap();
    add_launcher(&there);
    let ask = |name: &str, value: &Path, wish: &[&str]| {
        let mut command = rig.command_for(version.join("sepulkit.exe"));
        command
            .env_remove(OTHER_LISTS)
            .env_remove("SEPULKIT_FOLDER");
        let refused = run(command.env(name, value).arg("autostart").args(wish));
        let is_refused = refused
            .err
            .contains("Only the Sepulkit that's installed here");
        assert!(
            refused.code != 0 && is_refused,
            "{name} {wish:?}: {refused:?}"
        );
    };
    for (name, value) in [
        ("SEPULKIT_FOLDER", &there),
        ("LOCALAPPDATA", &rig.project()),
    ] {
        ask(name, value, &[]);
        // If this wasn't refused, it would change what starts with the Windows of whoever runs this.
        if env::var_os("GITHUB_ACTIONS").is_some() {
            ask(name, value, &["on"]);
        }
    }
}

#[cfg(not(windows))]
#[test]
fn only_windows_has_this_switch() {
    let done = sepulkit(&Rig::new(), &["autostart", "on"]);
    assert!(
        done.code != 0 && done.err.contains("only for Windows"),
        "{done:?}"
    );
}
