//! Pictures of panels, for the agents that write them.
//!
//! Sepulkit's app draws them, but without a window and without the graphics card. So they look as the
//! user would see them, there's never anything else in them, and nobody has to take a picture of the
//! screen. It works wherever the app is installed, also if nobody uses it.

use std::{io, path::Path, process::Stdio, time::Duration};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use sepulkit_extension_messages::{DRAW, Draw, Drawn, read, write};
use serde_json::value::RawValue;
use tokio::{io::AsyncWriteExt as _, process::Command, time::timeout};

/// It takes a fraction of a second, unless the computer is very busy.
const PATIENCE: Duration = Duration::from_secs(20);

/// Draws these trees of parts, each as a PNG. `folder` is the one of Sepulkit, because the user's theme
/// and text size are in there. The error is for the agent.
pub async fn draw(
    app: Option<&Path>,
    folder: &Path,
    trees: impl Iterator<Item = &str>,
) -> Result<Vec<Vec<u8>>, String> {
    let app = app.filter(|app| app.exists());
    let app = app.ok_or("There are no pictures, because Sepulkit's app isn't on this device.")?;
    let trees = trees.filter_map(|tree| RawValue::from_string(tree.to_owned()).ok());
    let draw = Draw {
        trees: trees.collect(),
    };
    let drawn = timeout(PATIENCE, ask(app, folder, &draw)).await;
    let drawn = drawn.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
    let drawn = drawn.map_err(|error| {
        tracing::warn!(%error, "panels couldn't be drawn for an agent");
        format!("There are no pictures, because they couldn't be drawn: {error}")
    })?;
    let pictures = drawn.pictures.into_iter();
    Ok(pictures
        .map(|picture| BASE64_STANDARD.decode(picture).unwrap_or_default())
        .collect())
}

async fn ask(app: &Path, folder: &Path, draw: &Draw) -> io::Result<Drawn> {
    let mut command = Command::new(app);
    command
        .arg(DRAW)
        .env("SEPULKIT_FOLDER", folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn()?;
    let mut message = Vec::new();
    write(&mut message, draw)?;
    let mut input = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
    input.write_all(&message).await?;
    drop(input);
    let output = child.wait_with_output().await?;
    let drawn = read(&mut output.stdout.as_slice())?;
    drawn.ok_or_else(|| io::Error::other(format!("the app has ended with {}", output.status)))
}
