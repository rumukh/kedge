//! What an agent has changed, and what was checked since then.
//!
//! [`Summary`] is one line about it. It's in the last note of a turn, as [`NoteExtra::Changes`], and the text of that note
//! says the same for programs that don't know this. [`Changes`] is everything behind it. That can be long, so a client
//! only reads it when somebody wants to see it: with AHP's `resourceRead`, from the address in [`Summary::list`].
//!
//! With [`Undo`], somebody takes back what an agent has done in a file, or puts it back again. In AHP, a turn that has
//! ended never changes. So everybody who follows the chat hears of that with an action of our own, [`SUMMARY_CHANGED`].
//! And whoever reads the old list again gets the new one, with the new [`Changes::summary`].
//!
//! The host makes all sentences, so everybody says the same. Names of files and programs in there are in `` ` ``.
//!
//! [`NoteExtra::Changes`]: crate::extension::NoteExtra::Changes

use ahp_types::{
    actions::StateAction,
    common::{StringOrMarkdown, Uri},
    state::{ChatState, ContentRef, ResponsePart},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    extension::{NoteExtra, from_meta, to_meta},
    names::id_of,
};

/// What has come of everything that followed from one prompt, in one line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// What has happened to files, such as `2 files changed +31 −6, maybe 1 more`.
    pub title: String,
    /// Everything else, such as ``1 of them is an existing test · then `cargo test` passed``. If it has several parts,
    /// they have ` · ` between them.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// [`Tone::Failed`] if a check or an edit has failed, and nothing has made up for that. Otherwise, it's
    /// [`Tone::Quiet`].
    #[serde(default, skip_serializing_if = "Tone::is_quiet")]
    pub tone: Tone,
    /// The turn is over, but Sepulkit is still looking at the files. Whoever reads [`Self::list`] gets it as soon as
    /// that's done, and the right summary with it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_looking: bool,
    /// Sepulkit was still looking when the turn ended, and there's nothing worth a line. Otherwise, the turn would have
    /// none.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_empty: bool,
    /// If it's about several turns, because the user has steered the agent or something has woken it up: the ID of the
    /// first one. The summaries of the turns from there on don't count any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Where the [`Changes`] are, as JSON.
    pub list: Uri,
}

/// An action in the channel of a chat: what one of its turns has changed has another [`Summary`] now, because somebody has
/// [taken back](Undo) something or put it back again. Programs that don't know it only miss that.
pub const SUMMARY_CHANGED: &str = "x-sepulkit/summaryChanged";

impl Summary {
    /// All of it in one line.
    pub fn text(&self) -> String {
        match &*self.note {
            "" => self.title.clone(),
            note => format!("{} · {note}", self.title),
        }
    }

    /// See [`SUMMARY_CHANGED`].
    pub fn changed(&self) -> StateAction {
        StateAction::Unknown(json!({ "type": SUMMARY_CHANGED, "summary": self }))
    }

    pub fn from_action(action: &StateAction) -> Option<Self> {
        match action {
            StateAction::Unknown(action) if action["type"] == SUMMARY_CHANGED => {
                Self::deserialize(&action["summary"]).ok()
            }
            _ => None,
        }
    }

