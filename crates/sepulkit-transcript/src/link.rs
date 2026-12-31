//! Where links lead, and what they may say about it.

use std::{net::IpAddr, ops::Range};

use url::{Host, Position, Url};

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

    /// Only the name of the computer, if it's on another one.
    pub fn place(&self) -> String {
        let url = match self {
            Self::Address(address) => Url::parse(address).ok(),
            Self::File { .. } => None,
        };
        let place = url.as_ref().and_then(|url| match url.scheme() {
            "mailto" => url.path().rsplit('@').next(),
            _ => url.host_str(),
        });
        place.map_or_else(|| self.short(), str::to_owned)
    }

    /// Whether it only works on the computer that the chat is on. That goes for its files, and for
    /// addresses such as `localhost`: everywhere else, they'd lead to another computer.
    pub fn is_only_there(&self) -> bool {
        let is_here = |ip: IpAddr| {
            let ip = ip.to_canonical();
            ip.is_loopback() || ip.is_unspecified()
        };
        let url = match self {
            Self::Address(address) => Url::parse(address).ok(),
            Self::File { .. } => return true,
        };
        match url.as_ref().and_then(Url::host) {
            Some(Host::Domain(name)) => {
                let name = name.trim_end_matches('.');
                name == "localhost" || name.ends_with(".localhost")
            }
            Some(Host::Ipv4(ip)) => is_here(ip.into()),
            Some(Host::Ipv6(ip)) => is_here(ip.into()),
            None => false,
        }
    }
}

/// What a link leads to. `None` if it's nothing that Sepulkit would open, for example because it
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
pub fn is_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    matches!(bytes, [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic())
}

/// Whether it's the number of a line, or of a line and a column.
fn is_line(text: &str) -> bool {
    let mut numbers = text.split(':');
    text.len() <= 20 && numbers.all(|it| !it.is_empty() && it.bytes().all(|it| it.is_ascii_digit()))
}

fn file(link: &str) -> Option<Target> {
    // In `src/C#/a.cs`, it's a part of the path.
    let (path, place) = match link.rsplit_once('#') {
        Some((path, place)) if !place.contains(['/', '\\']) => (path, Some(place)),
        _ => (link, None),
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
    // Browsers take these for full stops, or people do.
    let text = text.replace(['\u{3002}', '\u{FF0E}', '\u{FF61}', '\u{2024}'], ".");
    let Target::Address(address) = target else {
        // `main.rs` could also be the name of a computer, but this can't be anything else.
        let is_address = |word: &str| {
            word.contains("://") || after_scheme(word).is_some() || word.starts_with("www.")
        };
        return words(&text).any(is_address).then(|| target.short());
    };
    let url = Url::parse(address).ok()?;
    let is_mail = url.scheme() == "mailto";
    let real = target.place();
    let mut claims = words(&text).flat_map(|word| claims(word, is_mail));
    claims.find_map(|claim| {
        // `README.md` could be a computer in Moldova, but not if the link leads to such a file.
        let end = claim.name.rsplit('.').next().unwrap_or_default();
        let is_known = !claim.is_sure && FILES.contains(&end);
        if is_known && url.path().ends_with(&format!("/{}", claim.name)) {
            return None;
        }
        // `аpple.com` with a letter from another alphabet looks the same.
        let host = as_host(claim.name).filter(|_| claim.name.is_ascii());
        match host.is_some_and(|host| bare(&host) == bare(&real)) {
            false => Some(real.clone()),
            // On many computers, only the path says whose page it is.
            true => (!is_mail && !claim.is_about(&url)).then(|| target.short()),
        }
    })
}

/// What the text of a link says about where it leads.
struct Claim<'a> {
    /// The name of a computer. It's empty if there's something in front of an `@`, because that's
    /// only there to deceive.
    name: &'a str,
    /// Everything after it.
    rest: &'a str,
    /// It comes after `https://`, so it can't be anything else.
    is_sure: bool,
}

impl Claim<'_> {
    /// Whether an address on the same computer is the one in the text, or something below it.
    fn is_about(&self, url: &Url) -> bool {
        // Long addresses are often cut.
        let rest = self.rest.split('…').next().unwrap_or_default();
        let rest = rest.split("...").next().unwrap_or_default();
        let Ok(claimed) = Url::parse(&format!("{}://x{rest}", url.scheme())) else {
            return false;
        };
        let port = Url::port_or_known_default;
        if rest.starts_with(':') && port(&claimed) != port(url) {
            return false;
        }
        let path = claimed[Position::BeforePath..].trim_end_matches(['/', '.', ':', '!', '?']);
        let start = url[Position::BeforePath..].get(..path.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(path))
    }
}

