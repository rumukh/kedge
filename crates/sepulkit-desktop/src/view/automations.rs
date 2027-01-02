//! The page about automations: all prompts that start by themselves, on all of the user's devices.
//!
//! It has no form for new ones. Whoever wants one tells an agent, and that one knows how to set it up.

mod change;

use std::{
    array,
    collections::HashMap,
    time::{Duration, Instant},
};

use ahp_types::common::Uri;
use gpui_kit::{
    Action as _, AnyElement, App, AppContext as _, ClickEvent, Context, Div, ElementId, Entity,
    FocusHandle, FontWeight, Global, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    Window,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        notification::Notification,
        scroll::ScrollableElement as _,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use jiff::{Timestamp, Zoned};
use sepulkit_link::{
    automations::{DefinitionExtra, difference, rank},
    client::Failure,
};
use sepulkit_transcript::safe;

pub use self::change::Change;
use super::{
    autostart::StartWithWindows,
    commands::NewAutomation,
    folder_picker::ask_for_another,
    hosts::{Changed, Hosts, Show},
    icon::Icon,
    list::{boxed, color, place, sign},
    look::Look as _,
};
use crate::{
    automations::{About, Key, Last, NO_FOLDER, Place, WayOut, go_on_in, has_stopped, said},
    devices::plain,
    folder::Folder,
    host::News,
    key::SessionKey,
    link::Link,
    sessions::State,
};

/// Whatever comes next gets closer.
const LOOK_AGAIN: Duration = Duration::from_secs(20);

/// Of a command that looks first. All of it is on the page where the user can change it.
const MOST_LINES: usize = 3;

/// Of the title of a session, in characters.
const LONGEST_TITLE: usize = 48;

const TITLE: &str = "Automations";

/// The buttons next to its name, from the first to the last.
const BUTTONS: usize = 4;
const TURN: usize = 1;
const CHANGE: usize = 2;
const REMOVE: usize = 3;

/// All buttons of a row that keep the keys. The last one is next to what it takes back.
const PLACES: usize = BUTTONS + 1;
const ASK_AGAIN: usize = BUTTONS;

/// While a host looks whether a command works.
const TRYING: &str = "Trying the command…";

pub struct AutomationsPage {
    hosts: Entity<Hosts>,
    /// They keep their places for as long as the user looks at them. Otherwise, a click could hit
    /// another one than the user means.
    order: Vec<Key>,
    /// Where the keys are in a row. They stay there when the button gets another meaning.
    places: HashMap<Key, [FocusHandle; PLACES]>,
    /// The same for the button for a new one.
    new: FocusHandle,
    /// The user has removed this one, so the keys go on to the next one.
    removed: Option<Key>,
    /// What this page has said about them. If one goes by itself, it still keeps its place: a click or a key
    /// may already be on its way there, and the next one mustn't get it.
    shown: HashMap<Key, About>,
    /// Their hosts are just doing something with these. If that can take a while, this is what the user
    /// sees.
    busy: HashMap<Key, Option<&'static str>>,
    /// What didn't work the last time.
    problem: Option<Problem>,
    autostart: Entity<StartWithWindows>,
    _clock: Task<()>,
    _subscriptions: [Subscription; 2],
}

/// It's over once something about its automation is different.
struct Problem {
    key: Key,
    text: SharedString,
    /// When somebody had changed that one last.
    modified: Option<String>,
}

fn modified(hosts: &Entity<Hosts>, key: &Key, cx: &App) -> Option<String> {
    let host = hosts.read(cx).get(&key.host);
    let entry = host.automation(&key.automation)?;
    Some(entry.modified_at.clone())
}

/// What a note has said last because the user had closed the page. If they open it again, it's there, and the note goes.
#[derive(Default)]
struct Untold(Option<Problem>);

impl Global for Untold {}

/// Says why something hasn't worked where nothing else does.
fn tell(
    hosts: &Entity<Hosts>,
    key: Key,
    title: String,
    text: SharedString,
    window: &mut Window,
    cx: &mut App,
) {
    let note = Notification::error(text.clone()).title(title);
    let note = note.id1::<Untold>(name("note", &key)).autohide(false);
    window.push_notification(note, cx);
    let modified = modified(hosts, &key, cx);
    cx.set_global(Untold(Some(Problem {
        key,
        text,
        modified,
    })));
}

impl AutomationsPage {
    pub fn open(hosts: &Entity<Hosts>, window: &mut Window, cx: &mut App) {
        let page = cx.new(|cx| Self::new(hosts.clone(), window, cx));
        window.open_dialog(cx, move |dialog, _, cx| {
            // While its host is busy with something, the button for that takes no keys, so they'd go to the dialog.
            let dialog = dialog.on_ok(|_, _, _| false);
            let dialog = dialog.width(cx.space(52.0)).child(page.clone());
            match page.read(cx).order.is_empty() {
                true => dialog.title(TITLE),
                false => dialog.title(page.read(cx).heading(cx)),
            }
        });
    }

    fn new(hosts: Entity<Hosts>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let autostart = StartWithWindows::new(window, cx);
        let subscriptions = [
            cx.observe(&autostart, |_, _, cx| cx.notify()),
            cx.subscribe(&hosts, |this, _, changed: &Changed, cx| {
                match changed.news {
                    News::Automations | News::Device => this.arrange(cx),
                    // What sessions are called, and whether they need the user.
                    News::List | News::Connection | News::Models => {}
                    _ => return,
                }
                cx.notify();
            }),
        ];
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK_AGAIN).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        let mut page = Self {
            hosts,
            order: Vec::new(),
            places: HashMap::new(),
            new: cx.focus_handle(),
            removed: None,
            shown: HashMap::new(),
            busy: HashMap::new(),
            problem: cx.default_global::<Untold>().0.take(),
            autostart,
            _clock: clock,
            _subscriptions: subscriptions,
        };
        if let Some(problem) = &page.problem {
            window.remove_notification1::<Untold>(name("note", &problem.key), cx);
        }
        page.arrange(cx);
        page
    }

    fn arrange(&mut self, cx: &App) {
        let hosts = self.hosts.read(cx).iter();
        let all = hosts.flat_map(|host| {
            let entries = host.automations.iter().flat_map(|it| &it.entries);
            entries.map(|entry| {
                let rank = (!has_stopped(entry), rank(entry));
                (rank, Key::new(&host.id, &entry.resource))
            })
        });
        let mut all: Vec<_> = all.collect();
        let is_gone = |key: &mut Key| all.iter().all(|(_, known)| known != key);
        if let Some(removed) = self.removed.take_if(is_gone) {
            self.take_out(&removed);
        }
        all.retain(|(_, key)| !self.order.contains(key));
        all.sort_by(|(a, _), (b, _)| a.cmp(b));
        self.order.extend(all.into_iter().map(|(_, key)| key));
        for key in &self.order {
            let places = self.places.entry(key.clone());
            places.or_insert_with(|| array::from_fn(|_| cx.focus_handle()));
        }
        let is_over = |it: &Problem| self.modified(&it.key, cx) != it.modified;
        if self.problem.as_ref().is_some_and(is_over) {
            self.problem = None;
        }
    }

    /// The user has removed this one, so the keys are in its row, or they come back there from the question
    /// about that. They go on to the one that comes to its place.
    fn take_out(&mut self, key: &Key) {
        let index = self.order.iter().position(|it| it == key);
        let places = self.places.remove(key);
        let (Some(index), Some(places)) = (index, places) else {
            return;
        };
        self.order.remove(index);
        match self.order.get(index).or(self.order.last()) {
            Some(next) => drop(self.places.insert(next.clone(), places)),
            None => self.new = places[REMOVE].clone(),
        }
    }

    fn modified(&self, key: &Key, cx: &App) -> Option<String> {
        modified(&self.hosts, key, cx)
    }

    /// Something has come to its end that the user wanted for this one.
    fn has_ended(&mut self, key: Key, problem: Option<SharedString>, cx: &mut Context<Self>) {
        self.busy.remove(&key);
        match problem {
            Some(text) => {
                // If the user wanted to remove it, it's still there.
                self.removed.take_if(|it| *it == key);
                let modified = self.modified(&key, cx);
                self.problem = Some(Problem {
                    key,
                    text,
                    modified,
                });
            }
            None => drop(self.problem.take_if(|it| it.key == key)),
        }
        cx.notify();
    }
}

