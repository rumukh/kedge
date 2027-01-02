//! What's on the pictures.

use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, Focusable as _, Keystroke,
    QuitMode, WeakEntity, Window, WindowOptions, px, size,
};
use image::RgbaImage;
use sepulkit_desktop::{
    automations::Key,
    change::Versioned,
    folder::{Folder, Workplace},
    host::Host,
    key::{HostId, SessionKey},
    link::{Connection, Link, Update},
    settings::{Appearance, Settings},
    store::Loaded,
    view::{
        self,
        automations::Change,
        commands,
        frame::Frame,
        hosts::Hosts,
        look::Fonts,
        next::Here,
        sources::{self, EnterKey},
    },
};
use sepulkit_link::{
    devices::Rights,
    place::Place,
    remote::{key::DeviceKey, known},
};
use sepulkit_supervisor::{
    state::{self, StateFile, Version},
    version::{Manifest, Versions},
};
use sepulkit_transcript::{
    contents::Read,
    recording::{Heard, State},
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::runtime::Runtime;

use crate::{
    desktop,
    sample::{Chat, outcome},
    world,
};

const WIDTH: f32 = 1_280.0;
/// For scenes with that in their name.
const NARROW: f32 = 560.0;
const HEIGHT: f32 = 860.0;
/// So that the pictures are also sharp on screens with small pixels. With more, the window would
/// be larger than most screens, and Windows doesn't allow that.
const SCALE: f32 = 1.5;

struct Scene {
    name: &'static str,
    updates: fn() -> Vec<Update>,
    /// The same for a host on another device.
    there: fn() -> Vec<Update>,
    /// What the user does then.
    then: fn(&mut Frame, &mut Window, &mut Context<Frame>),
    typed: &'static str,
    keys: &'static [&'static str],
}

fn nothing() -> Vec<Update> {
    Vec::new()
}

fn server(rights: &str, status: u32) -> Vec<Update> {
    vec![
        world::welcome(rights),
        world::connected(),
        world::about(world::signed_in()),
        world::models(),
        world::sessions_there(status),
    ]
}

fn id_there(frame: &Frame, cx: &App) -> HostId {
    let hosts = frame.hosts().read(cx);
    let there = hosts.iter().find(|host| host.device.is_some());
    there.expect("the server is there").id.clone()
}

fn open_there(frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>) {
    let there = SessionKey::new(&id_there(frame, cx), world::SESSION);
    frame.open(there, window, cx);
}

fn host() -> Vec<Update> {
    vec![
        world::connected(),
        world::about(world::signed_in()),
        world::models(),
        world::sessions(1 | 32),
    ]
}

fn new_user() -> Vec<Update> {
    vec![
        world::connected(),
        world::about_new(),
        world::models(),
        world::sessions_of_copilot(),
    ]
}

fn with(mut updates: Vec<Update>, more: impl IntoIterator<Item = Update>) -> Vec<Update> {
    updates.extend(more);
    updates
}

fn finished() -> Vec<Update> {
    finished_with(world::details(true, 82_400))
}

fn finished_with(details: Value) -> Vec<Update> {
    let title = "Drafts survive a crash";
    with(
        host(),
        [
            world::session(title, details),
            world::chat(&world::conversation()),
        ],
    )
}

const REFUSED: &str = "Anthropic doesn't accept the key any more. Maybe it has expired.";

/// The user has keys of two companies, and works with a model of the first one.
fn with_keys(problem: Option<&str>) -> Vec<Update> {
    with(
        finished_with(world::details_with_key()),
        [world::about_with_keys(problem), world::models_with_keys()],
    )
}

fn enter_key(
    source: Option<&str>,
    frame: &mut Frame,
    window: &mut Window,
    cx: &mut Context<Frame>,
) {
    open(frame, window, cx);
    let wanted = EnterKey {
        host: HostId::here(),
        source: source.map(str::to_owned),
    };
    sources::enter(frame.hosts(), &wanted, window, cx);
}

fn families() -> Vec<Update> {
    with(
        vec![
            world::connected(),
            world::about(world::signed_in()),
            world::models(),
            world::families(),
        ],
        [
            world::session("Drafts survive a crash", world::details(true, 82_400)),
            world::chat(&world::conversation()),
        ],
    )
}

/// The user looks at what's below these sessions, and at what's left over from others.
fn open_families(open: &[&str], frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>) {
    self::open(frame, window, cx);
    let list = frame.list().clone();
    list.update(cx, |list, _| {
        let keys = open.iter().map(|id| format!("ahp-session:/{id}"));
        let keys = keys.map(|uri| SessionKey::new(&HostId::here(), &uri));
        list.wish.open.extend(keys);
        let lost = "here file:///C:/work/website lost";
        list.wish.open_runs.insert(lost.into());
    });
}