    /// Puts it into somebody's copy of the chat, instead of the one that's there for the same turn. Returns whether
    /// there's one.
    pub fn put_into(self, chat: &mut ChatState) -> bool {
        // What comes after the `?` only says that it's a newer one.
        let turn = |list: &str| list.split('?').next().map(str::to_owned);
        let wanted = turn(&self.list);
        let parts = chat.turns.iter_mut().rev();
        let parts = parts.flat_map(|turn| turn.response_parts.iter_mut().rev());
        let mut notes = parts.filter_map(|part| match part {
            ResponsePart::SystemNotification(note) => Some(note),
            _ => None,
        });
        let old = notes.find(|note| match from_meta(note.meta.as_ref()) {
            Some(NoteExtra::Changes(old)) => turn(&old.list) == wanted,
            _ => false,
        });
        let is_there = old.is_some();
        if let Some(note) = old {
            note.content = StringOrMarkdown::Plain(self.text());
            note.meta = to_meta(&NoteExtra::Changes(self));
        }
        is_there
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    /// A check or an edit has failed.
    Failed,
    /// Something has changed since a check, or nobody knows how it has ended.
    Warning,
    // Also stands for anything a newer version may add, so it has to come last.
    #[default]
    #[serde(other)]
    Quiet,
}

impl Tone {
    pub fn is_quiet(&self) -> bool {
        *self == Self::Quiet
    }
}

/// The address of the [`Changes`] in the last turn of a session, or of all of them up to now. If that turn is still
/// running, somebody looks at the files before they answer. That's only possible while no call runs. So if an agent
/// wants to know it, `call` says which one of its calls that is. `session` is the name of the session, as in its channel.
pub fn latest(session: &str, is_whole: bool, call: Option<&str>) -> Uri {
    let session = id_of(session);
    let what = if is_whole { "session" } else { "turn" };
    let call = call.map(|call| format!("/{call}")).unwrap_or_default();
    format!("x-sepulkit-content:/latest-changes/{session}/{what}{call}")
}

/// Everything that's behind a [`Summary`]. People see it in this order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Changes {
    /// It's only another one than in the turn if that one [was still looking](Summary::is_looking), if somebody has
    /// [taken back](Undo) something since, or if this is about the whole session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<Summary>,
    /// What the agent has changed, or tried to change.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<ChangedFile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<Check>,
    /// What Git has brought, what others have changed meanwhile, and where nobody knows who it was.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<ChangedFile>,
    /// One sentence for each thing that Sepulkit can't know. It also says if there are more files than fit in here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The same for the whole session, up to the end of this turn. It's missing if that's nothing else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<WholeSession>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChangedFile {
    /// Its path from the folder of the session on, with `/`. If it's outside of that, it's the whole path.
    pub name: String,
    /// So many lines are new, and so many are gone. A new file has no `removed`, and one that's gone has no `added`.
    /// Both are missing if nobody can count them, because it isn't text or it's too large.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed: Option<u64>,
    /// What else there's to say about it, such as `new`, `existing test`, ``while `cargo update` ran``, ``gone after
    /// `rm a.txt` ran`` or `an edit failed`. It's empty if an edit has changed it, and nothing else.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(skip_serializing_if = "Tone::is_quiet")]
    pub tone: Tone,
    /// What's different. If several have changed the file, each of them can have one of its own.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub differences: Vec<Difference>,
    /// Somebody can [take back](Undo) what the agent has done in it. Whether that works depends on what has changed
    /// since, and nobody knows that before.
    #[serde(skip_serializing_if = "is_false")]
    pub can_undo: bool,
    /// What somebody has taken back in it and not put back again, the latest last.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub undone: Vec<Undone>,
}

/// What somebody has taken back in a file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Undone {
    /// With this, it can be put back, see [`Undo::undone`].
    pub id: String,
    /// Empty if nobody can compare the file, or if the agent has gone on since with what it had been about. Then, this
    /// isn't in any of its differences any more.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Part>,
}

/// A single change in a file, with the lines around it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Part {
    /// In which one of the [differences](ChangedFile::differences) it is. The first one is 0.
    pub difference: usize,
    /// The line in there that starts with `@@`, where it begins.
    pub head: String,
}

/// What's different in a file, in the usual form: with a line that starts with `@@` before each place.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Difference {
    /// What has done this, such as ``While `cargo fmt` ran``. It's empty if there's only one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub by: String,
    /// Small ones are in here, as long as the whole list has less than 200 KB. All others can be read from
    /// [`Self::content`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<ContentRef>,
    /// Somebody can take back each part of it. That's only missing if it isn't from the agent for certain.
    #[serde(skip_serializing_if = "is_false")]
    pub can_undo: bool,
}

/// A test, a lint or a build, as it has run the last time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Check {
    /// Such as `cargo test -p core`.
    pub name: String,
    /// How it has ended and what has changed since, such as ``passed, but `store.rs` has changed since``.
    pub note: String,
    #[serde(skip_serializing_if = "Tone::is_quiet")]
    pub tone: Tone,
    /// In milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub took: Option<i64>,
    /// More about it, one sentence each: how earlier runs have ended, or all files that have changed since.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    /// What the command has printed that it was in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<ContentRef>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WholeSession {
    pub files: u64,
    pub added: u64,
    pub removed: u64,
    /// Where its [`Changes`] are, as JSON.
    pub list: Uri,
}

