//! Where links lead, and what they may say about it.

use std::ops::Range;

use url::{Host, Url};

use crate::safe;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// The part of the text that can be clicked.
    pub shown: Range<usize>,
    pub target: Target,
    /// Something that the writer wants to say about it. It's often empty, and never long.
    pub title: String,
}

impl Link {
    /// Where it leads, and what its writer says about it.
    pub fn label(&self) -> String {
        match &*self.title {
            "" => self.target.short(),
            title => format!("{} – {title}", self.target.short()),
        }
    }
}

/// How much is shown of an address, in characters. What matters is at its start.
const LONGEST: usize = 300;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// Something for the browser or the mail program. It's written in the way in which the browser
    /// understands it, so letters that only look like others can't deceive anybody.
    Address(String),
    /// A file, as the agent has written it. It may not exist, and it belongs to the computer that
    /// the chat is on. It can be a program, so it must only be shown, and never be started.
    File { path: String, line: Option<u32> },
}

impl Target {
    /// A file that an agent has named. `None` if it's on yet another computer: asking that for a
    /// file would tell it who the user is.
    pub fn file(path: &str, line: Option<u32>) -> Option<Self> {
        let is_slash = |char| matches!(char, '/' | '\\');
        let rest = path.trim_start().strip_prefix(is_slash);
        // Windows takes both kinds, and `\??\` is another way to say it.
        let is_elsewhere = rest.is_some_and(|rest| rest.starts_with(['/', '\\', '?']));
        (!is_elsewhere).then(|| Self::File {
            path: path.to_owned(),
            line,
        })
    }

    /// What the user should know before following it.
    pub fn describe(&self) -> String {
        match self {
            Self::Address(address) => address.clone(),
            Self::File { path, line } => {
                let line = line.map(|line| format!(":{line}"));
                format!("{}{}", safe::code_line(path), line.unwrap_or_default())
            }
        }
    }

    /// The same, but only the start of something that's very long.
    pub fn short(&self) -> String {
        safe::short(&self.describe(), LONGEST).into_owned()
    }
}

/// What a link leads to. `None` if it's nothing that Kedge would open, for example because it
/// would start a program.
pub fn target(link: &str) -> Option<Target> {
    let link = link.trim();
    let is_path = is_drive(link);
    match Url::parse(link) {
        _ if is_path => file(link),
        Ok(mut url) => match url.scheme() {
            "http" | "https" if url.host().is_some() => {
                // In `https://good.com@evil.com`, the first name is only there to deceive.
                let _ = url.set_username("");
                let _ = url.set_password(None);
                Some(Target::Address(url.into()))
            }
            "mailto" => Some(Target::Address(url.into())),
            "file" => {
                // Asking another computer for a file would tell it who the user is.
                if !matches!(url.host(), None | Some(Host::Domain("localhost"))) {
                    return None;
                }
                let place = url.fragment().map(|it| format!("#{it}"));
                let path = url.path();
                // In `/C:/folder`, the first slash isn't a part of the path.
                let path = path
                    .strip_prefix('/')
                    .filter(|it| is_drive(it))
                    .unwrap_or(path);
                file(&format!("{path}{}", place.unwrap_or_default()))
            }
            // In `main.rs:12`, that's a line.
            _ if is_line(&link[url.scheme().len() + 1..]) => file(link),
            _ => None,
        },
        Err(url::ParseError::RelativeUrlWithoutBase) => file(link),
        Err(_) => None,
    }
}

/// Whether it starts like `C:\` or `C:/`.
fn is_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    matches!(bytes, [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic())
}

/// Whether it's the number of a line, or of a line and a column.
fn is_line(text: &str) -> bool {
    let mut numbers = text.split(':');
    text.len() <= 20 && numbers.all(|it| !it.is_empty() && it.bytes().all(|it| it.is_ascii_digit()))
}