/// What the user can do with one.
impl AutomationsPage {
    /// Asks its host for something. What's different because of that comes by itself.
    fn ask<F>(
        &mut self,
        key: Key,
        work: impl FnOnce(Link) -> F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = Result<(), Failure>> + Send + 'static,
    {
        self.ask_patiently(key, None, work, window, cx);
    }

    /// The same for something that can take a while. `doing` is what the user sees then.
    fn ask_patiently<F>(
        &mut self,
        key: Key,
        doing: Option<&'static str>,
        work: impl FnOnce(Link) -> F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = Result<(), Failure>> + Send + 'static,
    {
        let host = self.hosts.read(cx).get(&key.host);
        let Some(entry) = host.automation(&key.automation) else {
            return;
        };
        if self.busy.contains_key(&key) {
            return;
        }
        let name = format!("“{}”{}", safe::title(&entry.definition.title), host.on());
        let work = cx.background_spawn(work(host.link.clone()));
        self.busy.insert(key.clone(), doing);
        self.problem = None;
        let hosts = self.hosts.clone();
        cx.spawn_in(window, async move |this, cx| {
            let problem = work.await.err();
            let problem = problem.map(|it| SharedString::from(plain(&said(&it.to_string()))));
            let shown = this.update(cx, |this, cx| {
                this.has_ended(key.clone(), problem.clone(), cx);
            });
            if let (Err(_), Some(problem)) = (shown, problem) {
                let title = format!("The automation {name}");
                let _ = cx.update(|window, cx| tell(&hosts, key, title, problem, window, cx));
            }
        })
        .detach();
        cx.notify();
    }

    /// The user has closed the page where they've changed this one, but its host is still busy with that,
    /// and `doing` says how.
    pub fn is_saving(&mut self, key: Key, doing: &'static str, cx: &mut Context<Self>) {
        self.busy.insert(key, Some(doing));
        cx.notify();
    }

    pub fn has_saved(&mut self, key: Key, problem: Option<SharedString>, cx: &mut Context<Self>) {
        self.has_ended(key, problem, cx);
    }

    fn run(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let automation = key.automation.clone();
        let run = |link: Link| async move { link.run_automation(&automation).await };
        self.ask(key, run, window, cx);
    }

    fn turn(&mut self, key: Key, is_on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.hosts.read(cx).get(&key.host);
        let Some(entry) = host.automation(&key.automation) else {
            return;
        };
        let mut new = entry.definition.clone();
        new.enabled = is_on;
        let changes = difference(&entry.definition, new);
        let automation = key.automation.clone();
        let turn = |link: Link| async move { link.change_automation(&automation, changes).await };
        self.ask(key, turn, window, cx);
    }

    fn remove(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        if self.about(&key, cx).is_none() {
            // It has gone by itself while the user was thinking about it.
            return;
        }
        self.removed = Some(key.clone());
        let automation = key.automation.clone();
        let remove = |link: Link| async move { link.remove_automation(&automation).await };
        self.ask(key, remove, window, cx);
    }

    /// Once it goes on, it can run where this button was. If the user presses Enter once more, it does no harm at this
    /// one.
    fn go_to_next_button(&self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(places) = self.places.get(key) {
            window.focus(&places[CHANGE], cx);
        }
    }

    /// The user has put its session there, so it has stopped. Its host lets it go on after this.
    fn unarchive(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let way_out = self.about(&key, cx).and_then(|about| about.way_out);
        let Some(WayOut::Unarchive(session)) = way_out else {
            return;
        };
        self.go_to_next_button(&key, window, cx);
        let unarchive = |link: Link| async move { link.archive(&session.session, false).await };
        self.ask(key, unarchive, window, cx);
    }

    /// Its own session was deleted. If nobody knows where that has worked, the user chooses a folder first.
    fn use_new_sessions(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let way_out = self.about(&key, cx).and_then(|about| about.way_out);
        let Some(WayOut::NewSessions {
            is_chat,
            folder,
            near,
            ..
        }) = way_out
        else {
            return;
        };
        let folder = folder.as_ref().and_then(Folder::uri);
        if is_chat || folder.is_some() {
            return self.go_on_in(key, folder, window, cx);
        }
        let (hosts, host) = (self.hosts.clone(), key.host.clone());
        let chosen = move |this: &mut Self, folder, window: &mut Window, cx: &mut Context<Self>| {
            this.go_on_in(key.clone(), folder, window, cx);
        };
        ask_for_another(hosts, host, near, false, chosen, window, cx);
    }

    fn go_on_in(
        &mut self,
        key: Key,
        folder: Option<Uri>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_to_next_button(&key, window, cx);
        let host = self.hosts.read(cx).get(&key.host);
        // It may have taken the user a while to choose one.
        if let Some(refusal) = host.refusal(Instant::now()) {
            return self.has_ended(key, Some(refusal.into()), cx);
        }
        let Some(entry) = host.automation(&key.automation) else {
            return;
        };
        let has_look = DefinitionExtra::of(&entry.definition).look.is_some();
        let changes = go_on_in(entry, folder, Timestamp::now());
        let automation = key.automation.clone();
        let change = |link: Link| async move { link.change_automation(&automation, changes).await };
        self.ask_patiently(key, has_look.then_some(TRYING), change, window, cx);
    }

    /// Nothing asks in its runs, and the user doesn't want that any more.
    fn ask_again(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let Some(allowed) = self.about(&key, cx).and_then(|about| about.allowed) else {
            return;
        };
        let ask =
            |link: Link| async move { link.allow_all(&allowed.channel, false, allowed.off).await };
        self.ask(key, ask, window, cx);
    }

    fn ask_to_remove(&self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let Some(about) = self.about(key, cx) else {
            return;
        };
        let on = self.hosts.read(cx).get(&key.host).on();
        let title = format!("Remove “{}”{on}?", about.name);
        let mut text = "It doesn't start any more. The sessions of its runs stay.".to_owned();
        if about.at_work.is_some() {
            text.push_str(" The agent that's at work goes on until it's done.");
        }
        let (this, key) = (cx.weak_entity(), key.clone());
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (this, key) = (this.clone(), key.clone());
            dialog
                .title(title.clone())
                .description(text.clone())
                .show_cancel(true)
                .ok_text("Remove it")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.remove(key.clone(), window, cx));
                    true
                })
        });
    }
}

