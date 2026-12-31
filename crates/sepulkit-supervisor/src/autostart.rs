//! Starting with Windows: after the user has signed in, Sepulkit works in the background, and a window
//! only opens when they want one. It's off until they turn it on.
//!
//! What counts is only what Windows itself has written down, so nobody has to keep that and a setting
//! of ours the same. Windows starts the launcher of the supervisor, because its path never changes, see
//! [`Launcher::wake`](crate::launch::Launcher::wake). The one of the window would be wrong: while it's
//! running, no other can take its place. So right after an update, it may still be from a version that
//! would open the window.
//!
//! On Linux, `sepulkit service` does more than this. On the Mac, nobody has asked for it yet.

#[cfg(windows)]
use std::path::Path;

use sepulkit_link::place::Place;

#[cfg(windows)]
use crate::{
    platform::registry::{Startup, leads_into, program_in},
    version::{LAUNCHERS, program},
};

/// Whether Sepulkit starts with Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Autostart {
    On,
    Off,
    /// The user has switched it off in the Task Manager, or in the settings of Windows.
    OffInWindows,
    /// An administrator doesn't want programs to do that.
    Forbidden,
}

/// Why it can't be [`On`](Autostart::On).
pub const FORBIDDEN: &str =
    "An administrator of this computer doesn't let programs start with Windows.";

/// Why there's no such switch for a copy that somebody only tries out.
pub const NOT_INSTALLED: &str =
    "Only the Sepulkit that's installed here can start with Windows, and this isn't that one.";

/// `None` if there's no such switch: on other systems, and for a Sepulkit that isn't the user's own,
/// such as one for a test. Blocks.
pub fn look(place: &Place) -> Option<Autostart> {
    #[cfg(windows)]
    return Startup::of(&place.folder).map(|startup| state(&startup, place));
    #[cfg(not(windows))]
    {
        let _ = place;
        None
    }
}

/// Turns it on or off. The error is for the user. Blocks.
pub fn set(place: &Place, is_on: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        let startup = Startup::of(&place.folder).ok_or(NOT_INSTALLED)?;
        turn(&startup, place, is_on)
    }
    #[cfg(not(windows))]
    {
        let _ = (place, is_on);
        Err("This is only for Windows.".into())
    }
}

/// If Windows wouldn't find the program any more, it gets to know where that is now. But only if the
/// user still wants it to start. Blocks.
#[cfg(windows)]
pub fn repair(place: &Place) {
    if let Some(startup) = Startup::of(&place.folder)
        && let Err(problem) = mend(&startup, place)
    {
        tracing::warn!("Sepulkit doesn't start with Windows any more. {problem}");
    }
}

#[cfg(windows)]
fn mend(startup: &Startup, place: &Place) -> Result<(), String> {
    match is_lost(startup) {
        true => turn(startup, place, true),
        false => Ok(()),
    }
}

/// Before Sepulkit goes from this computer. An entry of another one stays. Blocks.
#[cfg(windows)]
pub fn remove(place: &Place) -> std::io::Result<()> {
    take_out(&Startup::for_removal(), &place.folder)
}

#[cfg(windows)]
fn state(startup: &Startup, place: &Place) -> Autostart {
    let command = startup.command();
    let starts = command.is_some_and(|command| {
        program_in(&command).is_file() && leads_into(&command, &place.folder)
    });
    match starts {
        _ if startup.is_forbidden() => Autostart::Forbidden,
        true if startup.is_switched_off() => Autostart::OffInWindows,
        true => Autostart::On,
        false => Autostart::Off,
    }
}

#[cfg(windows)]
fn turn(startup: &Startup, place: &Place, is_on: bool) -> Result<(), String> {
    let refused = |error| format!("Windows doesn't allow it: {error}.");
    if !is_on {
        // If it's lost, somebody would find it again.
        let taken = match is_lost(startup) {
            true => startup.take_out(),
            false => take_out(startup, &place.folder),
        };
        return taken.map_err(refused);
    }
    if startup.is_forbidden() {
        return Err(FORBIDDEN.into());
    }
    let launcher = program::path(&place.folder.join(LAUNCHERS), program::SUPERVISOR);
    if !launcher.is_file() {
        let launcher = launcher.display();
        return Err(format!(
            "There's no {launcher}, and that's what Windows would start. If Sepulkit has just been \
             updated, try it again in a minute."
        ));
    }
    let command = format!("\"{}\"", launcher.display());
    startup.put(&command).map_err(refused)?;
    match state(startup, place) {
        Autostart::On => Ok(()),
        // Some programs watch over this list.
        _ => {
            Err("Another program on this computer doesn't let Sepulkit start with Windows.".into())
        }
    }
}

/// Whether the user wants it to start, but there's nothing where it should be.
#[cfg(windows)]
fn is_lost(startup: &Startup) -> bool {
    let command = startup.command();
    command.is_some_and(|command| !program_in(&command).is_file()) && !startup.is_switched_off()
}

