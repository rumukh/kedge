//! Talking to an agent.
//!
//! What the agent does appears above the line that the user is writing. Everything also works
//! without a terminal: then each line of the standard input counts as one that was typed.

use std::{
    collections::{HashMap, HashSet},
    future::pending,
    io::{self, IsTerminal},
    path::Path,
    thread,
    time::{Duration, Instant},
};

use ahp_types::state::{ChatState, SessionStatus, Turn, TurnState};
use clap::ValueEnum;
use rustyline::{ColorMode, Config, Editor, error::ReadlineError, history::DefaultHistory};
use sepulkit_link::{
    changes::Summary,
    client::Event,
    devices::Rights,
    extension::InBackground,
    extensions::{Confirmation, Event as InPanel, ExtensionChange, ExtensionsState},
    place::Place,
    versions::Decision,
};
use tokio::{
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot, watch,
    },
    task::JoinHandle,
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{
    allow_all,
    args::{Allow, How, PanelAction},
    automations, calls, changes, choices, editor, extensions,
    families::{self, Chosen},
    images,
    link::{IMPORTING, LOOKING, Link, NOT_ALL, Result, Sessions, Talk},
    once::{
        self, DONE, INTERRUPTED, NEEDS_APPROVAL, NO_KEYRING, TOO_SOON, describe_answer, read_answer,
    },
    running,
    screen::{self, Above, Console},
    terminal::{self, CtrlC},
    transcript::{self, Progress, Screen, question, show_turn},
    versions,
    work::{self, End, Prompt},
};

const HELP: &str = "\
Write a prompt and press Enter. If the agent is working, it starts nothing else before it has read it.

  /queue TEXT     send a prompt for when the agent is done
  y, n WHY        answer when the agent asks for your approval
  /question       show everything about the call that it asks for
  /stop           stop the agent
  /running        list what goes on in the background. /running stop ID stops it, or all of it
  /resume         go on after a failure
  /waiting        list the waiting prompts
  /start N        start one of them now
  /remove N       take one of them back
  /model [NAME]   show the models, or choose one: name, name:high or name:high:long
  /output [ID]    show everything that the last call has returned, or another one
  /changes [all]  show what the agent has changed since your last prompt, and what was checked after
                  that. /changes diff also shows what's different
  /image [ID]     save an image as a file in the current folder, or the last one
  /more           show older turns
  /sessions       list the latest sessions
  /open SESSION   switch to another session
  /new [FOLDER]   start a new session
  /chat           start one that isn't about a project
  /rename TITLE   give this session another title
  /delete         delete this session
  /move FOLDER    let the agent work in another folder from now on
  /agents         list the sub-agents of an imported session
  /agent N        show what one of them did
  /extensions [NAME]   list the extensions, or show all about one
  /panel NAME [DO]     show a panel. DO is click ID, key KEY, set ID TEXT and so on
  /NAME.COMMAND [TEXT] run a command of an extension
  /back NAME [VERSION] go back to an older version of an extension
  /trust, /untrust     let the agent work in this folder without asking, or not
  /allow-all [off]     nothing asks you any more in this session, or it does again
  /sign-in, /sign-out  your GitHub Copilot account
  /settings [NAME on]  what Sepulkit does by itself and what that costs. on and off change it
  /version        show which version of Sepulkit runs. If a new one waits for commands, you can say
                  /version wait, /version interrupt or /version cancel
  /wait           wait until the agent is done, for scripts
  /quit           leave. The agent goes on without you.

If a line ends with \\, the next one belongs to it, too. Pasted text can have several lines, and
nothing is sent before you press Enter.
Ctrl+C stops the agent, or leaves if it isn't working.";

/// How many of the latest turns are shown when a session is opened.
const FIRST_TURNS: u32 = 3;

/// How many sessions `/sessions` shows. If there are more, the latest ones would be out of sight.
const LATEST_SESSIONS: usize = 20;

/// A second Ctrl+C within this time means it.
const REALLY: Duration = Duration::from_secs(3);

/// Whatever takes longer than this ends with Ctrl+C.
const MOMENT: Duration = Duration::from_millis(500);

/// Whoever has pressed a key within this time still looks at the screen.
const STILL_THERE: Duration = Duration::from_secs(60);

enum Line {
    Text(String),
    Interrupt,
    End,
    /// There's something, but it can't be read.
    Broken(io::Error),
}

/// Reads lines on a thread of its own. It only goes on when the last line was dealt with, so that
/// the terminal is in order when the program ends.
struct Input {
    /// Each with the time when it was complete.
    lines: UnboundedReceiver<(Line, Instant)>,
    next: std::sync::mpsc::Sender<()>,
    /// Each Ctrl+C while the user isn't writing a line. Otherwise, it's a key like all others.
    interrupts: UnboundedReceiver<()>,
    /// When the user has pressed the last key. At first, that's when they have started this.
    last_key: watch::Receiver<Instant>,
}

struct Chatting {
    link: Link,
    talk: Talk,
    /// A chat that was created from here, as long as nobody has left it.
    new_chat: Option<Talk>,
    progress: Progress,
    console: Console,
    is_terminal: bool,
    interrupted: Option<Instant>,
    /// The call that the agent has asked for last, and since when it's on the screen.
    asked: Option<(String, Instant)>,
    /// What a new user is asked about the host.
    asking: choices::Asking,
    /// The oldest turn on the screen.
    oldest: Option<String>,
    /// What [`Link::missing`] has said last.
    missing: Option<Option<String>>,
    /// What other sessions were doing.
    others: HashMap<String, u32>,
    /// The extensions that the user has heard of.
    extensions: ExtensionsState,
    /// The same for versions of Sepulkit.
    versions: versions::Heard,
    /// What went on in the background a moment ago.
    background: Vec<InBackground>,
    /// The last turn that was stopped, if the user has heard what still goes on.
    stopped: Option<String>,
    /// What the host still finds out about a turn that has ended.
    late: Option<JoinHandle<Option<Summary>>>,
    seen: Seen,
    /// What the user has to say yes to first.
    unsure: Option<(Unsure, Confirmation)>,
    /// Something didn't work. For scripts.
    has_failed: bool,
    /// Somebody has deleted the session.
    is_gone: bool,
}

