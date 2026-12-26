//! Single commands, for people in a hurry and for scripts.

use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use ahp_types::state::{ResponsePart, Turn, TurnState};
use kedge_link::{extension, place::Place};
use serde::Serialize;
use serde_json::json;
use tokio::task::{JoinHandle, spawn_blocking};
use uuid::Uuid;

use crate::{
    args::{Command, How, QueueChange},
    link::{Link, Result, Talk},
    screen::{Page, Script, Silent, has_user},
    transcript::{Progress, Question, Screen, question, show_turn},
    work::{self, Answer, End, Prompt},
};

pub const NO_KEYRING: &str = "This computer has no keyring for the token. Kedge can only save it \
                              as plain text, in a file that nobody but you can read.";

pub const DONE: u8 = 0;
pub const NEEDS_APPROVAL: u8 = 3;
const FAILED: u8 = 4;
const STOPPED: u8 = 5;
pub const WAITING: u8 = 6;
const INTERRUPTED: u8 = 130;

/// Commands that are running have some time to stop.
const LONGEST_END: Duration = Duration::from_secs(60);
/// Ctrl+C only ends this program.
pub async fn run(link: &mut Link, command: Command, json: bool) -> Result<u8> {
    tokio::select! {
        biased;
        Ok(()) = tokio::signal::ctrl_c() => {
            eprintln!("If the agent is working, it goes on. `kedge stop` stops it.");
            Ok(INTERRUPTED)
        }
        code = obey(link, command, json) => code,
    }
}

async fn obey(link: &mut Link, command: Command, json: bool) -> Result<u8> {
    match command {
        Command::List { limit } => {
            let mut list = link.list().await?;
            list.truncate(limit.unwrap_or(usize::MAX));
            if json {
                print_json(&list);
            } else {
                list.iter().for_each(|it| line(&work::describe_session(it)));
            }
        }
        Command::New {
            folder,
            how,
            prompt,
        } => {
            let folder = folder.unwrap_or_else(|| PathBuf::from("."));
            let talk = work::create(link, &folder, how.id.as_deref()).await?;
            if prompt.is_empty() {
                if let Some(model) = &how.model {
                    work::use_model(link, Some(&talk), model).await?;
                }
                match json {
                    true => print_json(&json!({ "session": talk.id() })),
                    false => line(talk.id()),
                }
                return Ok(DONE);
            }
            if !json {
                Script.note(&format!("Session {}", talk.id()));
            }
            return prompt_and_wait(link, &talk, &prompt, false, how, json).await;
        }
        Command::Prompt {
            session,
            steer,
            how,
            prompt,
        } => {
            let talk = work::find_session(link, &session).await?;
            return prompt_and_wait(link, &talk, &prompt, steer, how, json).await;
        }
        Command::Wait {
            session,
            prompt,
            yes,
        } => {
            let talk = open(link, &session).await?;
            let mut progress = prompt.as_deref().map(Progress::of).unwrap_or_default();
            progress.skip(link.chat(&talk)?);
            return follow(link, &talk, prompt.as_deref(), yes, progress, json).await;
        }
        Command::Show {
            session,
            turns,
            all,
        } => {
            let talk = work::find_session(link, &session).await?;
            let count = u32::try_from(turns).unwrap_or(u32::MAX).max(1);
            link.open(&talk, count).await?;
            while (all || link.chat(&talk)?.turns.len() < turns) && link.load_more(&talk).await? {}
            show(link, &talk, if all { usize::MAX } else { turns }, json)?;
        }
        Command::Output { session, call } => {
            let talk = open(link, &session).await?;
            let output = work::output(link, &talk, call.as_deref()).await?;
            match json {
                true => print_json(&output),
                false => print(&output),
            }
        }
        Command::Approve { session } => decide(link, &session, Ok(()), json).await?,
        Command::Deny { session, reason } => {
            let reason = Some(reason.join(" ")).filter(|reason| !reason.is_empty());
            decide(link, &session, Err(reason), json).await?;
        }
        Command::Stop { session } => {
            let talk = open(link, &session).await?;
            work::stop(link, &talk).await?;
            let mut nothing = Silent;
            let mut progress = Progress::default();
            let turn = link.chat(&talk)?.active_turn.as_ref();
            if let Some(turn) = turn.map(|turn| turn.id.clone()) {
                let turn = Some(turn.as_str());
                work::wait(link, &talk, turn, false, &mut progress, &mut nothing).await?;
            }
        }
        Command::Resume { session } => {
            let talk = open(link, &session).await?;
            let mut progress = Progress::default();
            progress.skip(link.chat(&talk)?);
            let turn = work::resume(link, &talk).await?;
            return follow(link, &talk, Some(&turn), false, progress, json).await;
        }
        Command::Queue { session, change } => {
            let talk = open(link, &session).await?;
            match change {
                None => {}
                Some(QueueChange::Start { prompt }) => {
                    work::start_waiting(link, &talk, &prompt).await?;
                }
                Some(QueueChange::Remove { prompt }) => {
                    work::remove_waiting(link, &talk, &prompt).await?;
                }
                Some(QueueChange::Order { prompts }) => {
                    work::order_waiting(link, &talk, &prompts).await?;
                }
            }
            let chat = link.chat(&talk)?;
            match json {
                true => print_json(&work::waiting(chat)),
                false => work::describe_waiting(chat).iter().for_each(|it| line(it)),
            }
        }
        Command::Model { model, session } => {
            let talk = match session {
                Some(session) => Some(open(link, &session).await?),
                None => None,
            };
            if let Some(model) = model {
                work::use_model(link, talk.as_ref(), &model).await?;
            }
            let current = work::current_model(link, talk.as_ref());
            match json {
                true => print_json(&json!({ "current": current, "models": link.models() })),
                false => {
                    let models = work::describe_models(link, current.as_deref());
                    models.iter().for_each(|it| line(it));
                }
            }
        }
        Command::Rename { session, title } => {
            let talk = work::find_session(link, &session).await?;
            work::rename(link, &talk, &title.join(" ")).await?;
        }
        Command::Delete { sessions } => {
            for session in sessions {
                let talk = work::find_session(link, &session).await?;
                work::delete(link, &talk).await?;
            }
        }
        Command::SignIn { plain_text } => sign_in(link, plain_text).await?,
        Command::SignOut => line(&work::sign_out(link).await?),
        Command::Trust { folder } => trust(link, folder, true).await?,
        Command::Untrust { folder } => trust(link, folder, false).await?,
        Command::Status => status(link, json).await?,
        // These two are handled before this.
        Command::Open { .. } | Command::StopHost => {}
    }
    Ok(DONE)
}

