//! Where models come from: GitHub Copilot, and companies that know the user by a key.
//!
//! A key never goes into a command. The user types it without anyone seeing it, or a script writes it to the standard
//! input. And nothing in here ever prints one, not even to say that it's wrong.

use ahp_types::errors::json_rpc_error_codes::METHOD_NOT_FOUND;
use sepulkit_link::{
    client::Failure,
    extension::{HOST, ModelSource, SignIn},
    extensions::PLAIN_SECRETS,
    sources::{
        ADD_SOURCE, AddSource, NameSource, REMOVE_SOURCE, SourceOffer, TRY_SOURCE, TriedSource,
    },
};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use crate::{
    args::SourceCommand,
    editor,
    link::{Link, Result},
    once::{DONE, FAILED, line, print_json, read_secret},
    screen::{has_user, note},
    work::{self, COPILOT, only_for_users},
};

pub async fn run(link: &mut Link, what: Option<SourceCommand>, json: bool) -> Result<u8> {
    match what {
        None if json => print_json(&json!({
            "signIn": link.host().sign_in,
            "sources": link.host().sources,
            "offers": link.host().offers,
        })),
        None => describe(link).iter().for_each(|it| line(it)),
        Some(SourceCommand::Add { source, more }) => {
            return add(link, source.as_deref(), &more, json).await;
        }
        Some(SourceCommand::Test { source }) => {
            let source = named(link, source.as_deref())?;
            let tried = try_out(link, &source).await?;
            match json {
                true => print_json(&tried),
                false => line(&in_words(&tried)),
            }
        }
        Some(SourceCommand::Remove { source }) => {
            only_for_users()?;
            let source = named(link, Some(&source))?;
            let params = NameSource {
                channel: HOST.into(),
                source: source.id.clone(),
            };
            link.request::<Value>(REMOVE_SOURCE, params).await?;
            if json {
                print_json(&json!({ "removed": source.id }));
                return Ok(DONE);
            }
            line(&format!(
                "{} is removed, and its key is deleted here.",
                source.name
            ));
            if let Some(keys) = &source.keys {
                let name = &source.name;
                note(&format!(
                    "{name} still accepts the key until you delete it there: {keys}"
                ));
            }
        }
    }
    Ok(DONE)
}

/// Each of them, and whether it works.
fn describe(link: &Link) -> Vec<String> {
    let (host, program) = (link.host(), link.program());
    let count = |models| work::count(models, "model", "models");
    let of = |source: Option<&str>| {
        let its = |id: &&str| work::source_of(&host.sources, id) == source;
        let models = link.models().iter().map(|model| model.id.as_str());
        models.filter(its).collect::<Vec<_>>()
    };
    let own = match &host.sign_in {
        SignIn::Unknown if !host.sources.is_empty() => {
            format!("You aren't using it. `{program} sign-in` changes that.")
        }
        _ => work::describe_account(link),
    };
    let own = match of(None).len() {
        0 => own,
        models => format!(
            "{}. {own}",
            count(u32::try_from(models).unwrap_or(u32::MAX))
        ),
    };
    let mut lines = vec![format!("GitHub Copilot: {own}")];
    for source in &host.sources {
        let own = of(Some(&source.id));
        let example = own.first().map(|model| format!(", such as {model}"));
        lines.push(format!(
            "{}: {}{}.",
            source.name,
            count(source.models),
            example.unwrap_or_default()
        ));
        let problem = source.problem.iter();
        lines.extend(problem.map(|problem| format!("  ! {problem}")));
    }
    lines.extend(host.offers.iter().map(|offer| {
        let SourceOffer {
            id, name, about, ..
        } = offer;
        format!("`{program} source add {id}` adds {name}: {about}.")
    }));
    lines
}

/// A source that the user has added, by its ID or its name.
fn named(link: &Link, name: Option<&str>) -> Result<ModelSource> {
    let all = &link.host().sources;
    let Some(name) = name else {
        return match &all[..] {
            [only] => Ok(only.clone()),
            [] => Err("There's no source beside GitHub Copilot.".into()),
            _ => Err(format!(
                "Say which one: {}.",
                ids(all.iter().map(|it| &*it.id))
            )),
        };
    };
    let found = all.iter().find(|it| is_it(name, &it.id, &it.name));
    found
        .cloned()
        .ok_or_else(|| match is_it(name, "copilot", COPILOT) {
            true => of_copilot(link),
            false if all.is_empty() => format!("There's no source \"{}\".", shown(name)),
            false => {
                let ids = ids(all.iter().map(|it| &*it.id));
                format!("There's no source \"{}\", only {ids}.", shown(name))
            }
        })
}