fn select_in_families(frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>) {
    open_families(&["60", "62"], frame, window, cx);
    let list = frame.list().clone();
    list.update(cx, |list, cx| list.select_from_here(window, cx));
}

/// The user wants to delete this session, and others are below it.
fn delete_family(id: &str, frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>) {
    self::open(frame, window, cx);
    let session = SessionKey::new(&HostId::here(), &format!("ahp-session:/{id}"));
    frame.open(session, window, cx);
    cx.spawn_in(window, async move |_, cx| {
        let _ = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.dispatch_action(Box::new(commands::Delete), cx);
        });
    })
    .detach();
}

/// Turns that say what they've changed.
fn changed(title: &str, fill: fn(&mut Chat)) -> Vec<Update> {
    let session = world::session(title, world::details(true, 82_400));
    with(host(), [session, world::chat(&world::with_outcomes(fill))])
}

fn edited() -> Vec<Update> {
    let title = "A better name for `save`";
    let session = world::session(title, world::details(true, 31_000));
    with(host(), [session, world::chat(&world::with_edits())])
}

/// Something goes on next to the agent, or has ended.
fn in_background(all: &[Value], is_stopped: bool) -> Vec<Update> {
    let mut details = world::details(true, 82_400);
    details["background"] = all.into();
    with(
        host(),
        [
            world::sessions_with_background(all),
            world::session("Drafts survive a crash", details),
            world::chat(&world::with_background(is_stopped)),
        ],
    )
}

fn images() -> Vec<Update> {
    let title = "A picture for the start page";
    with(
        host(),
        [
            world::session(title, world::details(true, 61_000)),
            world::chat(&world::images()),
        ],
    )
}

fn answer_with_images() -> Vec<Update> {
    with(
        host(),
        [
            world::session("A wider start page", world::details(true, 34_000)),
            world::chat(&world::answer_with_images()),
        ],
    )
}

fn recordings() -> Vec<Update> {
    with(
        host(),
        [
            world::session("Sounds for the game", world::details(true, 27_000)),
            world::chat(&world::recordings()),
        ],
    )
}

/// The user has started the recording with this name, and this has come of it.
fn hear(name: &str, state: State, frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>) {
    open(frame, window, cx);
    let pane = frame.pane().cloned();
    let transcript = pane.and_then(|pane| pane.read(cx).transcript().cloned());
    transcript
        .expect("it's there")
        .update(cx, |transcript, cx| {
            let rows = transcript.document().rows().iter();
            let mut all = rows.flat_map(|row| row.content.recordings());
            let heard = all.find(|it| it.name == name).expect("it's there");
            let (source, length) = (heard.source.clone(), heard.length);
            let heard = Heard {
                source,
                state,
                length,
            };
            transcript.set_heard(Some(heard), cx);
        });
}

fn open(frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>) {
    let key = SessionKey::new(&HostId::here(), world::SESSION);
    frame.open(key, window, cx);
}

/// Where the user changes an automation, without the page that's usually below it.
fn open_change(automation: &str, frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>) {
    open(frame, window, cx);
    let key = Key::new(&HostId::here(), automation);
    Change::open(
        frame.hosts(),
        &WeakEntity::new_invalid(),
        &key,
        false,
        window,
        cx,
    );
}

/// The row with all runs of this automation is open, and the user is looking at the second one.
fn open_run(frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>) {
    let row = "here file:///C:/work/website here ahp-automation:/new-issues";
    let list = frame.list().clone();
    list.update(cx, |list, _| list.wish.open_runs.insert(row.into()));
    let run = SessionKey::new(&HostId::here(), "ahp-session:/new-issues-1");
    frame.open(run, window, cx);
}

/// The user has given the list another width.
fn resize_list(width: f32, frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>) {
    let mut loaded = Loaded::default();
    loaded.state.list.width = width;
    frame.prepare(&loaded, window, cx);
}