/// How the names of files end that agents often have links to.
const FILES: [&str; 12] = [
    "md", "rs", "py", "sh", "js", "ts", "go", "cs", "html", "json", "toml", "txt",
];

fn words(text: &str) -> impl Iterator<Item = &str> {
    let is_end = |it: char| it.is_whitespace() || "\"'`<>()[]{},;|«»„“”".contains(it);
    text.split(is_end)
}

/// The names of all computers that a word seems to be about.
fn claims(word: &str, is_mail: bool) -> Vec<Claim<'_>> {
    // Some of these only look like a slash.
    let slashes = [
        '/', '\\', '?', '#', '\u{2044}', '\u{2215}', '\u{29F8}', '\u{FF0F}', '\u{FF3C}',
    ];
    let divide = |text: &str| text.find(slashes).unwrap_or(text.len());
    let (before, address) = match after_scheme(word) {
        Some(address) => (&word[..word.len() - address.len()], address),
        None => (word, ""),
    };
    let mut claims = Vec::new();
    if !address.is_empty() {
        let place = &address[..divide(address)];
        let end = place.find(':').unwrap_or(place.len());
        let end = if place.contains('@') { 0 } else { end };
        claims.push(Claim {
            name: &address[..end],
            rest: &address[end..],
            is_sure: true,
        });
    }
    let (mut place, rest) = before.split_at(divide(before));
    if is_mail {
        // The rest is a person.
        place = place.rsplit('@').next().unwrap_or_default();
    }
    let names = place.split(|it: char| !it.is_alphanumeric() && !"-_.".contains(it));
    let names = names.map(|name| name.trim_matches(['-', '_', '.']));
    claims.extend(names.filter(|name| is_name(name)).map(|name| Claim {
        name,
        rest: if name == place { rest } else { "" },
        is_sure: false,
    }));
    claims
}

/// What follows `https:`, or two slashes, wherever that is in a word. Browsers don't care how many
/// slashes there are, or which ones.
fn after_scheme(word: &str) -> Option<&str> {
    let lower = word.to_ascii_lowercase();
    let schemes = ["https:", "http:"].into_iter().filter_map(|scheme| {
        let start = lower.find(scheme)?;
        Some(start + scheme.len())
    });
    let is_slash = |byte: &u8| matches!(byte, b'/' | b'\\');
    let mut pairs = word.as_bytes().windows(2);
    let double = pairs.position(|pair| pair.iter().all(is_slash));
    let start = schemes.chain(double).min()?;
    let rest = word[start..].trim_start_matches(['/', '\\']);
    (!rest.is_empty()).then_some(rest)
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
        // Nobody could see where it leads if there was a name before an `@`, or a letter that only
        // looks like another.
        let place = &address[(at + 3 - start).min(address.len())..];
        let is_clear = |target: &Target| {
            let host = target.place();
            let name = place.get(..host.len());
            let after = place.get(host.len()..).and_then(|rest| rest.chars().next());
            name.is_some_and(|name| name.eq_ignore_ascii_case(&host))
                && matches!(after, None | Some(':' | '/' | '?' | '#'))
        };
        let target = target(address).filter(is_clear);
        found.extend(target.map(|target| (start..start + address.len(), target)));
        from = end;
    }
    found
}

/// An address without what follows it in a sentence.
fn without_punctuation(mut address: &str) -> &str {
    // A bracket at the end belongs to the address if it was opened in there.
    let mut brackets = [('(', ')'), ('[', ']'), ('{', '}')].map(|(open, close)| {
        let count = |bracket: char| address.matches(bracket).count();
        (close, count(open), count(close))
    });
    while let Some(last) = address.chars().next_back() {
        let bracket = brackets.iter_mut().find(|(close, ..)| *close == last);
        let outside = match (last, bracket) {
            (_, Some((_, opened, closed))) => {
                let is_outside = *closed > *opened;
                *closed -= usize::from(is_outside);
                usize::from(is_outside)
            }
            // The same for lines, as in `/__tests__`.
            ('_', _) => {
                let before = address.trim_end_matches('_');
                let lines = &address[before.len()..];
                let mut others = before.match_indices(lines);
                let is_opened = others.any(|(at, _)| {
                    let before = before[..at].chars().next_back();
                    before.is_some_and(|before| !before.is_alphanumeric() && before != '_')
                });
                if is_opened { 0 } else { lines.len() }
            }
            _ if ".,;:!?'*…»«“”‘’›‹。，、；：！？）」』】》".contains(last) => {
                last.len_utf8()
            }
            _ => 0,
        };
        if outside == 0 {
            break;
        }
        address = &address[..address.len() - outside];
    }
    address
}

