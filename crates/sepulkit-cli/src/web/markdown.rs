//! Turns a page into text for agents.
//!
//! It's Markdown, but for reading and searching, and not for drawing the page again:
//!
//! - **Names stay as they are.** With `client\_max\_body`, `rg` wouldn't find anything.
//! - **Links are complete,** so that the next command can open them. But each address comes only once.
//!   Otherwise, it would be half of the text in the documentation of a library.
//! - **What's around the text goes,** such as navigation, if the page says what that is.
//!
//! Strangers have written the page, so nothing in here takes long or needs much memory, whatever they
//! come up with. It's read once, from the start to the end. There's no tree of all elements, and no
//! recursion that could overflow the stack. What's nested too deep is still read, but it isn't
//! indented any further, for example.

use std::{
    borrow::Cow,
    collections::HashSet,
    iter,
    mem::{replace, take},
    ops::Range,
};

use sepulkit_link::text::is_tricky;
use url::{Position, Url};

mod elements;
mod formula;
mod pieces;
#[cfg(test)]
mod tests;

use elements::*;
use formula::Math;
use pieces::{Piece, Pieces, Tag};

/// So many elements with a meaning can be open at the same time.
const DEEPEST: usize = 100;

const MOST_INDENTS: usize = 12;

/// Tables within tables. Old pages use them to put things side by side.
const MOST_TABLES: usize = 6;

/// For a single cell. Any number can be in the page.
const MOST_COLUMNS: usize = 50;

/// In columns. Nobody can read a table that's wider.
const WIDEST: usize = 300;

/// In bytes. A short page can still make a long text, for example with a list around each line of code.
const LARGEST: usize = 10 << 20;

/// The same for everything that was written on the way. What's in a table is written again at its end, and
/// it can be in several of them.
const MOST_WRITTEN: usize = (MOST_TABLES + 2) * LARGEST;

/// In bytes. All addresses in the page can start with this one, so it's written again and again.
const LONGEST_BASE: usize = 2_000;

/// In characters.
const LONGEST_TITLE: usize = 300;

/// In bytes. A table with more in a cell only puts things side by side.
const LARGEST_CELL: usize = 2_000;

/// In bytes. With at least this much in it, what a page calls its main part counts.
const SMALLEST_MAIN: usize = 250;

#[derive(Debug, Default, PartialEq)]
pub struct Page {
    pub title: String,
    pub text: String,
    /// The page only leads to this one.
    pub leads_to: Option<Url>,
    /// It has scripts, so they may be what brings the text.
    pub has_scripts: bool,
    /// The end is missing, because it's too long.
    pub is_cut: bool,
}

/// `address` is where the page is. In `xml`, tags such as `<div/>` are complete. `all` also gives what's
/// around the text.
pub fn from_html(html: &str, xml: bool, address: &Url, all: bool) -> Page {
    let page = read(Pieces::new(html, xml), Writer::new(address, all));
    if !page.text.is_empty() {
        return page;
    }
    // Some pages hide everything until their scripts are there.
    let mut writer = Writer::new(address, all);
    writer.shows_hidden = true;
    read(Pieces::new(html, xml), writer)
}

fn read(pieces: Pieces, mut writer: Writer) -> Page {
    for piece in pieces {
        match piece {
            Piece::Start(tag) => writer.start(&tag),
            Piece::End(name) => writer.end(&name),
            Piece::Text(text) => writer.text(&text),
        }
        // From here on, nothing fits any more.
        if writer.page.is_cut {
            break;
        }
    }
    writer.finish()
}

/// An element that means something for the text. All others are only counted.
struct Open {
    name: Vec<u8>,
    /// So many more with the same name are open inside of it.
    inside: usize,
    does: Does,
    /// Where its first word is.
    at: Option<usize>,
}