fn file(link: &str) -> Option<Target> {
    let (path, place) = match link.split_once('#') {
        Some((path, place)) => (path, Some(place)),
        None => (link, None),
    };
    // A question mark stands for a web page.
    if path.is_empty() || path.contains('?') {
        return None;
    }
    let number = |text: &str| {
        let end = text.find(|it: char| !it.is_ascii_digit());
        text[..end.unwrap_or(text.len())].parse().ok()
    };
    // `#L10-L20` or `:10:5`
    let mut line = place.and_then(|place| number(place.strip_prefix(['L', 'l'])?));
    let mut path = percent_decode(path);
    for _ in 0..2 {
        let Some((before, after)) = path.rsplit_once(':') else {
            break;
        };
        if !is_line(after) || before.is_empty() {
            break;
        }
        line = number(after).or(line);
        path = before.to_owned();
    }
    Target::file(&path, line)
}

fn percent_decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let code = after
            .get(..2)
            .and_then(|code| std::str::from_utf8(code).ok());
        let decoded = code.and_then(|code| u8::from_str_radix(code, 16).ok());
        match decoded {
            Some(decoded) if byte == b'%' && decoded >= b' ' => {
                bytes.push(decoded);
                rest = &after[2..];
            }
            _ => {
                bytes.push(byte);
                rest = after;
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| text.to_owned())
}

/// If the text of a link looks like the address of something else: where the link really leads.
pub fn surprise(text: &str, target: &Target) -> Option<String> {
    let Target::Address(address) = target else {
        // `main.rs` could also be the name of a computer, but this can't be anything else.
        let is_address = |word: &str| after_scheme(word).is_some() || word.starts_with("www.");
        return words(text).any(is_address).then(|| target.short());
    };
    let url = Url::parse(address).ok()?;
    let is_mail = url.scheme() == "mailto";
    let real = match is_mail {
        true => url.path().rsplit('@').next()?.to_owned(),
        false => url.host_str()?.to_owned(),
    };
    // `README.md` could be a computer in Moldova, but not if the link leads to such a file.
    let is_file = |name: &str| {
        let is_known = name
            .rsplit('.')
            .next()
            .is_some_and(|end| FILES.contains(&end));
        is_known && url.path().ends_with(&format!("/{name}"))
    };
    let is_other = |name: &str| {
        // `аpple.com` with a letter from another alphabet looks the same.
        let host = as_host(name).filter(|_| name.is_ascii());
        !is_file(name) && host.is_none_or(|host| bare(&host) != bare(&real))
    };
    let mut names = words(text).flat_map(|word| names(word, is_mail));
    names.any(is_other).then_some(real)
}

/// How the names of files end that agents often have links to.
const FILES: [&str; 12] = [
    "md", "rs", "py", "sh", "js", "ts", "go", "cs", "html", "json", "toml", "txt",
];

fn words(text: &str) -> impl Iterator<Item = &str> {
    let is_end = |it: char| it.is_whitespace() || "\"'`<>()[]{},;|«»„“”".contains(it);
    text.split(is_end)
}

/// What follows `https:` and its slashes. Browsers don't care how many there are, or which ones.
fn after_scheme(word: &str) -> Option<&str> {
    let mut schemes = ["https:", "http:"].into_iter();
    let rest = schemes.find_map(|scheme| {
        let start = word.get(..scheme.len())?;
        start
            .eq_ignore_ascii_case(scheme)
            .then(|| &word[scheme.len()..])
    });
    let rest = rest.filter(|rest| !rest.is_empty())?;
    Some(rest.trim_start_matches(['/', '\\']))
}

/// The names of all computers that a word seems to be about.
fn names(word: &str, is_mail: bool) -> impl Iterator<Item = &str> {
    let address = after_scheme(word);
    let place = address.unwrap_or(word);
    let place = place
        .split(['/', '\\', '?', '#'])
        .next()
        .unwrap_or_default();
    let mut parts = place.rsplit('@').map(|part| {
        let name = part.split(':').next().unwrap_or_default();
        name.trim_matches(|it: char| !it.is_alphanumeric())
    });
    let last = parts
        .next()
        .filter(|name| address.is_some() || is_name(name));
    // What's in front of the last `@` only looks like one. For a mail, it's a person.
    let others = parts.filter(move |name| !is_mail && is_name(name));
    last.into_iter().chain(others)
}

