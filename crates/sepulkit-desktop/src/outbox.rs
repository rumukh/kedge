//! Prompts that the host doesn't have yet, and what happens to them. That's the same for every app,
//! so it needs no window and no editor.
//!
//! They go out one after the other, because one may build on the one before. Until the host has a
//! prompt, it's on the disk of the app, so it survives the app's end. The host counts each of them
//! once. So if nobody knows whether one has arrived, it can go out again.
//!
//! Another device can be away for hours. So the user can change these prompts and take them back,
//! like those that wait at the host.
//!
//! # How an app uses it
//!
//! Each chat has an [`Outbox`].
//!
//! - **The user sends something:** [add](Outbox::add) it, also if it takes the place of a prompt that
//!   waits, here or at the host. Before they change one, [hold](Outbox::hold) it. They can also [take
//!   one back](Outbox::take_back).
//! - **Something in here is different:** save [all of it](Outbox::pack), and ask [what goes out
//!   now](Outbox::deliver). [Run](Delivery::run) that on another thread than the window, and tell the
//!   outbox [how it has ended](Outbox::ended). Then something is different again, so the next one
//!   follows.
//! - **There's a connection:** [say so](Outbox::connected).
//! - **Something in the chat is different:** ask which prompts [can still be
//!   changed](Outbox::waiting).
//! - **The user has forgotten the device, or the session is gone:** [take everything
//!   out](Outbox::give_back). Otherwise, prompts from long ago would go out if the two are paired
//!   again.

use std::{
    future::Future,
    ops::Deref,
    pin::pin,
    sync::Arc,
    time::{Duration, Instant},
};

use ahp_types::{
    common::Uri,
    errors::ahp_error_codes::{NOT_FOUND, SESSION_NOT_FOUND},
    state::{ChatState, MessageAttachment, ModelSelection, PendingMessage},
};
use futures_util::{
    FutureExt as _,
    future::{Either, Shared, select},
};
use sepulkit_core::id::PromptId;
use sepulkit_editor::{Draft, Outgoing, Prompt};
use sepulkit_link::client::Failure;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::{
    folder::Workplace,
    host,
    link::Link,
    message,
    work::{When, insist, obstacle_in},
};

/// Whatever takes longer than this needs a word. If it's faster, a word would only flicker.
pub const PATIENCE: Duration = Duration::from_millis(400);

/// A prompt on its way to the host, without what it says.
///
/// It's saved, so it may only grow.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OnItsWay {
    pub id: PromptId,
    /// What the host calls it. A prompt that the user changes on its way keeps this name.
    pub name: String,
    pub what: What,
    pub when: When,
    /// The user hasn't said when, so the host decides that once it's there, see
    /// [`Timing`](sepulkit_link::extension::Timing). Until then, `when` is only what's likely.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_open: bool,
    /// The call about which the agent was asking them at that moment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSelection>,
    /// Attachments that the editor doesn't know.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<MessageAttachment>,
}

/// What a prompt does with those that wait at the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    New,
    /// Also makes a new one of it if the host doesn't have it.
    Change,
    Remove,
}

/// The same with what it says, for the disk. Only the content of its images isn't in there, so fill
/// that in after loading.
///
/// It's saved, so it may only grow.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Packed {
    pub about: OnItsWay,
    pub prompt: Prompt,
}

impl Packed {
    /// The same from what the window saves, where the text is in the draft. `later` is all that an
    /// older version of Sepulkit has saved besides that. The `orders` are commands, see
    /// [`Outbox::pack`].
    pub fn from_draft(
        draft: &Draft,
        later: &[PromptId],
        saved: Vec<OnItsWay>,
        orders: &[PromptId],
    ) -> Vec<Self> {
        let sent = draft.sent().iter();
        let mut sent: Vec<&Outgoing> = sent.filter(|it| !orders.contains(&it.id)).collect();
        let mut all = Vec::new();
        for about in saved {
            let index = sent.iter().position(|outgoing| outgoing.id == about.id);
            let prompt = index.map(|index| sent.remove(index).prompt.clone());
            let prompt = prompt.or_else(|| (about.what == What::Remove).then(Prompt::default));
            all.extend(prompt.map(|prompt| Self { about, prompt }));
        }
        all.extend(sent.into_iter().map(|outgoing| {
            let when = match later.contains(&outgoing.id) {
                true => When::Later,
                false => When::Now,
            };
            Self {
                about: describe(outgoing, when),
                prompt: outgoing.prompt.clone(),
            }
        }));
        all
    }
}

/// What the user wants, besides what the prompt says.
#[derive(Clone, Debug, Default)]
pub struct Wish {
    /// What they've said about when the agent should get it. Without this, a changed one comes when the old one
    /// would, and for a new one, the host decides.
    pub when: Option<When>,
    /// What's [likely](crate::waiting::usual) then.
    pub usual: When,
    /// Only for a session that doesn't exist yet. Otherwise, it's a matter of the session.
    pub model: Option<ModelSelection>,
    /// It's for an extension and not for the agent, so the host never hears of it as a prompt. The
    /// session just has to be there before the command runs.
    pub is_command: bool,
}

