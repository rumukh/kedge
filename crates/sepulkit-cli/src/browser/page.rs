//! A page as text: what one can read and use there, in few words.
//!
//! Playwright writes a line for each element, and most of them say nothing: a `generic` in a `generic`, the
//! text of a link that's in its name already, addresses. Without that, real pages get three to five times
//! shorter. Everything that one can use keeps its reference.
//!
//! Strangers write pages. So whatever is in a line, it always starts with `- `, and nothing that Sepulkit
//! says itself does.

use std::{borrow::Cow, collections::HashSet, fmt::Write as _, mem};

use similar::{Algorithm, ChangeTag, TextDiff};

use crate::web::one_line;

/// Elements further inside count as if they were here. A page could have any depth.
const DEEPEST: usize = 100;

/// If a page is too long, no part of it gets less than this, in bytes. Then some aren't there at all.
const LEAST: usize = 100;

/// For the line that says how many aren't there.
const MORE: usize = 24;

/// So many lines around a found one are shown, too. They say what it's about.
const AROUND: usize = 3;

/// So many lines of something that's gone are shown.
const GONE: usize = 4;

/// An item with more in it than this isn't one line any more.
const MOST_IN_ITEM: usize = 8;
/// An element as Playwright has it.
#[derive(Debug, Default)]
struct Element {
    role: String,
    name: String,
    /// Such as `disabled`.
    states: Vec<String>,
    reference: Option<String>,
    /// Of a heading.
    level: Option<u8>,
    has_hand: bool,
    text: String,
    inside: Vec<Element>,
}

/// Something in a line.
#[derive(Clone, Debug, Default)]
struct Piece {
    role: Option<String>,
    name: String,
    /// Its states, and its reference if one can use it.
    marks: Vec<String>,
    text: String,
}

/// Something with a line of its own, and what's in it.
#[derive(Clone, Debug, Default)]
struct Line {
    pieces: Vec<Piece>,
    between: &'static str,
    /// Of the whole part. It's only shown if some of that is missing.
    reference: Option<String>,
    /// If it's a heading. The highest is 1.
    level: Option<u8>,
    /// Whether something has already been taken out of it.
    is_cut: bool,
    inside: Vec<Line>,
}

pub struct View(Vec<Line>);

/// What a step has done to a page.
#[derive(Debug, PartialEq)]
pub enum Changes {
    None,
    /// In lines that start with `+`, `-` or a space.
    Some(String),
    /// It's another page, or nearly.
    Most,
}

