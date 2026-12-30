//! Measures how long the transcript keeps the UI thread busy, with the fonts and the text shaping
//! of the system but without a visible window. What the graphics card and the screen need comes on
//! top of that.
//!
//! ```sh
//! cargo run --release -p sepulkit-transcript --example transcript-speed -- [part of a title]
//! ```

mod sample;

fn main() {
    speed::run();
}

mod speed {
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::Arc,
        time::{Duration, Instant},
    };

    use ahp_types::commands::{ContentEncoding, ResourceReadResult};
    use base64::{Engine, prelude::BASE64_STANDARD};
    use gpui_kit::{component, prelude::*, *};
    use sepulkit_transcript::{
        call::Detail,
        document::{Content, Document, Key, What},
        find::{Index, Query},
        view::{self, Transcript},
        want::Want,
    };
    use serde_json::json;

    use crate::sample::{Chat, pictures};

    /// How often everything is done.
    const RUNS: usize = 5;

    pub fn run() {
        let wanted = std::env::args().nth(1).unwrap_or_default();
        let repeat = |stage: &mut Stage, title: &str, scenario: fn(&mut Stage) -> Times| {
            if title.contains(&wanted) {
                repeat(stage, title, scenario);
            }
        };
        let mut stage = Stage::new();
        let first = stage.open(chat(20, 10));
        let fonts = time(|| stage.show(&first));
        println!("The first picture, for which the fonts are loaded: {fonts:.0?}\n");
        println!(
            "{:<44} {:^31}   {:^15}",
            "In milliseconds", "undisturbed", "as measured"
        );
        let columns = ["median", "p95", "p99", "most", "p99", "most"];
        let columns = columns.map(|column| format!("{column:>7}")).join(" ");
        println!("{:<44} {columns}", "");
        repeat(&mut stage, "Opening and switching", long_chats);
        repeat(
            &mut stage,
            "A reply of 200 KB, 60 characters every 16 ms",
            |stage| streaming(stage, REPLY),
        );
        repeat(&mut stage, "The same in a single paragraph", |stage| {
            streaming(stage, "and it goes **on** and `on` ")
        });
        repeat(&mut stage, "A turn with 600 calls", many_calls);
        repeat(&mut stage, "An output with 6,000 lines", long_output);
        repeat(&mut stage, "Moving in 3,000 turns", moving);
        repeat(&mut stage, "3,000 turns with 21,000 images", images);
        // As much as a model can know at once, and thirty times as much.
        repeat(
            &mut stage,
            "Looking for a text in 200,000 tokens",
            |stage| looking(stage, 100),
        );
        repeat(&mut stage, "Looking for a text in 3,000 turns", |stage| {
            looking(stage, 3_000)
        });
    }

    /// The time of each step, in milliseconds.
    type Times = Vec<(&'static str, Vec<f64>)>;

    /// Other programs disturb every run, but not always the same steps. So the fastest time of
    /// each step says how long it really takes.
    fn repeat(stage: &mut Stage, title: &str, scenario: fn(&mut Stage) -> Times) {
        println!("\n{title}");
        let runs: Vec<Times> = (0..RUNS).map(|_| scenario(stage)).collect();
        for (index, (name, steps)) in runs[0].iter().enumerate() {
            let mut all: Vec<f64> = runs.iter().flat_map(|run| run[index].1.clone()).collect();
            let fastest = |step: usize| {
                let times = runs.iter().map(|run| run[index].1[step]);
                times.fold(f64::MAX, f64::min)
            };
            let mut fastest: Vec<f64> = (0..steps.len()).map(fastest).collect();
            fastest.sort_by(f64::total_cmp);
            all.sort_by(f64::total_cmp);
            let at = |times: &[f64], share: f64| {
                let index = (times.len() - 1) as f64 * share;
                format!("{:>7.2}", times[index.round() as usize])
            };
            let undisturbed = [0.5, 0.95, 0.99, 1.0].map(|share| at(&fastest, share));
            let measured = [0.99, 1.0].map(|share| at(&all, share));
            println!(
                "{name:<44} {} {}",
                undisturbed.join(" "),
                measured.join(" ")
            );
        }
    }

    /// A window that shows one of several transcripts, as the app does.
    struct Stage {
        cx: HeadlessAppContext,
        window: WindowHandle<Shown>,
    }

    struct Shown {
        transcript: Option<Entity<Transcript>>,
        width: Pixels,
    }

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(self.width)
                .h_full()
                .children(self.transcript.clone())
        }
    }

    struct Open {
        chat: Rc<RefCell<Chat>>,
        transcript: Entity<Transcript>,
    }

    impl Stage {
        fn new() -> Self {
            // On Windows, there's no text without a display.
            let is_headless = !cfg!(windows);
            let text = platform::current_platform(is_headless).text_system();
            let mut cx = HeadlessAppContext::with_platform(text, Arc::new(()), || Ok(None));
            cx.update(|cx| {
                component::init(cx);
                view::init(cx);
            });
            let size = size(px(1200.0), px(1300.0));
            let window = cx.open_window(size, |_, cx| {
                cx.new(|_| Shown {
                    transcript: None,
                    width: size.width,
                })
            });
            let window = window.expect("a window that nobody sees");
            Self { cx, window }
        }

        fn open(&mut self, chat: Chat) -> Open {
            let document = Document::new(&chat.state);
            self.open_prepared(chat, document)
        }

        fn open_prepared(&mut self, chat: Chat, document: Document) -> Open {
            let chat = Rc::new(RefCell::new(chat));
            let source = chat.clone();
            let source: view::Source = Rc::new(move |_, see| see(&source.borrow().state));
            let transcript = self
                .cx
                .update(|cx| cx.new(|cx| Transcript::new(document, source, cx)));
            Open { chat, transcript }
        }

        /// Changes what's around the transcript, and draws it.
        fn change(&mut self, change: impl FnOnce(&mut Shown)) {
            let shown = self.window.root(&mut self.cx).unwrap();
            self.cx.update(|cx| {
                shown.update(cx, |shown, cx| {
                    change(shown);
                    cx.notify();
                });
            });
        }

        fn show(&mut self, open: &Open) {
            let transcript = open.transcript.clone();
            self.change(|shown| shown.transcript = Some(transcript));
        }

        /// Changes the transcript, and draws it.
        fn update(
            &mut self,
            open: &Open,
            change: impl FnOnce(&mut Transcript, &mut Context<Transcript>),
        ) {
            let transcript = open.transcript.clone();
            self.cx.update(|cx| transcript.update(cx, change));
        }

        /// The last row with such a content.
        fn find(&mut self, open: &Open, is_it: impl Fn(&Content) -> bool) -> Key {
            self.cx.update(|cx| {
                let rows = open.transcript.read(cx).document().rows();
                let row = rows.iter().rev().find(|row| is_it(&row.content));
                row.expect("a row").key
            })
        }

        /// Whenever the transcript needs an image, it gets this one.
        fn send_images(&mut self, open: &Open, content: &[u8]) {
            let result = ResourceReadResult {
                data: BASE64_STANDARD.encode(content),
                encoding: ContentEncoding::Base64,
                content_type: Some("image/png".into()),
                size: None,
            };
            let answer = move |transcript: Entity<Transcript>, want: &Want, cx: &mut App| {
                if let Want::Image(order) = want {
                    let result = Ok(result.clone());
                    transcript.update(cx, |it, cx| it.image_loaded(order, result, cx));
                }
            };
            let transcript = open.transcript.clone();
            self.cx
                .update(|cx| cx.subscribe(&transcript, answer).detach());
        }

        fn wait(&mut self, milliseconds: u64) {
            self.cx.advance_clock(Duration::from_millis(milliseconds));
        }
    }

    fn measure(
        times: &mut Times,
        name: &'static str,
        count: usize,
        mut run: impl FnMut(usize) -> Duration,
    ) {
        let steps = (0..count).map(|step| run(step).as_secs_f64() * 1e3);
        times.push((name, steps.collect()));
    }

    fn time(run: impl FnOnce()) -> Duration {
        let start = Instant::now();
        run();
        start.elapsed()
    }

    const REPLY: &str = "I looked at `Cache::insert`, and it **never removes** anything. So the \
        map grows with each request, and after a day it has about two gigabytes. There are three \
        ways to change that, and the second one is the simplest:\n\n\
        1. Give each entry an age, and drop the old ones from time to time.\n\
        2. Limit how many there are.\n\
        3. Use [a crate](https://docs.rs/moka) that does both.\n\n\
        ```rust\npub fn insert(&mut self, key: Key, value: Value) {\n    \
        // This is the only place where the map grows.\n    \
        if self.entries.len() % 1_000 == 0 {\n        self.sweep(Instant::now());\n    }\n    \
        self.entries.insert(key, Entry::new(value));\n}\n```\n\n\
        | Entries | Before | After |\n|---|--:|--:|\n| 10,000 | 21 MB | 21 MB |\n\
        | 1,000,000 | 2.1 GB | 38 MB |\n\nTell me which one you'd like.\n\n";

    fn output(lines: usize) -> String {
        let lines = (0..lines).map(|line| format!("test cache::tests::number_{line} ... ok\n"));
        lines.collect()
    }

    const DIFF: &str = "@@ -41,4 +41,5 @@\n pub fn sweep(&mut self, now: Instant) {\n-    \
        self.entries.retain(|_, entry| now - entry.added < limit);\n+    \
        let limit = self.settings.oldest;\n+    \
        self.entries.retain(|_, entry| now - entry.added <= limit);\n }\n";

    fn turn(chat: &mut Chat, calls: usize) {
        chat.prompt("The cache keeps growing. Can you find out why, and fix it?");
        let thought = chat.think("**Looking at the cache**\n\nIt never removes anything.");
        chat.thought(&thought, "", Some(6_400));
        for call in 0..calls {
            match call % 4 {
                0 => chat.command("cargo test --workspace", &output(30), 0, 4_100),
                1 => chat.read("src/cache.rs", &output(20)),
                2 => chat.edit("src/cache.rs", DIFF),
                _ => chat.command("rg -n 'retain' src", "src/cache.rs:44", 1, 60),
            };
            if call % 16 == 15 {
                chat.say("Now I'll go on with the next one.");
            }
        }
        chat.say(REPLY);
        chat.usage(1_296_000_000);
        chat.end(133_000);
    }

    fn chat(turns: usize, calls: usize) -> Chat {
        let mut chat = Chat::default();
        for _ in 0..turns {
            turn(&mut chat, calls);
        }
        chat
    }

    fn long_chats(stage: &mut Stage) -> Times {
        let mut times = Times::new();
        // What the run before has left there shouldn't be freed while something is measured.
        stage.change(|shown| shown.transcript = None);
        let page = chat(20, 10);
        measure(
            &mut times,
            "Prepare a page of 20 turns (any thread)",
            20,
            |_| time(|| drop(Document::new(&page.state))),
        );
        let all = chat(3_000, 10);
        measure(&mut times, "Prepare 3,000 turns (any thread)", 5, |_| {
            time(|| drop(Document::new(&all.state)))
        });
        measure(
            &mut times,
            "Show a page of 20 turns for the first time",
            20,
            |_| {
                let open = stage.open(chat(20, 10));
                time(|| stage.show(&open))
            },
        );
        let mut opened = Vec::new();
        let mut prepared = [all, chat(3_000, 10)].map(Some);
        measure(&mut times, "Open 3,000 prepared turns", 2, |at| {
            let chat = prepared[at].take().unwrap();
            let document = Document::new(&chat.state);
            time(|| {
                opened.push(stage.open_prepared(chat, document));
                stage.show(&opened[at]);
            })
        });
        let [first, second] = &opened[..] else {
            unreachable!()
        };
        measure(&mut times, "Switch between two of them", 200, |at| {
            let open = [first, second][at % 2];
            time(|| stage.show(open))
        });
        measure(
            &mut times,
            "A key press in the editor beside it",
            200,
            |_| time(|| stage.change(|_| {})),
        );
        // The chat itself belongs to the app.
        let mut chats = Vec::new();
        measure(&mut times, "Close both of them", 2, |_| {
            let open = opened.pop().unwrap();
            stage.show(&open);
            let Open { chat, transcript } = open;
            chats.push(chat);
            time(|| {
                drop(transcript);
                stage.change(|shown| shown.transcript = None);
                // GPUI may keep something of the last picture.
                stage.change(|_| {});
                stage.change(|_| {});
            })
        });
        measure(&mut times, "Free their states (the app)", 2, |_| {
            let chat = chats.pop();
            time(|| drop(chat))
        });
        times
    }

    fn looking(stage: &mut Stage, turns: usize) -> Times {
        const TEXT: &str = "cache::tests::number_19";
        let mut times = Times::new();
        stage.change(|shown| shown.transcript = None);
        let chat = chat(turns, 10);
        let mut document = Document::new(&chat.state);
        let mut index = Index::default();
        measure(&mut times, "Copy all turns", 1, |_| {
            let mut copies = None;
            let took = time(|| copies = Some(document.copies(usize::MAX)));
            index.take(copies.unwrap());
            took
        });
        measure(&mut times, "Read them (another thread)", 1, |_| {
            time(|| {
                index.work(|| false);
            })
        });
        measure(&mut times, "Find it (another thread)", 46, |at| {
            let query = Query::new(&TEXT[..=at % TEXT.len()]).unwrap();
            time(|| {
                index.find(&query, None, || false);
            })
        });
        document.forget_copies();
        let open = stage.open_prepared(chat, document);
        stage.show(&open);
        // Until the first text is found, the other thread has to read everything.
        stage.update(&open, |transcript, cx| transcript.find("nowhere", cx));
        stage.wait(1_000);
        measure(&mut times, "A key press in the field", 230, |at| {
            let text = &TEXT[..=at % TEXT.len()];
            let took = time(|| stage.update(&open, |transcript, cx| transcript.find(text, cx)));
            stage.wait(300);
            took
        });
        measure(&mut times, "Go to the next hit", 300, |_| {
            let took =
                time(|| stage.update(&open, |transcript, cx| transcript.find_next(true, cx)));
            stage.wait(16);
            took
        });
        measure(
            &mut times,
            "A key press in the editor meanwhile",
            200,
            |_| time(|| stage.change(|_| {})),
        );
        measure(&mut times, "Close the field", 1, |_| {
            time(|| stage.update(&open, Transcript::end_finding))
        });
        times
    }

    fn streaming(stage: &mut Stage, reply: &str) -> Times {
        let mut times = Times::new();
        let mut chat = chat(3_000, 10);
        chat.prompt("Write a lot.");
        let part = chat.say("");
        let open = stage.open(chat);
        stage.show(&open);
        let text = reply.repeat(200_000 / reply.len());
        let chars: Vec<char> = text.chars().collect();
        let pieces: Vec<String> = chars
            .chunks(60)
            .map(|piece| piece.iter().collect())
            .collect();
        let part_of = |stage: &mut Stage, piece: &String| {
            open.chat.borrow_mut().more(&part, piece);
            stage.wait(16);
            time(|| stage.update(&open, |transcript, cx| transcript.changed(cx)))
        };
        let third = pieces.len() / 3;
        for (name, pieces) in [
            ("The first third", &pieces[..third]),
            ("The second third", &pieces[third..third * 2]),
            ("The last third", &pieces[third * 2..]),
        ] {
            measure(&mut times, name, pieces.len(), |at| {
                part_of(stage, &pieces[at])
            });
        }
        stage.update(&open, |transcript, cx| {
            transcript.scroll_by(px(-3_000.0), cx)
        });
        measure(&mut times, "While reading something above", 500, |at| {
            part_of(stage, &pieces[at % pieces.len()])
        });
        times
    }

    fn many_calls(stage: &mut Stage) -> Times {
        let mut times = Times::new();
        let mut chat = chat(3_000, 10);
        chat.prompt("Do a lot.");
        for _ in 0..150 {
            chat.command("cargo test --workspace", &output(30), 0, 4_100);
            chat.read("src/cache.rs", &output(20));
            chat.edit("src/cache.rs", DIFF);
            chat.command("rg -n 'retain' src", "src/cache.rs:44", 1, 60);
        }
        let open = stage.open(chat);
        stage.show(&open);
        measure(&mut times, "One more call starts", 100, |_| {
            let mut chat = open.chat.borrow_mut();
            let id = chat.plan("shell");
            let command = serde_json::json!({ "command": "cargo test" });
            chat.run(&id, "Run cargo test", command);
            drop(chat);
            stage.wait(16);
            time(|| stage.update(&open, |transcript, cx| transcript.changed(cx)))
        });
        let id = open.chat.borrow_mut().plan("shell");
        let command = serde_json::json!({ "command": "cargo build" });
        open.chat.borrow_mut().run(&id, "Run cargo build", command);
        let mut printed = String::new();
        measure(&mut times, "The running one prints a line", 300, |at| {
            printed.push_str(&format!("   Compiling crate number {at}\n"));
            open.chat.borrow_mut().print(&id, &printed);
            stage.wait(16);
            time(|| stage.update(&open, |transcript, cx| transcript.changed(cx)))
        });
        let group = stage.find(&open, |content| match content {
            Content::Line(line) => matches!(line.what, What::Group { .. }),
            _ => false,
        });
        measure(&mut times, "Open and close the whole group", 20, |_| {
            time(|| stage.update(&open, |transcript, cx| transcript.toggle(group, cx)))
        });
        times
    }

    fn long_output(stage: &mut Stage) -> Times {
        let mut times = Times::new();
        let mut chat = chat(20, 10);
        chat.prompt("Run everything.");
        chat.command("cargo test --workspace", &output(6_000), 0, 41_000);
        chat.end(42_000);
        let open = stage.open(chat);
        stage.show(&open);
        let line = stage.find(&open, |content| matches!(content, Content::Line(_)));
        measure(&mut times, "Open and close the call", 20, |_| {
            time(|| stage.update(&open, |transcript, cx| transcript.toggle(line, cx)))
        });
        stage.update(&open, |transcript, cx| transcript.toggle(line, cx));
        let fold = stage.find(&open, |content| {
            matches!(content, Content::Detail(Detail::Fold(_)))
        });
        measure(&mut times, "Show all lines", 1, |_| {
            time(|| stage.update(&open, |transcript, cx| transcript.toggle(fold, cx)))
        });
        times
    }

    fn moving(stage: &mut Stage) -> Times {
        let mut times = Times::new();
        let open = stage.open(chat(3_000, 10));
        stage.show(&open);
        measure(&mut times, "The wheel, one notch", 1_000, |_| {
            time(|| stage.update(&open, |transcript, cx| transcript.scroll_by(px(-78.0), cx)))
        });
        measure(&mut times, "One page", 200, |_| {
            time(|| {
                stage.update(&open, |transcript, cx| {
                    transcript.scroll_by(px(-1_100.0), cx)
                })
            })
        });
        measure(&mut times, "Another width", 50, |at| {
            let width = if at % 2 == 0 { 800.0 } else { 1200.0 };
            time(|| stage.change(|shown| shown.width = px(width)))
        });
        times
    }

    /// The user sends an image with each prompt, and the agent looks at six others.
    fn chat_with_images(turns: usize) -> Chat {
        let mut chat = Chat::default();
        for turn in 0..turns {
            chat.start(json!({
                "text": "What's wrong here?",
                "origin": { "kind": "user" },
                "attachments": [{
                    "type": "resource",
                    "label": "a.png",
                    "uri": format!("x:/{turn}"),
                    "contentType": "image/png",
                    "_meta": { "sepulkit": { "width": 1_600, "height": 900 } },
                }],
            }));
            for number in 0..6 {
                chat.look_at("shots/1.png", &format!("x:/{turn}/{number}"));
            }
            chat.say(REPLY);
            chat.end(133_000);
        }
        chat
    }

    fn images(stage: &mut Stage) -> Times {
        let mut times = Times::new();
        let small = pictures::window(3, 400, 225);
        let mut opened = Vec::new();
        measure(&mut times, "Open them, prepared", 2, |at| {
            let chat = chat_with_images(3_000);
            let document = Document::new(&chat.state);
            time(|| {
                opened.push(stage.open_prepared(chat, document));
                stage.show(&opened[at]);
            })
        });
        let open = opened.pop().unwrap();
        stage.send_images(&open, &small);
        stage.wait(16);
        // The others have to stop for that, but not the thread of the window.
        measure(&mut times, "The wheel, while images come in", 1_000, |_| {
            stage.wait(16);
            time(|| stage.update(&open, |transcript, cx| transcript.scroll_by(px(-78.0), cx)))
        });
        measure(&mut times, "One page, while images come in", 200, |_| {
            stage.wait(16);
            time(|| {
                stage.update(&open, |transcript, cx| {
                    transcript.scroll_by(px(-1_100.0), cx)
                })
            })
        });

        let mut chat = chat_with_images(20);
        chat.prompt("Look at everything.");
        for number in 0..2_000 {
            chat.look_at("shots/2.png", &format!("x:/more/{number}"));
        }
        let open = stage.open(chat);
        stage.send_images(&open, &small);
        stage.show(&open);
        stage.wait(16);
        measure(
            &mut times,
            "One more in a group of 2,000 images",
            100,
            |at| {
                let mut chat = open.chat.borrow_mut();
                chat.look_at("shots/3.png", &format!("x:/last/{at}"));
                drop(chat);
                stage.wait(16);
                time(|| stage.update(&open, |transcript, cx| transcript.changed(cx)))
            },
        );

        let large = pictures::window(3, 3_840, 2_160);
        for (name, large) in [
            ("Decode a screen of 3840 x 2160 (any thread)", &large),
            ("Decode one of 400 x 225 (any thread)", &small),
        ] {
            measure(&mut times, name, 5, |_| {
                let mut chat = Chat::default();
                chat.prompt("Look");
                chat.look_at("a.png", "x:/1");
                let open = stage.open(chat);
                stage.send_images(&open, large);
                stage.show(&open);
                time(|| stage.wait(16))
            });
        }
        times
    }
}