enum Does {
    Title,
    Part(Part),
    Section,
    Heading,
    /// See [`Writer::indents`].
    Indent,
    List {
        /// The number of the next item, if they have some.
        next: Option<i64>,
        is_new: bool,
    },
    Link {
        address: Option<String>,
        /// It leads to another place in the same page.
        is_here: bool,
        /// What an image in it shows. That only counts if there's nothing else.
        image: Option<String>,
    },
    /// It has the same in front of it and behind it.
    Mark(&'static str),
    Code,
    Raised,
    Formula,
    /// Something in a formula.
    Math(Math),
    Table,
    Row,
    Cell,
}

/// Something that nobody gets. It ends with its own end, or with that of something around it.
struct Hidden {
    name: Vec<u8>,
    inside: Nesting,
}

struct Indent {
    first: &'static str,
    /// Of the item in a list.
    number: Option<i64>,
    rest: String,
    is_new: bool,
}

struct Heading {
    level: usize,
    is_new: bool,
    /// Where it's a link from the start on: where that ends, and its address.
    link: Option<(usize, String)>,
}

/// What's in a `pre`, exactly as it's there.
#[derive(Default)]
struct Code {
    text: String,
    language: Option<String>,
    /// There was a `code` in it, and that has ended.
    is_over: bool,
    /// What isn't code any more starts here, unless there's more of it.
    rest: Option<usize>,
}

#[derive(Default)]
struct Table {
    rows: Vec<Vec<Cell>>,
    /// Something in it doesn't fit into a row.
    is_layout: bool,
    /// Code in the first row, behind something else.
    listing: Option<Listing>,
}

/// Many pages show code in a table, with the numbers of its lines in front of it.
struct Listing {
    code: String,
    language: Option<String>,
    /// All of its cell, if there's nothing but the code in it.
    cell: String,
}

struct Cell {
    text: String,
    columns: usize,
    rows: usize,
}

/// What's around a cell, and goes on after it.
struct Around {
    text: String,
    gap: Gap,
    indents: Vec<Indent>,
    columns: usize,
    rows: usize,
}

struct Writer<'a> {
    page: Page,
    address: &'a Url,
    /// Addresses in the page start here.
    base: Url,
    all: bool,
    shows_hidden: bool,
    /// Everything so far, or what's in the innermost cell.
    text: String,
    gap: Gap,
    /// How much was written in all.
    written: usize,
    open: Vec<Open>,
    /// Some of these wait for their first word.
    is_waiting: bool,
    hidden: Option<Hidden>,
    /// What each line starts with, from the outside to the inside.
    indents: Vec<Indent>,
    heading: Option<Heading>,
    code: Option<Code>,
    /// What something around the next code says about its language, and where that was.
    language: Option<(usize, String)>,
    tables: Vec<Table>,
    cells: Vec<Around>,
    /// Where the last link has ended.
    last_link: Option<usize>,
    /// The addresses that are in the text already.
    known: HashSet<String>,
    parts: Vec<(Part, Range<usize>)>,
}

/// Without characters that nobody can see. They could hide something, and nobody finds a word that has
/// one in it.
pub fn visible(text: &str) -> Cow<'_, str> {
    match text.contains(is_tricky) {
        true => Cow::Owned(text.chars().filter(|c| !is_tricky(*c)).collect()),
        false => Cow::Borrowed(text),
    }
}

/// The same in a single line.
pub fn one_line(text: &str) -> String {
    let words: Vec<_> = text.split_whitespace().collect();
    visible(&words.join(" ")).into_owned()
}

impl Table {
    /// The code, if this table is only there for the numbers of its lines.
    fn only_listing(&mut self) -> Option<Listing> {
        let listing = self.listing.take()?;
        let [row] = &self.rows[..] else { return None };
        let (code, others) = row.split_last()?;
        let numbers = others.iter().flat_map(|cell| cell.text.split_whitespace());
        let numbers = numbers.map(|number| number.trim_matches('`').parse());
        let numbers: Vec<usize> = numbers.collect::<Result<_, _>>().ok()?;
        let are_in_order = numbers.is_sorted_by(|one, next| one + 1 == *next);
        let are_for_lines = numbers.len() >= listing.code.lines().count();
        (code.text == listing.cell && are_in_order && are_for_lines).then_some(listing)
    }

    fn is_too_wide(&self) -> bool {
        let width = |row: &Vec<Cell>| row.iter().map(|cell| cell.columns).sum::<usize>();
        self.rows.iter().any(|row| width(row) > WIDEST)
    }
}

impl Hidden {
    fn new(name: &[u8]) -> Self {
        Self {
            name: name.to_owned(),
            inside: Nesting::default(),
        }
    }

    /// Whether it ends where this one starts.
    fn ends_before(&self, next: &[u8]) -> bool {
        ends_before(&self.name, next) && !self.inside.inside_out().any(|it| keeps_open(it, next))
    }

    /// Whether it's over.
    fn end(&mut self, name: &[u8]) -> bool {
        !self.inside.end(name) && (name == self.name || holds_others(name))
    }
}
impl<'a> Writer<'a> {
    fn new(address: &'a Url, all: bool) -> Self {
        Self {
            page: Page::default(),
            address,
            base: address.clone(),
            all,
            shows_hidden: false,
            text: String::new(),
            gap: Gap::None,
            written: 0,
            open: Vec::new(),
            is_waiting: false,
            hidden: None,
            indents: Vec::new(),
            heading: None,
            code: None,
            language: None,
            tables: Vec::new(),
            cells: Vec::new(),
            last_link: None,
            known: HashSet::new(),
            parts: Vec::new(),
        }
    }

    // What the page says.

