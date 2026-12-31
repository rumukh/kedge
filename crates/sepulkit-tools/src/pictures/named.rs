//! Images that an answer names, as in `![A chart](out/chart.png)`.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

use super::is_image;
use crate::paths;

/// An image that a text names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    /// As a parser understands it. That's how clients find it in the text.
    pub address: String,
    /// As it was written. In Markdown, the backslash in `C:\work\.out` only says that the full stop
    /// isn't a mark.
    written: String,
    /// What it shows, in words. It can be empty.
    text: String,
}

impl Named {
    /// What to call it.
    pub fn name(&self) -> String {
        let name = match self.text.trim() {
            "" => self.address.rsplit(['/', '\\']).next().unwrap_or_default(),
            text => text,
        };
        name.to_owned()
    }

    /// Whether there should be an image that Sepulkit can show.
    pub fn is_image(&self) -> bool {
        is_image(&self.address)
    }

    /// Where the file could be. It's empty if this isn't about a file, or if that's on another
    /// computer.
    pub fn places(&self, folder: &Path) -> Vec<PathBuf> {
        let mut places = Vec::new();
        for address in [&self.written, &self.address] {
            let paths = match scheme(address) {
                None => [Some(address.clone()), decoded(address)],
                Some(scheme) if scheme.eq_ignore_ascii_case("file") => [in_file_uri(address), None],
                Some(_) => [None, None],
            };
            for path in paths.into_iter().flatten().filter(|path| !path.is_empty()) {
                let path = paths::absolute(folder, &path);
                if !places.contains(&path) {
                    places.push(path);
                }
            }
        }
        places
    }
}

/// Looks for images in an answer while it's being written.
///
/// They're only certain once nothing that follows can change what came before, and that's also a good
/// place to show them: after a paragraph.
#[derive(Debug, Default)]
pub struct Finder {
    /// What nobody has looked at yet.
    text: String,
    /// Whether an image starts in there.
    has_mark: bool,
    /// How long it has to be before another look is worth the time.
    next_look: usize,
}

/// Up to here, the text is looked at after every paragraph. A longer one has to grow by a quarter in
/// between, or a long list with an image in it would take more time with each line.
const OFTEN: usize = 8_000;

impl Finder {
    /// Takes the next piece of a text. Returns the places in it where images belong, and which.
    pub fn add(&mut self, piece: &str) -> Vec<(usize, Vec<Named>)> {
        let mut found = Vec::new();
        let mut place = 0;
        for line in piece.split_inclusive('\n') {
            // The first half of a mark can be in the last piece.
            let start = self.text.len().saturating_sub(1);
            self.text.push_str(line);
            let mut new = self.text.as_bytes()[start..].windows(MARK.len());
            self.has_mark = self.has_mark || new.any(|part| part == MARK.as_bytes());
            place += line.len();
            let is_worth_it = self.has_mark && self.text.len() >= self.next_look;
            if !is_worth_it || !self.ends_with_empty_line() {
                continue;
            }
            let (is_done, images) = look(&self.text);
            if is_done {
                *self = Self::default();
                found.extend((!images.is_empty()).then_some((place, images)));
            } else if self.text.len() > OFTEN {
                self.next_look = self.text.len() + self.text.len() / 4;
            }
        }
        found
    }

    /// The text is complete. Returns the rest of its images.
    pub fn finish(&mut self) -> Vec<Named> {
        let rest = std::mem::take(self);
        match rest.has_mark {
            true => look(&rest.text).1,
            false => Vec::new(),
        }
    }

    fn ends_with_empty_line(&self) -> bool {
        let Some(text) = self.text.strip_suffix('\n') else {
            return false;
        };
        let last = text.rsplit_once('\n').map(|(_, last)| last);
        last.is_some_and(|last| last.trim().is_empty())
    }
}

/// What every image starts with.
const MARK: &str = "![";

