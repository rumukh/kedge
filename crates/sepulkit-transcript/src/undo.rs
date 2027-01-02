//! What an agent has changed in a file can be taken back, and put back again. The host does that, see [`UNDO`]. In here is
//! what somebody can want, and what has come of it.
//!
//! [`UNDO`]: sepulkit_link::changes::UNDO

use ahp_types::common::Uri;
use sepulkit_link::changes::{ChangedFile, Part, Undid, Undo, Undone};

use crate::{document::Key, rich::Rich, safe, sentence, words};

const TAKE_BACK: &str = "Take back";
const PUT_BACK: &str = "Put back";

/// A row where somebody can take something back, or put it back again.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    /// It's the upper edge of the change that it's about. `None` if it's about the whole file.
    pub edge: Option<Edge>,
    /// What's taken back at the moment.
    pub done: Option<String>,
    /// What the button says. `None` if there's nothing that this user could do here.
    pub button: Option<String>,
    /// What stays as it is.
    pub hint: &'static str,
    pub state: State,
    /// The list that it's in is out of date, and the new one is still on its way.
    pub is_old: bool,
    undo: Undo,
}

/// Where a change begins, in the box with all changes of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    /// The box begins here, too.
    pub is_first: bool,
    /// The file has more lines before this one.
    pub has_gap: bool,
    /// How many digits the numbers of the lines below it have.
    pub digits: usize,
    /// The first line that's different.
    pub line: Option<u32>,
}

/// How it goes with what somebody has wanted there.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Ready,
    /// The host is at it.
    UnderWay,
    /// The host has done it, and says this. The second one is where the list is that knows it.
    Done(Rich, Option<Uri>),
    /// It isn't certain that all of it was the agent. So somebody has to want it all the same.
    Asks(Rich),
    /// Nothing has happened, and this is why.
    Stopped(Rich),
}

/// What the host has to do, and for which row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Order {
    pub(crate) key: Key,
    pub(crate) undo: Undo,
}

impl Order {
    /// What the host gets to know. `session` is its channel.
    pub fn params(&self, session: Uri) -> Undo {
        Undo {
            channel: session,
            ..self.undo.clone()
        }
    }
}

impl State {
    pub(crate) fn of(answer: Result<Undid, String>) -> Self {
        let says = |text: &str| Rich::sentence(&sentence::with_clear_quotes(&safe::message(text)));
        match answer {
            Ok(Undid::Done { text, list }) => Self::Done(says(&text), list),
            Ok(Undid::Asks { text }) => Self::Asks(says(&text)),
            Ok(Undid::Stopped { text, .. }) => Self::Stopped(says(&text)),
            Err(problem) => Self::Stopped(Rich::literal(&safe::message(&problem))),
        }
    }

    /// What the host says about it.
    pub fn text(&self) -> Option<&Rich> {
        match self {
            Self::Done(text, _) | Self::Asks(text) | Self::Stopped(text) => Some(text),
            Self::Ready | Self::UnderWay => None,
        }
    }

    /// Whether it still counts as soon as this is the list. Everything else was about the last one.
    pub(crate) fn is_about(&self, list: &str) -> bool {
        match self {
            Self::UnderWay => true,
            Self::Done(_, new) => new.as_deref() == Some(list),
            Self::Ready | Self::Asks(_) | Self::Stopped(_) => false,
        }
    }
}

impl Offer {
    /// What the button is called for people who can't see what's around it.
    pub fn name(&self) -> Option<String> {
        let button = self.button.as_ref()?;
        Some(match self.edge.and_then(|edge| edge.line) {
            Some(line) => format!("{button} the change at line {line}"),
            None => button.clone(),
        })
    }

    /// Otherwise, it would only be an empty line.
    pub(crate) fn says_something(&self) -> bool {
        let has_gap = self.edge.is_some_and(|edge| edge.has_gap);
        has_gap || self.done.is_some() || self.button.is_some()
    }

    /// Whether its buttons count at the moment.
    pub fn is_ready(&self) -> bool {
        !self.is_old && self.state != State::UnderWay
    }

    /// What the host has to do if somebody presses the button, or if they say that they want it all the same.
    pub(crate) fn order(&self, is_sure: bool) -> Option<Undo> {
        let can_press = self.is_ready() && matches!(self.state, State::Asks(_)) == is_sure;
        (can_press && self.button.is_some()).then(|| Undo {
            is_sure,
            ..self.undo.clone()
        })
    }
}

/// A file of the list, for somebody who wants to take something back in it.
#[derive(Clone, Copy)]
pub(crate) struct File<'a> {
    pub file: &'a ChangedFile,
    pub turn: &'a str,
    pub is_view_only: bool,
}