/// Which turn the user has seen last.
#[derive(Default)]
struct Seen {
    turn: Option<String>,
    /// Until the host knows it.
    told: Option<JoinHandle<()>>,
}

/// Whether the end of a turn is news for the user.
#[derive(Debug, PartialEq, Eq)]
enum News {
    Yes,
    /// They have seen it just now, and nobody else knows that yet.
    Seen,
    No,
}

impl Seen {
    /// Each turn only counts once. Afterwards, the user may want the session to look new again.
    fn look(&mut self, turn: &str, is_read: bool, is_there: bool) -> News {
        if self.turn.as_deref() == Some(turn) {
            return News::No;
        }
        if !is_read && !is_there {
            return News::Yes;
        }
        self.turn = Some(turn.to_owned());
        if is_read { News::No } else { News::Seen }
    }
}

/// Something in an extension that the user has to say yes to first.
enum Unsure {
    Panel { panel: String, event: InPanel },
    Command { name: String, text: String },
}

enum Flow {
    GoOn,
    Quit,
}

/// Opens the session that the user has used last in this folder, or creates one. On another device,
/// there's no such folder, so it's the last one of all.
pub async fn latest(link: &mut Link) -> Result<Talk> {
    if link.there().is_some() {
        return work::find_session(link, "last").await;
    }
    let here = work::folder(link, None).await?;
    let sessions = link.list().await?;
    let mut list = sessions.items;
    list.retain(|it| {
        let folder = it.working_directories.iter().flatten().next();
        folder == Some(&here) && !work::is_archived(it)
    });
    if let Some(session) = list.iter().find(|it| work::was_used_here(it)) {
        return Ok(Talk::new(&session.resource));
    }
    let of_copilot = match (sessions.is_looking, list.len()) {
        (true, _) => Some(LOOKING.to_owned()),
        (false, 0) => None,
        (false, count) => Some(format!("Copilot has {count} in this folder.")),
    };
    if let Some(of_copilot) = of_copilot {
        screen::note(&format!(
            "This is a new session. {of_copilot} /sessions lists them, and /open goes on with one."
        ));
    }
    work::create(link, Some(&here), None).await
}

/// One that isn't about a project.
pub async fn new_chat(link: &mut Link, how: &How) -> Result<Talk> {
    if how.allow_all {
        allow_all::check(link)?;
    }
    let talk = work::create(link, None, how.id.as_deref()).await?;
    if how.allow_all {
        allow_all::change(link, &talk.session, Some(true)).await?;
    }
    if let Some(model) = &how.model {
        work::use_model(link, Some(&talk), model).await?;
    }
    Ok(talk)
}

pub fn has_terminal() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// `is_new_chat` if the session was just created for this, and isn't about a project.
pub async fn run(mut link: Link, talk: Talk, is_new_chat: bool) -> Result<u8> {
    let is_terminal = has_terminal();
    link.is_patient = is_terminal;
    let ask = match link.there() {
        Some(name) => format!("{name}> "),
        None => "> ".into(),
    };
    let (mut input, above) = match is_terminal {
        true => read_terminal(ask).await?,
        false => (read_pipe(), None),
    };
    let mut chatting = Chatting {
        versions: versions::Heard::now(link.host()),
        link,
        talk: talk.clone(),
        new_chat: is_new_chat.then(|| talk.clone()),
        progress: Progress::default(),
        console: Console::new(above),
        is_terminal,
        interrupted: None,
        asked: None,
        asking: choices::Asking::default(),
        oldest: None,
        missing: None,
        others: HashMap::new(),
        extensions: ExtensionsState::default(),
        background: Vec::new(),
        stopped: None,
        late: None,
        seen: Seen::default(),
        unsure: None,
        has_failed: false,
        is_gone: false,
    };
    let opening = async {
        chatting.open(talk).await?;
        let all = extensions::follow(&mut chatting.link).await?;
        chatting.extensions = all.clone();
        Ok(())
    };
    if crate::or_ctrl_c(opening).await?.is_none() {
        return Ok(INTERRUPTED);
    }
    if is_terminal {
        chatting.console.note("/help shows what you can do.");
        chatting.ask_new_user();
    }
    let _ = input.next.send(());
    loop {
        chatting.show_news();
        chatting.ask_new_user();
        let last_key = *input.last_key.borrow_and_update();
        let is_news = chatting.look_at_end(last_key);
        let flow = tokio::select! {
            line = input.lines.recv() => {
                let (line, at) = line.unwrap_or((Line::End, Instant::now()));
                let flow = match line {
                    Line::Text(text) => {
                        let done = tokio::select! {
                            biased;
                            done = chatting.obey(&text, at) => Some(done),
                            () = takes_too_long(&mut input.interrupts) => None,
                        };
                        match done {
                            Some(Ok(flow)) => flow,
                            Some(Err(problem)) => {
                                chatting.has_failed = true;
                                chatting.console.note(&format!("! {problem}"));
                                Flow::GoOn
                            }
                            None => chatting.interrupt(&mut input.interrupts).await,
                        }
                    }
                    Line::Interrupt => chatting.interrupt(&mut input.interrupts).await,
                    Line::End if is_terminal => Flow::Quit,
                    // Whoever has written these lines wants to see what comes of them.
                    Line::End => return chatting.wait().await,
                    Line::Broken(error) => {
                        return Err(format!("Can't read the next line: {error}."));
                    }
                };
                if matches!(flow, Flow::GoOn) {
                    chatting.show_news();
                    let _ = input.next.send(());
                }
                flow
            }
            Some(()) = input.interrupts.recv() => {
                chatting.interrupt(&mut input.interrupts).await
            }
            // The user is back.
            Ok(()) = input.last_key.changed(), if is_news => Flow::GoOn,
            Some(found) = arrives(&mut chatting.late) => {
                if !found.is_empty {
                    chatting.progress.add(&found.text(), &mut chatting.console);
                }
                Flow::GoOn
            }
            event = chatting.link.next() => {
                if let Some(event) = event? {
                    chatting.notice(&event);
                }
                Flow::GoOn
            }
        };
        if matches!(flow, Flow::Quit) {
            // Maybe the first key after the end of the turn was the one to leave.
            chatting.look_at_end(*input.last_key.borrow());
            if let Some(told) = chatting.seen.told.take() {
                let _ = timeout(MOMENT, told).await;
            }
            chatting.leave_new_chat().await;
            return Ok(DONE);
        }
    }
}