/// Two versions for the page with the settings. The folder goes with the result.
fn versions(runtime: &Runtime) -> (TempDir, Here) {
    let folder = tempfile::tempdir().expect("there's a folder for temporary files");
    let place = Place::new(folder.path()).expect("the folder has a name");
    let versions = Versions::of(folder.path());
    let known = [
        (world::VERSION, world::NEWS),
        ("20261227-1930-77ab01c", "Drafts survive a crash."),
    ];
    let known = known.map(|(name, about)| {
        let version = Version::named(name);
        let manifest = Manifest {
            name: name.into(),
            about: Some(about.into()),
            source: Some(r"C:\work\sepulkit".into()),
            branch: Some("main".into()),
            commit: Some(name[name.len() - 7..].into()),
            ..Manifest::default()
        };
        let folder = versions.folder(&version);
        fs::create_dir_all(&folder).expect("the folder can be made");
        let manifest = serde_json::to_vec(&manifest).expect("it's only text");
        fs::write(folder.join("version.json"), manifest).expect("it can be written");
        version
    });
    let [current, before] = known;
    let state = state::State {
        current: Some(current.clone()),
        before: vec![before],
        ..state::State::default()
    };
    let (mut file, _) = StateFile::open(&versions.state()).expect("it can be opened");
    file.save(&state).expect("it can be written");
    let here = Here {
        versioned: Versioned::new(place, &versions.folder(&current)),
        runtime: runtime.handle().clone(),
    };
    (folder, here)
}

/// Two below the first session, and the ones that are left over.
const SELECT_SEVERAL: &[&str] = &["up", "space", "up", "up", "space", "shift-up"];

const DELETE_SEVERAL: &[&str] = &["up", "space", "up", "up", "space", "delete"];