/// What the buttons of a row do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    /// Goes to the session in which its agent is at work.
    Show,
    Run,
    /// Both lead to the field for that.
    RaiseLimit,
    GiveLimit,
    Unarchive,
    NewSessions {
        /// It only needs a single one.
        once: bool,
        is_chat: bool,
        /// The user has to choose a folder for them first.
        asks: bool,
    },
    Pause,
    Resume,
    Change,
    Remove,
    AskAgain,
}

impl What {
    /// Its name in the window, and what it's called.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Show => ("show", "Show"),
            Self::Run => ("run", "Run now"),
            Self::RaiseLimit => ("limit", "Raise the limit…"),
            Self::GiveLimit => ("limit", "Give it a limit…"),
            Self::Unarchive => ("unarchive", "Take it out of the archive"),
            Self::NewSessions {
                once,
                is_chat,
                asks,
            } => {
                let label = match (once, asks) {
                    (false, _) if is_chat => "Use new chats",
                    (true, _) if is_chat => "Use a new chat",
                    (false, false) => "Use new sessions",
                    (false, true) => "Use new sessions…",
                    (true, false) => "Use a new session",
                    (true, true) => "Use a new session…",
                };
                ("new-sessions", label)
            }
            Self::Pause => ("pause", "Pause"),
            Self::Resume => ("resume", "Go on"),
            Self::Change => ("change", "Change…"),
            Self::Remove => ("remove", "Remove…"),
            Self::AskAgain => ("ask-again", "Ask again"),
        }
    }
}

