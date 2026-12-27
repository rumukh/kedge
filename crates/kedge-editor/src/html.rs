//! Turns formatted text from other programs into Markdown.
//!
//! Browsers, Word, Outlook, Excel, Google Docs and code editors all put HTML on the clipboard, and
//! each has habits of its own. What matters is what a reader has seen there, not the exact layout.

use std::fmt::Write as _;

use html5ever::{ParseOpts, parse_document, tendril::TendrilSink as _};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// The page in what Windows calls the "HTML Format". Before it, there are a few lines that say where
/// its parts are.
pub fn from_clipboard(content: &[u8]) -> String {
    let start = content.iter().position(|byte| *byte == b'<');
    let page = &content[start.unwrap_or(content.len())..];
    String::from_utf8_lossy(page).trim_end_matches('\0').into()
}

fn read(html: &str) -> Vec<(Gap, Block)> {
    let document = parse_document(RcDom::default(), ParseOpts::default()).one(html);
    let mut reader = Reader::default();
    reader.read(&document.document, &Look::default(), 0);
    reader.end_paragraph(Gap::None);
    reader.blocks
}

/// For the rare programs that only give formatted text.
pub fn to_plain_text(html: &str) -> String {
    let lines = read(html).into_iter().map(|(_, block)| {
        let mut runs = Vec::new();
        block.into_runs(&mut runs);
        runs.into_iter().map(|run| run.text).collect::<String>()
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// `None` if there's no formatting that Markdown knows. Then the plain text is better, because it
/// still has all its spaces.
pub fn to_markdown(html: &str) -> Option<String> {
    let blocks = read(html);
    let is_formatted = blocks.iter().any(|(_, block)| block.is_formatted());
    if !is_formatted || is_single_line(&blocks) {
        return None;
    }
    let mut markdown = String::new();
    write_blocks(&mut markdown, &blocks, "");
    Some(markdown.trim_end().to_owned())
}

/// One line of code, or one cell of a table, is nothing but a text.
fn is_single_line(blocks: &[(Gap, Block)]) -> bool {
    match blocks {
        [(_, Block::Code { text, .. })] => !text.trim_end().contains('\n'),
        [(_, Block::Table(rows))] => matches!(&rows[..], [row] if row.len() == 1),
        _ => false,
    }
}

/// Nobody writes like that, but the stack is only so large.
const DEEPEST: usize = 120;

/// How far something is from what's above it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    #[default]
    None,
    Line,
    /// An empty line.
    Paragraph,
}

#[derive(Debug)]
enum Block {
    Paragraph(Vec<Run>),
    Heading(usize, Vec<Run>),
    Code { language: String, text: String },
    List(List),
    Quote(Vec<(Gap, Block)>),
    Table(Vec<Vec<Vec<Run>>>),
    Rule,
}

#[derive(Debug)]
struct List {
    /// The first number.
    start: Option<usize>,
    items: Vec<Vec<(Gap, Block)>>,
}

/// A piece of text that looks the same everywhere.
#[derive(Clone, Debug, PartialEq)]
struct Run {
    text: String,
    style: Style,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Style {
    is_bold: bool,
    is_italic: bool,
    is_deleted: bool,
    is_code: bool,
    link: Option<String>,
}

/// What an element gets from the ones around it.
#[derive(Clone, Default)]
struct Look {
    style: Style,
    keeps_spaces: bool,
    is_monospaced: bool,
}

#[derive(Default)]
struct Reader {
    blocks: Vec<(Gap, Block)>,
    /// The text that no block has yet.
    runs: Vec<Run>,
    gap: Gap,
}

impl Block {
    fn is_formatted(&self) -> bool {
        match self {
            Self::Paragraph(runs) => runs.iter().any(|run| run.style != Style::default()),
            _ => true,
        }
    }

    /// Everything that's in it, for places where there's only room for one line.
    fn into_runs(self, runs: &mut Vec<Run>) {
        let plain = |text: &str| Run {
            text: text.into(),
            style: Style::default(),
        };
        if !runs.is_empty() {
            runs.push(plain(" "));
        }
        let mut add_all = |blocks: Vec<(Gap, Self)>| {
            for (_, block) in blocks {
                block.into_runs(runs);
            }
        };
        match self {
            Self::Paragraph(more) | Self::Heading(_, more) => runs.extend(more),
            Self::Code { text, .. } => runs.push(plain(&text)),
            Self::List(list) => list.items.into_iter().for_each(add_all),
            Self::Quote(blocks) => add_all(blocks),
            Self::Table(rows) => {
                for cell in rows.into_iter().flatten() {
                    Self::Paragraph(cell).into_runs(runs);
                }
            }
            Self::Rule => {}
        }
    }
}

fn attribute(node: &Handle, name: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else {
        return None;
    };
    let attributes = attrs.borrow();
    let found = attributes.iter().find(|it| &*it.name.local == name)?;
    Some(found.value.to_string())
}

fn tag(node: &Handle) -> &str {
    match &node.data {
        NodeData::Element { name, .. } => &name.local,
        _ => "",
    }
}

/// The value of a property in a `style` attribute, in lowercase.
fn property(style: &str, name: &str) -> Option<String> {
    let mut properties = style.split(';').filter_map(|it| it.split_once(':'));
    let (_, value) = properties.find(|(key, _)| key.trim().eq_ignore_ascii_case(name))?;
    Some(value.trim().to_lowercase())
}

fn is_monospaced(fonts: &str) -> bool {
    let names = [
        "mono",
        "consolas",
        "courier",
        "menlo",
        "monaco",
        "fira code",
    ];
    names.iter().any(|name| fonts.contains(name))
}

impl Look {
    fn inside(&self, node: &Handle, tag: &str) -> Self {
        let mut look = self.clone();
        let style = &mut look.style;
        match tag {
            "b" | "strong" => style.is_bold = true,
            "i" | "em" | "cite" | "var" | "dfn" => style.is_italic = true,
            "s" | "strike" | "del" => style.is_deleted = true,
            "code" | "kbd" | "samp" | "tt" => style.is_code = true,
            "a" => {
                let link = attribute(node, "href");
                let is_address = |link: &String| {
                    ["https://", "http://", "mailto:"]
                        .iter()
                        .any(|start| link.starts_with(start))
                };
                style.link = link.filter(is_address);
            }
            _ => {}
        }
        let Some(css) = attribute(node, "style") else {
            return look;
        };
        // Google Docs writes `<b style="font-weight:normal">` around everything.
        match property(&css, "font-weight").as_deref() {
            Some("bold" | "bolder") => style.is_bold = true,
            Some("normal" | "lighter") => style.is_bold = false,
            Some(weight) => {
                if let Ok(weight) = weight.parse::<u32>() {
                    style.is_bold = weight >= 600;
                }
            }
            None => {}
        }
        match property(&css, "font-style").as_deref() {
            Some("italic" | "oblique") => style.is_italic = true,
            Some("normal") => style.is_italic = false,
            _ => {}
        }
        for name in ["text-decoration", "text-decoration-line"] {
            if property(&css, name).is_some_and(|value| value.contains("line-through")) {
                style.is_deleted = true;
            }
        }
        if let Some(value) = property(&css, "white-space") {
            look.keeps_spaces = value.starts_with("pre") || value == "break-spaces";
        }
        if let Some(fonts) = property(&css, "font-family") {
            look.is_monospaced = is_monospaced(&fonts);
        }
        look
    }
}

impl Reader {
    fn read(&mut self, node: &Handle, look: &Look, depth: usize) {
        if depth > DEEPEST {
            return;
        }
        match &node.data {
            NodeData::Text { contents } => self.text(&contents.borrow(), look),
            NodeData::Element { .. } => self.element(node, look, depth),
            NodeData::Document => self.children(node, look, depth),
            _ => {}
        }
    }

    fn children(&mut self, node: &Handle, look: &Look, depth: usize) {
        for child in node.children.borrow().iter() {
            self.read(child, look, depth + 1);
        }
    }

    fn element(&mut self, node: &Handle, look: &Look, depth: usize) {
        let tag = tag(node);
        let css = attribute(node, "style").unwrap_or_default();
        if property(&css, "display").as_deref() == Some("none") {
            return;
        }
        let look = look.inside(node, tag);
        match tag {
            "head" | "script" | "style" | "title" | "template" | "noscript" | "svg" | "button" => {}
            "br" => self.push("\n", &look),
            "img" => {
                // Chats write emoji like that.
                let name = attribute(node, "alt").unwrap_or_default();
                if name.chars().count() <= 20 && !name.contains(char::is_whitespace) {
                    self.push(&name, &look);
                }
            }
            "input" if attribute(node, "type").as_deref() == Some("checkbox") => {
                let is_checked = attribute(node, "checked").is_some();
                self.push(if is_checked { "[x] " } else { "[ ] " }, &Look::default());
            }
            "hr" => self.block(Gap::Paragraph, Block::Rule),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let mut look = look;
                // All of it is bold anyway.
                look.style.is_bold = false;
                let runs = self.runs_in(node, &look, depth);
                let runs = without_style(runs, |style| style.is_bold = false);
                if !is_blank(&runs) {
                    let level = usize::from(tag.as_bytes()[1] - b'0');
                    self.block(Gap::Paragraph, Block::Heading(level, runs));
                }
            }
            "pre" => self.code(node),
            "ul" | "ol" => self.list(node, &look, depth),
            // Without a list around it.
            "li" => self.boxed(node, &look, depth, Gap::Line),
            "blockquote" => {
                let blocks = self.blocks_in(node, &look, depth);
                if !blocks.is_empty() {
                    self.block(Gap::Paragraph, Block::Quote(blocks));
                }
            }
            "table" => self.table(node, &look, depth),
            "p" | "dl" | "figure" => {
                if let Some(level) = word_list_level(&css) {
                    self.word_list_item(node, &look, depth, level);
                } else {
                    // Outlook and Word leave no space between paragraphs if their style says so.
                    let is_tight = ["margin", "margin-bottom"].iter().any(|name| {
                        property(&css, name).is_some_and(|value| {
                            value
                                .split(' ')
                                .all(|part| part.starts_with('0') && !part.contains('.'))
                        })
                    });
                    let is_word = attribute(node, "class").is_some_and(|it| it.contains("Mso"));
                    let gap = if is_word && is_tight || is_word && css.is_empty() {
                        Gap::Line
                    } else {
                        Gap::Paragraph
                    };
                    self.boxed(node, &look, depth, gap);
                }
            }
            "div" | "section" | "article" | "main" | "header" | "footer" | "aside" | "nav"
            | "address" | "details" | "summary" | "form" | "fieldset" | "dt" | "dd"
            | "figcaption" | "center" => {
                // Code editors and terminals write their lines like this.
                if look.keeps_spaces && look.is_monospaced {
                    self.code(node);
                } else {
                    self.boxed(node, &look, depth, Gap::Line);
                }
            }
            _ => self.children(node, &look, depth),
        }
    }

    /// Something that's below what's before it, and above what's after it.
    fn boxed(&mut self, node: &Handle, look: &Look, depth: usize, gap: Gap) {
        self.end_paragraph(gap);
        self.children(node, look, depth);
        self.end_paragraph(gap);
    }

    fn text(&mut self, text: &str, look: &Look) {
        if look.keeps_spaces {
            self.push(&text.replace('\u{a0}', " "), look);
            return;
        }
        // Spaces and line ends in a row are one space, unless they can't be broken.
        let mut shown = String::with_capacity(text.len());
        let last = self
            .runs
            .last()
            .and_then(|run| run.text.chars().next_back());
        let mut is_after_space = last.is_none_or(|last| last == ' ' || last == '\n');
        for character in text.chars() {
            let is_space = character.is_ascii_whitespace();
            if !is_space || !is_after_space {
                shown.push(match character {
                    _ if is_space => ' ',
                    '\u{a0}' => ' ',
                    _ => character,
                });
            }
            is_after_space = is_space;
        }
        self.push(&shown, look);
    }

    fn push(&mut self, text: &str, look: &Look) {
        if text.is_empty() {
            return;
        }
        match self.runs.last_mut() {
            Some(last) if last.style == look.style => last.text += text,
            _ => self.runs.push(Run {
                text: text.into(),
                style: look.style.clone(),
            }),
        }
    }

    /// Makes a paragraph of the text so far. What comes next has at least this distance from it.
    fn end_paragraph(&mut self, gap: Gap) {
        let has_text = !self.runs.is_empty();
        let runs = trimmed(std::mem::take(&mut self.runs));
        if !runs.is_empty() {
            let before = std::mem::take(&mut self.gap);
            self.blocks.push((before, Block::Paragraph(runs)));
        } else if has_text {
            // Mail programs and chats write empty lines like that.
            self.gap = Gap::Paragraph;
        }
        self.gap = self.gap.max(gap);
    }

    fn block(&mut self, gap: Gap, block: Block) {
        self.end_paragraph(gap);
        self.blocks.push((self.gap, block));
        self.gap = gap;
    }

    fn blocks_in(&mut self, node: &Handle, look: &Look, depth: usize) -> Vec<(Gap, Block)> {
        let mut inside = Self::default();
        inside.children(node, look, depth);
        inside.end_paragraph(Gap::None);
        inside.blocks
    }

    /// Everything as one line of text.
    fn runs_in(&mut self, node: &Handle, look: &Look, depth: usize) -> Vec<Run> {
        let mut runs: Vec<Run> = Vec::new();
        for (_, block) in self.blocks_in(node, look, depth) {
            block.into_runs(&mut runs);
        }
        for run in &mut runs {
            run.text = run.text.replace('\n', " ");
        }
        runs
    }

    fn code(&mut self, node: &Handle) {
        let mut text = String::new();
        code_text(node, &mut text, 0);
        let text = text.replace('\u{a0}', " ").replace("\r\n", "\n");
        let text = text.trim_end().trim_start_matches('\n');
        if text.trim().is_empty() {
            return;
        }
        let block = Block::Code {
            language: language(node, 0).unwrap_or_default(),
            text: text.into(),
        };
        // Some editors make one block for each line, and some web pages as well.
        if let (
            Some((
                _,
                Block::Code {
                    text: above,
                    language,
                },
            )),
            true,
            true,
        ) = (
            self.blocks.last_mut(),
            self.runs.is_empty(),
            self.gap <= Gap::Line && tag(node) != "pre",
        ) && language.is_empty()
        {
            *above += "\n";
            *above += text;
            return;
        }
        let gap = if tag(node) == "pre" {
            Gap::Paragraph
        } else {
            Gap::Line
        };
        self.block(gap, block);
    }

    fn list(&mut self, node: &Handle, look: &Look, depth: usize) {
        let start = (tag(node) == "ol").then(|| {
            let start = attribute(node, "start");
            start.and_then(|start| start.parse().ok()).unwrap_or(1)
        });
        let mut items: Vec<Vec<(Gap, Block)>> = Vec::new();
        for child in node.children.borrow().iter() {
            match tag(child) {
                "li" => {
                    let look = look.inside(child, "li");
                    items.push(self.blocks_in(child, &look, depth + 1));
                }
                // Google Docs and Word put lists right into lists.
                "ul" | "ol" => {
                    let mut inside = Self::default();
                    inside.list(child, look, depth + 1);
                    match items.last_mut() {
                        Some(item) => item.extend(inside.blocks),
                        None => items.push(inside.blocks),
                    }
                }
                _ => {}
            }
        }
        items.retain(|item| !item.is_empty());
        if !items.is_empty() {
            self.block(Gap::Paragraph, Block::List(List { start, items }));
        }
    }

    /// In Word, an item is a paragraph that says how deep it is.
    fn word_list_item(&mut self, node: &Handle, look: &Look, depth: usize, level: usize) {
        let mut marker = String::new();
        word_marker(node, &mut marker, 0);
        let marker = marker.trim();
        let number = marker.trim_end_matches(['.', ')']);
        let is_numbered = number.len() < marker.len();
        let start = is_numbered.then(|| number.parse().unwrap_or(1));

        let mut inside = Self::default();
        let content = node.children.borrow();
        for child in content.iter().filter(|child| !is_word_marker(child)) {
            inside.read(child, look, depth + 1);
        }
        inside.end_paragraph(Gap::None);

        self.end_paragraph(Gap::Line);
        let mut blocks = &mut self.blocks;
        for _ in 1..level {
            let has_list = matches!(blocks.last(), Some((_, Block::List(_))));
            if !has_list {
                break;
            }
            let Some((_, Block::List(list))) = blocks.last_mut() else {
                return;
            };
            blocks = list.items.last_mut().expect("lists are never empty");
        }
        match blocks.last_mut() {
            Some((_, Block::List(list))) if list.start.is_some() == is_numbered => {
                list.items.push(inside.blocks);
            }
            _ => {
                let items = vec![inside.blocks];
                blocks.push((Gap::Line, Block::List(List { start, items })));
            }
        }
        self.gap = Gap::Paragraph;
    }

    fn table(&mut self, node: &Handle, look: &Look, depth: usize) {
        let mut rows = Vec::new();
        self.table_rows(node, look, depth, &mut rows);
        rows.retain(|row: &Vec<Vec<Run>>| row.iter().any(|cell| !is_blank(cell)));
        let widest = rows.iter().map(Vec::len).max().unwrap_or(0);
        match widest {
            0 => {}
            // Mail programs use tables to put things into their places.
            1 if rows.len() > 1 || !is_spreadsheet(node) => {
                self.boxed(node, look, depth, Gap::Line);
            }
            _ => self.block(Gap::Paragraph, Block::Table(rows)),
        }
    }

    fn table_rows(
        &mut self,
        node: &Handle,
        look: &Look,
        depth: usize,
        rows: &mut Vec<Vec<Vec<Run>>>,
    ) {
        if depth > DEEPEST {
            return;
        }
        for child in node.children.borrow().iter() {
            match tag(child) {
                "thead" | "tbody" | "tfoot" => self.table_rows(child, look, depth + 1, rows),
                "tr" => {
                    let cells = child.children.borrow();
                    let cells = cells.iter().filter(|cell| matches!(tag(cell), "td" | "th"));
                    let mut row = Vec::new();
                    for cell in cells {
                        let look = look.inside(cell, "td");
                        row.push(self.runs_in(cell, &look, depth + 2));
                        let span = attribute(cell, "colspan").and_then(|it| it.parse().ok());
                        let span: usize = span.unwrap_or(1).min(50);
                        row.resize(row.len() + span.saturating_sub(1), Vec::new());
                    }
                    rows.push(row);
                }
                _ => {}
            }
        }
    }
}

fn is_spreadsheet(table: &Handle) -> bool {
    let is_there = |name: &str| attribute(table, name).is_some();
    is_there("cellspacing") || is_there("data-sheets-root")
}

/// The text of code with all its spaces and lines.
fn code_text(node: &Handle, text: &mut String, depth: usize) {
    if depth > DEEPEST {
        return;
    }
    match &node.data {
        NodeData::Text { contents } => *text += &contents.borrow(),
        NodeData::Element { .. } => {
            let tag = tag(node);
            match tag {
                "br" => text.push('\n'),
                "script" | "style" | "button" => return,
                _ => {}
            }
            let is_line = depth > 0 && matches!(tag, "div" | "p" | "li" | "tr");
            if is_line && !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            let before = text.len();
            for child in node.children.borrow().iter() {
                code_text(child, text, depth + 1);
            }
            if is_line && (text.len() == before || !text.ends_with('\n')) {
                text.push('\n');
            }
        }
        _ => {}
    }
}

/// Web pages say it in a class such as `language-rust` or `highlight-source-rust`.
fn language(node: &Handle, depth: usize) -> Option<String> {
    let classes = attribute(node, "class").unwrap_or_default();
    let starts = ["language-", "lang-", "highlight-source-"];
    let found = classes.split_whitespace().find_map(|class| {
        let name = starts.iter().find_map(|start| class.strip_prefix(start))?;
        let is_name = |c: char| c.is_ascii_alphanumeric() || "+#-_".contains(c);
        (!name.is_empty() && name.len() < 20 && name.chars().all(is_name)).then(|| name.into())
    });
    if found.is_some() || depth > 3 {
        return found;
    }
    let children = node.children.borrow();
    children.iter().find_map(|child| language(child, depth + 1))
}

/// `mso-list:l0 level2 lfo1` is an item of a list in a list.
fn word_list_level(css: &str) -> Option<usize> {
    let list = property(css, "mso-list")?;
    let level = list
        .split(' ')
        .find_map(|part| part.strip_prefix("level"))?;
    level.parse().ok()
}

fn is_word_marker(node: &Handle) -> bool {
    if tag(node) != "span" {
        return false;
    }
    let is_ignored = |node: &Handle| {
        let css = attribute(node, "style").unwrap_or_default();
        property(&css, "mso-list").as_deref() == Some("ignore")
    };
    is_ignored(node) || node.children.borrow().iter().any(is_ignored)
}

fn word_marker(node: &Handle, marker: &mut String, depth: usize) {
    for child in node.children.borrow().iter() {
        if is_word_marker(child) {
            code_text(child, marker, 1);
        } else if depth < 3 {
            word_marker(child, marker, depth + 1);
        }
    }
}

fn is_blank(runs: &[Run]) -> bool {
    runs.iter().all(|run| run.text.trim().is_empty())
}

fn without_style(runs: Vec<Run>, change: impl Fn(&mut Style)) -> Vec<Run> {
    let mut merged: Vec<Run> = Vec::new();
    for mut run in runs {
        change(&mut run.style);
        match merged.last_mut() {
            Some(last) if last.style == run.style => last.text += &run.text,
            _ => merged.push(run),
        }
    }
    merged
}

/// Without spaces at both ends, and without spaces before line ends.
fn trimmed(mut runs: Vec<Run>) -> Vec<Run> {
    while let Some(first) = runs.first_mut() {
        first.text = first.text.trim_start_matches([' ', '\n']).into();
        if !first.text.is_empty() {
            break;
        }
        runs.remove(0);
    }
    while let Some(last) = runs.last_mut() {
        last.text.truncate(last.text.trim_end().len());
        if !last.text.is_empty() {
            break;
        }
        runs.pop();
    }
    runs
}

fn write_blocks(out: &mut String, blocks: &[(Gap, Block)], indent: &str) {
    for (index, (gap, block)) in blocks.iter().enumerate() {
        if index > 0 {
            let is_apart = |block: &Block| !matches!(block, Block::Paragraph(_));
            let is_list = matches!(block, Block::List(_)) && indent.ends_with(' ');
            let needs_space = is_apart(block) || is_apart(&blocks[index - 1].1);
            let is_paragraph = *gap == Gap::Paragraph || needs_space;
            if is_paragraph && !is_list {
                let _ = write!(out, "\n{}", indent.trim_end());
            }
            let _ = write!(out, "\n{indent}");
        }
        write_block(out, block, indent);
    }
}

fn write_block(out: &mut String, block: &Block, indent: &str) {
    let lines = |out: &mut String, text: &str| {
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                let line_start = if line.is_empty() {
                    indent.trim_end()
                } else {
                    indent
                };
                let _ = write!(out, "\n{line_start}");
            }
            *out += line;
        }
    };
    match block {
        Block::Paragraph(runs) => lines(out, &inline(runs)),
        Block::Heading(level, runs) => {
            let _ = write!(out, "{} {}", "#".repeat(*level), inline(runs));
        }
        Block::Code { language, text } => {
            let longest = text.lines().map(|line| {
                let line = line.trim_start();
                line.len() - line.trim_start_matches('`').len()
            });
            let signs = "`".repeat((longest.max().unwrap_or(0) + 1).max(3));
            lines(out, &format!("{signs}{language}\n{text}\n{signs}"));
        }
        Block::List(List { start, items }) => {
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    let _ = write!(out, "\n{indent}");
                }
                let marker = match start {
                    Some(start) => format!("{}. ", start + index),
                    None => "- ".into(),
                };
                *out += &marker;
                let indent = format!("{indent}{}", " ".repeat(marker.len()));
                write_blocks(out, item, &indent);
            }
        }
        Block::Quote(blocks) => {
            *out += "> ";
            write_blocks(out, blocks, &format!("{indent}> "));
        }
        Block::Table(rows) => {
            let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
            for (index, row) in rows.iter().enumerate() {
                if index > 0 {
                    let _ = write!(out, "\n{indent}");
                }
                *out += "|";
                for column in 0..columns {
                    let cell = row.get(column).map(|cell| inline(cell)).unwrap_or_default();
                    let _ = write!(out, " {} |", cell.trim().replace('|', "\\|"));
                }
                if index == 0 {
                    let _ = write!(out, "\n{indent}|{}", " --- |".repeat(columns));
                }
            }
        }
        Block::Rule => *out += "---",
    }
}

