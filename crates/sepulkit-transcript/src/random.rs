//! Chats in which anything can happen, for tests. It's the same each time.

use ahp_types::state::ResponsePart;
use sepulkit_link::changes::{Summary, Tone};
use serde_json::{Value, json};

use crate::sample::{Chat, next_question, question};

/// Repeatable random numbers.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }
}

/// What isn't over yet in a chat.
#[derive(Default)]
pub struct Talk(Vec<(String, Stage)>);

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Text,
    Thought,
    Planned,
    Running,
    Asks,
}

impl Talk {
    /// Does something that could happen next in a real chat.
    pub fn go_on(&mut self, chat: &mut Chat, random: &mut Random) {
        let open = &mut self.0;
        if !chat.is_live() {
            open.clear();
            match random.below(6) {
                0 => chat.forget_older(1 + random.below(3)),
                1 => chat.load_older(1 + random.below(4)),
                2 if Self::has_failed(chat) => chat.resume(),
                3 => chat.start(any_files(random)),
                _ => chat.prompt(["Go", "More\nlines", ""][random.below(3)]),
            }
            return;
        }
        let texts = [
            "Some **text**. ",
            "\n\n",
            "- item\n",
            "`code`",
            "```\n",
            "```csv\n",
            "\n```csv\na,b\n```\n",
            "\n```csv\nc,d\n```",
            "| a |\n",
            "\n# Title\n",
        ];
        let text = texts[random.below(texts.len())];
        let index = random.below(open.len().max(1));
        if let Some((id, stage)) = open.get(index).cloned()
            && random.below(3) > 0
        {
            match (stage, random.below(4)) {
                (Stage::Text, 0) => drop(open.remove(index)),
                (Stage::Text, _) => chat.more(&id, text),
                (Stage::Thought, 0) => {
                    chat.thought(&id, "", Some(random.below(20_000) as i64));
                    open.remove(index);
                }
                (Stage::Thought, _) => chat.thought(&id, text, None),
                (Stage::Planned, 0) => chat.write_arguments(&id, "{\"command\": \"ls"),
                (Stage::Planned, 1) => {
                    match random.below(3) {
                        0 => chat.ask_extension(&id, &any_question(random), "Why"),
                        _ => chat.ask(&id, "Run ls", json!({ "command": "ls" }), "Why"),
                    }
                    open[index].1 = Stage::Asks;
                }
                (Stage::Planned, _) => {
                    chat.run(&id, "Run ls", json!({ "command": "ls" }));
                    open[index].1 = Stage::Running;
                }
                (Stage::Running, 0) => chat.print(&id, text),
                (Stage::Running, 1) => {
                    chat.lose(&id, ["cancelled", "unknown", "notRun"][random.below(3)]);
                    open.remove(index);
                }
                (Stage::Running, _) => {
                    let code = random.below(2);
                    chat.finish(&id, text, json!({ "exit_code": code }), 500);
                    open.remove(index);
                }
                (Stage::Asks, number) => self.answer(chat, &id, number > 0),
            }
            return;
        }
        match random.below(28) {
            26 | 27 => {
                let number = random.below(4);
                let uri = format!("x:/recording/{number}?millis=20000");
                chat.hear(&format!("{number}.ogg"), &uri);
            }
            23 | 24 => {
                let number = random.below(4);
                chat.look_at(&format!("{number}.png"), &format!("x:/image/{number}"));
            }
            25 => {
                let images = ["x:/image/5", "x:/image/6", "x:/image/7"];
                let some = &images[random.below(images.len())..];
                chat.make_images(["draw_image", "look"][random.below(2)], "Do it", some);
            }
            20 | 21 => {
                let tool = ["charts.costs", "charts.days", "todo.list"][random.below(3)];
                chat.show(tool, any_view(random));
            }
            22 => {
                let uri = ["x:/view/1", "x:/view/2"][random.below(2)];
                chat.show_large("charts.costs", uri);
            }
            0..5 => open.push((chat.say(text), Stage::Text)),
            5..7 => open.push((chat.think(""), Stage::Thought)),
            7..13 => open.push((
                chat.plan(["shell", "edit", "read", "ext"][random.below(4)]),
                Stage::Planned,
            )),
            13 => {
                let kind = ["repeating", "refused", "news"][random.below(3)];
                chat.note(
                    ["Something", "Else"][random.below(2)],
                    json!({ "kind": kind }),
                );
            }
            14 => chat.usage(random.below(3) as u64 * 1_000_000_000),
            15 => chat.activity([None, Some("Busy")][random.below(2)]),
            16 => {
                open.clear();
                chat.start_again(random.below(3));
            }
            number => {
                if random.below(3) > 0 {
                    chat.outcome(&any_outcome(chat, random));
                }
                match number {
                    17 => chat.end(random.below(100_000) as i64),
                    18 => chat.stop(1_000),
                    _ => chat.fail("connection", "Lost"),
                }
            }
        }
    }

    pub fn has_failed(chat: &Chat) -> bool {
        let last = chat.state.turns.last();
        let last = last.and_then(|turn| turn.response_parts.last());
        !chat.is_live() && matches!(last, Some(ResponsePart::Error(_)))
    }

    /// Somebody has answered that.
    pub fn answer(&mut self, chat: &mut Chat, call: &str, approves: bool) {
        chat.answer(call, approves);
        self.0.retain_mut(|(id, stage)| {
            let is_it = id == call;
            if is_it {
                *stage = Stage::Running;
            }
            !is_it || approves
        });
    }