/// All images in a text, and whether it ends with a paragraph or a title that isn't in a list or the
/// like. If an empty line has come after that, it's complete.
fn look(text: &str) -> (bool, Vec<Named>) {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut images: Vec<Named> = Vec::new();
    let mut known = HashSet::new();
    let mut open: Option<Named> = None;
    let (mut depth, mut is_simple) = (0_usize, false);
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        if depth == 0 {
            is_simple = matches!(event, Event::Start(Tag::Paragraph | Tag::Heading { .. }));
        }
        match event {
            Event::Start(tag) => {
                depth += 1;
                if let Tag::Image {
                    link_type: LinkType::Inline,
                    dest_url,
                    ..
                } = tag
                {
                    open = Some(Named {
                        address: dest_url.into_string(),
                        written: written(&text[range]),
                        text: String::new(),
                    });
                }
            }
            Event::End(end) => {
                depth = depth.saturating_sub(1);
                if end == TagEnd::Image
                    && let Some(image) = open.take()
                    && known.insert(image.address.clone())
                {
                    images.push(image);
                }
            }
            Event::Text(text) | Event::Code(text) => {
                if let Some(image) = &mut open {
                    image.text.push_str(&text);
                }
            }
            _ => {}
        }
    }
    (is_simple, images)
}

/// The address in the Markdown of an image.
fn written(image: &str) -> String {
    // What it shows can hardly have such a mark, but the title behind the address can.
    let mut addresses = image.match_indices("](").filter_map(|(at, marks)| {
        let rest = image[at + marks.len()..].trim_start().strip_suffix(')')?;
        match rest.strip_prefix('<') {
            Some(rest) => rest.split('>').next(),
            None => rest.split_whitespace().next(),
        }
    });
    addresses.next().unwrap_or_default().to_owned()
}

/// Such as `https`. The letter of a drive isn't one.
fn scheme(address: &str) -> Option<&str> {
    let (scheme, _) = address.split_once(':')?;
    let is_part = |char: char| char.is_ascii_alphanumeric() || "+-.".contains(char);
    (scheme.len() > 1 && scheme.chars().all(is_part)).then_some(scheme)
}

/// The path in an address such as `file:///C:/work/a%20b.png`.
fn in_file_uri(uri: &str) -> Option<String> {
    let (_, rest) = uri.split_once(':')?;
    let rest = rest.strip_prefix("//").unwrap_or(rest);
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    // Anything else before the first slash is the name of another computer.
    let path = rest
        .starts_with('/')
        .then(|| decoded(rest).unwrap_or_else(|| rest.to_owned()))?;
    let has_drive = path.as_bytes().get(2) == Some(&b':');
    Some(match has_drive {
        true => path[1..].to_owned(),
        false => path,
    })
}

