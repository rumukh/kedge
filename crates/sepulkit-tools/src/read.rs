//! The `read` tool.

use std::{
    collections::BTreeSet,
    env,
    fs::{File, Metadata},
    io::{self, Read as _},
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use memchr::memchr_iter;
use sepulkit_core::{
    blob::Blobs,
    message::Part,
    tool::{CallCheck, Tool, ToolContext, ToolOutcome, ToolSpec, Workplace},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Count, arguments, blocking, call_check, failure, files, is_unclear, media, paths,
    shell::Locks,
    text::Encoding,
    trust::{
        CurrentSettings, KEYS, MOVED, MOVED_AWAY, MOVED_TO_KEYS, OwnSettings, UNTRUSTED, away,
        is_own,
    },
};

/// How much text a model gets at once, in bytes. That's a long source file, and about 12,000
/// tokens.
const LARGEST: usize = 50_000;

/// How much of a line it gets. Longer ones are data or generated code. A line that it reads alone can
/// have all of [`LARGEST`].
const LONGEST_LINE: usize = 2000;

/// Files that can't be read piece by piece must fit into memory.
const LARGEST_WHOLE: u64 = 100 << 20;

/// Up to this size it's worth reading a file to its end only to count its lines.
const LARGEST_COUNTED: u64 = 1 << 30;

pub struct Read {
    spec: ToolSpec,
    own_settings: Arc<CurrentSettings>,
    locks: Arc<Locks>,
    earlier: [ToolSpec; 1],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    path: String,
    offset: Option<Count>,
    limit: Option<Count>,
}

impl Read {
    pub fn new(own_settings: Arc<CurrentSettings>, locks: Arc<Locks>) -> Self {
        let spec = ToolSpec {
            name: "read".into(),
            description: format!(
                "Returns the text of a file, shows you an image, or lets you hear a recording, if \
                 you can. At most {} KB of text come at once, and a note says how to go on.",
                LARGEST / 1000
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Relative to the session's folder, or absolute.",
                    },
                    "offset": {
                        "type": "integer",
                        "description": "The first line to return. The file starts with line 1.",
                    },
                    "limit": {
                        "type": "integer",
                        "description": "How many lines to return at most.",
                    },
                },
                "required": ["path"],
                "additionalProperties": false,
            }),
        };
        // Until 0.8.
        let before_recordings = ToolSpec {
            description:
                "Returns the text of a file, or shows you an image. At most 50 KB of text \
                          come at once, and a note says how to go on."
                    .into(),
            ..spec.clone()
        };
        Self {
            spec,
            own_settings,
            earlier: [before_recordings],
            locks,
        }
    }
}

#[async_trait]
impl Tool for Read {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn earlier(&self) -> &[ToolSpec] {
        &self.earlier
    }

    fn check(&self, arguments_: &Value, place: &Workplace) -> Result<CallCheck, String> {
        let Arguments { path, .. } = arguments(arguments_)?;
        let path = paths::absolute(&place.folder, &path);
        let title = format!("Read {}", paths::short(&path, &place.folder));
        let why_ask = why_ask(&path, place, &self.own_settings.get())
            .or_else(|| is_private(&path, place, &self.locks));
        Ok(call_check(&title, true, why_ask.as_deref()))
    }