    /// The agent asks whether it may run something.
    pub fn ask(&mut self, chat: &mut Chat, command: &str) {
        let id = chat.plan("shell");
        chat.ask(&id, "Run it", json!({ "command": command }), "Why not");
        self.0.push((id, Stage::Asks));
    }

    /// The same for an extension that wants to be allowed something. That needs more space.
    pub fn publish(&mut self, chat: &mut Chat, random: &mut Random) {
        let id = chat.plan("ext");
        chat.ask_extension(&id, &any_question(random), "");
        self.0.push((id, Stage::Asks));
    }

    /// The output of a running command is so long that it has to be loaded.
    pub fn finish_large(&mut self, chat: &mut Chat) {
        let running = self
            .0
            .iter()
            .position(|(_, stage)| *stage == Stage::Running);
        if let Some(index) = running {
            let (id, _) = self.0.remove(index);
            chat.finish_large(&id, &format!("x:/{id}"), 90_000);
        }
    }
}

/// What has come of a turn that's about to end, and maybe of some before it.
fn any_outcome(chat: &Chat, random: &mut Random) -> Summary {
    let turns = &chat.state.turns;
    let from = match random.below(4) {
        0 if !turns.is_empty() => Some(turns[random.below(turns.len())].id.clone()),
        1 => Some("a turn that nobody has loaded".to_owned()),
        _ => None,
    };
    Summary {
        title: format!("{} files changed +5 −1", random.below(9)),
        note: ["", "then `cargo test` passed, and that's a long sentence"][random.below(2)].into(),
        tone: [Tone::Quiet, Tone::Failed][random.below(2)],
        is_looking: random.below(3) == 0,
        is_empty: false,
        from,
        list: format!("x:/list/{}", random.below(3)),
    }
}

/// The list behind that.
pub fn any_list(random: &mut Random) -> Value {
    let (first, other) = ("@@ -1 +1 @@", "@@ -20,2 +20 @@");
    let differences = json!([
        { "diff": format!("{first}\n-a\n+b\n{other}\n-c\n d\n"), "canUndo": true },
        { "content": { "uri": "x:/1" }, "canUndo": random.below(2) == 0 },
    ]);
    let files = (0..random.below(40)).map(|number| {
        let part = |head: &str| json!({ "difference": 0, "head": head });
        let parts = match random.below(5) {
            0 => json!([part(first)]),
            1 => json!([part(first), part(other)]),
            2 => json!([]),
            _ => Value::Null,
        };
        let undone = if parts.is_null() {
            json!([])
        } else {
            json!([{ "id": "1", "parts": parts }])
        };
        json!({
            "name": format!("src/{number}.rs"), "added": number, "note": "by somebody else",
            "differences": if number % 3 == 0 { json!([]) } else { differences.clone() },
            "canUndo": random.below(2) == 0, "undone": undone,
        })
    });
    let files: Vec<Value> = files.collect();
    json!({
        "summary": { "title": "1 file changed", "list": "x:/list/0" },
        "files": files,
        "checks": [{
            "name": "cargo test", "note": "failed", "tone": "failed", "took": 900,
            "details": ["It had passed before."], "output": { "uri": "x:/2" },
        }],
        "others": &files[files.len() / 2..],
        "notes": ["Nobody knows that."],
        "session": { "files": 3, "added": 2, "removed": 1, "list": "x:/list/1" },
    })
}

/// Something that the user has sent with images and recordings.
fn any_files(random: &mut Random) -> Value {
    let count = 1 + random.below(5);
    let images = (0..count).map(|number| {
        if random.below(3) == 0 {
            return json!({
                "type": "resource",
                "label": format!("{number}.ogg"),
                "uri": format!("x:/recording/{number}"),
                "contentType": "audio/ogg",
            });
        }
        let mut image = json!({
            "type": "resource",
            "label": format!("Image {number}"),
            "uri": format!("x:/image/{number}"),
            "contentType": "image/png",
        });
        if random.below(2) == 0 {
            let side = |random: &mut Random| 1 + random.below(900);
            let (width, height) = (side(random), side(random));
            image["_meta"] = json!({ "sepulkit": { "width": width, "height": height } });
        }
        image
    });
    let images: Vec<Value> = images.collect();
    let texts = [
        "",
        "Look",
        "See [Image 0] and\n[Image 1].\n\nBye",
        "```\n[Image 0]\n```\nx",
    ];
    json!({
        "text": texts[random.below(texts.len())],
        "origin": { "kind": "user" },
        "attachments": images,
    })
}

/// What an extension wants the user to see. Not all of it can be drawn.
pub fn any_view(random: &mut Random) -> Value {
    let text = |text: &str| json!({ "kind": "text", "value": text });
    match random.below(8) {
        0 => Value::Null,
        1 => json!({ "kind": "column", "children": [] }),
        2 => json!({ "kind": "row" }),
        3 => {
            json!({ "kind": "markdown", "value": "# A\n\n- [b](https://c.d)\n\n```rs\nfn e() {}\n```" })
        }
        4 => json!({ "kind": "code", "value": "line\n".repeat(random.below(200)) }),
        5 => json!({
            "kind": "drawing", "width": 300, "height": 120, "label": "A chart",
            "shapes": [{ "kind": "circle", "x": 9, "y": 9, "radius": 9, "fill": "accent" }],
        }),
        _ => {
            let lines = (0..random.below(40)).map(|line| text(&format!("Line {line}")));
            json!({ "kind": "column", "children": lines.collect::<Vec<_>>() })
        }
    }
}

fn any_question(random: &mut Random) -> Value {
    match random.below(2) {
        0 => question(),
        _ => next_question(),
    }
}
