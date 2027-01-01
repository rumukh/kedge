//! The `edit` and `write` tools.

use std::{
    borrow::Cow,
    env,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use async_trait::async_trait;
use memchr::{memchr, memchr_iter, memmem};
use sepulkit_core::{
    message::Part,
    tool::{CallCheck, Tool, ToolContext, ToolOutcome, ToolSpec, Workplace},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    arguments, blocking, call_check,
    diff::Diff,
    failure, files,
    irreversible::{Found, Language, Situation, Start, Taken, may_change, project, takes_file},
    is_unclear,
    keeping::{Keeping, News, Taking},
    paths,
    text::{self, Encoding},
    trust::{CurrentSettings, MOVED_AWAY, OWN, OwnSettings, UNTRUSTED, away, quote},
};

pub struct Edit {
    spec: ToolSpec,
    own_settings: Arc<CurrentSettings>,
    keeping: Arc<Keeping>,
}

pub struct Write {
    spec: ToolSpec,
    own_settings: Arc<CurrentSettings>,
    keeping: Arc<Keeping>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArguments {
    path: String,
    old_text: String,
    new_text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArguments {
    path: String,
    content: String,
}

impl Edit {
    pub fn new(own_settings: Arc<CurrentSettings>, keeping: Arc<Keeping>) -> Self {
        Self {
            spec: ToolSpec {
                name: "edit".into(),
                description: "Replaces text in a file. `old_text` must match exactly one place, \
                              including indentation, so give it as much context as that takes. \
                              Line ends don't matter."
                    .into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative to the session's folder, or absolute.",
                        },
                        "old_text": { "type": "string" },
                        "new_text": { "type": "string" },
                    },
                    "required": ["path", "old_text", "new_text"],
                    "additionalProperties": false,
                }),
            },
            own_settings,
            keeping,
        }
    }
}

impl Write {
    pub fn new(own_settings: Arc<CurrentSettings>, keeping: Arc<Keeping>) -> Self {
        Self {
            spec: ToolSpec {
                name: "write".into(),
                description: "Creates a file, or replaces all of its content. Missing folders are \
                              created. To change a part of a file, use `edit`."
                    .into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative to the session's folder, or absolute.",
                        },
                        "content": { "type": "string" },
                    },
                    "required": ["path", "content"],
                    "additionalProperties": false,
                }),
            },
            own_settings,
            keeping,
        }
    }
}

#[async_trait]
impl Tool for Edit {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn check(&self, arguments_: &Value, place: &Workplace) -> Result<CallCheck, String> {
        let EditArguments { path, .. } = arguments(arguments_)?;
        check("Edit", &path, place, &self.own_settings)
    }

    async fn run(&self, arguments_: Value, context: ToolContext) -> ToolOutcome {
        change(
            arguments_,
            context,
            &self.keeping,
            |arguments: &EditArguments, old, name| {
                let Some(old) = old else {
                    return Err(format!("{name}: it doesn't exist"));
                };
                let encoding = Encoding::of(&old);
                let old = encoding
                    .decode(old)
                    .ok_or_else(|| format!("{name}: this isn't text"))?;
                let edited = replace_once(&old, &arguments.old_text, &arguments.new_text)
                    // What comes after the name can be text from the file.
                    .map_err(|problem| problem.replacen("{file}", name, 1))?;
                let diff = Diff::new(&old, &edited.text);
                Ok(Changed {
                    message: format!("Edited {name} at line {}.", edited.line),
                    content: Some(encoding.encode(edited.text)),
                    diff: Some(diff),
                    is_new: false,
                })
            },
        )
        .await
    }
}

#[async_trait]
impl Tool for Write {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn check(&self, arguments_: &Value, place: &Workplace) -> Result<CallCheck, String> {
        let WriteArguments { path, .. } = arguments(arguments_)?;
        if let Some(check) = check_away("Write", &path, place, &self.own_settings) {
            return Ok(check);
        }
        let is_new = !paths::absolute(&place.folder, &path).exists();
        let action = if is_new { "Create" } else { "Replace" };
        check(action, &path, place, &self.own_settings)
    }

