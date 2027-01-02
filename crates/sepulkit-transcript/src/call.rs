//! What a tool call is about: one line when it's closed, and everything when it's open.

use std::{borrow::Cow, ops::Range, sync::Arc};

use ahp_types::state::{
    ContentRef, ToolCallCancellationReason, ToolCallState, ToolInput, ToolResultContent,
};
use jiff::Timestamp;
use sepulkit_highlight::{Kind, Language, Span};
use sepulkit_link::{
    extension::{self, CallEnding, CallExtra, ShownPicture, ThrownAway},
    extensions::PrivilegeKind,
};
use sepulkit_text::tricks;
use serde_json::{Map, Value};

use crate::{
    code,
    contents::{Content, Contents, Read},
    diff::{self, Maker},
    document::{self, Line},
    drawings::Subject,
    gallery::{self, Gallery, Image, Source},
    link::Target,
    recording::Recording,
    rich::Rich,
    safe, sentence,
    undo::Offer,
    words,
};

pub(crate) mod files;
mod input;
mod privileges;

use files::File;
use input::{Arguments, Edit};
use privileges::Privileges;

/// An output with more lines than this is folded.
const LONG: usize = 60;

/// What's left of a folded one, at its start and at its end. The end usually says more.
const START: usize = 12;
const END: usize = 36;

/// How much the line of a call says about a problem, in characters.
const LONGEST_PROBLEM: usize = 300;

/// How much a question says about why it's asked.
const LONGEST_REASON: usize = 10_000;

/// Stands for something that's still on its way.
pub(crate) const LOADING: &str = "Loading…";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    /// The model is still writing what it should do.
    Writing,
    /// It waits for the user.
    Asks,
    /// Since when, if that's known.
    Running(Option<Timestamp>),
    /// It goes on when the user has signed in somewhere.
    NeedsSignIn,
    Done,
    Failed,
    Cancelled,
    /// Nobody knows what it has done.
    Lost,
    /// Another program, from which the session comes, was still at it. That's no problem.
    Unfinished,
    NotRun,
    Denied,
    Skipped,
    /// A newer host says something that this version doesn't know.
    Unknown,
}

impl Status {
    pub fn is_over(self) -> bool {
        !matches!(
            self,
            Self::Writing | Self::Asks | Self::Running(_) | Self::NeedsSignIn
        )
    }

    /// Whether the user should notice it, even if there are many others.
    pub fn is_problem(self) -> bool {
        matches!(self, Self::Failed | Self::Lost | Self::NeedsSignIn)
    }
}

/// What calls are counted as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tool {
    Command,
    Edit,
    Read,
    Other,
}

#[derive(Clone, Debug)]
pub struct Call {
    state: ToolCallState,
    pub tool: Tool,
    pub status: Status,
    pub title: String,
    /// The rest of the title, from this place on, is code.
    pub code: Option<usize>,
    /// Why it isn't just done, in a few words, and what has become of files that it has thrown away.
    pub note: String,
    pub thrown_away: ThrownAway,
    /// In milliseconds.
    pub took: Option<i64>,
    /// It publishes an extension, and that wants to be allowed something.
    privileges: Option<Privileges>,
    /// What the user should see of it.
    pub view: Option<ToolView>,
    /// The images in what it has returned.
    pub images: Option<Gallery>,
    /// The same for recordings.
    pub recordings: Vec<Recording>,
}

/// What a tool of an extension has for the user.
#[derive(Clone, Debug)]
pub struct ToolView {
    pub extension: String,
    /// With the name of its extension, as in `todo.add`.
    pub tool: String,
    pub subject: Arc<Subject>,
}

/// A row in an open call.
#[derive(Clone, Debug, PartialEq)]
pub enum Detail {
    /// What the next rows are.
    Caption(Rich),
    Code {
        text: Rich,
        role: Role,
        /// Its first line started in the row before.
        continues: bool,
        is_first: bool,
        is_last: bool,
    },
    Diff {
        piece: diff::Piece,
        is_first: bool,
        is_last: bool,
        /// Somebody has taken it back.
        is_undone: bool,
        /// It has the button that copies all of the box. That's only so for one of them.
        has_copy: bool,
    },
    /// Takes something back, or puts it back again. If it's about a single change, that's below it, in the same box.
    Undo(Box<Offer>),
    /// Stands for lines that aren't shown. A click shows them.
    Fold(Rich),
    Note(Rich),
    Problem(Rich),
    /// Something that an extension wants to do.
    Want(PrivilegeKind, Rich),
    /// Something that's different from its version before.
    Change(Rich),
    /// Shows or hides the rows after it.
    Toggle {
        text: String,
        is_open: bool,
    },
    /// The words of its author. Nobody should take them for something that Sepulkit says.
    Quote(Rich),
    /// What it adds up to. Sepulkit says that.
    Means(Rich),
}

impl Detail {
    /// The box with everything that's different in a file.
    pub fn of_diff(pieces: Vec<diff::Piece>) -> impl Iterator<Item = Self> {
        let last = pieces.len().saturating_sub(1);
        let pieces = pieces.into_iter().enumerate();
        pieces.map(move |(index, piece)| Self::Diff {
            piece,
            is_first: index == 0,
            is_last: index == last,
            is_undone: false,
            has_copy: index == 0,
        })
    }