/// Prompts that the host doesn't have yet, in the order in which they go out.
#[derive(Default)]
pub struct Outbox {
    prompts: Vec<Sending>,
    /// Takes one of them to the host.
    going: Option<Going>,
    /// Those that were given up on their way. Until these are ready, they may still get there.
    before: Vec<End>,
    /// The host has these, but maybe the chat doesn't show them yet.
    arrived: Vec<String>,
    /// How many have gone out.
    count: u64,
}

/// It's given up when this is gone.
struct Going {
    id: PromptId,
    number: u64,
    end: End,
    _wanted: oneshot::Sender<()>,
}

/// Nothing goes to the host any more when this is ready.
type End = Shared<oneshot::Receiver<()>>;

/// A prompt in the outbox.
pub struct Sending {
    about: OnItsWay,
    pub prompt: Arc<Prompt>,
    /// The same in one line.
    pub line: String,
    since: Instant,
    /// Why it takes a while.
    pub problem: Option<String>,
    /// Maybe the host has it, and only its answer is missing.
    may_be_there: bool,
    /// Nobody will say any more whether the host has it, so it only goes out again after a restart.
    pub is_stuck: bool,
    /// See [`Wish::is_command`].
    is_command: bool,
}

impl Deref for Sending {
    type Target = OnItsWay;

    fn deref(&self) -> &OnItsWay {
        &self.about
    }
}

impl Sending {
    fn new(about: OnItsWay, prompt: Prompt) -> Self {
        Self {
            about,
            line: message::line(&prompt),
            prompt: prompt.into(),
            since: Instant::now(),
            problem: None,
            may_be_there: false,
            is_stuck: false,
            is_command: false,
        }
    }

    /// Whether it needs a word by now, see [`PATIENCE`].
    pub fn is_slow(&self) -> bool {
        self.since.elapsed() >= PATIENCE
    }

    /// Whether it only takes another one back.
    pub fn is_removal(&self) -> bool {
        self.what == What::Remove
    }
}

/// What has become of a prompt. Unless it's stuck, it isn't in the outbox any more.
pub enum Ended {
    /// Nobody knows whether the host has it. It goes out again after a restart.
    Stuck,
    /// The host has it, or has nothing any more that it would take back.
    Arrived(Sending),
    /// It's a command, and the session is there now.
    Ready(Sending),
    /// The host doesn't want it, for this reason. The user should have it back.
    Refused(Sending, String),
}

/// What the user does.
impl Outbox {
    /// They send something. `chat` is what's known about it.
    ///
    /// Returns those that nobody needs any more: the one that this takes the place of, and this one
    /// if there's nothing left to do.
    pub fn add(
        &mut self,
        outgoing: Outgoing,
        wish: Wish,
        chat: Option<&ChatState>,
    ) -> Vec<PromptId> {
        if self.has(outgoing.id) {
            return Vec::new();
        }
        let mut about = describe(&outgoing, wish.when.unwrap_or(wish.usual));
        let index = self.position(&about.name);
        // The one that it takes the place of may still be here, or the host has it.
        if let Some(index) = index {
            let old = &self.prompts[index];
            about.when = wish.when.unwrap_or(old.when);
            about.is_open = wish.when.is_none() && old.is_open;
            about.model.clone_from(&old.model);
            about.kept.clone_from(&old.kept);
        } else if let Some(old) = chat.and_then(|chat| find_waiting(chat, &about.name)) {
            // Whoever removes it has to say how it was waiting.
            let when = wish.when.filter(|_| about.what == What::Change);
            about.when = when.unwrap_or(When::of(old.kind));
            about.model.clone_from(&old.message.model);
            about.kept = message::kept(&old.message);
        } else {
            about.is_open = wish.when.is_none() && about.what == What::New;
            about.model = wish.model;
        }
        if about.is_open {
            about.asked = chat.and_then(host::asked).map(str::to_owned);
        }
        let mut sending = Sending::new(about, outgoing.prompt);
        sending.is_command = wish.is_command;
        match index {
            Some(index) => self.replace(index, sending),
            None => {
                self.prompts.push(sending);
                Vec::new()
            }
        }
    }

    /// They have changed a prompt that's still here. The new version takes its place, so the order
    /// stays as it was.
    fn replace(&mut self, index: usize, mut new: Sending) -> Vec<PromptId> {
        let old = self.withdraw(index);
        new.may_be_there = old.may_be_there;
        if old.what == What::New && !old.may_be_there {
            // The host has never heard of it.
            if new.is_removal() {
                return vec![old.id, new.id];
            }
            new.about.what = What::New;
        }
        self.prompts.insert(index, new);
        vec![old.id]
    }

