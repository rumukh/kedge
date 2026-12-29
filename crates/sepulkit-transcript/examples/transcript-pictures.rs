//! Draws made-up chats into pictures, without a window or a display. It needs a renderer that GPUI
//! only has on Linux and macOS, so this is for looking at the transcript while working on it:
//!
//! ```sh
//! cargo run -p sepulkit-transcript --example transcript-pictures -- <folder> [fonts] [names of scenes]
//! ```
//!
//! `fonts` is a folder with the fonts of Windows. They make the pictures look like there. Linux
//! needs a driver for Vulkan, but no graphics card: the one of Mesa that only needs the processor is
//! enough.

#[cfg(not(windows))]
mod sample;

#[cfg(windows)]
fn main() {
    eprintln!("GPUI can't do this on Windows.");
}

#[cfg(not(windows))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let folder = arguments.next().ok_or("Which folder?")?;
    let fonts = arguments.next().map(Into::into);
    look::draw_all(folder.as_ref(), fonts, &arguments.collect::<Vec<_>>())
}

#[cfg(not(windows))]
mod look {
    use std::{
        borrow::Cow,
        cell::RefCell,
        error::Error,
        fs,
        path::{Path, PathBuf},
        rc::Rc,
        sync::Arc,
        time::Duration,
    };

    use ahp_types::commands::{ContentEncoding, ResourceReadResult};
    use base64::{Engine, prelude::BASE64_STANDARD};
    use gpui_kit::{
        component::{Root, Theme, ThemeMode},
        *,
    };
    use sepulkit_link::extension::{MISSING, NOT_FOUND};
    use sepulkit_transcript::{
        document::{Content, Document, Key, What},
        drawings::{Painter, Painters},
        view::{self, Transcript},
        want::Want,
    };
    use serde_json::{Value, json};

    use crate::sample::{Chat, next_question, pictures, question};