    /// Whether the box of the row above it goes on here. `None` if this isn't in a box.
    pub fn goes_on(&self) -> Option<bool> {
        match self {
            Self::Code { is_first, .. } | Self::Diff { is_first, .. } => Some(!is_first),
            Self::Undo(offer) => offer.edge.map(|edge| !edge.is_first),
            Self::Fold(_) => Some(true),
            Self::Caption(_)
            | Self::Note(_)
            | Self::Problem(_)
            | Self::Want(..)
            | Self::Change(_)
            | Self::Toggle { .. }
            | Self::Quote(_)
            | Self::Means(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Command,
    Values,
    Output,
    File,
}

/// Which part of an open call a row belongs to. Together with its number in there, it stays the
/// same when other parts change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    Privileges,
    /// The row that shows the code of an extension, and that code.
    Code,
    Place,
    Input,
    Diff,
    /// One of several files that were changed: its line, and what's different in there.
    File(u32),
    /// A line in the list of what has come of a turn, and what's behind that.
    Entry(u32),
    /// The same in the list of everything that has changed in the session.
    EntryOfSession(u32),
    Start,
    Fold,
    End,
    Rest,
}

/// Whether everything is there that a question is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Known {
    All,
    /// It's still being loaded.
    Coming,
    /// It couldn't be loaded.
    Failed,
    /// The host doesn't say it.
    Hidden,
}

/// Mostly [`Detail`]s. A part that has a line of its own begins with that.
pub type Details = Vec<(Section, u32, document::Content)>;

impl Call {
    pub fn new(state: &ToolCallState) -> Self {
        let meta = meta(state);
        let extra: CallExtra = extension::from_meta(meta).unwrap_or_default();
        let mut call = Self {
            tool: match name(state) {
                "shell" | "bash" | "powershell" => Tool::Command,
                "edit" | "write" => Tool::Edit,
                "read" => Tool::Read,
                _ => Tool::Other,
            },
            status: status(state, &extra),
            title: String::new(),
            code: None,
            note: String::new(),
            thrown_away: ThrownAway::default(),
            took: extra.duration,
            view: None,
            images: None,
            recordings: Vec::new(),
            privileges: extra.question.and_then(Privileges::new),
            state: state.clone(),
        };
        call.title = call.find_title();
        call.view = call.find_view(extra.details.as_ref());
        if call.tool == Tool::Command && call.title.starts_with("Run ") {
            call.code = Some("Run ".len());
        }
        if let ToolCallState::Completed(done) = &call.state {
            call.thrown_away = ThrownAway::of(done.structured_content.as_ref());
        }
        call.note = call.find_note();
        for more in call.thrown_away.describe() {
            let end = if call.note.is_empty() { "" } else { ". " };
            call.note += &format!("{end}{}", safe::joined(&more, LONGEST_PROBLEM));
        }
        call.images = shown(&extra.pictures).or_else(|| call.find_images());
        call.recordings = call.find_recordings();
        call
    }

    /// Whether there's nothing new.
    pub fn is(&self, state: &ToolCallState) -> bool {
        match (&self.state, state) {
            // Nothing changes after the end, so there's no need to compare long outputs.
            (ToolCallState::Completed(_), ToolCallState::Completed(_))
            | (ToolCallState::Cancelled(_), ToolCallState::Cancelled(_)) => true,
            (old, new) => old == new,
        }
    }

    pub fn id(&self) -> &str {
        id(&self.state)
    }

    pub fn asks(&self) -> bool {
        self.status == Status::Asks
    }

    /// What the agent wants to do, in general.
    pub fn wish(&self) -> String {
        if let Some(privileges) = &self.privileges {
            return privileges.wish();
        }
        match self.tool {
            Tool::Command => "The agent wants to run a command".into(),
            // Only the title says whether there's something that would be lost. The name of the file comes
            // below. In here, it could go on like something that Sepulkit says.
            Tool::Edit => match self.title.split(' ').next() {
                Some("Create") => "The agent wants to create a file".into(),
                Some("Replace") => "The agent wants to replace a file".into(),
                _ if name(&self.state) == "write" => "The agent wants to write a file".into(),
                // The host says `Edit a.rs and 2 more files`.
                _ if [" more file", " more files"]
                    .iter()
                    .any(|end| self.title.ends_with(end)) =>
                {
                    "The agent wants to change several files".into()
                }
                _ => "The agent wants to change a file".into(),
            },
            Tool::Read => "The agent wants to read a file".into(),
            Tool::Other => format!("The agent wants to do this: {}", self.title),
        }
    }

    /// Why the user is asked.
    pub fn reason(&self) -> String {
        let ToolCallState::PendingConfirmation(call) = &self.state else {
            return String::new();
        };
        let Some(reason) = &call.confirmation_title else {
            return String::new();
        };
        let reason = match &self.privileges {
            Some(privileges) => privileges.other_reasons(reason.as_text()),
            None => reason.as_text().trim().to_owned(),
        };
        let reason = sentence::with_clear_quotes(&safe::ends(&reason, LONGEST_REASON));
        safe::text(&reason).into_owned()
    }

