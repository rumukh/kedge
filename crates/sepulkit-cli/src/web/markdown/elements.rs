//! What the elements of a page mean for its text.

use super::pieces::Tag;

/// What has to be in front of the next word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gap {
    None,
    Space,
    Line,
    /// An empty line.
    Blank,
}

/// A part of the page that may be all that counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Main,
    Article,
    /// Only its ID says so.
    Content,
}

/// Who gets what's in an element.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Audience {
    Everyone,
    /// It's not a text, or only for people with a mouse.
    Browsers,
    /// The page doesn't show it, at least not at first.
    Nobody,
    /// Navigation and the like.
    Visitors,
    /// The same, unless it's within the text.
    VisitorsIfOutside,
}

pub fn number(tag: &Tag, name: &str) -> Option<i64> {
    tag.value(name)?.trim().parse().ok()
}

pub fn has(tag: &Tag, name: &str, expected: &str) -> bool {
    let value = tag.value(name);
    value.is_some_and(|value| value.trim().eq_ignore_ascii_case(expected))
}

fn has_class(tag: &Tag, name: &str) -> bool {
    let class = tag.value("class").unwrap_or_default();
    class.split_whitespace().any(|it| it == name)
}

/// Whether it's a line of code, and nothing but the page's style says so.
pub fn is_line(tag: &Tag) -> bool {
    has_class(tag, "line") || has_class(tag, "token-line") || tag.value("data-line").is_some()
}

/// These have no end.
pub fn is_void(name: &[u8]) -> bool {
    matches!(
        name,
        b"area" | b"base" | b"br" | b"col" | b"embed" | b"hr" | b"img" | b"input" | b"link"
    ) || matches!(name, b"meta" | b"param" | b"source" | b"track" | b"wbr")
}

