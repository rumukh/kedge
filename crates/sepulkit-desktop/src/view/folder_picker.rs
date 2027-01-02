//! Finds a folder on the computer of a host: one that somebody has worked in before, or any other
//! one by its path.
//!
//! The host looks at the disk, so it's the same for this computer and for others.

use std::{path::PathBuf, pin::pin, time::Duration};

use ahp_types::common::Uri;
use futures_util::future::{Either, select};
use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncApp, Context, Div, Entity, EventEmitter, Focusable as _,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions,
    Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, UniformListScrollHandle, WeakEntity, Window,
    base::TestSupportExt as _,
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        input::{Input, InputEvent, InputState},
        scroll::Scrollbar,
    },
    div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};
use sepulkit_link::files;

use super::{
    commands,
    files::choose,
    hosts::{Changed, Hosts},
    icon::Icon,
    look::Look as _,
};
use crate::{
    folder::{Folder, Paths, Workplace},
    host::{Host, News},
    key::HostId,
    work::{NoFolder, find_folder_here},
};

/// So many rows fit without scrolling.
const SHOWN: usize = 7;

/// A row, as a multiple of the font's size.
const ROW: f32 = 2.5;

/// If the host is faster than this, the rows from before stay until then. Otherwise, everything
/// would flicker.
const PATIENCE: Duration = Duration::from_millis(400);

/// The user has found this folder, or doesn't want any.
pub struct Picked(pub Workplace);

#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// None at all.
    Chat,
    /// Somebody has worked in it before.
    Recent(Folder),
    /// The folder that the user has entered.
    Entered(String),
    /// A folder in there.
    Inside(String),
}

/// A folder that the user has entered on the way to the one that they want.
struct Inside {
    /// As the user has written it.
    path: String,
    /// What the host was asked for. The same path can mean another folder once a device has said where its
    /// user is at home.
    uri: Option<Uri>,
    names: Names,
}

/// The folders in it.
enum Names {
    Coming {
        is_slow: bool,
        _task: Task<()>,
    },
    Known(Vec<String>),
    /// For this reason.
    Unknown(SharedString),
}

pub struct FolderPicker {
    hosts: Entity<Hosts>,
    host: HostId,
    search: Entity<InputState>,
    /// The latest first.
    recent: Vec<Folder>,
    inside: Option<Inside>,
    rows: Vec<Row>,
    /// Whether the user can also do without a folder.
    offers_chat: bool,
    /// The row that Enter takes, if the user has gone there. Otherwise, see [`first_choice`].
    selected: Option<usize>,
    /// Why what the user wanted isn't a folder.
    problem: Option<SharedString>,
    taking: Option<Taking>,
    scroll: UniformListScrollHandle,
    _subscriptions: [Subscription; 2],
}

/// The host makes sure that there is such a folder.
struct Taking {
    is_slow: bool,
    _task: Task<()>,
}

impl EventEmitter<Picked> for FolderPicker {}

/// Asks where the agent should work from now on. If the folder from before isn't there any more, the user starts
/// next to it. Without a folder, it's a chat from then on. If it `is_chat` already, that's only for one whose own folder
/// isn't there any more.
pub fn ask_for_another<T: 'static>(
    hosts: Entity<Hosts>,
    host: HostId,
    missing: Option<Folder>,
    is_chat: bool,
    chosen: impl Fn(&mut T, Option<Uri>, &mut Window, &mut Context<T>) + 'static,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    let on = hosts.read(cx).get(&host).on();
    let title = format!("Where should the agent work now{on}?");
    let picker = cx.new(|cx| FolderPicker::new(hosts, host, window, cx));
    if !is_chat || missing.is_some() {
        picker.update(cx, |picker, cx| picker.offer_chat(cx));
    }
    // It ends with the picker.
    cx.subscribe_in(
        &picker,
        window,
        move |this, _, Picked(place), window, cx| {
            window.close_dialog(cx);
            match place {
                Workplace::Chat => chosen(this, None, window, cx),
                Workplace::Folder(folder) => {
                    if let Some(folder) = folder.uri() {
                        chosen(this, Some(folder), window, cx);
                    }
                }
            }
        },
    )
    .detach();
    let shown = picker.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let width = cx.space(44.0);
        let title = title.clone();
        // Otherwise, Enter would close it, and not go into a folder.
        let dialog = dialog.on_ok(|_, _, _| false);
        dialog.title(title).width(width).child(shown.clone())
    });
    // This moves the keys, and the dialog has to know by then where they were before it.
    // Next to the folder of a chat, there are only those of others.
    if let Some(missing) = missing.filter(|_| !is_chat) {
        picker.update(cx, |picker, cx| picker.look_beside(&missing, window, cx));
    }
}

