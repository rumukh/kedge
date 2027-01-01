//! A file from this device for an agent on another one.

use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, Instant},
};

use ahp_types::{common::Uri, errors::ahp_error_codes::CONFLICT};
use base64::{Engine, prelude::BASE64_STANDARD};
use tokio::task::spawn_blocking;
use uuid::Uuid;

use super::Client;
use crate::extension::{ADD_FILE, AddFile, AddedFile};

/// In bytes. Everything else on the same connection waits for one piece at most. So the next one is
/// larger if this one was quick, and smaller if it was slow.
const SMALLEST_PIECE: usize = 32 * 1024;
const LARGEST_PIECE: usize = 1024 * 1024;
const QUICK: Duration = Duration::from_millis(100);
const SLOW: Duration = Duration::from_millis(400);

/// If the host has lost some of it, the client starts again, but not forever.
const MOST_STARTS: u32 = 3;

impl Client {
    /// Gives the agent of a session a file from this device. Returns where the agent finds it, or
    /// an error for the user. Like every request, this survives a lost connection. With the same `id`, it
    /// also survives the end of this program: the host still has the file, in the same place.
    ///
    /// If the host is on the same device, the agent can read the file where it is.
    pub async fn add_file(&self, session: &str, path: &Path, id: Uuid) -> Result<Uri, String> {
        let unreadable = |error: io::Error| format!("Can't read {}: {error}.", path.display());
        let opened = {
            let path = path.to_owned();
            blocking(move || open(&path)).await
        };
        let (mut file, size) = opened.map_err(unreadable)?;
        let name = path.file_name().unwrap_or(path.as_os_str());
        let mut piece = AddFile {
            channel: session.to_owned(),
            id,
            name: name.to_string_lossy().into_owned(),
            size,
            position: 0,
            data: String::new(),
        };
        let (mut length, mut starts) = (SMALLEST_PIECE, 1);
        loop {
            let position = piece.position;
            let most = (size - position).min(length as u64);
            let bytes;
            (file, bytes) = blocking(move || {
                let mut bytes = Vec::new();
                file.seek(SeekFrom::Start(position))?;
                file.by_ref().take(most).read_to_end(&mut bytes)?;
                Ok((file, bytes))
            })
            .await
            .map_err(unreadable)?;
            if bytes.len() as u64 != most {
                return Err(format!("{} has just changed.", path.display()));
            }
            piece.data = BASE64_STANDARD.encode(&bytes);

            let start = Instant::now();
            match self.request::<AddedFile>(ADD_FILE, &piece).await {
                Ok(AddedFile { file: Some(there) }) => return Ok(there),
                Ok(AddedFile { file: None }) if position + most < size => piece.position += most,
                Ok(AddedFile { file: None }) => {
                    return Err("The host has the file, but doesn't say where.".into());
                }
                Err(failure) if failure.code() == Some(CONFLICT) && starts < MOST_STARTS => {
                    (piece.position, starts) = (0, starts + 1);
                }
                Err(failure) => return Err(failure.to_string()),
            }
            length = match start.elapsed() {
                time if time < QUICK => (length * 2).min(LARGEST_PIECE),
                time if time > SLOW => (length / 2).max(SMALLEST_PIECE),
                _ => length,
            };
        }
    }
}

/// Also returns its size.
fn open(path: &Path) -> io::Result<(File, u64)> {
    let info = fs::metadata(path)?;
    // Opening a pipe or a device could take forever.
    match info.is_file() {
        true => Ok((File::open(path)?, info.len())),
        false => Err(io::Error::other("it isn't a file")),
    }
}

async fn blocking<R: Send + 'static>(
    work: impl FnOnce() -> io::Result<R> + Send + 'static,
) -> io::Result<R> {
    spawn_blocking(work).await.map_err(io::Error::other)?
}