    /// They want to change a prompt that waits, here or at the host. Returns what it says, or nothing
    /// if they can't.
    ///
    /// One that's here doesn't go out until they're done, as long as [`Self::deliver`] hears of it.
    /// If it's already on its way, that only helps without a connection.
    pub fn hold(
        &mut self,
        name: &str,
        chat: Option<&ChatState>,
        is_connected: bool,
    ) -> Option<Prompt> {
        let Some(index) = self.position(name) else {
            let waiting = find_waiting(chat?, name)?;
            return Some(message::prompt(&waiting.message));
        };
        let sending = &self.prompts[index];
        if sending.is_removal() {
            return None;
        }
        let (id, prompt) = (sending.id, Prompt::clone(&sending.prompt));
        if !is_connected {
            self.give_up(id);
        }
        Some(prompt)
    }

    /// They don't want to send this any more. Returns which one nobody needs any more, or nothing if
    /// it isn't here. For one that waits at the host, there's [`Link::remove_waiting`].
    pub fn take_back(&mut self, name: &str, chat: Option<&ChatState>) -> Option<PromptId> {
        let index = self.position(name)?;
        let old = self.withdraw(index);
        let id = old.id;
        if old.what != What::New || old.may_be_there {
            // Only the host knows what has become of it.
            let waiting = chat.and_then(|chat| find_waiting(chat, name));
            let removal = OnItsWay {
                id: PromptId::new(),
                what: What::Remove,
                is_open: false,
                when: waiting.map_or(old.when, |waiting| When::of(waiting.kind)),
                ..old.about
            };
            self.prompts
                .insert(index, Sending::new(removal, Prompt::default()));
        }
        Some(id)
    }

    /// Nothing of this goes to the host any more. Returns all of it for the user.
    pub fn give_back(&mut self) -> Vec<Sending> {
        self.before.extend(self.going.take().map(|going| going.end));
        std::mem::take(&mut self.prompts)
    }

    /// Takes out what's for extensions. Unlike a prompt, a command never waits for a connection: by the time there's one
    /// again, nobody would expect it any more.
    pub fn give_back_commands(&mut self) -> Vec<Sending> {
        let all = std::mem::take(&mut self.prompts).into_iter();
        let (commands, prompts): (Vec<_>, _) = all.partition(|sending| sending.is_command);
        self.prompts = prompts;
        commands.iter().for_each(|command| self.give_up(command.id));
        commands
    }

    /// The link to the host [has ended](Link::end). So what was on its way there goes out again over the
    /// next one. The host counts it once.
    pub fn begin_again(&mut self) {
        self.before.extend(self.going.take().map(|going| going.end));
    }

    /// Ends everything. What was on its way has come to an end when the result is ready.
    pub fn close(&mut self) -> impl Future<Output = ()> + Send + use<> {
        self.give_back();
        over(std::mem::take(&mut self.before))
    }

    /// Takes a prompt out, and gives up bringing it to the host.
    fn withdraw(&mut self, index: usize) -> Sending {
        let sending = self.prompts.remove(index);
        self.give_up(sending.id);
        sending
    }

    fn give_up(&mut self, id: PromptId) {
        let going = self.going.take_if(|going| going.id == id);
        self.before.extend(going.map(|going| going.end));
    }
}

/// What's in there.
impl Outbox {
    pub fn is_empty(&self) -> bool {
        self.prompts.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Sending> {
        self.prompts.iter()
    }

    pub fn has(&self, id: PromptId) -> bool {
        self.prompts.iter().any(|sending| sending.id == id)
    }

    pub fn find(&self, name: &str) -> Option<&Sending> {
        self.prompts.iter().find(|sending| sending.name == name)
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.prompts.iter().position(|sending| sending.name == name)
    }

    /// Whether the host has never heard of this one.
    pub fn is_only_here(&self, name: &str) -> bool {
        let is_new = |sending: &Sending| sending.what == What::New && !sending.may_be_there;
        self.find(name).is_some_and(is_new)
    }

    /// Whether the host may have any of them.
    pub fn may_be_there(&self) -> bool {
        self.prompts.iter().any(|sending| sending.may_be_there)
    }

    /// Those that the user should see. That's only the ones that take a while, or they would flicker
    /// with every prompt. Ask again after [`PATIENCE`].
    pub fn slow(&self, chat: Option<&ChatState>) -> impl Iterator<Item = &Sending> {
        let is_shown = move |name: &str| chat.is_some_and(|chat| shows(chat, name));
        self.prompts.iter().filter(move |sending| {
            // The answer of the host may come later than what it does with the prompt.
            sending.is_slow() && !sending.is_removal() && !is_shown(&sending.name)
        })
    }

    /// The names of all prompts that the user can still change, here and at the host. If somebody is
    /// changing another one, the agent has just got that, so what they make of it is a new prompt.
    pub fn waiting(&mut self, chat: &ChatState) -> Vec<String> {
        self.arrived.retain(|name| !shows(chat, name));
        let waiting = chat.queued_messages.iter().flatten();
        let waiting = waiting.map(|waiting| &waiting.id);
        let sending = self.prompts.iter().filter(|sending| !sending.is_removal());
        let sending = sending.map(|sending| &sending.name);
        let all = waiting.chain(sending).chain(&self.arrived);
        all.cloned().collect()
    }
}

/// What survives the end of the app.
impl Outbox {
    /// Commands aren't in there. Nobody knows whether they have run, so they don't go out again by
    /// themselves, and whoever sends one has to keep what the user has written.
    pub fn pack(&self) -> Vec<Packed> {
        let prompts = self.agents().map(|sending| Packed {
            about: sending.about.clone(),
            prompt: Prompt::clone(&sending.prompt),
        });
        prompts.collect()
    }

