//! What's on the pictures.

use std::{fs, path::PathBuf, sync::Arc, time::Duration};

use gpui_kit::{
    AnyWindowHandle, AppContext as _, AsyncApp, Context, Entity, Focusable as _, IntoElement,
    Keystroke, ParentElement as _, QuitMode, Render, Styled as _, Window, WindowOptions,
    component::{ActiveTheme as _, Theme, ThemeMode},
    div,
    prelude::FluentBuilder as _,
    px, size,
};
use image::{Rgba, RgbaImage};
use sepulkit_core::blob::BlobId;
use sepulkit_editor::{
    Choice, Editor, Event, File, Image, Part, Prompt, Session, Suggestion, Trigger,
};

use crate::desktop;

const WIDTH: f32 = 760.;
/// The editor takes a part of it at most. The pictures only show what's used.
const WINDOW_HEIGHT: f32 = 1_000.;
/// So that the pictures are also sharp on screens with small pixels.
const SCALE: f32 = 2.;

struct Scene {
    name: &'static str,
    mode: ThemeMode,
    height: f32,
    prompt: Prompt,
    /// Typed after that, one key at a time.
    typed: &'static str,
    keys: &'static [&'static str],
    is_waiting: bool,
}

fn scene(name: &'static str, prompt: impl Into<Prompt>) -> Scene {
    Scene {
        name,
        mode: ThemeMode::Light,
        height: 180.,
        prompt: prompt.into(),
        typed: "",
        keys: &[],
        is_waiting: false,
    }
}

const TEXT: &str = "\
## Drafts get lost when the host restarts

The editor **saves** each draft, but `Store::open` reads the *old* one. Please:

1. Find out why, see https://github.com/rumukh/sepulkit/issues/1
2. Fix it and add a test
   - also for ~~one~~ several sessions

```rust
let draft = store.draft(&session)?;
assert_eq!(draft.text, \"typed before the crash\");
```
> It only happens after an update.";

const LANGUAGES: &str = "\
Русский текст, **жирный** и *курсив*: съешь ещё этих булок.
Ελληνικά, 日本語の文章、中文的句子 und Größe, naïve, Łódź.
שלום עולם, זה **מודגש** ויש כאן README.md באמצע.
مرحبا بالعالم، هذا نص عربي مع 123 وكلمة word فيه.
👨‍👩‍👧 family, 🏳️‍🌈 flag, 👍🏽 thumb, 🇳🇱 country";

fn chips() -> Prompt {
    let file = |path: &str| {
        let label = path.rsplit('/').next().unwrap_or(path);
        Part::File(File {
            path: path.into(),
            label: label.into(),
            is_here: false,
        })
    };
    let log: String = (1..=312)
        .map(|line| format!("[{line}] connected\n"))
        .collect();
    Prompt {
        parts: vec![
            Part::Text("The window in ".into()),
            Part::Image(picture()),
            Part::Text(" is empty after the update. The code is in ".into()),
            file("crates/sepulkit-desktop/src/main.rs"),
            Part::Text(" and ".into()),
            file("docs/a-very-long-name-for-a-file-that-nobody-wants-to-type.md"),
            Part::Text(", and we talked about it in ".into()),
            Part::Session(Session {
                id: "7".into(),
                title: "Fix the start of the desktop app".into(),
            }),
            Part::Text(".\n\nThis is what the host says: ".into()),
            Part::Pasted(Arc::from(log)),
        ],
    }
}

/// Something that looks like a window.
fn picture() -> Image {
    let (width, height) = (640, 420);
    let pixels = RgbaImage::from_fn(width, height, |x, y| match (x, y) {
        (_, 0..40) => Rgba([52, 73, 120, 255]),
        (0..160, _) => Rgba([232, 236, 244, 255]),
        (190..560, _) if y % 50 > 36 && y < 330 => Rgba([170, 180, 200, 255]),
        (190..330, 350..390) => Rgba([220, 120, 60, 255]),
        _ => Rgba([255, 255, 255, 255]),
    });
    let mut content = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut content, image::ImageFormat::Png)
        .expect("a picture can be written to memory");
    Image {
        blob: BlobId("picture".into()),
        media_type: "image/png".into(),
        width,
        height,
        name: None,
        content: Some(content.into_inner().into()),
    }
}

fn scenes() -> Vec<Scene> {
    vec![
        Scene {
            height: 392.,
            ..scene("light", TEXT)
        },
        Scene {
            mode: ThemeMode::Dark,
            height: 392.,
            ..scene("dark", TEXT)
        },
        scene("chips", chips()),
        Scene {
            mode: ThemeMode::Dark,
            ..scene("chips-dark", chips())
        },
        Scene {
            typed: "Look at @main",
            keys: &["down"],
            height: 376.,
            ..scene("list", "")
        },
        Scene {
            mode: ThemeMode::Dark,
            typed: "/re",
            height: 238.,
            ..scene("commands", "")
        },
        Scene {
            height: 200.,
            ..scene("languages", LANGUAGES)
        },
        Scene {
            keys: &[
                "ctrl-home",
                "down",
                "down",
                "ctrl-shift-down",
                "ctrl-shift-right",
            ],
            height: 392.,
            ..scene("selection", TEXT)
        },
        Scene {
            is_waiting: true,
            ..scene("waiting", "Then run the tests **again**.")
        },
        Scene {
            is_waiting: true,
            typed: " But only the fast ones",
            height: 200.,
            ..scene("taken", "Then run the tests **again**.")
        },
        scene("empty", ""),
        Scene {
            typed: "Done.",
            keys: &["enter"],
            ..scene("obstacle", "")
        },
    ]
}

/// The editor with something around it, as the app may show it.
struct Frame {
    editor: Entity<Editor>,
    height: f32,
}