    fn start(&mut self, tag: &Tag) {
        self.start_element(tag);
        if tag.is_closed && !is_void(&tag.name) {
            self.end(&tag.name);
        }
    }

    fn start_element(&mut self, tag: &Tag) {
        let name = tag.name.as_slice();
        if let Some(hidden) = &mut self.hidden {
            if !hidden.ends_before(name) {
                if !is_void(name) {
                    hidden.inside.start(name);
                }
                return;
            }
            self.hidden = None;
        }
        self.page.has_scripts |= name == b"script";
        if self.is_hidden(tag) {
            self.end_before(name);
            self.begin(gap_of(name));
            if !is_void(name) {
                self.hidden = Some(Hidden::new(name));
            }
            return;
        }
        if self.code.is_some() {
            return self.start_in_code(tag);
        }
        self.end_before(name);
        self.end_marks(name);
        self.start_part();
        // A list within an item belongs to the text before it.
        let is_nested = is_list(name) && !self.indents.is_empty();
        self.begin(if is_nested { Gap::Line } else { gap_of(name) });
        if is_void(name) {
            return self.single(tag);
        }
        let is_too_deep = self.open.len() == DEEPEST;
        let does = if is_too_deep { None } else { self.does(tag) };
        if let Some(does) = does {
            // A part of the page starts before the mark of its first heading.
            let at = matches!(does, Does::Part(_)).then_some(self.text.len());
            self.is_waiting = true;
            self.open.push(Open {
                name: name.to_owned(),
                inside: 0,
                does,
                at,
            });
        } else if let Some(open) = self.open.iter_mut().rfind(|open| open.name == name) {
            open.inside += 1;
        }
    }

    fn end(&mut self, name: &[u8]) {
        if let Some(hidden) = &mut self.hidden {
            if !hidden.end(name) {
                return;
            }
            let is_its_own = hidden.name == name;
            self.hidden = None;
            if is_its_own {
                return self.begin(gap_of(name));
            }
        }
        if let Some(code) = &mut self.code {
            code.is_over |= name == b"code";
            return match name {
                b"pre" => self.end_code(),
                _ if gap_of(name) >= Gap::Line => self.end_code_line(),
                _ => {}
            };
        }
        self.end_marks(name);
        if let Some(at) = self.open.iter().rposition(|open| open.name == name) {
            let is_cell = |open: &Open| matches!(open.does, Does::Cell);
            let cell = self.open.iter().rposition(is_cell);
            if self.open[at].inside > 0 {
                self.open[at].inside -= 1;
            } else if is_of_table(name) || cell.is_none_or(|cell| cell < at) {
                self.close_from(at);
            }
        }
        self.begin(gap_of(name));
    }

    fn text(&mut self, text: &str) {
        if self.hidden.is_some() {
            return;
        }
        if let Some(code) = &mut self.code {
            // No compiler takes the spaces that some pages have there.
            let text = visible(text).replace('\u{a0}', " ");
            code.text.push_str(&text);
            self.written += text.len();
            return;
        }
        if let Some(Does::Title) = self.open.last().map(|open| &open.does) {
            if self.page.title.is_empty() {
                self.page.title = one_line(text).chars().take(LONGEST_TITLE).collect();
            }
            return;
        }
        if self.is_in_formula() {
            // Between its parts, that only makes the page easier to write.
            if text.trim_ascii().is_empty() {
                return;
            }
            self.keep_apart(text);
        }
        let mut rest = text;
        loop {
            let word = rest.trim_start();
            if word.len() < rest.len() {
                self.gap = self.gap.max(Gap::Space);
            }
            if word.is_empty() {
                return;
            }
            let end = word.find(char::is_whitespace).unwrap_or(word.len());
            self.word(&word[..end]);
            rest = &word[end..];
        }
    }

    // What an element does.

    fn is_hidden(&self, tag: &Tag) -> bool {
        match audience_of(tag) {
            Audience::Everyone => false,
            // Many pages have a heading or a question that opens and closes what's below it.
            Audience::Browsers => {
                let is_heading = self.heading.as_ref().is_some_and(|heading| heading.is_new);
                let is_question = self.open.last().is_some_and(|open| open.name == b"dt");
                tag.name != b"button" || !is_heading && !is_question
            }
            Audience::Nobody => !self.shows_hidden,
            Audience::Visitors => !self.all,
            Audience::VisitorsIfOutside => {
                let is_section = |open: &Open| matches!(open.does, Does::Section);
                !self.all && !self.is_in_part() && !self.open.iter().any(is_section)
            }
        }
    }

    fn is_in_part(&self) -> bool {
        let mut open = self.open.iter();
        open.any(|open| matches!(open.does, Does::Part(_)))
    }