    fn find_title(&self) -> String {
        let written;
        let title = match &self.state {
            ToolCallState::Streaming(call) => match &call.invocation_message {
                Some(title) => title.as_text(),
                None => {
                    let partial = call.partial_input.as_deref().unwrap_or_default();
                    written = input::title(self.tool, &call.display_name, partial);
                    &written
                }
            },
            ToolCallState::PendingConfirmation(call) => call.invocation_message.as_text(),
            ToolCallState::Running(call) => call.invocation_message.as_text(),
            ToolCallState::AuthRequired(call) => call.invocation_message.as_text(),
            ToolCallState::PendingResultConfirmation(call) => call.invocation_message.as_text(),
            ToolCallState::Completed(call) => call.past_tense_message.as_text(),
            ToolCallState::Cancelled(call) => call.invocation_message.as_text(),
            ToolCallState::Unknown(_) => "",
        };
        let candidates = [title, name(&self.state), "A call"];
        let mut titles = candidates.iter().map(|title| safe::title(title));
        titles.find(|title| !title.is_empty()).unwrap_or_default()
    }

    fn find_note(&self) -> String {
        match self.status {
            Status::Writing => {
                let ToolCallState::Streaming(call) = &self.state else {
                    return String::new();
                };
                match call.partial_input.as_ref().map_or(0, String::len) {
                    // A short one takes only a moment.
                    0..2_000 => String::new(),
                    size => format!("{} so far", words::size(size as u64)),
                }
            }
            Status::Failed => match self.exit() {
                Some((code, None)) => format!("Exit code {code}"),
                Some((code, Some(meaning))) => format!("Exit code {code}: {meaning}"),
                None => self.problem().unwrap_or_else(|| "Failed".into()),
            },
            Status::Done if self.goes_on() => "In the background".into(),
            // Some codes don't stand for a failure. `rg` says with one that it has found nothing.
            Status::Done => match self.exit() {
                Some((_, Some(meaning))) => capitalised(&meaning),
                None | Some((0, None)) => String::new(),
                Some((code, None)) => format!("Exit code {code}"),
            },
            Status::Cancelled => "Cancelled".into(),
            Status::Lost => "Lost, so nobody knows what it has done".into(),
            Status::Unfinished => "Was still running".into(),
            Status::NotRun => match self.problem() {
                Some(problem) => format!("Didn't run: {problem}"),
                None => "Didn't run".into(),
            },
            Status::Denied => "Not allowed".into(),
            Status::Skipped => "Skipped".into(),
            Status::NeedsSignIn => "Needs you to sign in".into(),
            Status::Unknown => "This version of Sepulkit doesn't know what this means".into(),
            Status::Asks | Status::Running(_) => String::new(),
        }
    }

    /// Whether it has returned before its command has ended. Somebody else says how that ends.
    fn goes_on(&self) -> bool {
        let ToolCallState::Completed(call) = &self.state else {
            return false;
        };
        let details = call.structured_content.as_ref();
        details.is_some_and(|details| details.get("ended") == Some(&"goes_on".into()))
    }

    /// What the host says about a failure, in one line.
    fn problem(&self) -> Option<String> {
        let ToolCallState::Completed(call) = &self.state else {
            return None;
        };
        let error = call.error.as_ref()?;
        let text = error["message"].as_str().or(error.as_str())?;
        Some(safe::joined(text, LONGEST_PROBLEM)).filter(|text| !text.is_empty())
    }

    /// `details` are those that the state doesn't have, because they're large.
    fn find_view(&self, details: Option<&ContentRef>) -> Option<ToolView> {
        let ToolCallState::Completed(call) = &self.state else {
            return None;
        };
        if name(&self.state) != input::EXTENSION {
            return None;
        }
        let subject = match (&call.structured_content, details) {
            (Some(all), _) => {
                all.get("view").filter(|view| view.is_object())?;
                Subject::Details(serde_json::to_string(all).ok()?)
            }
            // Nothing else could need so much space.
            (None, Some(details)) => {
                Subject::Far(Read::whole(&details.uri, details.nonce.as_deref()))
            }
            (None, None) => return None,
        };
        let tool = name_of_extension_tool(&self.title).unwrap_or_default();
        let extension = tool.split('.').next().unwrap_or_default();
        Some(ToolView {
            extension: extension.to_owned(),
            tool: tool.to_owned(),
            subject: Arc::new(subject),
        })
    }

    /// What to call each of these parts of its output.
    fn named(&self, is_it: fn(&ToolResultContent) -> bool) -> Vec<(&ToolResultContent, String)> {
        let count = self.output().iter().filter(|part| is_it(part)).count();
        if count == 0 {
            return Vec::new();
        }
        let title = self.file_name().unwrap_or_else(|| self.title.clone());
        let parts = self.output().iter().filter(|part| is_it(part));
        let parts = parts.enumerate().map(|(index, part)| match count {
            1 => (part, title.clone()),
            _ => (part, format!("{title} ({} of {count})", index + 1)),
        });
        parts.collect()
    }