impl View {
    /// Reads what Playwright has written.
    pub fn read(snapshot: &str) -> Self {
        let mut lines = Vec::new();
        for element in elements(snapshot) {
            // A page can offer tools to agents. Clicks do as well, and need no words of a stranger.
            if element.role != "webmcp" {
                element.show(false, &mut lines);
            }
        }
        Self(without_labels(lines))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// If this is only a box that one can check, whether it is.
    pub fn is_checked(&self) -> Option<bool> {
        let [line] = &self.0[..] else {
            return None;
        };
        let piece = line.pieces.first()?;
        let role = piece.role.as_deref()?;
        let has = |mark: &str| piece.marks.iter().any(|it| it == mark);
        let is_known = ["checkbox", "radio", "switch"].contains(&role) && !has("checked=mixed");
        is_known.then(|| has("checked"))
    }

    /// All of it.
    pub fn whole(&self) -> String {
        let mut text = String::new();
        for line in &self.0 {
            Full::new(line).write(0, &mut text);
        }
        text
    }

    /// As much as fits into so many bytes, and whether that's all. If it isn't, each part of the page gets its
    /// share, so that the end is there as well.
    pub fn short(&self, room: usize) -> (String, bool) {
        let lines: Vec<_> = self.0.iter().map(Full::new).collect();
        let mut short = Short::default();
        short.add(&lines, 0, room);
        cut(&mut short.text, room);
        (short.text, !short.is_cut)
    }
    /// What has this text, with what it's in and what's around it.
    pub fn find(&self, text: &str) -> Self {
        Self(found_in(&self.0, &text.to_lowercase()))
    }

    /// How many lines have this text.
    pub fn count(&self, text: &str) -> usize {
        fn count(lines: &[Line], text: &str) -> usize {
            let counts = lines
                .iter()
                .map(|line| usize::from(line.has(text)) + count(&line.inside, text));
            counts.sum()
        }
        count(&self.0, &text.to_lowercase())
    }

    /// What's different now, in at most so many bytes.
    pub fn changes_since(&self, before: &View, room: usize) -> Changes {
        let (old, new) = (before.whole(), self.whole());
        if old == new {
            return Changes::None;
        }
        let diff = TextDiff::configure()
            .algorithm(Algorithm::Patience)
            .diff_lines(&old, &new);
        let mut changed = Changed::default();
        let mut stays = 0;
        for change in diff.iter_all_changes() {
            stays += usize::from(change.tag() == ChangeTag::Equal);
            changed.add(change.tag(), change.value().trim_end_matches('\n'));
        }
        let mut text = changed.end();
        // Then it's shorter and clearer to show the page as it is now.
        if stays * 2 < new.lines().count() || text.len() > new.len() {
            return Changes::Most;
        }
        if cut(&mut text, room) {
            text.push_str("  - …\n");
        }
        Changes::Some(text)
    }
}

/// Leaves only whole lines. Returns whether something is missing now.
fn cut(text: &mut String, room: usize) -> bool {
    let is_too_long = text.len() > room;
    if is_too_long {
        let end = text.floor_char_boundary(room);
        text.truncate(text[..end].rfind('\n').map_or(0, |at| at + 1));
    }
    is_too_long
}

/// Collects the lines that have changed, each with what it's in.
#[derive(Default)]
struct Changed<'a> {
    text: String,
    /// The way to the last line, and whether each part of it is shown already.
    way: Vec<(&'a str, bool)>,
    gone: usize,
}

impl<'a> Changed<'a> {
    fn add(&mut self, tag: ChangeTag, line: &'a str) {
        self.way.truncate(depth_of(line));
        if tag != ChangeTag::Delete {
            self.end_gone();
        }
        let sign = match tag {
            ChangeTag::Equal => {
                self.way.push((line, false));
                return;
            }
            ChangeTag::Insert => '+',
            ChangeTag::Delete => {
                self.gone += 1;
                if self.gone > GONE {
                    return;
                }
                '-'
            }
        };
        for (part, is_shown) in &mut self.way {
            if !mem::replace(is_shown, true) {
                let _ = writeln!(self.text, "  {part}");
            }
        }
        let _ = writeln!(self.text, "{sign} {line}");
        if tag == ChangeTag::Insert {
            self.way.push((line, true));
        }
    }

    fn end_gone(&mut self) {
        if self.gone > GONE {
            let _ = writeln!(self.text, "- - … {} more", self.gone - GONE);
        }
        self.gone = 0;
    }