    /// The same for somebody who saves what they say elsewhere, see [`Packed::from_draft`].
    pub fn saved(&self) -> Vec<OnItsWay> {
        self.agents().map(|sending| sending.about.clone()).collect()
    }

    /// Those for the agent.
    fn agents(&self) -> impl Iterator<Item = &Sending> {
        self.prompts.iter().filter(|sending| !sending.is_command)
    }

    /// What was on its way before the app ended goes out again, in the same order.
    pub fn restore(&mut self, saved: Vec<Packed>) {
        self.prompts.extend(saved.into_iter().map(|packed| {
            let mut sending = Sending::new(packed.about, packed.prompt);
            // Nobody knows how far it got.
            sending.may_be_there = true;
            sending
        }));
    }
}

/// On the way to the host.
impl Outbox {
    /// What goes out now. `None` if there's nothing, or if one is still on its way. If
    /// `is_connected`, the host may have it from now on.
    ///
    /// `changing` is the one that the user is just changing, so the agent shouldn't get it. The others
    /// may build on it, so they wait, too.
    pub fn deliver(&mut self, changing: Option<&str>, is_connected: bool) -> Option<Delivery> {
        if self.going.is_some() {
            return None;
        }
        let mut prompts = self.prompts.iter_mut();
        let first = prompts.find(|sending| !sending.is_stuck)?;
        if changing == Some(&*first.name) && !first.is_removal() {
            return None;
        }
        first.may_be_there |= is_connected && !first.is_command;
        self.before
            .retain(|end| end.clone().now_or_never().is_none());
        self.count += 1;
        let (wanted, unwanted) = oneshot::channel();
        let (running, end) = oneshot::channel();
        self.going = Some(Going {
            id: first.id,
            number: self.count,
            end: end.shared(),
            _wanted: wanted,
        });
        Some(Delivery {
            number: self.count,
            about: first.about.clone(),
            prompt: first.prompt.clone(),
            is_command: first.is_command,
            before: self.before.clone(),
            unwanted,
            running,
        })
    }

    /// There's a connection now, so whatever is on its way may be there from now on.
    pub fn connected(&mut self) {
        let Some(going) = &self.going else { return };
        let mut prompts = self.prompts.iter_mut();
        if let Some(sending) = prompts.find(|sending| sending.id == going.id) {
            sending.may_be_there |= !sending.is_command;
        }
    }

    /// Remembers why a delivery takes a while.
    pub fn delayed(&mut self, delay: Delay) {
        let going = self.going.as_ref();
        let Some(going) = going.filter(|going| going.number == delay.number) else {
            return;
        };
        let mut prompts = self.prompts.iter_mut();
        if let Some(sending) = prompts.find(|sending| sending.id == going.id) {
            sending.problem = Some(delay.reason);
        }
    }