/// Waits for what somebody is still finding out. `None` if they can't. Without anybody, this never returns.
async fn arrives<T>(late: &mut Option<JoinHandle<Option<T>>>) -> Option<T> {
    let Some(task) = late else {
        return pending().await;
    };
    let found = task.await.ok().flatten();
    *late = None;
    found
}

/// Returns when something still isn't done after a moment, and the user presses Ctrl+C.
async fn takes_too_long(interrupts: &mut UnboundedReceiver<()>) {
    sleep(MOMENT).await;
    if interrupts.recv().await.is_none() {
        pending().await
    }
}

impl Chatting {
    async fn open(&mut self, talk: Talk) -> Result<()> {
        self.link.open(&talk, FIRST_TURNS).await?;
        if !self.is_terminal {
            self.link.wait_for_import(&talk).await?;
        }
        self.is_gone = false;
        if talk != self.talk {
            self.leave_new_chat().await;
            let old = std::mem::replace(&mut self.talk, talk);
            self.link.close(&old);
        }
        let session = self.link.session(&self.talk)?;
        let folder = session.working_directories.iter().flatten().next();
        let folder = folder.map(|uri| match session.project {
            Some(_) => format!(" in {}", self.link.path(uri)),
            None => " (chat)".into(),
        });
        let device = self.link.there().map(|name| format!(" on {name}"));
        let model = work::current_model(&self.link, Some(&self.talk));
        let model = model.map(|it| format!(", with {}", it.id));
        let about: String = [folder, device, model].into_iter().flatten().collect();
        self.console.note(&format!("{}{about}", session.title));
        if self.link.welcome().rights == Rights::ViewOnly {
            self.console.note("You can only watch.");
        }

        if let Some(import) = work::describe_import(&self.link, &self.talk) {
            self.console.note(&import);
        }
        self.describe_folder();
        self.missing = self.link.missing(&self.talk)?;

        let chat = self.link.chat(&self.talk)?;
        if chat.turns_next_cursor.is_some() {
            self.console.note("There's more. /more shows it.");
        }
        chat.turns
            .iter()
            .for_each(|turn| show_turn(turn, &mut self.console));
        self.oldest = first_turn(chat);
        self.stopped = stopped_turn(chat);
        self.progress = Progress::default();
        if chat.active_turn.is_none() {
            self.progress.skip(chat);
        }
        self.background = running::of(&self.link, &self.talk);
        self.describe_background();
        if self.missing == Some(None) {
            self.console.note(IMPORTING);
        }
        Ok(())
    }

    /// If it's still empty, nobody needs it in their list.
    async fn leave_new_chat(&mut self) {
        let is_empty = |chat: &ChatState| {
            let waiting = chat.queued_messages.as_ref();
            chat.turns.is_empty()
                && chat.active_turn.is_none()
                && chat.steering_message.is_none()
                && waiting.is_none_or(Vec::is_empty)
        };
        let Some(talk) = self.new_chat.take_if(|talk| *talk == self.talk) else {
            return;
        };
        if self.link.chat(&talk).is_ok_and(is_empty) {
            let _ = timeout(MOMENT, self.link.delete(&talk, &[])).await;
        }
    }

    /// What the user should know before the agent works in the folder of this session.
    fn describe_folder(&mut self) {
        let (link, talk) = (&self.link, &self.talk);
        let missing = work::describe_missing(link, talk, "/model", "/move");
        let hint = "/trust changes that.";
        let warning = work::describe_trust(link, talk).map(|it| format!("{it} {hint}"));
        let problems = work::describe_problems(link, talk);
        let allows_all = link.host().allows_all_in(&work::extra_of(link, talk));
        let allowed = allows_all
            .then(|| allow_all::describe(link, talk, |wish| format!("/allow-all {wish}")));
        let lines = missing
            .iter()
            .chain(&allowed)
            .chain(&warning)
            .chain(&problems);
        lines.for_each(|line| self.console.note(line));
    }

    fn describe_background(&mut self) {
        let rest = running::describe_rest(&self.background, "/running stop all");
        for line in rest.iter().flat_map(|rest| rest.lines()) {
            self.console.note(line);
        }
    }

    /// Says what the user has to know about the background: that something goes on there after they
    /// have stopped the agent, and that something has ended which should have stayed.
    fn show_background(&mut self) {
        let now = running::of(&self.link, &self.talk);
        if self.background != now {
            let news = running::news(&self.background, &now);
            self.background = now;
            news.iter().for_each(|line| self.note(line));
        }
        let stopped = self.link.chat(&self.talk).ok().and_then(stopped_turn);
        if stopped.is_some() && self.stopped != stopped {
            self.stopped = stopped;
            self.describe_background();
        }
    }

    /// The import of this session is over, or it has just begun once more.
    fn show_import(&mut self) {
        match &self.missing {
            Some(None) => self.console.note(IMPORTING),
            Some(Some(problem)) => self.console.note(problem),
            None => {
                self.console.note("All of it is here now.");
                if let Ok(chat) = self.link.chat(&self.talk) {
                    self.progress.complete(chat);
                }
                // Until now, nobody knew what it needs.
                self.describe_folder();
            }
        }
    }