    fn end(mut self) -> String {
        self.end_gone();
        self.text
    }
}

fn depth_of(line: &str) -> usize {
    (line.len() - line.trim_start_matches(' ').len()) / 2
}

/// Reads the lines of a snapshot. Each is an element, or something about the one that it's in.
fn elements(snapshot: &str) -> Vec<Element> {
    fn close(open: &mut Vec<Element>) {
        if let Some(done) = open.pop()
            && let Some(around) = open.last_mut()
        {
            around.inside.push(done);
        }
    }
    let mut open = vec![Element::default()];
    for line in snapshot.lines() {
        let Some(content) = line.trim_start_matches(' ').strip_prefix("- ") else {
            continue;
        };
        while open.len() > depth_of(line).min(DEEPEST) + 1 {
            close(&mut open);
        }
        open.push(Element::read(content));
    }
    while open.len() > 1 {
        close(&mut open);
    }
    open.pop().map(|page| page.inside).unwrap_or_default()
}

/// A line is `link "Home" [ref=e4] [cursor=pointer]: text`. The text may be in quotes, and all before it, too.
fn split(line: &str) -> (Cow<'_, str>, &str) {
    let Some(quoted) = line.strip_prefix('\'') else {
        return match line.split_once(": ") {
            Some((start, text)) => (Cow::Borrowed(start), text),
            None => (Cow::Borrowed(line.strip_suffix(':').unwrap_or(line)), ""),
        };
    };
    // Two of them stand for one.
    let mut end = 0;
    while let Some(at) = quoted[end..].find('\'') {
        end += at;
        if !quoted[end + 1..].starts_with('\'') {
            break;
        }
        end += 2;
    }
    let (start, rest) = quoted.split_at(end);
    let text = rest.strip_prefix("': ").unwrap_or_default();
    (Cow::Owned(start.replace("''", "'")), text)
}

/// Everything that breaks a line becomes a space.
fn without_quotes(text: &str) -> String {
    let inside = text.strip_prefix('"').and_then(|it| it.strip_suffix('"'));
    let Some(inside) = inside else {
        return one_line(text);
    };
    let mut plain = String::with_capacity(inside.len());
    let mut rest = inside.chars();
    while let Some(c) = rest.next() {
        if c != '\\' {
            plain.push(c);
            continue;
        }
        match rest.next() {
            Some('n' | 'r' | 't' | 'b' | 'f') => plain.push(' '),
            // A control character, with two more digits.
            Some('x') => {
                rest.nth(1);
                plain.push(' ');
            }
            other => plain.extend(other),
        }
    }
    one_line(&plain)
}

impl Element {
    fn read(line: &str) -> Self {
        let (start, text) = split(line);
        let (role, mut rest) = start.split_once(' ').unwrap_or((&start, ""));
        let mut element = Self {
            role: role.to_owned(),
            text: without_quotes(text),
            ..Self::default()
        };
        if rest.starts_with('"') {
            let mut names = serde_json::Deserializer::from_str(rest).into_iter::<String>();
            if let Some(Ok(name)) = names.next() {
                rest = &rest[names.byte_offset()..];
                // With other quotes, no name can look as if it had ended.
                element.name = one_line(&name).replace('"', "'");
            }
        }
        for mark in rest.split('[').skip(1) {
            let mark = mark.trim_end().trim_end_matches(']');
            match mark.split_once('=').unwrap_or((mark, "")) {
                ("ref", reference) => element.reference = Some(reference.to_owned()),
                ("cursor", "pointer") => element.has_hand = true,
                ("level", level) => element.level = level.parse().ok(),
                // The first one changes with every step, and the others say little.
                ("active" | "aria-hidden" | "box" | "cursor", _) => {}
                _ => element.states.push(mark.to_owned()),
            }
        }
        element
    }

    /// Adds its lines. `is_in_link` if a click goes to something around it anyway.
    fn show(mut self, is_in_link: bool, lines: &mut Vec<Line>) {
        let address = self.take_address();
        let kind = Kind::of(&self.role);
        let is_link = kind.is_control() || self.has_hand && !is_in_link;
        let is_prose = self.inside.iter().any(|it| it.role == "text");

        let mut inside = Vec::new();
        for element in mem::take(&mut self.inside) {
            let before = inside.len();
            element.show(is_link || is_in_link, &mut inside);
            // Otherwise, nobody would know which column is the empty one.
            if kind == Kind::Row && inside.len() == before {
                inside.push(Line::default());
            }
        }
        while inside.last().is_some_and(Line::is_blank) {
            inside.pop();
        }
        let mut inside = without_labels(inside);
        if kind.is_control() && !self.name.is_empty() {
            let name = words(&self.name);
            inside.retain(|line| !line.is_said_by(&name));
            // In a field, it's what somebody has written there.
            if kind == Kind::Button && name.contains(&words(&self.text)) {
                self.text.clear();
            }
        }
        if kind.is_control() && self.text.is_empty() && inside.iter().all(Line::is_plain) {
            let said = inside.drain(..).map(|line| line.said()).collect::<Vec<_>>();
            match kind == Kind::Button && self.name.is_empty() {
                true => self.name = said.join(" "),
                false => self.text = said.join(" "),
            }
        }

        // The name of a cell or a row is only what's in it.
        if kind == Kind::Row || kind == Kind::Cell && !inside.is_empty() {
            self.name.clear();
        } else if kind == Kind::Cell && self.text.is_empty() {
            self.text = mem::take(&mut self.name);
        }
        if is_link {
            self.states.extend(self.reference.clone());
            let says_nothing = self.name.is_empty() && self.text.is_empty() && inside.is_empty();
            if let Some(address) = address.filter(|it| says_nothing && !it.is_empty()) {
                self.text = format!("to {address}");
            }
        }
        self.place(kind, is_prose, inside, lines);
    }

