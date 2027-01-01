//! What goes on in the background of sessions: servers, and jobs that take long.
//!
//! Agents and extensions start these. They go on when the turn is over, and the user can stop each of them.
//! The servers of build tools aren't among them, because nobody has to look after those.

use std::{collections::BTreeMap, time::Duration};

use sepulkit_link::extension::{
    self, AskBuildServers, BUILD_SERVERS, BackgroundEnd, BackgroundKind, BackgroundOutput,
    BuildServer, BuildServers, Dispatched, HOST, InBackground, READ_BACKGROUND, ReadBackground,
    STOP_BACKGROUND, SessionExtra, StopBackground,
};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};

use crate::{
    link::{Link, Result, Talk},
    work::{SHORT_ID, SHORTEST_PART, ago, end_of_id},
};

/// How long a command may take to stop. It takes the host a few seconds at most, unless the system
/// can't stop it at all.
const LONGEST_STOP: Duration = Duration::from_secs(30);

/// Stands for all of them.
const ALL: &str = "all";

/// Stands for the servers of build tools.
const SERVERS: &str = "build-servers";

/// Something of a session, and that session.
#[derive(Clone, Debug)]
pub struct Running {
    pub talk: Talk,
    /// The title of the session.
    pub title: String,
    pub it: InBackground,
}

/// What goes on in this session, or in all of them. Some of it may have ended, and its agent doesn't
/// know that yet.
pub async fn list(link: &mut Link, only: Option<&Talk>) -> Result<Vec<Running>> {
    let mut sessions = link.list().await?.items;
    sessions.retain(|it| only.is_none_or(|only| it.resource == only.session));
    let all = sessions.into_iter().flat_map(|session| {
        let extra = extension::from_meta::<SessionExtra>(session.meta.as_ref());
        let background = extra.unwrap_or_default().background.into_iter();
        background.map(move |it| Running {
            talk: Talk::new(&session.resource),
            title: session.title.clone(),
            it,
        })
    });
    Ok(all.collect())
}

/// The same for a session that this program follows.
pub fn of(link: &Link, talk: &Talk) -> Vec<InBackground> {
    let session = link.session(talk).ok();
    let extra = session.and_then(|it| extension::from_meta::<SessionExtra>(it.meta.as_ref()));
    extra.unwrap_or_default().background
}

/// The ones with this name: the end of an ID, or `all`.
fn named<'a>(all: &'a [Running], name: &str, program: &str) -> Result<Vec<&'a Running>> {
    if name == ALL {
        return Ok(all.iter().filter(|it| it.it.ended.is_none()).collect());
    }
    let end = name.to_ascii_lowercase();
    let found = all.iter().filter(|it| it.it.id.ends_with(&end));
    let found: Vec<&Running> = found.filter(|_| end.len() >= SHORTEST_PART).collect();
    match found.len() {
        0 => Err(format!(
            "Nothing in the background has the ID \"{name}\". Maybe it has ended. `{program} \
             running` shows what goes on."
        )),
        1 => Ok(found),
        _ => {
            let all: Vec<Running> = found.into_iter().cloned().collect();
            let lines = describe_all(&all, false).join("\n");
            Err(format!("\"{name}\" fits several of them:\n{lines}"))
        }
    }
}

/// The servers of build tools that have stayed after the commands of this session, or of all. This can also end
/// them. A line about them, or `None` if there aren't any.
pub async fn build_servers(
    link: &mut Link,
    only: Option<&Talk>,
    end: bool,
) -> Result<Option<String>> {
    let channel = only.map_or(HOST, |only| &only.session);
    let params = AskBuildServers {
        channel: channel.into(),
        end,
    };
    let found = link.request::<BuildServers>(BUILD_SERVERS, params).await;
    let servers = match found {
        Ok(found) => in_short(&found.servers),
        Err(problem) if end => return Err(problem),
        // Hosts before 0.9 don't know about them, and there are none.
        Err(_) => return Ok(None),
    };
    if servers.is_empty() {
        return Ok(end.then(|| "There are no build servers.".into()));
    }
    Ok(Some(match end {
        true => format!("Stopped: {servers}"),
        false => format!(
            "These wait for the next build, which is faster with them: {servers}\nNobody has to look after \
             them, and they end by themselves. To stop them now: {} running --stop {SERVERS}",
            link.program()
        ),
    }))
}

/// Each name once, with how many there are of it.
fn in_short(servers: &[BuildServer]) -> String {
    let mut counts = BTreeMap::new();
    for server in servers {
        *counts.entry(&server.name).or_insert(0) += 1;
    }
    let names = counts.into_iter().map(|(name, count)| match count {
        1 => name.clone(),
        count => format!("{name} ({count} processes)"),
    });
    names.collect::<Vec<_>>().join(", ")
}