pub fn is_heading(name: &[u8]) -> bool {
    matches!(name, b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6")
}

pub fn is_list(name: &[u8]) -> bool {
    matches!(name, b"ul" | b"ol" | b"menu" | b"dl")
}

pub fn is_of_table(name: &[u8]) -> bool {
    let is_section = matches!(name, b"thead" | b"tbody" | b"tfoot" | b"caption");
    is_section || matches!(name, b"table" | b"tr" | b"td" | b"th")
}

fn is_part_of_table(name: &[u8]) -> bool {
    matches!(name, b"tr" | b"thead" | b"tbody" | b"tfoot")
}

/// Images and formulas are other languages within a page.
pub fn is_foreign(name: &[u8]) -> bool {
    matches!(name, b"svg" | b"math")
}

/// Whether what's in such a part of an image or a formula is HTML again.
pub fn takes_html(name: &[u8]) -> bool {
    let is_of_image = matches!(name, b"foreignobject" | b"desc" | b"title");
    is_of_image
        || matches!(
            name,
            b"mtext" | b"mi" | b"mn" | b"mo" | b"ms" | b"annotation-xml"
        )
}

/// Whether such an element can't be in an image or a formula. If it seems to be, somebody has forgotten
/// their end.
pub fn breaks_out(name: &[u8]) -> bool {
    let is_block = is_heading(name) || is_list(name);
    is_block
        || matches!(
            name,
            b"b" | b"blockquote" | b"body" | b"br" | b"center" | b"code" | b"dd" | b"div" | b"dt"
        )
        || matches!(
            name,
            b"em" | b"hr" | b"i" | b"img" | b"li" | b"p" | b"pre" | b"span" | b"strong" | b"table"
        )
}

/// Some elements end where the next one starts, and nothing says so. This says whether one with this name
/// does, if nothing in between [keeps it open](keeps_open).
pub fn ends_before(name: &[u8], next: &[u8]) -> bool {
    match name {
        b"p" => gap_of(next) >= Gap::Line || is_of_table(next),
        b"li" => next == b"li",
        b"dt" | b"dd" => matches!(next, b"dt" | b"dd"),
        b"td" | b"th" => matches!(next, b"td" | b"th") || is_part_of_table(next),
        b"tr" => is_part_of_table(next),
        b"thead" | b"tbody" | b"tfoot" => next != b"tr" && is_part_of_table(next),
        b"a" => next == b"a",
        // This isn't in the rules. But otherwise, the whole page would be a heading if its end is missing.
        _ if is_heading(name) => {
            is_heading(next) || is_list(next) || matches!(next, b"p" | b"pre" | b"table")
        }
        _ => false,
    }
}

/// Whether the next element belongs to this one, and so it doesn't end anything around it. For example,
/// a list within an item has items of its own.
pub fn keeps_open(around: &[u8], next: &[u8]) -> bool {
    match next {
        _ if takes_html(around) => true,
        b"li" | b"dt" | b"dd" => is_list(around),
        b"td" | b"th" => matches!(around, b"tr" | b"table"),
        _ if is_part_of_table(next) => around == b"table",
        _ => matches!(around, b"td" | b"th"),
    }
}

/// What's in front of such an element and behind it.
pub fn gap_of(name: &[u8]) -> Gap {
    if is_heading(name) || is_list(name) {
        return Gap::Blank;
    }
    match name {
        b"p" | b"pre" | b"table" | b"blockquote" | b"hr" | b"figure" | b"details" | b"article"
        | b"section" | b"main" | b"header" | b"footer" | b"aside" | b"nav" | b"fieldset"
        | b"caption" => Gap::Blank,
        b"div" | b"address" | b"center" | b"figcaption" | b"summary" | b"form" | b"tr" | b"li"
        | b"legend" | b"dt" | b"dd" | b"body" => Gap::Line,
        b"td" | b"th" | b"button" => Gap::Space,
        _ => Gap::None,
    }
}

/// Whether the end of such an element also ends everything in it that was left open.
pub fn holds_others(name: &[u8]) -> bool {
    gap_of(name) >= Gap::Line && !is_heading(name) && !matches!(name, b"p" | b"dt" | b"dd")
}

pub fn part_of(tag: &Tag) -> Option<Part> {
    match tag.name.as_slice() {
        b"main" => return Some(Part::Main),
        _ if has(tag, "role", "main") => return Some(Part::Main),
        b"article" => return Some(Part::Article),
        b"div" | b"section" => {}
        _ => return None,
    }
    const IDS: [&str; 5] = [
        "content",
        "main",
        "main-content",
        "maincontent",
        "main_content",
    ];
    let is_content = IDS.iter().any(|id| has(tag, "id", id));
    is_content.then_some(Part::Content)
}

pub fn audience_of(tag: &Tag) -> Audience {
    let name = tag.name.as_slice();
    let role = tag.value("role").unwrap_or_default().trim();
    // A click shows the others, for example the same command for another system.
    let is_one_of_several = matches!(role, "tab" | "tabpanel");
    match name {
        _ if is_one_of_several => return Audience::Everyone,
        b"script" | b"style" | b"template" | b"noscript" | b"svg" | b"canvas" | b"iframe"
        | b"object" | b"audio" | b"video" | b"select" | b"datalist" | b"textarea" | b"button"
        | b"annotation-xml" | b"mphantom" => {
            return Audience::Browsers;
        }
        _ => {}
    }
    let is_off = tag.value("hidden").is_some() && !has(tag, "hidden", "until-found");
    let is_closed = name == b"dialog" && tag.value("open").is_none();
    let is_invisible = tag.value("style").is_some_and(|style| {
        let style: String = style.split_whitespace().collect();
        style.to_lowercase().contains("display:none")
    });
    if is_off || is_closed || is_invisible || has(tag, "aria-hidden", "true") {
        return Audience::Nobody;
    }
    match (name, role) {
        (b"nav", _) | (_, "navigation" | "search" | "menu" | "menubar" | "toolbar") => {
            Audience::Visitors
        }
        // On Wikipedia, the same article in 60 other languages would come before the text.
        (b"li", _) if has_class(tag, "interlanguage-link") => Audience::Visitors,
        (b"header" | b"footer" | b"aside", _) | (_, "banner" | "contentinfo" | "complementary") => {
            Audience::VisitorsIfOutside
        }
        _ => Audience::Everyone,
    }
}

/// The language of code, if there's a class such as `language-rust`, `highlight-source-rust` or
/// `brush: rust`. Often it's on something around the code.
pub fn language_of(tag: &Tag) -> Option<String> {
    const STARTS: [&str; 6] = [
        "language-",
        "lang-",
        "highlight-source-",
        "highlight-text-",
        "highlight-",
        "brush:",
    ];
    let named = tag.value("data-lang");
    let named = named.or_else(|| tag.value("data-language"));
    let class = tag.value("class").unwrap_or_default();
    let words: Vec<_> = class.split_whitespace().collect();
    let in_class = || {
        words.iter().enumerate().find_map(|(at, word)| {
            let name = STARTS.iter().find_map(|start| word.strip_prefix(start))?;
            // `brush: rust` is two words.
            match name {
                "" => words.get(at + 1).copied(),
                name => Some(name),
            }
        })
    };
    let is_code = matches!(tag.name.as_slice(), b"pre" | b"code");
    let by_itself = || match words[..] {
        // That's how rustdoc and Pandoc do it.
        ["rust", ..] if is_code => Some("rust"),
        ["sourceCode", language, ..] if is_code => Some(language),
        _ => None,
    };
    let found = named.or_else(in_class).or_else(by_itself)?;
    let found = found.trim_end_matches(';').to_lowercase();
    let is_name = |c: char| c.is_ascii_alphanumeric() || "+#-_.".contains(c);
    let says_something = !["none", "text", "plaintext", "default"].contains(&&*found);
    (says_something && found.len() < 20 && found.chars().all(is_name)).then_some(found)
}

/// So many are remembered. In real pages, it's less than a hundred.
const MOST_OPEN: usize = 500;

/// Elements that are open within another one, from the outside to the inside.
#[derive(Default)]
pub struct Nesting(Vec<Vec<u8>>);

impl Nesting {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn has(&self, name: &[u8]) -> bool {
        self.0.iter().any(|open| open == name)
    }

    pub fn inside_out(&self) -> impl Iterator<Item = &[u8]> {
        self.0.iter().rev().map(Vec::as_slice)
    }

    pub fn start(&mut self, name: &[u8]) {
        while self.0.last().is_some_and(|last| ends_before(last, name)) {
            self.0.pop();
        }
        if self.0.len() < MOST_OPEN {
            self.0.push(name.to_owned());
        }
    }

    /// Also ends everything within it. Returns whether it was there.
    pub fn end(&mut self, name: &[u8]) -> bool {
        let at = self.0.iter().rposition(|open| open == name);
        if let Some(at) = at {
            self.0.truncate(at);
        }
        at.is_some()
    }
}