    fn find_recordings(&self) -> Vec<Recording> {
        let parts = self.named(is_recording).into_iter();
        let recordings = parts.filter_map(|(part, name)| Recording::returned(part, &name));
        recordings.collect()
    }

    /// Those in its output, which are for the model.
    fn find_images(&self) -> Option<Gallery> {
        let parts = self.named(is_image);
        if parts.is_empty() {
            return None;
        }
        let images = parts.into_iter();
        let images = images.filter_map(|(part, name)| Image::returned(part, &name));
        // The host says `Use images.generate {"text": "A cat"}`.
        let tool = match name_of_extension_tool(&self.title) {
            Some(tool) if name(&self.state) == input::EXTENSION => tool,
            _ => name(&self.state),
        };
        Some(Gallery {
            kind: gallery::Kind::of_tool(tool),
            images: images.collect(),
        })
    }

    /// The name of the file that it has looked at, if it's about one.
    fn file_name(&self) -> Option<String> {
        let Some(ToolInput::Inline(json)) = self.input() else {
            return None;
        };
        let arguments: Value = serde_json::from_str(json).ok()?;
        let name = arguments
            .get("path")?
            .as_str()?
            .rsplit(['/', '\\'])
            .next()?;
        (!name.is_empty()).then(|| name.to_owned())
    }

    /// Where a long output had an image, the host has written its address, and for a recording its ID. Both come
    /// below that, so nobody needs to see it.
    fn without_addresses<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if self.images.is_none() && self.recordings.is_empty() {
            return Cow::Borrowed(text);
        }
        let is_address = |line: &str| {
            let address = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'));
            address.is_some_and(|address| {
                let mut images = self.images.iter().flat_map(|gallery| &gallery.images);
                let is_recording = address.starts_with("recording ") && !self.recordings.is_empty();
                is_recording
                    || images
                        .any(|it| matches!(&it.source, Source::Far(read) if read.uri == address))
            })
        };
        let lines = text.split_inclusive('\n');
        lines.filter(|line| !is_address(line.trim_end())).collect()
    }

    /// What Sepulkit's tools say about what they did.
    fn details(&self, contents: &mut Contents) -> Map<String, Value> {
        let ToolCallState::Completed(call) = &self.state else {
            return Map::new();
        };
        // The rest of what's in there is known already.
        if self.view.is_some() {
            return Map::new();
        }
        if let Some(details) = &call.structured_content {
            return details.clone();
        }
        let extra: Option<CallExtra> = extension::from_meta(call.meta.as_ref());
        let Some(details) = extra.and_then(|extra| extra.details) else {
            return Map::new();
        };
        match contents.get(&details.uri, details.nonce.as_deref(), details.size_hint) {
            Content::Text(text, None) => serde_json::from_str(text).unwrap_or_default(),
            _ => Map::new(),
        }
    }

    /// The exit code of a command, and what it means if the host knows that.
    fn exit(&self) -> Option<(i64, Option<String>)> {
        let ToolCallState::Completed(call) = &self.state else {
            return None;
        };
        let details = call.structured_content.as_ref()?;
        let code = details.get("exit_code")?.as_i64()?;
        let meaning = details.get("exit_code_means").and_then(Value::as_str);
        let meaning = meaning.map(|meaning| safe::joined(meaning, LONGEST_PROBLEM));
        Some((code, meaning.filter(|meaning| !meaning.is_empty())))
    }

    fn input(&self) -> Option<&ToolInput> {
        match &self.state {
            ToolCallState::PendingConfirmation(call) => call.tool_input.as_ref(),
            ToolCallState::Running(call) => call.tool_input.as_ref(),
            ToolCallState::AuthRequired(call) => call.tool_input.as_ref(),
            ToolCallState::PendingResultConfirmation(call) => call.tool_input.as_ref(),
            ToolCallState::Completed(call) => call.tool_input.as_ref(),
            ToolCallState::Cancelled(call) => call.tool_input.as_ref(),
            ToolCallState::Streaming(_) | ToolCallState::Unknown(_) => None,
        }
    }

    fn arguments(&self, contents: &mut Contents) -> Arguments {
        let mut arguments = Arguments::read(self.input(), contents);
        if name(&self.state) == input::EXTENSION {
            arguments.unfold(name_of_extension_tool(&self.title));
        }
        arguments
    }

    fn output(&self) -> &[ToolResultContent] {
        let output = match &self.state {
            ToolCallState::Running(call) => call.content.as_deref(),
            ToolCallState::PendingResultConfirmation(call) => call.content.as_deref(),
            ToolCallState::Completed(call) => call.content.as_deref(),
            _ => None,
        };
        output.unwrap_or_default()
    }

