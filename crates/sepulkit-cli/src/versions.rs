//! The versions of Sepulkit: which one runs, and what the user can do about it.

use std::fmt::Write;

use sepulkit_link::{
    extension::{HOST, HostState},
    place::Place,
    versions::{
        Asked, CHANGE_VERSION, ChangeEnd, ChangeVersion, ChangeWanted, DECIDE_CHANGE, DecideChange,
        Decision, RunningVersion, VersionChange,
    },
};
use sepulkit_supervisor::by_hand::{self, Listed, Wish, time};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;
use uuid::Uuid;

use crate::{
    args::VersionsChange,
    link::{Link, Result, Talk},
    once::{line, print_json},
    work::{only_for_users, own_session, short_id},
};

pub async fn run(on: Option<&str>, change: Option<VersionsChange>, json: bool) -> Result<()> {
    match change {
        None => show(on, json).await,
        Some(VersionsChange::Back { name, now }) => {
            if on.is_some() {
                return Err("Run this on the other device itself.".into());
            }
            back(name, now).await
        }
        Some(VersionsChange::Wait) => decide_and_say(on, Decision::Wait).await,
        Some(VersionsChange::Interrupt) => decide_and_say(on, Decision::Interrupt).await,
        Some(VersionsChange::Cancel) => decide_and_say(on, Decision::CallOff).await,
    }
}

/// What the versions of another device are is something that only its host could say, and it only
/// knows the one that runs.
async fn show(on: Option<&str>, json: bool) -> Result<()> {
    if on.is_some() {
        let link = Link::connect(on).await?;
        let running = link.host().running.as_ref();
        match json {
            true => print_json(&json!({ "running": running })),
            false => describe_running(running).iter().for_each(|it| line(it)),
        }
        return Ok(());
    }
    let place = Place::from_env().map_err(|error| error.to_string())?;
    if !json {
        return by_hand::run(&place, &Wish::List).await;
    }
    let listed = spawn_blocking(move || by_hand::list(&place)).await;
    let listed = listed.map_err(|error| error.to_string())?;
    let (_, listed) = listed.map_err(|error| format!("Can't read them: {error}."))?;
    let show = |it: &Listed| {
        json!({
            "name": it.version.name,
            "isCurrent": it.is_current,
            "hasCounted": it.is_current || it.is_before,
            "version": it.about,
        })
    };
    print_json(&listed.iter().map(show).collect::<Vec<Value>>());
    Ok(())
}

/// An agent that does this goes on in the other version, so its host has to know. Everybody else
/// asks the supervisor, which also works if the host doesn't.
async fn back(name: Option<String>, now: bool) -> Result<()> {
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let Some(session) = own_session() else {
        let wish = Wish::Back {
            to: name,
            at_once: now,
        };
        return by_hand::run(&place, &wish).await;
    };
    if now {
        only_for_users()?;
    }
    let listed = {
        let place = place.clone();
        let list = spawn_blocking(move || by_hand::list(&place)).await;
        list.map_err(|error| error.to_string())?
    };
    let (_, listed) = listed.map_err(|error| format!("Can't read the versions: {error}."))?;
    let mut others = listed.into_iter().filter(|it| !it.is_current);
    let to = match &name {
        Some(name) => others.find(|it| it.version.name == *name),
        None => others.find(|it| it.is_before),
    };
    let to = to.ok_or_else(|| match &name {
        Some(name) => format!("There's no other version with the name \"{name}\"."),
        None => "There's no version before this one.".into(),
    })?;
    let mut link = Link::connect(None).await?;
    let wish = Change {
        to: &to.version.name,
        session: Some(session),
        at_once: false,
        is_way_back: true,
        after: None,
    };
    wish.ask(&mut link).await?;
    line(&format!(
        "Sepulkit goes back to the version {}. This conversation goes on in it by itself, and you'll \
         hear when it does.",
        to.version.name
    ));
    Ok(())
}

/// Somebody wants another version.
pub struct Change<'a> {
    pub to: &'a str,
    /// The one of the agent that wants it.
    pub session: Option<String>,
    pub at_once: bool,
    pub is_way_back: bool,
    /// The version that `to` was compared with.
    pub after: Option<String>,
}

/// What the host says to that.
pub enum Answer {
    /// The change is on its way, with this ID.
    Coming(Uuid),
    /// This version came first, so nothing happens.
    Overtaken(String),
}

