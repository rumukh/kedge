//! The recordings of a conversation. Nobody loads one before the user wants to hear it, and whatever plays it is up
//! to the app. It says with [`Heard`] how that goes.

use std::time::{Duration, Instant};

use ahp_types::state::{MessageAttachment, ResourceResponsePart, ToolResultContent};
use sepulkit_link::extension::{self, ImageInText};

use crate::{contents::Read, safe, words};

/// How much is shown of a name, in characters.
const LONGEST_NAME: usize = 200;

/// Of anything shorter, a time with minutes would say nothing.
const SHORT: Duration = Duration::from_secs(10);

/// What's known about a recording before somebody hears it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    pub source: Source,
    /// It's never empty, and it can be shown as it is.
    pub name: String,
    /// For example `audio/ogg`.
    pub kind: String,
    /// `None` if nobody has said it.
    pub length: Option<Duration>,
}

/// Where it is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// The host has it.
    Kept(Read),
    /// A file on the computer of the host, as the user has named it in a prompt. The path can begin in the folder
    /// of the session. By now, something else can be in there.
    File(String),
}

impl Recording {
    fn new(source: Source, name: &str, kind: &str, length: Option<Duration>) -> Self {
        let name = safe::line(name);
        let name = safe::short(name.trim(), LONGEST_NAME);
        Self {
            source,
            name: match name.is_empty() {
                true => "Recording".to_owned(),
                false => name.into_owned(),
            },
            kind: kind.to_owned(),
            length,
        }
    }

    /// One that the host has. Nothing comes from the web.
    fn kept(uri: &str, nonce: Option<&str>, kind: Option<&str>, name: &str) -> Option<Self> {
        let kind = kind.filter(|kind| is_recording(kind))?;
        let (scheme, _) = uri.split_once(':')?;
        let is_kept = !["http", "https", "file", "data"]
            .iter()
            .any(|other| scheme.eq_ignore_ascii_case(other));
        let length = extension::millis(uri).map(Duration::from_millis);
        // The same recording can be in several places, and each of them may say something else about it.
        let content = match uri.split_once('?') {
            Some((content, _)) if uri.starts_with(extension::BLOB) => content,
            _ => uri,
        };
        let source = Source::Kept(Read::whole(content, nonce));
        is_kept.then(|| Self::new(source, name, kind, length))
    }

    /// The recording that comes with a message, if this is one.
    pub fn attached(attachment: &MessageAttachment) -> Option<Self> {
        let MessageAttachment::Resource(it) = attachment else {
            return None;
        };
        let kind = it.content_type.as_deref();
        Self::kept(&it.uri, it.nonce.as_deref(), kind, &it.label)
    }

    /// The same for a file that the user has named in a prompt. Only its name says what it is.
    pub fn named(path: &str) -> Option<Self> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let (_, ending) = name.rsplit_once('.')?;
        // A film ends with `webm`, too.
        let kind = match &*ending.to_ascii_lowercase() {
            "wav" => "audio/wav",
            "ogg" | "oga" | "opus" => "audio/ogg",
            "mp3" => "audio/mpeg",
            "m4a" => "audio/mp4",
            "flac" => "audio/flac",
            _ => return None,
        };
        Some(Self::new(Source::File(path.to_owned()), name, kind, None))
    }

    /// The same for a part of an answer. `about` is what its address says about it.
    pub fn shown(part: &ResourceResponsePart, about: Option<&ImageInText>) -> Option<Self> {
        let name = about.map(ImageInText::name).unwrap_or_default();
        let kind = part.content_type.as_deref();
        Self::kept(&part.uri, part.nonce.as_deref(), kind, &name)
    }

    /// The same for something that a call has returned.
    pub fn returned(part: &ToolResultContent, name: &str) -> Option<Self> {
        let ToolResultContent::Resource(it) = part else {
            return None;
        };
        let kind = it.content_type.as_deref();
        Self::kept(&it.uri, it.nonce.as_deref(), kind, name)
    }

    /// With this name, if it isn't empty.
    pub fn called(self, name: &str) -> Self {
        match name.trim().is_empty() {
            true => self,
            false => Self::new(self.source, name, &self.kind, self.length),
        }
    }

    /// For whoever can't play it.
    pub fn describe(&self) -> String {
        let length = self.length.map(|length| format!(", {}", time(length)));
        format!("Recording: {}{}", self.name, length.unwrap_or_default())
    }
}

/// Whether this type stands for a recording.
pub fn is_recording(content_type: &str) -> bool {
    let kind = content_type.get(.."audio/".len());
    kind.is_some_and(|kind| kind.eq_ignore_ascii_case("audio/"))
}

/// The recording that the user has started last, as far as the app knows.
#[derive(Clone, Debug, PartialEq)]
pub struct Heard {
    pub source: Source,
    pub state: State,
    /// How long it really is.
    pub length: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// It's on its way, and begins here.
    Coming {
        at: Duration,
        /// By now, the user should know why there's nothing to hear.
        is_slow: bool,
    },
    /// It was here at that moment.
    Plays {
        at: Duration,
        since: Instant,
    },
    Paused(Duration),
    /// Why there's nothing to hear, or where else there is.
    Said {
        words: String,
        is_problem: bool,
    },
}