/// Stops these, and returns when they've ended. `only` is the session that they're from, if it's just one.
pub async fn stop(
    link: &mut Link,
    all: &[Running],
    name: &str,
    only: Option<&Talk>,
    own: Option<&Talk>,
) -> Result<Vec<String>> {
    if name == SERVERS {
        let stopped = build_servers(link, only, true).await?;
        return Ok(stopped.into_iter().collect());
    }
    let program = link.program();
    let named = named(all, name, &program)?;
    if named.is_empty() {
        return Ok(vec![NOTHING.into()]);
    }
    for Running { talk, it, .. } in &named {
        let params = StopBackground {
            channel: talk.chat.clone(),
            id: Some(it.id.clone()),
            by_agent: own == Some(talk),
        };
        link.request::<Dispatched>(STOP_BACKGROUND, params).await?;
    }
    let until = Instant::now() + LONGEST_STOP;
    let mut lines = Vec::new();
    for Running { talk, it, .. } in named {
        let ended = timeout_at(until, follow(link, talk, &it.id, |_| false)).await;
        lines.push(
            match ended.map(|found| Ok(found?.and_then(|it| it.ended))) {
                Ok(Ok(None)) => format!("Stopped: {}", it.command),
                Ok(Ok(Some(how))) => format!("{}: {}", in_words(how), it.command),
                Ok(Err(problem)) => return Err(problem),
                Err(_) => {
                    return Err(format!(
                        "This was told to stop, but it's still running: {}",
                        it.command
                    ));
                }
            },
        );
    }
    Ok(lines)
}

/// Returns when this one has ended, or when nobody should wait for it any longer. It says what its agent is
/// about to hear of that. If it's the agent itself that waits here, it then doesn't hear it once more.
pub async fn wait(link: &mut Link, all: &[Running], name: &str) -> Result<String> {
    let program = link.program();
    let found = named(all, name, &program)?;
    let [Running { talk, it, .. }] = found[..] else {
        return Err("Which one? This can only wait for one of them.".into());
    };
    // Whoever knows that it's silent and waits all the same has a reason.
    let was_silent = it.silent;
    let found = follow(link, talk, &it.id, |it| it.silent && !was_silent).await?;
    let params = ReadBackground {
        channel: talk.chat.clone(),
        id: it.id.clone(),
    };
    let output = link.request::<BackgroundOutput>(READ_BACKGROUND, params);
    if let Some(note) = output.await.ok().and_then(|output| output.note) {
        return Ok(note);
    }
    // The agent has heard it by now, or the host is an older one.
    Ok(match found.map(|it| it.ended) {
        Some(Some(how)) => format!("{}.", in_words(how)),
        Some(None) => {
            "It's still running, but it has done hardly anything for a long time. Find out \
                       if it still works."
                .into()
        }
        None => "It has ended.".into(),
    })
}

/// Waits until this one has ended, or until that's `enough`. `None` if it's gone: somebody has stopped
/// it, or the agent was so quick that nobody else has heard of its end.
async fn follow(
    link: &mut Link,
    talk: &Talk,
    id: &str,
    is_enough: impl Fn(&InBackground) -> bool,
) -> Result<Option<InBackground>> {
    link.follow_session(talk).await?;
    let found = link.until(|mirror| {
        let session = mirror.sessions.get(&talk.session);
        let extra = session.and_then(|it| extension::from_meta::<SessionExtra>(it.meta.as_ref()));
        let mut all = extra.unwrap_or_default().background.into_iter();
        match all.find(|it| it.id == id) {
            None => Some(None),
            Some(it) => (it.ended.is_some() || is_enough(&it)).then_some(Some(it)),
        }
    });
    found.await
}

fn in_words(how: BackgroundEnd) -> String {
    match how {
        BackgroundEnd::Exited { code: Some(code) } => format!("It has ended with exit code {code}"),
        BackgroundEnd::Exited { code: None } => "It has ended".into(),
        BackgroundEnd::TimedOut => "It has reached its limit and was stopped".into(),
        BackgroundEnd::Forgotten => "It had nothing to do for a day and was stopped".into(),
        BackgroundEnd::WithHost => "It has ended together with Sepulkit".into(),
    }
}

pub const NOTHING: &str = "Nothing goes on in the background.";

/// Two lines for each. Nobody has to say in which session an agent of that session is.
pub fn describe(link: &Link, all: &[Running], names_session: bool) -> Vec<String> {
    let lines = describe_all(all, names_session).into_iter().zip(all);
    let lines = lines.flat_map(|(line, Running { it, .. })| {
        let file = it.file.as_ref().map(|file| link.path(file));
        let file = file.map(|file| format!("{:SHORT_ID$}  Its output: {file}", ""));
        [Some(line), file].into_iter().flatten()
    });
    lines.collect()
}

