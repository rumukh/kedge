//! What models can take besides text: images and recordings. Whoever sends one first makes sure that a
//! server takes it, because it stays in the conversation.

use std::io;

use sepulkit_core::{
    blob::{BlobId, Blobs},
    message::Part,
};

pub use crate::image::is_too_large;
use crate::{image, recording};

/// Something else that isn't text. It's only known by its first bytes, never by its name.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Image(::image::ImageFormat),
    Recording,
}

/// The type of a recording that's [ready](Media) for a model.
pub fn type_of_recording(start: &[u8]) -> Option<&'static str> {
    recording::type_of(start)
}

/// Ready for a model.
pub struct Media {
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
    /// How long it takes to hear it. Always `None` for an image.
    pub millis: Option<u64>,
    /// What a model should know about it.
    pub note: String,
    is_recording: bool,
}

impl Kind {
    /// `start` can be the whole file, or its first 64 KB.
    pub fn of(start: &[u8]) -> Option<Self> {
        match image::format(start) {
            Some(format) => Some(Self::Image(format)),
            None => recording::is_one(start).then_some(Self::Recording),
        }
    }

    /// Whether it's worth it to read all of it. Images get smaller, but recordings don't. The error is for a
    /// model, like the one of [`prepare`](Self::prepare).
    pub fn check_size(self, size: u64) -> Result<(), String> {
        match self {
            Self::Recording if size > recording::LARGEST_FILE => Err(recording::too_large(size)),
            _ => Ok(()),
        }
    }

    pub fn prepare(self, bytes: Vec<u8>) -> Result<Media, String> {
        self.check_size(bytes.len() as u64)?;
        Ok(match self {
            Self::Image(format) => {
                let picture = image::prepare(bytes, format)?;
                Media {
                    bytes: picture.bytes,
                    media_type: picture.media_type,
                    millis: None,
                    note: picture.note,
                    is_recording: false,
                }
            }
            Self::Recording => {
                let recording = recording::check(&bytes)?;
                Media {
                    bytes,
                    media_type: recording.media_type,
                    millis: recording.millis,
                    note: recording.note,
                    is_recording: true,
                }
            }
        })
    }
}

impl Media {
    /// Blocks until it's on the disk.
    pub fn save(&self, blobs: &dyn Blobs) -> io::Result<Part> {
        Ok(self.part(blobs.write(&self.bytes)?))
    }

    /// `blob` has its content.
    pub fn part(&self, blob: BlobId) -> Part {
        let media_type = self.media_type.into();
        match self.is_recording {
            false => Part::Image { blob, media_type },
            true => Part::File {
                blob,
                media_type,
                millis: self.millis,
            },
        }
    }
}