/// Whether it could be the name of a computer, without anything else that says so.
fn is_name(word: &str) -> bool {
    let Some((name, end)) = word.rsplit_once('.') else {
        return false;
    };
    let is_word = end.chars().count() >= 2 && end.chars().all(char::is_alphabetic);
    let is_number = word.split('.').count() == 4 && word.split('.').all(is_line);
    !name.is_empty() && is_word || is_number
}

/// The name of a computer in the way in which a browser understands it.
fn as_host(name: &str) -> Option<String> {
    let url = Url::parse(&format!("http://{name}")).ok()?;
    url.host_str().map(str::to_owned)
}

fn bare(host: &str) -> &str {
    host.strip_prefix("www.").unwrap_or(host)
}

/// Finds addresses in ordinary text, without the punctuation after them.
pub fn addresses(text: &str) -> Vec<(Range<usize>, Target)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find("://") {
        let at = from + at;
        from = at + 3;
        let start = ["https", "http"]
            .iter()
            .find(|scheme| text[..at].ends_with(**scheme))
            .map(|scheme| at - scheme.len());
        let Some(start) = start else {
            continue;
        };
        let before = text[..start].chars().next_back();
        if before.is_some_and(char::is_alphanumeric) {
            continue;
        }
        let is_end = |it: char| {
            it.is_whitespace()
                || it.is_control()
                || matches!(it, '<' | '>' | '"' | '`' | '|' | '\\')
        };
        let end = text[from..]
            .find(is_end)
            .map_or(text.len(), |end| from + end);
        let address = without_punctuation(&text[start..end]);
        let place = &address[(at + 3 - start).min(address.len())..];
        let place = place.split(['/', '?', '#']).next().unwrap_or_default();
        // Nobody could see where it leads if there was a name before an `@`.
        if !place.is_empty() && !place.contains('@') {
            let target = target(address);
            found.extend(target.map(|target| (start..start + address.len(), target)));
        }
        from = end;
    }
    found
}

