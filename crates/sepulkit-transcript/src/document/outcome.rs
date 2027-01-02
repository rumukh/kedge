//! What has come of a turn: one line about what has changed and what was checked since then, and the list behind it.
//!
//! The list isn't in the chat. Like everything else that can be long, it's loaded when somebody wants to see it.

use std::borrow::Cow;

use ahp_types::{
    common::Uri,
    state::{ContentRef, ResponsePart},
};
use sepulkit_link::{
    changes::{ChangedFile, Changes, Check, Part, Summary, Tone, WholeSession},
    extension::META,
};

use super::row::{Content, Gap, Line, Place, Time, What};
use crate::{
    call::{self, Detail, LOADING, Section, Tool, files},
    contents::{self, Contents},
    diff,
    rich::Rich,
    safe, sentence,
    undo::{self, Edge, Offer},
    words,
};

/// If there are many files, only so many of them are visible without a click. Otherwise, nobody would find the checks
/// below them.
const MOST: usize = 20;

/// Nobody should have to click for so few more.
const FEW: usize = 5;

/// No sentence needs more characters than this.
const LONGEST: usize = 1_000;

/// The number of the row that stands for the middle of a long output. All others count from 0.
const FOLD: u32 = u32::MAX;

/// The same for the one that takes back everything in a file. It comes and goes, and then no other row gets another
/// number.
const WHOLE: u32 = FOLD - 1;

/// The same for the one that puts back what was taken back before the turn has gone on.
const EARLIER: u32 = WHOLE - 1;

#[derive(Clone)]
pub struct Outcome {
    pub summary: Summary,
    /// Where the lists were before somebody has taken something back, the latest last. The one that's there stays until
    /// the new one has come.
    earlier: Vec<Uri>,
}

/// A row without its key: where it is, the space above it, and how far it's indented.
pub(super) type Made = (Place, Gap, u8, Content);

enum List {
    Coming,
    There(Box<Changes>),
    Missing(Detail),
}

impl List {
    fn of(content: &contents::Content) -> Self {
        if *content == contents::Content::Coming {
            return Self::Coming;
        }
        match call::loaded(content, "The list") {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(changes) => Self::There(changes),
                Err(_) => Self::Missing(call::problem(
                    "This version of Sepulkit can't show the list.",
                )),
            },
            Err(instead) => Self::Missing(*instead),
        }
    }
}

/// What the rows depend on, besides the list.
pub(super) struct Surroundings<'a> {
    /// The ID of the turn.
    pub turn: &'a str,
    pub contents: &'a mut Contents,
    /// Another one as soon as something is different in any list. The one of the whole session has the same address then.
    pub version: Option<&'a str>,
    /// Whether the user has opened this row.
    pub is_open: &'a dyn Fn(Place) -> bool,
    /// How it goes with what the user has wanted to take back in this row.
    pub undo: &'a dyn Fn(Place) -> Option<undo::State>,
    pub is_view_only: bool,
    /// No turn has come after this one.
    pub is_last: bool,
}

/// Where the list of this turn is, as the host says it now. After somebody has taken something back, it's elsewhere.
pub(super) fn list_of(part: &ResponsePart) -> Option<&str> {
    match part {
        ResponsePart::SystemNotification(note) => {
            note.meta.as_ref()?.get(META)?.get("list")?.as_str()
        }
        _ => None,
    }
}

impl Outcome {
    pub(super) fn new(summary: Summary) -> Self {
        Self {
            summary,
            earlier: Vec::new(),
        }
    }

    /// Takes what the host says now about the same turn. Returns whether that has another list.
    pub(super) fn replace(&mut self, new: Summary) -> bool {
        let old = std::mem::replace(&mut self.summary, new);
        let has_new_list = old.list != self.summary.list;
        if has_new_list {
            self.earlier.push(old.list);
        }
        has_new_list
    }