    fn show_news(&mut self) {
        self.link.load_question(&self.talk);
        let Ok(missing) = self.link.missing(&self.talk) else {
            return;
        };
        if self.missing != missing {
            self.missing = missing;
            self.show_import();
        }
        let chat = self.link.chat(&self.talk).ok();
        // Until all of it is there, the chat still changes in places that are on the screen already.
        let Some(chat) = chat.filter(|_| self.missing.is_none()) else {
            return;
        };
        self.progress.follow(chat, &mut self.console);
        if let Some(looking) = self.progress.take_looking() {
            let looks = changes::look(self.link.client(), looking.list);
            self.late = Some(tokio::spawn(looks));
        }
        // The session was empty when it was opened.
        if self.oldest.is_none() {
            self.oldest = first_turn(chat);
        }
        let question = question(chat);
        let is_same = |(call, _): &(String, Instant)| {
            let question = question.as_ref();
            question.is_some_and(|question| question.call == *call)
        };
        if !self.asked.as_ref().is_some_and(is_same) {
            // It isn't on the screen before all of it is there.
            let shown = question.filter(|it| it.input != transcript::Input::Coming);
            self.asked = shown.map(|question| (question.call, Instant::now()));
        }
        self.show_background();
    }

    /// Whoever is new here says what Sepulkit may do by itself. Before their first prompt, there's time
    /// for that. A script never hears of it.
    fn ask_new_user(&mut self) {
        let link = &self.link;
        let is_user = self.is_terminal
            && link.welcome().rights == Rights::Full
            && work::only_for_users().is_ok();
        let is_working = |chat: &ChatState| chat.active_turn.is_some();
        let is_free = self.missing.is_none() && !link.chat(&self.talk).is_ok_and(is_working);
        let Some(choices) = link.host().choices.as_ref().filter(|_| is_user && is_free) else {
            return;
        };
        if let Some((what, lines)) = self.asking.next(choices, &work::on(link)) {
            choices::mark_asked(link, what);
            self.note_all(lines.iter().map(String::as_str));
        }
    }

    /// If the user has seen how the last turn has ended, their other devices don't have to say it.
    /// Returns whether it's still news, because nobody is there.
    fn look_at_end(&mut self, last_key: Instant) -> bool {
        let is_there = last_key.elapsed() < STILL_THERE;
        let is_user = self.is_terminal && self.link.welcome().rights == Rights::Full;
        let (session, chat) = (self.link.session(&self.talk), self.link.chat(&self.talk));
        let (true, Ok(session), Ok(chat)) = (is_user, session, chat) else {
            return false;
        };
        let is_over = chat.active_turn.is_none() && self.missing.is_none();
        let Some(turn) = chat.turns.last().filter(|_| is_over) else {
            return false;
        };
        let is_read = SessionStatus(session.status).contains(SessionStatus::IsRead);
        match self.seen.look(&turn.id, is_read, is_there) {
            News::No => false,
            News::Yes => true,
            News::Seen => {
                self.seen.told = Some(self.link.mark_read(&self.talk));
                false
            }
        }
    }

    /// Shows a line that isn't about the chat.
    fn note(&mut self, line: &str) {
        self.progress.other_output_was_shown();
        self.console.note(line);
    }

    fn notice(&mut self, event: &Event) {
        if let Some(text) = self.link.describe_connection(event) {
            self.note(&text);
        }
        for line in extensions::news(&self.extensions, event, &self.talk) {
            self.note(&line);
        }
        for line in self.versions.news(self.link.host()) {
            self.note(&line);
        }
        if let Some(all) = &self.link.mirror().extensions {
            self.extensions.clone_from(all);
        }
        match event {
            Event::Gone(it) | Event::SessionRemoved(it)
                if [&self.talk.chat, &self.talk.session].contains(&it) =>
            {
                if !self.is_gone {
                    self.is_gone = true;
                    self.note("This session was deleted. /open or /new shows another one.");
                }
            }
            Event::Unavailable { channel, problem } if *channel == self.talk.chat => {
                self.note(&format!("! {problem}"));
            }
            Event::SessionChanged { session, changes } if *session != self.talk.session => {
                let Some(status) = changes.status else { return };
                let before = self.others.insert(session.clone(), status).unwrap_or(0);
                let asks = |status| SessionStatus(status).contains(SessionStatus::InputNeeded);
                if asks(status) && !asks(before) {
                    let id = Talk::new(session).id().to_owned();
                    let id = work::short_id(&id);
                    self.note(&format!("Session {id} asks for your approval."));
                }
            }
            _ => {}
        }
    }

    async fn interrupt(&mut self, interrupts: &mut UnboundedReceiver<()>) -> Flow {
        let is_working = self
            .link
            .chat(&self.talk)
            .is_ok_and(|it| it.active_turn.is_some());
        if is_working {
            let stopped = tokio::select! {
                biased;
                stopped = work::stop(&mut self.link, &self.talk) => stopped,
                () = takes_too_long(interrupts) => {
                    self.note("The host doesn't answer, so the agent may go on.");
                    return Flow::Quit;
                }
            };
            if let Err(problem) = stopped {
                self.note(&format!("! {problem}"));
            }
            return Flow::GoOn;
        }
        let is_second = self.interrupted.is_some_and(|at| at.elapsed() < REALLY);
        self.interrupted = Some(Instant::now());
        if is_second {
            return Flow::Quit;
        }
        self.note("Press Ctrl+C again to leave.");
        Flow::GoOn
    }