impl FolderPicker {
    pub fn new(
        hosts: Entity<Hosts>,
        host: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Find a folder, or enter the path of another one")
        });
        let subscriptions = [
            cx.subscribe(&hosts, |this, _, changed: &Changed, cx| {
                if changed.host != this.host {
                    return;
                }
                match changed.news {
                    News::List => {
                        this.recent = this.host(cx).sessions.folders();
                        this.arrange(cx);
                    }
                    News::Connection | News::Device => this.arrange(cx),
                    _ => {}
                }
            }),
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::Change => this.entered(cx),
                InputEvent::PressEnter { .. } => this.take_selected(window, cx),
                _ => {}
            }),
        ];
        let mut picker = Self {
            hosts,
            host: host.clone(),
            search,
            recent: Vec::new(),
            inside: None,
            rows: Vec::new(),
            offers_chat: false,
            selected: None,
            problem: None,
            taking: None,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        picker.look_at(host, cx);
        picker
    }

    /// The user can also say that they don't want any folder.
    pub fn offer_chat(&mut self, cx: &mut Context<Self>) {
        self.offers_chat = true;
        self.arrange(cx);
    }

    /// Goes on with the folders of another host.
    pub fn set_host(&mut self, host: HostId, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.look_at(host, cx);
    }

    /// The user has decided. A folder that's only found after that doesn't count any more.
    pub fn stop_looking(&mut self, cx: &mut Context<Self>) {
        if self.taking.take().is_some() {
            cx.notify();
        }
    }

    /// Starts next to this folder, which may have got another name.
    pub fn look_beside(&mut self, folder: &Folder, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(above) = self.host(cx).paths.above(folder.as_str()) {
            self.go_to(&above, window, cx);
        }
    }

    fn look_at(&mut self, host: HostId, cx: &mut Context<Self>) {
        self.host = host;
        self.recent = self.host(cx).sessions.folders();
        self.inside = None;
        self.entered(cx);
    }

    fn host<'a>(&self, cx: &'a App) -> &'a Host {
        self.hosts.read(cx).get(&self.host)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let search = self.search.focus_handle(cx);
        window.focus(&search, cx);
    }

    /// Windows puts quotes around a path when somebody copies it.
    fn text(&self, cx: &App) -> String {
        let text = self.search.read(cx).value();
        text.trim_start().trim_matches('"').to_owned()
    }

    fn entered(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.problem = None;
        self.taking = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.arrange(cx);
    }

    /// Finds the rows for what the user has entered.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let paths = self.host(cx).paths.clone();
        // On a device on which nobody has worked yet, the home folder is a good start.
        let is_unknown = !self.host.is_here() && self.recent.is_empty() && text.is_empty();
        match paths.split(&text) {
            Some((folder, start)) => self.look_into(folder, start, &paths, cx),
            None if is_unknown => self.look_into("~", "", &paths, cx),
            None => {
                self.inside = None;
                let fitting = self.recent.iter().filter(|it| has_words(it, &text));
                self.rows = fitting.cloned().map(Row::Recent).collect();
            }
        }
        let has_chats = self.offers_chat && self.host(cx).has_chats() != Some(false);
        self.rows.retain(|row| *row != Row::Chat);
        if has_chats && is_about_chats(&text) {
            self.rows.insert(0, Row::Chat);
        }
        let last = self.rows.len().saturating_sub(1);
        self.selected = self.selected.map(|selected| selected.min(last));
        cx.notify();
    }

    /// The row that Enter takes, if there's one.
    fn selected(&self, cx: &App) -> Option<usize> {
        let first = || first_choice(&self.rows, &self.text(cx));
        let selected = self.selected.unwrap_or_else(first);
        (selected < self.rows.len()).then_some(selected)
    }

    /// Shows the folders in this one that start like this.
    fn look_into(&mut self, folder: &str, start: &str, paths: &Paths, cx: &mut Context<Self>) {
        let uri = paths.uri_to_list(folder);
        let is_same = |inside: &mut Inside| inside.path == folder && inside.uri == uri;
        let inside = self.inside.take_if(is_same).unwrap_or_else(|| Inside {
            path: folder.to_owned(),
            names: self.ask_for_names(uri.clone(), cx),
            uri,
        });
        match &inside.names {
            Names::Known(names) => {
                let entered = !self.text(cx).is_empty();
                self.rows = rows_in(folder, names, start, entered, paths);
            }
            Names::Coming { is_slow: false, .. } => {}
            Names::Coming { is_slow: true, .. } | Names::Unknown(_) => self.rows.clear(),
        }
        self.inside = Some(inside);
    }

    fn ask_for_names(&self, folder: Option<Uri>, cx: &mut Context<Self>) -> Names {
        let Some(uri) = folder else {
            return Names::Unknown("This isn't a path.".into());
        };
        let link = self.host(cx).link.clone();
        let ask = cx.background_spawn(async move { link.folders_in(&uri).await });
        let task = cx.spawn(async move |this, cx| {
            let slow = |this: &mut Self| {
                if let Some(Inside {
                    names: Names::Coming { is_slow, .. },
                    ..
                }) = &mut this.inside
                {
                    *is_slow = true;
                }
            };
            let names = patiently(ask, slow, &this, cx).await;
            let _ = this.update(cx, |this, cx| {
                let names = match names {
                    Ok(names) => Names::Known(names),
                    Err(problem) => Names::Unknown(this.explain(problem, cx)),
                };
                if let Some(inside) = &mut this.inside {
                    inside.names = names;
                }
                this.arrange(cx);
            });
        });
        Names::Coming {
            is_slow: false,
            _task: task,
        }
    }

    fn explain(&self, problem: NoFolder, cx: &App) -> SharedString {
        match problem {
            NoFolder::Nothing => format!("There's no such folder{}.", self.host(cx).on()).into(),
            NoFolder::File => "This is a file. Enter the folder it's in.".into(),
            NoFolder::Unknown(problem) => problem.into(),
        }
    }

    /// Whether the rows show what the user has entered. Otherwise, they're still the ones from
    /// before.
    fn is_current(&self) -> bool {
        let inside = self.inside.as_ref();
        inside.is_none_or(|inside| matches!(inside.names, Names::Known(_)))
    }

    fn select(&mut self, is_next: bool, cx: &mut Context<Self>) {
        let selected = match (self.selected(cx), is_next) {
            (None, _) => 0,
            (Some(at), true) => (at + 1).min(self.rows.len().saturating_sub(1)),
            (Some(at), false) => at.saturating_sub(1),
        };
        self.selected = Some(selected);
        self.scroll
            .scroll_to_item(selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn take_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.selected(cx).and_then(|it| self.rows.get(it)).cloned();
        match row.filter(|_| self.is_current()) {
            Some(row) => self.take_row(row, window, cx),
            None => self.take_text(&self.text(cx), cx),
        }
    }

    fn take_row(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        match row {
            Row::Chat => cx.emit(Picked(Workplace::Chat)),
            Row::Entered(path) => self.take_text(&path, cx),
            Row::Recent(folder) => {
                let host = self.host(cx);
                match host.id.is_here() || host.is_connected() {
                    true => self.take_text(folder.as_str(), cx),
                    // Somebody has worked in it, so most likely it's still there. The device isn't,
                    // but that's no reason to wait.
                    false => cx.emit(Picked(Workplace::Folder(folder))),
                }
            }
            Row::Inside(name) => {
                let folder = self.inside.as_ref().map_or("~", |inside| &inside.path);
                let path = self.host(cx).paths.enter(folder, &name);
                self.go_to(&path, window, cx);
            }
        }
    }

    fn go_to(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |search, cx| {
            search.set_value(path.to_owned(), window, cx);
        });
        self.focus(window, cx);
        self.entered(cx);
    }

    fn take_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.trim_end();
        if text.is_empty() {
            return;
        }
        let paths = &self.host(cx).paths;
        match paths.entered(text).filter(|_| paths.is_path(text)) {
            Some(uri) => self.look_for(uri, cx),
            None => {
                self.problem = Some(self.nothing_found(cx));
                cx.notify();
            }
        }
    }

    fn nothing_found(&self, cx: &App) -> SharedString {
        let example = self.host(cx).paths.example();
        format!("Nothing found. Enter the whole path, for example {example}.").into()
    }

    /// One that the user has found on this computer in another way.
    pub fn take(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.look_for(files::uri(&folder), cx);
    }

    /// Takes it, if it's a folder.
    fn look_for(&mut self, uri: Uri, cx: &mut Context<Self>) {
        self.problem = None;
        let (is_here, link) = (self.host.is_here(), self.host(cx).link.clone());
        let ask = cx.background_spawn(async move {
            match is_here {
                // The host may not be there yet, but the disk is.
                true => find_folder_here(&uri),
                false => link.find_folder(&uri).await,
            }
        });
        let task = cx.spawn(async move |this, cx| {
            let slow = |this: &mut Self| {
                if let Some(taking) = &mut this.taking {
                    taking.is_slow = true;
                }
            };
            let found = patiently(ask, slow, &this, cx).await;
            let _ = this.update(cx, |this, cx| {
                this.taking = None;
                let paths = &this.host(cx).paths;
                match found.and_then(|uri| paths.folder(&uri).ok_or(NoFolder::Nothing)) {
                    Ok(folder) => cx.emit(Picked(Workplace::Folder(folder))),
                    Err(problem) => this.problem = Some(this.explain(problem, cx)),
                }
                cx.notify();
            });
        });
        self.taking = Some(Taking {
            is_slow: false,
            _task: task,
        });
        cx.notify();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The dialog of this system only shows the disks of this computer.
        if !self.host.is_here() {
            let home = self.host(cx).paths.enter("", "~");
            return self.go_to(&home, window, cx);
        }
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Work in this folder".into()),
        };
        let folders = choose(options, cx);
        cx.spawn(async move |this, cx| {
            if let Some(folder) = folders.await.into_iter().next() {
                let _ = this.update(cx, |this, cx| this.take(folder, cx));
            }
        })
        .detach();
    }
}