    /// Closes what ends where this one starts.
    fn end_before(&mut self, next: &[u8]) {
        let open = self.open.iter().enumerate().rev();
        let inside = open.take_while(|(_, open)| !keeps_open(&open.name, next));
        let ended = inside.filter(|(_, open)| ends_before(&open.name, next));
        if let Some((at, _)) = ended.last() {
            self.close_from(at);
        }
    }

    /// `None` if it means nothing, or if it's all done.
    fn does(&mut self, tag: &Tag) -> Option<Does> {
        let name = tag.name.as_slice();
        let is_in_main = |open: &Open| matches!(open.does, Does::Part(Part::Main));
        if let Some(part) = part_of(tag)
            && self.cells.is_empty()
            && match part {
                Part::Main => !self.open.iter().any(is_in_main),
                _ => !self.is_in_part(),
            }
        {
            // Whoever only gets this part needs all addresses in it.
            self.known.clear();
            return Some(Does::Part(part));
        }
        if is_heading(name) {
            if let Some(table) = self.tables.last_mut() {
                table.is_layout = true;
            }
            self.heading = Some(Heading {
                level: usize::from(name[1] - b'0'),
                is_new: true,
                link: None,
            });
            return Some(Does::Heading);
        }
        Some(match name {
            b"annotation" => return self.annotation(tag),
            _ if self.is_in_formula() => Does::Math(Math::default()),
            b"title" => Does::Title,
            b"section" => Does::Section,
            b"ul" | b"menu" | b"dl" => Does::List {
                next: None,
                is_new: true,
            },
            b"ol" => Does::List {
                next: Some(number(tag, "start").unwrap_or(1)),
                is_new: true,
            },
            b"li" | b"dt" => return self.item(tag),
            b"dd" => return self.indent("  ", None),
            b"blockquote" => return self.indent("> ", None),
            b"a" => {
                // Nothing is between them, so it's the page's style that keeps them apart.
                if self.last_link == Some(self.text.len()) {
                    self.begin(Gap::Space);
                }
                return self.link(tag);
            }
            b"strong" | b"b" => Does::Mark("**"),
            b"em" | b"i" => Does::Mark("*"),
            b"del" | b"s" | b"strike" => Does::Mark("~~"),
            b"code" | b"kbd" | b"samp" | b"tt" => Does::Code,
            b"sup" => Does::Raised,
            b"math" => match tag.value("alttext") {
                Some(formula) => {
                    self.word(&format!("${}$", one_line(formula)));
                    self.hidden = Some(Hidden::new(name));
                    return None;
                }
                None => Does::Formula,
            },
            b"pre" => {
                let around = self.language.take();
                let around = around.filter(|(at, _)| *at == self.text.len());
                self.code = Some(Code {
                    language: language_of(tag).or(around.map(|(_, language)| language)),
                    ..Code::default()
                });
                return None;
            }
            b"table" if self.tables.len() < MOST_TABLES => {
                self.tables.push(Table::default());
                Does::Table
            }
            b"tr" => {
                self.tables.last_mut()?.rows.push(Vec::new());
                Does::Row
            }
            b"td" | b"th" => return self.cell(tag),
            _ => {
                if let Some(language) = language_of(tag) {
                    self.language = Some((self.text.len(), language));
                }
                return None;
            }
        })
    }

    fn item(&mut self, tag: &Tag) -> Option<Does> {
        let mut lists = self.open.iter_mut().rev();
        let list = lists.find_map(|open| match &mut open.does {
            Does::List { next, is_new } => Some((next, is_new)),
            _ => None,
        });
        let mut this = None;
        if let Some((next, is_new)) = list {
            if !replace(is_new, false) {
                self.gap = Gap::Line;
            }
            if let Some(next) = next {
                let number = number(tag, "value").unwrap_or(*next);
                *next = number.saturating_add(1);
                this = Some(number);
            }
        }
        self.indent("- ", this)
    }

    fn indent(&mut self, first: &'static str, number: Option<i64>) -> Option<Does> {
        if self.indents.len() == MOST_INDENTS {
            return None;
        }
        let width = number.map_or(2, |number| number.to_string().len() + 2);
        self.indents.push(Indent {
            first,
            number,
            rest: match first {
                "> " => first.to_owned(),
                _ => " ".repeat(width),
            },
            is_new: true,
        });
        Some(Does::Indent)
    }

    fn link(&self, tag: &Tag) -> Option<Does> {
        let target = tag.value("href")?;
        let url = self.base.join(target.trim()).ok()?;
        let is_here = url[..Position::AfterQuery] == self.address[..Position::AfterQuery];
        let is_open = matches!(url.scheme(), "http" | "https" | "mailto");
        let address = (is_open && !is_here).then(|| url.to_string());
        Some(Does::Link {
            address,
            is_here,
            image: None,
        })
    }