    /// Where it leads. Nothing else that's said about an element matters here.
    fn take_address(&mut self) -> Option<String> {
        let is_about_it = |it: &mut Element| it.role.starts_with('/');
        let about: Vec<_> = self.inside.extract_if(.., is_about_it).collect();
        let address = about.into_iter().find(|it| it.role == "/url");
        address.map(|it| it.text)
    }

    /// Puts it into one line with what's in it, or above that. If it says nothing itself, only that is there.
    fn place(self, kind: Kind, is_prose: bool, mut inside: Vec<Line>, lines: &mut Vec<Line>) {
        let says_something =
            !(self.name.is_empty() && self.text.is_empty() && self.states.is_empty());
        if !says_something && inside.is_empty() {
            return;
        }
        let has_role = match kind {
            Kind::Button | Kind::Field | Kind::Heading | Kind::Part => true,
            Kind::Group => !self.name.is_empty(),
            Kind::Row | Kind::Cell | Kind::Item | Kind::Paragraph | Kind::Plain => false,
        };
        let mut own = Piece {
            role: has_role.then_some(self.role),
            name: self.name,
            marks: self.states,
            text: self.text,
        };
        let mut line = Line {
            between: match kind {
                Kind::Row | Kind::Field => " | ",
                Kind::Item if !is_prose => " | ",
                _ => " ",
            },
            reference: self.reference,
            level: (kind == Kind::Heading).then_some(self.level.unwrap_or(2)),
            ..Line::default()
        };
        let can_be_one_line = match kind {
            Kind::Row | Kind::Cell | Kind::Paragraph | Kind::Heading => true,
            Kind::Item => is_prose || inside.len() <= MOST_IN_ITEM,
            // One can choose among these.
            Kind::Field => inside.iter().all(Line::is_option),
            Kind::Button | Kind::Group | Kind::Part | Kind::Plain => inside.is_empty(),
        };
        let is_simple = |line: &Line| line.inside.is_empty() && line.level.is_none();
        if can_be_one_line && inside.iter().all(is_simple) {
            if kind == Kind::Heading && !inside.is_empty() {
                // What's in it says the same, and has a reference.
                own.name.clear();
            }
            line.pieces
                .extend((has_role || says_something).then_some(own));
            line.pieces
                .extend(inside.into_iter().flat_map(Line::into_pieces));
            lines.push(line);
            return;
        }
        // The caption of a table is its name, for example.
        inside.retain(|line| !line.is_blank() && line.only_text() != Some(&own.name));
        // Several things that belong together.
        let is_group = matches!(kind, Kind::Row | Kind::Item) && inside.len() > 1;
        if has_role || says_something || is_group {
            if !says_something && is_group {
                let name = if kind == Kind::Row { "row" } else { "item" };
                own.role = Some(name.into());
            }
            line.pieces.push(own);
            line.inside = inside;
            lines.push(line);
        } else {
            lines.append(&mut inside);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// What one can click on.
    Button,
    /// What one can fill in.
    Field,
    Heading,
    /// Says where on the page one is.
    Part,
    /// The same if it has a name.
    Group,
    Row,
    Cell,
    Item,
    Paragraph,
    /// Its name and its text are all there is to say.
    Plain,
}

impl Kind {
    fn of(role: &str) -> Self {
        match role {
            "link" | "button" | "checkbox" | "radio" | "switch" | "tab" | "menuitem"
            | "menuitemcheckbox" | "menuitemradio" | "option" | "treeitem" => Self::Button,
            "textbox" | "searchbox" | "combobox" | "listbox" | "slider" | "spinbutton" => {
                Self::Field
            }
            "heading" => Self::Heading,
            "row" => Self::Row,
            "cell" | "gridcell" | "columnheader" | "rowheader" => Self::Cell,
            "listitem" => Self::Item,
            "paragraph" | "caption" | "term" | "definition" | "blockquote" => Self::Paragraph,
            "generic" | "text" | "strong" | "emphasis" | "code" | "time" | "mark" | "rowgroup"
            | "superscript" | "subscript" | "insertion" | "deletion" | "separator" => Self::Plain,
            "list" | "table" | "grid" | "group" | "article" | "figure" | "region" | "img"
            | "document" | "toolbar" | "radiogroup" => Self::Group,
            _ => Self::Part,
        }
    }

    fn is_control(self) -> bool {
        matches!(self, Self::Button | Self::Field)
    }
}

impl Line {
    /// An empty cell.
    fn is_blank(&self) -> bool {
        self.pieces.is_empty()
    }

    fn into_pieces(mut self) -> Vec<Piece> {
        if self.is_blank() {
            return vec![Piece::default()];
        }
        if self.is_option() {
            self.pieces[0].role = None;
        }
        self.pieces
    }

    fn has_role(&self, role: &str) -> bool {
        let piece = self.pieces.first();
        piece.is_some_and(|piece| piece.role.as_deref() == Some(role))
    }

    fn is_option(&self) -> bool {
        self.has_role("option") && self.inside.is_empty()
    }

    /// Whether there's nothing in it but words.
    fn is_plain(&self) -> bool {
        self.inside.is_empty() && self.pieces.iter().all(|piece| piece.marks.is_empty())
    }

    /// These words.
    fn said(self) -> String {
        let pieces = self.pieces.into_iter();
        let words = pieces.flat_map(|piece| [piece.name, piece.text]);
        let words: Vec<_> = words.filter(|words| !words.is_empty()).collect();
        words.join(" ")
    }

    /// The text, if there's nothing else.
    fn only_text(&self) -> Option<&str> {
        let [piece] = &self.pieces[..] else {
            return None;
        };
        let has_more = piece.role.is_some() || !piece.name.is_empty();
        (!has_more && self.is_plain()).then_some(&piece.text)
    }

    /// The name of what one can use here.
    fn name(&self) -> Option<&str> {
        let piece = self.pieces.first()?;
        (!piece.marks.is_empty() && !piece.name.is_empty()).then_some(&piece.name)
    }

    /// Whether these words have all of it. Then nobody misses it.
    fn is_said_by(&self, name: &str) -> bool {
        let is_said = |piece: &Piece| {
            let texts = [&piece.name, &piece.text];
            piece.marks.is_empty() && texts.iter().all(|text| name.contains(&words(text)))
        };
        self.pieces.iter().all(is_said) && self.inside.iter().all(|line| line.is_said_by(name))
    }

    fn has(&self, text: &str) -> bool {
        let has = |place: &String| place.to_lowercase().contains(text);
        let mut pieces = self.pieces.iter();
        pieces.any(|piece| has(&piece.name) || has(&piece.text))
    }

    /// Its text in about so many bytes.
    fn write(&self, room: usize) -> String {
        let mut text = String::new();
        for (at, piece) in self.pieces.iter().enumerate() {
            let left = room.saturating_sub(text.len());
            if at > 0 {
                text.push_str(self.between);
                if left < MORE {
                    let _ = write!(text, "… {} more", self.pieces.len() - at);
                    break;
                }
            }
            text.push_str(&piece.write(left));
        }
        if self.is_cut {
            self.write_cut(&mut text);
        }
        text
    }

    /// Says that something in it is missing, and how to get that.
    fn write_cut(&self, text: &mut String) {
        let is_known = |it: &&String| self.pieces.iter().any(|piece| piece.marks.contains(it));
        if let Some(reference) = self.reference.as_ref().filter(|it| !is_known(it)) {
            let _ = write!(text, " [{reference}]");
        }
        text.push_str(" …");
    }
}

impl Piece {
    fn write(&self, room: usize) -> String {
        let mut start: Vec<Cow<str>> = Vec::new();
        start.extend(self.role.as_deref().map(Cow::Borrowed));
        if !self.name.is_empty() {
            start.push(format!("\"{}\"", shorten(&self.name, room)).into());
        }
        let marks = self.marks.iter().map(|mark| format!("[{mark}]").into());
        start.extend(marks);
        let start = start.join(" ");
        let text = shorten(&self.text, room.saturating_sub(start.len()));
        match (start.is_empty(), text.is_empty()) {
            (true, _) => text.into_owned(),
            (_, true) => start,
            _ => format!("{start}: {text}"),
        }
    }
}

/// At least a few words stay.
fn shorten(text: &str, room: usize) -> Cow<'_, str> {
    let room = room.max(40);
    if text.len() <= room {
        return text.into();
    }
    let end = text.floor_char_boundary(room);
    format!("{}…", text[..end].trim_end()).into()
}
/// Only its letters and numbers.
fn words(text: &str) -> String {
    let words = text.split(|c: char| !c.is_alphanumeric());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ").to_lowercase()
}

/// Without the texts that are the name of what's next to them, such as the label of a field.
fn without_labels(mut lines: Vec<Line>) -> Vec<Line> {
    let is_label = |at: &usize| {
        let around = [at.checked_sub(1), Some(at + 1)].into_iter().flatten();
        let mut names = around.filter_map(|at| lines.get(at)?.name());
        let text = lines[*at].only_text();
        text.is_some_and(|text| names.any(|name| name == text))
    };
    let labels: HashSet<usize> = (0..lines.len()).filter(is_label).collect();
    let mut places = 0..;
    lines.retain(|_| places.next().is_none_or(|at| !labels.contains(&at)));
    lines
}

/// A line with all of its text, and how much room it takes together with what's in it.
struct Full<'a> {
    line: &'a Line,
    text: String,
    inside: Vec<Full<'a>>,
    /// Without the spaces in front of the lines.
    bytes: usize,
    count: usize,
}

impl<'a> Full<'a> {
    fn new(line: &'a Line) -> Self {
        let text = line.write(usize::MAX);
        let inside: Vec<_> = line.inside.iter().map(Full::new).collect();
        let bytes = inside.iter().map(|it| it.bytes + 2 * it.count);
        Self {
            line,
            // And `- `, and the end of the line.
            bytes: text.len() + 3 + bytes.sum::<usize>(),
            count: 1 + inside.iter().map(|it| it.count).sum::<usize>(),
            text,
            inside,
        }
    }