/// The text with its signs. If that wouldn't be read as it was meant, it stays without them.
fn inline(runs: &[Run]) -> String {
    let marked = with_signs(runs);
    let expected = plain_runs(runs);
    if read_back(&marked) == expected {
        return marked;
    }
    let escaped: Vec<Run> = runs
        .iter()
        .map(|run| Run {
            text: if run.style.is_code {
                run.text.clone()
            } else {
                escaped(&run.text)
            },
            style: run.style.clone(),
        })
        .collect();
    let marked = with_signs(&escaped);
    if read_back(&marked) == expected {
        return marked;
    }
    runs.iter().map(|run| run.text.as_str()).collect()
}

fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if "\\*_`[]<>~#|".contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn with_signs(runs: &[Run]) -> String {
    let mut out = String::new();
    let mut open: Vec<&str> = Vec::new();
    let mut index = 0;
    while index < runs.len() {
        let run = &runs[index];
        if let Some(link) = &run.style.link {
            // The text of a link has its own formatting inside.
            let count = runs[index..]
                .iter()
                .take_while(|run| run.style.link.as_ref() == Some(link))
                .count();
            let inside = runs[index..index + count].to_vec();
            let inside = without_style(inside, |style| style.link = None);
            let text: String = inside.iter().map(|run| run.text.as_str()).collect();
            index += count;
            change_signs(&mut out, &mut open, &[]);
            let address = link.strip_prefix("mailto:").unwrap_or(link);
            let (before, text) = text.split_at(text.len() - text.trim_start().len());
            let (text, after) = text.split_at(text.trim_end().len());
            out += before;
            if text.is_empty() || text == address || text == link.trim_end_matches('/') {
                out += text;
            } else {
                let marked = with_signs(&trimmed(inside));
                let link = link
                    .replace(' ', "%20")
                    .replace('(', "%28")
                    .replace(')', "%29");
                let _ = write!(out, "[{}]({link})", marked.replace('\n', " "));
            }
            out += after;
            continue;
        }
        index += 1;
        if run.style.is_code {
            let text = run.text.trim_matches('\n').replace('\n', " ");
            change_signs(&mut out, &mut open, &signs(&run.style));
            let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat(longest + 1);
            let space = if text.starts_with('`') || text.ends_with('`') {
                " "
            } else {
                ""
            };
            if text.trim().is_empty() {
                out += &text;
            } else {
                let _ = write!(out, "{fence}{space}{text}{space}{fence}");
            }
            continue;
        }
        // Signs must touch the text that they're for, and can't go over an empty line.
        let (before, rest) = run
            .text
            .split_at(run.text.len() - run.text.trim_start().len());
        let (text, after) = rest.split_at(rest.trim_end().len());
        if text.is_empty() {
            let next = runs
                .get(index)
                .map(|next| signs(&next.style))
                .unwrap_or_default();
            let kept: Vec<&str> = open
                .iter()
                .copied()
                .filter(|it| next.contains(it))
                .collect();
            change_signs(&mut out, &mut open, &kept);
            out += &run.text;
            continue;
        }
        let wanted = signs(&run.style);
        let kept: Vec<&str> = open
            .iter()
            .copied()
            .filter(|it| wanted.contains(it))
            .collect();
        change_signs(&mut out, &mut open, &kept);
        out += before;
        change_signs(&mut out, &mut open, &wanted);
        out += text;
        let next = runs
            .get(index)
            .map(|next| signs(&next.style))
            .unwrap_or_default();
        if !after.is_empty() {
            let kept: Vec<&str> = open
                .iter()
                .copied()
                .filter(|it| next.contains(it))
                .collect();
            change_signs(&mut out, &mut open, &kept);
        }
        out += after;
    }
    change_signs(&mut out, &mut open, &[]);
    out
}