    async fn run(&self, arguments_: Value, context: ToolContext) -> ToolOutcome {
        change(
            arguments_,
            context,
            &self.keeping,
            |arguments: &WriteArguments, old, name| {
                let count = |text: &[u8]| match text::count_lines(text) {
                    1 => "1 line".to_owned(),
                    lines => format!("{lines} lines"),
                };
                let Some(old) = old else {
                    let new = arguments.content.clone().into_bytes();
                    return Ok(Changed {
                        message: format!("Created {name} with {}.", count(&new)),
                        diff: Some(Diff::new(b"", &new)),
                        content: Some(new),
                        is_new: true,
                    });
                };
                let encoding = Encoding::of(&old);
                let old = encoding.decode(old);
                let new = match &old {
                    Some(old) if !old.is_empty() => {
                        text::with_line_end(&arguments.content, text::line_end(old))
                    }
                    _ => arguments.content.clone(),
                };
                let new = new.into_bytes();
                if old.as_ref() == Some(&new) {
                    return Ok(Changed {
                        message: format!("{name} already had this content."),
                        content: None,
                        diff: None,
                        is_new: false,
                    });
                }
                let after = count(&new);
                let size = match old.as_deref().map(count) {
                    Some(before) if before == after => format!("It still has {after}."),
                    Some(before) => format!("It had {before} and has {after} now."),
                    None => format!("It has {after} now."),
                };
                Ok(Changed {
                    message: format!("Replaced {name}. {size}"),
                    diff: old.map(|old| Diff::new(&old, &new)),
                    content: Some(encoding.encode(new)),
                    is_new: false,
                })
            },
        )
        .await
    }
}

fn check(
    action: &str,
    path: &str,
    place: &Workplace,
    own_settings: &CurrentSettings,
) -> Result<CallCheck, String> {
    if let Some(check) = check_away(action, path, place, own_settings) {
        return Ok(check);
    }
    let path = target(path, place)?;
    let title = format!("{action} {}", name(&path, place));
    let why_ask = why_ask(&path, place, &own_settings.get());
    Ok(call_check(&title, false, why_ask.as_deref()))
}

/// The check for a path on another computer, if it is one. Nobody looks there before the user has
/// agreed, so this can't say whether there's something that would be replaced.
fn check_away(
    action: &str,
    path: &str,
    place: &Workplace,
    own_settings: &CurrentSettings,
) -> Option<CallCheck> {
    let path = paths::absolute(&place.folder, path);
    let name = paths::away_from(&place.folder, &path)?;
    let title = format!("{action} {}", paths::short(&path, &place.folder));
    let why_ask = match own_settings.get().contain(&path) {
        true => OWN.into(),
        false => away(&name, place.trusted),
    };
    Some(call_check(&title, false, Some(&why_ask)))
}

/// Why the user has to approve a change to a file. `target` is where the path really leads.
fn why_ask(target: &Path, place: &Workplace, own_settings: &OwnSettings) -> Option<String> {
    if own_settings.contain(target) {
        return Some(OWN.into());
    }
    if !place.trusted {
        return Some(UNTRUSTED.into());
    }
    let may_change = in_place(place, own_settings, |it| may_change(target, it));
    (!may_change).then(|| {
        let target = quote(&target.display().to_string());
        format!("{target} is outside the project.")
    })
}

fn in_place<T>(
    place: &Workplace,
    own_settings: &OwnSettings,
    action: impl FnOnce(&Situation) -> T,
) -> T {
    let start = Start::of(&|name| env::var(name).ok());
    let session = paths::real(&place.folder).unwrap_or_else(|_| place.folder.clone());
    let project = project(&session, place.trusted_folder.as_deref(), &start);
    let scratch = paths::scratch(&place.scratch);
    action(&Situation {
        project: &project,
        session: &session,
        scratch: scratch.as_deref(),
        variable: &|name| env::var(name).ok(),
        start: &start,
        own_settings,
        look: &|path| Found::from(&session, path),
        // Only commands need these.
        read: &|_| None,
        language: Language::Bash,
        folder: &session,
        automation: &|_, _, _, _| None,
        work: &|_, _, _| None,
    })
}