    pub(super) fn rows(&self, around: &mut Surroundings) -> Vec<Made> {
        let is_open = around.is_open;
        let line = |summary: &Summary| Line {
            what: What::Outcome {
                tone: summary.tone,
                is_known: !summary.is_looking,
            },
            tool: Tool::Edit,
            // The numbers are easier to find with more space before them.
            title: Rich::title(&safe::title(&summary.title).replacen(" +", "  +", 1)),
            code: None,
            keeps_end: false,
            note: plain(&summary.note),
            keeps_words: true,
            time: None,
            is_open: (!summary.is_looking).then_some(is_open(Place::Line)),
        };
        let is_wanted = is_open(Place::Line) || self.summary.is_looking;
        let list = is_wanted.then(|| List::of(around.contents.get(&self.summary.list, None, None)));
        let (list, is_old) = match list {
            Some(List::Coming) => {
                let mut earlier = self.earlier.iter().rev();
                let before = earlier.find_map(|it| around.contents.known(it));
                (before.map(List::of).or(list), before.is_some())
            }
            list => (list, false),
        };
        // By then, nobody is looking any more, whatever the turn or the list says.
        let found = |title: &str, tone| Summary {
            title: title.into(),
            note: String::new(),
            tone,
            is_looking: false,
            ..self.summary.clone()
        };
        let line = match &list {
            Some(List::There(changes)) => {
                let own = changes.summary.as_ref().filter(|_| !is_old);
                let mut known = [own, Some(&self.summary)].into_iter().flatten();
                match known.find(|summary| !summary.is_looking) {
                    Some(summary) => line(summary),
                    None => line(&found("What has changed", Tone::Quiet)),
                }
            }
            Some(List::Missing(_)) if self.summary.is_looking => line(&found(
                "Sepulkit couldn't find out what has changed",
                Tone::Warning,
            )),
            _ => line(&self.summary),
        };
        let mut rows = Rows {
            around,
            is_old,
            made: vec![(Place::Line, Gap::Medium, 0, Content::Line(line))],
        };
        if is_open(Place::Line) {
            match list {
                Some(List::There(changes)) => rows.add_list(&changes, Section::Entry, 1),
                Some(List::Missing(instead)) => rows.add_details(Section::Rest, 1, vec![instead]),
                Some(List::Coming) if !self.summary.is_looking => {
                    rows.add_details(Section::Rest, 1, vec![call::note(LOADING)]);
                }
                _ => {}
            }
        }
        rows.made
    }
}

struct Rows<'a, 'b> {
    around: &'a mut Surroundings<'b>,
    /// There's a newer list, but it's still on its way.
    is_old: bool,
    made: Vec<Made>,
}

impl Rows<'_, '_> {
    /// Returns whether it's open.
    fn add_line(&mut self, section: Section, level: u8, line: impl FnOnce(bool) -> Line) -> bool {
        let place = Place::Detail(section, 0);
        let is_open = (self.around.is_open)(place);
        let line = Content::Line(line(is_open));
        self.made.push((place, Gap::Tiny, level, line));
        is_open
    }

    /// What's behind the line of this section.
    fn add_details(&mut self, section: Section, level: u8, details: Vec<Detail>) {
        for (number, detail) in (1..).zip(details) {
            let number = match detail {
                Detail::Fold(_) => FOLD,
                _ => number,
            };
            self.add_detail(section, number, level, detail);
        }
    }

    fn add_detail(&mut self, section: Section, number: u32, level: u8, mut detail: Detail) {
        let place = Place::Detail(section, number);
        if let Detail::Undo(offer) = &mut detail {
            offer.state = (self.around.undo)(place).unwrap_or_default();
            offer.is_old = self.is_old;
        }
        let gap = match detail.goes_on() {
            Some(true) => Gap::None,
            _ => Gap::Small,
        };
        self.made.push((place, gap, level, Content::Detail(detail)));
    }