/// Takes back what the agent has done in a file, or puts it back again. What was there before its turn stays, and so does
/// everything that others have changed meanwhile or since. If that isn't possible, nothing happens. The answer is an
/// [`Undid`].
///
/// A client should only send this if it's connected right now: nobody wants it to happen hours later.
pub const UNDO: &str = "x-sepulkit/undo";

/// The parameters of [`UNDO`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Undo {
    /// Of the session.
    pub channel: Uri,
    /// The turn that it's about. Without it, that's the last one in which the agent has changed this file, or the one in
    /// which something was taken back there the last time. As long as the agent is still at work on it, only the agent
    /// itself can do that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
    /// As in the list.
    pub file: String,
    /// Only this part. Without it, it's everything in the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<Part>,
    /// The same for somebody who has only read the list: the part with this line of the file, as the newest difference
    /// counts them. It can only be put back alone if it was also taken back alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// Puts back what was taken back.
    #[serde(skip_serializing_if = "is_false")]
    pub puts_back: bool,
    /// Which one of them it is, see [`Undone::id`]. Without it, that's the last one in this file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undone: Option<String>,
    /// The answer was [`Undid::Asks`] before, and the user wants it all the same.
    #[serde(skip_serializing_if = "is_false")]
    pub is_sure: bool,
    /// The call of the agent in this session that wants it. Then the agent knows it already, and nobody has to tell it.
    /// But it can only be [sure](Self::is_sure) if the user has agreed to this call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
}

/// What has come of an [`Undo`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Undid {
    Done {
        /// Such as ``Took back one change in `lib.rs`.``
        text: String,
        /// The new [`Changes`] of that turn. It's missing if the turn is still running.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        list: Option<Uri>,
    },
    /// Nothing has happened yet. It isn't certain that all of it was the agent, so only somebody who has seen the
    /// difference can decide that. If they want it, the same request has to come once more with [`Undo::is_sure`].
    Asks { text: String },
    /// Nothing has happened, and this says why.
    Stopped {
        text: String,
        /// The first and the last line that are in the way, as the file is now. They're counted from 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lines: Option<[u64; 2]>,
    },
}

impl Changes {
    /// The same as a text, for a terminal. `diff` also shows what's different.
    pub fn to_text(&self, diff: bool) -> String {
        let mut text = String::new();
        let own = match &self.summary {
            Some(summary) => summary.text(),
            None if self.files.is_empty() => "Nothing changed".into(),
            None => "Changed".into(),
        };
        text += &format!("{own}\n");
        add_files(&mut text, &self.files, diff);
        if !self.others.is_empty() {
            text += "Changed meanwhile, but not by this agent for certain:\n";
            add_files(&mut text, &self.others, diff);
        }
        if !self.checks.is_empty() {
            text += "Checks:\n";
        }
        for check in &self.checks {
            text += &format!("  {}: {}\n", check.name, without_marks(&check.note));
            for more in &check.details {
                text += &format!("    {}\n", without_marks(more));
            }
        }
        for note in &self.notes {
            text += &format!("{note}\n");
        }
        text
    }
}

fn add_files(text: &mut String, files: &[ChangedFile], diff: bool) {
    for file in files {
        let count = |sign: char, count: Option<u64>| count.map(|count| format!(" {sign}{count}"));
        *text += &format!("  {}", file.name);
        text.extend(count('+', file.added));
        text.extend(count('−', file.removed));
        if !file.note.is_empty() {
            *text += &format!("  ({})", file.note);
        }
        text.push('\n');
        for it in file.differences.iter().filter(|_| diff) {
            if !it.by.is_empty() {
                *text += &format!("{}:\n", it.by);
            }
            match &it.diff {
                Some(diff) => *text += diff,
                None => *text += "(This is too long to show it here.)\n",
            }
        }
    }
}

/// Without the signs around names. A list has enough of them.
fn without_marks(text: &str) -> String {
    text.replace('`', "")
}

fn is_false(it: &bool) -> bool {
    !it
}
