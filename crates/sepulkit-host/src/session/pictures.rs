//! The pictures that an answer names, as in `![A chart](out/chart.png)`. It can also be a recording.
//!
//! The file can change, or be gone tomorrow, and clients on other devices can't read it anyway. So the
//! session keeps a copy of what it was when the agent wrote about it.

use std::{path::PathBuf, sync::Arc, time::Duration};

use sepulkit_core::{blob::Blobs, message::Picture};
use sepulkit_tools::pictures::{self, Finder, Named};
use tokio::time::timeout;

/// How many of one answer are shown. Nobody wants to see more of them.
const MOST: usize = 50;

/// How long the rest of the answer waits for one of them. A disk that takes longer has other problems.
const PATIENCE: Duration = Duration::from_secs(5);

/// Finds those of one answer.
pub struct Pictures {
    finder: Finder,
    /// Where the agent works.
    folder: PathBuf,
    blobs: Arc<dyn Blobs>,
    left: usize,
}

impl Pictures {
    pub fn new(folder: PathBuf, blobs: Arc<dyn Blobs>) -> Self {
        Self {
            finder: Finder::default(),
            folder,
            blobs,
            left: MOST,
        }
    }

    /// The next piece of a text, see [`Finder::add`].
    pub fn add(&mut self, piece: &str) -> Vec<(usize, Vec<Named>)> {
        self.finder.add(piece)
    }

    /// The text is complete.
    pub fn finish(&mut self) -> Vec<Named> {
        self.finder.finish()
    }

    /// Looks for the files and keeps what's in them. Returns each with what the text calls it. Those
    /// that aren't about an image on this computer are left out.
    pub async fn find(&mut self, images: Vec<Named>) -> Vec<(String, Picture)> {
        let mut found = Vec::new();
        for image in images {
            let places = image.places(&self.folder);
            if places.is_empty() || self.left == 0 {
                continue;
            }
            self.left -= 1;
            let (name, is_image) = (image.name(), image.is_image());
            let blobs = self.blobs.clone();
            let look = tokio::task::spawn_blocking(move || {
                let file = places.iter().find_map(|path| pictures::find_shown(path))?;
                let blob = blobs.write(&file.content).inspect_err(|error| {
                    tracing::warn!(%error, "couldn't keep a picture of an answer");
                });
                Some((blob.ok()?, file.media_type, file.size, file.millis))
            });
            let Ok(file) = timeout(PATIENCE, look).await else {
                tracing::warn!("a picture of an answer takes too long");
                // The next one would, too.
                self.left = 0;
                break;
            };
            let picture = match file.ok().flatten() {
                Some((blob, media_type, size, millis)) => Picture {
                    name,
                    blob: Some(blob),
                    media_type: media_type.into(),
                    size,
                    millis,
                },
                // The user should know that there was something to see.
                None if is_image => Picture {
                    name,
                    blob: None,
                    media_type: String::new(),
                    size: None,
                    millis: None,
                },
                None => continue,
            };
            found.push((image.address, picture));
        }
        found
    }
}