    /// If a formula also has its source, that's much easier to read than its parts.
    fn annotation(&mut self, tag: &Tag) -> Option<Does> {
        let mut open = self.open.iter().rev();
        let formula = open.find(|open| matches!(open.does, Does::Formula | Does::Cell))?;
        if !tag.value("encoding").unwrap_or_default().contains("tex") {
            self.hidden = Some(Hidden::new(&tag.name));
            return None;
        }
        if let (Does::Formula, Some(at)) = (&formula.does, formula.at) {
            self.cut(at);
        }
        Some(Does::Mark("$"))
    }

    fn cell(&mut self, tag: &Tag) -> Option<Does> {
        // There's no row if the table is nested too deep.
        let is_around = |open: &&Open| matches!(open.does, Does::Table | Does::Cell);
        let around = self.open.iter().rfind(is_around)?;
        if matches!(around.does, Does::Cell) {
            return None;
        }
        let table = self.tables.last_mut()?;
        if table.rows.is_empty() {
            table.rows.push(Vec::new());
        }
        // For everything around the table, this is the first word.
        self.stop_waiting();
        let count = |name| {
            let count = number(tag, name).and_then(|count| usize::try_from(count).ok());
            count.unwrap_or(1).clamp(1, MOST_COLUMNS)
        };
        self.cells.push(Around {
            text: take(&mut self.text),
            gap: replace(&mut self.gap, Gap::None),
            indents: take(&mut self.indents),
            columns: count("colspan"),
            rows: count("rowspan"),
        });
        Some(Does::Cell)
    }

    /// Elements without an end.
    fn single(&mut self, tag: &Tag) {
        match tag.name.as_slice() {
            b"br" => {
                let is_second = self.gap >= Gap::Line;
                self.begin(if is_second { Gap::Blank } else { Gap::Line });
            }
            b"hr" => {
                self.word("---");
                self.begin(Gap::Blank);
            }
            b"img" => self.image(tag),
            // Something to do. Others can be clicked.
            b"input" if has(tag, "type", "checkbox") && tag.value("disabled").is_some() => {
                let is_done = tag.value("checked").is_some();
                self.word(if is_done { "[x]" } else { "[ ]" });
                self.begin(Gap::Space);
            }
            b"base" => {
                let base = tag.value("href").filter(|it| it.len() < LONGEST_BASE);
                let base = base.and_then(|it| self.address.join(it.trim()).ok());
                self.base = base.unwrap_or_else(|| self.address.clone());
            }
            b"meta" if has(tag, "http-equiv", "refresh") => {
                let content = tag.value("content").unwrap_or_default();
                self.page.leads_to = self.refresh(content);
            }
            _ => {}
        }
    }

    /// `5; url=other.html` means that another page follows after 5 seconds.
    fn refresh(&self, content: &str) -> Option<Url> {
        let (wait, rest) = content.split_once([';', ','])?;
        let is_soon = wait.trim().parse().is_ok_and(|wait: f64| wait <= 10.0);
        let (name, target) = rest.split_once('=')?;
        let is_url = name.trim().eq_ignore_ascii_case("url");
        let target = target.trim().trim_matches(['"', '\'']);
        let url = self.base.join(target).ok()?;
        (is_soon && is_url && url != *self.address).then_some(url)
    }

    fn image(&mut self, tag: &Tag) {
        // Most images without a word are only there to look nice.
        let about = one_line(tag.value("alt").unwrap_or_default());
        if about.is_empty() {
            return;
        }
        let mut open = self.open.iter_mut().rev();
        let link = open.find_map(|open| match &mut open.does {
            Does::Link { image, .. } => Some(image),
            _ => None,
        });
        if let Some(image) = link {
            image.get_or_insert(about);
            return;
        }
        if self.heading.is_some() {
            return self.word(&about);
        }
        // Many pages only load it when somebody gets there.
        let sources = ["src", "data-src"].into_iter();
        let sources = sources.filter_map(|name| self.base.join(tag.value(name)?.trim()).ok());
        let source = { sources }.find(|url| matches!(url.scheme(), "http" | "https"));
        let source = source.map(|url| url.to_string());
        match source.filter(|source| self.known.insert(source.clone())) {
            Some(source) => self.word(&format!("![{about}]({source})")),
            None => self.word(&format!("[{about}]")),
        }
    }

    // How an element ends.

    fn close_from(&mut self, at: usize) {
        while self.open.len() > at
            && let Some(open) = self.open.pop()
        {
            self.close(open);
        }
    }