    fn size(&self, depth: usize) -> usize {
        self.bytes + 2 * depth * self.count
    }

    fn write(&self, depth: usize, text: &mut String) {
        add_line(text, depth, &self.text);
        self.inside.iter().for_each(|it| it.write(depth + 1, text));
    }
}

fn add_line(text: &mut String, depth: usize, line: &str) {
    let _ = writeln!(text, "{}- {line}", "  ".repeat(depth));
}

fn size_of(lines: &[Full], depth: usize) -> usize {
    lines.iter().map(|line| line.size(depth)).sum()
}

/// A line, or a heading with everything until the next one like it.
struct Block<'a> {
    first: &'a Full<'a>,
    below: &'a [Full<'a>],
}

impl<'a> Block<'a> {
    fn all_of(mut lines: &'a [Full<'a>]) -> Vec<Self> {
        let mut all = Vec::new();
        while let Some((first, rest)) = lines.split_first() {
            let end = first.line.level.map_or(0, |level| {
                let is_next = |it: &Full| it.line.level.is_some_and(|other| other <= level);
                rest.iter().position(is_next).unwrap_or(rest.len())
            });
            let (below, rest) = rest.split_at(end);
            all.push(Self { first, below });
            lines = rest;
        }
        all
    }

    fn size(&self, depth: usize) -> usize {
        self.first.size(depth) + size_of(self.below, depth)
    }

    /// What people have come for gets more than what's around it.
    fn weight(&self) -> usize {
        let mut roles = ["main", "dialog", "alertdialog"].iter();
        if roles.any(|role| self.first.line.has_role(role)) {
            3
        } else {
            1
        }
    }
}