impl Change<'_> {
    pub async fn ask(&self, link: &mut Link) -> Result<Answer> {
        // If it's for another device, that one knows the change by this ID.
        let asked = Asked::from_env();
        let id = asked.as_ref().map_or_else(Uuid::now_v7, |asked| asked.id);
        let params = ChangeVersion {
            channel: HOST.into(),
            id,
            version: self.to.to_owned(),
            session: self.session.clone(),
            at_once: self.at_once,
            is_way_back: self.is_way_back,
            after: self.after.clone(),
            by: asked.and_then(|asked| asked.by),
        };
        // Older hosts say nothing.
        let answer = link.request::<Option<ChangeWanted>>(CHANGE_VERSION, params);
        let answer = answer.await?.unwrap_or_default();
        Ok(match answer.overtaken_by {
            Some(by) => Answer::Overtaken(by),
            None => Answer::Coming(id),
        })
    }
}

async fn decide_and_say(on: Option<&str>, decision: Decision) -> Result<()> {
    let mut link = Link::connect(on).await?;
    let done = decide(&mut link, decision).await?;
    line(&done);
    Ok(())
}

/// Says how it should go on with a new version that waits. Returns what comes of it, in words.
pub async fn decide(link: &mut Link, decision: Decision) -> Result<String> {
    only_for_users()?;
    let Some(change) = link.host().change.clone() else {
        return Err("No new version is waiting.".into());
    };
    let params = DecideChange {
        channel: HOST.into(),
        id: change.id,
        decision,
    };
    link.request::<Value>(DECIDE_CHANGE, params).await?;
    let to = &change.to;
    Ok(match decision {
        Decision::Wait => format!("The version {to} waits until everything is done."),
        Decision::Interrupt => format!("The version {to} doesn't wait any longer."),
        Decision::CallOff => "Everything stays as it is.".into(),
    })
}

/// Which version runs, in words. Nothing if nobody looks after the host, such as in a test.
pub fn describe_running(running: Option<&RunningVersion>) -> Vec<String> {
    let Some(running) = running else {
        return Vec::new();
    };
    let mut first = format!("It's the version {}", running.name);
    if let Some(about) = &running.about {
        let _ = write!(first, ": {about}");
    }
    let mut facts = vec![format!("It counts since {}", time(running.since))];
    if running.is_release {
        facts.push("it's a release".into());
    }
    if let Some(source) = &running.source {
        facts.push(format!("it was built from {source}"));
    }
    let commit = running.commit.as_deref().and_then(|commit| commit.get(..7));
    let branch = running.branch.as_ref().map(|it| format!("branch {it}"));
    let commit = commit.map(|commit| match running.has_changes {
        true => format!("commit {commit} with changes"),
        false => format!("commit {commit}"),
    });
    facts.extend([branch, commit].into_iter().flatten());
    let mut lines = vec![end_sentence(first), end_sentence(facts.join(", "))];
    if running.is_on_probation {
        lines.push("It's on probation. If it fails now, the last version comes back.".into());
    }
    lines
}

fn end_sentence(mut text: String) -> String {
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text
}

/// What the user of a talk has heard about versions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Heard {
    running: Option<String>,
    /// The change that's coming, and whether it has asked something.
    change: Option<(Uuid, bool)>,
    last: Option<Uuid>,
}

impl Heard {
    /// Whatever has happened before isn't news.
    pub fn now(host: &HostState) -> Self {
        Self {
            running: host.running.as_ref().map(|it| it.name.clone()),
            change: None,
            last: host.last_change.as_ref().map(ChangeEnd::news_id),
        }
    }

    /// What's new, in words.
    pub fn news(&mut self, host: &HostState) -> Vec<String> {
        let mut news = Vec::new();
        let coming = host.change.as_ref();
        if let Some((change, waiting)) = coming.and_then(|it| Some((it, it.waiting.as_ref()?))) {
            let (known, has_asked) = self.change.unwrap_or_default();
            let is_new = known != change.id;
            if is_new {
                news.push(describe_coming(change));
            }
            if waiting.asks && (is_new || !has_asked) {
                news.extend(describe_question(change));
            }
            self.change = Some((change.id, waiting.asks));
        }
        let running = host.running.as_ref().map(|it| it.name.clone());
        if running.is_some() && running != self.running {
            let is_first = self.running.is_none();
            self.running = running;
            if !is_first {
                news.extend(describe_running(host.running.as_ref()).into_iter().take(1));
            }
        }
        if let Some(last) = &host.last_change
            && self.last.replace(last.news_id()) != Some(last.news_id())
        {
            news.extend(describe_end(last));
        }
        news
    }
}