    fn add_list(&mut self, changes: &Changes, section: fn(u32) -> Section, level: u8) {
        let sections = &mut (0..).map(section);
        self.add_files(&changes.files, Tool::Edit, sections, level);
        for (check, section) in changes.checks.iter().zip(&mut *sections) {
            self.add_check(check, section, level);
        }
        self.add_files(&changes.others, Tool::Other, sections, level);
        for (note, section) in changes.notes.iter().zip(&mut *sections) {
            self.add_details(section, level, vec![Detail::Note(said(note))]);
        }
        // The list of the session has nothing like that.
        if let (Some(session), 1) = (&changes.session, level) {
            self.add_session(session, level);
        }
    }

    fn add_files(
        &mut self,
        files: &[ChangedFile],
        tool: Tool,
        sections: &mut dyn Iterator<Item = Section>,
        level: u8,
    ) {
        let is_long = files.len() > MOST + FEW;
        let (first, others) = files.split_at(if is_long { MOST } else { files.len() });
        for (file, section) in first.iter().zip(&mut *sections) {
            self.add_file(file, tool, section, level);
        }
        let Some(section) = sections.next().filter(|_| is_long) else {
            return;
        };
        let count = words::count(others.len(), "more file", "more files");
        let is_open = self.add_line(section, level, |is_open| of_several(&count, is_open));
        for (file, section) in others.iter().zip(sections) {
            if is_open {
                self.add_file(file, tool, section, level + 1);
            }
        }
    }

    fn add_file(&mut self, file: &ChangedFile, tool: Tool, section: Section, level: u8) {
        let count = |count: Option<u64>| count.and_then(|count| usize::try_from(count).ok());
        let note = files::note(count(file.added), count(file.removed), &plain(&file.note));
        let about = undo::File {
            file,
            turn: self.around.turn,
            is_view_only: self.around.is_view_only,
        };
        let can_open = !file.differences.is_empty() || file.can_undo || !file.undone.is_empty();
        let is_open = self.add_line(section, level, |is_open| Line {
            what: What::Outcome {
                tone: file.tone,
                is_known: true,
            },
            tool,
            keeps_words: true,
            ..files::line(&file.name, note, can_open.then_some(is_open))
        });
        if !is_open {
            return;
        }
        let mut details = Vec::new();
        // Those that somebody can take back one by one, and whether there are others.
        let (mut changes, mut has_more) = (Vec::new(), false);
        for (index, difference) in file.differences.iter().enumerate() {
            if !difference.by.is_empty() {
                details.push(Detail::Caption(said(&difference.by)));
            }
            let diff = match (&difference.diff, &difference.content) {
                (Some(diff), _) => Ok(diff.into()),
                (None, Some(content)) => self.load(content, "What's different"),
                (None, None) => continue,
            };
            match diff {
                Ok(diff) if difference.can_undo => {
                    let all = undo::changes(index, &diff);
                    changes.extend(all.iter().map(|(part, _)| part.clone()));
                    details.extend(rows_of(all, &about));
                }
                Ok(diff) => {
                    details.extend(Detail::of_diff(files::difference(&file.name, &diff)));
                }
                Err(instead) => {
                    has_more |= difference.can_undo;
                    details.push(*instead);
                }
            }
        }
        let has_others = !file.differences.is_empty();
        let rows = [
            (EARLIER, about.earlier(has_others)),
            (WHOLE, about.whole(&changes, has_more)),
        ];
        for (number, offer) in rows {
            if let Some(offer) = offer {
                self.add_detail(section, number, level + 1, Detail::Undo(offer.into()));
            }
        }
        self.add_details(section, level + 1, details);
    }

    fn add_check(&mut self, check: &Check, section: Section, level: u8) {
        let can_open = !check.details.is_empty() || check.output.is_some();
        let is_open = self.add_line(section, level, |is_open| Line {
            what: What::Outcome {
                tone: check.tone,
                is_known: true,
            },
            tool: Tool::Command,
            title: Rich::title(&safe::code_line(&check.name)),
            code: Some(0),
            keeps_end: false,
            note: plain(&check.note),
            keeps_words: true,
            time: check.took.map(Time::Took),
            is_open: can_open.then_some(is_open),
        });
        if !is_open {
            return;
        }
        let details = check.details.iter();
        let mut details: Vec<_> = details.map(|it| Detail::Note(said(it))).collect();
        let is_unfolded = (self.around.is_open)(Place::Detail(section, FOLD));
        match check.output.as_ref().map(|it| self.load(it, "The output")) {
            Some(Ok(text)) => {
                let output = call::output(&text, |_| is_unfolded);
                details.extend(
                    output
                        .into_iter()
                        .filter_map(|(.., content)| match content {
                            Content::Detail(detail) => Some(detail),
                            _ => None,
                        }),
                );
            }
            Some(Err(instead)) => details.push(*instead),
            None => {}
        }
        self.add_details(section, level + 1, details);
    }