fn signs(style: &Style) -> Vec<&'static str> {
    let signs = [
        (style.is_bold, "**"),
        (style.is_italic, "*"),
        (style.is_deleted, "~~"),
    ];
    let signs = signs.into_iter().filter(|(is_on, _)| *is_on);
    signs.map(|(_, sign)| sign).collect()
}

/// Closes and opens signs until exactly the wanted ones are open.
fn change_signs<'a>(out: &mut String, open: &mut Vec<&'a str>, wanted: &[&'a str]) {
    while let Some(position) = open.iter().position(|sign| !wanted.contains(sign)) {
        for sign in open.drain(position..).rev() {
            *out += sign;
        }
    }
    for sign in wanted {
        if !open.contains(sign) {
            *out += sign;
            open.push(sign);
        }
    }
}

/// Each character with its style, without spaces and links.
type Read = Vec<(char, [bool; 4])>;

fn plain_runs(runs: &[Run]) -> Read {
    let characters = runs.iter().flat_map(|run| {
        let Style {
            is_bold,
            is_italic,
            is_deleted,
            is_code,
            ..
        } = run.style;
        let style = [is_bold, is_italic, is_deleted, is_code];
        run.text.chars().map(move |character| (character, style))
    });
    characters
        .filter(|(character, _)| !character.is_whitespace())
        .collect()
}