    /// What the end of a delivery means. `None` if it was given up in the meantime.
    pub fn ended(&mut self, outcome: Outcome) -> Option<Ended> {
        let is_it = |going: &mut Going| going.number == outcome.number;
        let going = self.going.take_if(is_it)?;
        let index = self.prompts.iter().position(|it| it.id == going.id)?;
        let refusal = match outcome.done {
            Ok(()) => None,
            // It's still on the disk, and goes out again after a restart. The host counts it once.
            Err(NotSent::Unknown(problem)) => {
                let text = format!("{problem} Sepulkit sends it again when it's started again.");
                let sending = &mut self.prompts[index];
                sending.problem = Some(text);
                sending.is_stuck = true;
                return Some(Ended::Stuck);
            }
            // Without the session, there's nothing to take back.
            Err(NotSent::NoSession(_)) if self.prompts[index].is_removal() => None,
            Err(NotSent::NoSession(problem) | NotSent::Refused(problem)) => Some(problem),
        };
        let sending = self.prompts.remove(index);
        Some(match refusal {
            Some(problem) => Ended::Refused(sending, problem),
            None if sending.is_command => Ended::Ready(sending),
            None => {
                let name = Some(sending.name.clone());
                self.arrived.extend(name.filter(|_| !sending.is_removal()));
                Ended::Arrived(sending)
            }
        })
    }
}

/// Takes one prompt to the host. Its [outcome](Self::run) has to get back to the outbox, or nothing
/// else goes out.
#[must_use]
pub struct Delivery {
    number: u64,
    about: OnItsWay,
    prompt: Arc<Prompt>,
    is_command: bool,
    /// It has to wait for these.
    before: Vec<End>,
    /// Says when nobody wants it any more.
    unwanted: oneshot::Receiver<()>,
    running: oneshot::Sender<()>,
}

/// Why a [`Delivery`] takes a while.
pub struct Delay {
    number: u64,
    reason: String,
}

/// How a [`Delivery`] has ended.
pub struct Outcome {
    number: u64,
    done: Result<(), NotSent>,
}

/// Where a prompt goes.
pub struct Destination {
    pub link: Link,
    /// What the user calls this device. `None` for this computer.
    pub place: Option<String>,
    pub session: Uri,
    pub chat: Uri,
    /// Only if there's no such session yet. The first prompt brings it into being.
    pub start: Option<NewSession>,
    /// How many turns of a chat come at first, see [`Link::subscribe`].
    pub turns: u32,
}

/// What the user has chosen for a new session.
pub struct NewSession {
    pub place: Workplace,
    /// They trust the folder, but the host may not know that yet.
    pub is_trusted: bool,
}

/// Why the host doesn't have a prompt.
enum NotSent {
    /// Nobody knows whether it has it.
    Unknown(String),
    NoSession(String),
    Refused(String),
}

impl From<Failure> for NotSent {
    fn from(failure: Failure) -> Self {
        let text = failure.to_string();
        match failure {
            Failure::Closed | Failure::Strange(_) => Self::Unknown(text),
            _ if matches!(failure.code(), Some(NOT_FOUND | SESSION_NOT_FOUND)) => {
                Self::NoSession(text)
            }
            _ => Self::Refused(text),
        }
    }
}

impl Delivery {
    /// Takes as long as the host is away. Images make it slow, too, so it's not for the UI thread.
    ///
    /// The prompt should be on the disk before it goes out. That's when `saved` is ready. But if the
    /// disk is full, that's no reason to wait forever. `tell` hears why it takes a while.
    ///
    /// Returns `None` if nobody wants the result any more.
    pub async fn run(
        self,
        to: Destination,
        saved: impl Future<Output = ()> + Send,
        mut tell: impl FnMut(Delay) + Send,
    ) -> Option<Outcome> {
        let Self {
            number,
            about,
            prompt,
            is_command,
            before,
            unwanted,
            running,
        } = self;
        let mut tell = move |reason| tell(Delay { number, reason });
        let work = pin!(async move {
            // It's gone with the last step, also if nobody wants the result any more.
            let _running = running;
            // The device may be away for hours, and the user is still here.
            if let Some(obstacle) = obstacle_in(&prompt) {
                return Err(NotSent::Refused(obstacle));
            }
            over(before).await;
            saved.await;
            let start = to.start.as_ref().filter(|_| about.what != What::Remove);
            if let Some(start) = start {
                to.begin(start).await?;
            }
            let (link, chat) = (&to.link, &to.chat);
            if is_command {
                // A prompt says itself which model it wants.
                if let Some(model) = about.model {
                    link.use_model(chat, model).await?;
                }
                return Ok(());
            }
            let mut prompt = Arc::unwrap_or_clone(prompt);
            let copying = |file: &str| {
                let place = to.place.as_deref().unwrap_or("the host");
                tell(format!("Copying {file} to {place}…"));
            };
            let brought = link.bring_files(&to.session, about.id, &mut prompt, copying);
            brought.await.map_err(NotSent::Refused)?;
            let (name, when) = (&about.name, about.when);
            let mut prompt = message::message(&prompt, about.model, about.kept);
            if about.is_open {
                message::leave_open(&mut prompt, about.asked);
            }
            let send = async || match about.what {
                What::New if !about.is_open => link.prompt(chat, name, &prompt, when).await,
                // If the host doesn't have it, it's a new one.
                What::New | What::Change => link.change_waiting(chat, name, &prompt, when).await,
                What::Remove => link.remove_waiting(chat, name, when).await,
            };
            Ok(link.with_tokio(insist(send, tell)).await?)
        });
        // Not even the next step happens if nobody wants it any more.
        match select(unwanted, work).await {
            Either::Left(_) => None,
            Either::Right((done, _)) => Some(Outcome { number, done }),
        }
    }
}

impl Destination {
    /// Brings the session into being, and follows it.
    async fn begin(&self, start: &NewSession) -> Result<(), NotSent> {
        let Self {
            link,
            session,
            chat,
            ..
        } = self;
        let NewSession { place, is_trusted } = start;
        let uri = match place {
            Workplace::Chat if !link.has_chats().await? => {
                let on = self.place.as_ref().map(|place| format!(" on {place}"));
                let text = host::too_old_for_chats(&on.unwrap_or_default());
                return Err(NotSent::Refused(text));
            }
            Workplace::Chat => None,
            Workplace::Folder(folder) => {
                let uri = folder.uri().ok_or_else(|| {
                    let folder = folder.as_str();
                    NotSent::Refused(format!(
                        "Sepulkit needs the whole path of the folder {folder}."
                    ))
                })?;
                if *is_trusted {
                    link.trust_with_prompt(folder).await?;
                }
                Some(uri)
            }
        };
        link.create(session, uri.as_deref()).await?;
        link.subscribe(session, None).await?;
        link.subscribe(chat, Some(self.turns)).await?;
        Ok(())
    }
}

async fn over(all: Vec<End>) {
    for end in all {
        let _ = end.await;
    }
}

fn describe(outgoing: &Outgoing, when: When) -> OnItsWay {
    let name = outgoing.replaces.clone();
    OnItsWay {
        id: outgoing.id,
        what: match &name {
            None => What::New,
            Some(_) if outgoing.prompt.is_empty() => What::Remove,
            Some(_) => What::Change,
        },
        name: name.unwrap_or_else(|| outgoing.id.to_string()),
        when,
        is_open: false,
        asked: None,
        model: None,
        kept: Vec::new(),
    }
}

/// The prompt with this name, if it waits at the host.
pub fn find_waiting<'a>(chat: &'a ChatState, name: &str) -> Option<&'a PendingMessage> {
    let mut waiting = chat.queued_messages.iter().flatten();
    waiting.find(|waiting| waiting.id == name)
}

