//! What's on the pictures.

use std::{fs, path::PathBuf, time::Duration};

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, Focusable as _, IntoElement,
    Keystroke, ParentElement as _, QuitMode, Render, Styled as _, Window, WindowOptions, div, px,
    size,
};
use image::RgbaImage;
use kedge_desktop::{
    change::Versioned,
    host::Host,
    key::{HostId, SessionKey},
    link::{Connection, Link, Update},
    settings::{Appearance, Settings},
    view::{self, frame::Frame, hosts::Hosts, look::Fonts, next::Here},
};
use kedge_link::place::Place;
use kedge_supervisor::{
    state::{self, StateFile, Version},
    version::{Manifest, Versions},
};
use serde_json::json;
use tempfile::TempDir;
use tokio::runtime::Runtime;

use crate::{desktop, world};

const WIDTH: f32 = 1_280.0;
const HEIGHT: f32 = 860.0;
/// So that the pictures are also sharp on screens with small pixels. With more, the window would
/// be larger than most screens, and Windows doesn't allow that.
const SCALE: f32 = 1.6;

/// The window has as many pixels as the picture, but they're smaller than usual. So the frame
/// only gets a part of it.
struct Part {
    frame: Entity<Frame>,
}

impl Render for Part {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(WIDTH)).h(px(HEIGHT)).child(self.frame.clone())
    }
}

struct Scene {
    name: &'static str,
    updates: fn() -> Vec<Update>,
    /// What the user does then.
    then: fn(&mut Frame, &mut Window, &mut Context<Frame>),
    typed: &'static str,
    keys: &'static [&'static str],
}

fn host() -> Vec<Update> {
    vec![
        world::connected(),
        world::about(world::signed_in()),
        world::models(),
        world::sessions(1 | 32),
    ]
}

fn with(mut updates: Vec<Update>, more: impl IntoIterator<Item = Update>) -> Vec<Update> {
    updates.extend(more);
    updates
}

fn finished() -> Vec<Update> {
    let title = "Drafts survive a crash";
    with(
        host(),
        [
            world::session(title, world::details(true, 82_400)),
            world::chat(&world::conversation()),
        ],
    )
}

fn open(frame: &mut Frame, window: &mut Window, cx: &mut Context<Frame>) {
    let key = SessionKey::new(&HostId::here(), world::SESSION);
    frame.open(key, window, cx);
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
            source: Some(r"C:\work\kedge".into()),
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

const SCENES: &[Scene] = &[
    Scene {
        name: "conversation",
        updates: finished,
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
        then: open,
        typed: "Use the same thread as for drafts",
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
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "new-session",
        updates: host,
        then: |frame, window, cx| frame.start(None, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "trust",
        updates: host,
        then: |frame, window, cx| {
            frame.start(Some(r"C:\work\website".into()), window, cx);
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
        then: |frame, window, cx| frame.start(None, window, cx),
        typed: "",
        keys: &[],
    },
    Scene {
        name: "no-host",
        updates: || {
            let problem = "The program kedge-host.exe isn't where it should be. Install Kedge \
                           again.";
            with(
                host(),
                [Update::Connection(Connection::NoHost(problem.into()))],
            )
        },
        then: open,
        typed: "",
        keys: &[],
    },
    Scene {
        name: "models",
        updates: finished,
        then: open,
        typed: "",
        keys: &["ctrl-m", "down", "tab"],
    },
    Scene {
        name: "commands",
        updates: finished,
        then: open,
        typed: "",
        keys: &["f1", "down"],
    },
    Scene {
        name: "rename",
        updates: finished,
        then: open,
        typed: "",
        keys: &["f2"],
    },
    Scene {
        name: "delete",
        updates: finished,
        then: open,
        typed: "",
        keys: &["f1", "d", "e", "l", "e", "t", "e", "enter"],
    },
    Scene {
        name: "settings",
        updates: finished,
        then: open,
        typed: "",
        keys: &["ctrl-,"],
    },
    Scene {
        name: "version",
        updates: || {
            let waits = world::about_with(world::signed_in(), world::waiting());
            with(finished(), [waits])
        },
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
        then: open,
        typed: "",
        keys: &["f7", "down"],
    },
    Scene {
        name: "search",
        updates: host,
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
            let frame = cx.new(|cx| Frame::new(hosts, window, cx));
            cx.new(|_| Part { frame })
        })
    });
    let (window, part) = opened.await.expect("the window can be opened");
    let frame = part.read_with(cx, |part, _| part.frame.clone());
    prepare(scene, window, &frame, cx).await;
    let picture = window.update(cx, |_, window, cx| {
        window.set_scale_factor(SCALE);
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let picture = window.render_to_image();
        window.remove_window();
        picture
    });
    let picture = picture
        .expect("the window is open")
        .expect("it can be drawn");
    let (width, height) = ((WIDTH * SCALE) as u32, (HEIGHT * SCALE) as u32);
    image::imageops::crop_imm(&picture, 0, 0, width, height).to_image()
}

async fn prepare(
    scene: &'static Scene,
    window: AnyWindowHandle,
    frame: &Entity<Frame>,
    cx: &mut AsyncApp,
) {
    let _ = window.update(cx, |_, window, cx| {
        // It only gets a size when it's shown, and that never happens.
        window.resize(size(px(WIDTH * SCALE), px(HEIGHT * SCALE)));
        desktop::activate(window);
        frame.update(cx, |frame, cx| {
            let hosts = frame.hosts().clone();
            hosts.update(cx, |hosts, cx| {
                for update in (scene.updates)() {
                    hosts.take(&HostId::here(), update, cx);
                }
            });
            (scene.then)(frame, window, cx);
        });
    });
    wait(cx).await;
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