    async fn run(&self, arguments_: Value, context: ToolContext) -> ToolOutcome {
        let cancel = context.cancel.clone();
        let (own_settings, locks) = (self.own_settings.get(), self.locks.clone());
        blocking(&cancel, move |_| {
            let arguments: Arguments = arguments(&arguments_)?;
            let place = &context.place;
            let path = paths::absolute(&place.folder, &arguments.path);
            let is_unclear = is_unclear(&arguments.path, place);
            let name = match std::path::absolute(&path) {
                Ok(whole) if is_unclear => whole.display().to_string(),
                _ => paths::short(&path, &place.folder).to_string(),
            };
            if context.approved.is_none() && why_ask(&path, place, &own_settings).is_some() {
                let moved = match own_settings.has_key(&path) {
                    true => MOVED_TO_KEYS,
                    false => MOVED_AWAY,
                };
                return Err(format!("{name}: {moved}"));
            }
            let open = || {
                if place.trusted || !place.locks || context.approved.is_some() {
                    return files::open(&path);
                }
                // A program of a stranger could put a link there at any moment.
                let target = paths::target(&path)?;
                if own_settings.has_key(&target) {
                    return Err(io::Error::other(MOVED_TO_KEYS));
                }
                match is_private(&target, place, &locks) {
                    Some(_) => Err(io::Error::other(MOVED)),
                    None => files::open_target(&target),
                }
            };
            let opened = open().map_err(|problem| {
                let is_missing = problem.kind() == io::ErrorKind::NotFound;
                let others = is_missing.then(|| close_by(&arguments.path, place));
                let others = others.flatten().unwrap_or_default();
                format!("{name}: {}{others}", files::explain(problem))
            })?;
            let mut outcome = read(opened, &arguments, &context.blobs)
                .map_err(|problem| format!("{name}: {problem}"))?;
            if is_unclear {
                outcome.parts.push(Part::Text(format!("[From {name}]")));
            }
            outcome.instructions = (context.instructions)(&[path]);
            Ok(outcome)
        })
        .await
        .unwrap_or_else(failure)
    }
}

/// Reading changes nothing. But in a repository from the internet, a file or a text could make an
/// agent look at a path that leads to the server of a stranger, and Windows would sign in there.
///
/// What's in the files with keys would go to whoever has the model.
fn why_ask(path: &Path, place: &Workplace, own_settings: &OwnSettings) -> Option<String> {
    match paths::away_from(&place.folder, path) {
        Some(_) if place.trusted => None,
        Some(name) => Some(away(&name, false)),
        None => own_settings.has_key(path).then(|| KEYS.into()),
    }
}

/// Commands that are locked in can't read this file. But if they may use the internet, they could send away what the
/// agent tells them. So the user has to know before it gets to know that.
fn is_private(path: &Path, place: &Workplace, locks: &Locks) -> Option<String> {
    let temporary = place.internet.then(|| locks.temporary(place))??;
    // Nobody can read what isn't there.
    let target = paths::target(path).ok()?;
    (!is_own(&target, place, &temporary)).then(|| {
        format!(
            "{UNTRUSTED} Its commands may use the internet, so they could send away what's in here."
        )
    })
}

/// What else to say if there's nothing at a path: where the file is, if it's in a place that an agent mixes
/// up with others.
///
/// It can forget that its shell is in another folder. And it can look for a temporary file where those
/// usually are, although its shell has them somewhere else.
fn close_by(path: &str, place: &Workplace) -> Option<String> {
    let whole = paths::absolute(&place.folder, path);
    let name = Path::new(whole.file_name()?);
    let shell = place.shell_folder.as_ref().unwrap_or(&place.folder);
    let mut others = vec![
        // For the shell, `src/a.rs` starts there.
        paths::absolute(shell, path),
        shell.join(name),
        place.scratch.join(name),
        place.temporary.join(name),
    ];
    if let Some(usual) = usual_temporary().filter(|usual| paths::is_in(&whole, usual)) {
        let below = whole.components().skip(usual.components().count());
        others.push(place.temporary.join(below.collect::<PathBuf>()));
    }
    let others = others.iter().filter_map(|it| std::path::absolute(it).ok());
    // Nobody looks at another computer only for this.
    let is_near = |it: &PathBuf| place.trusted || paths::away_from(&place.folder, it).is_none();
    let is_there = |it: &PathBuf| is_near(it) && it.is_file();
    let others: BTreeSet<_> = others.filter(is_there).collect();
    let others: Vec<_> = others
        .iter()
        .map(|it| format!("`{}`", it.display()))
        .collect();
    (!others.is_empty()).then(|| format!(". But there's {}.", others.join(" and ")))
}

/// Where temporary files are on most computers.
fn usual_temporary() -> Option<PathBuf> {
    match cfg!(windows) {
        true => Some(Path::new(&env::var_os("LOCALAPPDATA")?).join("Temp")),
        false => Some("/tmp".into()),
    }
}

