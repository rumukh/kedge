//! The same as the hidden desktop of Windows for Linux and macOS, which don't have one. So the
//! window is on the screen, and these tests only run where nobody minds.

use gpui_kit::Window;

/// Whether the tests may run.
pub fn is_wanted() -> bool {
    std::env::var_os("KEDGE_WINDOWS").is_some()
}

pub fn assert_hidden() {}

pub fn activate(window: &Window) {
    window.activate_window();
}
