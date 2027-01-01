//! Looks for something in texts, the way people type it.
//!
//! It doesn't matter whether letters are large or small, and what no keyboard has counts as what people
//! type instead, see [`Plain`]. [`Words`] are what somebody looks for in many [`Texts`], and an
//! [`excerpt`] shows where they are in one.

use std::{mem, ops::Range};

use memchr::memmem::Finder;

/// A text with only small letters, and as people type it: models like to write `doesn’t`, `non‑empty`
/// or `10 000` with characters that no keyboard has. The end of a line is a space.
#[derive(Clone, Debug, Default)]
pub struct Plain {
    text: String,
    /// The places behind all characters that have become shorter, and by how many bytes the text up to
    /// there has.
    shorter: Vec<(usize, usize)>,
}

impl Plain {
    pub fn of(text: &str) -> Self {
        let mut plain = Self::default();
        plain.add(text);
        plain
    }

    pub fn add(&mut self, text: &str) {
        let start = self.text.len();
        self.text.reserve(text.len());
        let is_special = |byte: u8| byte == b'\n' || !byte.is_ascii();
        let mut rest = text;
        while let Some(at) = rest.bytes().position(is_special) {
            self.text.push_str(&rest[..at]);
            let mut chars = rest[at..].chars();
            let Some(char) = chars.next() else { break };
            rest = chars.as_str();
            let plain = match char {
                '\n' => ' ',
                '\u{2018}'..='\u{201b}' => '\'',
                '\u{201c}'..='\u{201f}' => '"',
                // Hyphens, dashes, and the sign for minus.
                '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
                '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' => ' ',
                _ => small(char),
            };
            self.text.push(plain);
            let less = char.len_utf8() - plain.len_utf8();
            if less > 0 {
                let before = self.shorter.last().map_or(0, |(_, less)| *less);
                self.shorter.push((self.text.len(), before + less));
            }
        }
        self.text.push_str(rest);
        self.text[start..].make_ascii_lowercase();
    }

    /// Ends a text, so that nothing goes from it to the next one.
    pub fn end(&mut self) {
        self.text.push(END);
    }

    /// Everything that was added. Only an [end](Self::end) is a line end in there.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Where a place was in the texts that were added.
    pub fn original(&self, at: usize) -> usize {
        let before = self.shorter.partition_point(|(place, _)| *place <= at);
        let less = before.checked_sub(1).map_or(0, |last| self.shorter[last].1);
        at + less
    }
}

const END: char = '\n';

/// Those that would get longer stay as they are.
fn small(char: char) -> char {
    let mut small = char.to_lowercase();
    match (small.next(), small.next()) {
        // Most people write the first one as the second one.
        (Some('ё'), None) => 'е',
        // It's the same letter at the end of a word.
        (Some('ς'), None) => 'σ',
        (Some(small), None) if small.len_utf8() <= char.len_utf8() => small,
        _ => char,
    }
}

/// What somebody looks for in many texts: some words that all have to be in the same one, in any order.
/// Each can be a part of a longer one. Those `"in quotes"` have to follow each other.
#[derive(Clone, Debug)]
pub struct Words(Vec<Phrase>);

/// Words that follow each other. Mostly, it's only one.
#[derive(Clone, Debug)]
struct Phrase {
    first: Finder<'static>,
    words: Vec<String>,
}

