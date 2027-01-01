//! What goes on in the background of a session: servers, and jobs that take long. The agent has started
//! them, and they stay when its turn is over. This is what the user sees of them, in words.

use ahp_types::state::{ChatState, TurnState};
use jiff::Timestamp;
use sepulkit_link::extension::{BackgroundEnd, BackgroundKind, InBackground};

/// Everything that's above the prompt about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strip {
    /// Comes first, if there's something to say about all of them.
    pub head: Option<Head>,
    /// In the order in which they were started.
    pub commands: Vec<Command>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub text: String,
    /// They only take one line if the user doesn't want to see each of them.
    pub can_fold: bool,
    pub can_stop_all: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub id: String,
    /// Its first line.
    pub line: String,
    /// What it's for, or how it has ended.
    pub about: String,
    pub since: Option<Timestamp>,
    pub is_running: bool,
}

/// `None` if there's nothing. `hidden` are those that have ended and that the user doesn't want to see
/// any more. A stop only ends the turn, so whoever has just done that has to see what still runs.
pub fn strip(all: &[InBackground], hidden: &[String], was_stopped: bool) -> Option<Strip> {
    let is_shown = |it: &&InBackground| it.ended.is_none() || !hidden.contains(&it.id);
    let commands: Vec<Command> = all.iter().filter(is_shown).map(Command::new).collect();
    let running = commands.iter().filter(|it| it.is_running).count();
    let head = match (running, commands.len()) {
        (_, 0) => return None,
        (1.., _) if was_stopped => Some(Head {
            text: "The agent has stopped, but this goes on:".into(),
            can_fold: false,
            can_stop_all: running > 1,
        }),
        (_, 1) => None,
        (_, count) => Some(Head {
            text: format!("{count} in the background"),
            can_fold: true,
            can_stop_all: running > 1,
        }),
    };
    Some(Strip { head, commands })
}

/// Whether the last thing that has happened in a chat is that somebody has stopped the agent.
pub fn was_stopped(chat: &ChatState) -> bool {
    let last = chat.turns.last();
    chat.active_turn.is_none() && last.is_some_and(|turn| turn.state == TurnState::Cancelled)
}

impl Command {
    fn new(it: &InBackground) -> Self {
        let about = match (it.ended, it.kind, &it.extension) {
            (Some(how), ..) => ended(how),
            (None, _, Some(extension)) => format!("for the extension {extension}"),
            (None, BackgroundKind::Server, None) => "server".into(),
            (None, BackgroundKind::Task, None) if it.awaited => "the agent waits for it".into(),
            (None, BackgroundKind::Task, None) => String::new(),
        };
        Self {
            id: it.id.clone(),
            line: it.command.clone(),
            about,
            since: it.started_at.parse().ok(),
            is_running: it.ended.is_none(),
        }
    }
}

fn ended(how: BackgroundEnd) -> String {
    match how {
        BackgroundEnd::Exited { code: Some(code) } => format!("has ended with exit code {code}"),
        BackgroundEnd::Exited { code: None } => "has ended".into(),
        BackgroundEnd::TimedOut => "has reached its limit and was stopped".into(),
        BackgroundEnd::Forgotten => "had nothing to do for a day and was stopped".into(),
        BackgroundEnd::WithHost => "has ended together with Sepulkit".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(id: &str, kind: BackgroundKind, ended: Option<BackgroundEnd>) -> InBackground {
        InBackground {
            id: id.into(),
            kind,
            command: format!("run {id}"),
            started_at: "2026-06-10T12:00:00Z".into(),
            turn: None,
            file: None,
            awaited: kind == BackgroundKind::Task,
            silent: false,
            ended,
            extension: None,
        }
    }

    /// The head, and for each command what's behind it.
    fn show(all: &[InBackground], hidden: &[String], was_stopped: bool) -> Vec<String> {
        let Some(strip) = strip(all, hidden, was_stopped) else {
            return Vec::new();
        };
        let head = strip.head.map(|head| {
            let stop = if head.can_stop_all { " [Stop all]" } else { "" };
            format!("{}{stop}", head.text)
        });
        let commands = strip.commands.into_iter();
        let commands = commands.map(|it| format!("{} {}", it.line, it.about).trim().to_owned());
        head.into_iter().chain(commands).collect()
    }

    #[test]
    fn the_user_sees_what_goes_on() {
        let server = command("a", BackgroundKind::Server, None);
        let task = command("b", BackgroundKind::Task, None);
        assert_eq!(show(&[], &[], true), [""; 0]);
        let one = std::slice::from_ref(&server);
        assert_eq!(show(one, &[], false), ["run a server"]);
        let of_extension = InBackground {
            extension: Some("browser".into()),
            ..server.clone()
        };
        let shown = show(&[of_extension], &[], false);
        assert_eq!(shown, ["run a for the extension browser"]);
        let both = [server.clone(), task.clone()];
        assert_eq!(
            show(&both, &[], false),
            [
                "2 in the background [Stop all]",
                "run a server",
                "run b the agent waits for it"
            ]
        );
        // Then it doesn't wait for anything any more.
        let task = InBackground {
            awaited: false,
            ..task
        };
        let stopped = "The agent has stopped, but this goes on:";
        assert_eq!(show(one, &[], true), [stopped, "run a server"]);
        assert_eq!(
            show(&[server, task], &[], true),
            [
                "The agent has stopped, but this goes on: [Stop all]",
                "run a server",
                "run b"
            ]
        );
    }

    #[test]
    fn the_user_sees_how_it_has_ended_until_they_know_it() {
        let end = BackgroundEnd::Exited { code: Some(1) };
        let all = [
            command("a", BackgroundKind::Server, Some(end)),
            command("b", BackgroundKind::Server, None),
        ];
        assert_eq!(
            show(&all, &[], false),
            [
                "2 in the background",
                "run a has ended with exit code 1",
                "run b server"
            ]
        );
        // Nothing hides what's running.
        let hidden = ["a".to_owned(), "b".to_owned()];
        assert_eq!(show(&all, &hidden, false), ["run b server"]);
        assert_eq!(
            show(&all[..1], &[], true),
            ["run a has ended with exit code 1"]
        );
        assert_eq!(show(&all[..1], &hidden, true), [""; 0]);
    }
}