/// How much room each of them gets. None gets more than it needs, and those that need more share the rest. If
/// that's too little for them, only the first ones get some.
fn shares(blocks: &[Block], sizes: &[usize], room: usize) -> Vec<usize> {
    let weights: Vec<usize> = blocks.iter().map(Block::weight).collect();
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|at| sizes[*at] / weights[*at]);
    let (mut left, mut weight) = (room, weights.iter().sum::<usize>());
    let mut each = None;
    for at in order {
        if sizes[at] > left / weight * weights[at] {
            each = Some(left / weight);
            break;
        }
        left -= sizes[at];
        weight -= weights[at];
    }
    let Some(each) = each else {
        return sizes.to_vec();
    };
    let most = |weight: &usize| each.max(LEAST) * weight;
    let wanted = sizes.iter().zip(&weights);
    let mut wanted: Vec<usize> = wanted.map(|(size, it)| most(it).min(*size)).collect();
    if each < LEAST {
        let mut left = room.saturating_sub(MORE);
        for share in &mut wanted {
            if *share > left {
                left = 0;
                *share = 0;
            }
            left -= *share;
        }
    }
    wanted
}

/// A page that has to become shorter.
#[derive(Default)]
struct Short {
    text: String,
    is_cut: bool,
}

impl Short {
    fn add(&mut self, lines: &[Full], depth: usize, room: usize) {
        let blocks = Block::all_of(lines);
        let sizes: Vec<_> = blocks.iter().map(|block| block.size(depth)).collect();
        let mut hidden = 0;
        for ((block, size), share) in blocks.iter().zip(&sizes).zip(shares(&blocks, &sizes, room)) {
            if share >= *size {
                block.first.write(depth, &mut self.text);
                let below = block.below.iter();
                below.for_each(|line| line.write(depth, &mut self.text));
            } else if share > 0 {
                self.add_part(block, depth, share);
            } else {
                hidden += 1 + block.below.len();
            }
        }
        self.say_more(depth, hidden);
    }