/// Returns when the host has really ended, so that its program can be replaced, for example.
pub async fn stop_host() -> Result<u8> {
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let is_unused = place.wait_until_unused(Duration::ZERO);
    if is_unused.is_ok_and(|is_unused| is_unused) {
        eprintln!("No host is running.");
        return Ok(DONE);
    }
    // This client mustn't start another one.
    let mut link = Link::connect_to(place.clone(), None).await?;
    link.ask_host(extension::STOP_HOST).await?;
    link.is_patient = true;
    let end = spawn_blocking(move || place.wait_until_unused(LONGEST_END));
    tokio::select! {
        end = end => match end {
            Ok(Ok(true)) => Ok(DONE),
            Ok(Err(error)) => Err(format!("Can't see whether the host has ended: {error}.")),
            _ => Err("The host is still running.".into()),
        },
        () = link.restart() => {
            eprintln!("The host has ended, but another program has started a new one.");
            Ok(DONE)
        }
    }
}

async fn open(link: &mut Link, session: &str) -> Result<Talk> {
    let talk = work::find_session(link, session).await?;
    link.open(&talk, 1).await?;
    Ok(talk)
}

async fn prompt_and_wait(
    link: &mut Link,
    talk: &Talk,
    words: &[String],
    steers: bool,
    how: How,
    json: bool,
) -> Result<u8> {
    let mut text = words.join(" ");
    if text == "-" {
        text.clear();
        let read = io::stdin().read_to_string(&mut text);
        read.map_err(|error| format!("Can't read the prompt: {error}."))?;
    }
    link.open(talk, 1).await?;
    let id = how.id.unwrap_or_else(|| Uuid::now_v7().to_string());
    let prompt = Prompt {
        id: id.clone(),
        text,
        model: how.model,
        steers,
    };
    let note = work::send(link, talk, &prompt).await?;
    if how.no_wait {
        match json {
            true => print_json(&json!({ "session": talk.id(), "prompt": id })),
            false => line(&id),
        }
        return Ok(DONE);
    }
    if let Some(note) = note.filter(|_| !json) {
        Script.note(note);
    }
    follow(link, talk, Some(&id), how.yes, Progress::of(&id), json).await
}