    /// `at` is when the user was done with the line.
    async fn obey(&mut self, text: &str, at: Instant) -> Result<Flow> {
        let line = text.trim();
        if line.is_empty() {
            return Ok(Flow::GoOn);
        }
        // A yes only counts right after the question. Later, it could mean something else.
        let unsure = self.unsure.take();
        self.progress.other_output_was_shown();
        let (link, talk) = (&mut self.link, &self.talk);
        let Some(command) = line.strip_prefix('/') else {
            if let Some(question) = question(link.chat(talk)?) {
                let Some(answer) = read_answer(line) else {
                    let hint = "The agent waits for your answer: y, or n and why. \
                                /queue sends a prompt for later.";
                    return Err(hint.into());
                };
                let is_read = |(call, since): &(String, Instant)| {
                    *call == question.call && at.duration_since(*since) > TOO_SOON
                };
                if self.is_terminal && !self.asked.as_ref().is_some_and(is_read) {
                    let hint = "The agent has only just asked this, so your answer doesn't count. \
                                Please answer again.";
                    return Err(hint.into());
                }
                if !work::answer(link, talk, &question, &answer).await? {
                    return Err("Somebody else has already answered.".into());
                }
                self.console.note(&describe_answer(&question, &answer));
                return Ok(Flow::GoOn);
            }
            if let Some((what, is_on)) = self.asking.read(line, at)? {
                choices::change(link, what, is_on).await?;
                self.asking.go_on();
                self.console.note("Done. /settings changes it later.");
                return Ok(Flow::GoOn);
            }
            self.prompt(text, true).await?;
            return Ok(Flow::GoOn);
        };
        let (command, rest) = command
            .split_once(char::is_whitespace)
            .unwrap_or((command, ""));
        let rest = rest.trim();
        match command {
            "help" | "?" => self.note_all(HELP.lines()),
            "queue" if !rest.is_empty() => self.prompt(rest, false).await?,
            "question" => {
                let question = question(link.chat(talk)?);
                let question = question.ok_or("The agent doesn't ask anything at the moment.")?;
                let lines = question.describe_all();
                self.note_all(lines.iter().map(String::as_str));
            }
            "stop" => work::stop(link, talk).await?,
            "running" => {
                let all = running::list(link, Some(talk)).await?;
                let lines = match rest.split_once(char::is_whitespace) {
                    Some(("stop", name)) => {
                        running::stop(link, &all, name.trim(), Some(talk), None).await?
                    }
                    _ if !rest.is_empty() => {
                        return Err("Say what to stop: /running stop ID, or all.".into());
                    }
                    _ => {
                        let mut lines = running::describe(link, &all, false);
                        lines.extend(all.is_empty().then(|| running::NOTHING.into()));
                        lines.extend(running::build_servers(link, Some(talk), false).await?);
                        lines
                    }
                };
                self.note_all(lines.iter().map(String::as_str));
            }
            "version" | "versions" => {
                let decision = match rest {
                    "wait" => Decision::Wait,
                    "interrupt" => Decision::Interrupt,
                    "cancel" => Decision::CallOff,
                    _ => {
                        let running = link.host().running.as_ref();
                        let lines = versions::describe_running(running);
                        self.note_all(lines.iter().map(String::as_str));
                        return Ok(Flow::GoOn);
                    }
                };
                let done = versions::decide(link, decision).await?;
                self.console.note(&done);
            }
            "resume" => drop(work::resume(link, talk).await?),
            "waiting" | "queue" => {
                let waiting = work::describe_waiting(link.chat(talk)?);
                if waiting.is_empty() {
                    self.console.note("Nothing is waiting.");
                }
                self.note_all(waiting.iter().map(String::as_str));
            }
            "start" => drop(work::start_waiting(link, talk, rest).await?),
            "remove" => work::remove_waiting(link, talk, rest).await?,
            "model" | "models" => {
                work::wait_for_models(link, &mut self.console).await?;
                if !rest.is_empty() {
                    work::use_model(link, Some(talk), rest).await?;
                }
                let current = work::current_model(link, Some(talk));
                let models = work::describe_models(link, link.models(), current.as_ref());
                let is_shown = |it: &&String| rest.is_empty() || it.starts_with('*');
                self.note_all(models.iter().filter(is_shown).map(String::as_str));
            }
            "output" => {
                let name = Some(rest).filter(|name| !name.is_empty());
                let output = calls::output(link, talk, name).await?;
                self.console.say(&output.text);
                // The output may look like a question of its own.
                self.progress.ask_again();
                self.asked = None;
            }
            "changes" => {
                let is = |word: &str| rest.split_whitespace().any(|it| it == word);
                let mut list = changes::list(link, talk, is("all"), None).await?;
                if is("diff") {
                    changes::add_differences(link, &mut list).await?;
                }
                self.console.say(&list.to_text(is("diff")));
            }
            "image" => {
                let id = Some(rest).filter(|id| !id.is_empty());
                let image = images::find(link, talk, id).await?;
                let path = images::save(link, &image, None).await?;
                self.console.note(&format!("It's in {}.", path.display()));
            }
            "more" => {
                // If the host was restarted, the client has fewer turns than the screen. Then the
                // ones that are there already come first.
                let older = loop {
                    if !link.load_more(talk).await? {
                        return Err("There's nothing older.".into());
                    }
                    let turns = &link.chat(talk)?.turns;
                    let is_oldest = |turn: &Turn| Some(&turn.id) == self.oldest.as_ref();
                    let count = turns.iter().position(is_oldest);
                    let is_running = link.chat(talk)?.active_turn.as_ref();
                    let count = match is_running.map(|turn| &turn.id) == self.oldest.as_ref() {
                        true => Some(turns.len()),
                        false => count,
                    };
                    if let Some(count @ 1..) = count {
                        break &turns[..count];
                    }
                };
                older
                    .iter()
                    .for_each(|turn| show_turn(turn, &mut self.console));
                self.oldest = older.first().map(|turn| turn.id.clone());
                self.console.note("Up to here, that was older.");
            }
            "sessions" => {
                let Sessions { items, is_looking } = link.list().await?;
                let all: HashSet<_> = items.iter().map(|it| it.resource.clone()).collect();
                let mut list = items;
                list.retain(|it| !work::is_archived(it));
                let has_more = list.len() > LATEST_SESSIONS;
                list.truncate(LATEST_SESSIONS);
                let all = (!is_looking).then_some(&all);
                let mut lines = families::describe_list(link, list, all);
                if has_more {
                    lines.push(format!("`{} list` shows all of them.", link.program()));
                }
                lines.extend(is_looking.then(|| NOT_ALL.to_owned()));
                self.note_all(lines.iter().map(String::as_str));
            }
            "agents" => {
                link.wait_for_import(talk).await?;
                let agents = work::describe_agents(work::agents(link, talk)?);
                if agents.is_empty() {
                    self.console.note("This session has no sub-agents.");
                }
                self.note_all(agents.iter().map(String::as_str));
            }
            "agent" if !rest.is_empty() => {
                link.wait_for_import(talk).await?;
                let agent = work::find_agent(link, talk, rest)?;
                link.open_chat(&agent, FIRST_TURNS).await?;
                let chat = link.chat(&agent)?;
                chat.turns
                    .iter()
                    .for_each(|turn| show_turn(turn, &mut self.console));
                self.console
                    .note(&format!("Up to here, that was \"{}\".", chat.title));
                if chat.turns_next_cursor.is_some() {
                    self.console.note(&format!(
                        "There's more. `{} show --agent N --all` shows all of it.",
                        link.program()
                    ));
                }
                link.close_chat(&agent);
            }
            "open" => {
                let talk = work::find_session(link, rest).await?;
                self.open(talk).await?;
            }
            "new" => {
                let is_chat = link.session(talk)?.project.is_none();
                let folder = match rest {
                    "" if is_chat => None,
                    "" => Some(session_folder(link, talk)?),
                    folder => Some(work::folder(link, Some(Path::new(folder))).await?),
                };
                let talk = work::create(link, folder.as_deref(), None).await?;
                self.open(talk).await?;
            }
            "chat" => {
                let talk = work::create(link, None, None).await?;
                self.open(talk.clone()).await?;
                self.new_chat = Some(talk);
            }
            "rename" if !rest.is_empty() => work::rename(link, talk, rest).await?,
            "move" if !rest.is_empty() => {
                let folder = work::move_to(link, talk, Some(Path::new(rest))).await?;
                self.console.note(&work::describe_move(folder.as_deref()));
                self.describe_folder();
            }
            "delete" => {
                let this = [talk.session.clone()];
                let chosen = Chosen::find(link, &this, false).await?;
                let along = chosen.files(link).await?;
                if rest != "yes"
                    && let Some(files) = along.describe(true)
                {
                    let note = format!("{files} `/delete yes` does that.");
                    self.console.note(&note);
                    return Ok(Flow::GoOn);
                }
                let mut notes = automations::delete_session(link, talk, &along.folders).await?;
                notes.extend(chosen.about_the_rest());
                let talk = latest(link).await?;
                self.open(talk).await?;
                self.note_all(notes.iter().map(String::as_str));
            }
            "trust" | "untrust" => {
                let folder = link.path(&session_folder(link, talk)?);
                let still = work::trust(link, &folder, command == "trust").await?;
                let now = still.map_or_else(|| format!("Done: {folder}"), |still| still.words());
                self.console.note(&now);
            }
            "allow-all" | "yolo" => {
                let wish = match rest {
                    "" => Allow::On,
                    word => Allow::from_str(word, true)
                        .map_err(|_| "It's /allow-all, /allow-all off or /allow-all reset.")?,
                };
                allow_all::change_in(link, talk, wish.is_on()).await?;
                let now = allow_all::describe(link, talk, |wish| format!("/allow-all {wish}"));
                self.console.note(&now);
            }
            "sign-in" => {
                let plain_text = (rest == "plain-text").then_some(true);
                if !work::sign_in(link, &mut self.console, plain_text).await? {
                    let allow = "`/sign-in plain-text` allows that.";
                    self.console.note(&format!("{NO_KEYRING} {allow}"));
                }
            }
            "sign-out" => {
                let state = work::sign_out(link).await?;
                self.console.note(&state);
            }
            "settings" => {
                let (what, value) = choices::read(rest)?;
                if let (Some(what), Some(is_on)) = (what, value) {
                    choices::change(link, what, is_on).await?;
                }
                let lines = choices::describe(link, what, "/settings")?;
                self.note_all(lines.iter().map(String::as_str));
            }
            "extensions" | "extension" => {
                let program = link.program();
                let lines = match rest {
                    "" => extensions::describe_all(extensions::follow(link).await?, &program),
                    name => {
                        extensions::describe_one(&extensions::find(link, name).await?, &program)
                    }
                };
                self.note_all(lines.iter().map(String::as_str));
            }
            "back" if !rest.is_empty() => {
                let (name, version) = rest.split_once(' ').unwrap_or((rest, ""));
                let change = match version.trim() {
                    "" => ExtensionChange::Undo,
                    version => {
                        let number = version.parse();
                        let problem = |_| format!("\"{version}\" isn't the number of a version.");
                        ExtensionChange::Version(number.map_err(problem)?)
                    }
                };
                let done = extensions::change(link, name, change).await?;
                self.console.note(&done);
            }
            "panel" if !rest.is_empty() => {
                let (panel, action) = rest.split_once(' ').unwrap_or((rest, ""));
                let panel = panel.to_owned();
                match read_action(action)? {
                    None => self.show_panel(&panel).await?,
                    Some(action) => {
                        for event in self.events_in(&panel, &action).await? {
                            self.use_panel(panel.clone(), event, None).await?;
                        }
                    }
                }
            }
            "yes" => match unsure {
                Some((Unsure::Panel { panel, event }, asked)) => {
                    self.use_panel(panel, event, Some(asked)).await?;
                }
                Some((Unsure::Command { name, text }, asked)) => {
                    self.run_command(name, text, Some(asked)).await?;
                }
                None => return Err("There's nothing to say yes to.".into()),
            },
            name if name.contains('.') => {
                let (name, text) = (name.to_owned(), rest.to_owned());
                self.run_command(name, text, None).await?;
            }
            "wait" => {
                link.wait_for_import(talk).await?;
                self.show_news();
                let (progress, console) = (&mut self.progress, &mut self.console);
                work::wait(&mut self.link, &self.talk, None, false, progress, console).await?;
            }
            "quit" | "exit" => return Ok(Flow::Quit),
            _ => {
                return Err(format!(
                    "There's no /{command}, or something is missing. See /help."
                ));
            }
        }
        Ok(Flow::GoOn)
    }