fn read(
    (mut file, metadata): (File, Metadata),
    arguments: &Arguments,
    blobs: &Arc<dyn Blobs>,
) -> Result<ToolOutcome, String> {
    let explain = |problem: io::Error| files::explain(problem);
    let mut start = Vec::with_capacity(64 * 1024);
    (&mut file)
        .take(64 * 1024)
        .read_to_end(&mut start)
        .map_err(explain)?;

    let whole = |mut start: Vec<u8>, mut file: std::fs::File| {
        if metadata.len() > LARGEST_WHOLE {
            return Err(format!("it's too large: {} MB", metadata.len() >> 20));
        }
        file.read_to_end(&mut start).map_err(explain)?;
        Ok(start)
    };
    if let Some(kind) = media::Kind::of(&start) {
        kind.check_size(metadata.len())?;
        let media = kind.prepare(whole(start, file)?)?;
        let part = media.save(&**blobs).map_err(explain)?;
        return Ok(ToolOutcome {
            parts: vec![Part::Text(media.note), part],
            ..ToolOutcome::default()
        });
    }

    let encoding = Encoding::of(&start);
    let mut excerpt = Excerpt::new(
        arguments.offset.map_or(1, |offset| offset.0),
        arguments.limit.map_or(usize::MAX, |limit| limit.0),
    );
    let binary = || {
        format!(
            "this isn't text, but {} bytes of something else",
            metadata.len()
        )
    };
    match encoding {
        Encoding::Utf8 | Encoding::Utf8WithMark => {
            if crate::text::is_binary(&start) {
                return Err(binary());
            }
            excerpt.push(&start[encoding.mark().len()..]);
            start.resize(256 * 1024, 0);
            loop {
                let length = file.read(&mut start).map_err(explain)?;
                if length == 0 {
                    break;
                }
                if excerpt.is_full && metadata.len() > LARGEST_COUNTED {
                    excerpt.is_counted = false;
                    break;
                }
                excerpt.push(&start[..length]);
            }
        }
        Encoding::Utf16Little | Encoding::Utf16Big => {
            let text = encoding.decode(whole(start, file)?).ok_or_else(binary)?;
            excerpt.push(&text);
        }
    }
    Ok(ToolOutcome {
        parts: vec![Part::Text(excerpt.finish()?)],
        ..ToolOutcome::default()
    })
}

/// Takes some lines out of a text that comes in pieces, and counts all of them.
struct Excerpt {
    first: usize,
    limit: usize,
    /// How much of each line there's room for.
    longest: usize,
    text: Vec<u8>,
    /// How many lines are in `text`.
    lines: usize,
    /// The length of the line that isn't complete yet, and how much of it isn't in `text`.
    line: usize,
    left_out: usize,
    is_full: bool,
    /// How many line ends there were, and whether something came after the last one.
    ends: usize,
    is_open: bool,
    is_counted: bool,
}

impl Excerpt {
    fn new(first: usize, limit: usize) -> Self {
        Self {
            first,
            limit,
            longest: if limit == 1 { LARGEST } else { LONGEST_LINE },
            text: Vec::new(),
            lines: 0,
            line: 0,
            left_out: 0,
            is_full: false,
            ends: 0,
            is_open: false,
            is_counted: true,
        }
    }

    fn push(&mut self, mut piece: &[u8]) {
        let Some(last) = piece.last() else {
            return;
        };
        self.is_open = *last != b'\n';
        // The number of line ends in front of the first line that's wanted.
        let missing = (self.first - 1).saturating_sub(self.ends);
        if missing > 0 {
            let Some(at) = memchr_iter(b'\n', piece).nth(missing - 1) else {
                self.ends += memchr_iter(b'\n', piece).count();
                return;
            };
            self.ends += missing;
            piece = &piece[at + 1..];
        }
        while !self.is_full && !piece.is_empty() {
            let end = memchr::memchr(b'\n', piece);
            let (line, rest) = piece.split_at(end.unwrap_or(piece.len()));
            self.take(line);
            piece = rest;
            if end.is_some() {
                piece = &piece[1..];
                self.ends += 1;
                self.end_line();
                self.text.push(b'\n');
                self.is_full = self.lines == self.limit || self.text.len() >= LARGEST;
            }
        }
        self.ends += memchr_iter(b'\n', piece).count();
    }

    fn take(&mut self, part: &[u8]) {
        let mut room = self.longest.saturating_sub(self.line).min(part.len());
        // Don't cut a character in two.
        while room < part.len() && room > 0 && part[room] & 0xc0 == 0x80 {
            room -= 1;
        }
        if self.left_out > 0 {
            room = 0;
        }
        self.text.extend_from_slice(&part[..room]);
        self.left_out += part.len() - room;
        self.line += part.len();
    }

