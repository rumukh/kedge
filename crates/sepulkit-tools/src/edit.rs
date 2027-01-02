//! The `edit` and `write` tools.

use std::{
    borrow::Cow,
    cell::{LazyCell, RefCell},
    collections::BTreeMap,
    env,
    ops::Range,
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
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Hidden, arguments, blocking, call_check,
    diff::Diff,
    failure,
    files::{self, Contents, Journal, Target, Trouble},
    hidden::INSTEAD,
    irreversible::{Found, Language, Situation, Start, may_change, project, takes_file},
    is_unclear,
    keeping::{Keeping, News, Taking},
    paths,
    shell::Locks,
    text::{self, Encoding},
    trust::{
        CurrentSettings, MOVED, MOVED_AWAY, OWN, OwnSettings, UNTRUSTED, away as away_reason,
        is_own, quote,
    },
};

pub struct Edit {
    spec: ToolSpec,
    earlier: [ToolSpec; 1],
    limits: Arc<Limits>,
    keeping: Arc<Keeping>,
    journal: Arc<Journal>,
}

pub struct Write {
    spec: ToolSpec,
    limits: Arc<Limits>,
    keeping: Arc<Keeping>,
    hidden: Hidden,
}

/// What decides which files can change without a question.
#[derive(Default)]
pub struct Limits {
    pub own_settings: Arc<CurrentSettings>,
    /// Where commands are locked in, they can change the folder without asking anybody. So these tools can do that, too.
    pub locks: Arc<Locks>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArguments {
    changes: Vec<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    path: String,
    old_text: String,
    new_text: String,
    /// Whether it's about every place in the file and not only one. That's for names, so a part of a longer word doesn't
    /// count. Otherwise, a new name for `Dict` would also change `OrderedDict`.
    #[serde(default)]
    all: bool,
    /// Which one of the call it is. The first one is 1.
    #[serde(skip)]
    number: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArguments {
    path: String,
    content: String,
}

impl Edit {
    pub fn new(limits: Arc<Limits>, keeping: Arc<Keeping>, journal: Arc<Journal>) -> Self {
        let path = json!({
            "type": "string",
            "description": "Relative to the session's folder, or absolute.",
        });
        let spec = |description: &str, parameters| ToolSpec {
            name: "edit".into(),
            description: description.into(),
            parameters,
        };
        let change = json!({
            "type": "object",
            "properties": {
                "path": path,
                "old_text": { "type": "string" },
                "new_text": { "type": "string" },
                "all": {
                    "type": "boolean",
                    "description": "Replace every `old_text` in the file, such as a name. Only \
                                    whole words count.",
                },
            },
            "required": ["path", "old_text", "new_text"],
            "additionalProperties": false,
        });
        Self {
            spec: spec(
                "Replaces text in one or more files. Either all changes of a call are made or none. \
                 A later one sees what an earlier one has done. `old_text` must match exactly one \
                 place, including indentation, so give it as much context as that takes. Line ends \
                 don't matter.",
                json!({
                    "type": "object",
                    "properties": { "changes": { "type": "array", "items": change } },
                    "required": ["changes"],
                    "additionalProperties": false,
                }),
            ),
            earlier: [spec(
                "Replaces text in a file. `old_text` must match exactly one place, including \
                 indentation, so give it as much context as that takes. Line ends don't matter.",
                json!({
                    "type": "object",
                    "properties": {
                        "path": path,
                        "old_text": { "type": "string" },
                        "new_text": { "type": "string" },
                    },
                    "required": ["path", "old_text", "new_text"],
                    "additionalProperties": false,
                }),
            )],
            limits,
            keeping,
            journal,
        }
    }
}

impl Write {
    pub fn new(limits: Arc<Limits>, keeping: Arc<Keeping>) -> Self {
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
            limits,
            keeping,
            hidden: Hidden::default(),
        }
    }

    /// An agent doesn't see these keys in a file, so it can't replace that file without losing them.
    pub fn keeping_keys(self, hidden: Hidden) -> Self {
        Self { hidden, ..self }
    }
}

#[async_trait]
impl Tool for Edit {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn earlier(&self) -> &[ToolSpec] {
        &self.earlier
    }

    fn check(&self, arguments: &Value, place: &Workplace) -> Result<CallCheck, String> {
        let changes = changes(arguments)?.list;
        let paths: Vec<&str> = changes.iter().map(|change| &*change.path).collect();
        check("Edit", &paths, place, &self.limits)
    }

    async fn run(&self, arguments: Value, context: ToolContext) -> ToolOutcome {
        let cancel = context.cancel.clone();
        let (keeping, journal) = (self.keeping.clone(), self.journal.clone());
        let limits = self.limits.clone();
        blocking(&cancel, move |permit| {
            let changes = changes(&arguments)?;
            let (mut targets, mut about) = (Vec::<Target>::new(), Vec::new());
            for change in &changes.list {
                let target = find(&change.path, &context, &limits)?;
                let known = targets.iter().position(|it| it.path == target.path);
                about.push(known.unwrap_or(targets.len()));
                if known.is_none() {
                    targets.push(target);
                }
            }
            let edited = RefCell::new(Vec::new());
            // Nothing of it is saved, because the call says itself what was there before.
            let made = still_own(&keeping, &targets, &context, || {
                files::change_all(&targets, permit, &journal, |old| {
                    let (new, now) = make(&changes, &targets, &about, old)?;
                    edited.replace(now);
                    Ok((new, ()))
                })
            });
            let edited = edited.into_inner();
            Ok(match made {
                Ok(()) => {
                    let text = describe(&targets, &edited);
                    let text = text + &about_idle(&changes.idle) + &about_backspaces(&changes.list);
                    done(&targets, text, edited, &context)
                }
                Err(trouble) => failed(&targets, trouble, edited, &context),
            })
        })
        .await
        .unwrap_or_else(failure)
    }
}

#[async_trait]
impl Tool for Write {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn check(&self, arguments_: &Value, place: &Workplace) -> Result<CallCheck, String> {
        let WriteArguments { path, .. } = arguments(arguments_)?;
        let absolute = paths::absolute(&place.folder, &path);
        // Nobody looks at another computer before the user has agreed.
        let action = match paths::away_from(&place.folder, &absolute) {
            Some(_) => "Write",
            None if absolute.exists() => "Replace",
            None => "Create",
        };
        check(action, &[&path], place, &self.limits)
    }