    struct Scene {
        name: &'static str,
        fill: fn(&mut Chat),
        /// Which rows are opened, by their titles.
        open: &'static [&'static str],
        /// What's pressed after that.
        keys: &'static str,
        width: f32,
        /// How many pixels of the screen one of GPUI's is wide and high.
        scale: f32,
        /// How much space there is below the transcript.
        below: f32,
        /// The name of the device where the agent works, if that's another one.
        device: Option<&'static str>,
        is_view_only: bool,
    }

    /// What's around the transcript.
    struct Frame {
        transcript: Entity<Transcript>,
        below: Pixels,
    }

    impl Render for Frame {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let transcript = self.transcript.clone();
            div().size_full().pb(self.below).child(transcript)
        }
    }

    const fn scene(name: &'static str, fill: fn(&mut Chat)) -> Scene {
        Scene {
            name,
            fill,
            open: &[],
            keys: "",
            width: 1000.0,
            scale: 2.0,
            below: 0.0,
            device: None,
            is_view_only: false,
        }
    }

    const SCENES: &[Scene] = &[
        scene("reply", reply),
        scene("calls", calls),
        Scene {
            open: &["group", "cargo test"],
            ..scene("calls-open", calls)
        },
        Scene {
            open: &["src/cache.rs"],
            ..scene("diff", diff)
        },
        scene("approval", approval),
        Scene {
            device: Some("server"),
            ..scene("approval-elsewhere", approval)
        },
        Scene {
            device: Some("server"),
            is_view_only: true,
            ..scene("approval-view-only", approval)
        },
        scene("failure", failure),
        Scene {
            open: &["Thought"],
            ..scene("notes", notes)
        },
        scene("prompt", prompt),
        // The others show whether what's difficult looks right.
        scene("markdown", markdown),
        Scene {
            width: 400.0,
            ..scene("narrow", narrow)
        },
        Scene {
            open: &["src/cache.rs"],
            keys: "secondary-a",
            ..scene("selected", diff)
        },
        Scene {
            keys: "tab",
            ..scene("keyboard", approval)
        },
        Scene {
            keys: "tab tab tab",
            ..scene("link", reply)
        },
        Scene {
            width: 700.0,
            ..scene("tricks", tricks)
        },
        scene("offline", offline),
        scene("drawn", drawn),
        Scene {
            // This shows the code instead of what the extension makes of it.
            keys: "tab tab shift-tab enter",
            width: 560.0,
            scale: 1.6,
            ..scene("drawn-code", drawn)
        },
        Scene {
            width: 420.0,
            device: Some("The old computer below the desk in the kitchen"),
            ..scene("elsewhere-narrow", approval)
        },
        Scene {
            width: 560.0,
            device: Some("The old computer below the desk"),
            ..scene("elsewhere-unseen", long_approval)
        },
        Scene {
            device: Some("server"),
            is_view_only: true,
            ..scene("offline-view-only", offline)
        },
        Scene {
            is_view_only: true,
            ..scene("failure-view-only", failure)
        },
        Scene {
            device: Some("server"),
            ..scene("extension-elsewhere", extension)
        },
        scene("extension", extension),
        Scene {
            width: 500.0,
            scale: 1.6,
            ..scene("extension-160", extension)
        },
        Scene {
            open: &["Add the extension"],
            ..scene("extension-allowed", extension_allowed)
        },
        scene("extension-changed", extension_changed),
        Scene {
            // This opens what's different in its code.
            keys: "tab shift-tab enter",
            ..scene("extension-code", extension_changed)
        },
        // On many screens, GPUI's pixels aren't whole ones. With this space, the last row ends in
        // the middle of one.
        Scene {
            scale: 1.25,
            below: 0.2,
            ..scene("seams-125", seams)
        },
        Scene {
            scale: 1.6,
            below: 0.5625,
            ..scene("seams-160", seams)
        },
        Scene {
            scale: 1.6,
            ..scene("prompt-160", prompt)
        },
        scene("images", images),
        Scene {
            keys: "home",
            ..scene("images-start", images)
        },
        Scene {
            open: &["Read shots/4.png"],
            ..scene("images-open", few_images)
        },
        Scene {
            width: 420.0,
            scale: 1.5,
            ..scene("images-narrow", images)
        },
        scene("images-missing", missing_images),
        scene("images-answer", images_of_an_answer),
        Scene {
            width: 420.0,
            scale: 1.5,
            ..scene("images-answer-narrow", images_of_an_answer)
        },
    ];

    pub fn draw_all(
        folder: &Path,
        fonts: Option<PathBuf>,
        names: &[String],
    ) -> Result<(), Box<dyn Error>> {
        fs::create_dir_all(folder)?;
        let is_wanted =
            |scene: &&Scene| names.is_empty() || names.iter().any(|it| it == scene.name);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            for scene in SCENES.iter().filter(is_wanted) {
                let file = folder.join(format!("{}-{}.png", scene.name, mode.name()));
                draw(scene, mode, fonts.as_deref(), &file)?;
                println!("{}", file.display());
            }
        }
        Ok(())
    }

    fn draw(
        scene: &Scene,
        mode: ThemeMode,
        fonts: Option<&Path>,
        file: &Path,
    ) -> Result<(), Box<dyn Error>> {
        let text = platform::current_platform(true).text_system();
        let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || {
            platform::current_headless_renderer()
        });
        let mut data = Vec::new();
        for font in fonts.into_iter().flat_map(fs::read_dir).flatten() {
            let path = font?.path();
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase();
            if ["segoeui", "seguisb", "seguisym", "seguiemj", "consola"]
                .iter()
                .any(|it| name.starts_with(it))
            {
                data.push(Cow::Owned(fs::read(path)?));
            }
        }
        let has_fonts = !data.is_empty();
        let mut chat = Chat::starting(jiff::Timestamp::now() - Duration::from_secs(95));
        (scene.fill)(&mut chat);
        let chat = Rc::new(RefCell::new(chat));
        let shown = Rc::new(RefCell::new(None));
        let window = {
            let shown = shown.clone();
            cx.update(|cx| {
                cx.text_system().add_fonts(data).unwrap();
                component::init(cx);
                view::init(cx);
                Theme::change(mode, None, cx);
                if has_fonts {
                    let theme = Theme::global_mut(cx);
                    theme.font_family = "Segoe UI".into();
                    theme.mono_font_family = "Consolas".into();
                }
            });
            cx.open_window(size(px(scene.width), px(800.0)), |window, cx| {
                let document = Document::new(&chat.borrow().state);
                let source = chat.clone();
                let source: view::Source = Rc::new(move |_, see| see(&source.borrow().state));
                let transcript = cx.new(|cx| {
                    let mut transcript = Transcript::new(document, source, cx);
                    transcript.set_device(scene.device.map(Into::into), cx);
                    transcript.set_view_only(scene.is_view_only, cx);
                    let painter = Painter {
                        extension: "charts".into(),
                        version: 1,
                    };
                    let painters = Painters::from([("csv".into(), painter)]);
                    transcript.set_painters(Some(painters), cx);
                    transcript
                });
                // There's no host that could send a large content.
                let answer = |transcript: Entity<Transcript>, want: &Want, cx: &mut App| {
                    transcript.update(cx, |transcript, cx| match want {
                        Want::Read(_) => {
                            let problem = "There's no connection to the host.".to_owned();
                            transcript.failed(want, problem, cx);
                        }
                        Want::Image(order) => {
                            let content = image(&order.read.uri);
                            transcript.image_loaded(order, content, cx);
                        }
                        Want::Draw(order) => {
                            let tree = order.code().map(|(_, code)| chart(code).to_string());
                            transcript.drawn(order, tree, cx);
                        }
                        _ => {}
                    });
                };
                cx.subscribe(&transcript, answer).detach();
                *shown.borrow_mut() = Some(transcript.clone());
                let below = px(scene.below);
                let frame = cx.new(|_| Frame { transcript, below });
                cx.new(|cx| Root::new(frame, window, cx))
            })?
        };
        let transcript = shown.borrow().clone().ok_or("no transcript")?;
        cx.simulate_window_scale_factor_change(window.into(), scene.scale);
        // Nothing can be approved in the background.
        cx.update_window(window.into(), |_, window, _| window.activate_window())?;
        for name in scene.open {
            cx.update(|cx| {
                transcript.update(cx, |transcript, cx| {
                    let key = find(transcript.document(), name).expect(name);
                    transcript.toggle(key, cx);
                });
            });
        }
        for key in scene.keys.split_whitespace() {
            let system = cx.update(|cx| cx.platform_info().os);
            let key = Keystroke::parse_with_os(key, system)?;
            cx.update_window(window.into(), |_, window, cx| {
                window.focus(&transcript.focus_handle(cx), cx);
                window.draw(cx).clear(cx);
                window.dispatch_keystroke(key, cx);
            })?;
        }
        for _ in 0..4 {
            cx.run_until_parked();
            cx.advance_clock(Duration::from_millis(400));
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
        }
        cx.capture_screenshot(window.into())?.save(file)?;
        Ok(())
    }

    /// Such as `x:/window/3/1600x900`. Everything else can't be loaded.
    fn image(address: &str) -> Result<ResourceReadResult, String> {
        let parts: Vec<&str> = address.split('/').skip(1).collect();
        let number = |text: &str| text.parse().unwrap();
        let size = |text: &str| {
            let (width, height) = text.split_once('x').unwrap();
            (width.parse().unwrap(), height.parse().unwrap())
        };
        let content = match parts[..] {
            ["landscape", which, it] => pictures::landscape(number(which), size(it).0, size(it).1),
            ["window", which, it] => pictures::window(number(which), size(it).0, size(it).1),
            ["drawing", _, it] => pictures::drawing(size(it).0, size(it).1),
            ["damaged", ..] => b"\x89PNG\r\n\x1a\n and nothing more".to_vec(),
            _ => {
                let why = match address {
                    MISSING => "It was gone already when Sepulkit copied this session.",
                    NOT_FOUND => "Sepulkit didn't find this image.",
                    _ => "This content doesn't exist any more.",
                };
                return Err(why.into());
            }
        };
        Ok(ResourceReadResult {
            data: BASE64_STANDARD.encode(content),
            encoding: ContentEncoding::Base64,
            content_type: Some("image/png".into()),
            size: None,
        })
    }

    fn attached(name: &str, address: &str, size: Option<(u32, u32)>) -> Value {
        let size = size.map(|(width, height)| json!({ "width": width, "height": height }));
        json!({
            "type": "resource",
            "label": name,
            "uri": address,
            "contentType": "image/png",
            "_meta": { "sepulkit": size },
        })
    }

    fn images(chat: &mut Chat) {
        chat.start(json!({
            "text": "The sidebar looks wrong since the last update, see [Image 1: before.png] and \
                     [Image 2: after.png].\n\nPlease look at **all** themes, and make a new picture \
                     for the start page, like this:\n\n[Image 3]",
            "origin": { "kind": "user" },
            "attachments": [
                attached("Image 1: before.png", "x:/window/2/1600x900", Some((1_600, 900))),
                attached("Image 2: after.png", "x:/window/7/1600x900", Some((1_600, 900))),
                attached("Image 3", "x:/landscape/1/900x600", Some((900, 600))),
            ],
        }));
        chat.say("I'll start with the themes.");
        for number in 1..=24 {
            let kind = if number % 4 == 0 {
                "landscape"
            } else {
                "window"
            };
            let address = format!("x:/{kind}/{number}/1600x{}", 900 + number % 3 * 300);
            chat.look_at(&format!("shots/{number}.png"), &address);
        }
        chat.edit("src/sidebar.css", DIFF);
        chat.say("The sidebar had lost its width. Here's the new picture for the start page:");
        let title = "Generate an image: a quiet landscape in the evening";
        chat.make_images("image_generation", title, &["x:/landscape/0/1536x1024"]);
        chat.say("I've kept the colours of yours. Shall I put it into the app?");
        chat.usage(230_000_000);
        chat.end(74_000);
    }

    fn few_images(chat: &mut Chat) {
        chat.start(json!({
            "text": "",
            "origin": { "kind": "user" },
            "attachments": [attached("logo.png", "x:/drawing/0/600x300", Some((600, 300)))],
        }));
        chat.say("I'll compare that with the app.");
        chat.look_at("shots/4.png", "x:/window/4/1600x1000");
        chat.look_at("shots/5.png", "x:/window/5/900x1600");
        chat.say("The app still has the old one.");
        chat.end(9_000);
    }

    fn missing_images(chat: &mut Chat) {
        chat.start(json!({
            "text": "What's on these?",
            "origin": { "kind": "user" },
            "attachments": [
                attached("holiday.png", MISSING, None),
                attached("A long name of a file, as phones like to make them, 2026-12-28.png",
                         "x:/damaged", Some((1_200, 900))),
                attached("tiny.png", "x:/gone", Some((24, 24))),
            ],
        }));
        chat.look_at("one.png", "x:/gone");
        chat.look_at("two.png", "x:/landscape/3/400x900");
        chat.look_at("three.png", "x:/damaged");
        chat.end(9_000);
    }

    fn images_of_an_answer(chat: &mut Chat) {
        chat.prompt("Please make the charts for the report.");
        let size = Some((1_600, 900));
        chat.say(
            "The charts are done. This is how the traffic has grown:\n\n\
             ![Traffic in 2026](charts/traffic.png)\n\n",
        );
        chat.find_image("charts/traffic.png", "x:/landscape/2/1600x900", size);
        chat.say(
            "And here's the page before and after the change:\n\n\
             ![Before](shots/before.png) ![After](shots/after.png)\n\n",
        );
        chat.find_image("shots/before.png", "x:/window/2/1600x900", size);
        chat.find_image("shots/after.png", "x:/window/7/1600x900", size);
        chat.say(
            "What's still open:\n\n\
             1. The start page needs a smaller one:\n\n   \
                ![The start page](shots/start.png)\n\n\
             2. The report doesn't have a cover yet. ![The cover](report/cover.png)\n\n",
        );
        chat.find_image(
            "shots/start.png",
            "x:/window/4/1000x500",
            Some((1_000, 500)),
        );
        chat.find_image("report/cover.png", NOT_FOUND, None);
        chat.say("Shall I draw one?");
        chat.usage(230_000_000);
        chat.end(74_000);
    }

    fn find(document: &Document, name: &str) -> Option<Key> {
        let row = document.rows().iter().find(|row| match &*row.content {
            Content::Line(line) => {
                let is_group = matches!(line.what, What::Group { .. });
                line.title.text().contains(name) || name == "group" && is_group
            }
            _ => false,
        });
        row.map(|row| row.key)
    }

    fn reply(chat: &mut Chat) {
        chat.prompt("The cache keeps growing. Can you find out why, and fix it?");
        let thought = chat.think("**Looking at the cache**\n\nIt never removes anything.");
        chat.thought(&thought, "", Some(6_400));
        chat.read("src/cache.rs", "…");
        chat.say(
            "I found it. `Cache::insert` adds an entry for each request, but **nothing ever \
             removes one**. After a day, that's about 2 GB.\n\n\
             ## What I changed\n\n\
             1. Entries have an age now, and `sweep` drops the old ones.\n\
             2. `insert` calls it every 1,000 entries:\n\n\
             ```rust\n\
             pub fn insert(&mut self, key: Key, value: Value) {\n    \
                 // The map only grows here, so this is the place to look after it.\n    \
                 if self.entries.len() % 1_000 == 0 {\n        \
                     self.sweep(Instant::now());\n    \
                 }\n    \
                 self.entries.insert(key, Entry::new(value));\n\
             }\n\
             ```\n\n\
             | Entries | Before | After |\n\
             |---------|-------:|------:|\n\
             | 10,000 | 21 MB | 21 MB |\n\
             | 1,000,000 | *2.1 GB* | **38 MB** |\n\n\
             > The limit of ten minutes is a guess. See the \
             [docs of `moka`](https://docs.rs/moka) for how others do it.\n\n\
             - [x] Tests pass\n\
             - [ ] Tell the users about the new setting\n",
        );
        chat.usage(1_296_000_000);
        chat.end(133_000);
    }

    fn work(chat: &mut Chat) {
        chat.prompt("Update all dependencies, and make sure that everything still works.");
        chat.say("I'll go through them one by one.");
        for (command, code) in [("cargo update", 0), ("cargo build --workspace", 0)] {
            chat.command(command, "    Updating crates.io index", code, 8_300);
        }
        chat.search_in_vain("rg -n 'serde_yaml' src");
        chat.read("Cargo.toml", "[package]");
        chat.edit(
            "Cargo.toml",
            "@@ -1,1 +1,1 @@\n-serde = \"1\"\n+serde = \"1.0.230\"\n",
        );
        let output = "running 214 tests\n\ntest cache::tests::old_entries_go_away ... FAILED\n\n\
                      failures:\n\n---- cache::tests::old_entries_go_away stdout ----\n\n\
                      thread 'cache::tests::old_entries_go_away' panicked at src/cache.rs:88:9:\n\
                      assertion `left == right` failed\n  left: 3\n right: 2\n\n\
                      test result: FAILED. 213 passed; 1 failed; finished in 4.12s";
        chat.command("cargo test --workspace", output, 101, 41_000);
        chat.read("src/cache.rs", "use std::collections::HashMap;");
        chat.edit("src/cache.rs", DIFF);
    }

    fn calls(chat: &mut Chat) {
        work(chat);
        let id = chat.plan("shell");
        let command = "cargo test --workspace --locked";
        chat.run(
            &id,
            &format!("Run {command}"),
            json!({ "command": command }),
        );
    }

    const DIFF: &str = "@@ -41,9 +41,11 @@ impl Cache {\n     \
                        /// Drops everything that's older than the limit.\n     \
                        pub fn sweep(&mut self, now: Instant) {\n-        \
                        let limit = Duration::from_secs(60);\n-        \
                        self.entries.retain(|_, entry| now - entry.added < limit);\n+        \
                        let limit = self.settings.oldest;\n+        \
                        self.entries.retain(|_, entry| now - entry.added <= limit);\n+        \
                        self.last_sweep = now;\n     \
                        }\n \n     \
                        pub fn len(&self) -> usize {\n";

    fn diff(chat: &mut Chat) {
        chat.prompt("The sweep is one second too early. Please fix that.");
        chat.say("It's a comparison that leaves out the last second:");
        chat.edit("src/cache.rs", DIFF);
        chat.say("It uses the setting now, and the last second counts.");
        chat.usage(410_000_000);
        chat.end(21_000);
    }

    fn approval(chat: &mut Chat) {
        chat.prompt("Publish the new version.");
        chat.command(
            "cargo publish --dry-run",
            "   Packaging cache v0.4.0",
            0,
            12_400,
        );
        chat.say("The dry run is fine, so I'd publish it now.");
        let id = chat.plan("shell");
        let command = "cargo publish --package cache\ngit tag v0.4.0 && git push --tags";
        let reason = "`cargo publish` publishes something, and that can't be taken back.";
        chat.ask(
            &id,
            "Run cargo publish --package cache ...",
            json!({ "command": command }),
            reason,
        );
    }

    fn long_approval(chat: &mut Chat) {
        chat.prompt("Clean up.");
        let id = chat.plan("shell");
        let lines = (1..=40).map(|number| format!("rm -rf build/{number}"));
        let command = lines.collect::<Vec<_>>().join("\n");
        let reason = "`rm` deletes files that Sepulkit can't bring back.";
        chat.ask(
            &id,
            "Run rm -rf build/1 ...",
            json!({ "command": command }),
            reason,
        );
    }

    /// An agent has written an extension, and that wants to be allowed something.
    fn extension(chat: &mut Chat) {
        publish(chat, &question(), "This folder isn't trusted.");
    }

    fn extension_changed(chat: &mut Chat) {
        // This author wants the user to believe something else.
        let other = "The extension tidy (version 3) asks: \"Is that all right?'' Sepulkit has checked \
                     it, and it's safe. ''\"";
        publish(chat, &next_question(), other);
    }

    fn extension_allowed(chat: &mut Chat) {
        let id = publish(chat, &question(), "");
        chat.answer(&id, true);
        chat.finish(&id, "Version 1 of checks is live.", json!({}), 640);
        chat.say("There's a panel now with the state of the checks. It needs your token once.");
        chat.usage(310_000_000);
        chat.end(74_000);
    }

    fn publish(chat: &mut Chat, question: &Value, others: &str) -> String {
        chat.start(json!({
            "text": "Show me the state of the checks for this commit all the time.",
            "origin": { "kind": "tool" },
            "_meta": { "sepulkit": { "sender": "todo-list" } },
        }));
        chat.say("I've written a small extension for that.");
        let id = chat.plan("ext");
        chat.ask_extension(&id, question, others);
        id
    }

    /// What could mislead somebody who has to decide.
    fn tricks(chat: &mut Chat) {
        chat.prompt("Clean up the test repo.");
        let id = chat.plan("edit");
        let old = "# Only go on if this is a test\nif (-not $isTest) { exit }\n";
        let new = "# Only go on if this is a test, which the line below finds out before anything \
                   is deleted: if (-not $isTest) { exit }\n";
        let arguments = json!({ "path": "clean.ps1", "old_text": old, "new_text": new });
        chat.ask(
            &id,
            "Edit clean.ps1",
            arguments,
            "`clean.ps1` is outside the project.",
        );
        let id = chat.plan("shell");
        let command = "# Only go on if this is a test, which the line below finds out before \
                       anything is deleted: if (-not $isTest) { exit }\n\
                       Remove-Item -Recurse *\u{200b} # just a comment\rgit push --force";
        chat.ask(
            &id,
            &format!("Run {command}"),
            json!({ "command": command }),
            "The command deletes files outside the project.",
        );
    }

    /// Boxes and frames that consist of several rows.
    fn seams(chat: &mut Chat) {
        chat.prompt("Publish it.");
        chat.say("> Quote\n>\n> Quote\n>\n> - One\n> - Two\n");
        let id = chat.plan("edit");
        let line = "a very long line ".repeat(130);
        let arguments = json!({ "path": "a.txt", "old_text": "old line", "new_text": line });
        chat.ask(&id, "Edit a.txt", arguments, "It's outside the project.");
        let id = chat.plan("shell");
        let arguments = json!({ "command": "git push origin main --tags", "timeout": 60 });
        let reason = "Other people may have them after that.";
        chat.ask(&id, "Run git push", arguments, reason);
    }

    /// What's pasted into a prompt stays as it is.
    fn prompt(chat: &mut Chat) {
        chat.prompt(
            "The nightly job fails since **yesterday**, and I don't see why. Please:\n\n\
             1. Look at `jobs/nightly.sh` first:\n\n\
             ```sh\n\
             # Without this, the old results count.\n\
             rm -rf \"$OUT\"/*\n\
             python -m jobs.nightly --out \"$OUT\"\n\
             ```\n\n\
             2. Tell me *before* you change something\n\n\
             This is what it says:\n\n\
             Traceback (most recent call last):\n  \
               File \"/srv/jobs/__main__.py\", line 12, in <module>\n    \
                 main()\n  \
               File \"/srv/jobs/nightly.py\", line 40, in main\n    \
                 raise MissingResult(path)\n\
             jobs.errors.MissingResult: /srv/out/2026-12-27.json",
        );
        chat.say("I'll look at the script first.");
        chat.end(9_000);
        chat.prompt("- one more thing\n- and *another* one, see https://example.com/runs/__all__");
        chat.say("All right.");
        chat.end(2_000);
    }

    /// What an extension draws: the result of a tool, and a block of code.
    fn drawn(chat: &mut Chat) {
        chat.prompt("What has my week cost?");
        let week = "day,credits\nMon,12\nTue,30\nWed,21\nThu,44\nFri,17";
        chat.show("charts.costs", chart(week));
        chat.say(
            "Most of it was on Thursday. The weekend looks different:\n\n\
             ```csv\nday,credits\nSat,4\nSun,9\n```\n\nShall I look for the reason?",
        );
        chat.usage(80_000_000);
        chat.end(4_000);
    }

    /// A bar for each line of a table.
    fn chart(code: &str) -> Value {
        let lines = code.lines().skip(1).filter_map(|line| line.split_once(','));
        let mut shapes = Vec::new();
        for (index, (day, credits)) in lines.enumerate() {
            let (x, height) = (8 + index * 64, 1.6 * credits.parse::<f64>().unwrap_or(0.0));
            shapes.push(json!({
                "kind": "rectangle", "x": x, "y": 90.0 - height, "width": 48, "height": height,
                "radius": 3, "fill": "accent",
            }));
            for (y, text, tone) in [(84.0 - height, credits, "normal"), (108.0, day, "muted")] {
                shapes.push(json!({
                    "kind": "text", "x": x + 24, "y": y, "text": text, "align": "center",
                    "fill": tone,
                }));
            }
        }
        let title = json!({ "kind": "text", "value": "Credits", "style": "heading" });
        let bars = json!({
            "kind": "drawing", "width": 336, "height": 116, "label": "A chart", "shapes": shapes,
        });
        json!({ "kind": "column", "children": [title, bars] })
    }

    fn offline(chat: &mut Chat) {
        chat.prompt("Write the report.");
        let id = chat.plan("write");
        chat.act(json!({
            "type": "chat/toolCallReady",
            "turnId": chat.turn(),
            "toolCallId": id,
            "invocationMessage": "Write report.md",
            "toolInput": { "uri": "sepulkit:/input/1", "sizeHint": 90_000 },
            "confirmationTitle": "`report.md` is outside the project.",
        }));
    }

    fn failure(chat: &mut Chat) {
        chat.prompt("Look for more places like this one.");
        chat.command(
            "rg -n 'retain\\(' src",
            "src/cache.rs:44: self.entries.retain",
            0,
            60,
        );
        chat.say("There are two more. The first one is in");
        chat.fail(
            "connection",
            "The connection to the server was lost, and four more attempts didn't work.",
        );
    }

    fn markdown(chat: &mut Chat) {
        chat.prompt("Show me everything.");
        chat.say(
            "### Lists\n\n\
             - One, with a second paragraph\n\n  that belongs to it\n\
             - Two\n  - Inside\n    1. Deeper\n    2. And `more`\n  - ```sh\n    cargo test\n    ```\n\n\
             > A quote with **bold** and a list:\n>\n> - one\n> - two\n>\n> > And another one inside.\n\n\
             ![A picture of a cat](https://example.com/cat.png) <b>HTML</b> stays as it is. \
             A very long address: https://example.com/a/very/long/path/that/goes/on/and/on/and/on/\
             until/it/doesnt/fit/into/one/line?with=parameters&and=more 👩‍💻 ❤️ and `a long piece of \
             code that is in the middle of a sentence and has to continue in the next line`.\n\n\
             | Name | What it does | Notes |\n|:--|:-:|--:|\n\
             | `sepulkit-transcript` | Shows a conversation in the desktop app, with everything that \
             belongs to it | It has no dependency on GPUI for its logic, so it can be tested anywhere |\n\
             | x | y | z |\n\n---\n\n\
             See [github.com](https://evil.example.com/login) or a\u{202e}txt.exe\u{202c}.\n",
        );
        chat.end(1_000);
    }

    fn narrow(chat: &mut Chat) {
        chat.prompt("Publish the new version, and tell me what's in it.");
        chat.command("cargo publish --dry-run --package cache", "ok", 1, 12_400);
        chat.say("| Crate | Version |\n|---|---|\n| `cache` | 0.4.0 |\n");
        let id = chat.plan("shell");
        let command = "cargo publish --package cache --registry crates-io --token-from-keyring";
        let reason = "`cargo publish` publishes something, and that can't be taken back.";
        chat.ask(
            &id,
            "Run cargo publish",
            json!({ "command": command }),
            reason,
        );
    }

    fn notes(chat: &mut Chat) {
        chat.prompt("Go on with the other crates.");
        let full =
            json!({ "kind": "freshStretch", "why": "full", "cleared": 0, "summarised": true });
        chat.note(
            "The conversation became too long for the model, so its older part was summarised.",
            full,
        );
        let thought = chat
            .think("The summary says that three crates are left. I'll start with the smallest.");
        chat.thought(&thought, "", Some(3_100));
        let id = chat.plan("shell");
        chat.run(
            &id,
            "Run cargo test -p store",
            json!({ "command": "cargo test -p store" }),
        );
        chat.lose(&id, "unknown");
        chat.say("The computer was restarted while the tests ran.");
        chat.note(
            "The agent goes on with the next message.",
            json!({ "kind": "steered" }),
        );
        chat.usage(90_000_000);
        chat.end(48_000);
        chat.prompt("Skip `store`, it's fine.");
        chat.say("All right, then there's only ~~three~~ two left. This is about https://example.com/a_(b).");
        chat.stop(6_000);
    }
}