impl File<'_> {
    fn offer(
        &self,
        edge: Option<Edge>,
        undone: Option<(&Undone, String)>,
        button: Option<String>,
    ) -> Offer {
        let id = undone.as_ref().map(|(undone, _)| undone.id.clone());
        Offer {
            edge,
            hint: match undone {
                Some(_) => "What others have changed in the meantime stays.",
                None => {
                    "What was there before this turn stays, and so does what others have changed since."
                }
            },
            done: undone.map(|(_, done)| done),
            button: button.filter(|_| !self.is_view_only),
            state: State::Ready,
            is_old: false,
            undo: Undo {
                turn: Some(self.turn.to_owned()),
                file: self.file.name.clone(),
                puts_back: id.is_some(),
                undone: id,
                ..Undo::default()
            },
        }
    }

    pub fn is_undone(&self, part: &Part) -> bool {
        self.file.undone.iter().any(|it| it.parts.contains(part))
    }

    /// For a single change.
    pub fn change(&self, part: Part, edge: Edge) -> Offer {
        let all = &self.file.undone;
        let undone = all.iter().rev().find(|it| it.parts.contains(&part));
        let taken_back = |undone| (undone, "Taken back".to_owned());
        // Changes that have gone together only come back together.
        let can_put_back = undone.is_some_and(|it| it.parts.len() == 1);
        let button = match undone {
            Some(_) => can_put_back.then_some(PUT_BACK),
            None => (self.file.can_undo && !self.is_undone(&part)).then_some(TAKE_BACK),
        };
        let mut offer = self.offer(Some(edge), undone.map(taken_back), button.map(Into::into));
        offer.undo.part = undone.is_none().then_some(part);
        offer
    }

    /// For what was taken back in this file and isn't in any of its differences. That's so if nobody can compare it, or if
    /// the turn has gone on since. `has_others` says whether there's something else to see of the file.
    pub fn earlier(&self, has_others: bool) -> Option<Offer> {
        let mut undone = self.file.undone.iter().rev();
        let undone = undone.find(|it| it.parts.is_empty())?;
        let done = match has_others {
            true => "An earlier change is taken back",
            false => "Taken back",
        };
        Some(self.offer(None, Some((undone, done.into())), Some(PUT_BACK.into())))
    }

    /// For everything that the agent has changed in it. `changes` are those that have a row of their own, and
    /// `has_more` says whether there are others. `None` if nobody needs it, because there's only one. Otherwise it stays
    /// there, whatever somebody takes back, so nothing below it moves.
    pub fn whole(&self, changes: &[Part], has_more: bool) -> Option<Offer> {
        let all = changes.len();
        let several = |count: usize| match count {
            2 if all == 2 => "both changes".to_owned(),
            _ if count == all => format!("all {} changes", words::grouped(count)),
            1 => "the other change".to_owned(),
            _ => format!("the other {} changes", words::grouped(count)),
        };
        let are_back = |count: usize| match count {
            1 => "Taken back".to_owned(),
            2 if all == 2 => "Both changes are taken back".to_owned(),
            _ if count == all => format!("All {} changes are taken back", words::grouped(count)),
            _ => format!("{} changes are taken back", words::grouped(count)),
        };
        // One of them alone has its own row.
        let has_no_row = |it: &&Undone| match &it.parts[..] {
            [] => false,
            [only] => !changes.contains(only),
            _ => true,
        };
        if let Some(undone) = self.file.undone.iter().rev().find(has_no_row) {
            let done = are_back(undone.parts.len());
            return Some(self.offer(None, Some((undone, done)), Some(PUT_BACK.into())));
        }
        let left = changes.iter().filter(|it| !self.is_undone(it)).count();
        let (done, button) = match left {
            _ if has_more => (None, Some(format!("{TAKE_BACK} all changes"))),
            _ if all == 1 => return None,
            0 if all == 0 => (None, Some(TAKE_BACK.to_owned())),
            // Each of them has gone on its own, and only comes back like that.
            0 => (Some(are_back(all)), None),
            left => (None, Some(format!("{TAKE_BACK} {}", several(left)))),
        };
        let mut offer = self.offer(None, None, button.filter(|_| self.file.can_undo));
        offer.done = done;
        offer.says_something().then_some(offer)
    }
}

/// The changes of a difference, each with its lines. They begin with the one that says where it is.
pub(crate) fn changes(difference: usize, diff: &str) -> Vec<(Part, &str)> {
    let mut starts = Vec::new();
    let mut at = 0;
    for line in diff.split_inclusive('\n') {
        // No other line starts with that, because all of them have a sign before them.
        if line.starts_with("@@ ") {
            starts.push(at);
        }
        at += line.len();
    }
    let ends = starts.iter().skip(1).copied().chain([diff.len()]);
    let texts = starts
        .iter()
        .zip(ends)
        .map(|(start, end)| &diff[*start..end]);
    let change = |text: &'_ str| Part {
        difference,
        head: text.split('\n').next().unwrap_or_default().to_owned(),
    };
    texts.map(|text| (change(text), text)).collect()
}