/// Whether the chat shows this prompt, in a turn or among those that wait.
fn shows(chat: &ChatState, name: &str) -> bool {
    let running = chat.active_turn.as_ref();
    find_waiting(chat, name).is_some()
        || running.is_some_and(|turn| turn.id == name)
        || chat.turns.iter().any(|turn| turn.id == name)
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use sepulkit_editor::{File, Part};
    use serde_json::{Value, json};

    use super::*;

    fn outgoing(replaces: Option<&str>, text: &str) -> Outgoing {
        Outgoing {
            id: PromptId::new(),
            replaces: replaces.map(str::to_owned),
            prompt: text.into(),
        }
    }

    /// Returns its name.
    fn add(outbox: &mut Outbox, text: &str) -> String {
        let outgoing = outgoing(None, text);
        let name = outgoing.id.to_string();
        assert_eq!(outbox.add(outgoing, Wish::default(), None), []);
        name
    }

    fn change(outbox: &mut Outbox, name: &str, text: &str) -> Vec<PromptId> {
        outbox.add(outgoing(Some(name), text), Wish::default(), None)
    }

    fn names(outbox: &Outbox) -> Vec<(&str, What, When)> {
        let prompts = outbox.iter();
        prompts.map(|it| (&*it.name, it.what, it.when)).collect()
    }

    /// As the editor has saved it.
    fn draft(sent: &[&Outgoing]) -> Draft {
        serde_json::from_value(json!({ "prompt": [], "sent": sent })).unwrap()
    }

    fn chat(waiting: &Value) -> ChatState {
        serde_json::from_value(json!({
            "resource": "ahp-chat:/a", "title": "Chat", "status": 1,
            "modifiedAt": "2026-06-10T12:00:00Z", "turns": [], "queuedMessages": waiting,
        }))
        .unwrap()
    }

    fn nowhere() -> Destination {
        Destination {
            link: Link::to_nowhere(),
            place: None,
            session: "ahp-session:/a".into(),
            chat: "ahp-chat:/a".into(),
            start: None,
            turns: 10,
        }
    }

    fn end(delivery: &Delivery, done: Result<(), NotSent>) -> Outcome {
        let number = delivery.number;
        Outcome { number, done }
    }

    #[test]
    fn the_queue_is_the_same_after_a_restart() {
        // The user has changed the first one on its way, and taken back another one.
        let (two, one) = (outgoing(None, "Two"), outgoing(Some("one"), "One?"));
        let saved = vec![
            OnItsWay {
                what: What::New,
                ..describe(&one, When::Later)
            },
            OnItsWay {
                id: PromptId::new(),
                name: "never".into(),
                what: What::Remove,
                ..describe(&two, When::Now)
            },
            describe(&two, When::Now),
            describe(&outgoing(None, "It has arrived"), When::Now),
        ];
        let mut outbox = Outbox::default();
        let packed = Packed::from_draft(&draft(&[&two, &one]), &[], saved.clone(), &[]);
        outbox.restore(packed);
        let two_name = two.id.to_string();
        assert_eq!(
            names(&outbox),
            [
                ("one", What::New, When::Later),
                ("never", What::Remove, When::Now),
                (&two_name, What::New, When::Now),
            ]
        );
        assert_eq!(outbox.saved(), saved[..3]);
        assert!(outbox.may_be_there(), "nobody knows how far they got");
    }

    #[test]
    fn the_host_hears_what_the_user_has_seen() {
        let asking = |call: &str| -> ChatState {
            let call = json!({
                "status": "pending-confirmation", "toolCallId": call, "toolName": "shell",
                "displayName": "shell", "invocationMessage": "Run x",
            });
            serde_json::from_value(json!({
                "resource": "ahp-chat:/a", "title": "Chat", "status": 1, "turns": [],
                "modifiedAt": "2026-06-10T12:00:00Z", "activeTurn": {
                    "id": "1", "startedAt": "2026-06-10T12:00:00Z",
                    "message": { "text": "Go", "origin": { "kind": "user" } },
                    "responseParts": [{ "kind": "toolCall", "toolCall": call }],
                },
            }))
            .unwrap()
        };
        let mut outbox = Outbox::default();
        let new = outgoing(None, "One");
        let name = new.id.to_string();
        let likely = Wish {
            usual: When::Later,
            ..Wish::default()
        };
        outbox.add(new, likely, Some(&asking("first")));
        let about = |outbox: &Outbox| {
            let about = outbox.find(&name).unwrap();
            (about.when, about.is_open, about.asked.clone())
        };
        assert_eq!(about(&outbox), (When::Later, true, Some("first".into())));
        // They write it anew, and by then, the agent asks something else.
        let again = outgoing(Some(&name), "One?");
        outbox.add(again, Wish::default(), Some(&asking("second")));
        assert_eq!(about(&outbox), (When::Later, true, Some("second".into())));
        // Once they've said when, nobody else decides that.
        let now = Wish {
            when: Some(When::Now),
            ..Wish::default()
        };
        outbox.add(outgoing(Some(&name), "One!"), now, Some(&asking("third")));
        assert_eq!(about(&outbox), (When::Now, false, None));
    }

    #[test]
    fn an_older_version_only_knows_the_draft() {
        let (new, changed) = (outgoing(None, "New"), outgoing(Some("x"), "Changed"));
        let removed = outgoing(Some("y"), "");
        let draft = draft(&[&new, &changed, &removed]);
        let mut outbox = Outbox::default();
        let packed = Packed::from_draft(&draft, &[changed.id], Vec::new(), &[]);
        outbox.restore(packed);
        let new_name = new.id.to_string();
        assert_eq!(
            names(&outbox),
            [
                (&*new_name, What::New, When::Now),
                ("x", What::Change, When::Later),
                ("y", What::Remove, When::Now),
            ]
        );
    }

    /// If this fails, an app can't read what an older version has saved.
    #[test]
    fn the_saved_form_stays_the_same() {
        let mut outbox = Outbox::default();
        let one = add(&mut outbox, "One");
        let command = Wish {
            is_command: true,
            ..Wish::default()
        };
        outbox.add(outgoing(None, "/todo.add Buy tea"), command, None);
        let saved = json!(outbox.pack());
        let expected = json!([{
            "about": { "id": one, "name": one, "what": "new", "when": "now", "is_open": true },
            "prompt": [{ "text": "One" }],
        }]);
        assert_eq!(saved, expected, "nobody knows whether the command has run");
        let mut outbox = Outbox::default();
        outbox.restore(serde_json::from_value(saved).unwrap());
        assert_eq!(names(&outbox), [(&*one, What::New, When::Now)]);
        assert!(!outbox.is_only_here(&one));
    }

    #[test]
    fn they_go_out_one_after_the_other() {
        let mut outbox = Outbox::default();
        let (one, two) = (add(&mut outbox, "One"), add(&mut outbox, "Two"));
        let first = outbox.deliver(None, true).unwrap();
        assert_eq!(first.about.name, one);
        assert!(outbox.deliver(None, true).is_none(), "one is on its way");
        // Nobody will ever know what has become of it, so the next one doesn't wait for that.
        let lost = Err(NotSent::Unknown("It's gone.".into()));
        assert!(matches!(
            outbox.ended(end(&first, lost)),
            Some(Ended::Stuck)
        ));
        let second = outbox.deliver(None, true).unwrap();
        assert_eq!(second.about.name, two);
        assert!(matches!(
            outbox.ended(end(&second, Ok(()))),
            Some(Ended::Arrived(sending)) if sending.name == two
        ));
        assert!(outbox.deliver(None, true).is_none());
        let empty = chat(&json!([]));
        assert_eq!(outbox.waiting(&empty), [one, two], "the chat doesn't know");
    }

    /// By the time there's a connection again, nobody would expect it any more.
    #[test]
    fn a_command_never_waits_for_a_connection() {
        let mut outbox = Outbox::default();
        let command = |outbox: &mut Outbox| {
            let outgoing = outgoing(None, "/todo.add Buy tea");
            let id = outgoing.id;
            let wish = Wish {
                is_command: true,
                ..Wish::default()
            };
            outbox.add(outgoing, wish, None);
            id
        };
        // The first one is on its way already, and the other one waits for the prompt.
        let first = command(&mut outbox);
        let going = outbox.deliver(None, true).unwrap();
        let one = add(&mut outbox, "One");
        let second = command(&mut outbox);
        let back = outbox.give_back_commands();
        let back: Vec<_> = back.iter().map(|sending| sending.id).collect();
        assert_eq!(back, [first, second]);
        assert!(outbox.ended(end(&going, Ok(()))).is_none(), "it's too late");
        assert_eq!(names(&outbox), [(&*one, What::New, When::Now)]);
        assert_eq!(outbox.deliver(None, true).unwrap().about.name, one);
    }

    #[test]
    fn what_the_user_is_changing_waits_and_so_do_the_others() {
        let mut outbox = Outbox::default();
        let (one, two) = (add(&mut outbox, "One"), add(&mut outbox, "Two"));
        let first = outbox.deliver(None, false).unwrap();
        assert_eq!(outbox.hold("another", None, false), None);
        assert_eq!(outbox.hold(&one, None, false), Some("One".into()));
        assert!(outbox.deliver(Some(&one), false).is_none());
        assert!(outbox.ended(end(&first, Ok(()))).is_none(), "it's too late");
        assert_eq!(change(&mut outbox, &one, "One?").len(), 1);
        let new = [(&*one, What::New, When::Now), (&two, What::New, When::Now)];
        assert_eq!(names(&outbox), new, "the host has never heard of them");

        // Those that were given up may still be on their way, all of them.
        let second = outbox.deliver(None, false).unwrap();
        assert_eq!(*second.prompt, "One?".into());
        assert_eq!(second.before.len(), 1);
        outbox.hold(&one, None, false);
        let third = outbox.deliver(None, false).unwrap();
        assert_eq!(third.before.len(), 2);
        drop((first, second));
        outbox.hold(&one, None, false);
        assert_eq!(outbox.deliver(None, false).unwrap().before.len(), 1);
    }

    #[test]
    fn only_the_host_can_forget_what_it_may_have() {
        let mut outbox = Outbox::default();
        let (one, two) = (add(&mut outbox, "One"), add(&mut outbox, "Two"));
        let _first = outbox.deliver(None, false).unwrap();
        outbox.connected();
        assert_eq!(change(&mut outbox, &one, "One?").len(), 1);
        assert_eq!(names(&outbox)[0].1, What::Change);
        assert!(outbox.take_back(&one, None).is_some());
        assert_eq!(names(&outbox)[0].1, What::Remove);
        assert_eq!(
            outbox.hold(&one, None, true),
            None,
            "it's gone for the user"
        );
        // This one has never gone out.
        assert_eq!(change(&mut outbox, &two, "").len(), 2);
        assert_eq!(names(&outbox).len(), 1);
    }

    #[test]
    fn a_prompt_at_the_host_goes_on_waiting_as_before() {
        let file = json!({
            "type": "resource", "label": "a.txt", "uri": "file:///a.txt",
        });
        let chat = chat(&json!([{
            "kind": "steering", "id": "x",
            "message": {
                "text": "Old", "origin": { "kind": "user" }, "model": { "id": "m" },
                "attachments": [file],
            },
        }]));
        let later = || Wish {
            when: Some(When::Later),
            ..Wish::default()
        };
        let mut outbox = Outbox::default();
        assert_eq!(outbox.hold("x", Some(&chat), true), Some("Old".into()));
        outbox.add(outgoing(Some("x"), "New"), Wish::default(), Some(&chat));
        let changed = outbox.find("x").unwrap();
        assert_eq!((changed.what, changed.when), (What::Change, When::Now));
        assert_eq!(changed.model.as_ref().unwrap().id, "m");
        assert_eq!(changed.kept.len(), 1, "the editor doesn't know it");

        let mut outbox = Outbox::default();
        outbox.add(outgoing(Some("x"), "New"), later(), Some(&chat));
        assert_eq!(names(&outbox), [("x", What::Change, When::Later)]);
        let mut outbox = Outbox::default();
        outbox.add(outgoing(Some("x"), ""), later(), Some(&chat));
        assert_eq!(names(&outbox), [("x", What::Remove, When::Now)]);
    }

    #[tokio::test]
    async fn a_delivery_ends_when_nobody_wants_it_any_more() {
        let mut outbox = Outbox::default();
        let one = add(&mut outbox, "One");
        let delivery = outbox.deliver(None, false).unwrap();
        let running = tokio::spawn(delivery.run(nowhere(), ready(()), |_| ()));
        tokio::task::yield_now().await;
        assert!(!running.is_finished(), "there's no host");
        outbox.hold(&one, None, false);
        assert!(running.await.unwrap().is_none());
        outbox.close().await;
        assert!(outbox.is_empty());
    }

    #[tokio::test]
    async fn the_user_hears_at_once_about_a_file_that_is_gone() {
        let file = File {
            path: "there/is/no/such.txt".into(),
            label: "such.txt".into(),
            is_here: true,
        };
        let prompt = Prompt {
            parts: vec![Part::File(file)],
        };
        let outgoing = Outgoing {
            prompt,
            ..outgoing(None, "")
        };
        let mut outbox = Outbox::default();
        outbox.add(outgoing, Wish::default(), None);
        let delivery = outbox.deliver(None, false).unwrap();
        let outcome = delivery.run(nowhere(), pending(), |_| ()).await.unwrap();
        let Some(Ended::Refused(sending, why)) = outbox.ended(outcome) else {
            panic!("it can't go there");
        };
        assert_eq!(sending.line, "such.txt");
        assert_eq!(why, "there/is/no/such.txt isn't there any more.");
    }
}
