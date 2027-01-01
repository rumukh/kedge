//! What a recording is, without decoding it: its format, how long it is, and whether a model can take it.
//!
//! A server refuses a request with a recording that it can't read, just like one with a broken image. These
//! are the formats that OpenAI's server takes, tried in January 2027. It only goes by the type that comes
//! with them, so that one has to be right.

use std::time::Duration;

use sepulkit_core::{agent::recording_tokens, time::length};

use crate::text;

/// A request can have 32 MB, and Base64 makes a third more of them. The rest is for the conversation.
pub const LARGEST_FILE: u64 = 20_000_000;

/// OpenAI's limit for all recordings of a request is a little higher.
const LONGEST: Duration = Duration::from_secs(20 * 60);

/// Anything shorter is refused. 50 milliseconds are fine, 10 aren't.
const SHORTEST: Duration = Duration::from_millis(50);

/// A recording that's fit for a model that can hear.
#[derive(Debug, PartialEq)]
pub struct Recording {
    pub media_type: &'static str,
    /// `None` if the file doesn't say it.
    pub millis: Option<u64>,
    /// What a model should know about it.
    pub note: String,
}

/// What a file with sound says about itself.
#[derive(Debug, Default, PartialEq)]
struct Sound {
    /// For people, such as `Ogg Vorbis`.
    format: String,
    length: Option<Duration>,
    channels: Option<u16>,
    /// Samples per second.
    rate: Option<u32>,
    has_pictures: bool,
    /// It looks like something that models can hear, but it isn't quite the same.
    is_unfit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Wav,
    Ogg,
    Mp3,
    Mp4,
    Matroska,
    /// Only good for telling what it is.
    Other(&'static str),
}

impl Kind {
    /// `None` if no model takes it.
    fn media_type(self) -> Option<&'static str> {
        match self {
            Self::Wav => Some("audio/wav"),
            Self::Ogg => Some("audio/ogg"),
            Self::Mp3 => Some("audio/mpeg"),
            Self::Mp4 => Some("audio/mp4"),
            Self::Matroska => Some("audio/webm"),
            Self::Other(_) => None,
        }
    }
}

const DAMAGED: &str = "this recording is damaged, or something of it is missing";

/// Whether a file starts like a recording or a film.
pub fn is_one(start: &[u8]) -> bool {
    kind(start).is_some()
}

/// The type of something that has passed the [check].
pub fn type_of(start: &[u8]) -> Option<&'static str> {
    kind(start)?.media_type()
}

fn kind(start: &[u8]) -> Option<Kind> {
    let has = |at: usize, letters: &[u8]| start.get(at..at + letters.len()) == Some(letters);
    if has(0, b"RIFF") && has(8, b"WAVE") {
        return Some(Kind::Wav);
    }
    if has(0, b"OggS\0") {
        return Some(Kind::Ogg);
    }
    if has(0, b"\x1a\x45\xdf\xa3") {
        return Some(Kind::Matroska);
    }
    if has(4, b"ftyp") {
        // Photos of phones look the same.
        let is_photo = [
            b"heic", b"heix", b"hevc", b"mif1", b"msf1", b"avif", b"avis",
        ];
        return (!is_photo.iter().any(|brand| has(8, *brand))).then_some(Kind::Mp4);
    }
    let others: [(usize, &[u8], &str); 7] = [
        (0, b"fLaC", "FLAC"),
        (8, b"AIFF", "AIFF"),
        (8, b"AIFC", "AIFF"),
        (0, b"caff\0", "CAF"),
        (0, b"#!AMR", "AMR"),
        (0, b"\x30\x26\xb2\x75\x8e\x66\xcf\x11", "WMA"),
        (0, b"MThd\0\0\0\x06", "MIDI"),
    ];
    let mut others = others.into_iter();
    if let Some((_, _, name)) = others.find(|(at, letters, _)| has(*at, letters)) {
        return Some(Kind::Other(name));
    }
    // The rest could also be the start of a text.
    if !text::is_binary(start) {
        return None;
    }
    if matches!(start, [0xff, 0xf0 | 0xf1 | 0xf8 | 0xf9, ..]) {
        return Some(Kind::Other("AAC"));
    }
    let first = after_tag(start);
    // Its cover can be larger than what's here.
    let is_mp3 = first.is_some_and(|at| at >= start.len()) || first_frame(start).is_some();
    is_mp3.then_some(Kind::Mp3)
}