/// Waits for an answer. If that takes a while, the picker hears about it.
async fn patiently<T: 'static>(
    answer: Task<T>,
    slow: impl FnOnce(&mut FolderPicker),
    this: &WeakEntity<FolderPicker>,
    cx: &mut AsyncApp,
) -> T {
    let mut answer = pin!(answer);
    let patience = cx.background_executor().timer(PATIENCE);
    match select(&mut answer, patience).await {
        Either::Left((answer, _)) => answer,
        Either::Right(((), _)) => {
            let _ = this.update(cx, |this, cx| {
                slow(this);
                this.arrange(cx);
            });
            answer.await
        }
    }
}

/// Whether that could mean that they don't want any folder.
fn is_about_chats(text: &str) -> bool {
    const NAMES: [&str; 3] = ["no folder", "chat", "nothing"];
    let text = text.trim().to_lowercase();
    NAMES.iter().any(|name| name.starts_with(&text))
}

/// The row that Enter takes at first. Nobody should begin to work on a project without it by mistake, also not if its
/// folder only comes a moment later. So it isn't "No folder", unless they've looked for that and nothing else fits.
fn first_choice(rows: &[Row], text: &str) -> usize {
    let is_chat = rows.first() == Some(&Row::Chat);
    usize::from(is_chat && (rows.len() > 1 || text.is_empty()))
}

