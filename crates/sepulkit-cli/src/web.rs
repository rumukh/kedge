//! `sepulkit web`: what agents and users look up.
//!
//! The host asks the search, so this program never sees the user's sign-in. But it gets and reads pages
//! itself: strangers have written them, and whatever is wrong with one only ends this command.

use ahp_types::errors::json_rpc_error_codes::METHOD_NOT_FOUND;
use sepulkit_link::{
    client::Failure,
    extension::HOST,
    web::{Found, FoundPage, OPEN_PAGE, OpenPage, Page, SEARCH_WEB, SearchWeb},
};
use serde::{Serialize, de::DeserializeOwned};
use url::Url;

mod markdown;
mod network;
mod page;
pub use markdown::{one_line, visible};

use crate::{
    link::{Link, Result, program},
    once::{line, print_json},
    screen::{note, print},
    work::is_agent,
};

/// `what` is a question or an address. `all` also prints what's around the text of a page.
pub async fn run(on: Option<&str>, what: &[String], all: bool, json: bool) -> Result<()> {
    let what = what.join(" ");
    let what = what.trim();
    if what.is_empty() {
        return Err("What are you looking for?".into());
    }
    if is_address(what)? {
        let page = match on {
            None => page::read(what, all).await?,
            Some(_) => {
                let page = OpenPage {
                    channel: HOST.into(),
                    address: what.into(),
                    all,
                };
                ask(on, OPEN_PAGE, page).await?
            }
        };
        show_page(what, &page, json);
        return Ok(());
    }
    let question = SearchWeb {
        channel: HOST.into(),
        question: what.into(),
    };
    let found: Result<Found> = ask(on, SEARCH_WEB, question).await;
    let found = found.map_err(|problem| {
        let program = program();
        format!("{problem} Pages still work: `{program} web ADDRESS` prints one.")
    })?;
    show_found(what, &found, json);
    Ok(())
}

/// What starts like an address is one. Everything else is a question.
fn is_address(what: &str) -> Result<bool> {
    let Some((start, _)) = what.split_once("://") else {
        return Ok(false);
    };
    match start.to_lowercase().as_str() {
        _ if what.contains(char::is_whitespace) => Ok(false),
        "http" | "https" => Ok(true),
        _ => Err("`sepulkit web` only opens addresses that start with https:// or http://.".into()),
    }
}

async fn ask<R: DeserializeOwned>(
    on: Option<&str>,
    method: &str,
    params: impl Serialize,
) -> Result<R> {
    let mut link = Link::connect(on).await?;
    let answer = link.try_to(method, params).await?;
    answer.map_err(|failure: Failure| match failure.code() {
        Some(METHOD_NOT_FOUND) => {
            let device = link.there().unwrap_or("this computer");
            let program = link.program();
            format!("The Sepulkit on {device} is too old for that. `{program} update` helps.")
        }
        _ => failure.to_string(),
    })
}

fn show_page(asked: &str, page: &Page, json: bool) {
    if json {
        return print_json(page);
    }
    let asked = Url::parse(asked).map(|mut asked| {
        asked.set_fragment(None);
        asked.to_string()
    });
    if asked.is_ok_and(|asked| asked != page.address) {
        note(&format!("This is {}", page.address));
    }
    let end = if page.text.ends_with('\n') { "" } else { "\n" };
    print(&format!("{}{end}", page.text));
    if let Some(missing) = &page.missing {
        note(&format!("That's not all: {missing}."));
    }
    // Otherwise, some believe that they've tried out an app.
    if is_agent() {
        note("This is only its text. Nobody has looked at the page or tried it.");
    }
}

fn show_found(question: &str, found: &Found, json: bool) {
    if json {
        return print_json(found);
    }
    let pages: Vec<_> = found.pages.iter().map(describe).collect();
    if !pages.is_empty() {
        line(&pages.join("\n\n"));
    }
    match &found.other {
        Some(other) => line(other),
        None if pages.is_empty() => note("Nothing found."),
        None => {}
    }
    if let Some(address) = address_in(question) {
        let program = program();
        note(&format!(
            "That was a search. `{program} web {address}` prints the page."
        ));
    }
}

/// Whoever writes one into a question may just want the page.
fn address_in(question: &str) -> Option<String> {
    let mut words = question.split_whitespace();
    let is_whole = |word: &&str| word.starts_with("https://") || word.starts_with("http://");
    if let Some(address) = words.clone().find(is_whole) {
        return Some(address.to_owned());
    }
    let word = words.next().filter(|_| words.next().is_none())?;
    let has_place = word.contains('.') && word.contains('/');
    (has_place || word.starts_with("www.")).then(|| format!("https://{word}"))
}

/// The day is there because the search doesn't always know the newest pages.
fn describe(page: &FoundPage) -> String {
    let day = match (&page.changed, &page.seen) {
        (Some(changed), _) => format!(" ({changed})"),
        (None, Some(seen)) => format!(" (seen {seen})"),
        (None, None) => String::new(),
    };
    let title = page.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let parts = [
        format!("{title}{day}"),
        page.address.clone(),
        page.text.clone(),
    ];
    let parts: Vec<_> = parts.iter().map(|part| part.trim()).collect();
    let parts = parts.into_iter().filter(|part| !part.is_empty());
    let text = parts.collect::<Vec<_>>().join("\n");
    // Strangers have written this as well.
    markdown::visible(&text).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_hidden_in_a_result() {
        let page = FoundPage {
            title: " A\npage\u{e0041} ".into(),
            address: "https://example.com".into(),
            changed: None,
            seen: None,
            text: "in\u{200b}visible\n\nText\n".into(),
        };
        let expected = "A page\nhttps://example.com\ninvisible\n\nText";
        assert_eq!(describe(&page), expected);
    }

    #[test]
    fn an_address_in_a_question_is_found() {
        for (question, expected) in [
            ("docs.rs/tokio", Some("https://docs.rs/tokio")),
            ("www.example.com", Some("https://www.example.com")),
            (
                "https://example.com/a timeout",
                Some("https://example.com/a"),
            ),
            ("What does http://a.b/ say?", Some("http://a.b/")),
            ("tokio::net", None),
            ("Node.js", None),
            ("Is it docs.rs/tokio or lib.rs?", None),
        ] {
            assert_eq!(address_in(question).as_deref(), expected, "{question}");
        }
    }

    #[test]
    fn whatever_starts_like_an_address_is_one() {
        for (what, expected) in [
            ("https://example.com", Ok(true)),
            ("HTTP://localhost:3000/a?b#c", Ok(true)),
            ("What does https://example.com do?", Ok(false)),
            ("docs.rs/tokio", Ok(false)),
            ("rust", Ok(false)),
            ("file:///etc/passwd", Err(())),
        ] {
            assert_eq!(is_address(what).map_err(drop), expected, "{what}");
        }
    }
}