async fn follow(
    link: &mut Link,
    talk: &Talk,
    turn: Option<&str>,
    approve_all: bool,
    mut progress: Progress,
    json: bool,
) -> Result<u8> {
    let (mut script, mut silent) = (Script, Silent);
    let screen: &mut dyn Screen = if json { &mut silent } else { &mut script };
    let mut user = (!json && has_user()).then(User::default);
    loop {
        let end = work::wait(link, talk, turn, approve_all, &mut progress, screen).await?;
        let (code, mut result) = match &end {
            End::Turn(turn) => {
                let result = json!({ "turn": turn, "answer": last_words(turn) });
                (code_of(turn), result)
            }
            End::Question(question) => {
                if let Some(user) = &mut user
                    && user.decide(link, talk, question).await?
                {
                    continue;
                }
                screen.note("Answer with `kedge approve` or `kedge deny`.");
                let question = json!({
                    "call": question.call,
                    "title": question.title,
                    "input": question.input,
                    "reason": question.reason,
                });
                (NEEDS_APPROVAL, json!({ "question": question }))
            }
            End::Waiting => {
                screen.note("The prompt is waiting, because the agent was stopped or has failed.");
                screen.note("`kedge queue SESSION start PROMPT` starts it.");
                (WAITING, json!({ "waiting": turn }))
            }
            End::Idle => (DONE, json!({})),
        };
        if json {
            result["session"] = talk.id().into();
            print_json(&result);
        }
        return Ok(code);
    }
}

pub fn code_of(turn: &Turn) -> u8 {
    match turn.state {
        TurnState::Complete => DONE,
        TurnState::Cancelled => STOPPED,
        TurnState::Error => FAILED,
    }
}

/// What the model has said after its last call.
fn last_words(turn: &Turn) -> String {
    let parts = turn.response_parts.iter().rev();
    let parts = parts.take_while(|part| !matches!(part, ResponsePart::ToolCall(_)));
    let mut texts: Vec<&str> = parts
        .filter_map(|part| match part {
            ResponsePart::Markdown(text) => Some(text.content.as_str()),
            _ => None,
        })
        .collect();
    texts.reverse();
    texts.join("\n\n")
}

/// The person in front of the terminal.
#[derive(Default)]
struct User {
    /// The next line, and which call it's about.
    line: Option<(String, JoinHandle<io::Result<String>>)>,
}

impl User {
    /// Asks until somebody has answered, here or in another client. Returns false if the user
    /// can't answer.
    async fn decide(&mut self, link: &mut Link, talk: &Talk, question: &Question) -> Result<bool> {
        loop {
            let (call, line) = self.line.get_or_insert_with(|| {
                anstream::eprint!("  Allow it? y, or n and why: ");
                let _ = io::stderr().flush();
                let read = || {
                    let mut line = String::new();
                    io::stdin().read_line(&mut line).map(|_| line)
                };
                (question.call.clone(), spawn_blocking(read))
            });
            tokio::select! {
                line = line => {
                    // Whoever wrote this may not have seen that it's about something else now.
                    let is_about_this = *call == question.call;
                    self.line = None;
                    let Ok(Ok(line)) = line else { return Ok(false) };
                    if line.is_empty() {
                        return Ok(false);
                    }
                    let Some(answer) = read_answer(&line).filter(|_| is_about_this) else {
                        continue;
                    };
                    if work::answer(link, talk, question, &answer).await? {
                        return Ok(true);
                    }
                }
                event = link.next() => drop(event?),
            }
            if !work::is_open(link, talk, question) {
                eprintln!("\nSomebody else has answered.");
                return Ok(true);
            }
        }
    }
}

/// `None` if it's neither a yes nor a no.
pub fn read_answer(text: &str) -> Option<Answer> {
    let text = text.trim();
    let (word, rest) = text
        .split_once(|c: char| c.is_whitespace() || c == ',')
        .unwrap_or((text, ""));
    let rest = rest.trim_start_matches([',', ' ']).trim();
    match word.to_lowercase().as_str() {
        "y" | "yes" if rest.is_empty() => Some(Ok(())),
        "n" | "no" => Some(Err(Some(rest.to_owned()).filter(|rest| !rest.is_empty()))),
        _ => None,
    }
}

