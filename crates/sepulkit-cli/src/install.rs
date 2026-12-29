//! `sepulkit install`: from the folder of a release to a running version.
//!
//! It's the one place that knows how that's done. The installer for Windows only puts the folder
//! somewhere and calls this, and so does an earlier version that has downloaded a later one. So the
//! arguments of this command may only grow.

use std::path::Path;

use semver::Version as Number;
use sepulkit_link::{place::Place, versions::RunningVersion};
use sepulkit_supervisor::{
    run::own_folder,
    state::{self, Version},
    version::{Manifest, Versions, unpacked},
};
use serde_json::json;
use tokio::task::spawn_blocking;

use crate::{
    args::Install,
    link::Result,
    once::print_json,
    takeover::{How, Running, add, bring_in, running},
    work::only_for_users,
};

pub async fn run(wish: Install, json: bool) -> Result<()> {
    if wish.now {
        // It stops what others are doing.
        only_for_users()?;
    }
    let place = Place::from_env().map_err(|error| error.to_string())?;
    // Before anything changes. Nothing would start afterwards.
    place.check()?;
    let versions = Versions::of(&place.folder);
    let own = own_folder().map_err(|error| error.to_string())?;
    if versions.at(&own).folder.is_none() {
        return Err(
            "This Sepulkit is installed already. `sepulkit update` looks for a later one.".into(),
        );
    }
    let read = spawn_blocking(move || unpacked(&own)).await;
    let (manifest, sources) = read.map_err(|error| error.to_string())??;
    let number = manifest.number.clone();
    let compare = |other: &str| {
        let about = versions.manifest(&Version::named(other));
        allow(&number, &about.unwrap_or_default())
    };

    let running = running(&place, &versions).await?;
    let current = match &running {
        Running::Host(running) => Some(running.name.clone()),
        // It doesn't start any more, but it's still what the user wants to have.
        Running::Nothing => {
            let state = state::read(&versions.state()).ok().flatten();
            state.and_then(|state| state.current).map(|it| it.name)
        }
    };
    if let (Some(current), false) = (current, wish.anyway)
        && let Err(reason) = compare(&current)
    {
        if json {
            // The installer for Windows asks the user then.
            print_json(&json!({ "refused": reason }));
        }
        return Err(format!("{reason} `--anyway` installs it all the same."));
    }
    let version = add(&versions, &running, manifest, sources).await?;
    let how = How {
        at_once: wish.now,
        waits: !wish.no_wait,
        is_compared: !wish.anyway,
        json,
    };
    let compare = async |other: &RunningVersion| compare(&other.name);
    bring_in(place.clone(), running, &version, how, compare).await?;
    #[cfg(unix)]
    // Another folder is for a test, or for somebody who knows what they're doing.
    if place.is_usual() {
        link_into_path(&place);
    }
    #[cfg(windows)]
    if let Err(error) =
        sepulkit_supervisor::platform::registry::set_listed_version(&place.folder, &number)
    {
        crate::screen::note(&format!(
            "! The list of apps in the settings of Windows still has the last version: {error}."
        ));
    }
    Ok(())
}

/// A release doesn't take the place of a later one, or of something that only this computer has,
/// unless the user says so. `current` is what counts now.
pub fn allow(number: &str, current: &Manifest) -> Result<()> {
    if current.name.is_empty() {
        // Nobody knows anything about it, so there's nothing to compare.
        return Ok(());
    }
    if !current.is_release {
        let source = current.source.as_deref().map(Path::display);
        let source = source.map(|source| format!(" from the code in {source}"));
        return Err(format!(
            "The version {} was built{}. Sepulkit {number} doesn't have what was changed there, so \
             that would be gone.",
            current.name,
            source.unwrap_or_default(),
        ));
    }
    match is_later(&current.number, number) {
        true => Err(format!(
            "Sepulkit {} is installed already, and that's later than {number}.",
            current.number
        )),
        false => Ok(()),
    }
}

/// Whether the first number is a later one than the second.
pub fn is_later(first: &str, second: &str) -> bool {
    let [first, second] = [first, second].map(|number| Number::parse(number).ok());
    first
        .zip(second)
        .is_some_and(|(first, second)| first > second)
}

/// Lets a shell find `sepulkit`. If somebody has another program with this name, that one stays.
#[cfg(unix)]
fn link_into_path(place: &Place) {
    use std::{env, fs, os::unix::fs::symlink};

    use sepulkit_supervisor::version::{LAUNCHERS, program};

    let Some(home) = env::home_dir() else {
        return;
    };
    let launcher = place.folder.join(LAUNCHERS).join(program::CLI);
    let link = home.join(".local/bin").join(program::CLI);
    if fs::symlink_metadata(&link).is_err() {
        let made = fs::create_dir_all(home.join(".local/bin"));
        let made = made.and_then(|()| symlink(&launcher, &link));
        crate::screen::note(&match made {
            Ok(()) => format!(
                "`sepulkit` is in {} now. If your shell doesn't find it, log in again.",
                home.join(".local/bin").display()
            ),
            Err(error) => format!("! {} can't be made: {error}.", link.display()),
        });
    } else if fs::read_link(&link).ok() != Some(launcher.clone()) {
        crate::screen::note(&format!(
            "! {} is something else, so it stays. This Sepulkit is {}.",
            link.display(),
            launcher.display()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_only_takes_the_place_of_an_earlier_one() {
        let release = |number: &str| Manifest {
            name: number.into(),
            number: number.into(),
            is_release: true,
            ..Manifest::default()
        };
        for (number, current, is_fine) in [
            ("0.2.0", "0.1.9", true),
            ("0.10.0", "0.9.0", true),
            ("0.2.0", "0.2.0", true),
            ("0.2.0", "0.2.0-beta.1", true),
            ("0.2.0-beta.1", "0.2.0", false),
            ("0.1.0", "0.2.0", false),
        ] {
            let allowed = allow(number, &release(current));
            assert_eq!(allowed.is_ok(), is_fine, "{number} after {current}");
        }
        assert!(allow("0.1.0", &Manifest::default()).is_ok());
        let own = Manifest {
            name: "20261227-201500-ab12cd3".into(),
            number: "0.1.0".into(),
            source: Some("/code/sepulkit".into()),
            ..Manifest::default()
        };
        let problem = allow("9.0.0", &own).unwrap_err();
        assert!(problem.contains("/code/sepulkit"), "{problem}");
    }
}
