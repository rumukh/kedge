//! Gets what somebody has published, exactly as it has to be.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use flate2::read::GzDecoder;
use reqwest::{Client, Response, StatusCode};
use sepulkit_supervisor::version::hash;
use serde::Deserialize;
use tokio::{task::spawn_blocking, time::sleep};

use crate::{link::Result, screen::note};

/// So often, a download is tried.
const TRIES: u32 = 3;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Archive {
    pub name: String,
    /// In bytes.
    pub size: u64,
    pub sha256: String,
}

pub fn client() -> Result<Client> {
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .user_agent(concat!("sepulkit/", env!("CARGO_PKG_VERSION")))
        .build();
    client.map_err(|error| error.to_string())
}

/// Returns the folder with everything that's in the archive. It's in the folder `to`. `what` is a name for
/// the user.
pub async fn get(
    client: &Client,
    what: &str,
    url: &str,
    archive: &Archive,
    to: &Path,
) -> Result<PathBuf> {
    let file = to.join("archive");
    let mut tries = 1;
    while let Err(problem) = download(client, url, archive, &file).await {
        if tries == TRIES {
            return Err(format!("Can't download {what}: {problem}"));
        }
        note(&format!("That didn't work, so it's tried again: {problem}"));
        sleep(Duration::from_secs(2 * u64::from(tries))).await;
        tries += 1;
    }
    let expected = archive.sha256.clone();
    let to = to.join("unpacked");
    let unpacked = spawn_blocking(move || {
        if hash(&file)? != expected {
            return Err(io::Error::other("it isn't what was published"));
        }
        unpack(&file, &to)
    });
    let unpacked = unpacked.await.map_err(|error| error.to_string())?;
    unpacked.map_err(|error| format!("{what} can't be unpacked: {error}."))
}

async fn download(client: &Client, url: &str, archive: &Archive, to: &Path) -> Result<()> {
    let mut response = ask(client, url).await?;
    let failed = |error: io::Error| format!("{}: {error}.", to.display());
    let mut file = File::create(to).map_err(failed)?;
    let mut size = 0;
    while let Some(piece) = response.chunk().await.map_err(describe)? {
        size += piece.len() as u64;
        if size > archive.size {
            return Err(format!("{url} is larger than it should be."));
        }
        file.write_all(&piece).map_err(failed)?;
    }
    match size == archive.size {
        true => Ok(()),
        false => Err(format!("{url} isn't complete.")),
    }
}

pub async fn ask(client: &Client, url: &str) -> Result<Response> {
    let response = client.get(url).send().await.map_err(describe)?;
    match response.status() {
        StatusCode::OK => Ok(response),
        StatusCode::NOT_FOUND => Err(format!("There's nothing at {url}.")),
        other => Err(format!("{url} says {other}.")),
    }
}

/// In the words of the innermost error, because the others only say that something is wrong.
pub fn describe(error: reqwest::Error) -> String {
    let mut deepest: &dyn std::error::Error = &error;
    while let Some(source) = deepest.source() {
        deepest = source;
    }
    let url = error.url().map(|url| format!("{url}: "));
    format!("{}{deepest}.", url.unwrap_or_default())
}

/// Everything is in one folder in the archive. Returns that.
fn unpack(archive: &Path, to: &Path) -> io::Result<PathBuf> {
    let mut archive = tar::Archive::new(GzDecoder::new(File::open(archive)?));
    fs::create_dir(to)?;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        // There are no links in there, so one could only be meant to lead somewhere else.
        if kind.is_file() || kind.is_dir() {
            entry.unpack_in(to)?;
        }
    }
    let folder = fs::read_dir(to)?.next();
    let folder = folder.ok_or_else(|| io::Error::other("there's nothing in it"))??;
    Ok(folder.path())
}