const SCENES: &[Scene] = &[
    Scene {
        name: "conversation",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "others-work-for-it",
        updates: || finished_with(world::details_with_others()),
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "others-work-for-it-narrow",
        updates: || finished_with(world::details_with_others()),
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "at-work",
        updates: || {
            let title = "Drafts survive a crash";
            with(
                host(),
                [
                    world::sessions(8),
                    world::session(title, world::details(true, 104_000)),
                    world::chat(&world::at_work()),
                ],
            )
        },
        there: nothing,
        then: open,
        typed: "Use the same thread as for drafts",
        keys: &[],
    },
    Scene {
        name: "outcome",
        updates: || changed("Drafts survive a crash", outcome::drafts),
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "end", "shift-tab", "enter", "tab", "enter"],
    },
    Scene {
        name: "outcome-narrow",
        updates: || changed("Drafts survive a crash", outcome::drafts),
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "end", "shift-tab", "enter", "tab", "enter"],
    },
    Scene {
        name: "outcome-taken-back",
        updates: || changed("Drafts survive a crash", outcome::taken_back),
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "end", "shift-tab", "enter", "tab", "enter"],
    },
    Scene {
        name: "outcome-check",
        updates: || changed("Drafts survive a crash", outcome::drafts),
        there: nothing,
        then: open,
        typed: "",
        keys: &[
            "f6",
            "end",
            "shift-tab",
            "enter",
            "tab",
            "tab",
            "tab",
            "tab",
            "tab",
            "enter",
        ],
    },
    Scene {
        name: "outcome-session",
        updates: || changed("Drafts survive a crash", outcome::drafts),
        there: nothing,
        then: open,
        typed: "",
        keys: &[
            "f6",
            "end",
            "shift-tab",
            "enter",
            "tab",
            "tab",
            "tab",
            "tab",
            "tab",
            "tab",
            "tab",
            "tab",
            "enter",
        ],
    },
    Scene {
        name: "outcome-many",
        updates: || changed("One form for everything", outcome::large),
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "end", "shift-tab", "enter", "tab", "enter"],
    },
    Scene {
        name: "outcomes",
        updates: || changed("All kinds of lines", outcome::all_kinds),
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "outcomes-narrow",
        updates: || changed("All kinds of lines", outcome::all_kinds),
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "edits",
        updates: edited,
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "home", "tab", "enter", "tab", "tab", "enter"],
    },
    Scene {
        name: "edits-narrow",
        updates: edited,
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "home", "tab", "enter", "tab", "tab", "enter"],
    },
    Scene {
        name: "edits-question",
        updates: || {
            let session = world::session("Another port", world::details(true, 9_000));
            with(host(), [session, world::chat(&world::asking_for_edits())])
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "server",
        updates: || in_background(&[world::server()], false),
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "background",
        updates: || {
            let all = [world::server(), world::build(true), world::broken()];
            in_background(&all, false)
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "background-narrow",
        updates: || {
            let all = [world::server(), world::build(false), world::broken()];
            in_background(&all, true)
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "stopped-with-background",
        updates: || {
            let all = [world::server(), world::build(false)];
            in_background(&all, true)
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "question",
        updates: || {
            let title = "Drafts survive a crash";
            with(
                host(),
                [
                    world::sessions(24),
                    world::session(title, world::details(true, 121_000)),
                    world::chat(&world::asking()),
                ],
            )
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "new-session",
        updates: host,
        there: nothing,
        then: |frame, window, cx| frame.start(&HostId::here(), None, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "first-start",
        updates: new_user,
        there: nothing,
        then: |_, _, _| {},
        typed: "",
        keys: &[],
    },
    Scene {
        name: "first-session",
        updates: new_user,
        there: nothing,
        then: |frame, window, cx| frame.start(&HostId::here(), None, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "first-session-narrow",
        updates: new_user,
        there: nothing,
        then: |frame, window, cx| {
            let folder = Workplace::Folder(Folder::new(r"C:\work\recipes"));
            frame.start(&HostId::here(), Some(folder), window, cx);
        },
        typed: "",
        keys: &[],
    },
    Scene {
        name: "begin-there",
        updates: host,
        there: || server("full", 1 | 32),
        then: |frame, window, cx| {
            let there = id_there(frame, cx);
            frame.start(&there, None, window, cx);
        },
        typed: "",
        keys: &["down"],
    },
    Scene {
        name: "trust-there",
        updates: host,
        there: || server("full", 1 | 32),
        then: |frame, window, cx| {
            let there = id_there(frame, cx);
            let folder = Workplace::Folder(Folder::new("/srv/monitoring"));
            frame.start(&there, Some(folder), window, cx);
        },
        typed: "Tell me when the disk is nearly full",
        keys: &[],
    },
    Scene {
        name: "trust",
        updates: host,
        there: nothing,
        then: |frame, window, cx| {
            let folder = Workplace::Folder(Folder::new(r"C:\work\website"));
            frame.start(&HostId::here(), Some(folder), window, cx);
        },
        typed: "The menu should also work with the keyboard",
        keys: &[],
    },
    Scene {
        name: "sign-in",
        updates: || {
            let code = json!({
                "state": "waiting", "address": "https://github.com/login/device",
                "code": "WDJB-MJHT",
            });
            vec![
                world::connected(),
                world::about(code),
                Update::Sessions(Vec::new()),
            ]
        },
        there: nothing,
        then: |frame, window, cx| frame.start(&HostId::here(), None, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "no-host",
        updates: || {
            let problem = "The program sepulkit-host.exe isn't where it should be. Install Sepulkit \
                           again.";
            with(
                host(),
                [Update::Connection(Connection::NoHost(problem.into()))],
            )
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "images",
        updates: images,
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "images-in-answer",
        updates: answer_with_images,
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "recordings",
        updates: recordings,
        there: nothing,
        then: |frame, window, cx| {
            let (at, since) = (Duration::from_secs(41), Instant::now());
            hear("The ending", State::Plays { at, since }, frame, window, cx);
        },
        typed: "",
        keys: &[],
    },
    Scene {
        name: "recordings-narrow",
        updates: recordings,
        there: nothing,
        then: |frame, window, cx| {
            let at = Duration::from_secs(97);
            hear("ending-1.ogg", State::Paused(at), frame, window, cx);
        },
        typed: "",
        keys: &["f6", "home", "tab"],
    },
    Scene {
        name: "recordings-problem",
        updates: recordings,
        there: nothing,
        then: |frame, window, cx| {
            let words = "There's nothing to hear it with. Connect headphones or speakers, and try it again.";
            let (words, is_problem) = (words.to_owned(), true);
            hear("Jump", State::Said { words, is_problem }, frame, window, cx);
        },
        typed: "",
        keys: &[],
    },
    Scene {
        name: "recordings-slow-narrow",
        updates: recordings,
        there: nothing,
        then: |frame, window, cx| {
            let (at, is_slow) = (Duration::ZERO, true);
            hear(
                "The ending",
                State::Coming { at, is_slow },
                frame,
                window,
                cx,
            );
        },
        typed: "",
        keys: &[],
    },
    Scene {
        name: "image",
        updates: images,
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "home", "tab", "enter"],
    },
    Scene {
        name: "image-zoomed",
        updates: images,
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "home", "tab", "enter", "pagedown", "1", "right"],
    },
    Scene {
        name: "image-narrow",
        updates: images,
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "home", "tab", "enter"],
    },
    Scene {
        name: "image-transparent",
        updates: images,
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "end", "tab", "tab", "enter"],
    },
    Scene {
        name: "image-damaged",
        updates: images,
        there: nothing,
        then: open,
        typed: "",
        keys: &["f6", "end", "tab", "tab", "tab", "enter"],
    },
    Scene {
        name: "models",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-m", "down", "tab"],
    },
    Scene {
        name: "level-with-price",
        updates: || finished_with(world::details_with_price()),
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-m"],
    },
    Scene {
        name: "level-with-price-elsewhere",
        updates: || finished_with(world::details_with_price()),
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-m", "up"],
    },
    Scene {
        name: "commands",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &["f1", "down"],
    },
    Scene {
        name: "find",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-f", "s", "a", "v", "e", "enter"],
    },
    Scene {
        name: "find-narrow",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-f", "d", "r", "a", "f", "t", "enter", "enter"],
    },
    Scene {
        name: "find-in-vain",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-f", "x", "y", "z"],
    },
    Scene {
        name: "rename",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &["f2"],
    },
    Scene {
        name: "delete",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &["f1", "d", "e", "l", "e", "t", "e", "enter"],
    },
    Scene {
        name: "settings",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-,"],
    },
    Scene {
        name: "keys-sign-in",
        updates: || {
            let signed_out = json!({ "state": "signedOut", "problem": null });
            let about = world::about_with_offers(signed_out, false);
            vec![world::connected(), about, Update::Sessions(Vec::new())]
        },
        there: nothing,
        then: |_, _, _| {},
        typed: "",
        keys: &[],
    },
    Scene {
        name: "keys-settings",
        updates: || with_keys(Some(REFUSED)),
        there: || {
            let offers = world::about_with_offers(world::signed_in(), true);
            with(server("full", 1 | 32), [offers])
        },
        then: open,
        typed: "",
        keys: &["ctrl-,"],
    },
    Scene {
        name: "keys-settings-first",
        updates: || {
            with(
                finished(),
                [world::about_with_offers(world::signed_in(), false)],
            )
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-,"],
    },
    Scene {
        name: "keys-which",
        updates: || {
            with(
                finished(),
                [world::about_with_offers(world::signed_in(), false)],
            )
        },
        there: nothing,
        then: |frame, window, cx| enter_key(None, frame, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "keys-enter",
        updates: || {
            with(
                finished(),
                [world::about_with_offers(world::signed_in(), false)],
            )
        },
        there: nothing,
        then: |frame, window, cx| enter_key(Some("anthropic"), frame, window, cx),
        typed: "",
        keys: &["s", "k", "-", "m", "a", "d", "e", "-", "u", "p"],
    },
    Scene {
        name: "keys-enter-plain",
        updates: || {
            with(
                finished(),
                [world::about_with_offers(world::signed_in(), true)],
            )
        },
        there: nothing,
        then: |frame, window, cx| enter_key(Some("openrouter"), frame, window, cx),
        typed: "",
        keys: &["enter"],
    },
    Scene {
        name: "keys-asking",
        updates: || {
            with(
                finished(),
                [world::about_with_offers(world::signed_in(), false)],
            )
        },
        there: nothing,
        then: |frame, window, cx| enter_key(Some("anthropic"), frame, window, cx),
        typed: "",
        keys: &["s", "k", "enter"],
    },
    Scene {
        name: "keys-refused",
        updates: || with_keys(Some(REFUSED)),
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "keys-refused-new",
        updates: || {
            let mut updates = with_keys(Some(REFUSED));
            for update in &mut updates {
                if let Update::About(about) = update {
                    about.model =
                        serde_json::from_value(json!({ "id": "anthropic/claude-opus-5.6" })).ok();
                }
            }
            updates
        },
        there: nothing,
        then: |frame, window, cx| {
            let folder = Workplace::Folder(Folder::new(r"C:\work\recipes"));
            frame.start(&HostId::here(), Some(folder), window, cx);
        },
        typed: "",
        keys: &[],
    },
    Scene {
        name: "keys-models",
        updates: || with_keys(None),
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-m", "down", "down", "down"],
    },
    Scene {
        name: "keys-models-elsewhere",
        updates: || with_keys(None),
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-m", "o", "p", "u", "s"],
    },
    Scene {
        name: "keys-models-new",
        updates: || with_keys(None),
        there: nothing,
        then: |frame, window, cx| {
            let folder = Workplace::Folder(Folder::new(r"C:\work\recipes"));
            frame.start(&HostId::here(), Some(folder), window, cx);
        },
        typed: "",
        keys: &["ctrl-m", "s", "o", "n", "n", "e", "t", "down"],
    },
    Scene {
        name: "keys-models-nothing",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-m", "g", "l", "m"],
    },
    Scene {
        name: "keys-models-looking",
        updates: || with_keys(None),
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-m", "g", "l", "m"],
    },
    Scene {
        name: "devices",
        updates: || with(finished(), [world::guests()]),
        there: || with(server("full", 1 | 32), [world::guests()]),
        then: open,
        typed: "",
        keys: &["ctrl-shift-d"],
    },
    Scene {
        name: "automations",
        updates: || with(finished(), world::automations()),
        there: || with(server("full", 1 | 32), world::automations_there()),
        then: open,
        typed: "",
        keys: &["ctrl-shift-r"],
    },
    Scene {
        name: "automations-narrow",
        updates: || with(finished(), world::automations()),
        there: || with(server("full", 1 | 32), world::automations_there()),
        then: open,
        typed: "",
        keys: &["ctrl-shift-r"],
    },
    Scene {
        name: "automations-only-watched",
        updates: || {
            with(
                host(),
                [
                    world::session("Drafts survive a crash", world::details(true, 82_400)),
                    world::chat(&world::conversation()),
                ],
            )
        },
        there: || with(server("viewOnly", 1 | 32), world::automations_there()),
        then: open,
        typed: "",
        keys: &["ctrl-shift-r"],
    },
    Scene {
        name: "automations-without-server",
        updates: || with(finished(), world::automations()),
        there: || with(server("full", 1 | 32), [world::no_automations()]),
        then: open,
        typed: "",
        keys: &["ctrl-shift-r"],
    },
    Scene {
        name: "automations-none",
        updates: finished,
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-shift-r"],
    },
    Scene {
        name: "automations-change",
        updates: || with(finished(), world::automations()),
        there: nothing,
        then: |frame, window, cx| {
            open_change("ahp-automation:/new-issues", frame, window, cx);
        },
        typed: "",
        keys: &[],
    },
    Scene {
        name: "automations-change-look",
        updates: || with(finished(), world::automations()),
        there: nothing,
        then: |frame, window, cx| {
            open_change("ahp-automation:/the-release-build", frame, window, cx);
        },
        typed: "",
        keys: &[],
    },
    Scene {
        name: "automations-stuck",
        updates: || with(finished(), [world::stuck_automations()]),
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-shift-r"],
    },
    Scene {
        name: "automations-stuck-narrow",
        updates: || with(finished(), [world::stuck_automations()]),
        there: nothing,
        then: open,
        typed: "",
        keys: &["ctrl-shift-r"],
    },
    Scene {
        name: "automation-waits",
        updates: || {
            with(
                host(),
                [
                    world::sessions(8),
                    world::session("Drafts survive a crash", world::details(true, 104_000)),
                    world::chat(&world::before_a_run()),
                ],
            )
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "automation-at-work",
        updates: || {
            with(
                host(),
                [
                    world::sessions(8),
                    world::session("Drafts survive a crash", world::details(true, 104_000)),
                    world::chat(&world::in_a_run()),
                ],
            )
        },
        there: nothing,
        then: open,
        typed: "Also mention the new menu",
        keys: &[],
    },
    Scene {
        name: "automation-in-conversation",
        updates: || {
            with(
                with(finished(), world::automations()),
                [
                    world::session("New issues", world::details(true, 21_000)),
                    world::chat(&world::automatic()),
                ],
            )
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "families",
        updates: families,
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "chats-where",
        updates: families,
        there: nothing,
        then: |frame, window, cx| frame.start(&HostId::here(), None, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "chats-new",
        updates: families,
        there: nothing,
        then: |frame, window, cx| {
            frame.start(&HostId::here(), Some(Workplace::Chat), window, cx);
        },
        typed: "How long do lentils have to cook? I have the small green ones.",
        keys: &[],
    },
    Scene {
        name: "families-open",
        updates: families,
        there: nothing,
        then: |frame, window, cx| open_families(&["60", "62"], frame, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "families-alike",
        updates: families,
        there: nothing,
        then: |frame, window, cx| open_families(&["70"], frame, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "families-select",
        updates: families,
        there: nothing,
        then: select_in_families,
        typed: "",
        keys: SELECT_SEVERAL,
    },
    Scene {
        name: "families-delete-several",
        updates: families,
        there: nothing,
        then: select_in_families,
        typed: "",
        keys: DELETE_SEVERAL,
    },
    Scene {
        name: "families-delete-one",
        updates: families,
        there: nothing,
        then: |frame, window, cx| delete_family("70", frame, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "families-delete-busy",
        updates: families,
        there: nothing,
        then: |frame, window, cx| delete_family("60", frame, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "runs",
        updates: || with(finished(), world::unread_runs()),
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "runs-open",
        updates: || with(finished(), world::unread_runs()),
        there: nothing,
        then: open_run,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "runs-in-a-small-list",
        updates: || with(finished(), world::unread_runs()),
        there: nothing,
        then: |frame, window, cx| {
            resize_list(200.0, frame, window, cx);
            open_run(frame, window, cx);
        },
        typed: "",
        keys: &[],
    },
    Scene {
        name: "runs-in-a-large-list",
        updates: || with(finished(), world::unread_runs()),
        there: nothing,
        then: |frame, window, cx| {
            resize_list(480.0, frame, window, cx);
            open_run(frame, window, cx);
        },
        typed: "",
        keys: &[],
    },
    Scene {
        name: "automation-allows-all",
        updates: || with(host(), world::run_without_questions()),
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "automation-allows-all-narrow",
        updates: || with(host(), world::run_without_questions()),
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "delete-with-automations",
        updates: || with(finished(), [world::automations_in_session()]),
        there: nothing,
        then: open,
        typed: "",
        keys: &["f1", "d", "e", "l", "e", "t", "e", "enter"],
    },
    Scene {
        name: "version",
        updates: || {
            let waits = world::about_with(world::signed_in(), world::waiting());
            with(finished(), [waits])
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "imported",
        updates: || {
            let import = json!({ "from": "copilot", "client": "desktop" });
            let details = json!({
                "trusted": false, "modelMissing": true, "import": import,
                "model": { "id": "gpt-5" },
            });
            let title = "Drafts survive a crash";
            with(
                host(),
                [
                    world::imported(title, details),
                    world::chat(&world::conversation()),
                ],
            )
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "sub-agents",
        updates: || {
            let title = "Drafts survive a crash";
            with(
                host(),
                [
                    world::imported(title, world::details(true, 82_400)),
                    world::chat(&world::conversation()),
                ],
            )
        },
        there: nothing,
        then: open,
        typed: "",
        keys: &["f7", "down"],
    },
    Scene {
        name: "another-device",
        updates: host,
        there: || {
            let title = "Drafts survive a crash";
            with(
                server("full", 24),
                [
                    world::session(title, world::details(true, 121_000)),
                    world::chat(&world::asking()),
                ],
            )
        },
        then: open_there,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "device-away",
        updates: host,
        there: || {
            let title = "Drafts survive a crash";
            with(
                server("full", 1 | 32),
                [
                    world::session(title, world::details(true, 82_400)),
                    world::chat(&world::conversation()),
                    world::away(),
                ],
            )
        },
        then: open_there,
        typed: "Does it also work without a network?",
        keys: &[],
    },
    Scene {
        name: "only-watching",
        updates: host,
        there: || {
            let title = "Drafts survive a crash";
            with(
                server("viewOnly", 8),
                [
                    world::session(title, world::details(true, 104_000)),
                    world::chat(&world::at_work()),
                ],
            )
        },
        then: open_there,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "search",
        updates: host,
        there: nothing,
        then: |frame, window, cx| {
            let list = frame.list().clone();
            list.update(cx, |list, cx| list.focus_search(window, cx));
        },
        typed: "the",
        keys: &["down"],
    },
];

pub fn draw(folder: PathBuf, only: Option<String>) {
    fs::create_dir_all(&folder).expect("the folder can be made");
    let application = gpui_kit::application()
        .with_assets(view::icon::Pictures)
        .with_quit_mode(QuitMode::Explicit);
    let runtime = Runtime::new().expect("there can be threads");
    let (_versions, here) = versions(&runtime);
    application.run(move |cx| {
        view::init(Settings::default(), Fonts::find(), true, cx);
        cx.set_global(here);
        cx.spawn(async move |cx| {
            for (appearance, suffix) in [(Appearance::Light, "light"), (Appearance::Dark, "dark")] {
                for scene in SCENES {
                    let name = format!("{}-{suffix}", scene.name);
                    if only.as_ref().is_none_or(|only| name.contains(only)) {
                        let picture = take(scene, appearance, cx).await;
                        let path = folder.join(format!("{name}.png"));
                        picture.save(&path).expect("the picture can be saved");
                        println!("{}", path.display());
                    }
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

async fn take(scene: &'static Scene, appearance: Appearance, cx: &mut AsyncApp) -> RgbaImage {
    desktop::assert_hidden();
    let opened = cx.update(|cx| {
        let settings = Settings {
            appearance,
            ..Settings::default()
        };
        view::look::apply(&settings, cx.window_appearance(), cx);
        cx.set_global(settings);
        let options = WindowOptions {
            show: false,
            focus: false,
            ..WindowOptions::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            let hosts = cx.new(|_| Hosts::new(Host::new(HostId::here(), Link::to_nowhere())));
            cx.new(|cx| Frame::new(hosts, window, cx))
        })
    });
    let (window, frame) = opened.await.expect("the window can be opened");
    let width = match scene.name.contains("narrow") {
        true => NARROW,
        false => WIDTH,
    };
    enlarge(window, width, cx).await;
    prepare(scene, window, &frame, cx).await;
    let picture = window.update(cx, |_, window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let picture = window.render_to_image();
        window.remove_window();
        picture
    });
    let picture = picture.expect("the window is open");
    picture.expect("it can be drawn")
}

/// Brings the window to a screen where everything is larger. It only gets a size when it's shown, and
/// that never happens.
async fn enlarge(window: AnyWindowHandle, width: f32, cx: &mut AsyncApp) {
    let wanted = size(px(width), px(HEIGHT));
    let _ = window.update(cx, |_, window, _| desktop::set_scale(window, SCALE));
    let is_done = |_, window: &mut Window, _: &mut App| {
        let has_scale = window.scale_factor() == SCALE;
        if has_scale && window.viewport_size() != wanted {
            window.resize(wanted);
        }
        has_scale && window.viewport_size() == wanted
    };
    while !window.update(cx, is_done).expect("the window is open") {
        cx.background_executor()
            .timer(Duration::from_millis(10))
            .await;
    }
}

async fn prepare(
    scene: &'static Scene,
    window: AnyWindowHandle,
    frame: &Entity<Frame>,
    cx: &mut AsyncApp,
) {
    let _ = window.update(cx, |_, window, cx| {
        desktop::activate(window);
        frame.update(cx, |frame, cx| {
            let hosts = frame.hosts().clone();
            hosts.update(cx, |hosts, cx| {
                for update in (scene.updates)() {
                    hosts.take(&HostId::here(), update, cx);
                }
                let there = (scene.there)();
                if there.is_empty() {
                    return;
                }
                let device = another_device();
                hosts.set_devices(std::slice::from_ref(&device), cx);
                for update in there {
                    hosts.take(&HostId::of(&device.id()), update, cx);
                }
            });
            (scene.then)(frame, window, cx);
        });
    });
    wait(cx).await;
    let _ = window.update(cx, |_, _, cx| load(frame, cx));
    for character in scene.typed.chars() {
        let _ = window.update(cx, |_, window, cx| {
            if let Some(pane) = frame.read(cx).pane().cloned()
                && !frame
                    .read(cx)
                    .list()
                    .focus_handle(cx)
                    .contains_focused(window, cx)
            {
                let editor = pane.read(cx).editor.focus_handle(cx);
                window.focus(&editor, cx);
            }
            window.draw(cx).clear(cx);
            let keystroke = Keystroke {
                key: character.to_string(),
                key_char: Some(character.to_string()),
                ..Keystroke::default()
            };
            window.dispatch_keystroke(keystroke, cx);
        });
    }
    for key in scene.keys {
        let _ = window.update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            press(key, window, cx);
        });
    }
    // Code gets its colours on another thread, and a question takes no answer at first.
    for _ in 0..3 {
        wait(cx).await;
        let _ = window.update(cx, |_, window, cx| window.draw(cx).clear(cx));
    }
}

/// There's no host that could answer, so it's all there before somebody asks.
fn load(frame: &Entity<Frame>, cx: &mut App) {
    let pane = frame.read(cx).pane().cloned();
    let Some(transcript) = pane.and_then(|pane| pane.read(cx).transcript().cloned()) else {
        return;
    };
    transcript.update(cx, |transcript, cx| {
        for address in outcome::ALL {
            let content = outcome::content(address).expect("it's known");
            transcript.loaded(&Read::whole(address, None), Ok(content), cx);
        }
    });
}

fn another_device() -> known::Device {
    let folder = tempfile::tempdir().expect("there's a place for a key");
    let key = DeviceKey::load(folder.path()).expect("a key can be made");
    known::Device {
        name: "server".into(),
        key: key.public(),
        rights: Rights::Full,
        addresses: Vec::new(),
        last_seen: None,
    }
}

async fn wait(cx: &AsyncApp) {
    let time = Duration::from_millis(500);
    cx.background_executor().timer(time).await;
}

fn press(key: &'static str, window: &mut Window, cx: &mut App) {
    let mut keystroke = Keystroke::parse(key).expect("the key exists");
    if key.chars().count() == 1 {
        keystroke.key_char = Some(key.into());
    }
    window.dispatch_keystroke(keystroke, cx);
}