/// The file that a path leads to.
fn target(path: &str, place: &Workplace) -> Result<PathBuf, String> {
    let absolute = paths::absolute(&place.folder, path);
    paths::target(&absolute).map_err(|problem| format!("{path}: {}", files::explain(problem)))
}

fn name(path: &Path, place: &Workplace) -> String {
    let folder = paths::real(&place.folder).unwrap_or_else(|_| place.folder.clone());
    paths::short(path, &folder).to_string()
}

/// Whether it's a file of Linux, seen from Windows. There's no way to find out its permissions from
/// there, so a new file in its place can't get them.
fn is_in_wsl(path: &Path) -> bool {
    let path = path.to_string_lossy().to_lowercase();
    cfg!(windows)
        && [r"\\wsl.localhost\", r"\\wsl$\"]
            .iter()
            .any(|start| path.starts_with(start))
}

struct Changed {
    /// For the model.
    message: String,
    /// `None` leaves the file as it is.
    content: Option<Vec<u8>>,
    /// `None` if there's nothing to compare.
    diff: Option<Diff>,
    is_new: bool,
}

/// What both tools have in common. `make` gets the arguments, the old content and the name of the
/// file.
async fn change<A: DeserializeOwned + HasPath>(
    arguments_: Value,
    context: ToolContext,
    keeping: &Arc<Keeping>,
    make: impl Fn(&A, Option<Vec<u8>>, &str) -> Result<Changed, String> + Send + 'static,
) -> ToolOutcome {
    let cancel = context.cancel.clone();
    let keeping = Arc::clone(keeping);
    blocking(&cancel, move |permit| {
        let arguments: A = arguments(&arguments_)?;
        let place = &context.place;
        let is_away = || {
            let path = paths::absolute(&place.folder, arguments.path());
            paths::away_from(&place.folder, &path).is_some()
        };
        if context.approved.is_none() && is_away() {
            return Err(format!("{}: {MOVED_AWAY}", arguments.path()));
        }
        let path = target(arguments.path(), place)?;
        let name = match is_unclear(arguments.path(), place) {
            true => path.display().to_string(),
            false => name(&path, place),
        };
        let taken = match A::IS_EDIT {
            // It says itself what was there before.
            true => Taken::default(),
            false => in_place(place, &OwnSettings::default(), |it| takes_file(&path, it)),
        };
        let session = place.session;
        let kept = keeping.keep(Taking {
            session,
            call: context.execution,
            command: &format!("write {name}"),
            folder: &place.folder,
            taken,
            git: &|| std::process::Command::new("git"),
        });
        let was_own = keeping.is_own(session, &path);
        let begun = SystemTime::now();
        let changed = files::change(&path, &name, permit, |old| {
            let mut changed = make(&arguments, old, &name)?;
            let content = changed.content.take();
            if content.is_some() && !changed.is_new && is_in_wsl(&path) {
                changed.message.push_str(
                    " It has the default permissions of Linux now, so a script has to be made \
                     executable again.",
                );
            }
            Ok((content, changed))
        });
        if was_own {
            keeping.has_written(session, path.clone(), begun);
        }
        let news = keeping.settle(kept);
        let changed = changed?;
        let diff = changed.diff.as_ref();
        let outcome = ToolOutcome {
            parts: vec![Part::Text(changed.message)],
            details: json!({
                "path": path.to_string_lossy(),
                "is_new": changed.is_new,
                "diff": diff.and_then(|diff| diff.text.as_ref()),
                "added": diff.map(|diff| diff.added),
                "removed": diff.map(|diff| diff.removed),
            }),
            instructions: (context.instructions)(&[path]),
            ..ToolOutcome::default()
        };
        Ok(News::add_to(news, outcome))
    })
    .await
    .unwrap_or_else(failure)
}

trait HasPath {
    /// Whether it only changes a part of the file.
    const IS_EDIT: bool;

    fn path(&self) -> &str;
}

impl HasPath for EditArguments {
    const IS_EDIT: bool = true;

    fn path(&self) -> &str {
        &self.path
    }
}

impl HasPath for WriteArguments {
    const IS_EDIT: bool = false;

    fn path(&self) -> &str {
        &self.path
    }
}

#[derive(Debug)]
struct Edited {
    text: Vec<u8>,
    line: usize,
}

/// An error is for the model. `{file}` in it stands for the name of the file.
fn replace_once(text: &[u8], old: &str, new: &str) -> Result<Edited, String> {
    let old = text::with_line_end(old, "\n");
    if old.is_empty() {
        return Err("`old_text` is empty. To create a file, use `write`.".into());
    }
    if old == text::with_line_end(new, "\n") {
        return Err("`old_text` and `new_text` are the same.".into());
    }
    if !new.is_ascii() && str::from_utf8(text).is_err() {
        return Err(
            "{file} isn't UTF-8. Only plain ASCII can be put into it, or the file would have two \
             encodings."
                .into(),
        );
    }

    let plain = Plain::new(text);
    let mut places = Vec::new();
    let finder = memmem::Finder::new(&old);
    let mut from = 0;
    while let Some(at) = finder.find(&plain.text[from..]) {
        places.push(from + at);
        // Overlapping places count, too.
        from += at + 1;
        if places.len() > 20 {
            break;
        }
    }
    let line_of = |at: usize| memchr_iter(b'\n', &plain.text[..at]).count() + 1;
    let place = match *places {
        [place] => place,
        [] => return Err(explain_no_match(&plain.text, &old)),
        [_, _, ..] => {
            let lines: Vec<String> = places
                .iter()
                .take(10)
                .map(|place| line_of(*place).to_string())
                .collect();
            let more = if places.len() > 10 { " and more" } else { "" };
            return Err(format!(
                "`old_text` is in {{file}} more than once, at lines {}{more}. Add some of the \
                 text around it.",
                lines.join(", ")
            ));
        }
    };

    let start = plain.original(place);
    let end = plain.original(place + old.len());
    // Like the lines that are replaced. If it's less than a line, like the rest of the file.
    let line_end = match memchr(b'\n', &text[start..end]) {
        Some(at) => text::line_end(&text[start..=start + at]),
        None => text::line_end(text),
    };
    let new = text::with_line_end(new, line_end);
    Ok(Edited {
        text: [&text[..start], new.as_bytes(), &text[end..]].concat(),
        line: line_of(place),
    })
}

/// A text in which every line ends with `\n`.
struct Plain<'a> {
    text: Cow<'a, [u8]>,
    /// Where a `\r` is missing.
    returns: Vec<usize>,
}