/// An address without what follows it in a sentence.
fn without_punctuation(address: &str) -> &str {
    // A bracket at the end belongs to the address if it was opened in there.
    let mut brackets = [('(', ')'), ('[', ']'), ('{', '}')].map(|(open, close)| {
        let count = |bracket: char| address.matches(bracket).count();
        (close, count(open), count(close))
    });
    let is_outside = |char: char| {
        let bracket = brackets.iter_mut().find(|(close, ..)| *close == char);
        match bracket {
            Some((_, opened, closed)) => {
                let is_outside = *closed > *opened;
                *closed -= usize::from(is_outside);
                is_outside
            }
            None => ".,;:!?'*_…»«“”‘’›‹。，、；：！？）」』】》".contains(char),
        }
    };
    address.trim_end_matches(is_outside)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(text: &str) -> Option<Target> {
        Some(Target::Address(text.into()))
    }

    fn file(path: &str, line: Option<u32>) -> Option<Target> {
        let path = path.into();
        Some(Target::File { path, line })
    }

    #[test]
    fn only_harmless_things_can_be_opened() {
        for (link, expected) in [
            (
                "https://example.com/a?b#c",
                address("https://example.com/a?b#c"),
            ),
            ("HTTP://Example.com", address("http://example.com/")),
            ("mailto:a@b.c", address("mailto:a@b.c")),
            // The first letter is Cyrillic.
            ("https://аpple.com/", address("https://xn--pple-43d.com/")),
            // The browser would leave out the names, too.
            (
                "https://good.com:x@evil.com/a",
                address("https://evil.com/a"),
            ),
            ("src/main.rs", file("src/main.rs", None)),
            ("src/main.rs#L10-L20", file("src/main.rs", Some(10))),
            ("./a%20b.rs:12:5", file("./a b.rs", Some(12))),
            (r"C:\a\b.rs:7", file(r"C:\a\b.rs", Some(7))),
            ("file:///C:/a/b.rs#L3", file("C:/a/b.rs", Some(3))),
            ("file:///home/a.txt", file("/home/a.txt", None)),
            ("main.rs:12", file("main.rs", Some(12))),
            ("Makefile:12:5", file("Makefile", Some(12))),
            ("javascript:alert(1)", None),
            ("javascript:1", file("javascript", Some(1))),
            ("ms-msdt:/id", None),
            ("data:text/html,x", None),
            ("vscode://file/x", None),
            // All of these are on another computer.
            ("//server/share", None),
            (r"\\server\share\a.txt", None),
            (r"/\server/share", None),
            (r"\/server/share", None),
            ("%5C%5Cserver%5Cshare", None),
            ("%20//server/share", None),
            ("/%2Fserver/share", None),
            (r"\%3F%3F\UNC\server\share", None),
            ("file://server/share/a.txt", None),
            ("file:///%5C%5Cserver/share/a.txt", None),
            // The parser takes this for a folder on this one.
            ("file:////server/a.txt", file("/server/a.txt", None)),
            ("#heading", None),
            ("", None),
        ] {
            assert_eq!(target(link), expected, "{link}");
        }
    }

    #[test]
    fn a_link_cant_pretend_to_lead_somewhere_else() {
        let check = |text, link| surprise(text, &target(link).unwrap());
        for (text, link) in [
            ("the docs", "https://example.com"),
            ("example.com/docs", "https://www.example.com/docs"),
            ("https://example.com", "https://example.com/other"),
            ("Version 1.2.3", "https://example.com"),
            ("http: is old", "https://example.com"),
            // Only the first part of an address says where it leads.
            ("https://a.b/index.html", "https://a.b/index.html"),
            ("src/main.rs", "https://a.b/src/main.rs"),
            ("README.md", "https://a.b/README.md"),
            ("first.last@a.bc", "mailto:first.last@a.bc"),
            ("http://10.0.0.1:80/", "http://10.0.0.1/"),
            // Many parts of programs look like the name of a computer.
            ("Rich.links", "src/rich.rs"),
        ] {
            assert_eq!(check(text, link), None, "{text}");
        }
        for (text, link, real) in [
            ("https://good.com", "https://evil.com/good.com", "evil.com"),
            ("Sign in at good.com now", "https://evil.com", "evil.com"),
            ("good.com", "https://good.com.evil.net", "good.com.evil.net"),
            ("good.com", "https://good.com@evil.com", "evil.com"),
            ("https://good.com@evil.com", "https://evil.com", "evil.com"),
            ("a@good.com", "mailto:a@evil.com", "evil.com"),
            ("https://good", "https://evil.com", "evil.com"),
            ("HTTPS:\\\\good/a", "https://evil.com", "evil.com"),
            ("http://localhost:3000", "https://evil.com", "evil.com"),
            ("192.168.1.1", "https://evil.com", "evil.com"),
            ("https://good.com/setup", "setup.exe", "setup.exe"),
            // The first letter is Cyrillic.
            ("аpple.com", "https://аpple.com", "xn--pple-43d.com"),
        ] {
            assert_eq!(check(text, link).as_deref(), Some(real), "{text}");
        }
    }

    #[test]
    fn addresses_end_before_the_punctuation() {
        for (text, expected) in [
            ("See https://a.b/c, please.", vec!["https://a.b/c"]),
            ("(https://a.b/c_(d))", vec!["https://a.b/c_(d)"]),
            (
                "<http://a.b> \"http://c.d\"",
                vec!["http://a.b", "http://c.d"],
            ),
            ("http://a.b/ü?x=1&y=2!", vec!["http://a.b/ü?x=1&y=2"]),
            ("xhttp://a.b ftp://a.b https:// https:///a", vec![]),
            ("**https://a.b**", vec!["https://a.b"]),
            (
                "«https://a.b/c», „https://a.b“",
                vec!["https://a.b/c", "https://a.b"],
            ),
            ("见https://a.b/c。", vec![]),
            ("见 https://a.b/c。", vec!["https://a.b/c"]),
            // That's not where it leads.
            ("https://good.com@evil.com/", vec![]),
        ] {
            let found = addresses(text);
            let found: Vec<&str> = found.into_iter().map(|(it, _)| &text[it]).collect();
            assert_eq!(found, expected, "{text}");
        }
        // Each bracket is only looked at once.
        let brackets = ")".repeat(200_000);
        assert_eq!(addresses(&format!("http://a/{brackets}")).len(), 1);
    }
}