    async fn run(&self, arguments_: Value, context: ToolContext) -> ToolOutcome {
        let cancel = context.cancel.clone();
        let (keeping, limits) = (self.keeping.clone(), self.limits.clone());
        let hidden = self.hidden.clone();
        blocking(&cancel, move |permit| {
            let WriteArguments { path, content } = arguments(&arguments_)?;
            let targets = [find(&path, &context, &limits)?];
            let Target { path, name } = &targets[0];
            let place = &context.place;
            let taken = in_place(place, &OwnSettings::default(), |it| takes_file(path, it));
            let kept = keeping.keep(Taking {
                session: place.session,
                call: context.execution,
                command: &format!("write {name}"),
                folder: &place.folder,
                taken,
                git: &|| std::process::Command::new("git"),
            });
            let count = |text: &[u8]| match text::count_lines(text) {
                1 => "1 line".to_owned(),
                lines => format!("{lines} lines"),
            };
            let make = |old: Option<Vec<u8>>| {
                let Some(old) = old else {
                    let new = content.clone().into_bytes();
                    let edited = Edited {
                        diff: Some(Diff::new(b"", &new)),
                        after: hash(&new),
                        ..Edited::default()
                    };
                    let text = format!("Created {name} with {}.", count(&new));
                    return Ok((Some(new), (text, edited)));
                };
                let before = Some(hash(&old));
                let encoding = Encoding::of(&old);
                let old = encoding.decode(old);
                if content.contains(INSTEAD) && old.as_ref().is_some_and(|old| hidden.is_in(old)) {
                    return Err(Trouble {
                        text: format!(
                            "{name} has a key of the user where `content` says \"{INSTEAD}\", and it would be \
                             lost. Change the other parts with `edit`."
                        ),
                        failed: vec![0],
                        ..Trouble::default()
                    });
                }
                let new = match &old {
                    Some(old) if !old.is_empty() => {
                        text::with_line_end(&content, text::line_end(old))
                    }
                    _ => content.clone(),
                };
                let new = new.into_bytes();
                if old.as_ref() == Some(&new) {
                    let edited = Edited {
                        after: before.clone().unwrap_or_default(),
                        before,
                        ..Edited::default()
                    };
                    return Ok((None, (format!("{name} already had this content."), edited)));
                }
                let after = count(&new);
                let size = match old.as_deref().map(count) {
                    Some(before) if before == after => format!("It still has {after}."),
                    Some(before) => format!("It had {before} and has {after} now."),
                    None => format!("It has {after} now."),
                };
                let diff = old.map(|old| Diff::new(&old, &new));
                let new = encoding.encode(new);
                let edited = Edited {
                    diff,
                    before,
                    after: hash(&new),
                    has_changed: true,
                    ..Edited::default()
                };
                Ok((Some(new), (format!("Replaced {name}. {size}"), edited)))
            };
            let made = still_own(&keeping, &targets, &context, || {
                files::change(path, name, permit, make)
            });
            let news = keeping.settle(kept);
            Ok(match made {
                Ok((text, edited)) => {
                    News::add_to(news, done(&targets, text, vec![edited], &context))
                }
                Err(trouble) => failed(&targets, trouble, Vec::new(), &context),
            })
        })
        .await
        .unwrap_or_else(failure)
    }
}

#[derive(Debug)]
struct Changes {
    list: Vec<Change>,
    /// The numbers of those that are left out, because they would do nothing. Small models have some of these in a long
    /// list, and that's no reason to refuse the others.
    idle: Vec<String>,
}

/// Until 0.8, a call was one change without a list around it. Sessions that have started with that still write it
/// like this, and they can.
fn changes(all: &Value) -> Result<Changes, String> {
    if all.get("changes").is_none() && all.get("path").is_some() {
        return arguments(all).map(|change| Changes {
            list: vec![change],
            idle: Vec::new(),
        });
    }
    let EditArguments { changes } = arguments(all)?;
    if changes.is_empty() {
        return Err("Invalid arguments: there's no change in `changes`.".into());
    }
    let is_alone = changes.len() == 1;
    let changes = changes.iter().enumerate().map(|(index, change)| {
        let number = index + 1;
        match Change::deserialize(change) {
            Ok(change) => Ok(Change { number, ..change }),
            Err(problem) if is_alone => Err(format!("Invalid arguments: {problem}.")),
            Err(problem) => Err(format!("Invalid arguments: change {number}: {problem}.")),
        }
    });
    let changes: Vec<Change> = changes.collect::<Result<_, _>>()?;
    // If that's all there is, it's a mistake.
    let is_worth_it = changes.iter().any(|change| !change.is_idle());
    let (mut list, mut idle) = (Vec::<Change>::new(), Vec::new());
    for change in changes {
        match is_worth_it && (change.is_idle() || list.iter().any(|it| it.covers(&change))) {
            true => idle.push(change.number.to_string()),
            false => list.push(change),
        }
    }
    Ok(Changes { list, idle })
}

impl Change {
    fn is_idle(&self) -> bool {
        is_same_text(&self.old_text, &self.new_text)
    }

