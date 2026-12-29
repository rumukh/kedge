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
#[cfg_attr(not(windows), allow(dead_code))]
pub fn from_clipboard(content: &[u8]) -> String {
    let start = content.iter().position(|byte| *byte == b'<');
    let page = &content[start.unwrap_or(content.len())..];
    String::from_utf8_lossy(page).trim_end_matches('\0').into()
}

fn parse(html: &str) -> RcDom {
    parse_document(RcDom::default(), ParseOpts::default()).one(html)
}

fn read(page: &RcDom) -> Vec<(Gap, Block)> {
    let mut reader = Reader::default();
    reader.read(&page.document, &Look::default(), 0);
    let is_one_cell = reader.is_one_cell;
    let mut blocks = reader.finish();
    if is_one_cell && let [(_, Block::Paragraph(runs))] = &mut blocks[..] {
        // One cell of a spreadsheet is just a text.
        *runs = without_style(std::mem::take(runs), |style| *style = Style::default());
    }
    blocks
}

/// For the rare programs that only give formatted text.
pub fn to_plain_text(html: &str) -> String {
    let lines = read(&parse(html)).into_iter().map(|(_, block)| {
        let mut runs = Vec::new();
        block.into_runs(&mut runs);
        runs.into_iter().map(|run| run.text).collect::<String>()
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// `None` if there's no formatting that Markdown knows. Then the plain text is better, because it
/// still has all its spaces. It's also better if the page is so unusual that something of it would
/// be missing.
pub fn to_markdown(html: &str) -> Option<String> {
    let page = parse(html);
    let blocks = read(&page);
    let is_formatted = blocks.iter().any(|(_, block)| block.is_formatted());
    if !is_formatted || is_single_line(&blocks) || letters_of(&blocks) < letters_in(&page) {
        return None;
    }
    let mut markdown = String::new();
    write_blocks(&mut markdown, &blocks, "");
    Some(markdown.trim_end().to_owned())
}

/// One line of code is mostly a name or a command, and belongs into a sentence.
fn is_single_line(blocks: &[(Gap, Block)]) -> bool {
    matches!(blocks, [(_, Block::Code { text, .. })] if !text.trim_end().contains('\n'))
}

/// Digits count as well, because a wrong number is worse than a missing word.
fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

fn letters_of(blocks: &[(Gap, Block)]) -> usize {
    let runs = |runs: &[Run]| -> usize { runs.iter().map(|run| letters(&run.text)).sum() };
    let blocks = blocks.iter().map(|(_, block)| match block {
        Block::Paragraph(text) | Block::Heading(_, text) => runs(text),
        Block::Code { text, numbers, .. } => letters(text) + numbers,
        Block::List(list) => list.items.iter().map(|item| letters_of(item)).sum(),
        Block::Quote(blocks) => letters_of(blocks),
        Block::Table(rows) => rows.iter().flatten().map(|cell| runs(cell)).sum(),
        Block::Rule => 0,
    });
    blocks.sum()
}

/// How many letters a reader has seen on the page.
fn letters_in(page: &RcDom) -> usize {
    let mut count = 0;
    let mut nodes = vec![(page.document.clone(), false)];
    while let Some((node, is_in_heading)) = nodes.pop() {
        if let NodeData::Text { contents } = &node.data {
            count += letters(&contents.borrow());
        }
        let tag = tag(&node);
        if !is_left_out(&node, tag, is_in_heading) && !is_word_marker(&node) {
            let is_in_heading = is_in_heading || heading_level(tag).is_some();
            let children = node.children.borrow();
            nodes.extend(children.iter().map(|child| (child.clone(), is_in_heading)));
        }
    }
    count
}

fn heading_level(tag: &str) -> Option<usize> {
    let level = tag.strip_prefix('h')?.parse().ok()?;
    (1..=6).contains(&level).then_some(level)
}

/// What isn't text for a reader.
fn is_left_out(node: &Handle, tag: &str, is_in_heading: bool) -> bool {
    match tag {
        "head" | "script" | "style" | "title" | "template" | "noscript" | "svg" | "select" => true,
        // Mostly something like "Copy". But headings that can be unfolded are often made of one.
        "button" => !is_in_heading,
        _ => {
            let css = attribute(node, "style").unwrap_or_default();
            property(&css, "display").as_deref() == Some("none")
        }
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
    Code {
        language: String,
        text: String,
        /// How many digits the numbers of its lines have. They were left out.
        numbers: usize,
    },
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
    is_in_heading: bool,
}

#[derive(Default)]
struct Reader {
    blocks: Vec<(Gap, Block)>,
    /// The text that no block has yet.
    runs: Vec<Run>,
    gap: Gap,
    /// Whether one cell of a spreadsheet is in it.
    is_one_cell: bool,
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
            Self::Code { text, .. } => runs.push(Run {
                text,
                style: Style {
                    is_code: true,
                    ..Style::default()
                },
            }),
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
            "pre" => (look.keeps_spaces, look.is_monospaced) = (true, true),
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
        // Newer browsers say it with the second one.
        let spaces = property(&css, "white-space");
        if let Some(value) = spaces.or_else(|| property(&css, "white-space-collapse")) {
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
        if is_left_out(node, tag, look.is_in_heading) {
            return;
        }
        let look = look.inside(node, tag);
        match tag {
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
                look.is_in_heading = true;
                // All of it is bold anyway.
                look.style.is_bold = false;
                let runs = in_one_line(Self::blocks_in(node, &look, depth));
                let runs = without_style(runs, |style| style.is_bold = false);
                if !is_blank(&runs) {
                    let level = heading_level(tag).unwrap_or(1);
                    self.block(Gap::Paragraph, Block::Heading(level, runs));
                }
            }
            "pre" => match only_table(node) {
                Some(table) => self.table(&table, &look, depth, language(node, 0)),
                None => self.code(node),
            },
            "ul" | "ol" => self.list(node, &look, depth),
            // Without a list around it.
            "li" => self.boxed(node, &look, depth, Gap::Line),
            "blockquote" => {
                let blocks = Self::blocks_in(node, &look, depth);
                if !blocks.is_empty() {
                    self.block(Gap::Paragraph, Block::Quote(blocks));
                }
            }
            "table" => self.table(node, &look, depth, language(node, 0)),
            "p" | "dl" | "figure" => {
                let css = attribute(node, "style").unwrap_or_default();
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
            | "figcaption" | "caption" | "center" => {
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

    fn finish(mut self) -> Vec<(Gap, Block)> {
        self.end_paragraph(Gap::None);
        self.blocks
    }

    fn blocks_in(node: &Handle, look: &Look, depth: usize) -> Vec<(Gap, Block)> {
        Self::inside(node, look, depth).blocks
    }

    /// The content of an element on its own.
    fn inside(node: &Handle, look: &Look, depth: usize) -> Self {
        let mut inside = Self::default();
        inside.children(node, look, depth);
        inside.end_paragraph(Gap::None);
        inside
    }

    /// Adds the content of an element, which keeps its distances.
    fn add(&mut self, inside: Self, gap: Gap) {
        self.end_paragraph(gap);
        for (own, block) in inside.blocks {
            let gap = std::mem::take(&mut self.gap).max(own);
            self.blocks.push((gap, block));
        }
        self.gap = self.gap.max(gap).max(inside.gap);
    }

    fn code(&mut self, node: &Handle) {
        let text = code_in(node);
        let text = text.trim_start_matches('\n');
        if text.trim().is_empty() {
            return;
        }
        let block = Block::Code {
            language: language(node, 0).unwrap_or_default(),
            text: text.into(),
            numbers: 0,
        };
        // Some editors make one block for each line, and some web pages as well.
        if let (
            Some((
                _,
                Block::Code {
                    text: above,
                    language,
                    ..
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
        let mut items = Vec::new();
        add_items(&mut items, node, look, depth);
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
        let inside = inside.finish();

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
                list.items.push(inside);
            }
            _ => {
                let items = vec![inside];
                blocks.push((Gap::Line, Block::List(List { start, items })));
            }
        }
        self.gap = Gap::Paragraph;
    }

    fn table(&mut self, node: &Handle, look: &Look, depth: usize, language: Option<String>) {
        let mut table = Table::default();
        table.collect(node, look, depth);
        for caption in &table.captions {
            self.element(caption, look, depth + 1);
        }
        // GitHub says it with this one, because what's code there isn't always marked as such. But
        // it also puts comments into such tables.
        let is_from_github = attribute(node, "data-paste-markdown-skip").is_some();
        if is_from_github {
            let paragraphs = [
                "p",
                "ul",
                "ol",
                "blockquote",
                "table",
                "h1",
                "h2",
                "h3",
                "h4",
                "h5",
                "h6",
            ];
            for cell in table.rows.iter_mut().flatten() {
                let classes = attribute(&cell.node, "class").unwrap_or_default();
                let is_comment = classes.contains("comment-body");
                cell.is_code = !is_comment && !has_any(&cell.node, &paragraphs, 0);
            }
        }
        let cells = || table.rows.iter().flatten();
        let is_in_code = look.keeps_spaces && look.is_monospaced;
        // Without any other sign, numbers could mean something, for example the codes of errors.
        let numbers = if is_in_code || is_from_github || cells().any(Cell::is_surely_code) {
            table.number_columns()
        } else {
            Vec::new()
        };
        let rows = || {
            table
                .rows
                .iter()
                .filter(|row| row.iter().any(Cell::has_text))
        };
        let code_rows = rows().filter(|row| is_code_row(row, &numbers)).count();
        if code_rows * 2 > rows().count() {
            self.code_table(&table, &numbers, depth, &language.unwrap_or_default());
        } else if table.columns() < 2 {
            self.is_one_cell |= is_spreadsheet(node) && rows().count() == 1;
            // Mail programs use tables to put things into their places.
            for cell in cells() {
                self.add(cell.read(depth), Gap::Line);
            }
        } else {
            let has_borders = attribute(node, "border").is_some_and(|border| border != "0");
            // One line can also be there to set something apart.
            let has_borders = has_borders || cells().all(|cell| cell.has_border);
            self.data_table(&table, table.has_head || has_borders, depth);
        }
    }

    fn data_table(&mut self, table: &Table, is_for_reading: bool, depth: usize) {
        let rows = table.rows.iter();
        let rows = rows.filter(|row| row.iter().any(Cell::has_text));
        let rows = rows.map(|row| {
            let cells = row.iter().map(|cell| (cell.column, cell.read(depth)));
            cells.collect::<Vec<_>>()
        });
        let rows: Vec<_> = rows.collect();
        let is_too_much = |cell: &Self| {
            let mut blocks = cell.blocks.iter().map(|(_, block)| block);
            let is_large = |block: &Block| match block {
                Block::Table(_) => true,
                Block::Code { text, .. } => text.contains('\n'),
                Block::List(_) | Block::Quote(_) => !is_for_reading,
                _ => false,
            };
            !is_for_reading && cell.blocks.len() > 1 || blocks.any(is_large)
        };
        if rows.iter().flatten().any(|(_, cell)| is_too_much(cell)) {
            // It wouldn't fit into the lines of a table.
            for (_, cell) in rows.into_iter().flatten() {
                self.add(cell, Gap::Line);
            }
            return;
        }
        let rows = rows.into_iter().map(|cells| {
            let mut row = Vec::new();
            for (column, cell) in cells {
                // Before it, there can be one that takes several columns, or one from above.
                row.resize(column, Vec::new());
                row.push(in_one_line(cell.blocks));
            }
            row.resize(table.columns(), Vec::new());
            row
        });
        let rows: Vec<Vec<Vec<Run>>> = rows.collect();
        if !rows.is_empty() {
            self.block(Gap::Paragraph, Block::Table(rows));
        }
    }

    /// Diffs and code with line numbers are tables on many web pages.
    fn code_table(&mut self, table: &Table, numbers: &[usize], depth: usize, language: &str) {
        let (mut code, mut left_out) = (String::new(), 0);
        let write = |reader: &mut Self, code: &mut String, left_out: &mut usize| {
            let text = std::mem::take(code);
            let text = text.trim_end().trim_start_matches('\n');
            if !text.is_empty() {
                let block = Block::Code {
                    language: language.into(),
                    text: text.into(),
                    numbers: std::mem::take(left_out),
                };
                reader.block(Gap::Paragraph, block);
            }
        };
        for row in &table.rows {
            let own = row.iter().filter(|cell| cell.is_in(numbers));
            left_out += own.map(|cell| letters(&cell.text)).sum::<usize>();
            let cells = || row.iter().filter(|cell| !cell.is_in(numbers));
            if cells().all(|cell| !cell.has_text() || cell.is_code) {
                let texts = cells().filter(|cell| cell.has_text());
                let texts: Vec<&str> = texts.map(|cell| cell.text.as_str()).collect();
                code += &texts.join("\t");
                code.push('\n');
                continue;
            }
            // For example a comment between two lines.
            write(self, &mut code, &mut left_out);
            for cell in cells() {
                self.add(cell.read(depth), Gap::Paragraph);
            }
        }
        write(self, &mut code, &mut left_out);
    }
}
/// The items of a list. What's between them belongs to the one before it.
fn add_items(items: &mut Vec<Vec<(Gap, Block)>>, node: &Handle, look: &Look, depth: usize) {
    if depth > DEEPEST {
        return;
    }

    fn add_loose(items: &mut Vec<Vec<(Gap, Block)>>, loose: &mut Reader) {
        let blocks = std::mem::take(loose).finish();
        match items.last_mut() {
            Some(item) => item.extend(blocks),
            None => items.push(blocks),
        }
    }
    let mut loose = Reader::default();
    for child in node.children.borrow().iter() {
        let tag = tag(child);
        if is_left_out(child, tag, false) {
            continue;
        }
        if tag == "li" {
            add_loose(items, &mut loose);
            let look = look.inside(child, tag);
            items.push(Reader::blocks_in(child, &look, depth + 1));
        } else if has_items(child, 0) {
            add_loose(items, &mut loose);
            add_items(items, child, &look.inside(child, tag), depth + 1);
        } else {
            // Google Docs and Word put lists right into lists.
            loose.read(child, look, depth + 1);
        }
    }
    add_loose(items, &mut loose);
}

/// Whether an element that isn't a list has items in it.
fn has_items(node: &Handle, depth: usize) -> bool {
    if matches!(tag(node), "" | "ul" | "ol" | "table") || depth > 10 {
        return false;
    }
    let children = node.children.borrow();
    children
        .iter()
        .any(|child| tag(child) == "li" || has_items(child, depth + 1))
}

/// The table that an element consists of, if there's nothing else in it.
fn only_table(node: &Handle) -> Option<Handle> {
    let mut node = node.clone();
    for _ in 0..10 {
        let mut children = node.children.borrow().clone();
        children.retain(|child| {
            !matches!(&child.data, NodeData::Text { contents } if contents.borrow().trim().is_empty())
        });
        let [child] = &children[..] else {
            return None;
        };
        if tag(child) == "table" {
            return Some(child.clone());
        }
        node = child.clone();
    }
    None
}

/// Whether any of these elements is somewhere inside of another one.
fn has_any(node: &Handle, tags: &[&str], depth: usize) -> bool {
    let children = node.children.borrow();
    depth <= DEEPEST
        && children
            .iter()
            .any(|child| tags.contains(&tag(child)) || has_any(child, tags, depth + 1))
}

#[derive(Default)]
struct Table {
    captions: Vec<Handle>,
    rows: Vec<Vec<Cell>>,
    /// For how many more rows each column belongs to a cell from above.
    covered: Vec<usize>,
    has_head: bool,
}

struct Cell {
    node: Handle,
    look: Look,
    column: usize,
    /// How many columns it takes.
    span: usize,
    /// All of its text, without any formatting.
    text: String,
    /// Whether all of its text is code.
    is_code: bool,
    has_border: bool,
}

impl Cell {
    fn has_text(&self) -> bool {
        !self.text.trim().is_empty()
    }

    /// Whether it has lines of code, and not only a name.
    fn is_surely_code(&self) -> bool {
        let has_lines = self.text.starts_with([' ', '\t']) || self.text.contains('\n');
        self.is_code && (has_lines || has_any(&self.node, &["pre"], 0))
    }

    fn is_in(&self, columns: &[usize]) -> bool {
        self.span == 1 && columns.contains(&self.column)
    }

    /// `depth` is that of the table.
    fn read(&self, depth: usize) -> Reader {
        Reader::inside(&self.node, &self.look, depth + 2)
    }
}

impl Table {
    fn collect(&mut self, node: &Handle, look: &Look, depth: usize) {
        if depth > DEEPEST {
            return;
        }
        for child in node.children.borrow().iter() {
            let tag = tag(child);
            if is_left_out(child, tag, false) {
                continue;
            }
            match tag {
                "caption" => self.captions.push(child.clone()),
                "thead" | "tbody" | "tfoot" => {
                    self.has_head |= tag == "thead";
                    self.covered.clear();
                    self.collect(child, &look.inside(child, tag), depth + 1);
                }
                "tr" => self.collect_cells(child, &look.inside(child, tag), depth + 1),
                _ => {}
            }
        }
    }

    fn collect_cells(&mut self, node: &Handle, look: &Look, depth: usize) {
        let mut row: Vec<Cell> = Vec::new();
        let covered = std::mem::take(&mut self.covered);
        self.covered = covered.iter().map(|rows| rows.saturating_sub(1)).collect();
        let mut column = 0;
        for child in node.children.borrow().iter() {
            let tag = tag(child);
            if !matches!(tag, "td" | "th") || is_left_out(child, tag, false) {
                continue;
            }
            self.has_head |= tag == "th";
            while covered.get(column).is_some_and(|rows| *rows > 0) {
                column += 1;
            }
            let number = |name: &str| {
                let number = attribute(child, name)?.parse::<usize>();
                number.ok().filter(|number| *number > 0)
            };
            let span = number("colspan").unwrap_or(1).min(50);
            let end = column + span;
            if let Some(rows) = number("rowspan").filter(|rows| *rows > 1) {
                let len = self.covered.len().max(end);
                self.covered.resize(len, 0);
                self.covered[column..end].fill(rows - 1);
            }
            let css = attribute(child, "style").unwrap_or_default();
            let look = look.inside(child, tag);
            row.push(Cell {
                column,
                span,
                text: cell_text(child, depth),
                is_code: is_all_code(child, &look, 0),
                has_border: css.split(';').any(is_border),
                node: child.clone(),
                look,
            });
            column = end;
        }
        self.rows.push(row);
    }
    fn columns(&self) -> usize {
        let ends = self.rows.iter().filter_map(|row| row.last());
        ends.map(|last| last.column + last.span).max().unwrap_or(0)
    }

    /// The columns with the numbers of lines. The last one always has something else.
    fn number_columns(&self) -> Vec<usize> {
        let last = self.columns().saturating_sub(1);
        let numbers = (0..last).filter(|column| {
            let cells = self.rows.iter().flatten();
            let cells = cells.filter(|cell| cell.is_in(&[*column]));
            let words = cells.flat_map(|cell| cell.text.split_whitespace());
            let Ok(numbers) = words.map(str::parse).collect::<Result<Vec<u64>, _>>() else {
                return false;
            };
            // Others could mean something, for example the codes of errors.
            let steps = numbers.windows(2);
            let count = steps
                .filter(|step| step[1] == step[0].wrapping_add(1))
                .count();
            numbers.len() != 1 && count * 2 >= numbers.len().saturating_sub(1)
        });
        numbers.collect()
    }
}

/// Whether a row is a line of code, or several, next to its number.
fn is_code_row(row: &[Cell], numbers: &[usize]) -> bool {
    let cells = || {
        let cells = row.iter().filter(|cell| cell.has_text());
        cells.filter(|cell| !cell.is_in(numbers))
    };
    let has_number = row.iter().any(|cell| cell.is_in(numbers));
    let count = cells().count();
    // Names of parameters and the like are code as well, but there's something about them in the
    // next column.
    count > 0 && (count == 1 || has_number) && cells().all(|cell| cell.is_code)
}

fn is_all_code(node: &Handle, look: &Look, depth: usize) -> bool {
    if let NodeData::Text { contents } = &node.data {
        // A name in a sentence is also code, but not a line of it.
        let is_code = look.keeps_spaces && (look.is_monospaced || look.style.is_code);
        return is_code || contents.borrow().trim().is_empty();
    }
    let children = node.children.borrow();
    depth <= DEEPEST
        && children.iter().all(|child| {
            let tag = tag(child);
            is_left_out(child, tag, false)
                || is_all_code(child, &look.inside(child, tag), depth + 1)
        })
}

/// Whether a property of a style draws a line around something.
fn is_border(property: &str) -> bool {
    let Some((name, value)) = property.split_once(':') else {
        return false;
    };
    let has = |words: &[&str]| value.split_whitespace().any(|word| words.contains(&word));
    name.trim().starts_with("border")
        && has(&["solid", "dashed", "dotted", "double"])
        && !has(&["0", "0px", "0pt"])
}

/// The text of a cell with all its spaces. What only makes the source of the page readable isn't
/// part of it.
fn cell_text(cell: &Handle, depth: usize) -> String {
    let is_source = |node: &Handle| {
        matches!(&node.data, NodeData::Text { contents }
            if contents.borrow().trim().is_empty() && contents.borrow().contains('\n'))
    };
    let mut text = String::new();
    let children = cell.children.borrow();
    for child in children.iter().filter(|child| !is_source(child)) {
        code_text(child, &mut text, depth + 1);
    }
    without_end(&text)
}
fn is_spreadsheet(table: &Handle) -> bool {
    let is_there = |name: &str| attribute(table, name).is_some();
    is_there("cellspacing") || is_there("data-sheets-root")
}

/// Everything as one line of text.
fn in_one_line(blocks: Vec<(Gap, Block)>) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for (_, block) in blocks {
        block.into_runs(&mut runs);
    }
    for run in &mut runs {
        run.text = run.text.replace('\n', " ");
    }
    runs
}

fn code_in(node: &Handle) -> String {
    let mut text = String::new();
    code_text(node, &mut text, 0);
    without_end(&text)
}

fn without_end(code: &str) -> String {
    let mut code = code.replace('\u{a0}', " ").replace("\r\n", "\n");
    code.truncate(code.trim_end().len());
    code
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
                _ if is_left_out(node, tag, false) => return,
                "td" | "th" => {
                    *text += cell_text(node, depth).trim_matches('\n');
                    return;
                }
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
        Block::Code { language, text, .. } => {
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