fn of_copilot(link: &Link) -> String {
    let program = link.program();
    format!(
        "GitHub Copilot has no key. It's `{program} sign-in`, `{program} sign-out` and `{program} status`."
    )
}

fn is_it(written: &str, id: &str, name: &str) -> bool {
    let simple = |text: &str| text.to_lowercase().replace([' ', '-'], "");
    [id, name].iter().any(|it| simple(it) == simple(written))
}

fn ids<'a>(all: impl Iterator<Item = &'a str>) -> String {
    all.collect::<Vec<_>>().join(" or ")
}

/// Nobody gives a company such a name. So that could be the key, and then nothing repeats it.
fn may_be_key(word: &str) -> bool {
    word.starts_with("sk-") || word.len() > 24
}

fn shown(word: &str) -> &str {
    match may_be_key(word) {
        true => "…",
        false => word,
    }
}

const NO_KEY_HERE: &str = "A key doesn't belong in a command, so nothing has happened. Others on this computer could \
                           see it there, and now it's in the history of your terminal. Better delete it where you got \
                           it, and make a new one. `sepulkit source add` asks for it without showing it.";

async fn add(link: &mut Link, source: Option<&str>, more: &[String], json: bool) -> Result<u8> {
    only_for_users()?;
    let words = source.into_iter().chain(more.iter().map(String::as_str));
    let words: Vec<_> = words.collect();
    if words.iter().any(|word| may_be_key(word)) {
        return Err(NO_KEY_HERE.into());
    }
    let name = (!words.is_empty()).then(|| words.join(" "));
    let wanted = wanted(link, name.as_deref()).await?;
    if has_user() {
        if wanted.is_known {
            note(&format!(
                "{} is there already. This replaces its key.",
                wanted.name
            ));
        }
        let keys = &wanted.keys;
        note(&format!("You get a key at {keys}"));
        note(
            "Also say there how much it may cost at most. Then a lost key can't cost more than that.",
        );
        if wanted.is_plain {
            note(PLAIN_SECRETS);
        }
    }
    let key = read_secret(&format!("Your key for {}", wanted.name)).await?;
    if has_user() {
        note(&format!(
            "Asking {} which models it has for you …",
            wanted.name
        ));
    }
    let params = AddSource {
        channel: HOST.into(),
        source: wanted.id,
        key,
    };
    // If there's no connection, nobody wants this to happen later.
    let added = link.try_now::<ModelSource>(ADD_SOURCE, params).await?;
    let added = added.map_err(|failure| in_words_of(link, &failure))?;
    let tried = try_out(link, &added).await;
    if json {
        print_json(&json!({
            "source": added,
            "tried": tried.as_ref().ok(),
            "problem": tried.as_ref().err(),
        }));
    } else {
        let models = work::count(added.models, "model", "models");
        let has = match wanted.is_known {
            true => "has its new key",
            false => "is added",
        };
        line(&format!("{} {has}, with {models}.", added.name));
    }
    let program = link.program();
    match tried {
        Ok(_) if json => {}
        Ok(tried) => {
            line(&in_words(&tried));
            let first = link.models().iter();
            let mut first =
                first.filter(|it| work::source_of(&link.host().sources, &it.id) == Some(&added.id));
            if let Some(first) = first.next() {
                note(&format!(
                    "New sessions get one with `{program} model {}`.",
                    first.id
                ));
            }
        }
        Err(_) if json => return Ok(FAILED),
        Err(problem) => {
            return Err(format!(
                "But when one of them was tried, it didn't work. {problem}\n\
                 `{program} source test {}` tries it again.",
                added.id
            ));
        }
    }
    Ok(DONE)
}

/// What the user is about to enter a key for.
struct Wanted {
    id: String,
    name: String,
    keys: String,
    is_plain: bool,
    /// It has a key already.
    is_known: bool,
}