    // Extensions.

    async fn show_panel(&mut self, panel: &str) -> Result<()> {
        let (link, talk) = (&mut self.link, &self.talk);
        let state = extensions::open_panel(link, talk, panel).await?;
        extensions::close_panel(link, talk, panel);
        let lines = extensions::describe_panel(&state);
        self.note_all(lines.iter().map(String::as_str));
        Ok(())
    }

    /// A click on a cell of a board is two things, and that depends on what's in the panel.
    async fn events_in(&mut self, panel: &str, action: &PanelAction) -> Result<Vec<InPanel>> {
        let (link, talk) = (&mut self.link, &self.talk);
        let shown = extensions::open_panel(link, talk, panel).await?;
        extensions::close_panel(link, talk, panel);
        extensions::events_of(action, &shown)
    }

    async fn use_panel(
        &mut self,
        panel: String,
        event: InPanel,
        confirmed: Option<Confirmation>,
    ) -> Result<()> {
        let (link, talk) = (&mut self.link, &self.talk);
        extensions::open_panel(link, talk, &panel).await?;
        let used = extensions::use_panel(link, talk, &panel, event.clone(), confirmed).await;
        extensions::close_panel(link, talk, &panel);
        match used? {
            Ok(state) => {
                let lines = extensions::describe_panel(&state);
                self.note_all(lines.iter().map(String::as_str));
            }
            Err(asked) => {
                let question = extensions::asked_by(&panel, &asked);
                self.ask_first(&question, (Unsure::Panel { panel, event }, asked));
            }
        }
        Ok(())
    }