/// `None` if it's damaged.
fn sound(kind: Kind, bytes: &[u8]) -> Option<Sound> {
    match kind {
        Kind::Wav => wav(bytes),
        Kind::Ogg => ogg(bytes),
        Kind::Mp3 => mp3(bytes),
        Kind::Mp4 => mp4(bytes),
        Kind::Matroska => matroska(bytes),
        Kind::Other(name) => Some(Sound {
            format: name.into(),
            ..Sound::default()
        }),
    }
}

/// The type of a recording that somebody can hear, and how many milliseconds that takes, if the file says it.
/// For a person, it doesn't matter what models take. `None` for a film, or if it's something else.
pub fn for_people(bytes: &[u8]) -> Option<(&'static str, Option<u64>)> {
    let kind = kind(bytes)?;
    let media_type = match kind {
        Kind::Other("FLAC") => "audio/flac",
        _ => kind.media_type()?,
    };
    let sound = sound(kind, bytes).filter(|sound| !sound.has_pictures)?;
    Some((media_type, sound.length.map(|it| it.as_millis() as u64)))
}

/// The errors are for a model.
pub fn check(bytes: &[u8]) -> Result<Recording, String> {
    let kind = kind(bytes).ok_or("this isn't a recording")?;
    if kind == Kind::Other("MIDI") {
        return Err(
            "this only has the notes of a piece of music, and models can't hear those. Turn it into sound \
             first"
                .into(),
        );
    }
    let sound = sound(kind, bytes).ok_or(DAMAGED)?;
    if sound.has_pictures {
        return Err(
            "this is a film. Models can only hear its sound, so take that out first, for example with \
             `ffmpeg -i FILM -vn SOUND.ogg`"
                .into(),
        );
    }
    let Some(media_type) = kind.media_type().filter(|_| !sound.is_unfit) else {
        return Err(format!(
            "this is a recording, but models can't hear {} files. Convert it first, for example with \
             `ffmpeg -i FILE NEW.ogg`. WAV, MP3, M4A and WebM work, too",
            sound.format
        ));
    };
    if let Some(taken) = sound.length {
        if taken < SHORTEST {
            return Err(format!(
                "this recording is too short: {} ms. Models can't hear less than {} ms",
                taken.as_millis(),
                SHORTEST.as_millis()
            ));
        }
        if taken > LONGEST {
            return Err(format!(
                "this recording is too long: {}, which would be about {} tokens. Models hear at most {}. \
                 Cut out the part that matters first, for example with \
                 `ffmpeg -ss START -t SECONDS -i FILE PART.ogg`",
                length(taken),
                tokens(taken),
                length(LONGEST)
            ));
        }
    }
    let channels = sound.channels.map(|channels| match channels {
        1 => "mono".into(),
        2 => "stereo".into(),
        more => format!("{more} channels"),
    });
    let rate = sound.rate.map(|rate| match rate % 1_000 {
        0 => format!("{} kHz", rate / 1_000),
        _ => format!("{:.1} kHz", f64::from(rate) / 1_000.0),
    });
    let about = [
        Some("Recording".into()),
        sound.length.map(length),
        channels,
        rate,
        Some(sound.format),
        sound
            .length
            .map(|taken| format!("about {} tokens", tokens(taken))),
    ];
    Ok(Recording {
        media_type,
        millis: sound.length.map(|taken| taken.as_millis() as u64),
        note: about.into_iter().flatten().collect::<Vec<_>>().join(", "),
    })
}

/// For a file that nobody reads, because it's too large.
pub fn too_large(size: u64) -> String {
    format!(
        "this recording is too large: {} MB. At most {} MB fit into a request. Convert it to a smaller \
         format, for example with `ffmpeg -i FILE NEW.ogg`, or cut out the part that matters",
        size / 1_000_000,
        LARGEST_FILE / 1_000_000
    )
}

/// Two digits are enough for an estimate: `54`, `3,100`.
fn tokens(taken: Duration) -> String {
    let tokens = recording_tokens(taken.as_millis() as u64).max(1);
    let step = 10_u64.pow(tokens.ilog10().saturating_sub(1));
    let rounded = (tokens + step / 2) / step * step;
    match rounded {
        ..1_000 => rounded.to_string(),
        _ => format!("{},{:03}", rounded / 1_000, rounded % 1_000),
    }
}