/// `None` if there's nothing to decode in it, or if it isn't text then.
fn decoded(address: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(address.len());
    let mut parts = address.split('%');
    bytes.extend_from_slice(parts.next()?.as_bytes());
    let before = bytes.len();
    for part in parts {
        bytes.push(u8::from_str_radix(part.get(..2)?, 16).ok()?);
        bytes.extend_from_slice(&part.as_bytes()[2..]);
    }
    // A zero ends a path early in some system calls.
    let is_new = bytes.len() > before && !bytes.contains(&0);
    String::from_utf8(bytes).ok().filter(|_| is_new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(images: &[Named]) -> Vec<String> {
        let show = |image: &Named| format!("{}={}", image.name(), image.address);
        images.iter().map(show).collect()
    }

    #[test]
    fn images_are_found_when_nothing_can_change_them_any_more() {
        // They're found at each `§`, and the rest at the end.
        for (marked, expected) in [
            ("![A chart](a.png)", &["A chart=a.png"][..]),
            ("![A](a.png)\n", &["A=a.png"]),
            ("![A](a.png)\n\n§", &["A=a.png", ""]),
            (
                "Look:\n![](out/a.png)\n![*B* `c`](<b c.png> \"T\")\n \n§More",
                &["a.png=out/a.png B c=b c.png", ""],
            ),
            // The list may go on, so its images come with those of the next title or paragraph.
            (
                "- One\n\n  ![A](a.png)\n\n- Two\n\n# ![B](b.png)\n\n§![C](c.png)",
                &["A=a.png B=b.png", "C=c.png"],
            ),
            ("|a|\n|-|\n|![A](a.png) ![Again](a.png)|\n\n", &["A=a.png"]),
            // These aren't images.
            ("`![A](a.png)`\n\n```\n![B](b.png)\n\n", &[""]),
            ("![A][1]\n\n[1]: a.png\n\n", &[""]),
        ] {
            let text = marked.replace('§', "");
            let find = |pieces: &[&str]| {
                let mut finder = Finder::default();
                let (mut found, mut shown) = (Vec::new(), String::new());
                for piece in pieces {
                    let mut start = 0;
                    for (place, images) in finder.add(piece) {
                        found.push(show(&images).join(" "));
                        shown.push_str(&piece[start..place]);
                        shown.push('§');
                        start = place;
                    }
                    shown.push_str(&piece[start..]);
                }
                found.push(show(&finder.finish()).join(" "));
                (shown, found)
            };
            let (shown, found) = find(&[&text]);
            assert_eq!((&*shown, &found[..]), (marked, &strings(expected)[..]));
            // It makes no difference how it arrives.
            let letters: Vec<&str> = text.split_inclusive(|_| true).collect();
            assert_eq!(find(&letters), (shown, found), "{text:?}");
        }
    }

    /// Somebody waits for each of these answers.
    #[test]
    fn long_answers_dont_take_long() {
        let begun = std::time::Instant::now();
        let mut finder = Finder::default();
        let list = format!("- ![A](a.png)\n{}", "\n- b\n".repeat(20_000));
        let lines = list.split_inclusive('\n');
        assert_eq!(lines.map(|line| finder.add(line).len()).sum::<usize>(), 0);
        assert_eq!(show(&finder.finish()), ["A=a.png"]);
        // Without any image.
        let empty = "\n".repeat(200_000);
        assert!(finder.add(&empty).is_empty());
        let many: String = (0..20_000).map(|it| format!("![]({it}.png) ")).collect();
        assert_eq!(look(&many).1.len(), 20_000);
        let title = "](".repeat(50_000);
        assert_eq!(
            look(&format!("![](a.png \"{title}\")")).1[0].written,
            "a.png"
        );
        let took = begun.elapsed();
        assert!(took.as_secs() < 20, "{took:?}");
    }

    fn strings(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn a_file_can_have_many_addresses() {
        let folder = Path::new(if cfg!(windows) { r"C:\work" } else { "/work" });
        let places = |address: &str| -> Vec<String> {
            let images = look(&format!("![]({address})")).1;
            let places = images[0].places(folder).into_iter();
            let show = |path: PathBuf| path.display().to_string().replace('\\', "/");
            places.map(show).collect()
        };
        let home = folder.display().to_string().replace('\\', "/");
        let inside = |path: &str| format!("{home}/{path}");
        assert_eq!(places("out/a.png"), [inside("out/a.png")]);
        assert_eq!(places("<a b.png>"), [inside("a b.png")]);
        assert_eq!(
            places("a%20b.png"),
            [inside("a%20b.png"), inside("a b.png")]
        );
        assert_eq!(places("100%.png"), [inside("100%.png")]);
        for uri in ["file:///x/a%20b.png", "FILE://localhost/x/a%20b.png"] {
            assert!(places(uri)[0].ends_with("/x/a b.png"), "{uri}");
        }
        for elsewhere in [
            "https://example.com/a.png",
            "data:image/png;base64,AAAA",
            "file://server/share/a.png",
            "sandbox:/a.png",
        ] {
            assert_eq!(places(elsewhere), Vec::<String>::new(), "{elsewhere}");
        }
        if cfg!(windows) {
            // The parser would leave out one of the backslashes.
            let expected = ["C:/work/.out/a.png", "C:/work.out/a.png"];
            assert_eq!(places(r"C:\work\.out\a.png"), expected);
            assert_eq!(places("file:///C:/x/a.png"), ["C:/x/a.png"]);
        }
    }
}