    /// Everything about it. `is_open` says whether the user has opened the first row of a section.
    pub fn body(&self, contents: &mut Contents, is_open: impl Fn(Section) -> bool) -> Details {
        let mut body = Body::default();
        if let ToolCallState::Streaming(_) = &self.state {
            body.add(Section::Input, note("The agent is still writing this."));
            return body.rows;
        }
        if let Some(privileges) = &self.privileges {
            privileges.show(self.status, is_open(Section::Code), &mut body);
        }
        let details = self.details(contents);
        let arguments = self.arguments(contents);
        // The arguments have the path as the model has written it.
        let real = details.get("path").and_then(Value::as_str);
        let file = real.or_else(|| arguments.text("path"));
        let file = file.filter(|_| self.tool.has_file());
        let language = file.and_then(Language::of_file);
        if let Some(path) = file {
            let caption = open_file(path, arguments.number("offset"));
            body.add(Section::Place, Detail::Caption(caption));
        }
        let diff = details.get("diff").and_then(Value::as_str);
        let files = details.get("files").and_then(Value::as_array);
        let files: Vec<File> = files.into_iter().flatten().filter_map(File::read).collect();
        for (number, file) in files.iter().enumerate() {
            let section = Section::File(number as u32);
            let is_open = is_open(section);
            body.add_line(section, file.line(is_open));
            if is_open {
                body.add_diff(section, file.difference());
            }
        }
        match diff {
            Some(diff) => body.add_diff(Section::Diff, diff::read(diff, Maker::Unknown, language)),
            None if files.is_empty() => {
                self.show_input(&arguments, language, Some(&details), &mut body);
            }
            None => {}
        }
        // Otherwise, it would only say again that the files have changed.
        let has_changed = diff.is_some() || !files.is_empty();
        if !has_changed || self.status != Status::Done {
            let language = language.filter(|_| self.tool == Tool::Read);
            let is_unfolded = is_open(Section::Fold);
            self.show_output(contents, &details, language, is_unfolded, &mut body);
        }
        if let ToolCallState::Cancelled(call) = &self.state
            && let Some(message) = &call.reason_message
        {
            body.add(Section::Rest, note(message.as_text()));
        }
        body.rows
    }

    /// Everything that the user should know before the answer. Nothing is folded, except for the code
    /// of an extension, because most people can't read that. Code has no colours, because these could
    /// say that something is a comment although it runs.
    pub fn question(
        &self,
        contents: &mut Contents,
        is_open: impl Fn(Section) -> bool,
    ) -> (Details, Known) {
        let mut body = Body::default();
        let arguments = self.arguments(contents);
        if let Some(privileges) = &self.privileges {
            // They say what follows from the arguments. The names of those would mean nothing.
            privileges.show(self.status, is_open(Section::Code), &mut body);
        } else {
            if let Some(path) = arguments.text("path").filter(|_| self.tool.has_file()) {
                body.add(Section::Place, Detail::Caption(open_file(path, None)));
            }
            self.show_input(&arguments, None, None, &mut body);
        }

        let mut texts = arguments.texts();
        texts.extend(self.privileges.iter().flat_map(Privileges::texts));
        let command = arguments.text("command");
        let command = command.filter(|_| self.tool == Tool::Command);
        for warning in tricks::find(&texts, command, "this") {
            body.add(Section::Rest, Detail::Problem(Rich::sentence(&warning)));
        }
        let known = match arguments {
            Arguments::Named(_) | Arguments::Raw(_) => Known::All,
            Arguments::Coming => Known::Coming,
            Arguments::Failed(_) => Known::Failed,
            Arguments::Hidden => Known::Hidden,
        };
        (body.rows, known)
    }

    /// `language` is the one of the file. `details` is what the host has said about what the call
    /// did. In a question, there's neither of them.
    fn show_input(
        &self,
        arguments: &Arguments,
        language: Option<Language>,
        details: Option<&Map<String, Value>>,
        body: &mut Body,
    ) {
        let values = match arguments {
            Arguments::Named(values) => values,
            Arguments::Raw(text) => {
                let language = details.map(|_| Language::Json);
                return body.add_code(Role::Values, &safe::code(text), language);
            }
            Arguments::Coming => return body.add(Section::Input, note(LOADING)),
            Arguments::Failed(why) => {
                let text = format!("This couldn't be loaded: {why}");
                return body.add(Section::Input, problem(&text));
            }
            Arguments::Hidden => {
                let text = "The host doesn't say what exactly this is about.";
                return body.add(Section::Input, problem(text));
            }
        };
        let text = |name: &str| values.get(name).and_then(Value::as_str);
        // Whatever isn't shown in a better way comes in a list.
        let mut shown: Vec<&str> = Vec::new();
        if self.tool.has_file() && text("path").is_some() {
            shown.push("path");
        }
        if self.tool == Tool::Command
            && let Some(command) = text("command")
        {
            let language = details.map(|details| {
                let folder = details.get("folder").and_then(Value::as_str);
                input::shell(command, folder)
            });
            let shown_command = match details {
                Some(_) => safe::code(command),
                None => safe::command(command),
            };
            body.add_code(Role::Command, &shown_command, language);
            shown.push("command");
        }
        if self.tool == Tool::Edit {
            if let (Some(old), Some(new)) = (text("old_text"), text("new_text")) {
                body.add_edit(old, new, language);
                shown.extend(["old_text", "new_text"]);
            } else if let Some(content) = text("content") {
                body.add_code(Role::File, &safe::code(content), language);
                shown.push("content");
            } else if let Some(edits) = values.get("changes").and_then(Edit::read_all) {
                let mut before = None;
                for edit in edits {
                    if before != Some(edit.path) {
                        body.add(Section::Place, Detail::Caption(open_file(edit.path, None)));
                        before = Some(edit.path);
                    }
                    if edit.is_everywhere {
                        body.add(
                            Section::Input,
                            note("Everywhere in this file, but only as a whole word:"),
                        );
                    }
                    let language = details.and_then(|_| Language::of_file(edit.path));
                    body.add_edit(edit.old, edit.new, language);
                }
                shown.push("changes");
            }
        }
        body.add_values(values.iter().filter(|(name, _)| !shown.contains(&&***name)));
    }

