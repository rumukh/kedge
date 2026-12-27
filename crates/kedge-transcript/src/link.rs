//! Where links lead, and what they may say about it.

use std::ops::Range;

use url::{Host, Url};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// The part of the text that can be clicked.
    pub shown: Range<usize>,
    pub target: Target,
    /// Something that the writer wants to say about it. It's often empty.
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// Something for the browser or the mail program. It's written in the way in which the browser
    /// understands it, so letters that only look like others can't deceive anybody.
    Address(String),
    /// A file, as the agent has written it. It may belong to another computer, and may not exist.
    File { path: String, line: Option<u32> },
}

impl Target {
    /// What the user should know before following it.
    pub fn describe(&self) -> String {
        match self {
            Self::Address(address) => address.clone(),
            Self::File { path, line: None } => path.clone(),
            Self::File {
                path,
                line: Some(line),
            } => format!("{path}:{line}"),
        }
    }
}

/// What a link leads to. `None` if it's nothing that Kedge would open, for example because it
/// would start a program.
pub fn target(link: &str) -> Option<Target> {
    let link = link.trim();
    let is_path = is_drive(link);
    match Url::parse(link) {
        _ if is_path => file(link),
        Ok(url) => match url.scheme() {
            "http" | "https" if url.host().is_some() => Some(Target::Address(url.into())),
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

fn file(link: &str) -> Option<Target> {
    let (path, place) = match link.split_once('#') {
        Some((path, place)) => (path, Some(place)),
        None => (link, None),
    };
    // Two slashes stand for another computer, and a question mark for a web page.
    let is_file = !path.is_empty()
        && !path.starts_with("//")
        && !path.starts_with(r"\\")
        && !path.contains('?');
    if !is_file {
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
        let is_number = !after.is_empty() && after.bytes().all(|byte| byte.is_ascii_digit());
        if !is_number || before.is_empty() {
            break;
        }
        line = number(after).or(line);
        path = before.to_owned();
    }
    Some(Target::File { path, line })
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
    let decoded = String::from_utf8(bytes).unwrap_or_else(|_| text.to_owned());
    // It was hidden behind the codes until now.
    crate::safe::text(&decoded).into_owned()
}

/// If the text of a link looks like an address, but the link leads somewhere else: where.
pub fn surprise(text: &str, target: &Target) -> Option<String> {
    let Target::Address(address) = target else {
        return None;
    };
    let url = Url::parse(address).ok()?;
    let real = match url.scheme() {
        "mailto" => url.path().rsplit('@').next()?.to_owned(),
        _ => url.host_str()?.to_owned(),
    };
    let bare = |host: &str| {
        let host = host.to_ascii_lowercase();
        host.strip_prefix("www.").map(str::to_owned).unwrap_or(host)
    };
    let looks_different = hosts(text).any(|host| {
        let host = Url::parse(&format!("http://{host}"));
        let host = host.ok().and_then(|url| url.host_str().map(bare));
        host.is_none_or(|host| host != bare(&real))
    });
    looks_different.then_some(real)
}

/// Everything in a text that could be the name of a computer.
fn hosts(text: &str) -> impl Iterator<Item = &str> {
    let words = text.split(|it: char| !it.is_alphanumeric() && !matches!(it, '.' | '-'));
    words
        .map(|word| word.trim_matches(['.', '-']))
        .filter(|word| {
            let Some((name, end)) = word.rsplit_once('.') else {
                return false;
            };
            !name.is_empty() && end.chars().count() >= 2 && end.chars().all(char::is_alphabetic)
        })
}

/// Finds addresses in ordinary text, without the punctuation after them.
pub fn addresses(text: &str) -> Vec<Range<usize>> {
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
        let mut address = &text[start..end];
        // A bracket at the end belongs to the address if it was opened in there.
        while let Some(last) = address.chars().next_back() {
            let is_outside = match last {
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_' | '…' => true,
                ')' => count(address, ')') > count(address, '('),
                ']' => count(address, ']') > count(address, '['),
                '}' => count(address, '}') > count(address, '{'),
                _ => false,
            };
            if !is_outside {
                break;
            }
            address = &address[..address.len() - last.len_utf8()];
        }
        if address.len() > at + 3 - start {
            found.push(start..start + address.len());
        }
        from = end;
    }
    found
}

fn count(text: &str, char: char) -> usize {
    text.matches(char).count()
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
            ("src/main.rs", file("src/main.rs", None)),
            ("src/main.rs#L10-L20", file("src/main.rs", Some(10))),
            ("./a%20b.rs:12:5", file("./a b.rs", Some(12))),
            (r"C:\a\b.rs:7", file(r"C:\a\b.rs", Some(7))),
            ("file:///C:/a/b.rs#L3", file("C:/a/b.rs", Some(3))),
            ("file:///home/a.txt", file("/home/a.txt", None)),
            ("javascript:alert(1)", None),
            ("ms-msdt:/id", None),
            ("data:text/html,x", None),
            ("vscode://file/x", None),
            ("//server/share", None),
            (r"\\server\share\a.txt", None),
            ("file://server/share/a.txt", None),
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
        ] {
            assert_eq!(check(text, link), None, "{text}");
        }
        for (text, link, real) in [
            ("https://good.com", "https://evil.com/good.com", "evil.com"),
            ("Sign in at good.com now", "https://evil.com", "evil.com"),
            ("good.com", "https://good.com.evil.net", "good.com.evil.net"),
            ("good.com", "https://good.com@evil.com", "evil.com"),
            ("a@good.com", "mailto:a@evil.com", "evil.com"),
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
            ("xhttp://a.b ftp://a.b https://", vec![]),
            ("**https://a.b**", vec!["https://a.b"]),
        ] {
            let found = addresses(text);
            let found: Vec<&str> = found.into_iter().map(|it| &text[it]).collect();
            assert_eq!(found, expected, "{text}");
        }
    }
}
