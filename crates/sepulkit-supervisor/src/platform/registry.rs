//! What Windows has written down about Sepulkit for this user: that it's installed, and whether it
//! starts with Windows.
//!
//! There can be several Sepulkits on a computer, such as the ones that tests make. But there's only
//! one of these lists, and the user's own Sepulkit is in it. So nobody else may write there.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use sepulkit_link::place::{own_folder, without_prefix};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE, Result};

/// Where these lists are.
const LISTS: &str = r"Software\Microsoft\Windows\CurrentVersion";

/// Tests that need them have some of their own, at another place.
pub const OTHER_LISTS: &str = "SEPULKIT_REGISTRY";

/// Inno Setup names it after the ID in `installer/sepulkit.iss`.
const INSTALLED: &str = r"Uninstall\Sepulkit_is1";

/// Each value is the command of a program that starts when the user has signed in.
const STARTUP: &str = "Run";

/// What the user has said about those in the Task Manager, or in the settings of Windows.
const APPROVED: &str = r"Explorer\StartupApproved\Run";

const POLICIES: &str = r"Policies\Explorer";

/// The name of Sepulkit in there.
const NAME: &str = "Sepulkit";

fn lists() -> String {
    let other = env::var(OTHER_LISTS).ok();
    other
        .filter(|it| !it.is_empty())
        .unwrap_or_else(|| LISTS.to_owned())
}

/// Writes the number of a version into the list of apps in the settings of Windows. If the installer
/// hasn't put the Sepulkit in this folder there, nothing happens.
pub fn set_listed_version(sepulkit: &Path, number: &str) -> io::Result<()> {
    let lists = lists();
    if is_listed(&lists, sepulkit) {
        let entry = open(&format!(r"{lists}\{INSTALLED}"))?;
        entry.set_string("DisplayVersion", number)?;
    }
    Ok(())
}

/// Whether the installer has put the Sepulkit in this folder into the list of apps.
fn is_listed(lists: &str, sepulkit: &Path) -> bool {
    let entry = CURRENT_USER.open(format!(r"{lists}\{INSTALLED}"));
    let icon = entry.and_then(|entry| entry.get_string("DisplayIcon"));
    // It's the one of a program in `bin`.
    let folder = icon.map(PathBuf::from).ok();
    let folder = folder.and_then(|icon| Some(icon.parent()?.parent()?.to_owned()));
    folder.is_some_and(|folder| is_same(&folder, sepulkit))
}

/// Whether Sepulkit is usually there. Whoever has built it from its code has it there, too, and isn't in
/// the list of apps. Windows writes this down when the user signs in. A variable could be from a test,
/// and all functions of Windows believe those.
fn is_usual(sepulkit: &Path) -> bool {
    let session = CURRENT_USER.open("Volatile Environment");
    let local = session.and_then(|it| it.get_string("LOCALAPPDATA"));
    local.is_ok_and(|local| is_same(&Path::new(&local).join("Sepulkit"), sepulkit))
}

fn is_same(folder: &Path, sepulkit: &Path) -> bool {
    fs::canonicalize(folder).is_ok_and(|folder| without_prefix(folder) == sepulkit)
}

/// Sepulkit's entry in the list of programs that start with Windows.
pub struct Startup {
    lists: String,
}

impl Startup {
    /// `None` if the Sepulkit in this folder has no business there.
    pub fn of(sepulkit: &Path) -> Option<Self> {
        let startup = Self { lists: lists() };
        let is_real = startup.lists == LISTS;
        let may = !is_real || startup.is_open_to(sepulkit, own_folder().as_deref());
        may.then_some(startup)
    }

    #[cfg(test)]
    pub fn at_the_lists(lists: &str) -> Self {
        let lists = lists.to_owned();
        Self { lists }
    }

    /// Only for the user's own Sepulkit. `own` is the one that this program is a part of: one that
    /// somebody has just built, or a test, could work in the user's folder by mistake.
    fn is_open_to(&self, sepulkit: &Path, own: Option<&Path>) -> bool {
        own == Some(sepulkit) && (is_listed(&self.lists, sepulkit) || is_usual(sepulkit))
    }

    /// The same for whoever removes that Sepulkit. This program isn't in its folder then. Only take
    /// something out that [leads there](leads_into).
    pub fn for_removal() -> Self {
        Self { lists: lists() }
    }

    fn at(&self, list: &str) -> String {
        format!(r"{}\{list}", self.lists)
    }

    /// What Windows starts, if there's anything.
    pub fn command(&self) -> Option<String> {
        let list = CURRENT_USER.open(self.at(STARTUP)).ok()?;
        list.get_string(NAME).ok()
    }