async fn decide(link: &mut Link, session: &str, answer: Answer, json: bool) -> Result<()> {
    let talk = open(link, session).await?;
    let question = question(link.chat(&talk)?);
    let question = question.ok_or("The agent doesn't ask anything at the moment.")?;
    if !work::answer(link, &talk, &question, &answer).await? {
        return Err("Somebody else has already answered.".into());
    }
    let approved = answer.is_ok();
    if json {
        print_json(&json!({ "session": talk.id(), "call": question.call, "approved": approved }));
    } else {
        let did = if approved { "Approved" } else { "Refused" };
        line(&format!("{did}: {}", question.title));
    }
    Ok(())
}
fn show(link: &Link, talk: &Talk, most: usize, json: bool) -> Result<()> {
    let chat = link.chat(talk)?;
    let turns = &chat.turns[chat.turns.len().saturating_sub(most)..];
    if json {
        let state = json!({
            "session": talk.id(),
            "title": link.session(talk)?.title,
            "turns": turns,
            "activeTurn": chat.active_turn,
            "waiting": work::waiting(chat),
        });
        print_json(&state);
        return Ok(());
    }
    let mut page = Page;
    turns.iter().for_each(|turn| show_turn(turn, &mut page));
    if chat.active_turn.is_some() {
        Progress::default().follow(chat, &mut page);
        page.say("\n");
        page.note("The agent is still working.");
    }
    let waiting = work::describe_waiting(chat);
    if !waiting.is_empty() {
        page.note("Waiting:");
        waiting.iter().for_each(|it| page.note(it));
    }
    Ok(())
}

async fn trust(link: &mut Link, folder: Option<PathBuf>, trusted: bool) -> Result<()> {
    let folder = folder.unwrap_or_else(|| PathBuf::from("."));
    let folder = work::trust(link, Path::new(&folder), trusted).await?;
    let now = if trusted {
        "Trusted"
    } else {
        "Not trusted any more"
    };
    line(&format!("{now}: {folder}"));
    Ok(())
}

async fn sign_in(link: &mut Link, plain_text: bool) -> Result<()> {
    if work::sign_in(link, &mut Page, plain_text.then_some(true)).await? {
        return Ok(());
    }
    if !has_user() {
        link.ask_host(extension::SIGN_OUT).await?;
        return Err(format!("{NO_KEYRING} `--plain-text` allows that."));
    }
    eprint!("{NO_KEYRING} Is that fine? ");
    let mut answer = String::new();
    let read = io::stdin().read_line(&mut answer);
    read.map_err(|error| format!("Can't read your answer: {error}."))?;
    let is_fine = read_answer(&answer).is_some_and(|answer| answer.is_ok());
    work::sign_in(link, &mut Page, Some(is_fine))
        .await
        .map(drop)
}

async fn status(link: &mut Link, json: bool) -> Result<()> {
    use ahp_types::state::SessionStatus as Status;
    let list = link.list().await?;
    let count = |bits: Status| {
        list.iter()
            .filter(|it| Status(it.status).contains(bits))
            .count()
    };
    let (asking, working) = (count(Status::InputNeeded), count(Status::InProgress));
    let host = link.host();
    if json {
        print_json(&json!({
            "host": host,
            "sessions": { "all": list.len(), "working": working, "asking": asking },
        }));
        return Ok(());
    }
    line(&format!(
        "The host is running, version {}, process {}.",
        host.identity.version, host.identity.process
    ));
    line(&work::describe_sign_in(&host.sign_in));
    line(&format!(
        "{} sessions. {working} are working, and {asking} of those ask for your approval.",
        list.len()
    ));
    match host.trusted_folders[..] {
        [] => line("No trusted folders."),
        _ => line(&format!("Trusted: {}", host.trusted_folders.join(", "))),
    }
    Ok(())
}

fn print_json(value: &impl Serialize) {
    line(&serde_json::to_string_pretty(value).unwrap_or_default());
}

fn line(text: &str) {
    print(&format!("{text}\n"));
}

/// If nobody reads the output any more, for example because of `| head`, that's fine.
fn print(text: &str) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_can_have_a_reason() {
        assert_eq!(read_answer(" Yes\n"), Some(Ok(())));
        assert_eq!(read_answer("y"), Some(Ok(())));
        assert_eq!(read_answer("n"), Some(Err(None)));
        let why = Some("use npm instead".to_owned());
        assert_eq!(read_answer("no, use npm instead"), Some(Err(why.clone())));
        assert_eq!(read_answer("n use npm instead"), Some(Err(why)));
        // It isn't clear whether that's a yes, so better ask again.
        for unclear in ["yes, but not now", "nothing", "", "maybe"] {
            assert_eq!(read_answer(unclear), None, "{unclear}");
        }
    }
}
