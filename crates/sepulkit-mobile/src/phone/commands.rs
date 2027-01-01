//! Commands of extensions, which the user writes into the prompt, such as `/todo.add Buy milk`.

use std::time::Instant;

use sepulkit_core::id::PromptId;
use sepulkit_desktop::key::SessionKey;
use sepulkit_link::{
    client::Failure,
    extensions::{CommandDone, Confirmation, RUN_COMMAND, RunCommand, confirmation, quoted},
};
use sepulkit_transcript::safe;
use uuid::Uuid;

use super::Core;
use crate::message::Show;

#[derive(Clone)]
pub(super) struct Command {
    pub id: PromptId,
    pub session: SessionKey,
    extension: String,
    name: String,
    text: String,
    /// All that the user has written.
    written: String,
}

/// A command that needs a yes first.
pub(super) struct Unsure {
    pub command: Command,
    confirmation: Confirmation,
}

impl Core {
    /// Whether the user wants something from an extension, and not from the agent.
    pub(super) fn read_command(&self, session: &SessionKey, written: &str) -> Option<Command> {
        let desk = self.desks.iter().find(|desk| desk.session == *session);
        // The host doesn't know a new session yet, and an extension can't do anything with pictures or files.
        if desk.is_some_and(|desk| desk.start.is_some() || desk.has_attached()) {
            return None;
        }
        let start = written.trim().strip_prefix('/')?;
        let (name, text) = start.split_once(char::is_whitespace).unwrap_or((start, ""));
        let mut known = self.offers.get(&session.host)?.commands.iter();
        known.find(|command| command.name == name)?;
        let (extension, name) = name.split_once('.')?;
        Some(Command {
            id: PromptId::new(),
            session: session.clone(),
            extension: extension.to_owned(),
            name: name.to_owned(),
            text: text.trim().to_owned(),
            written: written.to_owned(),
        })
    }

    pub(super) fn run_command(&mut self, command: Command, confirmed: Option<Confirmation>) {
        let Some(host) = self.host(&command.session.host) else {
            let text = "This device isn't paired any more.".into();
            return self.tell(Show::Problem { text });
        };
        if let Some(text) = host.refusal(Instant::now()) {
            return self.give_back(&command, text);
        }
        let link = host.link.clone();
        let request = RunCommand {
            id: Uuid::new_v4(),
            channel: command.session.session.clone(),
            extension: command.extension.clone(),
            command: command.name.clone(),
            text: command.text.clone(),
            confirmed,
        };
        // Unlike a prompt, it doesn't wait for a connection. By then, nobody would expect it any more.
        let work = async move {
            let done = link.request_now(RUN_COMMAND, &request).await;
            // Whatever has changed because of it comes first.
            link.arrived().await;
            done
        };
        self.begin(work, |core, done| core.has_run(command, done));
    }

    fn has_run(&mut self, command: Command, done: Result<CommandDone, Failure>) {
        let problem = match done {
            Ok(CommandDone { text }) => {
                self.is_over(&command);
                let text = text.filter(|text| !text.trim().is_empty());
                if let Some(text) = text {
                    self.tell(Show::Said {
                        host: command.session.host,
                        extension: command.extension,
                        text: safe::text(&text).into_owned(),
                    });
                }
                return;
            }
            Err(problem) => problem,
        };
        let Some(confirmation) = confirmation(&problem) else {
            return self.give_back(&command, problem.to_string());
        };
        self.questions += 1;
        let number = self.questions;
        self.tell(Show::Asks {
            host: command.session.host.clone(),
            number,
            extension: command.extension.clone(),
            question: quoted(&safe::text(&confirmation.question)),
        });
        let unsure = Unsure {
            command,
            confirmation,
        };
        self.unsure.insert(number, unsure);
    }

    /// The user has said whether they're sure.
    pub(super) fn confirm(&mut self, number: u64, is_yes: bool) {
        let Some(unsure) = self.unsure.remove(&number) else {
            return;
        };
        match is_yes {
            true => self.run_command(unsure.command, Some(unsure.confirmation)),
            false => self.is_over(&unsure.command),
        }
    }

    /// Nobody needs its text any more.
    fn is_over(&mut self, command: &Command) {
        let mut desks = self.desks.iter_mut();
        if let Some(desk) = desks.find(|desk| desk.session == command.session) {
            desk.is_over(command.id);
            self.draft_changed(&command.session);
        }
    }

    /// Nothing has come of it, so the user has their text again.
    fn give_back(&mut self, command: &Command, problem: String) {
        if self.host(&command.session.host).is_none() {
            // They have forgotten the device in the meantime.
            return;
        }
        let desk = self.desk(&command.session);
        desk.is_over(command.id);
        desk.put_back(&command.written.as_str().into());
        self.draft_changed(&command.session);
        self.tell(Show::Returned {
            session: command.session.clone(),
            text: command.written.clone(),
        });
        self.tell(Show::Problem {
            text: safe::text(&problem).into_owned(),
        });
    }
}