async fn wanted(link: &Link, name: Option<&str>) -> Result<Wanted> {
    let host = link.host();
    let known = host.sources.iter().filter_map(|it| {
        Some(Wanted {
            id: it.id.clone(),
            name: it.name.clone(),
            keys: it.keys.clone()?,
            // The user has read that before.
            is_plain: false,
            is_known: true,
        })
    });
    let new = host.offers.iter().map(|it| Wanted {
        id: it.id.clone(),
        name: it.name.clone(),
        keys: it.keys.clone(),
        is_plain: it.is_plain,
        is_known: false,
    });
    let mut all: Vec<_> = new.chain(known).collect();
    let all_ids = ids(all.iter().map(|it| &*it.id));
    if let Some(name) = name {
        let found = all.iter().position(|it| is_it(name, &it.id, &it.name));
        return match found {
            Some(found) => Ok(all.swap_remove(found)),
            None if is_it(name, "copilot", COPILOT) => Err(of_copilot(link)),
            None if all.is_empty() => Err(link.too_old()),
            None => Err(format!(
                "There's no source \"{name}\". It can be {all_ids}."
            )),
        };
    }
    match all.len() {
        0 => return Err(link.too_old()),
        1 => return Ok(all.remove(0)),
        _ if !has_user() => return Err(format!("Say which one: {all_ids}.")),
        _ => {}
    }
    for (number, wanted) in (1..).zip(&all) {
        let offer = host.offers.iter().find(|it| it.id == wanted.id);
        let about = offer.map_or("another key", |it| &it.about);
        note(&format!("  {number}  {}: {about}", wanted.name));
    }
    loop {
        let written = spawn_blocking(|| editor::ask("Which one? "));
        let written = written.await.map_err(|error| error.to_string())?;
        let written = written.map_err(|error| format!("Can't read your answer: {error}."))?;
        let Some(written) = written else {
            return Err("Nothing was added.".into());
        };
        let answer = written.trim();
        if may_be_key(answer) {
            note("That's for later. First, which one is it?");
            continue;
        }
        let number = answer.parse::<usize>().ok();
        let number = number.and_then(|it| it.checked_sub(1));
        let number = number.filter(|it| *it < all.len());
        let found = number.or_else(|| all.iter().position(|it| is_it(answer, &it.id, &it.name)));
        match found {
            Some(found) => return Ok(all.swap_remove(found)),
            None => note(&format!(
                "It's a number from 1 to {}, or a name.",
                all.len()
            )),
        }
    }
}

async fn try_out(link: &mut Link, source: &ModelSource) -> Result<TriedSource> {
    if has_user() {
        note("Trying it out. That costs less than a cent …");
    }
    let params = NameSource {
        channel: HOST.into(),
        source: source.id.clone(),
    };
    // Each time costs something, so it's never sent again by itself.
    let tried = link.try_now(TRY_SOURCE, params).await?;
    tried.map_err(|failure| in_words_of(link, &failure))
}

fn in_words_of(link: &Link, failure: &Failure) -> String {
    match failure.code() {
        Some(METHOD_NOT_FOUND) => link.too_old(),
        _ => failure.to_string(),
    }
}

fn in_words(tried: &TriedSource) -> String {
    let TriedSource {
        model,
        millis,
        cost,
    } = tried;
    let seconds = f64::from(*millis) / 1000.0;
    let cost = match cost {
        Some(cost) => format!(" and cost {}", cost.words()),
        None => String::new(),
    };
    format!(
        "It works: {model} has called a tool and understood what came back. That took {seconds:.1} s{cost}."
    )
}

#[cfg(test)]
mod tests {
    use clap::{Command, CommandFactory};

    use super::*;
    use crate::args::Arguments;

    /// Whatever somebody writes there stays in a history, and others can read it.
    #[test]
    fn no_argument_is_for_a_key() {
        let all = Arguments::command();
        let source = all.find_subcommand("source").unwrap();
        let arguments = |command: &Command| {
            let arguments = command.get_arguments();
            let names = arguments.map(|it| (it.get_id().to_string(), it.is_hide_set()));
            names.filter(|(name, _)| name != "help").collect::<Vec<_>>()
        };
        assert_eq!(arguments(source), []);
        for command in source.get_subcommands() {
            for (name, is_hidden) in arguments(command) {
                // The hidden one only says that it isn't the place for it.
                assert!(name == "source" || is_hidden && name == "more", "{name}");
            }
        }
        for word in ["sk-ant-1", "sk-or-v1-2", "0123456789abcdef0123456789"] {
            assert!(may_be_key(word) && !format!("\"{}\"", shown(word)).contains(word));
        }
        assert!(!NO_KEY_HERE.contains("sk-"));
    }

    #[test]
    fn a_company_is_known_by_both_of_its_names() {
        for written in ["openrouter", "OpenRouter", "open router", "Open-Router"] {
            assert!(is_it(written, "openrouter", "OpenRouter"), "{written}");
        }
        assert!(is_it("github copilot", "copilot", "GitHub Copilot"));
        assert!(!is_it("open", "openrouter", "OpenRouter"));
    }
}