    fn say_more(&mut self, depth: usize, count: usize) {
        if count > 0 {
            self.is_cut = true;
            add_line(&mut self.text, depth, &format!("… {count} more"));
        }
    }

    fn add_part(&mut self, block: &Block, depth: usize, room: usize) {
        self.is_cut = true;
        let Block { first, below } = block;
        let (inside, after) = (size_of(&first.inside, depth + 1), size_of(below, depth));
        let own = match inside + after {
            0 => room,
            _ => room / 2,
        };
        let mut text = first.line.write(own.saturating_sub(2 * depth + 3));
        let left = room.saturating_sub(text.len() + 2 * depth + 3);
        let for_inside = match after {
            0 => left,
            _ => left
                .min(inside)
                .min((left / 2).max(left.saturating_sub(after))),
        };
        let has_room = for_inside >= inside.min(LEAST / 2);
        if inside > for_inside {
            first.line.write_cut(&mut text);
            if has_room {
                // The line that says how much is missing is enough.
                text.truncate(text.len() - " …".len());
            }
        }
        add_line(&mut self.text, depth, &text);
        if has_room {
            self.add(&first.inside, depth + 1, for_inside);
        }
        let left = left.saturating_sub(for_inside);
        match left >= after.min(LEAST / 2) {
            true => self.add(below, depth, left),
            false => self.say_more(depth, below.len()),
        }
    }
}
fn found_in(lines: &[Line], text: &str) -> Vec<Line> {
    let found = lines.iter().map(|line| {
        // What's in a found line belongs to it.
        if line.has(text) {
            return Some(line.clone());
        }
        let inside = found_in(&line.inside, text);
        (!inside.is_empty()).then(|| Line {
            inside,
            ..line.clone()
        })
    });
    let mut found: Vec<_> = found.collect();
    let places: Vec<usize> = (0..found.len()).filter(|at| found[*at].is_some()).collect();
    for place in places {
        for at in place.saturating_sub(AROUND)..(place + AROUND + 1).min(lines.len()) {
            found[at].get_or_insert_with(|| Line {
                is_cut: !lines[at].inside.is_empty(),
                inside: Vec::new(),
                ..lines[at].clone()
            });
        }
    }
    found.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests;