    /// Whether the user has switched it off in Windows. The entry stays then.
    pub fn is_switched_off(&self) -> bool {
        let list = CURRENT_USER.open(self.at(APPROVED));
        let mark = list.and_then(|list| list.get_bytes(NAME));
        // The first bit says so, and behind it is the time. Nobody has documented that.
        mark.is_ok_and(|mark| mark.first().is_some_and(|it| it & 1 == 1))
    }

    /// Whether an administrator has decided that Windows doesn't look into this list.
    pub fn is_forbidden(&self) -> bool {
        let is_set = |root: &Key| {
            let policies = root.open(self.at(POLICIES));
            policies.is_ok_and(|it| it.get_u32("DisableCurrentUserRun").is_ok_and(|it| it != 0))
        };
        is_set(CURRENT_USER) || is_set(LOCAL_MACHINE)
    }

    /// From now on, Windows starts this, whatever the user has said in Windows before.
    pub fn put(&self, command: &str) -> io::Result<()> {
        let list = CURRENT_USER.create(self.at(STARTUP))?;
        list.set_string(NAME, command)?;
        self.forget(APPROVED)
    }

    pub fn take_out(&self) -> io::Result<()> {
        self.forget(STARTUP)?;
        self.forget(APPROVED)
    }

    fn forget(&self, list: &str) -> io::Result<()> {
        match open(&self.at(list)).and_then(|list| list.remove_value(NAME)) {
            Err(error) => match io::Error::from(error) {
                // There's no such entry, or no such list.
                error if error.kind() == io::ErrorKind::NotFound => Ok(()),
                error => Err(error),
            },
            Ok(()) => Ok(()),
        }
    }
}

/// To change something that's there.
fn open(path: &str) -> Result<Key> {
    CURRENT_USER.options().read().write().open(path)
}

/// The program that a command starts.
pub fn program_in(command: &str) -> &Path {
    let command = command.trim_start();
    let program = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next(),
        None => command.split(' ').next(),
    };
    Path::new(program.unwrap_or(command))
}

/// Whether the program of a command is in this folder, also if it isn't there any more.
pub fn leads_into(command: &str, folder: &Path) -> bool {
    let program = program_in(command);
    // One of the folders above it may be a link, and what's left of them says where that leads.
    let real = program.ancestors().find_map(|above| {
        let real = without_prefix(fs::canonicalize(above).ok()?);
        Some(real.join(program.strip_prefix(above).ok()?))
    });
    let plain = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    plain(real.as_deref().unwrap_or(program)).starts_with(plain(folder))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::lists::Lists;
    fn folder(base: &tempfile::TempDir, name: &str) -> PathBuf {
        let folder = base.path().join(name);
        fs::create_dir(&folder).unwrap();
        without_prefix(fs::canonicalize(folder).unwrap())
    }

    #[test]
    fn only_the_users_own_sepulkit_starts_with_windows() {
        let (lists, base) = (Lists::of_a_test(), tempfile::tempdir().unwrap());
        let [own, copy] = ["own", "copy"].map(|name| folder(&base, name));
        lists.install(&own);
        let startup = Startup::at_the_lists(lists.path());
        assert!(startup.is_open_to(&own, Some(&own)));
        assert!(!startup.is_open_to(&copy, Some(&copy)), "an isolated copy");
        assert!(!startup.is_open_to(&own, None), "a build or a test");
        assert!(!startup.is_open_to(&own, Some(&copy)));
    }

    /// Whoever forgets to give a test lists of its own can't do any harm.
    #[test]
    fn no_test_gets_the_real_lists() {
        assert_eq!(lists(), LISTS, "this test needs the real place");
        let base = tempfile::tempdir().unwrap();
        assert!(Startup::of(&folder(&base, "copy")).is_none());
        let usual = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap()).join("Sepulkit");
        let usual = fs::canonicalize(&usual).map_or(usual, without_prefix);
        assert!(Startup::of(&usual).is_none());
    }

    #[test]
    fn a_command_leads_to_a_program() {
        let folder = Path::new(r"C:\Users\Ada B\Sepulkit");
        let program = r"C:\Users\Ada B\Sepulkit\bin\sepulkit-desktop.exe";
        let command = format!("\"{program}\" --background");
        assert_eq!(program_in(&command), Path::new(program));
        assert!(leads_into(&command, folder));
        assert!(leads_into(&command.to_uppercase(), folder));
        assert!(!leads_into(&command, Path::new(r"C:\Users\Ada B\Sep")));
        assert_eq!(program_in(r"C:\a.exe -x"), Path::new(r"C:\a.exe"));
        assert_eq!(program_in(""), Path::new(""));
    }
}