    fn show_output(
        &self,
        contents: &mut Contents,
        details: &Map<String, Value>,
        language: Option<Language>,
        is_unfolded: bool,
        body: &mut Body,
    ) {
        let mut text = String::new();
        let mut has_text = false;
        let mut others = Vec::new();
        // Only what's written for a terminal can tell it to write over something.
        let is_for_terminal = self.tool == Tool::Command;
        let mut add = |part: &str| {
            has_text = true;
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&match is_for_terminal {
                true => safe::output(part),
                false => safe::text(part),
            });
        };
        // What can be seen or heard has a row of its own.
        let parts = self.output().iter();
        for part in parts.filter(|part| !is_image(part) && !is_recording(part)) {
            match part {
                ToolResultContent::Text(part) => add(&part.text),
                ToolResultContent::Resource(part) => {
                    let kind = part.content_type.as_deref().unwrap_or("text/plain");
                    if !kind.starts_with("text/") && !kind.ends_with("json") {
                        let size = part.size_hint.and_then(|size| u64::try_from(size).ok());
                        others.push(note(&describe(kind, size)));
                        continue;
                    }
                    let content = contents.get(&part.uri, part.nonce.as_deref(), part.size_hint);
                    match loaded(content, "The output") {
                        Ok(text) => add(&self.without_addresses(&text)),
                        Err(instead) => others.push(*instead),
                    }
                }
                ToolResultContent::EmbeddedResource(part) => {
                    let size = part.data.len() as u64 / 4 * 3;
                    others.push(note(&describe(&part.content_type, Some(size))));
                }
                ToolResultContent::FileEdit(part) => {
                    let file = part.after.as_ref().or(part.before.as_ref());
                    others.extend(file.map(|file| note(&format!("Changed {}", file.uri))));
                }
                ToolResultContent::Terminal(part) => {
                    others.push(note(&format!("Terminal: {}", part.title)));
                }
                ToolResultContent::Subagent(part) => {
                    others.push(note(&format!("Another agent: {}", part.title)));
                }
                ToolResultContent::Unknown(_) => {
                    others.push(note("Something that this version of Sepulkit can't show"));
                }
            }
        }
        // The line of the call says it already.
        let last = self.exit().map(|(code, meaning)| match meaning {
            Some(meaning) => format!("Exit code: {code} ({meaning})"),
            None => format!("Exit code: {code}"),
        });
        if let Some(last) = last
            && let Some(before) = text.trim_end().strip_suffix(&last)
            && (before.is_empty() || before.ends_with('\n'))
        {
            text.truncate(before.len());
        }
        if !text.trim().is_empty() {
            let role = match self.tool {
                Tool::Read => Role::File,
                _ => Role::Output,
            };
            body.add_output(role, text.trim_end_matches('\n'), language, is_unfolded);
        } else if has_text && self.tool == Tool::Command {
            body.add(Section::Rest, note("It printed nothing."));
        }
        for other in others {
            body.add(Section::Rest, other);
        }
        let file = details.get("full_output").and_then(Value::as_str);
        if let Some(target) = file.and_then(|file| Target::file(file, None)) {
            let link = Rich::linked("Open everything it printed", target);
            body.add(Section::Rest, Detail::Note(link));
        }
    }
}

impl Tool {
    /// Whether its argument `path` is the file that it's about.
    fn has_file(self) -> bool {
        matches!(self, Self::Edit | Self::Read)
    }
}

#[derive(Default)]
struct Body {
    rows: Details,
}

impl Body {
    fn add(&mut self, section: Section, detail: Detail) {
        self.add_row(section, document::Content::Detail(detail));
    }

    fn add_line(&mut self, section: Section, line: Line) {
        self.add_row(section, document::Content::Line(line));
    }

    fn add_row(&mut self, section: Section, content: document::Content) {
        let same = self.rows.iter().rev().find(|(it, ..)| *it == section);
        let number = same.map_or(0, |(_, number, _)| number + 1);
        self.rows.push((section, number, content));
    }

    /// The text is safe already.
    fn add_code(&mut self, role: Role, text: &str, language: Option<Language>) {
        let pieces = code::pieces(text, language);
        self.add_pieces(Section::Input, role, pieces, true, true);
    }