/// Where addresses are in a text that isn't parsed yet, without links that have a text of their
/// own. There, a parser would take what's in an address for marks.
pub fn bare_addresses(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    for (at, slashes) in text.match_indices("://") {
        let before = &text[..at];
        let Some(before) = ["https", "http"]
            .iter()
            .find_map(|it| before.strip_suffix(*it))
        else {
            continue;
        };
        if before.ends_with('<') || before.ends_with("](") {
            continue;
        }
        let from = at + slashes.len();
        let is_end = |it: char| it.is_whitespace() || "<>\"`|\\[]".contains(it);
        let length = text[from..].find(is_end).unwrap_or(text.len() - from);
        let start = before.len();
        let address = without_punctuation(&text[start..from + length]);
        found.push(start..start + address.len());
    }
    found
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
            ("src/C#/a.cs", file("src/C#/a.cs", None)),
            ("src/C#/a.cs#L3", file("src/C#/a.cs", Some(3))),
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
    fn some_things_only_work_where_the_chat_is() {
        for link in [
            "http://localhost:3000/a",
            "https://LOCALHOST",
            "https://localhost./",
            "http://127.0.0.1:8080?a",
            "http://127.1/",
            "http://me@app.localhost/",
            "http://[::1]:80/",
            "http://[::ffff:127.0.0.1]/",
            "http://0.0.0.0:5173",
            "/etc/hosts",
        ] {
            assert!(target(link).unwrap().is_only_there(), "{link}");
        }
        for link in [
            "https://example.com/?to=localhost",
            "https://localhost.example.com",
            "http://192.168.1.7:3000",
            "mailto:me@localhost",
        ] {
            assert!(!target(link).unwrap().is_only_there(), "{link}");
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
            // A part of the address is enough.
            ("docs.rs/moka", "https://docs.rs/moka/latest/moka/"),
            (
                "github.com/Good/…/a.rs",
                "https://github.com/good/tool/blob/main/a.rs",
            ),
            ("https://a.b/c/.", "https://a.b/c?d"),
            ("main.rs:12", "https://a.b/src/main.rs#L12"),
            (
                "rust-lang/rust#123",
                "https://github.com/rust-lang/rust/issues/123",
            ),
            ("localhost", "http://localhost:3000"),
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
            // It can be anywhere in a word.
            ("Docs:https://good.com", "https://evil.com", "evil.com"),
            ("Docs:good.com", "https://evil.com", "evil.com"),
            ("ftp://good.com/a.zip", "https://evil.com", "evil.com"),
            ("//good.com/login", "https://evil.com", "evil.com"),
            (
                "http://good.com/https://evil.com",
                "https://evil.com",
                "evil.com",
            ),
            ("Docs:https://good.com", "setup.exe", "setup.exe"),
            // Something else looks like a slash or a full stop.
            ("good.com\u{2044}login", "https://evil.com", "evil.com"),
            ("good\u{3002}com", "https://evil.com", "evil.com"),
            // Nobody writes this to tell the truth.
            (
                "https://good.com-login@evil.com",
                "https://evil.com",
                "evil.com",
            ),
            // These aren't files.
            ("https://docs.rs", "https://evil.com/docs.rs", "evil.com"),
            // The same computer, but somebody else's page.
            (
                "https://github.com/good/tool",
                "https://github.com/evil/tool",
                "https://github.com/evil/tool",
            ),
            (
                "github.com/good/tool",
                "https://github.com/evil/tool",
                "https://github.com/evil/tool",
            ),
            (
                "http://localhost:3000",
                "http://localhost:9000",
                "http://localhost:9000/",
            ),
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
            // The first letter is Cyrillic, and the slash is none.
            ("https://аpple.com/", vec![]),
            ("https://good.com\u{2044}a.evil.com", vec![]),
            ("http://[::1]:3000/a", vec!["http://[::1]:3000/a"]),
            ("HTTP://a.b https://A.b/C", vec!["https://A.b/C"]),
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