    async fn run_command(
        &mut self,
        name: String,
        text: String,
        confirmed: Option<Confirmation>,
    ) -> Result<()> {
        let (link, talk) = (&mut self.link, &self.talk);
        match extensions::run_command(link, talk, &name, &text, confirmed).await? {
            Ok(done) => {
                let done = done.unwrap_or_default();
                self.note_all(done.lines());
            }
            Err(asked) => {
                let question = extensions::asked_by(&name, &asked);
                self.ask_first(&question, (Unsure::Command { name, text }, asked));
            }
        }
        Ok(())
    }

    fn ask_first(&mut self, question: &str, unsure: (Unsure, Confirmation)) {
        self.console.note(&format!("{question} /yes goes on."));
        self.unsure = Some(unsure);
    }

    async fn prompt(&mut self, text: &str, now: bool) -> Result<()> {
        self.asking.end();
        let is_working = self.link.chat(&self.talk)?.active_turn.is_some();
        let prompt = Prompt {
            id: Uuid::now_v7().to_string(),
            text: text.to_owned(),
            attachments: Vec::new(),
            model: None,
            // If the agent isn't working any more, or not yet, this starts it.
            steers: now,
        };
        if !is_working && self.is_terminal {
            self.console.just_written = Some(prompt.id.clone());
        }
        let note = work::send(&mut self.link, &self.talk, &prompt).await?;
        if let Some(note) = note {
            self.console.note(note);
        }
        Ok(())
    }

    fn note_all<'a>(&mut self, lines: impl Iterator<Item = &'a str>) {
        lines.for_each(|line| self.console.note(line));
    }

    /// For scripts: returns when the agent is done or needs the user.
    async fn wait(mut self) -> Result<u8> {
        let (progress, console) = (&mut self.progress, &mut self.console);
        let end = work::wait(&mut self.link, &self.talk, None, false, progress, console).await?;
        if let Some(looking) = self.progress.take_looking() {
            let settled = changes::settled(&self.link, looking).await;
            if !settled.is_empty {
                self.progress.add(&settled.text(), &mut self.console);
            }
        }
        Ok(match end {
            End::Turn(turn) if once::code_of(&turn) != DONE => once::code_of(&turn),
            End::Question(_) => NEEDS_APPROVAL,
            End::Waiting => once::WAITING,
            End::Turn(_) | End::Idle => u8::from(self.has_failed),
        })
    }
}

/// The last turn, if nothing has come after it and somebody has stopped it.
fn stopped_turn(chat: &ChatState) -> Option<String> {
    let last = chat.turns.last().filter(|_| chat.active_turn.is_none());
    let last = last.filter(|turn| turn.state == TurnState::Cancelled);
    last.map(|turn| turn.id.clone())
}

fn first_turn(chat: &ChatState) -> Option<String> {
    let active = chat.active_turn.as_ref().map(|turn| &turn.id);
    chat.turns.first().map(|turn| &turn.id).or(active).cloned()
}

/// Its URI.
fn session_folder(link: &Link, talk: &Talk) -> Result<String> {
    let folders = link.session(talk)?.working_directories.iter().flatten();
    let folder = folders.into_iter().next();
    folder.cloned().ok_or("This session has no folder.".into())
}

/// What comes after the name of a panel, such as `click tidy`.
fn read_action(text: &str) -> Result<Option<PanelAction>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let (what, rest) = text.split_once(' ').unwrap_or((text, ""));
    let (id, value) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    let mut action = PanelAction::default();
    let (place, given) = match what {
        "click" => (&mut action.click, id.to_owned()),
        "rightclick" => (&mut action.right_click, id.to_owned()),
        "key" => (&mut action.key, id.to_owned()),
        "check" => (&mut action.check, id.to_owned()),
        "uncheck" => (&mut action.uncheck, id.to_owned()),
        "set" => (&mut action.set, format!("{id}={value}")),
        "submit" => (&mut action.submit, format!("{id}={value}")),
        "select" => (&mut action.select, format!("{id}={value}")),
        _ => {
            return Err(format!(
                "Nobody can {what} something in a panel. There's click, rightclick, key, check, \
                 uncheck, set, submit and select."
            ));
        }
    };
    if id.is_empty() {
        return Err(match what {
            "key" => "Which key? For example 5, Enter or ArrowLeft.".into(),
            _ => "The ID is missing. It's in parentheses in the panel.".into(),
        });
    }
    *place = Some(given);
    Ok(Some(action))
}