impl AutomationsPage {
    fn press(&mut self, what: What, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        match what {
            What::Show => {
                let session = self.about(key, cx).and_then(|about| about.at_work);
                if let Some(session) = session {
                    self.show(session, cx);
                }
            }
            What::Run => self.run(key.clone(), window, cx),
            What::RaiseLimit | What::GiveLimit | What::Change => {
                let (page, about_limit) = (cx.weak_entity(), what != What::Change);
                Change::open(&self.hosts, &page, key, about_limit, window, cx);
            }
            What::Unarchive => self.unarchive(key.clone(), window, cx),
            What::NewSessions { .. } => self.use_new_sessions(key.clone(), window, cx),
            What::Pause => self.turn(key.clone(), false, window, cx),
            What::Resume => self.turn(key.clone(), true, window, cx),
            What::Remove => self.ask_to_remove(key, window, cx),
            What::AskAgain => self.ask_again(key.clone(), window, cx),
        }
    }

    fn show(&self, session: SessionKey, cx: &mut Context<Self>) {
        self.hosts.update(cx, |_, cx| cx.emit(Show(session)));
    }
}

/// The name of a button. Each automation has buttons of its own.
fn name(what: &str, key: &Key) -> ElementId {
    SharedString::from(format!("{what}-{}", key.id())).into()
}