    fn end_line(&mut self) {
        if self.left_out > 0 {
            let more = match self.limit {
                // The middle of longer output is left out there.
                1 => "Print them with `shell`, at most 20 KB at a time.".into(),
                _ => format!(
                    "To see more, read it alone: offset {}, limit 1.",
                    self.first + self.lines
                ),
            };
            let note = format!("[... {} more bytes in this line. {more}]", self.left_out);
            self.text.extend_from_slice(note.as_bytes());
        } else if self.text.ends_with(b"\r") {
            self.text.pop();
        }
        self.lines += 1;
        self.line = 0;
        self.left_out = 0;
    }

    fn finish(mut self) -> Result<String, String> {
        if self.line > 0 {
            self.end_line();
        }
        let total = self.ends + usize::from(self.is_open);
        if total == 0 {
            return Ok("[The file is empty.]".into());
        }
        if self.lines == 0 {
            return Err(format!("the file has only {total} lines"));
        }
        let is_valid = str::from_utf8(&self.text).is_ok();
        let mut text = String::from_utf8_lossy(&self.text).into_owned();
        let last = self.first + self.lines - 1;
        if self.first > 1 || last < total || !self.is_counted || !is_valid {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push('[');
            if self.first > 1 || last < total || !self.is_counted {
                text += &format!("Lines {} to {last}", self.first);
                if self.is_counted {
                    text += &format!(" of {total}");
                }
                text.push('.');
                if last < total || !self.is_counted {
                    text += &format!(" Go on with offset {}.", last + 1);
                }
            }
            if !is_valid {
                if !text.ends_with('[') {
                    text.push(' ');
                }
                text += "The file isn't UTF-8, so some characters are missing.";
            }
            text.push(']');
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::testing::{Session, link_folder, text};

    async fn read(session: &mut Session, arguments: Value) -> String {
        let outcome = session
            .call(&Read::new(Arc::default(), Arc::default()), arguments)
            .await;
        assert!(!outcome.is_error, "{}", text(&outcome));
        text(&outcome)
    }

    /// What's in there would go to whoever has the model.
    #[tokio::test]
    async fn keys_are_only_read_if_the_user_agrees() {
        let mut session = Session::new();
        let own = session.scratch().join("own");
        fs::create_dir(&own).unwrap();
        let keys = own.join("source-keys.json");
        fs::write(&keys, "a key").unwrap();
        fs::write(own.join("settings.json"), "a setting").unwrap();
        let settings = Arc::new(CurrentSettings::new(vec![own.clone()]));
        settings.set_keys(vec![keys.clone()]);
        // It stays so when the list of own settings changes.
        settings.replace(vec![own.clone()]);
        let tool = Read::new(settings, Arc::default());
        let link = session.folder().join("link");
        link_folder(&own, &link);
        for path in [keys, link.join("source-keys.json")] {
            let arguments = json!({ "path": path });
            let question = tool.check(&arguments, &session.place(&tool)).unwrap();
            assert_eq!(question.needs_approval.as_deref(), Some(KEYS));
            // It may lead there only since then.
            let outcome = session.call(&tool, arguments).await;
            assert!(outcome.is_error);
            assert!(
                text(&outcome).ends_with(MOVED_TO_KEYS),
                "{}",
                text(&outcome)
            );
        }
        let arguments = json!({ "path": own.join("settings.json") });
        let question = tool.check(&arguments, &session.place(&tool)).unwrap();
        assert_eq!(question.needs_approval, None);
        let outcome = session.call(&tool, arguments).await;
        assert_eq!(text(&outcome), "a setting");
    }

    /// A repository from the internet could make an agent read from the server of a stranger, and
    /// Windows would sign in there.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_stranger_never_gets_a_sign_in_without_a_question() {
        let session = Session::new();
        let tool = Read::new(Arc::default(), Arc::default());
        let away = json!({ "path": r"\\sepulkit.invalid\share\a.txt" });
        let ask = |arguments: &Value, place: &Workplace| {
            let check = tool.check(arguments, place).unwrap();
            assert!(check.read_only);
            check.needs_approval
        };
        let mut place = session.place(&tool);
        assert_eq!(ask(&away, &place), None);
        place.trusted = false;
        let reason = ask(&away, &place).unwrap();
        let expected =
            "This folder isn't trusted. This is on another computer (`sepulkit.invalid`)";
        assert!(reason.starts_with(expected), "{reason}");
        assert_eq!(ask(&json!({ "path": "a.txt" }), &place), None);

        // It could only lead there since the check.
        let context = ToolContext {
            place,
            ..session.context(&tool)
        };
        let outcome = tool.run(away, context).await;
        assert!(outcome.is_error);
        assert!(
            text(&outcome).contains("the user has to agree"),
            "{}",
            text(&outcome)
        );
    }

    #[tokio::test]
    async fn text_comes_back_as_it_is() {
        let mut session = Session::new();
        let file = session.folder().join("ünï 日本.txt");
        for (content, expected) in [
            (&b"one\ntwo\n"[..], "one\ntwo\n"),
            (b"no end", "no end"),
            (b"\xef\xbb\xbfmark\r\nwindows\r\n", "mark\nwindows\n"),
            (b"\xff\xfea\0\n\0\xe4\0", "a\nä"),
            (b"", "[The file is empty.]"),
            (b"\n", "\n"),
            (
                b"gr\xfcn\n",
                "gr\u{fffd}n\n[The file isn't UTF-8, so some characters are missing.]",
            ),
        ] {
            fs::write(&file, content).unwrap();
            let result = read(&mut session, json!({ "path": "ünï 日本.txt" })).await;
            assert_eq!(result, expected);
            let result = read(&mut session, json!({ "path": file })).await;
            assert_eq!(result, expected);
        }
    }

    #[tokio::test]
    async fn long_files_come_in_parts() {
        let mut session = Session::new();
        // More than one piece of the file is read.
        let lines: Vec<String> = (1..=60_000).map(|line| format!("line {line}\n")).collect();
        fs::write(session.folder().join("a"), lines.concat()).unwrap();

        let part = |first: usize, last: usize| lines[first - 1..last].concat();
        let first = read(&mut session, json!({ "path": "a" })).await;
        let last = first.matches("\nline ").count() + 1;
        assert!((4000..6000).contains(&last));
        let note = format!(
            "[Lines 1 to {last} of 60000. Go on with offset {}.]",
            last + 1
        );
        assert_eq!(first, part(1, last) + &note);

        for (offset, limit, note) in [
            (
                30_000,
                2,
                "[Lines 30000 to 30001 of 60000. Go on with offset 30002.]",
            ),
            (59_999, 5, "[Lines 59999 to 60000 of 60000.]"),
            // Some models write whole numbers like this.
            (1, 1, "[Lines 1 to 1 of 60000. Go on with offset 2.]"),
        ] {
            let arguments = json!({ "path": "a", "offset": offset as f64, "limit": limit });
            let last = (offset + limit - 1).min(60_000);
            let result = read(&mut session, arguments).await;
            assert_eq!(result, part(offset, last) + note);
        }

        let arguments = json!({ "path": "a", "offset": 60_001 });
        let outcome = session
            .call(&Read::new(Arc::default(), Arc::default()), arguments)
            .await;
        assert_eq!(text(&outcome), "a: the file has only 60000 lines");
    }

    #[tokio::test]
    async fn long_lines_are_cut() {
        let mut session = Session::new();
        let long = format!("{}the end", "ü".repeat(20_000));
        let endless = "ü".repeat(300_000);
        let content = format!("short\n{long}\n{endless}\nend\n");
        fs::write(session.folder().join("a"), content).unwrap();
        let start = "ü".repeat(1000);
        let result = read(&mut session, json!({ "path": "a" })).await;
        let expected = format!(
            "short\n\
             {start}[... 38007 more bytes in this line. To see more, read it alone: offset 2, limit 1.]\n\
             {start}[... 598000 more bytes in this line. To see more, read it alone: offset 3, limit 1.]\n\
             end\n"
        );
        assert_eq!(result, expected);

        // That's how it goes on.
        let alone = |line: usize| json!({ "path": "a", "offset": line, "limit": 1 });
        let result = read(&mut session, alone(2)).await;
        let expected = format!("{long}\n[Lines 2 to 2 of 4. Go on with offset 3.]");
        assert_eq!(result, expected);
        let result = read(&mut session, alone(3)).await;
        let expected = format!(
            "{}[... 550000 more bytes in this line. Print them with `shell`, at most 20 KB at a time.]\n\
             [Lines 3 to 3 of 4. Go on with offset 4.]",
            "ü".repeat(25_000)
        );
        assert_eq!(result, expected);
    }

    #[tokio::test]
    async fn images_go_into_the_blobs() {
        let mut session = Session::new();
        let mut png = Vec::new();
        ::image::RgbImage::new(3, 2)
            .write_to(&mut io::Cursor::new(&mut png), ::image::ImageFormat::Png)
            .unwrap();
        // The content decides, not the name.
        fs::write(session.folder().join("a.txt"), &png).unwrap();
        let outcome = session
            .call(
                &Read::new(Arc::default(), Arc::default()),
                json!({ "path": "a.txt" }),
            )
            .await;
        let [Part::Text(note), Part::Image { blob, media_type }] = &*outcome.parts else {
            panic!("{outcome:?}");
        };
        assert_eq!(
            (note.as_str(), media_type.as_str()),
            ("Image, 3 x 2 pixels", "image/png")
        );
        assert_eq!(session.blobs.read(blob).unwrap(), png);
    }

    #[tokio::test]
    async fn so_do_recordings() {
        let mut session = Session::new();
        let recording = include_bytes!("../tests/recordings/vorbis.ogg");
        fs::write(session.folder().join("bell.dat"), recording).unwrap();
        let arguments = json!({ "path": "bell.dat" });
        let outcome = session
            .call(&Read::new(Arc::default(), Arc::default()), arguments)
            .await;
        let [
            Part::Text(note),
            Part::File {
                blob,
                media_type,
                millis,
            },
        ] = &*outcome.parts
        else {
            panic!("{outcome:?}");
        };
        assert!(note.starts_with("Recording, 0.4 s, stereo, "), "{note}");
        assert_eq!((media_type.as_str(), *millis), ("audio/ogg", Some(400)));
        assert_eq!(session.blobs.read(blob).unwrap()[..], recording[..]);

        // Nobody reads all of it only to say that.
        let mut large = b"RIFF\0\0\0\0WAVE".to_vec();
        large.resize(20_000_001, 0);
        fs::write(session.folder().join("large.wav"), large).unwrap();
        let outcome = session
            .call(
                &Read::new(Arc::default(), Arc::default()),
                json!({ "path": "large.wav" }),
            )
            .await;
        let problem = "large.wav: this recording is too large: 20 MB. At most 20 MB fit";
        assert!(text(&outcome).starts_with(problem), "{}", text(&outcome));
    }

    #[tokio::test]
    async fn problems_are_explained() {
        let mut session = Session::new();
        fs::write(session.folder().join("a.bin"), b"\x7fELF\0\x01").unwrap();
        for (path, expected) in [
            ("nowhere/a", "nowhere/a: it doesn't exist"),
            (".", "it's a folder"),
            (
                "a.bin",
                "a.bin: this isn't text, but 6 bytes of something else",
            ),
            // Windows fails when it's asked what this is.
            if cfg!(windows) {
                ("NUL", "")
            } else {
                ("/dev/zero", "isn't an ordinary file")
            },
        ] {
            let outcome = session
                .call(
                    &Read::new(Arc::default(), Arc::default()),
                    json!({ "path": path }),
                )
                .await;
            let text = text(&outcome).replace('\\', "/");
            assert!(
                outcome.is_error && text.contains(expected),
                "{path}: {text}"
            );
        }
        let place = session.place(&Read::new(Arc::default(), Arc::default()));
        for (arguments, expected) in [
            (json!({}), "missing field `path`"),
            (json!({ "path": "a", "lines": 3 }), "unknown field `lines`"),
            (json!({ "path": "a", "offset": 0 }), "must be 1 or more"),
            (
                json!({ "path": "a", "limit": 1.5 }),
                "must be a whole number",
            ),
        ] {
            let problem = Read::new(Arc::default(), Arc::default())
                .check(&arguments, &place)
                .unwrap_err();
            assert!(problem.contains(expected), "{problem}");
        }
    }
}