impl<'a> Plain<'a> {
    fn new(text: &'a [u8]) -> Self {
        let mut plain = Vec::new();
        let mut returns = Vec::new();
        let mut start = 0;
        for at in memchr_iter(b'\r', text) {
            if text.get(at + 1) == Some(&b'\n') {
                plain.extend_from_slice(&text[start..at]);
                returns.push(plain.len());
                start = at + 1;
            }
        }
        if returns.is_empty() {
            return Self {
                text: Cow::Borrowed(text),
                returns,
            };
        }
        plain.extend_from_slice(&text[start..]);
        Self {
            text: Cow::Owned(plain),
            returns,
        }
    }

    /// Where something is in the original text.
    fn original(&self, at: usize) -> usize {
        at + self.returns.partition_point(|one| *one < at)
    }
}

/// Says as exactly as possible what's different. Otherwise the model has to read the whole file
/// again.
fn explain_no_match(text: &[u8], old: &str) -> String {
    const NOWHERE: &str = "`old_text` isn't in {file}. Read the file again before you retry.";
    /// More would be another way to read the file.
    const LONGEST: usize = 2000;

    let text = String::from_utf8_lossy(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut wanted: Vec<&str> = old.lines().map(str::trim).collect();
    // Empty lines at the ends would match nearly everywhere.
    while wanted.last().is_some_and(|line| line.is_empty()) {
        wanted.pop();
    }
    let empty = wanted.iter().take_while(|line| line.is_empty()).count();
    wanted.drain(..empty);
    let Some(first) = wanted.first() else {
        return NOWHERE.into();
    };

    // The place where most lines are the same, apart from the spaces around them.
    let mut best = (0, 0);
    for start in (0..lines.len()).filter(|start| lines[*start].trim() == *first) {
        let same = lines[start..]
            .iter()
            .zip(&wanted)
            .take_while(|(line, wanted)| line.trim() == **wanted)
            .count();
        if same > best.0 {
            best = (same, start);
        }
    }
    let (same, start) = best;
    if same == 0 {
        return NOWHERE.into();
    }
    if same == wanted.len() {
        if old.ends_with('\n')
            && !text.ends_with('\n')
            && text.ends_with(old.trim_end_matches('\n'))
        {
            return "`old_text` ends with a line end, but {file} doesn't. Leave it out.".into();
        }
        let place = lines[start..start + same].join("\n");
        if place.len() > LONGEST {
            return format!(
                "`old_text` isn't in {{file}}. The text from line {} on only differs in spaces or \
                 tabs.",
                start + 1
            );
        }
        return format!(
            "`old_text` isn't in {{file}}. This text from line {} on only differs in spaces or \
             tabs:\n{place}",
            start + 1
        );
    }
    let next = lines.get(start + same).map_or_else(
        || "the file ends there".to_owned(),
        |line| {
            let line = &line[..line.floor_char_boundary(LONGEST)];
            format!("then comes this line:\n{line}")
        },
    );
    format!(
        "`old_text` isn't in {{file}}. Only its beginning is, from line {} to {}, and {next}",
        start + 1,
        start + same
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::{
        read::Read,
        testing::{Session, at, link_folder, text},
    };

    fn edit(text: &str, old: &str, new: &str) -> Result<String, String> {
        replace_once(text.as_bytes(), old, new)
            .map(|edited| String::from_utf8(edited.text).unwrap())
    }

    #[test]
    fn text_is_replaced_where_it_matches_once() {
        assert_eq!(edit("a b c", "b", "x").unwrap(), "a x c");
        assert_eq!(edit("a\nb\nc", "b\n", "").unwrap(), "a\nc");
        assert_eq!(edit("ä 日本 😀", "日本", "ü").unwrap(), "ä ü 😀");
        assert_eq!(replace_once(b"a\nb\nc", "c", "d").unwrap().line, 3);

        for (text, old, new, expected) in [
            ("a b a", "a", "x", "more than once, at lines 1, 1."),
            ("aaa", "aa", "x", "more than once"),
            ("a", "", "x", "is empty"),
            ("a", "a", "a", "are the same"),
            ("a", "b", "c", "isn't in {file}. Read the file again"),
        ] {
            let problem = edit(text, old, new).unwrap_err();
            assert!(problem.contains(expected), "{problem}");
        }
        let problem = edit(&"a\n".repeat(50), "a", "x").unwrap_err();
        assert!(problem.contains("lines 1, 2, 3, 4, 5, 6, 7, 8, 9, 10 and more"));
    }

    #[test]
    fn line_ends_dont_get_in_the_way() {
        let windows = "a\r\nb\r\nc\r\n";
        let expected = "x\r\ny\r\nz\r\nc\r\n";
        assert_eq!(edit(windows, "a\nb", "x\ny\nz").unwrap(), expected);
        assert_eq!(edit(windows, "b", "x\ny").unwrap(), "a\r\nx\r\ny\r\nc\r\n");
        assert_eq!(edit(windows, "\nb\n", "\n").unwrap(), "a\r\nc\r\n");
        assert_eq!(edit("a\nb\n", "a\r\nb\r\n", "x\r\n").unwrap(), "x\n");
        // In a file with both, only the replaced lines change.
        let mixed = "a\r\nb\nc\r\nd\n";
        assert_eq!(edit(mixed, "a\nb", "x\ny").unwrap(), "x\r\ny\nc\r\nd\n");
        assert_eq!(edit(mixed, "b\nc", "x\ny").unwrap(), "a\r\nx\ny\r\nd\n");
        // A lone `\r` isn't a line end.
        assert_eq!(edit("a\rb\r\n", "b", "x").unwrap(), "a\rx\r\n");
    }

    #[test]
    fn a_miss_is_explained() {
        let text = "fn a() {\n\tlet x = 1;\n\tlet y = 2;\n}\n";
        for (old, expected) in [
            (
                "fn a() {\n    let x = 1;\n",
                "from line 1 on only differs in spaces or tabs:\nfn a() {\n\tlet x = 1;",
            ),
            (
                "\tlet x = 1;\n\tlet y = 3;\n",
                "from line 2 to 2, and then comes this line:\n\tlet y = 2;",
            ),
            ("}\nmore", "from line 4 to 4, and the file ends there"),
            ("\n\n\n", "Read the file again before you retry."),
        ] {
            let problem = edit(text, old, "").unwrap_err();
            assert!(problem.ends_with(expected), "{problem}");
        }
    }

    #[test]
    fn other_encodings_arent_mixed_with_utf8() {
        let old = b"gr\xfcn = 1\r\n";
        let edited = replace_once(old, "= 1", "= 2").unwrap();
        assert_eq!(edited.text, b"gr\xfcn = 2\r\n");
        let problem = replace_once(old, "= 1", "= ü").unwrap_err();
        assert!(problem.contains("isn't UTF-8"));
    }

    #[tokio::test]
    async fn edit_keeps_everything_else() {
        let mut session = Session::new();
        let tool = Edit::new(Arc::default(), Arc::default());
        let file = session.folder().join("a.txt");
        for (before, after) in [
            (
                &b"\xef\xbb\xbfone\r\ntwo\r\n"[..],
                &b"\xef\xbb\xbfone\r\n2\r\n\xc3\xbc\r\n"[..],
            ),
            (
                b"\xff\xfeo\0n\0e\0\n\0t\0w\0o\0\n\0",
                b"\xff\xfeo\0n\0e\0\n\x002\0\n\0\xfc\0\n\0",
            ),
        ] {
            fs::write(&file, before).unwrap();
            let arguments = json!({ "path": "a.txt", "old_text": "two\n", "new_text": "2\nü\n" });
            let outcome = session.call(&tool, arguments).await;
            assert_eq!(text(&outcome), "Edited a.txt at line 2.");
            assert_eq!(fs::read(&file).unwrap(), after);
            let details = json!({
                "path": file,
                "is_new": false,
                "diff": "@@ -1,2 +1,3 @@\n one\n-two\n+2\n+ü\n",
                "added": 2,
                "removed": 1,
            });
            assert_eq!(outcome.details, details);
        }

        let arguments = json!({ "path": "nope", "old_text": "a", "new_text": "b" });
        let outcome = session.call(&tool, arguments).await;
        assert!(outcome.is_error);
        assert_eq!(text(&outcome), "nope: it doesn't exist");
    }

    #[tokio::test]
    async fn instructions_come_with_the_file() {
        let mut session = Session::new();
        session.instructions = Arc::new(at);
        let file = [session.folder().join("a.txt")];
        let (write, edit) = (
            Write::new(Arc::default(), Arc::default()),
            Edit::new(Arc::default(), Arc::default()),
        );
        let edits = json!({ "path": "a.txt", "old_text": "one", "new_text": "two" });
        let tools: [(&dyn Tool, Value); 3] = [
            (&write, json!({ "path": "a.txt", "content": "one" })),
            (&edit, edits.clone()),
            (&Read::new(), json!({ "path": "a.txt" })),
        ];
        for (tool, arguments) in tools {
            let outcome = session.call(tool, arguments).await;
            assert_eq!(outcome.instructions, at(&file));
        }
        let outcome = session.call(&edit, edits).await;
        assert!(outcome.is_error && outcome.instructions.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn files_of_linux_are_recognised() {
        for (path, expected) in [
            (r"\\wsl.localhost\Ubuntu\home\a", true),
            (r"\\WSL$\Ubuntu\a", true),
            (r"\\server\share\a", false),
            (r"C:\wsl$\a", false),
        ] {
            assert_eq!(is_in_wsl(Path::new(path)), expected, "{path}");
        }
    }

    #[tokio::test]
    async fn write_creates_and_replaces() {
        let mut session = Session::new();
        let tool = Write::new(Arc::default(), Arc::default());
        let file = session.folder().join("new").join("ü.txt");
        let write = |content: &str| json!({ "path": "new/ü.txt", "content": content });
        let name = if cfg!(windows) {
            "new\\ü.txt"
        } else {
            "new/ü.txt"
        };

        let outcome = session.call(&tool, write("a\nb\n")).await;
        assert_eq!(text(&outcome), format!("Created {name} with 2 lines."));
        assert_eq!(outcome.details["is_new"], true);
        assert_eq!(fs::read(&file).unwrap(), b"a\nb\n");

        // From now on it's a file with a mark and the line ends of Windows.
        fs::write(&file, b"\xef\xbb\xbfa\r\nb\r\n").unwrap();
        let outcome = session.call(&tool, write("a\nc\nd\n")).await;
        let expected = format!("Replaced {name}. It had 2 lines and has 3 lines now.");
        assert_eq!(text(&outcome), expected);
        assert_eq!(fs::read(&file).unwrap(), b"\xef\xbb\xbfa\r\nc\r\nd\r\n");
        assert_eq!(outcome.details["diff"], "@@ -1,2 +1,3 @@\n a\n-b\n+c\n+d\n");

        let before = fs::metadata(&file).unwrap().modified().unwrap();
        let outcome = session.call(&tool, write("a\nc\nd\n")).await;
        assert_eq!(text(&outcome), format!("{name} already had this content."));
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), before);

        // Something that isn't text can be replaced, but there's nothing to compare.
        fs::write(&file, b"\0\x01").unwrap();
        let outcome = session.call(&tool, write("x")).await;
        assert_eq!(
            text(&outcome),
            format!("Replaced {name}. It has 1 line now.")
        );
        assert_eq!(outcome.details["diff"], json!(null));
        let outcome = session.call(&tool, write("y")).await;
        assert_eq!(
            text(&outcome),
            format!("Replaced {name}. It still has 1 line.")
        );
    }

    #[tokio::test]
    async fn a_link_stays_a_link() {
        let mut session = Session::new();
        let real = session.folder().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("a"), "one").unwrap();
        link_folder(&real, &session.folder().join("link"));
        let arguments = json!({ "path": "link/a", "old_text": "one", "new_text": "two" });
        let tool = Edit::new(Arc::default(), Arc::default());
        let outcome = session.call(&tool, arguments).await;
        assert!(!outcome.is_error, "{}", text(&outcome));
        assert_eq!(fs::read(real.join("a")).unwrap(), b"two");

        #[cfg(unix)]
        {
            let link = session.folder().join("file link");
            std::os::unix::fs::symlink(real.join("a"), &link).unwrap();
            let arguments = json!({ "path": "file link", "content": "three" });
            let tool = Write::new(Arc::default(), Arc::default());
            session.call(&tool, arguments).await;
            assert_eq!(fs::read(real.join("a")).unwrap(), b"three");
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        }
    }

    /// Which files outside of the project are safe is tested with the commands that change them.
    #[test]
    fn some_changes_need_approval() {
        let session = Session::new();
        let outside = session.scratch().join("a");
        let settings = session.folder().join("settings");
        fs::create_dir(&settings).unwrap();
        link_folder(session.scratch(), &session.folder().join("way out"));
        let own = Arc::new(CurrentSettings::new(vec![settings.join("trust.json")]));
        let (edit, write) = (
            Edit::new(own.clone(), Arc::default()),
            Write::new(own, Arc::default()),
        );

        let mut place = session.place(&edit);
        let ask = |path: &str, place: &Workplace| {
            let arguments = json!({ "path": path, "old_text": "a", "new_text": "b" });
            let edit = edit.check(&arguments, place).unwrap();
            let arguments = json!({ "path": path, "content": "b" });
            let write = write.check(&arguments, place).unwrap();
            assert!(!edit.read_only && !write.read_only);
            assert_eq!(edit.needs_approval, write.needs_approval);
            assert!(edit.title.starts_with("Edit "));
            edit.needs_approval
        };
        let safe = [
            "new",
            "settings/other.json",
            "../a",
            outside.to_str().unwrap(),
            "way out/a",
            "~/sepulkit-test",
        ];
        for path in safe {
            assert_eq!(ask(path, &place), None, "{path}");
        }
        // Nothing here ever changes this one. It's old, unless the whole system is from today.
        let system = if cfg!(windows) {
            env::var("SystemRoot").unwrap() + r"\win.ini"
        } else {
            "/bin/sh".into()
        };
        let reason = ask(&system, &place).unwrap_or_default();
        let is_old = !Found::at(Path::new(&system)).is_recent;
        assert_eq!(reason.contains("outside the project"), is_old, "{reason}");
        let own = |place: &Workplace| ask("settings/trust.json", place).unwrap();
        assert!(own(&place).contains("Sepulkit's own"));
        // Only there can a test make a file look old.
        #[cfg(windows)]
        {
            use std::{fs::FileTimes, os::windows::fs::FileTimesExt, time::SystemTime};

            let near = env::current_exe().unwrap();
            let scratch = tempfile::tempdir_in(near.parent().unwrap()).unwrap();
            let file = scratch.path().join("a");
            let long_ago = SystemTime::now() - std::time::Duration::from_secs(3 * 24 * 60 * 60);
            let times = FileTimes::new().set_created(long_ago);
            fs::File::create(&file).unwrap().set_times(times).unwrap();
            let file = file.to_str().unwrap();
            assert!(ask(file, &place).unwrap().contains("outside the project"));
            let place = Workplace {
                scratch: scratch.path().into(),
                ..place.clone()
            };
            assert_eq!(ask(file, &place), None);
        }

        place.trusted = false;
        for path in safe {
            let reason = ask(path, &place).unwrap();
            assert!(reason.contains("isn't trusted"), "{path}: {reason}");
        }
        assert!(own(&place).contains("Sepulkit's own"));
    }

    /// Windows would sign in there before the user has agreed.
    #[cfg(windows)]
    #[tokio::test]
    async fn nobody_looks_at_another_computer_first() {
        let session = Session::new();
        let path = r"\\sepulkit.invalid\share\a";
        let own = Arc::new(CurrentSettings::new(Vec::new()));
        let (edit, write) = (
            Edit::new(own.clone(), Arc::default()),
            Write::new(own, Arc::default()),
        );
        let change = json!({ "path": path, "old_text": "a", "new_text": "b" });
        let content = json!({ "path": path, "content": "b" });
        let tools: [(&dyn Tool, Value, &str); 2] =
            [(&edit, change, "Edit"), (&write, content, "Write")];
        for (tool, arguments, action) in tools {
            for is_trusted in [true, false] {
                let mut place = session.place(tool);
                place.trusted = is_trusted;
                let check = tool.check(&arguments, &place).unwrap();
                assert_eq!(check.title, format!("{action} {path}"));
                let reason = check.needs_approval.unwrap();
                assert!(
                    reason.contains("another computer (`sepulkit.invalid`)"),
                    "{reason}"
                );
                assert_eq!(reason.starts_with(UNTRUSTED), !is_trusted, "{reason}");
            }
            // It could only lead there since the check.
            let outcome = tool.run(arguments, session.context(tool)).await;
            assert!(outcome.is_error);
            assert!(
                text(&outcome).contains("the user has to agree"),
                "{}",
                text(&outcome)
            );
        }
    }
}