    /// Whether nothing is left for the other one. If it was made as well, `name` could become `self.self.name`.
    fn covers(&self, other: &Self) -> bool {
        self.all
            && self.path == other.path
            && is_same_text(&self.old_text, &other.old_text)
            && is_same_text(&self.new_text, &other.new_text)
    }
}

fn is_same_text(one: &str, other: &str) -> bool {
    text::with_line_end(one, "\n") == text::with_line_end(other, "\n")
}

fn about_idle(idle: &[String]) -> String {
    match idle {
        [] => String::new(),
        [one] => format!("\nChange {one} was left out, because it would do nothing."),
        several => format!(
            "\nChanges {} were left out, because they would do nothing.",
            several.join(", ")
        ),
    }
}

/// Nobody can see one in a file. Mostly, a backslash was forgotten in `\b`, which stands for the end of a word in many
/// patterns and for this in JSON.
fn about_backspaces(changes: &[Change]) -> String {
    let has_new =
        |change: &&Change| change.new_text.contains('\u{8}') && !change.old_text.contains('\u{8}');
    let notes = changes.iter().filter(has_new).map(|change| {
        let number = change.number;
        format!(
            "\nChange {number} has put a backspace (U+0008) there. If that should be `\\b`, it needs two \
             backslashes in JSON."
        )
    });
    notes.collect()
}

/// `paths` can have the same file several times.
fn check(
    action: &str,
    paths: &[&str],
    place: &Workplace,
    limits: &Limits,
) -> Result<CallCheck, String> {
    let (mut names, mut reasons) = (Vec::<String>::new(), Vec::<String>::new());
    let own_settings = limits.own_settings.get();
    let temporary = limits.locks.temporary(place);
    let is_alone = paths.iter().all(|path| path == &paths[0]);
    for path in paths {
        let absolute = paths::absolute(&place.folder, path);
        // Nobody looks at a path on another computer before the user has agreed.
        let away = paths::away_from(&place.folder, &absolute);
        let (name, reason) = match &away {
            Some(computer) => {
                let reason = match own_settings.contain(&absolute) {
                    true => OWN.into(),
                    false => away_reason(computer, place.trusted),
                };
                let name = paths::short(&absolute, &place.folder).to_string();
                (name, Some(reason))
            }
            None => {
                let target = target(path, place)?;
                let reason = why_ask(&target, place, &own_settings, temporary.as_deref());
                (name(&target, place), reason)
            }
        };
        if names.contains(&name) {
            continue;
        }
        // Some of them are about all files, or name theirs.
        let is_about_one = away.is_some() || reason.as_deref() == Some(OWN);
        let reason = reason.map(|reason| match is_about_one && !is_alone {
            true => format!("{}: {reason}", quote(&name)),
            false => reason,
        });
        reasons.extend(reason.filter(|reason| !reasons.contains(reason)));
        names.push(name);
    }
    let title = match &*names {
        [one, _] => format!("{action} {one} and 1 more file"),
        [one, _, _, ..] => format!("{action} {one} and {} more files", names.len() - 1),
        _ => format!("{action} {}", names.concat()),
    };
    let why_ask = (!reasons.is_empty()).then(|| reasons.join("\n"));
    Ok(call_check(&title, false, why_ask.as_deref()))
}

/// Changes these files. Those that the agent has written itself just now are still its own after that.
fn still_own<T>(
    keeping: &Keeping,
    targets: &[Target],
    context: &ToolContext,
    change: impl FnOnce() -> T,
) -> T {
    let session = context.place.session;
    let own = targets
        .iter()
        .filter(|it| keeping.is_own(session, &it.path));
    let own: Vec<_> = own.collect();
    let begun = SystemTime::now();
    let changed = change();
    for target in own {
        keeping.has_written(session, target.path.clone(), begun);
    }
    changed
}

/// Why the user has to approve a change to a file. `target` is where the path really leads. `temporary` is from
/// [`Locks::temporary`](crate::Locks::temporary).
fn why_ask(
    target: &Path,
    place: &Workplace,
    own_settings: &OwnSettings,
    temporary: Option<&Path>,
) -> Option<String> {
    if own_settings.contain(target) {
        return Some(OWN.into());
    }
    if !place.trusted && temporary.is_none() {
        return Some(UNTRUSTED.into());
    }
    let may_change = match temporary {
        // Elsewhere, even a new file can do harm, such as one that runs at the next start.
        Some(temporary) => is_own(target, place, temporary),
        None => in_place(place, own_settings, |it| may_change(target, it)),
    };
    (!may_change).then(|| {
        let trust = match place.trusted {
            true => String::new(),
            false => format!("{UNTRUSTED} "),
        };
        let target = quote(&target.display().to_string());
        format!("{trust}{target} is outside the project.")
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

/// The paths that a call of `edit` or `write` names, each of them once. `None` for any other tool, or if nobody can
/// read the arguments.
pub fn paths_in(tool: &str, all: &Value) -> Option<Vec<String>> {
    let mut paths: Vec<String> = match tool {
        "edit" => changes(all)
            .ok()?
            .list
            .into_iter()
            .map(|it| it.path)
            .collect(),
        "write" => vec![arguments::<WriteArguments>(all).ok()?.path],
        _ => return None,
    };
    paths.sort();
    paths.dedup();
    Some(paths)
}

/// The file that such a path leads to. `None` if that's on another computer. Nobody looks there only for this.
pub fn file_at(path: &str, place: &Workplace) -> Option<PathBuf> {
    let absolute = paths::absolute(&place.folder, path);
    let is_away = paths::away_from(&place.folder, &absolute).is_some();
    target(path, place).ok().filter(|_| !is_away)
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

/// The same for a call that may run now.
fn find(path: &str, context: &ToolContext, limits: &Limits) -> Result<Target, String> {
    let place = &context.place;
    let absolute = paths::absolute(&place.folder, path);
    if context.approved.is_none() && paths::away_from(&place.folder, &absolute).is_some() {
        return Err(format!("{path}: {MOVED_AWAY}"));
    }
    let target = target(path, place)?;
    // Programs of strangers could have put a link there since it was checked.
    if place.locks && !place.trusted && context.approved.is_none() {
        let temporary = limits.locks.temporary(place);
        let own_settings = limits.own_settings.get();
        if why_ask(&target, place, &own_settings, temporary.as_deref()).is_some() {
            return Err(format!("{path}: {MOVED}"));
        }
    }
    let name = match is_unclear(path, place) {
        true => target.display().to_string(),
        false => name(&target, place),
    };
    Ok(Target { path: target, name })
}

/// What has become of a file.
#[derive(Default)]
struct Edited {
    /// Where it has something new, in the order in which it's worth reading.
    places: Vec<Places>,
    /// `None` if there's nothing to compare.
    diff: Option<Diff>,
    /// Of all bytes in it. Without the first one, the file is new.
    before: Option<String>,
    after: String,
    has_changed: bool,
}

/// How much text all differences of a call can have together. It's all saved with the session.
const ALL_DIFFS: usize = 1_000_000;

fn done(
    targets: &[Target],
    mut text: String,
    edited: Vec<Edited>,
    context: &ToolContext,
) -> ToolOutcome {
    for (target, edited) in targets.iter().zip(&edited) {
        if edited.has_changed && is_in_wsl(&target.path) {
            let which = if targets.len() == 1 {
                "It"
            } else {
                &*target.name
            };
            text.push_str(&format!(
                "\n{which} has the default permissions of Linux now, so a script has to be made \
                 executable again."
            ));
        }
    }
    let paths: Vec<PathBuf> = targets.iter().map(|target| target.path.clone()).collect();
    ToolOutcome {
        parts: vec![Part::Text(text)],
        details: details(targets.iter().zip(edited), &context.place),
        instructions: (context.instructions)(&paths),
        ..ToolOutcome::default()
    }
}

/// What clients get to know about files that have changed. If there's only one, it isn't in a list, as it was before
/// there could be more.
///
/// `diff` is all of it or `null`, for example because it's too long. `before` and `after` are hashes of all bytes in the
/// file, so clients can find out whether somebody has changed it since. Without `before`, there was none.
fn details<'a>(files: impl Iterator<Item = (&'a Target, Edited)>, place: &Workplace) -> Value {
    let mut size = 0;
    let mut all = Vec::new();
    for (target, edited) in files {
        let diff = edited.diff.as_ref();
        let lines = diff.and_then(|diff| diff.text.as_ref());
        size += lines.map_or(0, String::len);
        let mut file = json!({
            "path": target.path.to_string_lossy(),
            "name": name(&target.path, place),
            "is_new": edited.before.is_none(),
            "diff": lines.filter(|_| size <= ALL_DIFFS),
            "added": diff.map(|diff| diff.added),
            "removed": diff.map(|diff| diff.removed),
            "after": edited.after,
        });
        if let Some(before) = edited.before {
            file["before"] = before.into();
        }
        all.push(file);
    }
    match all.len() {
        1 => all.remove(0),
        _ => json!({ "files": all }),
    }
}

/// The same if nothing should have changed. `failed` has the files that are the reason, if it was about any. If there's
/// also something about files that have changed, they couldn't be put back.
fn failed(
    targets: &[Target],
    trouble: Trouble,
    edited: Vec<Edited>,
    context: &ToolContext,
) -> ToolOutcome {
    let path = |at: &usize| targets[*at].path.to_string_lossy();
    let failed: Vec<_> = trouble.failed.iter().map(path).collect();
    let left = targets.iter().zip(edited).enumerate();
    let left = left.filter(|(at, _)| trouble.changed.contains(at));
    let mut details = match trouble.changed.is_empty() {
        true => json!({}),
        false => details(left.map(|(_, file)| file), &context.place),
    };
    if !failed.is_empty() {
        details["failed"] = failed.into();
    }
    ToolOutcome {
        details,
        ..failure(trouble.text)
    }
}

fn hash(file: &[u8]) -> String {
    let hash = Sha256::digest(file);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

const WAS_THERE: &str =
    "`old_text` isn't in {file} any more, because a change before this one has changed it.";

/// Makes the changes in memory, one after the other. `about` says which file each of them is about.
///
/// If one doesn't fit, the others are tried all the same. So the model hears of everything at once, and doesn't have to
/// send all of them again for each one.
fn make(
    changes: &Changes,
    targets: &[Target],
    about: &[usize],
    old: Contents,
) -> Result<(Contents, Vec<Edited>), Trouble> {
    let all = changes.list.len() + changes.idle.len();
    let changes = &changes.list;
    let hashes: Vec<_> = old.iter().map(|old| old.as_deref().map(hash)).collect();
    let mut files: Vec<_> = old.into_iter().map(Open::new).collect();
    let mut problems = Vec::<(usize, String)>::new();
    let has =
        |text: &[u8], part: &str| memmem::find(&Plain::new(text).text, part.as_bytes()).is_some();
    for (index, (change, at)) in changes.iter().zip(about).enumerate() {
        let problem = match &mut files[*at] {
            Ok(file) => file.make(change).err(),
            // One of its changes has said it already.
            Err(problem) => std::mem::take(problem),
        };
        let Some(problem) = problem else { continue };
        let old_text = text::with_line_end(&change.old_text, "\n");
        let is_missing = files[*at]
            .as_ref()
            .is_ok_and(|file| !has(&file.new, &old_text));
        // Whether the changes before it have brought this text in, or have taken it away.
        let mut sources = (0..index).filter(|it| {
            let new_text = text::with_line_end(&changes[*it].new_text, "\n");
            about[*it] == *at && new_text.contains(&old_text)
        });
        let was_there = files[*at]
            .as_ref()
            .is_ok_and(|file| has(&file.old, &old_text))
            || sources.clone().next().is_some();
        let needed = sources.find(|it| problems.iter().any(|(earlier, _)| earlier == it));
        let problem = match needed {
            Some(needed) if is_missing => format!("It needs change {}.", changes[needed].number),
            None if is_missing && was_there => WAS_THERE.into(),
            _ => problem,
        };
        // What comes after the name can be text from the file.
        problems.push((index, problem.replacen("{file}", &targets[*at].name, 1)));
    }
    let is_wrong = |at: usize| problems.iter().any(|(index, _)| about[*index] == at);
    if let [(_, problem)] = &*problems
        && all == 1
    {
        return Err(Trouble {
            text: problem.clone(),
            failed: vec![0],
            ..Trouble::default()
        });
    }
    if !problems.is_empty() {
        let mut text = String::new();
        for (index, problem) in &problems {
            text.push_str(&format!("Change {}: {problem}\n", changes[*index].number));
        }
        // If a file isn't there, that's only said once, but it's about each change to it.
        let of_files = about.iter().filter(|at| files[**at].is_err()).count();
        let others = problems
            .iter()
            .filter(|(index, _)| files[about[*index]].is_ok());
        text.push_str("Nothing has changed, because ");
        text.push_str(&match of_files + others.count() {
            count if count == all => format!("none of the {all} changes fits."),
            1 => format!("1 of {all} changes doesn't fit."),
            count => format!("{count} of {all} changes don't fit."),
        });
        return Err(Trouble {
            text,
            failed: (0..targets.len()).filter(|at| is_wrong(*at)).collect(),
            ..Trouble::default()
        });
    }

    let mut edited = Vec::new();
    let mut new = Vec::new();
    for (file, before) in files.into_iter().zip(hashes) {
        let Ok(file) = file else { continue };
        let has_changed = file.new != file.old;
        let diff = Diff::new(&file.old, &file.new);
        let places = file.places();
        let content = file.encoding.encode(file.new);
        edited.push(Edited {
            places,
            diff: Some(diff),
            before,
            after: hash(&content),
            has_changed,
        });
        new.push(has_changed.then_some(content));
    }
    Ok((new, edited))
}

/// A file while it's being changed in memory.
struct Open {
    encoding: Encoding,
    old: Vec<u8>,
    new: Vec<u8>,
    /// Where each change has put something, and whether the space around that has become different.
    made: Vec<Made>,
}

struct Made {
    /// The first ones. Nobody needs to know where a name is that's in there a thousand times.
    ranges: Vec<Range<usize>>,
    count: usize,
    /// See [`Replaced::longer`].
    longer: Vec<String>,
    is_all: bool,
    has_other_start: bool,
    has_other_end: bool,
}

impl Open {
    /// The error is for the first change that's about it.
    fn new(old: Option<Vec<u8>>) -> Result<Self, Option<String>> {
        let old = old.ok_or_else(|| Some("{file}: it doesn't exist".to_owned()))?;
        let encoding = Encoding::of(&old);
        let old = encoding.decode(old);
        let old = old.ok_or_else(|| Some("{file}: this isn't text".to_owned()))?;
        Ok(Self {
            encoding,
            new: old.clone(),
            old,
            made: Vec::new(),
        })
    }

    fn make(&mut self, change: &Change) -> Result<(), String> {
        let Replaced {
            text: new,
            swaps,
            longer,
        } = replace(&self.new, change)?;
        for range in self.made.iter_mut().flat_map(|made| &mut made.ranges) {
            *range = moved(range.start, &swaps, false)..moved(range.end, &swaps, true);
        }
        let mut shift = 0;
        let ranges = swaps.iter().take(MOST_FOLLOWED).map(|swap| {
            let start = swap.start.wrapping_add_signed(shift);
            shift += swap.growth();
            start..start + swap.length
        });
        let ranges = ranges.collect();
        self.new = new;
        let start = |text: &str| text.len() - text.trim_start().len();
        let end = |text: &str| text.len() - text.trim_end().len();
        let (old, new) = (
            text::with_line_end(&change.old_text, "\n"),
            text::with_line_end(&change.new_text, "\n"),
        );
        self.made.push(Made {
            ranges,
            count: swaps.len(),
            longer,
            is_all: change.all,
            has_other_start: old[..start(&old)] != new[..start(&new)],
            has_other_end: old[old.len() - end(&old)..] != new[new.len() - end(&new)..],
        });
        Ok(())
    }

    fn places(&self) -> Vec<Places> {
        let lines = Lines::new(&self.new);
        let mut places = Vec::new();
        let mut shown = BTreeMap::new();
        for made in &self.made {
            if made.is_all {
                let numbers = made.ranges.iter().map(|it| lines.of(it.start) + 1);
                let mut numbers: Vec<_> = numbers.collect();
                numbers.dedup();
                let has_more = made.count > made.ranges.len();
                places.push(Places::All {
                    count: made.count,
                    lines: in_lines(&numbers, has_more),
                    longer: made.longer.clone(),
                });
            } else {
                made.ranges
                    .iter()
                    .for_each(|range| lines.around(range, made, &mut shown));
            }
        }
        places.extend(lines.pieces(&shown));
        places
    }
}

/// What a file has now, for the model. It knows what it has written, but not how that fits in.
enum Places {
    /// These lines, and the number of the first one.
    Lines(usize, String),
    /// How often something was replaced that can be in there more than once, in which lines, and which longer words
    /// still have it in them.
    All {
        count: usize,
        lines: String,
        longer: Vec<String>,
    },
}

/// How many lines are named if something is in a file several times, and how many words.
const MOST_LINES: usize = 10;
const MOST_WORDS: usize = 5;

/// How many of these places are followed while later changes move them.
const MOST_FOLLOWED: usize = 100;

/// How much of a file the model gets to see, and of each of its lines.
const MOST_SHOWN: usize = 4_000;
const LONGEST_SHOWN: usize = 200;

fn in_lines(lines: &[usize], has_more: bool) -> String {
    let names = lines.iter().take(MOST_LINES).map(usize::to_string);
    let names: Vec<_> = names.collect();
    let more = if has_more || lines.len() > MOST_LINES {
        " and more"
    } else {
        ""
    };
    let word = if lines.len() == 1 { "line" } else { "lines" };
    format!("{word} {}{more}", names.join(", "))
}

/// The model decides whether these should change, too. It may not have known about them.
fn left(longer: &[String]) -> String {
    match longer.is_empty() {
        true => String::new(),
        false => format!(". It's still a part of {}", in_words(longer)),
    }
}

fn in_words(longer: &[String]) -> String {
    let more = if longer.len() > MOST_WORDS {
        " and more"
    } else {
        ""
    };
    format!(
        "{}{more}",
        longer[..longer.len().min(MOST_WORDS)].join(", ")
    )
}

/// Says what has happened, and shows each place where a new text begins or ends.
fn describe(targets: &[Target], edited: &[Edited]) -> String {
    let mut files = targets.iter().zip(edited);
    if let ([target], [Edited { places, .. }]) = (targets, edited)
        && let [place] = &**places
    {
        let name = &target.name;
        return match place {
            Places::Lines(line, text) => format!("Edited {name} at line {line}:\n{text}"),
            Places::All {
                count,
                lines,
                longer,
            } => {
                let places = if *count == 1 { "place" } else { "places" };
                format!(
                    "Edited {name} at {count} {places}, in {lines}{}.",
                    left(longer)
                )
            }
        };
    }
    let names: Vec<&str> = files.clone().map(|(target, _)| &*target.name).collect();
    let mut text = format!("Edited {}.", names.join(", "));
    let mut left_out = 0;
    for (target, Edited { places, .. }) in &mut files {
        let mut name = match targets.len() {
            1 => String::new(),
            _ => format!("{}, ", target.name),
        };
        for place in places {
            let piece = match place {
                Places::Lines(line, lines) => format!("\n[{name}line {line}]\n{lines}"),
                Places::All {
                    count,
                    lines,
                    longer,
                } => {
                    let times = match count {
                        1 => "once".to_owned(),
                        count => format!("{count} times"),
                    };
                    format!("\n[{name}{times}, in {lines}{}]", left(longer))
                }
            };
            if text.len() + piece.len() > MOST_SHOWN {
                left_out += 1;
                continue;
            }
            text.push_str(&piece);
            name.clear();
        }
    }
    if left_out > 0 {
        text.push_str(&format!("\n[{left_out} more places]"));
    }
    text
}

struct Lines<'a> {
    text: &'a [u8],
    ends: Vec<usize>,
}

impl<'a> Lines<'a> {
    fn new(text: &'a [u8]) -> Self {
        Self {
            text,
            ends: memchr_iter(b'\n', text).collect(),
        }
    }

    /// The number of the line that something is in. The first one is 0.
    fn of(&self, at: usize) -> usize {
        self.ends.partition_point(|end| *end < at)
    }

    fn count(&self) -> usize {
        text::count_lines(self.text)
    }

    /// Without its end.
    fn range(&self, line: usize) -> Range<usize> {
        let start = line
            .checked_sub(1)
            .map_or(0, |before| self.ends[before] + 1);
        let end = self.ends.get(line).copied().unwrap_or(self.text.len());
        let has_return = end > start && self.text[end - 1] == b'\r';
        start..end - usize::from(has_return)
    }

    /// Adds the first and the last line of something new, and which place in them matters. If the space around it is
    /// different from before, the lines next to it come along, because that's where a wrong indentation or a missing
    /// line end shows.
    fn around(&self, new: &Range<usize>, made: &Made, shown: &mut BTreeMap<usize, usize>) {
        let first = self.of(new.start);
        let is_open = new.end > new.start && self.text[new.end - 1] == b'\n';
        // What follows is in the next line then.
        let last = self.of(new.end) - usize::from(is_open);
        shown.entry(first).or_insert(new.start);
        shown.entry(last).or_insert(new.end);
        if made.has_other_start && self.range(first).start == new.start && first > 0 {
            shown.entry(first - 1).or_insert(0);
        }
        if made.has_other_end && (is_open || self.range(last).end == new.end) {
            shown.entry(last + 1).or_insert(0);
        }
    }

    fn pieces(&self, shown: &BTreeMap<usize, usize>) -> Vec<Places> {
        let mut pieces: Vec<(usize, Vec<String>)> = Vec::new();
        let mut next = None;
        let count = self.count();
        for (line, at) in shown.iter().filter(|(line, _)| **line < count) {
            let text = self.shown(*line, *at);
            // A single line that's missing costs less than saying where the next one is.
            match (next.map(|next| line - next), pieces.last_mut()) {
                (Some(0), Some((_, lines))) => lines.push(text),
                (Some(1), Some((_, lines))) => lines.extend([self.shown(line - 1, 0), text]),
                _ => pieces.push((line + 1, vec![text])),
            }
            next = Some(line + 1);
        }
        let pieces = pieces.into_iter();
        pieces
            .map(|(line, lines)| Places::Lines(line, lines.join("\n")))
            .collect()
    }

    /// If it's too long, it's the part of it with this place.
    fn shown(&self, line: usize, at: usize) -> String {
        let whole = self.range(line);
        let line = String::from_utf8_lossy(&self.text[whole.clone()]);
        if line.len() <= LONGEST_SHOWN {
            return line.into_owned();
        }
        // If something in it isn't UTF-8, this is a bit off.
        let start = at.saturating_sub(whole.start + LONGEST_SHOWN / 2);
        let start = line.floor_char_boundary(start.min(line.len() - LONGEST_SHOWN));
        let end = line.ceil_char_boundary(start + LONGEST_SHOWN);
        let before = if start > 0 { "…" } else { "" };
        let after = if end < line.len() { "…" } else { "" };
        format!("{before}{}{after}", &line[start..end])
    }
}

/// A part of a text that has become something else.
#[derive(Debug)]
struct Swap {
    /// Where it was.
    start: usize,
    end: usize,
    /// How long it is now.
    length: usize,
}

impl Swap {
    fn growth(&self) -> isize {
        self.length.cast_signed() - (self.end - self.start).cast_signed()
    }
}

/// Where something is after these. If it was in the middle of one, that's its start or its end.
fn moved(at: usize, swaps: &[Swap], is_end: bool) -> usize {
    let mut shift = 0;
    for swap in swaps.iter().take_while(|swap| swap.start < at) {
        if swap.end > at {
            let start = swap.start.wrapping_add_signed(shift);
            return start + if is_end { swap.length } else { 0 };
        }
        shift += swap.growth();
    }
    at.wrapping_add_signed(shift)
}

#[derive(Debug)]
struct Replaced {
    text: Vec<u8>,
    swaps: Vec<Swap>,
    /// The first words that have the old text in them, if only whole ones count.
    longer: Vec<String>,
}

/// An error is for the model. `{file}` in it stands for the name of the file.
fn replace(text: &[u8], change: &Change) -> Result<Replaced, String> {
    let new = &change.new_text;
    let old = text::with_line_end(&change.old_text, "\n");
    if old.is_empty() {
        return Err("`old_text` is empty. To create a file, use `write`.".into());
    }
    if change.is_idle() {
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
    let (mut places, mut longer) = (Vec::new(), Vec::new());
    let finder = memmem::Finder::new(&old);
    let mut from = 0;
    while let Some(at) = finder.find(&plain.text[from..]) {
        let at = from + at;
        // If only one is wanted, overlapping places count, too.
        from = at + if change.all { old.len() } else { 1 };
        if change.all
            && let Some(word) = longer_word(&plain.text, at, &old)
        {
            if longer.len() <= MOST_WORDS && !longer.contains(&word) {
                longer.push(word);
            }
            continue;
        }
        places.push(at);
        if places.len() > 20 && !change.all {
            break;
        }
    }
    let line_of = |at: &usize| memchr_iter(b'\n', &plain.text[..*at]).count() + 1;
    if places.is_empty() && !longer.is_empty() {
        return Err(format!(
            "`old_text` is in {{file}} only as a part of longer words: {}. With `all`, only whole ones \
             count.",
            in_words(&longer)
        ));
    }
    if places.is_empty() {
        return Err(explain_no_match(&plain.text, &old));
    }
    if places.len() > 1 && !change.all {
        let lines: Vec<usize> = places.iter().map(line_of).collect();
        return Err(format!(
            "`old_text` is in {{file}} more than once, at {}. Add some of the text around it, or \
             set `all` to replace each of them.",
            in_lines(&lines, false)
        ));
    }

    let usual = LazyCell::new(|| text::line_end(text));
    let mut result = Vec::with_capacity(text.len());
    let mut swaps = Vec::with_capacity(places.len());
    let mut from = 0;
    for place in places {
        let start = plain.original(place);
        let end = plain.original(place + old.len());
        // Like the lines that are replaced. If it's less than a line, like the rest of the file.
        let line_end = match memchr(b'\n', &text[start..end]) {
            Some(at) => text::line_end(&text[start..=start + at]),
            None => *usual,
        };
        let new = text::with_line_end(new, line_end);
        result.extend_from_slice(&text[from..start]);
        result.extend_from_slice(new.as_bytes());
        swaps.push(Swap {
            start,
            end,
            length: new.len(),
        });
        from = end;
    }
    result.extend_from_slice(&text[from..]);
    Ok(Replaced {
        text: result,
        swaps,
        longer,
    })
}

/// The word around something that was found at this place, such as `OrderedDict` for `Dict`. `None` if it's a word of
/// its own.
fn longer_word(text: &[u8], at: usize, found: &str) -> Option<String> {
    /// A name isn't longer.
    const LONGEST: usize = 100;

    // Others have no spaces between words, for example Japanese and Thai.
    let is_in_word = |char: char| {
        let has_spaces = matches!(char, ..'\u{e00}' | '\u{1e00}'..'\u{2000}');
        char == '_' || char.is_alphanumeric() && has_spaces
    };
    // A letter has up to four bytes. If it isn't UTF-8, nobody knows what it is.
    let letter = |bytes: Option<&[u8]>| str::from_utf8(bytes?).ok()?.chars().next();
    let (mut start, mut end) = (at, at + found.len());
    while found.starts_with(is_in_word) && at - start < LONGEST {
        let before = |size| letter(text.get(start.checked_sub(size)?..start));
        let Some(letter) = (1..=4).find_map(before).filter(|it| is_in_word(*it)) else {
            break;
        };
        start -= letter.len_utf8();
    }
    while found.ends_with(is_in_word) && end - at - found.len() < LONGEST {
        let after = |size| letter(text.get(end..end + size));
        let Some(letter) = (1..=4).find_map(after).filter(|it| is_in_word(*it)) else {
            break;
        };
        end += letter.len_utf8();
    }
    (end - start > found.len()).then(|| {
        let word = String::from_utf8_lossy(&text[start..end]);
        let shown = word.lines().next().unwrap_or_default();
        let shown = &shown[..shown.floor_char_boundary(LONGEST)];
        match shown == word {
            true => word.into_owned(),
            false => format!("{shown}…"),
        }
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
    if old.contains(INSTEAD) && !text.contains(INSTEAD) {
        return format!(
            "`old_text` isn't in {{file}}. Where it says \"{INSTEAD}\", the file has a key of the user. \
             Leave that part out."
        );
    }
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

    fn one(old: &str, new: &str) -> Change {
        Change {
            path: String::new(),
            old_text: old.into(),
            new_text: new.into(),
            all: false,
            number: 1,
        }
    }

    fn edit(text: &str, old: &str, new: &str) -> Result<String, String> {
        let replaced = replace(text.as_bytes(), &one(old, new))?;
        Ok(String::from_utf8(replaced.text).unwrap())
    }

    fn every(text: &str, old: &str, new: &str) -> Result<String, String> {
        let change = Change {
            all: true,
            ..one(old, new)
        };
        let replaced = replace(text.as_bytes(), &change)?;
        Ok(String::from_utf8(replaced.text).unwrap())
    }

    fn tool() -> Edit {
        Edit::new(Arc::default(), Arc::default(), Arc::default())
    }

    /// Writes these files, makes the changes, and returns the answer and what's in the files then. Each change has a
    /// file, an old and a new text. With a `*` in front of the file, it's about all places.
    async fn answer(
        files: &[(&str, &str)],
        changes: &[(&str, &str, &str)],
    ) -> (String, Vec<String>) {
        let mut session = Session::new();
        for (name, text) in files {
            fs::write(session.folder().join(name), text).unwrap();
        }
        let changes = changes.iter().map(|(name, old, new)| {
            let mut change = json!({
                "path": name.trim_start_matches('*'),
                "old_text": old,
                "new_text": new,
            });
            if name.starts_with('*') {
                change["all"] = true.into();
            }
            change
        });
        let arguments = json!({ "changes": changes.collect::<Vec<_>>() });
        let outcome = session.call(&tool(), arguments).await;
        let read =
            |(name, _): &(&str, &str)| fs::read_to_string(session.folder().join(name)).unwrap();
        (text(&outcome), files.iter().map(read).collect())
    }

    #[test]
    fn text_is_replaced_where_it_matches_once() {
        assert_eq!(edit("a b c", "b", "x").unwrap(), "a x c");
        assert_eq!(edit("a\nb\nc", "b\n", "").unwrap(), "a\nc");
        assert_eq!(edit("ä 日本 😀", "日本", "ü").unwrap(), "ä ü 😀");
        assert_eq!(every("....-..", "..", "b").unwrap(), "bb-b");
        let two = every("a\r\nb a\n", "a\n", "a\nx\n").unwrap();
        assert_eq!(two, "a\r\nx\r\nb a\nx\n");

        for (text, old, new, expected) in [
            ("a b a", "a", "x", "more than once, at lines 1, 1. Add"),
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

    /// Whoever wants a new name for something means this name.
    #[test]
    fn only_whole_words_are_replaced_everywhere() {
        for (text, old, new, expected) in [
            (
                "Dict, OrderedDict, Dict[str]",
                "Dict",
                "dict",
                "dict, OrderedDict, dict[str]",
            ),
            (
                "run(rerun(run_all, run))",
                "run",
                "go",
                "go(rerun(run_all, go))",
            ),
            ("foo(barfoo(foo(1)))", "foo(", "x(", "x(barfoo(x(1)))"),
            ("$a.b-a1 äa aä a", "a", "x", "$x.b-a1 äa aä x"),
            // These have no spaces between words.
            ("日本語", "日本", "x", "x語"),
        ] {
            assert_eq!(every(text, old, new).unwrap(), expected);
        }
        let long = format!("{}run", "ä".repeat(99));
        let start = format!("{}…", "ä".repeat(50));
        for (text, old, expected) in [
            ("a\nrerun\nruns rerun\n", "run", "rerun, runs"),
            ("a1 a2 a3 a4 a5 a6", "a", "a1, a2, a3, a4, a5 and more"),
            ("x1\n2", "1\n2", "x1…"),
            (&long, "run", &start),
        ] {
            let expected = format!(
                "`old_text` is in {{file}} only as a part of longer words: {expected}. With `all`, only \
                 whole ones count."
            );
            assert_eq!(every(text, old, "go").unwrap_err(), expected);
        }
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
        let edited = replace(old, &one("= 1", "= 2")).unwrap();
        assert_eq!(edited.text, b"gr\xfcn = 2\r\n");
        let problem = replace(old, &one("= 1", "= ü")).unwrap_err();
        assert!(problem.contains("isn't UTF-8"));
    }

    /// A wrong indentation, a missing line end or a brace too many show where the new text meets the rest.
    #[tokio::test]
    async fn the_answer_shows_the_seams() {
        let file =
            "fn a() {\n    let x = 1;\n}\n\nfn b() {\n    one();\n    two();\n    three();\n}\n";
        for (old, new, expected) in [
            ("x = 1", "x = 2", "at line 2:\n    let x = 2;"),
            (
                "    let x = 1;\n",
                "    let x = 2;\n",
                "at line 2:\n    let x = 2;",
            ),
            // Something is different around these.
            (
                "    let x = 1;\n",
                "let x = 2;\n",
                "at line 1:\nfn a() {\nlet x = 2;",
            ),
            ("let x = 1;\n", "let x = 2;", "at line 2:\n    let x = 2;}"),
            ("let x = 1;", "let x = 2;\n", "at line 2:\n    let x = 2;\n"),
            ("    let x = 1;\n", "", "at line 1:\nfn a() {\n}"),
            ("}\n\nfn b", "}\n\nfn c", "at line 3:\n}\n\nfn c() {"),
            // The model knows what's in the middle.
            (
                "    one();\n    two();\n    three();\n",
                "    1();\n    2();\n    3();\n    4();\n",
                ".\n[line 6]\n    1();\n[line 9]\n    4();",
            ),
            (
                "}\n\nfn b() {\n    one();\n    two();\n    three();\n}\n",
                "}\n",
                "at line 3:\n}",
            ),
        ] {
            let (answer, _) = answer(&[("a", file)], &[("a", old, new)]).await;
            let expected = match expected.starts_with('.') {
                true => format!("Edited a{expected}"),
                false => format!("Edited a {expected}"),
            };
            assert_eq!(answer, expected, "{old:?} -> {new:?}");
        }
        let long = format!("{}old{}\n", "ü".repeat(500), "ä".repeat(500));
        let (answer, _) = answer(&[("a", &long)], &[("a", "old", "new")]).await;
        assert!(
            answer.starts_with("Edited a at line 1:\n…ü") && answer.ends_with("ä…"),
            "{answer}"
        );
        assert!(answer.contains("ünewä") && answer.len() < 300, "{answer}");
    }

    #[tokio::test]
    async fn one_call_can_have_many_changes() {
        let (a, b) = ("one\ntwo\nthree\nfour\nfive\n", "one two one\nthree\none\n");
        // A later one sees what an earlier one has done, and moves it.
        let changes = [
            ("a", "five", "5"),
            ("a", "two\n", "2\n2a\n2b\n2c\n"),
            ("b", "three", "3"),
            ("a", "2b\n", "2b!\n"),
            ("*b", "one", "1"),
        ];
        let (text, files) = answer(&[("a", a), ("b", b)], &changes).await;
        assert_eq!(
            files,
            ["one\n2\n2a\n2b!\n2c\nthree\nfour\n5\n", "1 two 1\n3\n1\n"]
        );
        let expected = "Edited a, b.\n[a, line 2]\n2\n2a\n2b!\n2c\n[line 8]\n5\n\
                        [b, 3 times, in lines 1, 3]\n[line 2]\n3";
        assert_eq!(text, expected);

        let many = "x\n".repeat(30);
        let (text, files) = answer(&[("a", &many)], &[("*a", "x", "y")]).await;
        assert_eq!(files, ["y\n".repeat(30)]);
        let lines = "lines 1, 2, 3, 4, 5, 6, 7, 8, 9, 10 and more";
        assert_eq!(text, format!("Edited a at 30 places, in {lines}."));
        let words = [("a", "run rerun\nrun\nruns\n")];
        let (text, _) = answer(&words, &[("*a", "run", "go")]).await;
        let expected = "Edited a at 2 places, in lines 1, 2. It's still a part of rerun, runs.";
        assert_eq!(text, expected);
        let (text, _) = answer(&[("a", "x\n")], &[("*a", "x", "y")]).await;
        assert_eq!(text, "Edited a at 1 place, in line 1.");
        // With a later change that moves all of them.
        let changes = [("*a", "x", "y"), ("a", "start\n", "")];
        let (text, _) = answer(
            &[("a", &format!("start\n{}", "x ".repeat(200_000)))],
            &changes,
        )
        .await;
        assert!(
            text.starts_with("Edited a.\n[200000 times, in line 1 and more]\n[line 1]\ny y y"),
            "{text}"
        );
        // Whoever changes a lot reads it anyway.
        let numbers: String = (0..999)
            .map(|number| format!("{number:03}\n\n\n\n"))
            .collect();
        let changes: Vec<_> = (0..999).map(|number| format!("{number:03}")).collect();
        let changes: Vec<_> = changes.iter().map(|it| ("a", &**it, "x")).collect();
        let (text, _) = answer(&[("a", &numbers)], &changes).await;
        assert!(
            text.len() < 2 * MOST_SHOWN && text.ends_with(" more places]"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn all_changes_of_a_call_are_made_or_none() {
        let files = [("a", "one\ntwo\nthree\n"), ("b", "one\none\n")];
        let changes = [
            ("a", "one", "1"),
            ("a", "2", "deux"),
            ("a", "three", "3\nfour"),
            ("b", "one", "1"),
            ("a", "deux", "zwei"),
            ("c", "one", "1"),
            ("c", "two", "2"),
        ];
        let (text, after) = answer(&files, &changes).await;
        assert_eq!(after, files.map(|(_, text)| text));
        let expected = "Change 2: `old_text` isn't in a. Read the file again before you retry.\n\
                        Change 4: `old_text` is in b more than once, at lines 1, 2. Add some of the text \
                        around it, or set `all` to replace each of them.\n\
                        Change 5: It needs change 2.\n\
                        Change 6: c: it doesn't exist\n\
                        Nothing has changed, because 5 of 7 changes don't fit.";
        assert_eq!(text, expected);
        let (text, _) = answer(&files, &[("a", "1", "2"), ("a", "3", "4")]).await;
        assert!(text.ends_with("\nNothing has changed, because none of the 2 changes fits."));

        // One that does nothing only counts if it's alone. The numbers stay as the model knows them.
        let idle = [
            ("b", "x", "x"),
            ("a", "one", "1"),
            ("a", "y", "y"),
            ("a", "one\n", ""),
        ];
        let (text, after) = answer(&files, &idle[..3]).await;
        assert_eq!(after, ["1\ntwo\nthree\n", files[1].1]);
        let expected =
            "Edited a at line 1:\n1\nChanges 1, 3 were left out, because they would do nothing.";
        assert_eq!(text, expected);
        let (text, _) = answer(&files, &idle[..2]).await;
        assert!(text.ends_with("\nChange 1 was left out, because it would do nothing."));
        let (text, _) = answer(&files, &idle).await;
        let expected = "Change 4: `old_text` isn't in a any more, because a change before this one has \
                        changed it.\nNothing has changed, because 1 of 4 changes doesn't fit.";
        assert_eq!(text, expected);
        let (text, _) = answer(&files, &[idle[0], idle[2]]).await;
        assert!(text.starts_with("Change 1: `old_text` and `new_text` are the same.\nChange 2: "));

        // The same once more, when it has already happened everywhere. It would be `s.s.x` then.
        let again = [
            ("*a", "x", "s.x"),
            ("*a", "x", "s.x"),
            ("a", "x", "s.x"),
            ("a", "y", "z"),
        ];
        let (text, after) = answer(&[("a", "x y x")], &again).await;
        assert_eq!(after, ["s.x z s.x"]);
        assert!(text.ends_with("\nChanges 2, 3 were left out, because they would do nothing."));
        let (text, after) =
            answer(&files, &[("a", "one", r"\bone\b"), ("a", "two", "\u{8}2")]).await;
        assert_eq!(after[0], "\\bone\\b\n\u{8}2\nthree\n");
        let note = "\nChange 2 has put a backspace (U+0008) there. If that should be `\\b`, it needs two \
                    backslashes in JSON.";
        assert!(text.ends_with(note), "{text}");
        // This was only there between two changes.
        let changes = [
            ("a", "one", "uno due"),
            ("a", "due", "2"),
            ("a", "uno due", "3"),
        ];
        let (text, _) = answer(&files, &changes).await;
        assert!(
            text.starts_with("Change 3: `old_text` isn't in a any more, because"),
            "{text}"
        );
    }

    #[test]
    fn wrong_arguments_say_which_change_it_is() {
        let right = json!({ "path": "a", "old_text": "b", "new_text": "c" });
        for (arguments, expected) in [
            (json!({}), "missing field `changes`"),
            (json!({ "changes": [] }), "there's no change in `changes`"),
            (
                json!({ "changes": [{ "path": "a" }] }),
                "arguments: missing field `old_text`",
            ),
            (
                json!({ "changes": [right, { "path": "a", "old_text": "b" }] }),
                "arguments: change 2: missing field `new_text`",
            ),
            (
                json!({ "path": "a", "old_text": "b" }),
                "missing field `new_text`",
            ),
            (
                json!({ "path": "a", "changes": [right] }),
                "unknown field `path`",
            ),
        ] {
            let problem = changes(&arguments).unwrap_err();
            assert!(problem.contains(expected), "{problem}");
        }
    }

    /// Sessions from before 0.9 have saved this, and go on with it. If only one word of it was different, all of them
    /// would have to start a fresh stretch.
    #[test]
    fn earlier_sessions_keep_their_edit() {
        let saved = json!({
            "name": "edit",
            "description": "Replaces text in a file. `old_text` must match exactly one place, including \
                            indentation, so give it as much context as that takes. Line ends don't matter.",
            "parameters": {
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
            },
        });
        assert_eq!(json!(tool().earlier()), json!([saved]));
    }

    #[tokio::test]
    async fn edit_keeps_everything_else() {
        let mut session = Session::new();
        let tool = tool();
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
            assert_eq!(text(&outcome), "Edited a.txt at line 2:\n2\nü");
            assert_eq!(fs::read(&file).unwrap(), after);
            let details = json!({
                "path": file,
                "name": "a.txt",
                "is_new": false,
                "diff": "@@ -1,2 +1,3 @@\n one\n-two\n+2\n+ü\n",
                "added": 2,
                "removed": 1,
                "before": hash(before),
                "after": hash(after),
            });
            assert_eq!(outcome.details, details);
        }

        let arguments = json!({ "path": "nope", "old_text": "a", "new_text": "b" });
        let outcome = session.call(&tool, arguments).await;
        assert!(outcome.is_error);
        assert_eq!(text(&outcome), "nope: it doesn't exist");
        assert_eq!(
            outcome.details,
            json!({ "failed": [session.folder().join("nope")] })
        );
    }

    #[tokio::test]
    async fn clients_hear_about_each_file() {
        let mut session = Session::new();
        session.instructions = Arc::new(at);
        let files = ["a", "b"].map(|name| session.folder().join(name));
        for file in &files {
            fs::write(file, "one\n").unwrap();
        }
        let change =
            |path: &str, new: &str| json!({ "path": path, "old_text": "one", "new_text": new });
        let changes = json!({ "changes": [change("b", "2"), change("a", "three\n")] });
        let outcome = session.call(&tool(), changes).await;
        let about = |file: &PathBuf, name: &str, diff: &str, added: usize, new: &str| {
            json!({
                "path": file,
                "name": name,
                "is_new": false,
                "diff": diff,
                "added": added,
                "removed": 1,
                "before": hash(b"one\n"),
                "after": hash(new.as_bytes()),
            })
        };
        let expected = json!({ "files": [
            about(&files[1], "b", "@@ -1 +1 @@\n-one\n+2\n", 1, "2\n"),
            about(&files[0], "a", "@@ -1 +1,2 @@\n-one\n+three\n+\n", 2, "three\n\n"),
        ] });
        assert_eq!(outcome.details, expected);
        assert_eq!(
            outcome.instructions,
            at(&[files[1].clone(), files[0].clone()])
        );

        let changes = json!({ "changes": [change("b", "3"), change("a", "4")] });
        let outcome = session.call(&tool(), changes).await;
        assert!(outcome.is_error && outcome.instructions.is_empty());
        assert_eq!(outcome.details, json!({ "failed": [files[1], files[0]] }));
    }

    #[tokio::test]
    async fn instructions_come_with_the_file() {
        let mut session = Session::new();
        session.instructions = Arc::new(at);
        let file = [session.folder().join("a.txt")];
        let (write, edit) = (Write::new(Arc::default(), Arc::default()), tool());
        let edits = json!({ "path": "a.txt", "old_text": "one", "new_text": "two" });
        let tools: [(&dyn Tool, Value); 3] = [
            (&write, json!({ "path": "a.txt", "content": "one" })),
            (&edit, edits.clone()),
            (
                &Read::new(Arc::default(), Arc::default()),
                json!({ "path": "a.txt" }),
            ),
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

    /// An agent only sees what stands for a key, and some write back whatever they have seen.
    #[tokio::test]
    async fn nobody_replaces_a_key_with_what_stands_for_it() {
        let key = "sk-ant-api03-q7Zr_0mXw4TbN9cLhV2sYdKe8uJfGa1PoRi5-EnBtQxWzCk3MvHy6DlUg";
        let hidden = Hidden::default();
        hidden.add(key);
        let mut session = Session::new();
        let file = session.folder().join(".env");
        let old = format!("KEY={key}\r\nPORT=1\r\n");
        fs::write(&file, &old).unwrap();
        let write = Write::new(Arc::default(), Arc::default()).keeping_keys(hidden);
        let seen = format!("KEY={INSTEAD}\nPORT=2\n");
        let arguments = json!({ "path": ".env", "content": seen });
        let outcome = session.call(&write, arguments.clone()).await;
        let expected = format!(
            ".env has a key of the user where `content` says \"{INSTEAD}\", and it would be lost. \
             Change the other parts with `edit`."
        );
        assert_eq!(text(&outcome), expected);
        assert!(outcome.is_error);
        let change =
            |old: &str, new: &str| json!({ "path": ".env", "old_text": old, "new_text": new });
        let outcome = session
            .call(&tool(), change(&format!("{INSTEAD}\nPORT=1"), ""))
            .await;
        let expected = format!(
            "`old_text` isn't in .env. Where it says \"{INSTEAD}\", the file has a key of the user. \
             Leave that part out."
        );
        assert_eq!(text(&outcome), expected);
        assert_eq!(fs::read_to_string(&file).unwrap(), old);
        let outcome = session.call(&tool(), change("PORT=1", "PORT=2")).await;
        assert!(!outcome.is_error, "{}", text(&outcome));
        // Where there's no key, this is a text like any other.
        fs::write(&file, "KEY=\n").unwrap();
        let outcome = session.call(&write, arguments).await;
        assert!(!outcome.is_error, "{}", text(&outcome));
    }

    #[tokio::test]
    async fn a_link_stays_a_link() {
        let mut session = Session::new();
        let real = session.folder().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("a"), "one").unwrap();
        link_folder(&real, &session.folder().join("link"));
        // It's the same file, whatever it's called.
        let change = |path: &str, old: &str, new: &str| json!({ "path": path, "old_text": old, "new_text": new });
        let changes = [change("link/a", "one", "1"), change("real/a", "1", "two")];
        let outcome = session.call(&tool(), json!({ "changes": changes })).await;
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
        let limits = Arc::new(Limits {
            own_settings: CurrentSettings::new(vec![settings.join("trust.json")]).into(),
            ..Limits::default()
        });
        let edit = Edit::new(limits.clone(), Arc::default(), Arc::default());
        let write = Write::new(limits, Arc::default());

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

        // The title and the reasons are about all files, and each of them says which one it's about.
        let check = |paths: &[&str], place: &Workplace| {
            let change = |path| json!({ "path": path, "old_text": "a", "new_text": "b" });
            let changes: Vec<_> = paths.iter().map(change).collect();
            let check = edit.check(&json!({ "changes": changes }), place).unwrap();
            (check.title, check.needs_approval)
        };
        let two = ("Edit b and 1 more file".into(), None);
        assert_eq!(check(&["b", "a", "b"], &place), two);
        let (title, reason) = check(&["b", "settings/trust.json", "a"], &place);
        assert_eq!(title, "Edit b and 2 more files");
        let trust = Path::new("settings").join("trust.json");
        assert_eq!(reason.unwrap(), format!("`{}`: {OWN}", trust.display()));

        place.trusted = false;
        for path in safe {
            let reason = ask(path, &place).unwrap();
            assert!(reason.contains("isn't trusted"), "{path}: {reason}");
        }
        assert!(own(&place).contains("Sepulkit's own"));
        assert_eq!(check(&["a", "b"], &place).1.unwrap(), UNTRUSTED);
    }

    /// Windows would sign in there before the user has agreed.
    #[cfg(windows)]
    #[tokio::test]
    async fn nobody_looks_at_another_computer_first() {
        let session = Session::new();
        let path = r"\\sepulkit.invalid\share\a";
        let edit = tool();
        let write = Write::new(Arc::default(), Arc::default());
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