/// Whether all of these words are somewhere in the path.
fn has_words(folder: &Folder, words: &str) -> bool {
    let path = folder.as_str().to_lowercase();
    let mut words = words.split_whitespace();
    words.all(|word| path.contains(&word.to_lowercase()))
}

/// What there's to choose from in a folder. `start` is what the user has written of a name in it.
fn rows_in(
    folder: &str,
    names: &[String],
    start: &str,
    is_entered: bool,
    paths: &Paths,
) -> Vec<Row> {
    let whole = match start {
        "" => Some(folder.to_owned()),
        _ => names
            .iter()
            .find(|name| paths.is_same(name, start))
            .map(|name| format!("{folder}{name}")),
    };
    // The drives of Windows aren't in a folder.
    let whole = whole.filter(|_| is_entered && !(start.is_empty() && paths.is_above_all(folder)));
    let entered = whole.map(Row::Entered);
    let start = start.to_lowercase();
    // Nobody looks for these, unless they know the name.
    let is_hidden = |name: &str| name.starts_with(['.', '$']);
    let mut inside: Vec<&String> = names
        .iter()
        .filter(|name| name.to_lowercase().contains(&start))
        .filter(|name| !is_hidden(name) || is_hidden(&start))
        .collect();
    inside.sort_by_key(|name| !name.to_lowercase().starts_with(&start));
    let inside = inside.into_iter().cloned().map(Row::Inside);
    entered.into_iter().chain(inside).collect()
}

