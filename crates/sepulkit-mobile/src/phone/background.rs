//! What goes on in the background of a session. The user can look at what a command prints, and stop
//! it.

use std::time::{Duration, Instant};

use ahp_types::state::ChatState;
use sepulkit_desktop::{
    background::{self, Strip},
    host,
    key::SessionKey,
};
use sepulkit_link::{
    client::Failure,
    extension::{InBackground, SessionExtra},
};
use sepulkit_transcript::safe;
use tokio::time::sleep;

use super::Core;
use crate::{
    message::{self, Show},
    talk::{Output, Talk},
};

/// How often to look for something new while the user looks at an output.
const READ_AGAIN: Duration = Duration::from_secs(2);

/// After this, the user can try once more to stop something.
const LONGEST_STOP: Duration = Duration::from_secs(20);

pub(super) fn show(
    extra: &SessionExtra,
    chat: Option<&ChatState>,
    talk: &Talk,
) -> Option<message::Strip> {
    let was_stopped = chat.is_some_and(background::was_stopped);
    let Strip { head, commands } = background::strip(&extra.background, &talk.hidden, was_stopped)?;
    let commands = commands.into_iter().map(|command| {
        let output = talk.output.as_ref();
        let output = output.filter(|output| output.of == command.id);
        message::Command {
            output: output.map(|output| match &output.text {
                None => "Loading…".into(),
                Some(text) => text.clone(),
            }),
            is_stopping: command.is_running && talk.stopped.contains(&command.id),
            id: command.id,
            line: command.line,
            about: command.about,
            since: command.since.map(|since| since.as_millisecond()),
            is_running: command.is_running,
        }
    });
    Some(message::Strip {
        can_fold: head.as_ref().is_some_and(|head| head.can_fold),
        can_stop_all: head.as_ref().is_some_and(|head| head.can_stop_all),
        head: head.map(|head| head.text),
        commands: commands.collect(),
    })
}

/// For the user.
fn in_words(text: Result<String, Failure>) -> String {
    match text {
        Ok(text) if text.trim().is_empty() => "It hasn't printed anything.".into(),
        Ok(text) => safe::output(text.trim_end()).into_owned(),
        Err(problem) => problem.to_string(),
    }
}

impl Core {
    fn background_of(&self, session: &SessionKey) -> Vec<InBackground> {
        let host = self.host(&session.host);
        let state = host.and_then(|host| host.session(&session.session));
        state.map(host::extra).unwrap_or_default().background
    }

    /// Stops one of them, or all.
    pub(super) fn stop_background(&mut self, session: &SessionKey, only: Option<String>) {
        let mut running = self.background_of(session);
        running.retain(|it| it.ended.is_none() && only.as_ref().is_none_or(|id| *id == it.id));
        let Some(host) = self.host(&session.host).filter(|_| !running.is_empty()) else {
            return;
        };
        if let Some(text) = host.refusal(Instant::now()) {
            return self.tell(Show::Problem { text });
        }
        let link = host.link.clone();
        let Some(talk) = self.talk(session) else {
            return;
        };
        talk.stopped.extend(running.into_iter().map(|it| it.id));
        talk.about.note();
        let (chat, session) = (talk.chat.clone(), session.clone());
        let stop = async move {
            let done = link.stop_background(&chat, only).await;
            if done.is_ok() {
                sleep(LONGEST_STOP).await;
            }
            done
        };
        self.spawn(stop, move |core, done| {
            // They know why there's no connection any more, see `clear_out`.
            if let Err(problem) = done
                && !matches!(problem, Failure::Closed)
            {
                let text = problem.to_string();
                core.tell(Show::Problem { text });
            }
            if let Some(talk) = core.talk(&session) {
                talk.stopped.clear();
                talk.about.note();
            }
        });
    }

    /// The user looks at what this one prints, or at none of them any more.
    pub(super) fn show_output(&mut self, session: &SessionKey, command: Option<String>) {
        if let Some(talk) = self.talk(session) {
            talk.output = command.map(|of| Output {
                of,
                opened: Instant::now(),
                text: None,
            });
            talk.about.note();
            self.read_output(session);
        }
    }

    /// Goes on with that as long as the user looks at it.
    fn read_output(&mut self, session: &SessionKey) {
        let all = self.background_of(session);
        let link = self.host(&session.host).map(|host| host.link.clone());
        let (Some(link), Some(talk)) = (link, self.talk(session)) else {
            return;
        };
        let Some(output) = &talk.output else { return };
        let command = all.iter().find(|it| it.id == output.of);
        let Some(command) = command.filter(|_| talk.is_open) else {
            // Either the agent knows how it has ended by now, or the user has left the conversation.
            talk.output = None;
            return;
        };
        let is_last = command.ended.is_some();
        let (chat, of, opened) = (talk.chat.clone(), output.of.clone(), output.opened);
        let session = session.clone();
        let read = async move { link.read_background(&chat, &of).await };
        self.spawn(read, move |core, text| {
            let Some(talk) = core.talk(&session) else {
                return;
            };
            let output = talk.output.as_mut().filter(|it| it.opened == opened);
            let Some(output) = output else { return };
            output.text = Some(in_words(text));
            talk.about.note();
            if !is_last {
                core.read_later(session, opened);
            }
        });
    }

    fn read_later(&self, session: SessionKey, opened: Instant) {
        self.spawn(sleep(READ_AGAIN), move |core, ()| {
            let output = core.talk(&session).and_then(|talk| talk.output.as_ref());
            if output.is_none_or(|output| output.opened != opened) {
                return;
            }
            match core.is_visible {
                true => core.read_output(&session),
                false => core.read_later(session, opened),
            }
        });
    }
}