    /// Bold text and the like never goes on after its paragraph.
    fn end_marks(&mut self, name: &[u8]) {
        let is_mark = |open: &Open| matches!(open.does, Does::Mark(_) | Does::Code | Does::Raised);
        while gap_of(name) >= Gap::Line && self.open.last().is_some_and(is_mark) {
            self.close_from(self.open.len() - 1);
        }
    }

    fn close(&mut self, mut open: Open) {
        match &mut open.does {
            Does::Indent => return drop(self.indents.pop()),
            Does::Cell => return self.end_cell(),
            Does::Table => return self.end_table(),
            Does::Heading if open.at.is_none() => self.heading = None,
            Does::Math(_) => return self.end_math(&mut open),
            Does::Formula if open.at.is_some() => return self.gap = Gap::None,
            Does::Link { image, .. } if open.at.is_none() => {
                if let Some(image) = image.take() {
                    self.word(&image);
                    open.at = self.text.len().checked_sub(visible(&image).len());
                }
            }
            _ => {}
        }
        // Something may have taken away what was there.
        let Some(at) = open.at.filter(|at| self.text.is_char_boundary(*at)) else {
            return;
        };
        let text = &self.text[at..];
        match open.does {
            Does::Part(part) if !text.is_empty() => self.parts.push((part, at..self.text.len())),
            Does::Heading => self.end_heading(at),
            Does::Link {
                address, is_here, ..
            } => {
                self.end_link(at, address, is_here);
                self.last_link = Some(self.text.len());
            }
            Does::Mark("**" | "*") if self.heading.is_some() => {}
            Does::Mark(mark) if !text.contains('\n') => self.surround(at, mark, mark),
            Does::Code if text.contains('`') => self.surround(at, "`` ", " ``"),
            Does::Code => self.surround(at, "`", "`"),
            Does::Raised => {
                let is_part = |c: char| c.is_alphanumeric() || c == ')';
                let has_base = self.text[..at].ends_with(is_part);
                // Without this, 10⁶ would be 106.
                if has_base && text.starts_with(|c| is_part(c) || "-−+".contains(c)) {
                    self.text.insert(at, '^');
                }
            }
            _ => {}
        }
    }

    fn surround(&mut self, at: usize, before: &str, after: &str) {
        if self.has_room(before.len() + after.len()) {
            self.text.insert_str(at, before);
            self.text.push_str(after);
        }
    }

    fn end_heading(&mut self, at: usize) {
        if let Some(Heading {
            link: Some((end, address)),
            ..
        }) = self.heading.take()
            && end == self.text.len()
        {
            self.surround(at, "[", &format!("]({address})"));
            self.known.insert(address);
        }
    }

    fn end_link(&mut self, at: usize, address: Option<String>, is_here: bool) {
        let text = &self.text[at..];
        // Many headings have a sign that leads to themselves.
        if is_here && !text.contains(char::is_alphanumeric) {
            return self.cut(at);
        }
        let Some(address) = address.filter(|address| !self.known.contains(address)) else {
            return;
        };
        if let Some(heading) = &mut self.heading {
            // If it's only a part of it, it's in the way there.
            let is_heading = |open: &&Open| matches!(open.does, Does::Heading);
            let start = self.open.iter().rfind(is_heading).and_then(|open| open.at);
            heading.link = (start == Some(at)).then_some((self.text.len(), address));
            return;
        }
        if text.trim_end_matches('/') != address.trim_end_matches('/') {
            // Around several paragraphs, it's their heading or the first line that says what it is.
            let heading = text.find("\n#").map_or(0, |start| {
                let line = &text[start + 1..];
                text.len() - line.trim_start_matches('#').trim_start().len()
            });
            let start = at + heading;
            let end = text[heading..].find('\n');
            let end = end.map_or(self.text.len(), |end| start + end);
            if self.has_room(address.len() + "[]()".len()) {
                self.text.insert_str(end, &format!("]({address})"));
                self.text.insert(start, '[');
            }
        }
        self.known.insert(address);
    }

    fn start_in_code(&mut self, tag: &Tag) {
        let name = tag.name.as_slice();
        let language = language_of(tag);
        let is_block = gap_of(name) >= Gap::Line;
        if is_block || is_line(tag) {
            self.end_code_line();
        }
        let Some(code) = &mut self.code else { return };
        if name == b"br" {
            code.text.push('\n');
        }
        if code.language.is_none() && code.text.is_empty() {
            code.language = language;
        } else if code.is_over && name == b"code" && language != code.language {
            // The same once more in another language.
            self.end_code();
            self.code = Some(Code {
                language,
                ..Code::default()
            });
        } else if name == b"code" {
            code.rest = None;
        } else if code.is_over && is_block {
            // What comes after the code is its language again, or something to click.
            code.rest.get_or_insert(code.text.len());
        }
    }

