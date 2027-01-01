//! What has come of a turn: one line about what has changed and what was checked since then, and the list behind it.
//!
//! The list isn't in the chat. Like everything else that can be long, it's loaded when somebody wants to see it.

use std::borrow::Cow;

use ahp_types::state::ContentRef;
use sepulkit_link::changes::{ChangedFile, Changes, Check, Summary, Tone, WholeSession};

use super::row::{Content, Gap, Line, Place, Time, What};
use crate::{
    call::{self, Detail, LOADING, Section, Tool, files},
    contents::{self, Contents},
    rich::Rich,
    safe, sentence, words,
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

#[derive(Clone, PartialEq)]
pub struct Outcome {
    pub summary: Summary,
}

/// A row without its key: where it is, the space above it, and how far it's indented.
pub(super) type Made = (Place, Gap, u8, Content);

enum List {
    Coming,
    There(Box<Changes>),
    Missing(Detail),
}

impl List {
    fn read(address: &str, contents: &mut Contents) -> Self {
        let content = contents.get(address, None, None);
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

impl Outcome {
    /// `is_open` says whether the user has opened a row. `is_last` says whether no turn has come after this one.
    pub(super) fn rows(
        &self,
        contents: &mut Contents,
        is_open: &dyn Fn(Place) -> bool,
        is_last: bool,
    ) -> Vec<Made> {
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
        let list = is_wanted.then(|| List::read(&self.summary.list, contents));
        // By then, nobody is looking any more, whatever the turn or the list says.
        let found = |title: &str, tone| Summary {
            title: title.into(),
            note: String::new(),
            tone,
            is_looking: false,
            ..self.summary.clone()
        };
        let line = match &list {
            Some(List::There(changes)) => match [changes.summary.as_ref(), Some(&self.summary)]
                .into_iter()
                .flatten()
                .find(|summary| !summary.is_looking)
            {
                Some(summary) => line(summary),
                None => line(&found("What has changed", Tone::Quiet)),
            },
            Some(List::Missing(_)) if self.summary.is_looking => line(&found(
                "Sepulkit couldn't find out what has changed",
                Tone::Warning,
            )),
            _ => line(&self.summary),
        };
        let mut rows = Rows {
            contents,
            is_open,
            is_last,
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

struct Rows<'a> {
    contents: &'a mut Contents,
    is_open: &'a dyn Fn(Place) -> bool,
    is_last: bool,
    made: Vec<Made>,
}

impl Rows<'_> {
    /// Returns whether it's open.
    fn add_line(&mut self, section: Section, level: u8, line: impl FnOnce(bool) -> Line) -> bool {
        let place = Place::Detail(section, 0);
        let is_open = (self.is_open)(place);
        let line = Content::Line(line(is_open));
        self.made.push((place, Gap::Tiny, level, line));
        is_open
    }

    /// What's behind the line of this section.
    fn add_details(&mut self, section: Section, level: u8, details: Vec<Detail>) {
        for (number, detail) in (1..).zip(details) {
            let (number, gap) = match &detail {
                Detail::Fold(_) => (FOLD, Gap::None),
                Detail::Code { is_first, .. } | Detail::Diff { is_first, .. } if !is_first => {
                    (number, Gap::None)
                }
                _ => (number, Gap::Small),
            };
            let place = Place::Detail(section, number);
            self.made.push((place, gap, level, Content::Detail(detail)));
        }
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
        let can_open = !file.differences.is_empty();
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
        for difference in &file.differences {
            if !difference.by.is_empty() {
                details.push(Detail::Caption(said(&difference.by)));
            }
            let diff = match (&difference.diff, &difference.content) {
                (Some(diff), _) => Ok(diff.into()),
                (None, Some(content)) => self.load(content, "What's different"),
                (None, None) => continue,
            };
            match diff {
                Ok(diff) => {
                    let pieces = files::difference(&file.name, &diff);
                    let last = pieces.len().saturating_sub(1);
                    let pieces = pieces.into_iter().enumerate();
                    details.extend(pieces.map(|(index, piece)| Detail::Diff {
                        piece,
                        is_first: index == 0,
                        is_last: index == last,
                    }));
                }
                Err(instead) => details.push(*instead),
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
        let is_unfolded = (self.is_open)(Place::Detail(section, FOLD));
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
        call::loaded(self.contents.get(&content.uri, nonce, size), what)
    }

    fn add_session(&mut self, session: &WholeSession, level: u8) {
        let count = |count: u64| usize::try_from(count).unwrap_or(usize::MAX);
        let title = format!(
            "{}: {}  {}",
            match self.is_last {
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
        match List::read(&session.list, self.contents) {
            List::There(changes) => self.add_list(&changes, Section::EntryOfSession, level + 1),
            List::Coming => self.add_details(Section::Rest, level + 1, vec![call::note(LOADING)]),
            List::Missing(instead) => self.add_details(Section::Rest, level + 1, vec![instead]),
        }
    }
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
