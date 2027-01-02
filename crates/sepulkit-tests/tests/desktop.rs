//! The desktop app as a person uses it, with keys and the mouse, and with a real host.
//!
//! Its window is on a desktop of its own, where nobody sees it. GPUI only starts once in a
//! process, and some tests kill the app. So a test has parts, and each of them is a process.
//!
//! ```text
//! cargo test -p sepulkit-tests --test desktop -- a_part_of_a_name
//! ```
//!
//! With a folder in `SEPULKIT_PICTURES`, the tests leave pictures there of what they see. With
//! `SEPULKIT_TEST_TRACE`, they say what they're doing. `SEPULKIT_WINDOWS_AT_ONCE` says how many of them run at once.
//! That's much faster, but the computer is busy then. On Linux, it needs Xvfb and Openbox.
//!
//! On Linux and macOS, nothing can hide the window. So there, the tests only run if `SEPULKIT_WINDOWS`
//! says that nobody minds, such as in CI.

#[path = "desktop/allow.rs"]
mod allow;
#[path = "desktop/automations.rs"]
mod automations;
#[path = "desktop/boards.rs"]
mod boards;
#[allow(dead_code)]
#[path = "all/changes.rs"]
mod changes;
#[path = "desktop/chats.rs"]
mod chats;
#[allow(dead_code)]
#[path = "all/companies.rs"]
mod companies;
#[allow(dead_code)]
#[path = "../../sepulkit-import/tests/import/copilot.rs"]
mod copilot;
#[cfg(windows)]
#[path = "desktop/demo.rs"]
mod demo;
#[cfg(windows)]
#[path = "../../sepulkit-editor/examples/support/desktop.rs"]
mod desktop;
#[cfg(not(windows))]
#[path = "desktop/others.rs"]
mod desktop;
#[path = "desktop/devices.rs"]
mod devices;
#[path = "desktop/driver.rs"]
mod driver;
#[path = "desktop/endurance.rs"]
mod endurance;
#[path = "desktop/extensions.rs"]
mod extensions;
#[path = "desktop/families.rs"]
mod families;
#[path = "desktop/finding.rs"]
mod finding;
#[cfg(windows)]
#[path = "desktop/heavy.rs"]
mod heavy;
#[path = "desktop/keys.rs"]
mod keys;
#[cfg(windows)]
#[path = "../../sepulkit-supervisor/tests/support/lists.rs"]
mod lists;
#[cfg(windows)]
#[allow(dead_code, clippy::precedence)]
#[path = "../../../spikes/typing-streaming/crates/measure/src/marker.rs"]
mod marker;
#[path = "desktop/mentions.rs"]
mod mentions;
#[path = "desktop/outcome.rs"]
mod outcome;
#[allow(dead_code)]
#[path = "all/pair.rs"]
mod pair;
#[path = "../../sepulkit-transcript/examples/sample/pictures.rs"]
mod pictures;
#[path = "../../sepulkit-extensions/tests/all/programs.rs"]
mod programs;
#[allow(dead_code)]
#[path = "all/published.rs"]
mod published;
#[path = "desktop/recordings.rs"]
mod recordings;
#[allow(dead_code)]
#[path = "all/rig.rs"]
mod rig;
#[path = "desktop/runs.rs"]
mod runs;
#[cfg(windows)]
#[path = "desktop/screen.rs"]
mod screen;
#[cfg(windows)]
#[path = "desktop/speed.rs"]
mod speed;
#[path = "desktop/tests.rs"]
mod tests;
#[cfg(windows)]
#[path = "desktop/versions.rs"]
mod versions;
#[cfg(not(target_os = "macos"))]
#[path = "desktop/wander.rs"]
mod wander;
#[cfg(windows)]
#[path = "desktop/windows.rs"]
mod windows;

fn main() {
    // As the app itself does it.
    sepulkit_link::memory::prepare();
    // With this, only the one test runs that's meant for the screen.
    #[cfg(windows)]
    if std::env::var_os(screen::ON_SCREEN).is_none() {
        desktop::hide();
    }
    #[cfg(not(windows))]
    if !desktop::is_wanted() {
        return println!("Without SEPULKIT_WINDOWS, no test of the desktop app runs here.");
    }
    if let Ok(part) = std::env::var(driver::PART) {
        return match part.split_once('/').map(|(group, _)| group) {
            Some("allow") => allow::play(&part),
            Some("automations") => automations::play(&part),
            Some("chats") => chats::play(&part),
            Some("devices") => devices::play(&part),
            Some("families") => families::play(&part),
            Some("keys") => keys::play(&part),
            Some("recordings") => recordings::play(&part),
            Some("runs") => runs::play(&part),
            _ => tests::play(&part),
        };
    }
    // Those with the longest tests come first, because nobody should wait for a single one in the end.
    let all = [
        devices::ALL,
        tests::ALL,
        allow::ALL,
        finding::ALL,
        mentions::ALL,
        automations::ALL,
        automations::allowed::ALL,
        automations::gone::ALL,
        chats::ALL,
        families::ALL,
        runs::ALL,
        recordings::ALL,
        keys::ALL,
    ];
    match std::env::var(driver::ONE) {
        Ok(name) => driver::run_one(&name, &all, tests::ON_REQUEST),
        Err(_) => driver::run_all(&all, tests::ON_REQUEST),
    }
}