/// Somebody may still write in a terminal, for example with `sepulkit | tee log.txt`.
fn read_pipe() -> Input {
    let (lines, received) = unbounded_channel();
    let (next, wait) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut input = editor::Lines::open();
        while wait.recv().is_ok() {
            let mut end = Line::End;
            let text = read_whole(|is_first| {
                let line = match &mut input {
                    Ok(input) => input.next(""),
                    Err(error) => Err(io::Error::other(error.to_string())),
                };
                terminal::keep_on();
                match line {
                    Ok(None) if !is_first => {
                        let problem = "it should go on after a line that ends with \\";
                        end = Line::Broken(io::Error::new(io::ErrorKind::UnexpectedEof, problem));
                        None
                    }
                    Ok(line) => line,
                    Err(error) => {
                        end = Line::Broken(error);
                        None
                    }
                }
            });
            let is_over = text.is_none();
            let line = text.map_or(end, Line::Text);
            if lines.send((line, Instant::now())).is_err() || is_over {
                return;
            }
        }
    });
    // Here, Ctrl+C ends the whole program.
    let (_, interrupts) = unbounded_channel();
    let (_, last_key) = watch::channel(Instant::now());
    Input {
        lines: received,
        next,
        interrupts,
        last_key,
    }
}

/// A backslash at the end of a line means that the text goes on. `read` gets to know whether it's
/// about the first line.
fn read_whole(mut read: impl FnMut(bool) -> Option<String>) -> Option<String> {
    let mut text = String::new();
    let mut is_first = true;
    loop {
        let line = read(is_first)?;
        is_first = false;
        match line.strip_suffix('\\') {
            Some(line) => {
                text.push_str(line);
                text.push('\n');
            }
            None => {
                text.push_str(&line);
                return Some(text);
            }
        }
    }
}

/// `ask` is what's in front of the text that the user writes.
async fn read_terminal(ask: String) -> Result<(Input, Option<Above>)> {
    let (lines, received) = unbounded_channel();
    let (next, wait) = std::sync::mpsc::channel();
    let (ready, above) = oneshot::channel();
    let (interrupt, interrupts) = unbounded_channel();
    let (key, last_key) = watch::channel(Instant::now());
    let mut ctrl_c = CtrlC::hear()?;
    tokio::spawn(async move {
        ctrl_c.is_pressed().await;
        while interrupt.send(()).is_ok() {
            ctrl_c.is_pressed().await;
        }
    });
    thread::spawn(move || {
        let history = Place::from_env()
            .map(|place| place.folder.join("cli-history.txt"))
            .ok();
        let config = Config::builder()
            .auto_add_history(true)
            // Without colours, it wouldn't ask for the prompt.
            .color_mode(ColorMode::Forced)
            .build();
        let mut editor = match editor::new::<Above>(config, Some(key)) {
            Ok(editor) => editor,
            Err(error) => return drop(ready.send(Err(error.to_string()))),
        };
        let above = editor.create_external_printer().ok().map(Above::new);
        editor.set_helper(above.clone());
        if ready.send(Ok(above)).is_err() {
            return;
        }
        if let Some(history) = &history {
            let _ = editor.load_history(history);
        }
        while wait.recv().is_ok() {
            if !read_line(&mut editor, &ask, &lines) {
                return;
            }
            if let Some(history) = &history {
                let _ = editor.save_history(history);
            }
        }
    });
    let above = above
        .await
        .map_err(|_| "Can't use this terminal.".to_owned())?;
    let above = above.map_err(|error| format!("Can't use this terminal: {error}."))?;
    let input = Input {
        lines: received,
        next,
        interrupts,
        last_key,
    };
    Ok((input, above))
}

/// Returns false when there won't be another line.
fn read_line(
    editor: &mut Editor<Above, DefaultHistory>,
    ask: &str,
    lines: &UnboundedSender<(Line, Instant)>,
) -> bool {
    let mut end = Line::End;
    let text = read_whole(|is_first| {
        let line = match is_first {
            true => editor.readline(ask),
            false => editor.readline(&" ".repeat(ask.chars().count())),
        };
        terminal::keep_on();
        if let Some(above) = editor.helper() {
            above.end_line();
        }
        if let Err(ReadlineError::Interrupted) = line {
            end = Line::Interrupt;
        }
        line.ok()
    });
    let line = text.map_or(end, Line::Text);
    let is_last = matches!(line, Line::End);
    lines.send((line, Instant::now())).is_ok() && !is_last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_can_have_several_lines() {
        let mut lines = ["one", "two\\", "\\", "three", "four\\"].into_iter();
        let mut read = || read_whole(|_| lines.next().map(str::to_owned));
        assert_eq!(read().as_deref(), Some("one"));
        assert_eq!(read().as_deref(), Some("two\n\nthree"));
        assert_eq!(read(), None, "it isn't complete");
    }

    #[test]
    fn only_somebody_who_is_there_sees_the_end_of_a_turn() {
        let (is_read, is_there) = (true, true);
        let mut seen = Seen::default();
        assert_eq!(seen.look("one", !is_read, is_there), News::Seen);
        assert_eq!(seen.look("one", !is_read, is_there), News::No, "told");
        assert_eq!(seen.look("two", !is_read, !is_there), News::Yes);
        assert_eq!(seen.look("two", !is_read, is_there), News::Seen, "back");
        // The user has read it somewhere else, and there they say that it should look new.
        assert_eq!(seen.look("three", is_read, !is_there), News::No);
        assert_eq!(seen.look("three", !is_read, is_there), News::No);
    }
}