fn quiet(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(cx.small())
        .text_color(cx.quiet())
        .child(text.into())
}

/// Something that needs the user, or something that doesn't work.
fn urgent(text: impl Into<SharedString>, state: State, cx: &App) -> Div {
    quiet(text, cx).text_color(color(state, cx))
}

/// Why something hasn't worked that the user has just wanted. A screen reader says it at once.
fn failure(id: ElementId, problem: &SharedString, cx: &App) -> AnyElement {
    let line = urgent(problem.clone(), State::Failed, cx)
        .id(id)
        .test_support();
    let line = line.role(Role::Alert).aria_label(problem.clone());
    line.into_any_element()
}

/// How it looks.
///
/// Debug builds copy an element with every step of making it. In one large function, all of these copies
/// would need more stack than there is.
impl AutomationsPage {
    fn about(&self, key: &Key, cx: &App) -> Option<About> {
        let host = self.hosts.read(cx).get(&key.host);
        let entry = host.automation(&key.automation)?;
        let about = About::new(entry, host, &Zoned::now());
        let problem = self.problem.as_ref().filter(|it| it.key == *key);
        // Nothing else that goes wrong is a reason to choose another one.
        let needs_folder = problem.is_some_and(|it| it.text.starts_with(NO_FOLDER));
        Some(match needs_folder {
            true => about.in_another_folder(),
            false => about,
        })
    }

    fn new_one(&self) -> Button {
        Button::new("new-automation")
            .outline()
            .small()
            .label("New automation…")
            .track_focus(&self.new)
            .on_click(|_, window, cx| {
                window.close_dialog(cx);
                window.dispatch_action(NewAutomation.boxed_clone(), cx);
            })
    }