    /// Some pages have an element for each line.
    fn end_code_line(&mut self) {
        if let Some(code) = &mut self.code
            && !code.text.is_empty()
            && !code.text.ends_with('\n')
        {
            code.text.push('\n');
        }
    }

    fn end_code(&mut self) {
        let Some(code) = self.code.take() else {
            return;
        };
        let Code { text, language, .. } = code;
        let text = &text[..code.rest.unwrap_or(text.len())];
        let text = text.trim_start_matches(['\n', '\r']).trim_end();
        if text.is_empty() {
            return;
        }
        if self.cells.is_empty() {
            return self.write_code(text, language);
        }
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            self.begin(Gap::Line);
            self.word(&format!("`{}`", line.trim_end()));
        }
        self.begin(Gap::Line);
        if let Some(table) = self.tables.last_mut()
            && let [row] = &table.rows[..]
            && !row.is_empty()
        {
            table.listing = Some(Listing {
                code: text.to_owned(),
                language,
                cell: self.text.clone(),
            });
        }
    }

    fn write_code(&mut self, text: &str, language: Option<String>) {
        let marks = text.split(|c| c != '`').map(str::len).max();
        let fence = "`".repeat(marks.unwrap_or(0).clamp(2, 20) + 1);
        let language = language.unwrap_or_default();
        // Many pages also have it as a word above the code.
        let line = self.text.rfind('\n').map_or(0, |end| end + 1);
        if self.text[line..].trim().eq_ignore_ascii_case(&language) && !language.is_empty() {
            self.cut(self.text[..line].trim_end().len());
        }
        self.word(&format!("{fence}{language}"));
        for line in text.lines().chain(iter::once(&*fence)) {
            self.line(line.trim_end());
        }
        self.begin(Gap::Blank);
    }

    fn end_cell(&mut self) {
        let Some(around) = self.cells.pop() else {
            return;
        };
        let text = replace(&mut self.text, around.text);
        self.gap = around.gap;
        self.indents = around.indents;
        if let Some(table) = self.tables.last_mut() {
            table.is_layout |= text.len() > LARGEST_CELL;
            if let Some(row) = table.rows.last_mut() {
                row.push(Cell {
                    text,
                    columns: around.columns,
                    rows: around.rows,
                });
            }
        }
    }

    fn end_table(&mut self) {
        let Some(mut table) = self.tables.pop() else {
            return;
        };
        let has_text = |row: &Vec<Cell>| row.iter().any(|cell| !cell.text.is_empty());
        table.rows.retain(has_text);
        // The one around it can't have all of this in a row.
        if let Some(outer) = self.tables.last_mut() {
            outer.is_layout = true;
        }
        if let Some(Listing { code, language, .. }) = table.only_listing() {
            return self.write_code(&code, language);
        }
        let has_columns = table.rows.iter().filter(|row| row.len() > 1).count() > 1;
        match has_columns && !table.is_layout && !table.is_too_wide() {
            true => self.write_table(&table),
            false => self.write_cells(&table),
        }
        self.begin(Gap::Blank);
    }

    /// What was side by side comes one after the other.
    fn write_cells(&mut self, table: &Table) {
        for row in &table.rows {
            self.begin(Gap::Line);
            for cell in row {
                let is_long = cell.text.contains('\n');
                let gap = if is_long { Gap::Blank } else { Gap::Space };
                self.begin(gap);
                let mut lines = cell.text.lines();
                self.word(lines.next().unwrap_or_default());
                lines.for_each(|line| self.line(line));
                self.begin(gap);
            }
        }
    }

    fn write_table(&mut self, table: &Table) {
        // So many more rows does a cell from above take up in each column.
        let mut taken: Vec<usize> = Vec::new();
        for (number, row) in table.rows.iter().enumerate() {
            let mut line = String::from("|");
            let mut column = 0;
            let skip_taken = |line: &mut String, taken: &mut Vec<usize>, column: &mut usize| {
                while let Some(rows) = taken.get_mut(*column).filter(|rows| **rows > 0) {
                    *rows -= 1;
                    *column += 1;
                    line.push_str("  |");
                }
            };
            for cell in row {
                skip_taken(&mut line, &mut taken, &mut column);
                let text = cell.text.replace('|', "\\|");
                let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
                let text = lines.collect::<Vec<_>>().join("<br>");
                line.push_str(&format!(" {text} |{}", "  |".repeat(cell.columns - 1)));
                let end = column + cell.columns;
                if cell.rows > 1 && end <= MOST_COLUMNS {
                    taken.resize(taken.len().max(end), 0);
                    taken[column..end].fill(cell.rows - 1);
                }
                column = end;
            }
            skip_taken(&mut line, &mut taken, &mut column);
            match number {
                0 => {
                    self.word(&line);
                    self.line(&format!("|{}", "---|".repeat(column)));
                }
                _ => self.line(&line),
            }
        }
    }

    // How the text gets there.

    /// Leaves at least so much space in front of the next word.
    fn begin(&mut self, gap: Gap) {
        // An item starts in the same line as its mark.
        let is_new = self.indents.last().is_some_and(|indent| indent.is_new);
        self.gap = self.gap.max(if is_new { gap.min(Gap::Line) } else { gap });
    }

    /// Writes a word, or something else that starts and ends like one.
    fn word(&mut self, word: &str) {
        let word = visible(word);
        if word.is_empty() {
            return;
        }
        let gap = replace(&mut self.gap, Gap::None);
        let starts_heading = self.heading.as_mut().and_then(|heading| {
            let level = heading.level;
            replace(&mut heading.is_new, false).then_some(level)
        });
        if self.text.is_empty() {
            self.push_indents();
        } else if gap >= Gap::Line && (self.heading.is_none() || starts_heading.is_some()) {
            if gap == Gap::Blank {
                self.push("\n");
            }
            self.new_line();
        } else if gap > Gap::None {
            self.push(" ");
        }
        if let Some(level) = starts_heading {
            self.push(&"#".repeat(level));
            self.push(" ");
        }
        self.stop_waiting();
        self.push(&word);
    }

    fn stop_waiting(&mut self) {
        if take(&mut self.is_waiting) {
            for open in &mut self.open {
                open.at.get_or_insert(self.text.len());
            }
        }
    }

    /// Writes a whole line below the last one.
    fn line(&mut self, line: &str) {
        self.new_line();
        self.push(line);
    }

    fn new_line(&mut self) {
        self.cut(self.text.trim_end_matches(' ').len());
        self.push("\n");
        self.push_indents();
    }

    fn push_indents(&mut self) {
        let mut before = String::new();
        for indent in &mut self.indents {
            match (take(&mut indent.is_new), indent.number) {
                (true, Some(number)) => before.push_str(&format!("{number}. ")),
                (true, None) => before.push_str(indent.first),
                _ => before.push_str(&indent.rest),
            }
        }
        self.push(&before);
    }

    fn push(&mut self, text: &str) {
        if self.has_room(text.len()) {
            self.text.push_str(text);
        }
    }

    /// Whoever writes something asks this first. So whatever is in the page, there's an end to it.
    fn has_room(&mut self, size: usize) -> bool {
        let has_room = self.text.len() + size <= LARGEST && self.written + size <= MOST_WRITTEN;
        match has_room {
            true => self.written += size,
            false => self.page.is_cut = true,
        }
        has_room
    }

    /// Takes away what comes after this.
    fn cut(&mut self, at: usize) {
        self.text.truncate(at);
        if self.cells.is_empty() {
            let parts = self.parts.iter_mut().rev();
            for (_, range) in parts.take_while(|(_, range)| range.end > at) {
                *range = range.start.min(at)..at;
            }
        }
    }

    fn finish(mut self) -> Page {
        self.end_code();
        self.close_from(0);
        let whole = 0..self.text.len();
        let of = |part: Part| -> Vec<Range<usize>> {
            let parts = self.parts.iter().filter(|(it, _)| *it == part);
            parts.map(|(_, range)| range.clone()).collect()
        };
        let size = |ranges: &[Range<usize>]| ranges.iter().map(Range::len).sum::<usize>();
        let is_most = |ranges: &[Range<usize>]| size(ranges) * 2 > whole.len();
        let (main, content, articles) = (of(Part::Main), of(Part::Content), of(Part::Article));
        let counts = match () {
            () if self.all => vec![whole],
            () if size(&main) >= SMALLEST_MAIN || is_most(&main) => main,
            () if is_most(&content) => content,
            () if articles.len() == 1 && is_most(&articles) => articles,
            () => vec![whole],
        };
        let parts = counts.iter().map(|range| {
            let [start, end] = [range.start, range.end].map(|at| self.text.floor_char_boundary(at));
            self.text[start..end].trim()
        });
        let parts: Vec<_> = parts.filter(|part| !part.is_empty()).collect();
        let mut text = parts.join("\n\n");
        let mut lines = text.lines();
        let heading = lines.find_map(|line| line.trim_start_matches('#').strip_prefix(' '));
        let title = &self.page.title;
        // It often also says which version this is about. But alone, it's no text.
        if !text.is_empty() && !title.is_empty() && heading != Some(title) {
            text = format!("# {title}\n\n{text}");
        }
        if text.len() > LARGEST {
            text.truncate(text.floor_char_boundary(LARGEST));
            self.page.is_cut = true;
        }
        self.page.text = text;
        self.page
    }
}