    fn load(&mut self, content: &ContentRef, what: &str) -> Result<Cow<'_, str>, Box<Detail>> {
        let (nonce, size) = (content.nonce.as_deref(), content.size_hint);
        call::loaded(self.around.contents.get(&content.uri, nonce, size), what)
    }

    fn add_session(&mut self, session: &WholeSession, level: u8) {
        let count = |count: u64| usize::try_from(count).unwrap_or(usize::MAX);
        let title = format!(
            "{}: {}  {}",
            match self.around.is_last {
                true => "All changes of this session",
                false => "All changes of this session up to here",
            },
            words::count(count(session.files), "file", "files"),
            words::changed(count(session.added), count(session.removed)),
        );
        let is_open = self.add_line(Section::Rest, level, |is_open| of_several(&title, is_open));
        if !is_open {
            return;
        }
        let (contents, version) = (&mut self.around.contents, self.around.version);
        match List::of(contents.get(&session.list, version, None)) {
            List::There(changes) => self.add_list(&changes, Section::EntryOfSession, level + 1),
            List::Coming => self.add_details(Section::Rest, level + 1, vec![call::note(LOADING)]),
            List::Missing(instead) => self.add_details(Section::Rest, level + 1, vec![instead]),
        }
    }
}

/// The box with changes that somebody can take back, each below the row for that.
fn rows_of(changes: Vec<(Part, &str)>, file: &undo::File) -> Vec<Detail> {
    let mut rows = Vec::new();
    let last = changes.len().saturating_sub(1);
    for (index, (part, text)) in changes.into_iter().enumerate() {
        let (has_gap, pieces) = files::change(&file.file.name, text);
        let is_undone = file.is_undone(&part);
        let mut lines = pieces.iter().flat_map(|piece| &piece.lines);
        let changed = lines.find(|line| line.change != diff::Change::Same);
        let edge = Edge {
            is_first: index == 0,
            has_gap,
            digits: pieces.first().map_or(0, diff::Piece::digits),
            line: changed.and_then(|line| line.new.or(line.old)),
        };
        let offer = Some(file.change(part, edge)).filter(Offer::says_something);
        let has_edge = offer.is_some();
        rows.extend(offer.map(|offer| Detail::Undo(offer.into())));
        let end = pieces.len().saturating_sub(1);
        let pieces = pieces.into_iter().enumerate();
        rows.extend(pieces.map(|(number, piece)| Detail::Diff {
            piece,
            is_first: !has_edge && (index, number) == (0, 0),
            is_last: (index, number) == (last, end),
            is_undone,
            has_copy: (index, number) == (0, 0),
        }));
    }
    rows
}

/// A line that stands for several others.
fn of_several(title: &str, is_open: bool) -> Line {
    Line {
        what: What::Group {
            is_live: false,
            has_problem: false,
        },
        tool: Tool::Other,
        title: Rich::title(title),
        code: None,
        keeps_end: false,
        note: String::new(),
        keeps_words: true,
        time: None,
        is_open: Some(is_open),
    }
}

/// A sentence of the host. It has only one line. If the name of a file has more, that's visible, and the rest
/// of it doesn't look like another sentence.
fn said(text: &str) -> Rich {
    let text = safe::line(&safe::short(text, LONGEST));
    Rich::sentence(&sentence::with_clear_quotes(&text))
}

/// The same for a place where code looks like everything else.
fn plain(text: &str) -> String {
    said(text).text().to_owned()
}