    /// The title of the page once there are some.
    fn heading(&self, cx: &App) -> Div {
        div()
            .w_full()
            // The button that closes the page comes next.
            .pr(px(26.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(cx.space(0.7))
            .child(TITLE)
            .child(div().font_weight(FontWeight::NORMAL).child(self.new_one()))
    }

    /// What's on the page before there are any.
    fn intro(&self, cx: &App) -> AnyElement {
        let text = "An automation is a prompt that starts by itself. For example, an agent can look at \
                    the new issues every weekday at 9:00, also while this window is closed.";
        let intro = div()
            .w_full()
            .flex()
            .items_center()
            .gap(cx.space(1.2))
            .child(quiet(text, cx).flex_1().min_w_0())
            .child(div().flex_none().child(self.new_one()));
        intro.into_any_element()
    }

    fn row(
        &self,
        key: &Key,
        about: &About,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (host, now) = (self.hosts.read(cx).get(&key.host), Instant::now());
        let (is_there, refusal) = (host.is_there(now), host.refusal(now));
        let mark = mark(about, is_there, cx);
        let buttons = match refusal {
            Some(refusal) => quiet(refusal, cx).into_any_element(),
            None => self.buttons(key, about, window, cx),
        };
        let mut lines = vec![self.head(key, about, Some(buttons), cx)];
        lines.extend(self.lines(key, about, cx));
        let doing = self.busy.get(key).copied().flatten();
        lines.extend(doing.map(|doing| quiet(doing, cx).into_any_element()));
        if let Some(problem) = self.problem.as_ref().filter(|it| it.key == *key) {
            lines.push(failure(name("problem", key), &problem.text, cx));
        }
        Self::framed(mark, lines, cx)
    }

    /// One that has gone by itself. It takes as much room as before, so nothing else moves.
    fn gone(
        &self,
        key: &Key,
        about: &About,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut places = self.places[key].iter();
        if places.any(|place| place.is_focused(window)) {
            window.focus(&self.new, cx);
        }
        let host = self.hosts.read(cx).get(&key.host);
        let farewell = about.farewell(&key.automation, host);
        let about = about.clone().gone();
        let mut lines = self.lines(key, &about, cx);
        // That was what it was doing, or when it comes next.
        lines[0] = quiet(farewell, cx).into_any_element();
        lines.insert(0, self.head(key, &about, None, cx));
        Self::framed(mark(&about, false, cx), lines, cx)
    }

    fn framed(mark: AnyElement, lines: Vec<AnyElement>, cx: &App) -> AnyElement {
        let lines = div().flex_1().min_w_0().flex().flex_col().children(lines);
        let row = div()
            .w_full()
            .py(cx.space(0.8))
            .border_t_1()
            .border_color(cx.theme().border)
            .flex()
            .gap(cx.space(0.5))
            .child(mark)
            .child(lines);
        row.into_any_element()
    }

    /// Its name, when it starts, and what the user can do with it, or why that's nothing at the moment. In a
    /// narrow window, that goes below the name.
    fn head(&self, key: &Key, about: &About, buttons: Option<AnyElement>, cx: &App) -> AnyElement {
        let head = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(cx.space(0.7))
            .child(self.title(key, about, cx))
            .children(buttons);
        head.into_any_element()
    }

    fn title(&self, key: &Key, about: &About, cx: &App) -> AnyElement {
        let host = self.hosts.read(cx).get(&key.host);
        let place = host.place().map(|name| place(name, cx));
        let note = about.note.map(|note| {
            let color = match about.state {
                State::Asks | State::Failed => color(about.state, cx),
                _ => cx.quiet(),
            };
            div().text_color(color).child(note)
        });
        let name = div().max_w_full().font_weight(FontWeight::SEMIBOLD);
        let title = div()
            .flex_1()
            .min_w(cx.space(16.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(cx.space(0.7))
            .child(name.child(about.name.clone()))
            .children(place)
            .child(div().max_w_full().child(about.when.clone()))
            .children(note);
        title.into_any_element()
    }

    fn buttons(
        &self,
        key: &Key,
        about: &About,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // At its limit, or without its session, it couldn't run now.
        let first = match (&about.at_work, &about.way_out) {
            (Some(_), _) => What::Show,
            (None, Some(WayOut::RaiseLimit)) => What::RaiseLimit,
            (None, Some(WayOut::GiveLimit)) => What::GiveLimit,
            (None, Some(WayOut::Unarchive(_))) => What::Unarchive,
            (
                None,
                Some(WayOut::NewSessions {
                    is_chat,
                    folder,
                    once,
                    ..
                }),
            ) => What::NewSessions {
                once: *once,
                is_chat: *is_chat,
                asks: folder.is_none() && !is_chat,
            },
            (None, Some(WayOut::GoOn) | None) => What::Run,
        };
        let turn = match about.is_on {
            true => Some(What::Pause),
            false => about.can_go_on.then_some(What::Resume),
        };
        // Whoever comes here because it has stopped wants it to go on.
        let main = match about.way_out {
            Some(WayOut::GoOn) => What::Resume,
            _ => first,
        };
        let places = &self.places[key];
        // What's only for once has nothing to go on with while it's at work.
        if turn.is_none() && places[TURN].is_focused(window) {
            window.focus(&places[0], cx);
        }
        // That button goes once it asks again. If the user presses Enter once more, it does no harm here.
        if about.allowed.is_none() && places[ASK_AGAIN].is_focused(window) {
            window.focus(&places[CHANGE], cx);
        }
        let all: [_; BUTTONS] = [Some(first), turn, Some(What::Change), Some(What::Remove)];
        let all = all.into_iter().zip(places);
        let is_busy = self.busy.contains_key(key);
        let all = all.filter_map(|(what, place)| {
            let what = what?;
            let button = self.button(key, about, what, what == main, place, cx);
            // A question only gives the keys back to its button a moment after it has closed. While the host is still
            // busy with the answer, the button is locked, and then it takes no keys. So this does it instead.
            let stands_in = is_busy && !place.is_focused(window);
            let around = div().when(stands_in, |it| it.track_focus(place));
            Some(around.child(button))
        });
        let all: Vec<_> = all.collect();
        let buttons = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(cx.space(0.2))
            .children(all);
        buttons.into_any_element()
    }

    fn button(
        &self,
        key: &Key,
        about: &About,
        what: What,
        is_framed: bool,
        place: &FocusHandle,
        cx: &mut Context<Self>,
    ) -> Button {
        let (id, label) = what.names();
        let pressed = {
            let (key, place) = (key.clone(), place.clone());
            cx.listener(move |this, click: &ClickEvent, window, cx| {
                // Without this, they'd only be there after a key, and not after a click.
                window.focus(&place, cx);
                // After the first click of two, the button does the opposite.
                if click.click_count() == 1 {
                    this.press(what, &key, window, cx);
                }
            })
        };
        let button = Button::new(name(id, key))
            .xsmall()
            .label(label)
            .accessibility_label(format!("{label}: {}", about.name))
            .disabled(self.busy.contains_key(key))
            .track_focus(place)
            .on_click(pressed);
        match is_framed {
            true => button.outline(),
            false => button.ghost(),
        }
    }

    /// Everything below its name.
    fn lines(&self, key: &Key, about: &About, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let allowed = self.allowed(key, about, cx);
        let line = |text: &String| quiet(text.clone(), cx).into_any_element();
        let mut lines = Vec::new();
        lines.extend(about.now.as_ref().map(|(state, text)| match state {
            State::Asks | State::Failed => urgent(text.clone(), *state, cx).into_any_element(),
            _ => line(text),
        }));
        let place = Some(&about.place).filter(|place| !place.start.is_empty());
        lines.extend(place.map(|place| Self::place(key, place, cx)));
        lines.extend(about.look.as_ref().map(|look| Self::look(look, cx)));
        lines.extend(about.looked.as_ref().map(line));
        lines.extend(allowed);
        lines.extend(about.last.as_ref().map(|last| Self::last(key, last, cx)));
        lines.extend(about.left_out.as_ref().map(line));
        lines.extend(Some(&about.costs).filter(|it| !it.is_empty()).map(line));
        lines
    }

    /// That nothing asks in its runs. Whoever may change that finds the way back next to it.
    fn allowed(&self, key: &Key, about: &About, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = SharedString::from(about.allowed.as_ref()?.text.clone());
        let host = self.hosts.read(cx).get(&key.host);
        let is_gone = host.automation(&key.automation).is_none();
        let can_change = !is_gone && host.refusal(Instant::now()).is_none();
        let color = match is_gone {
            true => cx.quiet(),
            false => cx.theme().warning,
        };
        let ask = &self.places[key][ASK_AGAIN];
        let ask = can_change.then(|| self.button(key, about, What::AskAgain, true, ask, cx));
        let sign = div().flex_none().h(cx.space(1.4)).flex().items_center();
        let words = div()
            .id(name("allows-all", key))
            .test_support()
            .role(Role::Label)
            .aria_label(text.clone())
            .max_w_full()
            .flex()
            .gap(cx.space(0.35))
            .text_color(color)
            .child(sign.child(Icon::Warning.show(cx.space(1.0), color)))
            .child(div().min_w_0().child(text));
        let line = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(cx.space(0.4))
            .text_size(cx.small())
            .child(words)
            .children(ask);
        Some(line.into_any_element())
    }

    fn link(id: &str, key: &Key, session: &SessionKey, label: &str, cx: &Context<Self>) -> Button {
        let session = session.clone();
        let pressed = cx.listener(move |this, click: &ClickEvent, _, cx| {
            // The first click of two may have been for a button that was here.
            if click.click_count() == 1 {
                this.show(session.clone(), cx);
            }
        });
        Button::new(name(id, key))
            .link()
            .small()
            .label(label.to_owned())
            .on_click(pressed)
    }

    fn place(key: &Key, place: &Place, cx: &Context<Self>) -> AnyElement {
        let Some((session, title)) = &place.session else {
            let end = place.end.map(|end| format!(", {end}"));
            let text = format!("{}{}", place.start, end.unwrap_or_default());
            return quiet(text, cx).into_any_element();
        };
        let title = safe::short(title, LONGEST_TITLE);
        let session = Self::link("session", key, session, &title, cx);
        // No line begins with a comma.
        let session = div().flex().items_center().child(session);
        let session = session.children(place.end.map(|_| ","));
        let line = quiet(place.start.trim_end().to_owned(), cx)
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(cx.space(0.25))
            .child(session)
            .children(place.end);
        line.into_any_element()
    }

    fn look(look: &str, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let command = div()
            .max_w_full()
            .px(cx.space(0.4))
            .py(cx.space(0.1))
            .rounded(theme.radius)
            .bg(theme.muted)
            .font_family(theme.mono_font_family.clone())
            .text_size(cx.smaller())
            .line_clamp(MOST_LINES)
            .child(look.to_owned());
        div().w_full().flex().child(command).into_any_element()
    }

    fn last(key: &Key, last: &Last, cx: &Context<Self>) -> AnyElement {
        let session = last.session.as_ref();
        let show = session.map(|session| Self::link("last", key, session, "Show", cx));
        let line = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(cx.space(0.4))
            .text_size(cx.small())
            .child(div().max_w_full().child(last.text.clone()))
            .children(show);
        line.into_any_element()
    }

    /// Whoever has just updated this computer may wonder where the ones of another device are. The same
    /// goes for a device that hasn't been there since this window was opened.
    fn without(&self, cx: &App) -> Vec<AnyElement> {
        let (hosts, now) = (self.hosts.read(cx).iter(), Instant::now());
        let lines = hosts.filter_map(|host| {
            let text = match (host.is_there(now), host.refusal(now)) {
                (true, _) if host.lacks_automations => format!(
                    "Sepulkit{} is too old for automations. Update it in the settings, under “Other \
                     devices”.",
                    host.on()
                ),
                (false, Some(refusal)) if host.automations.is_none() => {
                    format!("{refusal} So its automations are missing here.")
                }
                _ => return None,
            };
            let line = quiet(text, cx).pt(cx.space(0.6));
            Some(line.into_any_element())
        });
        lines.collect()
    }

    /// What happens after a restart of this computer, if it has some.
    fn restart(&self, cx: &App) -> Option<AnyElement> {
        if !self.order.iter().any(|key| key.host.is_here()) {
            return None;
        }
        let line = StartWithWindows::line(
            &self.autostart,
            "After a restart of this computer, automations only run once Sepulkit is open.",
            "After a restart of this computer, automations run as soon as you've signed in.",
            cx,
        )?;
        let around = div()
            .w_full()
            .pt(cx.space(0.8))
            .border_t_1()
            .border_color(cx.theme().border);
        Some(around.child(line).into_any_element())
    }
}

/// What an automation is doing, as a sign. The list has the same ones for sessions. If its device isn't
/// there, that's only what was so the last time.
fn mark(about: &About, is_there: bool, cx: &App) -> AnyElement {
    let mark = match about.state {
        State::Quiet => {
            let icon = match about.is_on {
                true => Icon::Clock,
                false => Icon::Pause,
            };
            icon.show(cx.space(1.0), cx.quiet()).into_any_element()
        }
        state => sign(state, cx.space(0.55), color(state, cx)),
    };
    // As high as the buttons next to the name.
    let mark = div()
        .flex_none()
        .h(cx.space(1.6))
        .flex()
        .items_center()
        .child(boxed(mark, cx));
    match is_there {
        true => mark.into_any_element(),
        false => mark.opacity(0.4).into_any_element(),
    }
}

impl Render for AutomationsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keys = self.order.clone();
        let mut rows = Vec::new();
        if keys.is_empty() {
            rows.push(self.intro(cx));
        }
        for key in keys {
            let about = match self.about(&key, cx) {
                Some(about) => {
                    rows.push(self.row(&key, &about, window, cx));
                    about
                }
                None => {
                    let Some(about) = self.shown.remove(&key) else {
                        continue;
                    };
                    rows.push(self.gone(&key, &about, window, cx));
                    about
                }
            };
            self.shown.insert(key, about);
        }
        rows.extend(self.restart(cx));
        rows.extend(self.without(cx));
        // A dialog begins below a tenth of the window. If it were too high for the rest, it would move up with
        // every new line, and a click would hit another button. So it's never that high.
        let around = px(56.0) + cx.space(2.0);
        let most = window.viewport_size().height * 0.9 - around;
        let page = div()
            .id("automations-page")
            .test_support()
            .role(Role::Group)
            .aria_label(TITLE)
            .w_full()
            .max_h(most)
            // Room for the frame around the button that has the keys, and for the bar.
            .pl(px(4.0))
            .pr(px(16.0))
            .flex()
            .flex_col()
            .text_size(cx.theme().font_size)
            .children(rows)
            .overflow_y_scrollbar();
        div().ml(px(-4.0)).mr(px(-16.0)).child(page)
    }
}
