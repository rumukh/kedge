//! What makes a recording heard. Nobody pays for it as long as nobody listens: before somebody starts one, there's no
//! thread, no device and no memory, and when it's over, all of that goes again.
//!
//! The system does the work, so there's nothing to download for it. Windows plays everything that models can hear. Its
//! own player needs an extension from the Store for some kinds, and so does this. Nobody has the app on other systems
//! yet. Wherever something can't be played, the user's own player gets it, see [`Trouble::Unfit`].

use std::{sync::Arc, time::Duration};

#[cfg(windows)]
mod windows;

/// A recording, as it is in its file.
#[derive(Clone)]
pub struct Sound {
    pub content: Arc<[u8]>,
    kind: Kind,
}

/// For example `audio/ogg`, and how such a file ends.
type Kind = (&'static str, &'static str);

const MP3: Kind = ("audio/mpeg", "mp3");

/// What it really is. Its name and whoever has sent it can say something else. `None` if it isn't a recording.
fn kind(content: &[u8]) -> Option<Kind> {
    Some(match content {
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'A',
            b'V',
            b'E',
            ..,
        ] => ("audio/wav", "wav"),
        [b'O', b'g', b'g', b'S', ..] => ("audio/ogg", "ogg"),
        [b'f', b'L', b'a', b'C', ..] => ("audio/flac", "flac"),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => ("audio/mp4", "m4a"),
        [0x1a, 0x45, 0xdf, 0xa3, ..] => ("audio/webm", "webm"),
        [b'I', b'D', b'3', ..] | [0xff, 0xe0..=0xff, ..] => MP3,
        _ => return None,
    })
}

impl Sound {
    /// `known` is its type if the host has looked into it. An MP3 can begin with anything, and only the host looks for
    /// its first piece.
    pub fn new(content: Vec<u8>, known: Option<&str>) -> Option<Self> {
        let known = known.filter(|known| *known == MP3.0).map(|_| MP3);
        let kind = kind(&content).or(known)?;
        let content = content.into();
        Some(Self { content, kind })
    }

    /// How its file ends.
    pub fn ending(&self) -> &'static str {
        self.kind.1
    }
}

/// What somebody hears about a recording that plays. It comes from other threads.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// It goes on from here.
    Plays {
        at: Duration,
        /// Of all of it. `None` if the file doesn't say that.
        length: Option<Duration>,
    },
    /// Nothing can be heard for a moment.
    Waits,
    Ended,
    Failed(Trouble),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// Nothing here can play this kind of file.
    Unfit,
    /// There's nothing to hear it with.
    NoDevice,
    Other(String),
}

pub type Tell = Arc<dyn Fn(News) + Send + Sync>;

/// Dropping it ends the sound at once.
pub struct Playing(#[expect(dead_code, reason = "only its end matters")] Box<dyn Send>);

impl Playing {
    pub fn new(until: impl Send + 'static) -> Self {
        Self(Box::new(until))
    }
}

/// Starts a recording at this time. This never blocks.
pub fn play(sound: Sound, from: Duration, tell: Tell) -> Playing {
    #[cfg(windows)]
    return windows::play(sound, from, tell);
    #[cfg(not(windows))]
    {
        let _ = (sound, from);
        tell(News::Failed(Trouble::Unfit));
        Playing::new(())
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::*;

    /// Otherwise, another program would get it with a name that doesn't fit.
    #[test]
    fn a_recording_is_what_is_in_there() {
        let recordings = Path::new("../sepulkit-tools/tests/recordings");
        for (name, ending) in [
            ("vorbis.ogg", "ogg"),
            ("opus.ogg", "ogg"),
            ("tone.m4a", "m4a"),
            ("tone.mp3", "mp3"),
            ("tone.webm", "webm"),
            ("tone.mka", "webm"),
        ] {
            let content = fs::read(recordings.join(name)).unwrap();
            assert_eq!(
                Sound::new(content, None).unwrap().ending(),
                ending,
                "{name}"
            );
        }
        let wav = b"RIFF\x24\0\0\0WAVEfmt ".to_vec();
        let other = Some("audio/mpeg");
        assert_eq!(Sound::new(wav, other).unwrap().ending(), "wav");
        for other in [
            &b""[..],
            b"MZ\x90\0",
            b"#EXTM3U\nhttps://example.com/a.ts",
            b"<ASX>",
        ] {
            assert!(Sound::new(other.to_vec(), None).is_none(), "{other:?}");
            assert!(
                Sound::new(other.to_vec(), Some("audio/ogg")).is_none(),
                "{other:?}"
            );
        }
        // Somebody has cut it out of a longer one.
        let piece = || b"\0\0\xff\xfb".to_vec();
        let ending = |known| Sound::new(piece(), known).map(|sound| sound.ending());
        assert_eq!(
            [ending(Some("audio/mpeg")), ending(None)],
            [Some("mp3"), None]
        );
    }
}