/// How it looks.
impl FolderPicker {
    fn field(&self, cx: &mut Context<Self>) -> Div {
        let text = self.text(cx);
        let paths = &self.host(cx).paths;
        let above = paths
            .split(&text)
            .and_then(|(folder, _)| paths.above(folder));
        let up = above.map(|above| {
            Button::new("up")
                .ghost()
                .xsmall()
                .tab_stop(false)
                .icon(Icon::Up.in_button())
                .tooltip("To the folder above")
                .on_click(cx.listener(move |this, _, window, cx| this.go_to(&above, window, cx)))
        });
        let input = Input::new(&self.search)
            .appearance(false)
            .prefix(Icon::Search.show(cx.space(1.1), cx.quiet()));
        div()
            .flex_none()
            .p(cx.space(0.5))
            .pr(cx.space(0.7))
            .flex()
            .items_center()
            .gap(cx.space(0.5))
            .child(div().flex_1().min_w_0().child(input))
            .children(up)
            .child(
                Button::new("browse")
                    .outline()
                    .small()
                    .label("Browse…")
                    .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
            )
    }

    pub fn has_rows(&self) -> bool {
        !self.rows.is_empty()
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(index) else {
            return div().into_any_element();
        };
        let line = match row {
            Row::Chat => {
                let about = "Only ask something. The agent gets an empty folder.";
                line_with(Icon::Chats, "No folder", Some(about.to_owned()), cx)
            }
            Row::Recent(folder) => line(folder.name(), Some(self.host(cx).paths.show(folder)), cx),
            Row::Entered(path) => {
                let trimmed = path.trim_end_matches(['/', '\\']);
                let path = if trimmed.is_empty() { path } else { trimmed };
                line("Work in this folder", Some(path.to_owned()), cx)
            }
            Row::Inside(name) => {
                let into = Icon::Right.show(cx.space(0.9), cx.quiet());
                line(name, None, cx).child(div().flex_1()).child(into)
            }
        };
        let theme = cx.theme();
        let row = row.clone();
        div()
            .id(("found", index))
            .test_support()
            .h(cx.space(ROW))
            .w_full()
            .px(cx.space(0.5))
            .flex()
            .items_center()
            .rounded(theme.radius)
            .map(|it| match self.selected(cx) == Some(index) {
                true => it.bg(theme.list_active),
                false => it.hover(|it| it.bg(theme.list_hover)),
            })
            .child(line)
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.is_current() {
                    this.take_row(row.clone(), window, cx);
                }
            }))
            .into_any_element()
    }

    /// What there's to say, and whether something is wrong.
    fn word(&self, cx: &App) -> Option<(SharedString, bool)> {
        if let Some(problem) = &self.problem {
            return Some((problem.clone(), true));
        }
        let is_coming =
            |inside: &Inside| matches!(inside.names, Names::Coming { is_slow: true, .. });
        let is_slow = self.inside.as_ref().is_some_and(is_coming)
            || self.taking.as_ref().is_some_and(|taking| taking.is_slow);
        if is_slow {
            let host = self.host(cx);
            let away = host.refusal(std::time::Instant::now());
            let word = away.unwrap_or_else(|| format!("Looking{}…", host.on()));
            return Some((word.into(), false));
        }
        if let Some(Names::Unknown(why)) = self.inside.as_ref().map(|inside| &inside.names) {
            return Some((why.clone(), false));
        }
        let is_nothing = self.rows.is_empty() && self.is_current() && !self.text(cx).is_empty();
        is_nothing.then(|| match self.inside {
            Some(_) => ("Nothing in there is called that.".into(), false),
            None => (self.nothing_found(cx), false),
        })
    }
}

/// A folder in one line.
pub fn line(name: &str, path: Option<String>, cx: &App) -> Div {
    line_with(Icon::Folder, name, path, cx)
}

/// The same for something that isn't one. `about` is less important than its name.
pub fn line_with(icon: Icon, name: &str, about: Option<String>, cx: &App) -> Div {
    let about = about.map(|about| {
        div()
            .min_w_0()
            .truncate()
            .text_size(cx.small())
            .text_color(cx.quiet())
            .child(about)
    });
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(cx.space(0.6))
        .child(icon.show(cx.space(1.15), cx.quiet()))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(name.to_owned()),
        )
        .children(about)
}