impl Words {
    /// `None` if there's nothing to look for.
    pub fn new(text: &str) -> Option<Self> {
        let plain = Plain::of(text);
        let mut phrases: Vec<Vec<String>> = Vec::new();
        let mut rest = plain.text().trim_start();
        while !rest.is_empty() {
            let phrase;
            (phrase, rest) = match rest.strip_prefix(QUOTE) {
                Some(quoted) => match end_of_quote(quoted) {
                    Some(end) => (&quoted[..end], &quoted[end + QUOTE.len_utf8()..]),
                    // Somebody is still typing it.
                    None => (quoted, ""),
                },
                None => rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len())),
            };
            let words: Vec<_> = phrase.split_whitespace().map(str::to_owned).collect();
            if !words.is_empty() && !phrases.contains(&words) {
                phrases.push(words);
            }
            rest = rest.trim_start();
        }
        // The longest one is the rarest, and the others only matter where that one is.
        phrases.sort_by_key(|words| std::cmp::Reverse(words[0].len()));
        let phrases = phrases.into_iter().map(|words| Phrase {
            first: Finder::new(&words[0]).into_owned(),
            words,
        });
        let phrases: Vec<_> = phrases.collect();
        (!phrases.is_empty()).then_some(Self(phrases))
    }

    /// Whether all of them are in there.
    pub fn are_in(&self, text: &Plain) -> bool {
        self.0.iter().all(|phrase| phrase.is_in(text.text()))
    }

    /// Where they are in a text, and how many different ones that is.
    pub fn places(&self, text: &str) -> (Vec<Range<usize>>, usize) {
        let hits = self.hits(text);
        let count = count_different(hits.iter().map(|(_, number)| *number));
        (join(hits.into_iter().map(|(at, _)| at)), count)
    }

    /// Where each of them is, with its number, in the order of the text.
    fn hits(&self, text: &str) -> Vec<(Range<usize>, usize)> {
        /// Nobody needs to know more places in a single text.
        const MOST_PLACES: usize = 100;
        let plain = Plain::of(text);
        let phrases = self.0.iter().enumerate();
        let hits = phrases.flat_map(|(number, phrase)| {
            let places = phrase.places(plain.text()).take(MOST_PLACES);
            places.map(move |at| (at, number))
        });
        let original = |at: Range<usize>| plain.original(at.start)..plain.original(at.end);
        let mut hits: Vec<_> = hits.map(|(at, number)| (original(at), number)).collect();
        hits.sort_by_key(|(at, _)| (at.start, at.end));
        hits
    }
}

fn count_different(numbers: impl Iterator<Item = usize>) -> usize {
    let mut numbers: Vec<_> = numbers.collect();
    numbers.sort_unstable();
    numbers.dedup();
    numbers.len()
}

/// Those that overlap become one, as in `configuration` for `config figure`.
fn join(places: impl Iterator<Item = Range<usize>>) -> Vec<Range<usize>> {
    let mut joined: Vec<Range<usize>> = Vec::new();
    for place in places {
        match joined.last_mut() {
            Some(last) if place.start < last.end => last.end = last.end.max(place.end),
            _ => joined.push(place),
        }
    }
    joined
}

const QUOTE: char = '"';

/// A quotation mark in the middle of a word is a part of it, as in `print("a")`.
fn end_of_quote(quoted: &str) -> Option<usize> {
    let mut ends = quoted.match_indices(QUOTE).map(|(at, _)| at);
    ends.find(|at| {
        let after = quoted[at + QUOTE.len_utf8()..].chars().next();
        after.is_none_or(char::is_whitespace)
    })
}

impl Phrase {
    fn is_in(&self, text: &str) -> bool {
        self.places(text).next().is_some()
    }

    /// Where it is, without those that overlap.
    fn places<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        let mut from = 0;
        std::iter::from_fn(move || {
            loop {
                let start = from + self.first.find(&text.as_bytes()[from..])?;
                let end = start + self.words[0].len();
                if let Some(end) = self.go_on(text, end) {
                    from = end;
                    return Some(start..end);
                }
                from = end;
            }
        })
    }

    /// Where the others end, if they come right after the first one. What's between them can also have
    /// marks of Markdown, because nobody sees those.
    fn go_on(&self, text: &str, end: usize) -> Option<usize> {
        let is_between = |char: &char| char.is_whitespace() || matches!(char, '*' | '_' | '`');
        let mut end = end;
        for word in &self.words[1..] {
            loop {
                end += text[end..].chars().next().filter(is_between)?.len_utf8();
                if text[end..].starts_with(word.as_str()) {
                    end += word.len();
                    break;
                }
            }
        }
        Some(end)
    }
}

/// Many texts, to look through all of them at once.
#[derive(Clone, Debug, Default)]
pub struct Texts {
    /// As in a [`Plain`], with an end behind each.
    plain: String,
    ends: Vec<usize>,
}

