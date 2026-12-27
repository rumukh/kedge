//! The desktop app as a person uses it, with keys and the mouse, and with a real host.
//!
//! Its window is on a desktop of its own, where nobody sees it. GPUI only starts once in a
//! process, and some tests kill the app. So a test has parts, and each of them is a process.
//!
//! ```text
//! cargo test -p kedge-tests --test desktop -- a_part_of_a_name
//! ```
//!
//! With a folder in `KEDGE_PICTURES`, the tests leave pictures there of what they see.

#[cfg(windows)]
#[allow(dead_code)]
#[path = "../../kedge-import/tests/import/copilot.rs"]
mod copilot;
#[cfg(windows)]
#[path = "../../kedge-editor/examples/support/desktop.rs"]
mod desktop;
#[cfg(windows)]
#[path = "desktop/driver.rs"]
mod driver;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "all/rig.rs"]
mod rig;
#[cfg(windows)]
#[path = "desktop/speed.rs"]
mod speed;
#[cfg(windows)]
#[path = "desktop/tests.rs"]
mod tests;
#[cfg(windows)]
#[path = "desktop/windows.rs"]
mod windows;

#[cfg(windows)]
fn main() {
    desktop::hide();
    match std::env::var(driver::PART) {
        Ok(part) => tests::play(&part),
        Err(_) => driver::run_all(tests::ALL, tests::ON_REQUEST),
    }
}

#[cfg(not(windows))]
fn main() {}