impl Heard {
    /// Where it is now.
    pub fn at(&self, now: Instant) -> Duration {
        let at = match self.state {
            State::Coming { at, .. } | State::Paused(at) => at,
            State::Plays { at, since } => at + now.saturating_duration_since(since),
            State::Said { .. } => Duration::ZERO,
        };
        at.min(self.length.unwrap_or(Duration::MAX))
    }

    pub fn plays(&self) -> bool {
        matches!(self.state, State::Plays { .. })
    }

    /// Whether it's about one of these.
    pub fn is_in(&self, recordings: &[Recording]) -> bool {
        recordings.iter().any(|it| it.source == self.source)
    }

    /// Whether the next press of its button ends it.
    pub fn is_on(&self) -> bool {
        matches!(self.state, State::Coming { .. } | State::Plays { .. })
    }
}

/// `2:36`, or `0.4 s` for something short.
pub fn time(time: Duration) -> String {
    if time < SHORT {
        return words::duration(time.as_millis() as i64);
    }
    clock(time)
}

fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    match minutes {
        0..60 => format!("{minutes}:{seconds:02}"),
        _ => format!("{}:{:02}:{seconds:02}", minutes / 60, minutes % 60),
    }
}

/// Where somebody is in a recording, such as `0:41 / 2:36`, or only `0:41` if the place for it `is_tight`. Of a short
/// one, only its length is worth a word. It's empty if there's nothing to say.
pub fn progress(at: Option<Duration>, length: Option<Duration>, is_tight: bool) -> String {
    match (at, length) {
        (_, Some(length)) if length < SHORT => time(length),
        (None, Some(length)) => clock(length),
        (Some(at), Some(length)) if !is_tight => format!("{} / {}", clock(at), clock(length)),
        (Some(at), _) => clock(at),
        (None, None) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json};

    use super::*;

    #[test]
    fn a_recording_says_what_it_is() {
        let uri = "x-sepulkit-content:/blob/ab?millis=156000";
        let part = json!({ "type": "resource", "uri": uri, "contentType": "audio/ogg" });
        let part: ToolResultContent = from_value(part).unwrap();
        let recording = Recording::returned(&part, " end.ogg\n").unwrap();
        assert_eq!(recording.describe(), "Recording: end.ogg, 2:36");
        assert_eq!(recording.kind, "audio/ogg");
        let content = "x-sepulkit-content:/blob/ab";
        assert_eq!(recording.source, Source::Kept(Read::whole(content, None)));
        let called = recording.called("The ending");
        assert_eq!(called.describe(), "Recording: The ending, 2:36");
        for (uri, kind) in [
            ("https://example.com/a.ogg", "audio/ogg"),
            ("file:///work/a.ogg", "audio/ogg"),
            ("data:audio/ogg;base64,T2dn", "audio/ogg"),
            ("x-sepulkit-content:/blob/ab", "image/png"),
        ] {
            let part = json!({ "type": "resource", "uri": uri, "contentType": kind });
            let part: ToolResultContent = from_value(part).unwrap();
            assert_eq!(Recording::returned(&part, "a"), None, "{uri}");
        }
    }

    #[test]
    fn a_file_is_known_by_its_ending() {
        for (path, name, kind) in [
            (r"C:\my music\End.OGG", "End.OGG", "audio/ogg"),
            ("sounds/jump.wav", "jump.wav", "audio/wav"),
            ("a.b.mp3", "a.b.mp3", "audio/mpeg"),
        ] {
            let recording = Recording::named(path).unwrap();
            assert_eq!((&*recording.name, &*recording.kind), (name, kind));
            assert_eq!(recording.source, Source::File(path.into()));
            assert_eq!(recording.length, None);
        }
        for path in ["", "ogg", "music.ogg/cover.png", "film.webm", "film.mp4"] {
            assert_eq!(Recording::named(path), None, "{path}");
        }
    }

    #[test]
    fn times_are_as_exact_as_they_have_to_be() {
        let seconds = |seconds: f64| Some(Duration::from_secs_f64(seconds));
        for (at, length, expected) in [
            (None, seconds(0.4), "0.4 s"),
            (seconds(0.2), seconds(0.4), "0.4 s"),
            (None, seconds(156.9), "2:36"),
            (seconds(41.2), seconds(156.9), "0:41 / 2:36"),
            (seconds(3_725.0), None, "1:02:05"),
            (None, None, ""),
        ] {
            assert_eq!(progress(at, length, false), expected);
        }
        let tight = |at, length| progress(at, length, true);
        assert_eq!(tight(seconds(41.2), seconds(156.9)), "0:41");
        assert_eq!(tight(seconds(0.2), seconds(0.4)), "0.4 s");
    }

    #[test]
    fn it_goes_on_by_itself_up_to_its_end() {
        let since = Instant::now();
        let source = Source::File("a.ogg".into());
        let mut heard = Heard {
            source,
            state: State::Plays {
                at: Duration::from_secs(5),
                since,
            },
            length: Some(Duration::from_secs(20)),
        };
        assert!(heard.is_on());
        let after = |heard: &Heard, seconds| heard.at(since + Duration::from_secs(seconds));
        assert_eq!(after(&heard, 3), Duration::from_secs(8));
        assert_eq!(after(&heard, 60), Duration::from_secs(20));
        heard.state = State::Paused(Duration::from_secs(5));
        assert_eq!(after(&heard, 3), Duration::from_secs(5));
        assert!(!heard.is_on());
    }
}