    /// `is_first` and `is_last` are about the box around all pieces.
    fn add_pieces(
        &mut self,
        section: Section,
        role: Role,
        pieces: Vec<code::Piece>,
        is_first: bool,
        is_last: bool,
    ) {
        let last = pieces.len() - 1;
        for (index, piece) in pieces.into_iter().enumerate() {
            let code = Detail::Code {
                text: piece.text,
                role,
                continues: piece.continues,
                is_first: is_first && index == 0,
                is_last: is_last && index == last,
            };
            self.add(section, code);
        }
    }

    /// What a model wants to change.
    fn add_edit(&mut self, old: &str, new: &str, language: Option<Language>) {
        match old == new {
            true => self.add(
                Section::Input,
                note("The old and the new text are the same."),
            ),
            false => self.add_diff(Section::Diff, diff::between(old, new, language)),
        }
    }

    fn add_diff(&mut self, section: Section, pieces: Vec<diff::Piece>) {
        for diff in Detail::of_diff(pieces) {
            self.add(section, diff);
        }
    }

    fn add_output(
        &mut self,
        role: Role,
        text: &str,
        language: Option<Language>,
        is_unfolded: bool,
    ) {
        let count = text.split('\n').count();
        let pieces = |part: Range<usize>| code::pieces(&text[part], language);
        if count <= LONG || is_unfolded {
            return self.add_pieces(Section::Start, role, pieces(0..text.len()), true, true);
        }
        let start = nth_line(text, START) - 1;
        let end = nth_line(text, count - END);
        self.add_pieces(Section::Start, role, pieces(0..start), true, false);
        let hidden = words::count(count - START - END, "more line", "more lines");
        self.add(Section::Fold, Detail::Fold(Rich::literal(&hidden)));
        self.add_pieces(Section::End, role, pieces(end..text.len()), false, true);
    }

    /// Shows short values in one list, and long texts below it.
    fn add_values<'a>(&mut self, values: impl Iterator<Item = (&'a String, &'a Value)>) {
        let mut list = String::new();
        let mut spans = Vec::new();
        let mut long = Vec::new();
        for (name, value) in values {
            let text = match value {
                Value::String(raw) => {
                    let text = safe::code(raw);
                    // In the list, its other lines would look like more values.
                    if text.trim_suffix('\n').contains('\n') {
                        long.push((name, text));
                        continue;
                    }
                    match looks_like_other(raw) {
                        true => format!("\"{}\"", safe::code_line(raw)).into(),
                        false => safe::code_line(raw),
                    }
                }
                Value::Array(_) | Value::Object(_) => {
                    let text = serde_json::to_string_pretty(value).unwrap_or_default();
                    safe::code(&text).into_owned().into()
                }
                other => other.to_string().into(),
            };
            if !list.is_empty() {
                list.push('\n');
            }
            let start = list.len();
            list.push_str(&safe::code_line(name));
            spans.push(Span {
                range: start..list.len(),
                kind: Kind::Property,
            });
            list.push_str(": ");
            list.push_str(&text);
        }
        if !list.is_empty() {
            let pieces = code::pieces_with(&list, &spans);
            self.add_pieces(Section::Input, Role::Values, pieces, true, true);
        }
        for (name, text) in long {
            let caption = Rich::title(&safe::code_line(name));
            self.add(Section::Input, Detail::Caption(caption));
            self.add_code(Role::Values, &text, None);
        }
    }
}

/// The text of something that was loaded, or what there's to say instead. `what` is its name.
pub(crate) fn loaded<'a>(content: &'a Content, what: &str) -> Result<Cow<'a, str>, Box<Detail>> {
    match content {
        Content::Coming => Err(note(LOADING).into()),
        Content::Text(text, None) => Ok(Cow::Borrowed(text)),
        Content::Text(start, Some((missing, end))) => {
            let size = words::size(*missing);
            Ok(format!("{start}\n[{size} aren't shown here]\n{end}").into())
        }
        Content::Other(kind) => Err(note(kind).into()),
        Content::Failed(why) => Err(problem(&format!("{what} couldn't be loaded: {why}")).into()),
    }
}

/// The output of something that isn't a call.
pub(crate) fn output(text: &str, is_open: impl Fn(Section) -> bool) -> Details {
    let mut body = Body::default();
    let text = safe::output(text);
    let text = text.trim_end_matches('\n');
    body.add_output(Role::Output, text, None, is_open(Section::Fold));
    body.rows
}

/// Whether a text without quotation marks would look like something else: a number, nothing at all,
/// or a text without spaces around it.
fn looks_like_other(text: &str) -> bool {
    let is_value = || serde_json::from_str::<Value>(text).is_ok();
    text.is_empty()
        || text.starts_with(' ')
        || text.ends_with(' ')
        || text.len() < 100 && is_value()
}

/// Where a line starts. The first one has the number 0.
fn nth_line(text: &str, number: usize) -> usize {
    let ends = text.match_indices('\n').map(|(end, _)| end + 1);
    ends.take(number).last().unwrap_or_default()
}

pub(crate) fn note(text: &str) -> Detail {
    Detail::Note(Rich::literal(&safe::message(text)))
}

pub(crate) fn problem(text: &str) -> Detail {
    Detail::Problem(Rich::literal(&safe::message(text)))
}