impl Render for FolderPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_keys = self.search.focus_handle(cx).is_focused(window);
        let count = self.rows.len();
        let height = cx.space(ROW) * count.min(SHOWN) as f32;
        let margin = cx.space(0.4);
        let rows = uniform_list(
            "folders",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let rows = range.map(|index| {
                    let row = this.row(index, cx);
                    div().w_full().px(margin).child(row)
                });
                rows.collect()
            }),
        );
        let bar = div()
            .absolute()
            .inset_0()
            .left_auto()
            .w(px(12.0))
            .child(Scrollbar::vertical(&self.scroll));
        let field = self.field(cx);
        let word = self.word(cx);
        let theme = cx.theme();
        let word = word.map(|(word, is_problem)| {
            div()
                .flex_none()
                .px(cx.space(0.9))
                .py(cx.space(0.6))
                .text_size(cx.small())
                .text_color(match is_problem {
                    true => theme.danger,
                    false => cx.quiet(),
                })
                .child(word)
        });
        let has_more = count > 0 || word.is_some();
        div()
            .w_full()
            .key_context(commands::START)
            .on_action(cx.listener(|this, _: &commands::Previous, _, cx| this.select(false, cx)))
            .on_action(cx.listener(|this, _: &commands::Next, _, cx| this.select(true, cx)))
            .flex()
            .flex_col()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(match has_keys {
                true => theme.ring,
                false => theme.border,
            })
            .overflow_hidden()
            .child(field)
            .when(has_more, |card| {
                card.child(div().flex_none().h_px().w_full().bg(theme.border))
            })
            .children((count > 0).then(|| {
                div()
                    .relative()
                    .my(margin)
                    .h(height)
                    .child(rows.size_full().track_scroll(&self.scroll))
                    .when(count > SHOWN, |list| list.child(bar))
            }))
            .children(word)
    }
}

#[cfg(test)]
mod tests {
    use ahp_types::commands::PathStyle;

    use super::*;

    fn paths(style: PathStyle, home: &str) -> Paths {
        Paths {
            style,
            home: Some(Folder::new(home)),
        }
    }

    fn rows(folder: &str, start: &str, paths: &Paths) -> Vec<String> {
        let names = ["$bin", ".config", "infra", "My Work", "work", "work-old"];
        let names = names.map(str::to_owned);
        let rows = rows_in(folder, &names, start, true, paths);
        let describe = |row| match row {
            Row::Entered(path) => format!("in {path}"),
            Row::Inside(name) => name,
            Row::Recent(_) | Row::Chat => unreachable!("it isn't in a folder"),
        };
        rows.into_iter().map(describe).collect()
    }

    #[test]
    fn a_folder_offers_itself_and_what_is_in_it() {
        let linux = paths(PathStyle::Posix, "/home/me");
        assert_eq!(
            rows("~/", "", &linux),
            ["in ~/", "infra", "My Work", "work", "work-old"]
        );
        // The start of a name counts for more than its middle.
        assert_eq!(rows("~/", "wor", &linux), ["work", "work-old", "My Work"]);
        // Whoever has written all of it wants that one.
        assert_eq!(
            rows("~/", "work", &linux),
            ["in ~/work", "work", "work-old", "My Work"]
        );
        assert_eq!(rows("~/", "Infra", &linux), ["infra"]);
        assert_eq!(rows("~/", ".c", &linux), [".config"]);
        assert_eq!(rows("~/", "x", &linux), [""; 0]);
        let windows = paths(PathStyle::Windows, r"C:\Users\me");
        assert_eq!(rows(r"D:\", "Infra", &windows), [r"in D:\infra", "infra"]);
        assert_eq!(rows(r"\", "", &windows)[0], "infra", "the drives");
    }

    #[test]
    fn nobody_gets_a_chat_by_mistake() {
        let folder = || Row::Recent(Folder::new("/srv/chatbot"));
        // `None` if Enter does nothing.
        let first = |rows: &[Row], text: &str| rows.get(first_choice(rows, text)).cloned();
        assert_eq!(first(&[Row::Chat], ""), None);
        assert_eq!(first(&[Row::Chat, folder()], ""), Some(folder()));
        assert_eq!(first(&[Row::Chat, folder()], "chat"), Some(folder()));
        assert_eq!(first(&[Row::Chat], "no f"), Some(Row::Chat));
        assert_eq!(first(&[folder()], "bot"), Some(folder()));
        assert!(is_about_chats("No fol") && !is_about_chats("/srv"));
    }

    #[test]
    fn words_can_be_anywhere_in_a_path() {
        let folder = Folder::new(r"C:\Work\Website");
        assert!(has_words(&folder, ""));
        assert!(has_words(&folder, "web wor"));
        assert!(!has_words(&folder, "web x"));
    }
}