fn describe_coming(change: &VersionChange) -> String {
    let about = change.about.as_ref();
    let about = about.map(|about| format!(" ({about})")).unwrap_or_default();
    format!(
        "Sepulkit is about to change to the version {}{about}. The agents finish what they're doing.",
        change.to
    )
}

fn describe_question(change: &VersionChange) -> Vec<String> {
    let commands = change.waiting.iter().flat_map(|it| &it.commands);
    let commands = commands.map(|command| {
        let session = Talk::new(&command.session).id().to_owned();
        format!("  {} (session {})", command.title, short_id(&session))
    });
    let first = "These are still running, and nothing new starts before they're done:".to_owned();
    let last = "`/version wait` gives them the time they need, `/version interrupt` stops them, \
                and `/version cancel` keeps the version that runs now.";
    let lines = [first].into_iter().chain(commands);
    lines.chain([last.to_owned()]).collect()
}

/// If everything went well, the new version is news enough.
pub fn describe_end(end: &ChangeEnd) -> Option<String> {
    let problem = end.problem.as_ref()?;
    let (from, to) = (&end.from, &end.to);
    Some(match (end.is_wanted, end.was_fine) {
        (true, _) => format!("Sepulkit is the version {from}. {problem}"),
        (_, true) => {
            format!("! The version {to} had trouble, so Sepulkit is {from} again. {problem}")
        }
        (_, false) => format!("! Sepulkit is still the version {from}, and not {to}. {problem}"),
    })
}

#[cfg(test)]
mod tests {
    use sepulkit_link::{
        extension::{Identity, SignIn},
        versions::{RunningCommand, Waiting},
    };

    use super::*;

    #[test]
    fn a_talk_hears_each_thing_once() {
        let running = |name: &str| {
            Some(RunningVersion {
                name: name.into(),
                about: Some("A clock".into()),
                ..RunningVersion::default()
            })
        };
        let mut host = HostState {
            has_chats: true,
            identity: Identity {
                instance: Uuid::nil(),
                version: "1".into(),
                process: 1,
            },
            sign_in: SignIn::Unknown,
            sources: Vec::new(),
            offers: Vec::new(),
            trusted_folders: Vec::new(),
            model: None,
            preparing: None,
            importing: None,
            running: running("one"),
            change: None,
            choices: None,
            allows_all: None,
            last_change: None,
            locks_strangers: false,
        };
        let mut heard = Heard::now(&host);
        assert!(heard.news(&host).is_empty());

        let command = RunningCommand {
            session: "ahp-session:/0123456789".into(),
            title: "Run make".into(),
        };
        let mut change = VersionChange {
            id: Uuid::from_u128(1),
            to: "two".into(),
            about: None,
            waiting: None,
        };
        host.change = Some(change.clone());
        assert!(heard.news(&host).is_empty(), "so far, nobody is disturbed");
        change.waiting = Some(Waiting {
            commands: vec![command],
            asks: false,
        });
        host.change = Some(change.clone());
        assert_eq!(heard.news(&host).len(), 1);
        assert!(heard.news(&host).is_empty());
        change.waiting.as_mut().unwrap().asks = true;
        host.change = Some(change);
        let question = heard.news(&host);
        assert_eq!(question.len(), 3);
        assert!(question[1].contains("Run make"), "{question:?}");
        assert!(heard.news(&host).is_empty());

        host.change = None;
        host.running = running("two");
        assert_eq!(heard.news(&host), ["It's the version two: A clock."]);
        host.last_change = Some(ChangeEnd {
            is_wanted: false,
            id: Uuid::from_u128(1),
            from: "one".into(),
            to: "two".into(),
            about: None,
            problem: None,
            was_fine: false,
            at: 0,
        });
        assert!(heard.news(&host).is_empty());
        // Then it has trouble after all.
        let end = host.last_change.as_mut().unwrap();
        (end.was_fine, end.problem) = (true, Some("It crashed.".into()));
        let news = heard.news(&host);
        assert_eq!(news.len(), 1);
        assert!(news[0].contains("The version two had trouble"), "{news:?}");
        assert!(heard.news(&host).is_empty());
        let end = host.last_change.as_mut().unwrap();
        (end.id, end.was_fine) = (Uuid::from_u128(2), false);
        assert_eq!(heard.news(&host).len(), 1);
    }
}
