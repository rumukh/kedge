//! `sepulkit autostart`: the same switch as in the settings of the window.

use sepulkit_link::place::Place;
use sepulkit_supervisor::autostart::{Autostart, FORBIDDEN, NOT_INSTALLED, look, set};
use serde_json::json;
use tokio::task::spawn_blocking;

use crate::{
    args::Switch,
    link::Result,
    once::{line, print_json},
    work::only_for_users,
};

pub async fn run(wish: Option<Switch>, json: bool) -> Result<()> {
    if !cfg!(windows) {
        return Err(match cfg!(target_os = "linux") {
            true => "This is only for Windows. Here, `sepulkit service install` does it.",
            false => "This is only for Windows. Here, Sepulkit starts when you use it.",
        }
        .into());
    }
    if wish.is_some() {
        only_for_users()?;
    }
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let done = spawn_blocking(move || {
        if let Some(wish) = wish {
            set(&place, wish == Switch::On)?;
        }
        look(&place).ok_or(NOT_INSTALLED.to_owned())
    });
    let state = done.await.map_err(|error| error.to_string())??;
    if json {
        let state = match state {
            Autostart::On => "on",
            Autostart::Off => "off",
            Autostart::OffInWindows => "offInWindows",
            Autostart::Forbidden => "forbidden",
        };
        print_json(&json!({ "autostart": state }));
        return Ok(());
    }
    line(match state {
        Autostart::On => {
            "Sepulkit starts with Windows: when you've signed in, it works in the background, without a \
             window."
        }
        Autostart::Off => {
            "Sepulkit doesn't start with Windows. `sepulkit autostart on` changes that."
        }
        Autostart::OffInWindows => {
            "Sepulkit doesn't start with Windows, because it's switched off in the Task Manager or in the \
             settings of Windows. `sepulkit autostart on` switches it on there, too."
        }
        Autostart::Forbidden => FORBIDDEN,
    });
    Ok(())
}