fn describe_all(all: &[Running], names_session: bool) -> Vec<String> {
    let lines = all.iter().map(|Running { title, it, .. }| {
        let id = end_of_id(&it.id, SHORT_ID);
        let kind = match it.kind {
            BackgroundKind::Server => "server",
            BackgroundKind::Task => "task",
        };
        let state = match it.ended {
            None => ago(&it.started_at),
            Some(how) => in_words(how),
        };
        let extension = it.extension.as_ref();
        let extension = extension.map(|name| format!("  (extension {name})"));
        let extension = extension.unwrap_or_default();
        let session = match names_session {
            true => format!("  ({title})"),
            false => String::new(),
        };
        format!(
            "{id}  {kind:<6}  {state:<10}  {}{extension}{session}",
            it.command
        )
    });
    lines.collect()
}

pub fn as_json(link: &Link, all: &[Running]) -> Value {
    let all = all.iter().map(|Running { talk, title, it }| {
        let mut entry = json!(it);
        entry["session"] = talk.id().into();
        entry["title"] = title.as_str().into();
        if let Some(file) = &it.file {
            entry["file"] = link.path(file).into();
        }
        entry
    });
    all.collect()
}

/// Whoever stops an agent may not know that something of it goes on. `None` if there's nothing.
pub fn describe_rest(all: &[InBackground], how_to_stop: &str) -> Option<String> {
    let running = all.iter().filter(|it| it.ended.is_none());
    let commands: Vec<&str> = running.map(|it| it.command.as_str()).collect();
    if commands.is_empty() {
        return None;
    }
    Some(format!(
        "Still running in the background: {}\n{how_to_stop} stops {}.",
        commands.join(", "),
        if commands.len() == 1 { "it" } else { "them" },
    ))
}

/// The commands that are running and whose end the agent waits for.
pub fn waits_for(all: &[InBackground]) -> Vec<String> {
    let running = all.iter().filter(|it| it.awaited && it.ended.is_none());
    running.map(|it| it.command.clone()).collect()
}

/// What the user should hear of, although it's not for the agent yet: something that should stay has
/// ended by itself.
pub fn news(before: &[InBackground], now: &[InBackground]) -> Vec<String> {
    let was_there = |it: &InBackground| {
        before
            .iter()
            .any(|old| old.id == it.id && old.ended.is_none())
    };
    let ended = now.iter().filter(|it| !it.awaited && was_there(it));
    ended
        .filter_map(|it| Some(format!("{}: {}", in_words(it.ended?), it.command)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(id: &str, command: &str) -> Running {
        Running {
            talk: Talk::new("ahp-session:/a"),
            title: "Fix it".into(),
            it: InBackground {
                id: format!("0198c2de-0000-7000-8000-0000{id}"),
                kind: BackgroundKind::Server,
                command: command.into(),
                started_at: jiff::Timestamp::now().to_string(),
                turn: None,
                file: None,
                awaited: false,
                silent: false,
                ended: None,
                extension: None,
            },
        }
    }

    #[test]
    fn a_command_is_named_by_the_end_of_its_id() {
        let all = [
            running("1a2b3c4d", "npm run dev"),
            running("9f2b3c4d", "cargo test"),
        ];
        let named = |name: &str| {
            let found = named(&all, name, "sepulkit")?;
            let found = found.iter().map(|it| it.it.command.as_str());
            Ok::<_, String>(found.collect::<Vec<_>>())
        };
        assert_eq!(named("9f2B3C4D").unwrap(), ["cargo test"]);
        assert_eq!(named("all").unwrap(), ["npm run dev", "cargo test"]);
        assert_eq!(
            named("2b3c4d").unwrap_err(),
            "\"2b3c4d\" fits several of them:\n\
             1a2b3c4d  server  now         npm run dev\n\
             9f2b3c4d  server  now         cargo test"
        );
        for unknown in ["4d", "3c4e", ""] {
            assert!(named(unknown).unwrap_err().contains("`sepulkit running`"));
        }
    }

    #[test]
    fn build_servers_are_counted() {
        let servers = ["MSBuild", "VBCSCompiler", "MSBuild"].map(|name| BuildServer {
            name: name.into(),
            process: 1,
            started_at: String::new(),
        });
        assert_eq!(in_short(&servers), "MSBuild (2 processes), VBCSCompiler");
    }

    #[test]
    fn whoever_stops_an_agent_hears_what_goes_on() {
        let mut all = [running("1a2b3c4d", "a").it, running("9f2b3c4d", "b").it];
        let rest = |all: &[InBackground]| describe_rest(all, "X");
        assert_eq!(
            rest(&all).unwrap(),
            "Still running in the background: a, b\nX stops them."
        );
        let before = all.clone();
        all[0].ended = Some(BackgroundEnd::Exited { code: Some(1) });
        assert_eq!(
            rest(&all).unwrap(),
            "Still running in the background: b\nX stops it."
        );
        assert_eq!(news(&before, &all), ["It has ended with exit code 1: a"]);
        assert!(news(&all, &all).is_empty(), "once is enough");
        all[0].awaited = true;
        assert!(news(&before, &all).is_empty(), "the agent will say it");
        assert!(
            news(&before, &all[1..]).is_empty(),
            "somebody has stopped it"
        );
        assert_eq!(rest(&all[..1]), None);
    }
}