impl Texts {
    /// Each text has a number. The first one is 0.
    pub fn add(&mut self, text: &str) {
        let mut plain = Plain {
            text: mem::take(&mut self.plain),
            shorter: Vec::new(),
        };
        plain.add(text);
        plain.end();
        self.plain = plain.text;
        self.ends.push(self.plain.len());
    }

    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// The numbers of all that have these words, in their order.
    pub fn find(&self, words: &Words) -> Vec<usize> {
        let mut found = Vec::new();
        let [rarest, others @ ..] = &words.0[..] else {
            return found;
        };
        let (mut number, mut from) = (0, 0);
        while let Some(hit) = rarest.first.find(&self.plain.as_bytes()[from..]) {
            let hit = from + hit;
            number += self.ends[number..].partition_point(|end| *end <= hit);
            let start = number.checked_sub(1).map_or(0, |before| self.ends[before]);
            let end = self.ends[number];
            let text = &self.plain[start..end];
            let is_it = (rarest.words.len() == 1 || rarest.is_in(text))
                && others.iter().all(|phrase| phrase.is_in(text));
            if is_it {
                found.push(number);
            }
            from = end;
        }
        found
    }
}

/// The part of a text where somebody finds what they look for, in one line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Excerpt {
    pub text: String,
    /// Where the words are in there.
    pub hits: Vec<Range<usize>>,
}

/// Takes the part out of a text that has the most of these words. It has at most about as many
/// characters as `most`, and `…` where a line is cut.
pub fn excerpt(text: &str, words: &Words, most: usize) -> Excerpt {
    let hits = words.hits(text);
    let length = |part: Range<usize>| text[part].chars().count();
    let best = best_part(text, &hits, most - most / 4);
    // A line is easiest to understand from its start. If that's too far away, the rest is for what comes
    // right before the words.
    let line = start_of_line(text, best.start);
    let start = match length(line..best.end) <= most / 2 {
        true => line,
        false => start_before(text, best.start, most / 4),
    };
    let end = end_after(text, start, best.end, most);
    // If there's little behind them, that's even more.
    let rest = most.saturating_sub(length(start..end));
    let start = start_before(text, best.start, length(start..best.start) + rest);
    in_one_line(text, start..end, hits.into_iter().map(|(at, _)| at))
}

/// The part with the most different hits that has up to so many characters.
fn best_part(text: &str, hits: &[(Range<usize>, usize)], most: usize) -> Range<usize> {
    let parts = (0..hits.len()).map(|first| {
        let start = hits[first].0.start;
        let reach = forward(text, start, most);
        let near = hits[first..].iter().take_while(|(at, _)| at.end <= reach);
        let end = near.clone().map(|(at, _)| at.end).max();
        let count = count_different(near.map(|(_, number)| *number));
        (count, start..end.unwrap_or(start))
    });
    // Of two that have as many, it's the first one.
    let best = parts.reduce(|best, part| if part.0 > best.0 { part } else { best });
    best.map_or(0..0, |(_, part)| part)
}

/// The place that's so many characters further on.
fn forward(text: &str, from: usize, count: usize) -> usize {
    let more = text[from..].char_indices().nth(count);
    more.map_or(text.len(), |(more, _)| from + more)
}

fn start_of_line(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |end| end + 1)
}

/// The start of the line, if that isn't more characters away than `most`, or else the start of a word.
fn start_before(text: &str, at: usize, most: usize) -> usize {
    let line = start_of_line(text, at);
    let mut before = text[line..at].char_indices().rev();
    let Some((reach, _)) = before.nth(most) else {
        return line;
    };
    let reach = line + reach;
    let space = text[reach..at].find(char::is_whitespace);
    space.map_or(reach, |space| reach + space)
}

/// The end of a line after `last`, or else the end of a word. A short line says little alone, such as
/// the title above something, so then it goes on below that.
fn end_after(text: &str, start: usize, last: usize, most: usize) -> usize {
    let reach = forward(text, start, most).max(last);
    let least = forward(text, start, most / 2).max(last);
    if let Some(end) = text[least..reach].find('\n') {
        return least + end;
    }
    if reach == text.len() {
        return reach;
    }
    let space = text[last..reach].rfind(char::is_whitespace);
    // A word that's longer than all of this has to be cut.
    space.map_or(reach, |space| last + space)
}

