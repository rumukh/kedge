//! What the elements of a page mean for its text.

use std::borrow::Cow;

use html5gum::StartTag;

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

pub fn value<'a>(tag: &'a StartTag<()>, name: &str) -> Option<Cow<'a, str>> {
    let value = tag.attributes.get(name.as_bytes())?;
    Some(String::from_utf8_lossy(&value.value))
}

pub fn number(tag: &StartTag<()>, name: &str) -> Option<i64> {
    value(tag, name)?.trim().parse().ok()
}

pub fn has(tag: &StartTag<()>, name: &str, expected: &str) -> bool {
    value(tag, name).is_some_and(|value| value.trim().eq_ignore_ascii_case(expected))
}

fn has_class(tag: &StartTag<()>, name: &str) -> bool {
    value(tag, "class").is_some_and(|class| class.split_whitespace().any(|it| it == name))
}

/// Whether it's a line of code, and nothing but the page's style says so.
pub fn is_line(tag: &StartTag<()>) -> bool {
    has_class(tag, "line") || has_class(tag, "token-line") || value(tag, "data-line").is_some()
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

pub fn part_of(tag: &StartTag<()>) -> Option<Part> {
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

pub fn audience_of(tag: &StartTag<()>) -> Audience {
    let name = tag.name.as_slice();
    let role = value(tag, "role").unwrap_or_default();
    let role = role.trim();
    // A click shows the others, for example the same command for another system.
    let is_one_of_several = matches!(role, "tab" | "tabpanel");
    match name {
        _ if is_one_of_several => return Audience::Everyone,
        b"script" | b"style" | b"template" | b"noscript" | b"svg" | b"canvas" | b"iframe"
        | b"object" | b"audio" | b"video" | b"select" | b"datalist" | b"textarea" | b"button" => {
            return Audience::Browsers;
        }
        _ => {}
    }
    let is_off = value(tag, "hidden").is_some() && !has(tag, "hidden", "until-found");
    let is_closed = name == b"dialog" && value(tag, "open").is_none();
    let is_invisible = value(tag, "style").is_some_and(|style| {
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
pub fn language_of(tag: &StartTag<()>) -> Option<String> {
    const STARTS: [&str; 6] = [
        "language-",
        "lang-",
        "highlight-source-",
        "highlight-text-",
        "highlight-",
        "brush:",
    ];
    let named = value(tag, "data-lang").or_else(|| value(tag, "data-language"));
    let class = value(tag, "class").unwrap_or_default();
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
    let found = named.as_deref().or_else(in_class).or_else(by_itself)?;
    let found = found.trim_end_matches(';').to_lowercase();
    let is_name = |c: char| c.is_ascii_alphanumeric() || "+#-_.".contains(c);
    let says_something = !["none", "text", "plaintext", "default"].contains(&&*found);
    (says_something && found.len() < 20 && found.chars().all(is_name)).then_some(found)
}