pub(crate) fn open_file(path: &str, line: Option<u32>) -> Rich {
    match Target::file(path, line) {
        Some(target) => Rich::linked(&target.describe(), target),
        None => Rich::title(&safe::code_line(path)),
    }
}

/// The tool of an extension that a call uses. The host says `Use todo.add {"text": "Milk"}`.
fn name_of_extension_tool(title: &str) -> Option<&str> {
    title.split_whitespace().nth(1)
}

/// Whether it's an image that can be shown.
fn is_recording(part: &ToolResultContent) -> bool {
    Recording::returned(part, "").is_some()
}

fn is_image(part: &ToolResultContent) -> bool {
    match part {
        ToolResultContent::Resource(part) => {
            let kind = part.content_type.as_deref();
            kind.is_some_and(gallery::is_image) && Source::new(&part.uri, None).is_some()
        }
        ToolResultContent::EmbeddedResource(part) => gallery::is_image(&part.content_type),
        _ => false,
    }
}

/// Starts with a capital letter, as the other notes do.
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().into_iter().flat_map(char::to_uppercase);
    first.chain(chars).collect()
}

/// Says something about a content that isn't text.
fn describe(kind: &str, size: Option<u64>) -> String {
    let what = match kind.split('/').next() {
        Some("image") => "A picture",
        Some("audio") => "A recording",
        _ => "Something that isn't text",
    };
    match size {
        Some(size) => format!("{what} ({kind}, {})", words::size(size)),
        None => format!("{what} ({kind})"),
    }
}

/// The images that a call shows to the user.
fn shown(pictures: &[ShownPicture]) -> Option<Gallery> {
    let images = pictures.iter().filter_map(|picture| {
        let source = Source::new(&picture.uri, None)?;
        let size = picture.size.map(|size| (size.width, size.height));
        Some(Image::new(source, &picture.name, size))
    });
    let images: Vec<Image> = images.collect();
    (!images.is_empty()).then_some(Gallery {
        kind: gallery::Kind::Large,
        images,
    })
}

fn status(state: &ToolCallState, extra: &CallExtra) -> Status {
    match state {
        ToolCallState::Streaming(_) => Status::Writing,
        ToolCallState::PendingConfirmation(_) => Status::Asks,
        ToolCallState::Running(_) => {
            let since = extra.started_at.as_ref().and_then(|at| at.parse().ok());
            Status::Running(since)
        }
        ToolCallState::AuthRequired(_) => Status::NeedsSignIn,
        ToolCallState::Completed(call) => match extra.end {
            Some(CallEnding::Cancelled) => Status::Cancelled,
            Some(CallEnding::Unknown) => Status::Lost,
            Some(CallEnding::Unfinished) => Status::Unfinished,
            Some(CallEnding::NotRun) => Status::NotRun,
            None if call.success => Status::Done,
            None => Status::Failed,
        },
        ToolCallState::Cancelled(call) => match call.reason {
            ToolCallCancellationReason::Skipped => Status::Skipped,
            ToolCallCancellationReason::Denied | ToolCallCancellationReason::ResultDenied => {
                Status::Denied
            }
        },
        // Sepulkit's host never asks about results.
        ToolCallState::PendingResultConfirmation(_) | ToolCallState::Unknown(_) => Status::Unknown,
    }
}

/// The name of the tool.
fn name(state: &ToolCallState) -> &str {
    match state {
        ToolCallState::Streaming(call) => &call.tool_name,
        ToolCallState::PendingConfirmation(call) => &call.tool_name,
        ToolCallState::Running(call) => &call.tool_name,
        ToolCallState::AuthRequired(call) => &call.tool_name,
        ToolCallState::PendingResultConfirmation(call) => &call.tool_name,
        ToolCallState::Completed(call) => &call.tool_name,
        ToolCallState::Cancelled(call) => &call.tool_name,
        ToolCallState::Unknown(_) => "",
    }
}

/// What Sepulkit adds to it.
fn meta(state: &ToolCallState) -> Option<&Map<String, Value>> {
    let meta = match state {
        ToolCallState::Streaming(call) => &call.meta,
        ToolCallState::PendingConfirmation(call) => &call.meta,
        ToolCallState::Running(call) => &call.meta,
        ToolCallState::AuthRequired(call) => &call.meta,
        ToolCallState::PendingResultConfirmation(call) => &call.meta,
        ToolCallState::Completed(call) => &call.meta,
        ToolCallState::Cancelled(call) => &call.meta,
        ToolCallState::Unknown(_) => return None,
    };
    meta.as_ref()
}

pub fn id(state: &ToolCallState) -> &str {
    match state {
        ToolCallState::Streaming(call) => &call.tool_call_id,
        ToolCallState::PendingConfirmation(call) => &call.tool_call_id,
        ToolCallState::Running(call) => &call.tool_call_id,
        ToolCallState::AuthRequired(call) => &call.tool_call_id,
        ToolCallState::PendingResultConfirmation(call) => &call.tool_call_id,
        ToolCallState::Completed(call) => &call.tool_call_id,
        ToolCallState::Cancelled(call) => &call.tool_call_id,
        ToolCallState::Unknown(_) => "",
    }
}

#[cfg(test)]
mod tests;