impl Render for Frame {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let hint = |text: &'static str| {
            div()
                .text_size(theme.font_size * 0.8)
                .text_color(theme.muted_foreground)
                .child(text)
        };
        div()
            .w(px(WIDTH))
            .h(px(self.height))
            .flex()
            .flex_col()
            .justify_end()
            .p_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_size(theme.font_size)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.input)
                    .rounded(theme.radius_lg)
                    .when(!theme.is_dark(), |this| this.shadow_xs())
                    .child(self.editor.clone())
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .px_3()
                            .pb_2()
                            .child(hint("Claude Opus"))
                            .child(hint("Enter to send")),
                    ),
            )
    }
}

pub fn draw(folder: PathBuf, only: Option<String>) {
    fs::create_dir_all(&folder).expect("the folder can be made");
    let application = gpui_kit::application().with_quit_mode(QuitMode::Explicit);
    application.run(move |cx| {
        gpui_kit::init(cx);
        sepulkit_editor::init_for_tests(cx);
        cx.spawn(async move |cx| {
            for scene in scenes() {
                if only.as_ref().is_none_or(|only| scene.name == only) {
                    let picture = take(&scene, cx).await;
                    let path = folder.join(format!("{}.png", scene.name));
                    picture.save(&path).expect("the picture can be saved");
                    println!("{}", path.display());
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

async fn take(scene: &Scene, cx: &mut AsyncApp) -> RgbaImage {
    desktop::assert_hidden();
    let height = scene.height;
    let mode = scene.mode;
    let prompt = scene.prompt.clone();
    let opened = cx.update(|cx| {
        let options = WindowOptions {
            show: false,
            focus: false,
            ..WindowOptions::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            Theme::change(mode, Some(window), cx);
            let editor = cx.new(|cx| Editor::new(window, cx));
            cx.new(|_| Frame { editor, height })
        })
    });
    let (window, frame) = opened.await.expect("the window can be opened");
    let editor = frame.read_with(cx, |frame, _| frame.editor.clone());
    prepare(scene, prompt, window, &editor, cx).await;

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
    let (width, height) = ((WIDTH * SCALE) as u32, (height * SCALE) as u32);
    image::imageops::crop_imm(&picture, 0, 0, width, height).to_image()
}

async fn prepare(
    scene: &Scene,
    prompt: Prompt,
    window: AnyWindowHandle,
    editor: &Entity<Editor>,
    cx: &mut AsyncApp,
) {
    let is_empty = prompt.is_empty();
    let name = scene.name;
    let _ = window.update(cx, |_, window, cx| {
        cx.subscribe(editor, |editor, event: &Event, cx| {
            if let Event::Query(query) = event {
                let found = suggestions(query.trigger);
                let id = query.id;
                editor.update(cx, |editor, cx| editor.answer(id, found, true, cx));
            }
        })
        .detach();
        editor.update(cx, |editor, cx| {
            editor.set_placeholder("What should be done? @ for files, / for commands", cx);
            if name == "obstacle" {
                editor.set_obstacle(Some("The host isn't connected yet.".into()), cx);
            }
            if scene.is_waiting {
                editor.change("waiting", prompt, cx);
            } else if !is_empty {
                editor.restore(prompt.into(), cx);
            }
        });
        window.focus(&editor.focus_handle(cx), cx);
        // It only gets a size when it's shown, and that never happens.
        window.resize(size(px(WIDTH * SCALE), px(WINDOW_HEIGHT * SCALE)));
        desktop::activate(window);
    });
    wait(cx).await;
    let _ = window.update(cx, |_, window, cx| {
        window.draw(cx).clear(cx);
        if !is_empty {
            press("ctrl-end", window, cx);
        }
    });
    for character in scene.typed.chars() {
        let _ = window.update(cx, |_, window, cx| {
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
    if name == "taken" {
        editor.update(cx, |editor, cx| editor.set_waiting(vec![], cx));
    }
    // Images are read on another thread.
    wait(cx).await;
}

async fn wait(cx: &AsyncApp) {
    let time = Duration::from_millis(400);
    cx.background_executor().timer(time).await;
}

fn press(key: &'static str, window: &mut Window, cx: &mut gpui_kit::App) {
    let keystroke = Keystroke::parse(key).expect("the key exists");
    window.dispatch_keystroke(keystroke, cx);
}

fn suggestions(trigger: Trigger) -> Vec<Suggestion> {
    let file = |path: &str| {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        Suggestion {
            label: name.into(),
            detail: folder.into(),
            choice: Choice::File(File {
                path: path.into(),
                label: name.into(),
                is_here: false,
            }),
        }
    };
    let command = |name: &str, detail: &str| Suggestion {
        label: name.into(),
        detail: detail.into(),
        choice: Choice::Text(name.into()),
    };
    if trigger == Trigger::Command {
        return vec![
            command(
                "/review",
                "Looks for mistakes in the changes of this branch",
            ),
            command("/release", "Prepares a new version"),
            command("/rename", "Gives the session another name"),
        ];
    }
    vec![
        file("crates/sepulkit-desktop/src/main.rs"),
        file("crates/sepulkit-cli/src/main.rs"),
        file("crates/sepulkit-host/src/main.rs"),
        file("docs/maintenance.md"),
        Suggestion {
            label: "Main window flickers".into(),
            detail: "Session from yesterday".into(),
            choice: Choice::Session(Session {
                id: "3".into(),
                title: "Main window flickers".into(),
            }),
        },
        file("crates/sepulkit-tests/tests/all/main.rs"),
        file("spikes/typing-streaming/crates/app/src/main.rs"),
        file("crates/sepulkit-host/tests/domain.rs"),
        file("crates/sepulkit-tools/src/remain.rs"),
        file("domains.txt"),
    ]
}
