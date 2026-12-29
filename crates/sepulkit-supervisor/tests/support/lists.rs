//! What Windows has written down about programs, but only for one test. The real lists belong to whoever
//! runs the tests, so no test may change them.

#![allow(dead_code, reason = "some of the tests need only a part of it")]

use std::{fs, path::Path};

use uuid::Uuid;
use windows_registry::{CURRENT_USER, Key, Type};

const REAL: &str = r"Software\Microsoft\Windows\CurrentVersion";

/// The programs that start with Windows, each with its command.
const STARTUP: &str = "Run";

/// What the user has said about them in the Task Manager.
const APPROVED: &str = r"Explorer\StartupApproved\Run";

const POLICIES: &str = r"Policies\Explorer";
const INSTALLED: &str = r"Uninstall\Sepulkit_is1";
const NAME: &str = "Sepulkit";

/// They're gone when this is dropped. If somebody kills the test, they go when the user signs out.
pub struct Lists(String);

impl Lists {
    pub fn of_a_test() -> Self {
        let lists = Self(format!(r"Software\Sepulkit test {}", Uuid::new_v4()));
        for list in [STARTUP, APPROVED, POLICIES, INSTALLED] {
            let mut options = CURRENT_USER.options();
            let path = format!(r"{}\{list}", lists.0);
            options.write().create().volatile().open(path).unwrap();
        }
        lists
    }

    /// For `SEPULKIT_REGISTRY`.
    pub fn path(&self) -> &str {
        &self.0
    }

    fn list(&self, list: &str) -> Key {
        let mut options = CURRENT_USER.options();
        let path = format!(r"{}\{list}", self.0);
        options.read().write().open(path).unwrap()
    }

    /// What Windows would start.
    pub fn command(&self) -> Option<String> {
        self.list(STARTUP).get_string(NAME).ok()
    }

    pub fn start(&self, command: &str) {
        self.list(STARTUP).set_string(NAME, command).unwrap();
    }

    /// What the Task Manager writes there. With an odd number, it's switched off.
    pub fn mark(&self, mark: u8) {
        let mark = [mark, 0, 0, 0, 0x89, 0xfe, 0xc9, 0xf6, 0xec, 0x96, 0xdd, 1];
        let list = self.list(APPROVED);
        list.set_bytes(NAME, Type::Bytes, &mark).unwrap();
    }

    pub fn has_mark(&self) -> bool {
        self.list(APPROVED).get_type(NAME).is_ok()
    }

    /// An administrator doesn't let programs start with Windows.
    pub fn forbid(&self) {
        let policies = self.list(POLICIES);
        policies.set_u32("DisableCurrentUserRun", 1).unwrap();
    }

    /// As if the installer had put this one there.
    pub fn install(&self, sepulkit: &Path) {
        let icon = sepulkit.join(r"bin\sepulkit-desktop.exe");
        let entry = self.list(INSTALLED);
        let icon = icon.to_str().unwrap();
        entry.set_string("DisplayIcon", icon).unwrap();
    }
}

impl Drop for Lists {
    fn drop(&mut self) {
        let _ = CURRENT_USER.remove_tree(&self.0);
    }
}

/// Puts something there that Windows could start, and returns the command for it. `sepulkit` is the folder
/// that has everything.
pub fn add_launcher(sepulkit: &Path) -> String {
    let bin = sepulkit.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let launcher = bin.join("sepulkit-desktop.exe");
    fs::write(&launcher, "").unwrap();
    format!("\"{}\" --background", launcher.display())
}

/// Fails if a program of this test starts with Windows from now on. `folder` is the one of the test.
pub fn check_the_real_ones(folder: &Path) {
    let Ok(list) = CURRENT_USER.open(format!(r"{REAL}\{STARTUP}")) else {
        return;
    };
    let folder = folder.file_name().unwrap().to_str().unwrap();
    for (name, _) in list.values().unwrap() {
        let command = list.get_string(&name).unwrap_or_default();
        assert!(
            !command.contains(folder),
            "A test has written into the user's list of programs that start with Windows. Take {name} out \
             there: {command}"
        );
    }
}