fn read_back(markdown: &str) -> Read {
    let mut read = Read::new();
    let mut depths = [0_usize; 4];
    for event in Parser::new_ext(markdown, Options::ENABLE_STRIKETHROUGH) {
        let mut add = |text: &str, is_code: bool| {
            let mut style = depths.map(|depth| depth > 0);
            style[3] |= is_code;
            let characters = text.chars().filter(|character| !character.is_whitespace());
            read.extend(characters.map(|character| (character, style)));
        };
        match event {
            Event::Text(text) => add(&text, false),
            Event::Code(text) => add(&text, true),
            Event::Start(Tag::Strong) => depths[0] += 1,
            Event::Start(Tag::Emphasis) => depths[1] += 1,
            Event::Start(Tag::Strikethrough) => depths[2] += 1,
            Event::End(TagEnd::Strong) => depths[0] -= 1,
            Event::End(TagEnd::Emphasis) => depths[1] -= 1,
            Event::End(TagEnd::Strikethrough) => depths[2] -= 1,
            Event::Start(Tag::Paragraph | Tag::Link { .. })
            | Event::End(TagEnd::Paragraph | TagEnd::Link)
            | Event::SoftBreak
            | Event::HardBreak => {}
            // A list, a heading and so on, where there should only be text.
            _ => read.push(('\u{fffd}', [false; 4])),
        }
    }
    read
}

#[cfg(test)]
mod tests;