/// `None` if there are no samples, or nobody knows how fast they are.
fn seconds(samples: u64, rate: u32) -> Option<Duration> {
    let millis = samples.checked_mul(1_000)?.checked_div(u64::from(rate))?;
    Some(Duration::from_millis(millis))
}

fn u16_le(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn u32_le(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn u64_le(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn u16_be(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn u32_be(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn u64_be(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// Chunks with a name and a size. One of them says how to read the samples, and another one has them.
fn wav(bytes: &[u8]) -> Option<Sound> {
    let mut sound = Sound::default();
    let (mut at, mut bytes_per_second) = (12, None);
    loop {
        let name = bytes.get(at..at + 4)?;
        let size = u32_le(bytes, at + 4)? as usize;
        let content = &bytes[at + 8..];
        match name {
            b"fmt " => {
                let codec = match u16_le(content, 0)? {
                    0xfffe => u16_le(content, 24)?,
                    codec => codec,
                };
                let codec = match (codec, u16_le(content, 14)?) {
                    (1, bits) => format!("{bits}-bit"),
                    (3, bits) => format!("{bits}-bit float"),
                    (6, _) => "A-law".into(),
                    (7, _) => "µ-law".into(),
                    (2 | 17, _) => "ADPCM".into(),
                    (other, _) => format!("codec {other}"),
                };
                sound.format = format!("WAV, {codec}");
                sound.channels = Some(u16_le(content, 2)?).filter(|count| *count > 0);
                sound.rate = Some(u32_le(content, 4)?).filter(|rate| *rate > 0);
                bytes_per_second = Some(u32_le(content, 8)?).filter(|count| *count > 0);
            }
            b"data" => {
                // Whoever writes it while it's still being recorded doesn't know the size yet.
                let size = size.min(content.len());
                sound.length = seconds(size as u64, bytes_per_second?);
                return (size > 0).then_some(sound);
            }
            _ => {}
        }
        // Each one starts at an even place.
        at = at
            .checked_add(8)?
            .checked_add(size)?
            .checked_add(size % 2)?;
    }
}

/// Pages, each with the number of samples up to its end.
fn ogg(bytes: &[u8]) -> Option<Sound> {
    struct Stream {
        serial: u32,
        rate: u32,
        /// So many samples aren't meant to be heard.
        skipped: u64,
        first: Option<u64>,
        last: u64,
    }
    let mut sound = Sound::default();
    let mut streams: Vec<Stream> = Vec::new();
    let (mut at, mut is_whole) = (0, true);
    while let Some(page) = bytes.get(at..).filter(|page| page.starts_with(b"OggS")) {
        let count = usize::from(*page.get(26)?);
        let Some(sizes) = page.get(27..27 + count) else {
            is_whole = false;
            break;
        };
        let start = 27 + count;
        let size: usize = sizes.iter().map(|size| usize::from(*size)).sum();
        let Some(content) = page.get(start..start + size) else {
            is_whole = false;
            break;
        };
        let (samples, serial) = (u64_le(page, 6)?, u32_le(page, 14)?);
        let begins = page[5] & 2 != 0;
        if begins {
            let head = match content {
                [1, b'v', b'o', b'r', b'b', b'i', b's', ..] => {
                    let channels = *content.get(11)?;
                    Some(("Ogg Vorbis", channels, u32_le(content, 12)?, 0))
                }
                _ if content.starts_with(b"OpusHead") => {
                    let skipped = u16_le(content, 10)?;
                    Some(("Ogg Opus", *content.get(9)?, 48_000, u64::from(skipped)))
                }
                _ if content.starts_with(b"\x7fFLAC") || content.starts_with(b"Speex ") => {
                    let (name, rest) = match content[0] {
                        0x7f => ("Ogg FLAC", None),
                        _ => ("Ogg Speex", u32_le(content, 36)),
                    };
                    sound.format = name.into();
                    rest.map(|rate| (name, 1, rate, 0))
                }
                _ => {
                    sound.has_pictures |= content.starts_with(b"\x80theora");
                    None
                }
            };
            if let Some((format, channels, rate, skipped)) = head {
                sound.format = format.into();
                sound.channels = Some(u16::from(channels)).filter(|count| *count > 0);
                sound.rate = Some(rate).filter(|rate| *rate > 0);
                streams.push(Stream {
                    serial,
                    rate,
                    skipped,
                    first: None,
                    last: 0,
                });
            }
        }
        // No packet ends on a page that says -1.
        let mut own = streams.iter_mut().rev();
        if let Some(stream) = own.find(|it| it.serial == serial)
            && samples != u64::MAX
            && samples > 0
        {
            stream.first.get_or_insert(samples);
            stream.last = samples;
        }
        at += start + size;
    }
    if sound.format.is_empty() && !sound.has_pictures {
        return None;
    }
    // One that was cut out of a longer one goes on counting.
    let mut taken = streams.iter().filter_map(|stream| {
        let first = stream.first?;
        let is_cut_out = first > u64::from(stream.rate) * 10;
        let start = if is_cut_out { first } else { stream.skipped };
        seconds(stream.last.saturating_sub(start), stream.rate)
    });
    let taken = taken.try_fold(Duration::ZERO, |sum, taken| sum.checked_add(taken))?;
    sound.length = Some(taken).filter(|taken| !taken.is_zero());
    let is_empty = sound.length.is_none() && !streams.is_empty();
    // Players hear it up to there. But without any sound, there's nothing left of it.
    (is_whole || !is_empty).then_some(sound)
}

/// Where the first frame can be, after a tag with the title and the cover. `None` if there's no tag.
fn after_tag(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(b"ID3") {
        return None;
    }
    let size = bytes.get(6..10)?.iter();
    let size = size.fold(0, |size, byte| size << 7 | usize::from(byte & 0x7f));
    let has_end = bytes.get(5)? & 0x10 != 0;
    Some(10 + size + if has_end { 10 } else { 0 })
}

/// A piece of an MP3.
#[derive(Clone, Copy)]
struct Frame {
    size: usize,
    samples: u32,
    rate: u32,
    channels: u16,
}

impl Frame {
    fn at(bytes: &[u8], at: usize) -> Option<Self> {
        const RATES: [u32; 3] = [44_100, 48_000, 32_000];
        /// In thousands of bits per second, for version 1 and for the others.
        const NEW: [u32; 14] = [
            32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ];
        const OLD: [u32; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
        let [first, second, third, fourth] = *bytes.get(at..)?.first_chunk::<4>()?;
        let (version, layer) = (second >> 3 & 3, second >> 1 & 3);
        // Only layer 3, because nobody uses the others for files.
        if first != 0xff || second < 0xe0 || version == 1 || layer != 1 {
            return None;
        }
        let is_new = version == 3;
        let rate = RATES.get(usize::from(third >> 2 & 3))?;
        let rate = rate >> [2, 0, 1, 0][usize::from(version)];
        let bits = usize::from(third >> 4).checked_sub(1)?;
        let bits = *if is_new { NEW } else { OLD }.get(bits)?;
        let samples = if is_new { 1_152 } else { 576 };
        let padding = u32::from(third >> 1 & 1);
        Some(Self {
            size: (samples / 8 * bits * 1_000 / rate + padding) as usize,
            samples,
            rate,
            channels: if fourth >> 6 == 3 { 1 } else { 2 },
        })
    }
}

/// Two of them in a row can't be a coincidence.
fn first_frame(bytes: &[u8]) -> Option<usize> {
    let start = after_tag(bytes).unwrap_or(0);
    let is_one = |at: &usize| {
        let Some(frame) = Frame::at(bytes, *at) else {
            return false;
        };
        let next = Frame::at(bytes, at + frame.size);
        next.is_some_and(|next| next.rate == frame.rate)
    };
    (start..bytes.len().min(start + 8 * 1024)).find(is_one)
}

fn mp3(bytes: &[u8]) -> Option<Sound> {
    let mut at = first_frame(bytes)?;
    let first = Frame::at(bytes, at)?;
    let mut samples = 0;
    while at < bytes.len() {
        match Frame::at(bytes, at) {
            Some(frame) if frame.rate == first.rate => {
                samples += u64::from(frame.samples);
                at += frame.size;
            }
            // Something else can be between two of them, or behind the last one.
            _ => at += 1,
        }
    }
    Some(Sound {
        format: "MP3".into(),
        length: seconds(samples, first.rate),
        channels: Some(first.channels),
        rate: Some(first.rate),
        ..Sound::default()
    })
}

/// Boxes in boxes. The same format is used for films.
fn mp4(bytes: &[u8]) -> Option<Sound> {
    let is_music = matches!(bytes.get(8..12), Some(b"M4A " | b"M4B "));
    let film = find_box(bytes, b"moov")?;
    let mut sound = Sound::default();
    let mut has_sound = false;
    for track in boxes(film).filter(|(name, _)| name == b"trak") {
        let media = find_box(track.1, b"mdia")?;
        let kind = find_box(media, b"hdlr")?.get(8..12)?;
        match kind {
            // In music, that's the cover.
            b"vide" => sound.has_pictures |= !is_music,
            b"soun" if !has_sound => {
                has_sound = true;
                sound.length = mp4_length(find_box(media, b"mdhd")?);
                let table = find_box(find_box(media, b"minf")?, b"stbl")?;
                let (codec, about) = boxes(find_box(table, b"stsd")?.get(8..)?).next()?;
                sound.format = match &codec {
                    b"mp4a" => "M4A, AAC".into(),
                    b"alac" => "M4A, ALAC".into(),
                    b"Opus" => "M4A, Opus".into(),
                    other => format!("M4A, {}", String::from_utf8_lossy(other).trim()),
                };
                sound.channels = u16_be(about, 16).filter(|count| *count > 0);
                sound.rate = u16_be(about, 24).map(u32::from).filter(|rate| *rate > 0);
            }
            _ => {}
        }
    }
    (has_sound || sound.has_pictures).then_some(sound)
}

fn mp4_length(about: &[u8]) -> Option<Duration> {
    let (scale, count) = match about.first()? {
        1 => (u32_be(about, 20)?, u64_be(about, 24)?),
        _ => (u32_be(about, 12)?, u64::from(u32_be(about, 16)?)),
    };
    // If it comes in pieces, only they know it.
    seconds(count, scale).filter(|taken| !taken.is_zero())
}

fn find_box<'a>(bytes: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let mut all = boxes(bytes);
    all.find(|(found, _)| found == name)
        .map(|(_, content)| content)
}

fn boxes(mut bytes: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let name = *bytes.get(4..)?.first_chunk()?;
        let (start, size) = match u32_be(bytes, 0)? {
            // Up to the end.
            0 => (8, bytes.len()),
            1 => (16, usize::try_from(u64_be(bytes, 8)?).ok()?),
            size => (8, size as usize),
        };
        let content = bytes.get(start..size)?;
        bytes = &bytes[size..];
        Some((name, content))
    })
}

/// WebM and its relatives. What a browser records doesn't say how long it is, because nobody knew that when
/// it began. So this looks when the last piece starts.
fn matroska(bytes: &[u8]) -> Option<Sound> {
    #[derive(Default)]
    struct Track {
        kind: u64,
        codec: String,
        channels: Option<u16>,
        rate: Option<u32>,
    }
    let mut tracks: Vec<Track> = Vec::new();
    // In nanoseconds, how long one unit of time is.
    let (mut is_webm, mut unit, mut whole) = (false, 1_000_000_u64, None);
    let (mut cluster, mut last) = (0_u64, None);
    let mut at = 0;
    while let Some((id, start, size)) = element(bytes, at) {
        // These only have other elements. So the next one is the first of theirs.
        const WITH_OTHERS: [u32; 8] = [
            0x1a45_dfa3, // The head of the file
            0x1853_8067, // Segment
            0x1549_a966, // Info
            0x1654_ae6b, // Tracks
            0xae,        // One of them
            0xe1,        // Audio
            0x1f43_b675, // Cluster
            0xa0,        // BlockGroup
        ];
        if id == 0xae {
            tracks.push(Track::default());
        }
        if WITH_OTHERS.contains(&id) {
            at = start;
            continue;
        }
        let end = start.checked_add(size?)?;
        let Some(content) = bytes.get(start..end.min(bytes.len())) else {
            break;
        };
        match (id, tracks.last_mut()) {
            (0x4282, _) => is_webm = content.starts_with(b"webm"),
            (0x002a_d7b1, _) => unit = number(content),
            (0x4489, _) => whole = float(content),
            (0x83, Some(track)) => track.kind = number(content),
            (0x86, Some(track)) => track.codec = String::from_utf8_lossy(content).into(),
            (0xb5, Some(track)) => track.rate = float(content).map(|rate| rate as u32),
            (0x9f, Some(track)) => track.channels = u16::try_from(number(content)).ok(),
            (0xe7, _) => cluster = number(content),
            (0xa3 | 0xa1, _) => {
                let (_, length) = vint(content, 0)?;
                let offset = u16_be(content, length)?.cast_signed();
                last = Some(cluster.saturating_add_signed(offset.into()));
            }
            _ => {}
        }
        at = end;
    }
    let nanos = match (whole, last) {
        (Some(whole), _) if whole > 0.0 => whole * unit as f64,
        (_, Some(last)) => last as f64 * unit as f64,
        _ => 0.0,
    };
    let sound = tracks.iter().find(|track| track.kind == 2);
    let has_pictures = tracks.iter().any(|track| track.kind == 1);
    let format = match (is_webm, sound) {
        (_, None) if !has_pictures => return None,
        (true, Some(track)) => match &*track.codec {
            "A_OPUS" => "WebM, Opus",
            "A_VORBIS" => "WebM, Vorbis",
            _ => "WebM",
        },
        _ => "Matroska",
    };
    Some(Sound {
        is_unfit: !is_webm,
        format: format.into(),
        length: Some(Duration::from_millis((nanos / 1e6) as u64)).filter(|it| !it.is_zero()),
        channels: sound.and_then(|track| track.channels),
        rate: sound.and_then(|track| track.rate),
        has_pictures,
    })
}

/// The ID of the element here, where its content starts, and how large that is. `None` for the size if
/// that wasn't known yet when it was written.
fn element(bytes: &[u8], at: usize) -> Option<(u32, usize, Option<usize>)> {
    let first = *bytes.get(at)?;
    let length = first.leading_zeros() as usize + 1;
    if length > 4 {
        return None;
    }
    let id = bytes.get(at..at + length)?.iter();
    let id = id.fold(0, |id, byte| id << 8 | u32::from(*byte));
    let (size, more) = vint(bytes, at + length)?;
    let is_unknown = size == (1 << (7 * more)) - 1;
    let size = usize::try_from(size).ok()?;
    Some((id, at + length + more, (!is_unknown).then_some(size)))
}

/// A number whose first bits say how many bytes it has. Returns both.
fn vint(bytes: &[u8], at: usize) -> Option<(u64, usize)> {
    let first = *bytes.get(at)?;
    let length = first.leading_zeros() as usize + 1;
    if length > 8 {
        return None;
    }
    let all = bytes.get(at..at + length)?.iter();
    let all = all.fold(0, |all, byte| all << 8 | u64::from(*byte));
    Some((all & ((1 << (7 * length)) - 1), length))
}

fn number(content: &[u8]) -> u64 {
    let bytes = content.iter().take(8);
    bytes.fold(0, |number, byte| number << 8 | u64::from(*byte))
}

fn float(content: &[u8]) -> Option<f64> {
    match content.len() {
        4 => Some(f32::from_bits(u32_be(content, 0)?).into()),
        8 => Some(f64::from_bits(u64_be(content, 0)?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All of these have the same tone for 0.4 seconds, made with ffmpeg.
    macro_rules! file {
        ($name:literal) => {
            (
                $name,
                include_bytes!(concat!("../tests/recordings/", $name)).as_slice(),
            )
        };
    }

    const FILES: [(&str, &[u8]); 9] = [
        file!("vorbis.ogg"),
        file!("opus.ogg"),
        file!("tone.mp3"),
        file!("tone.m4a"),
        file!("tone.webm"),
        file!("from-a-pipe.webm"),
        file!("tone.mka"),
        file!("film.mp4"),
        file!("film.webm"),
    ];

    /// `more` comes before the samples.
    fn wav(format: &[u8], more: &[u8], samples: usize) -> Vec<u8> {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        wav.extend((format.len() as u32).to_le_bytes());
        wav.extend(format);
        wav.extend(more);
        wav.extend(b"data");
        wav.extend((samples as u32).to_le_bytes());
        wav.resize(wav.len() + samples, 0);
        wav
    }

    fn format(codec: u16, channels: u16, rate: u32, bits: u16) -> Vec<u8> {
        let size = channels * bits / 8;
        let mut format = Vec::new();
        for number in [codec, channels] {
            format.extend(number.to_le_bytes());
        }
        for number in [rate, rate * u32::from(size)] {
            format.extend(number.to_le_bytes());
        }
        for number in [size, bits] {
            format.extend(number.to_le_bytes());
        }
        format
    }

    fn note(bytes: &[u8]) -> (&'static str, String) {
        assert!(is_one(&bytes[..bytes.len().min(64 * 1024)]));
        let found = check(bytes).unwrap_or_else(|problem| panic!("{problem}"));
        assert_eq!(type_of(bytes), Some(found.media_type));
        (found.media_type, found.note)
    }

    #[test]
    fn each_format_says_what_it_is() {
        for (name, expected) in [
            (
                "vorbis.ogg",
                (
                    "audio/ogg",
                    "Recording, 0.4 s, stereo, 44.1 kHz, Ogg Vorbis, about 8 tokens",
                ),
            ),
            (
                "opus.ogg",
                (
                    "audio/ogg",
                    "Recording, 0.4 s, mono, 48 kHz, Ogg Opus, about 8 tokens",
                ),
            ),
            (
                "tone.mp3",
                (
                    "audio/mpeg",
                    "Recording, 0.5 s, mono, 22.1 kHz, MP3, about 9 tokens",
                ),
            ),
            (
                "tone.m4a",
                (
                    "audio/mp4",
                    "Recording, 0.4 s, stereo, 44.1 kHz, M4A, AAC, about 8 tokens",
                ),
            ),
            (
                "tone.webm",
                (
                    "audio/webm",
                    "Recording, 0.4 s, mono, 48 kHz, WebM, Opus, about 8 tokens",
                ),
            ),
            (
                "from-a-pipe.webm",
                (
                    "audio/webm",
                    "Recording, 0.4 s, mono, 48 kHz, WebM, Opus, about 8 tokens",
                ),
            ),
        ] {
            let (_, bytes) = FILES.iter().find(|(file, _)| *file == name).unwrap();
            let (media_type, note) = note(bytes);
            assert_eq!((media_type, &*note), expected, "{name}");
        }
    }

    #[test]
    fn a_wav_can_have_many_forms() {
        let mut extensible = format(0xfffe, 2, 48_000, 24);
        extensible.extend([22, 0, 24, 0, 3, 0, 0, 0, 1, 0]);
        extensible.resize(40, 0);
        // An odd size has a byte more behind it.
        let tags = b"LIST\x03\0\0\0abc\0";
        let second = |rate: usize| 156 * rate + rate / 2;
        for (bytes, expected) in [
            (
                wav(&format(1, 1, 8_000, 16), b"", second(16_000)),
                "Recording, 2:37 min, mono, 8 kHz, WAV, 16-bit, about 3,100 tokens",
            ),
            (
                wav(&extensible, tags, 48_000 * 6),
                "Recording, 1.0 s, stereo, 48 kHz, WAV, 24-bit, about 20 tokens",
            ),
            (
                wav(&format(3, 6, 44_100, 32), b"", 44_100 * 24 * 3 / 2),
                "Recording, 1.5 s, 6 channels, 44.1 kHz, WAV, 32-bit float, about 30 tokens",
            ),
        ] {
            assert_eq!(note(&bytes), ("audio/wav", expected.into()));
        }
        // Somebody was still recording when this was written.
        let mut open = wav(&format(1, 1, 8_000, 16), b"", 16_000);
        open[40..44].copy_from_slice(&[0xff; 4]);
        assert!(note(&open).1.starts_with("Recording, 1.0 s, "));
    }

    #[test]
    fn people_hear_more_than_models() {
        let flac = b"fLaC\0\0\0\x22";
        assert!(check(flac).is_err());
        assert_eq!(for_people(flac), Some(("audio/flac", None)));
        let film = FILES.iter().find(|(name, _)| *name == "film.mp4");
        assert_eq!(for_people(film.unwrap().1), None);
    }

    #[test]
    fn whoever_has_something_else_hears_what_to_do() {
        let file = |name: &str| FILES.iter().find(|(file, _)| *file == name).unwrap().1;
        let short = |millis: usize| wav(&format(1, 1, 8_000, 16), b"", 16 * millis);
        for (bytes, expected) in [
            (
                file("tone.mka"),
                "models can't hear Matroska files. Convert it first",
            ),
            (
                b"fLaC\0\0\0\x22",
                "models can't hear FLAC files. Convert it first",
            ),
            (b"FORM\0\0\x19\x2eAIFFCOMM", "models can't hear AIFF files"),
            (
                b"\xff\xf1\x60\x40\x0d\x3f\xfc\0\xd0",
                "models can't hear AAC files",
            ),
            (b"MThd\0\0\0\x06\0\x01", "this only has the notes"),
            (file("film.mp4"), "this is a film"),
            (file("film.webm"), "this is a film"),
            (
                &short(20),
                "too short: 20 ms. Models can't hear less than 50 ms",
            ),
            (
                &short(21 * 60 * 1_000 + 400),
                "too long: 21:00 min, which would be about 25,000 tokens. Models hear at most 20:00 min",
            ),
            (&short(0), DAMAGED),
            (b"RIFF\0\0\0\0WAVE", DAMAGED),
            (&file("tone.m4a")[..600], DAMAGED),
            (b"ID3\x04\0\0\0\0\0\0\0\0\0\0", "this isn't a recording"),
        ] {
            let problem = check(bytes).unwrap_err();
            assert!(problem.contains(expected), "{problem}");
        }
        for text in [
            "OggS isn't a word.",
            "ID3 tags have a title.",
            "RIFF, WAVE and AIFF are formats.",
            "ÿûÿûÿû",
        ] {
            assert!(!is_one(text.as_bytes()), "{text}");
        }
        assert!(!is_one(b"\0\0\0\x18ftypheic\0\0\0\0"), "a photo");
        assert!(
            too_large(57_400_000).starts_with("this recording is too large: 57 MB. At most 20 MB")
        );
    }

    /// A page of an Ogg file.
    fn page(stream: u32, begins: bool, samples: u64, content: &[u8]) -> Vec<u8> {
        let mut page = b"OggS\0".to_vec();
        page.push(if begins { 2 } else { 0 });
        page.extend(samples.to_le_bytes());
        page.extend(stream.to_le_bytes());
        page.extend([0; 8]);
        page.extend([1, content.len() as u8]);
        page.extend(content);
        page
    }

    #[test]
    fn an_ogg_file_can_say_whatever_it_likes() {
        // It ends in the middle of what it says about the sound.
        let short = page(1, true, 0, b"\x01vorbis");
        assert_eq!(check(&short), Err(DAMAGED.into()));
        // All of these together take longer than anything can.
        let head = b"\x01vorbis\0\0\0\0\x01\x01\0\0\0";
        let pages = (0..1_100).flat_map(|stream| {
            let start = page(stream, true, 1, head);
            [start, page(stream, false, u64::MAX / 1_000, b"a")].concat()
        });
        assert_eq!(check(&pages.collect::<Vec<u8>>()), Err(DAMAGED.into()));
    }

    /// An agent may come across anything.
    #[test]
    fn nothing_that_is_broken_ends_the_process() {
        let mut random = 1_u64;
        let mut next = move |end: usize| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (random >> 33) as usize % end
        };
        let own = wav(&format(1, 2, 8_000, 16), b"LIST\x02\0\0\0ab", 400);
        let files = FILES.map(|(_, bytes)| bytes).into_iter().chain([&own[..]]);
        for bytes in files {
            for end in 0..bytes.len() {
                let _ = check(&bytes[..end]);
            }
            // Each one of those that say something about the others.
            for place in 0..bytes.len().min(300) {
                let mut broken = bytes.to_vec();
                for byte in (0..20).chain([0x7f, 0x80, 0xff]) {
                    broken[place] = byte;
                    let _ = check(&broken);
                }
            }
            for _ in 0..3_000 {
                let mut broken = bytes.to_vec();
                for _ in 0..1 + next(6) {
                    let place = next(broken.len().min(700));
                    broken[place] = match next(3) {
                        0 => 0xff,
                        1 => 0,
                        _ => next(256) as u8,
                    };
                }
                let _ = check(&broken);
            }
        }
    }
}