#[cfg(windows)]
fn take_out(startup: &Startup, folder: &Path) -> std::io::Result<()> {
    let command = startup.command();
    match command.is_some_and(|command| leads_into(&command, folder)) {
        true => startup.take_out(),
        false => Ok(()),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::platform::lists::Lists;

    /// An installed Sepulkit, and the lists of Windows.
    struct Rig {
        lists: Lists,
        startup: Startup,
        place: Place,
        _folder: TempDir,
    }

    impl Rig {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let place = Place::new(&folder.path().join("Sepulkit")).unwrap();
            let lists = Lists::of_a_test();
            let rig = Self {
                startup: Startup::at_the_lists(lists.path()),
                lists,
                place,
                _folder: folder,
            };
            fs::create_dir(rig.launcher().parent().unwrap()).unwrap();
            fs::write(rig.launcher(), "").unwrap();
            rig
        }

        fn launcher(&self) -> std::path::PathBuf {
            self.place.folder.join(r"bin\sepulkit-supervisor.exe")
        }

        fn state(&self) -> Autostart {
            state(&self.startup, &self.place)
        }

        fn turn(&self, is_on: bool) -> Result<(), String> {
            turn(&self.startup, &self.place, is_on)
        }

        fn mend(&self) -> Autostart {
            mend(&self.startup, &self.place).unwrap();
            self.state()
        }
    }

    #[test]
    fn the_switch_says_what_windows_does() {
        let rig = Rig::new();
        assert_eq!(rig.state(), Autostart::Off);
        rig.turn(true).unwrap();
        assert_eq!(rig.state(), Autostart::On);
        let command = format!("\"{}\"", rig.launcher().display());
        assert_eq!(rig.startup.command(), Some(command));

        // In the Task Manager, a user has switched it off and on.
        for (mark, expected) in [
            (1, Autostart::OffInWindows),
            (2, Autostart::On),
            (3, Autostart::OffInWindows),
            (4, Autostart::On),
        ] {
            rig.lists.mark(mark);
            assert_eq!(rig.state(), expected, "{mark}");
        }
        rig.lists.mark(3);
        rig.turn(true).unwrap();
        assert_eq!(rig.state(), Autostart::On);
        assert!(!rig.lists.has_mark());

        rig.lists.mark(2);
        for _ in 0..2 {
            rig.turn(false).unwrap();
            assert_eq!(rig.state(), Autostart::Off);
            assert_eq!(rig.startup.command(), None);
            assert!(!rig.lists.has_mark());
        }
    }

    #[test]
    fn it_says_what_is_in_the_way() {
        let rig = Rig::new();
        fs::remove_file(rig.launcher()).unwrap();
        let problem = rig.turn(true).unwrap_err();
        assert!(problem.contains("sepulkit-supervisor.exe"), "{problem}");
        assert_eq!(rig.startup.command(), None);
        fs::write(rig.launcher(), "").unwrap();
        rig.turn(true).unwrap();
        rig.lists.forbid();
        assert_eq!(rig.state(), Autostart::Forbidden);
        assert_eq!(rig.turn(true).unwrap_err(), FORBIDDEN);
        rig.turn(false).unwrap();
        assert_eq!(rig.startup.command(), None);
    }

    #[test]
    fn a_lost_entry_finds_its_program_again() {
        let rig = Rig::new();
        assert_eq!(rig.mend(), Autostart::Off, "nobody wanted it");

        let lost = r#""C:\nowhere\Sepulkit\bin\sepulkit-supervisor.exe""#;
        rig.lists.start(lost);
        assert_eq!(rig.state(), Autostart::Off, "Windows starts nothing");
        rig.lists.mark(3);
        assert_eq!(rig.mend(), Autostart::Off, "the user has switched it off");
        assert_eq!(rig.startup.command().as_deref(), Some(lost));
        rig.lists.mark(2);
        assert_eq!(rig.mend(), Autostart::On);

        // Nobody finds it again if the user doesn't want it any more.
        rig.lists.start(lost);
        rig.turn(false).unwrap();
        assert_eq!(rig.mend(), Autostart::Off);

        // What works stays as it is, also if somebody else has written it.
        let other = format!("\"{}\"", std::env::current_exe().unwrap().display());
        rig.lists.start(&other);
        assert_eq!(rig.mend(), Autostart::Off);
        assert_eq!(rig.startup.command(), Some(other));
    }

    #[test]
    fn only_its_own_entry_goes_with_a_sepulkit() {
        let rig = Rig::new();
        rig.turn(true).unwrap();
        rig.lists.mark(3);
        let other = rig.place.folder.with_file_name("Sepulkit-other");
        take_out(&rig.startup, &other).unwrap();
        assert_eq!(rig.state(), Autostart::OffInWindows);
        // Its programs may be gone already.
        fs::remove_file(rig.launcher()).unwrap();
        take_out(&rig.startup, &rig.place.folder).unwrap();
        assert_eq!(rig.startup.command(), None);
        assert!(!rig.lists.has_mark());
        take_out(&rig.startup, &rig.place.folder).unwrap();
    }
}