/// A part of the text with a single space for each gap. `hits` are places in the whole text.
fn in_one_line(
    text: &str,
    part: Range<usize>,
    hits: impl Iterator<Item = Range<usize>>,
) -> Excerpt {
    const MORE: char = '…';
    let is_cut = |char: Option<char>| char.is_some_and(|char| char != '\n');
    let mut line = String::new();
    if is_cut(text[..part.start].chars().next_back()) {
        line.push(MORE);
    }
    // Where each character was, and where it is now.
    let mut places = Vec::new();
    let mut is_gap = true;
    for (at, char) in text[part.clone()].char_indices() {
        places.push((part.start + at, line.len()));
        if !char.is_whitespace() {
            line.push(char);
        } else if !is_gap {
            line.push(' ');
        }
        is_gap = char.is_whitespace();
    }
    line.truncate(line.trim_end().len());
    let place = |at: usize| {
        let number = places.partition_point(|(before, _)| *before < at);
        places.get(number).map_or(line.len(), |(_, now)| *now)
    };
    let inside = hits.filter(|hit| part.start <= hit.start && hit.end <= part.end);
    let hits = join(inside.map(|hit| place(hit.start)..place(hit.end)));
    if is_cut(text[part.end..].chars().next()) {
        line.push(MORE);
    }
    Excerpt { text: line, hits }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_in(words: &str, text: &str) -> bool {
        let words = Words::new(words).unwrap();
        let mut texts = Texts::default();
        texts.add("something before");
        texts.add(text);
        texts.add("something after");
        let is_there = words.are_in(&Plain::of(text));
        assert_eq!(texts.find(&words).contains(&1), is_there, "{text}");
        is_there
    }

    /// With the hits between brackets.
    fn shown(text: &str, words: &str, most: usize) -> String {
        let Excerpt { mut text, hits } = excerpt(text, &Words::new(words).unwrap(), most);
        for hit in hits.iter().rev() {
            text.insert(hit.end, ']');
            text.insert(hit.start, '[');
        }
        text
    }

    #[test]
    fn a_place_leads_back_to_the_original() {
        let text = "It doesn’t take 10 000 ms\n— ЁЛКА ΟΔΟΣ ẞ İ";
        let plain = Plain::of(text);
        assert_eq!(plain.text(), "it doesn't take 10 000 ms - елка οδοσ ß İ");
        for (found, original) in [
            ("doesn't", "doesn’t"),
            ("10 000", "10 000"),
            ("елка", "ЁЛКА"),
            ("İ", "İ"),
        ] {
            let at = plain.text().find(found).unwrap();
            let end = plain.original(at + found.len());
            assert_eq!(&text[plain.original(at)..end], original);
        }
    }

    #[test]
    fn all_words_have_to_be_there_in_any_order() {
        let text = "We take SQLite, because\nit's in one file. So don’t add a server.";
        for words in [
            "sqlite",
            "file sqlite",
            "qlit  ile",
            "don't SERVER",
            "it's sqlite it's",
        ] {
            assert!(is_in(words, text), "{words}");
        }
        for words in [
            "postgres",
            "sqlite postgres",
            "before sqlite",
            "file\nafter",
        ] {
            assert!(!is_in(words, text), "{words}");
        }
        for nothing in ["", " \n", "\"", "\" \" “”"] {
            assert!(Words::new(nothing).is_none(), "{nothing}");
        }
    }

    #[test]
    fn words_in_quotes_follow_each_other() {
        let text = "Call the `config`  **file**\n  settings.json, and print(\"all of it\").";
        for words in [
            "\"the config file\"",
            "“config file settings.json”",
            "\"and print\" call",
            // Somebody is still typing these.
            "\"file settings",
            "call \"the conf",
            // This is how people look for code.
            "print(\"all",
            "\"print(\"all of it\").\"",
            "it\").",
        ] {
            assert!(is_in(words, text), "{words}");
        }
        for words in [
            "\"file config\"",
            "\"the file\"",
            "\"config file\" \"json print\"",
            "\"the configfile\"",
            "\"settings json\"",
        ] {
            assert!(!is_in(words, text), "{words}");
        }
        // What only begins like it doesn't hide what comes later.
        assert!(is_in("\"a a b\"", "a a a b"));
    }

    #[test]
    fn it_says_where_all_of_them_are() {
        let text = "Don’t change the *config  file*. The configuration is a file.";
        for (words, expected) in [
            ("don't the", ("Don’t|the|The", 2)),
            ("\"config file\"", ("config  file", 1)),
            (
                "config figuration file",
                ("config|file|configuration|file", 3),
            ),
            ("config pearl", ("config|config", 1)),
            ("pearl", ("", 0)),
        ] {
            let (places, count) = Words::new(words).unwrap().places(text);
            let places: Vec<&str> = places.into_iter().map(|at| &text[at]).collect();
            assert_eq!((&*places.join("|"), count), expected, "{words}");
        }
    }

    #[test]
    fn each_text_is_found_once() {
        let mut texts = Texts::default();
        for text in ["a b", "", "b", "b a a", "ab", "É b"] {
            texts.add(text);
        }
        let find = |words: &str| texts.find(&Words::new(words).unwrap());
        assert_eq!((texts.len(), find("b")), (6, vec![0, 2, 3, 4, 5]));
        assert_eq!((find("a b"), find("a")), (vec![0, 3, 4], vec![0, 3, 4]));
        assert_eq!((find("é"), find("c")), (vec![5], vec![]));
        assert!(Texts::default().find(&Words::new("a").unwrap()).is_empty());
    }

    #[test]
    fn an_excerpt_is_the_line_around_the_words() {
        let text = "First of all.\nWe decided to take  SQLite, as it needs no server.\nMore.";
        assert_eq!(
            shown(text, "server decided", 60),
            "We [decided] to take SQLite, as it needs no [server]."
        );
        // A title says little alone.
        assert_eq!(
            shown(
                "# Storage\n\nIt's SQLite.\n\nAnd so on, for quite a while.",
                "storage",
                40
            ),
            "# [Storage] It's SQLite."
        );
        let long = format!("{}the needle {}", "hay ".repeat(50), "and hay ".repeat(50));
        assert_eq!(
            shown(&long, "needle", 40),
            "…hay the [needle] and hay and hay and hay…"
        );
        assert_eq!(
            shown(
                "Where do we keep the pearl until somebody wants to buy it?",
                "pearl",
                52
            ),
            "Where do we keep the [pearl] until somebody wants to…"
        );
        // At the end of it, there's more room for what comes before.
        assert_eq!(
            shown(&format!("{}the needle.", "hay ".repeat(50)), "needle", 40),
            "…hay hay hay hay hay hay hay the [needle]."
        );
        assert_eq!(
            shown("There are seven black pearls.", "pearls", 32),
            "There are seven black [pearls]."
        );
        assert_eq!(
            shown(&"x".repeat(100), "xx", 10).replace(['[', ']'], ""),
            "x".repeat(10) + "…"
        );
    }

    #[test]
    fn an_excerpt_has_as_many_of_the_words_as_possible() {
        let far = "and so on ".repeat(30);
        let text = format!("An index. {far}\nNo index, but a copy of the texts. {far}");
        assert_eq!(
            shown(&text, "copy index", 50),
            "No [index], but a [copy] of the texts. and so on and…"
        );
        // They're too far from each other for that.
        let text = format!("An index. {far} A copy.");
        assert_eq!(
            shown(&text, "copy index", 30),
            "An [index]. and so on and so on…"
        );
    }

    #[test]
    fn hits_in_an_excerpt_are_exact() {
        for (text, words, expected) in [
            (
                "It doesn’t\n\twork — at all",
                "\"doesn't work\"",
                "It [doesn’t work] — at all",
            ),
            ("configuration", "config figu", "[configu]ration"),
            ("aaa", "a", "[a][a][a]"),
            ("ÉTÉ é", "é", "[É]T[É] [é]"),
            ("**bold** text", "\"bold text\"", "**[bold** text]"),
            ("a", "a", "[a]"),
        ] {
            assert_eq!(shown(text, words, 80), expected);
        }
        // It's only in the title, or it's gone by now.
        assert_eq!(
            shown("Nothing of it\nin here", "needle", 80),
            "Nothing of it in here"
        );
        assert_eq!(shown("", "needle", 80), "");
    }
}
