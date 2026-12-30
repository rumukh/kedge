//! Agents at work, and a record of what they were asked. The hosts have to know all of it, once.

use std::{collections::BTreeMap, io::Cursor, time::Duration};

use ahp_types::state::{PendingMessageKind, ToolCallState, Turn, TurnState};
use base64::{Engine, prelude::BASE64_STANDARD};
use image::{ImageFormat, RgbImage};
use sepulkit_link::{
    client::Options,
    extension::{DEFAULT_CONTEXT, STOP_BACKGROUND, StopBackground, select_model, with_context},
};
use sepulkit_tests::{
    dice::Dice,
    measure::Files,
    script::{Failure, Step, call, calls as calls_at_once, prompt, say},
};
use serde_json::{Value, json};
use tokio::time::sleep;
use uuid::Uuid;

use crate::rig::{Follower, Rig, Talk, calls, turn_started};

/// A computer with a host, and how those get there who work with its sessions.
pub struct Site<'a> {
    pub rig: &'a Rig,
    pub way: Options,
}

impl Site<'_> {
    pub async fn client(&self) -> Follower {
        Follower::connect(self.way.clone()).await
    }
}

/// What somebody wants from an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// It only talks, piece by piece.
    Talk,
    /// It works with files and commands.
    Work,
    /// It has to ask before some of its calls.
    Ask,
    /// The user stops it, while it talks or while a command runs.
    StopTalk,
    StopWork,
    /// The connection to the model breaks off, and the agent tries again.
    Retry,
    /// The model refuses.
    Refuse,
    /// There are pictures in the prompt and in what a tool returns.
    Look,
    /// More prompts come while it works: one for now, and one for later.
    Queue,
    /// The user chooses another model or effort first.
    Change,
    /// Tools return more than the model can take, so the conversation has to get shorter.
    Long,
    /// It only talks. But by the server's count, the conversation is full after that, so the next prompt
    /// begins with a fresh stretch.
    Fill,
    /// Commands print a lot.
    Big,
    /// A server goes on when the turn is over, until the user stops it. A job does so, too, and its end
    /// wakes the agent.
    Background,
}

/// How often a command has to be in the ledger.
#[derive(Clone, Copy, Debug)]
enum Fate {
    Once,
    /// The user hasn't allowed it.
    Never,
    /// The user has stopped it, maybe before it had begun.
    Stopped,
}

struct Asked {
    turn: String,
    end: TurnState,
    commands: Vec<(String, Fate)>,
}

/// A session, and everything that somebody has asked for in it.
pub struct Record {
    pub talk: Talk,
    pub title: String,
    /// What was attached to its prompts.
    pub pictures: Files,
    /// How often its conversation was made shorter.
    pub fresh_stretches: usize,
    asked: Vec<Asked>,
}

impl Record {
    pub fn prompts(&self) -> usize {
        self.asked.len()
    }

    /// Compares it with what the host and the commands say. `last` is how many turns to look at.
    pub async fn check(&self, site: &Site<'_>, last: usize) {
        let mut client = site.client().await;
        client.open(&self.talk, Some(last as u32)).await;
        let expected = &self.asked[self.asked.len().saturating_sub(last)..];
        // A host only gives some of a long conversation at once.
        while client.chat(&self.talk).turns.len() < expected.len() {
            load_older(&mut client, &self.talk).await;
        }
        let turns = &client.chat(&self.talk).turns;
        let turns = turns.iter().map(|turn| (&*turn.id, turn.state));
        let turns: Vec<_> = turns.collect();
        let wanted = expected.iter().map(|asked| (&*asked.turn, asked.end));
        assert_eq!(turns, wanted.collect::<Vec<_>>(), "in {}", self.title);
    }

    /// Whether every command has run as often as it should. What's in the ledger is taken out of it.
    pub fn compare(&self, ledger: &mut BTreeMap<String, (u32, u32)>) {
        for (command, fate) in self.asked.iter().flat_map(|asked| &asked.commands) {
            let found = ledger.remove(command).unwrap_or_default();
            let is_right = match fate {
                Fate::Once => found == (1, 1),
                Fate::Never => found == (0, 0),
                Fate::Stopped => matches!(found, (0 | 1, 0)),
            };
            assert!(is_right, "{command} ran {found:?} times: {fate:?}");
        }
    }

    /// These commands count no more, because the ledger starts anew.
    pub fn forget_commands(&mut self) {
        for asked in &mut self.asked {
            asked.commands.clear();
        }
    }
}

async fn load_older(client: &mut Follower, talk: &Talk) {
    let chat = client.chat(talk);
    let before = chat.turns.len();
    let cursor = chat.turns_next_cursor.as_ref();
    let cursor = cursor.expect("the host has fewer turns than it should");
    let params = json!({ "channel": talk.chat, "cursor": cursor });
    let request = client.client.request::<Value>("fetchTurns", params);
    request.await.unwrap();
    let more = |it: &Follower| (it.chat(talk).turns.len() > before).then_some(());
    client.until("older turns", more).await;
}

/// One prompt and what comes of it.
struct Task {
    title: String,
    steps: Vec<Step>,
    pictures: Vec<Vec<u8>>,
    /// What the user says to each question.
    answers: Vec<bool>,
    /// The user stops it so long after it has begun.
    stop_after: Option<Duration>,
    commands: Vec<(String, Fate)>,
    end: TurnState,
}

/// Somebody who works with an agent in one session.
pub struct Agent<'a> {
    rig: &'a Rig,
    client: Follower,
    pub record: Record,
    dice: Dice,
    /// Decides how much its tools return.
    amounts: Dice,
}

impl<'a> Agent<'a> {
    /// Starts a session. The title is the one of its first prompt.
    pub async fn new(site: &Site<'a>, title: String, mut dice: Dice) -> Self {
        let mut client = site.client().await;
        let talk = client.new_session(site.rig).await;
        let record = Record {
            talk,
            title,
            pictures: Files::default(),
            fresh_stretches: 0,
            asked: Vec::new(),
        };
        let amounts = Dice(dice.number());
        Self {
            rig: site.rig,
            client,
            record,
            dice,
            amounts,
        }
    }

    /// Goes on with a session. With the same `amounts`, the same work adds as much as the last time.
    pub async fn go_on(site: &Site<'a>, record: Record, dice: Dice, amounts: Dice) -> Self {
        let mut client = site.client().await;
        client.open(&record.talk, Some(3)).await;
        Self {
            rig: site.rig,
            client,
            record,
            dice,
            amounts,
        }
    }

    pub async fn does(&mut self, kind: Kind) {
        if kind == Kind::Change {
            let model = match self.dice.roll(3) {
                0 => select_model("scripted-small", None),
                1 => select_model("scripted-large", Some("low")),
                _ => select_model("scripted-large", Some("high")),
            };
            let model = json!(with_context(model, DEFAULT_CONTEXT));
            let chat = self.record.talk.chat.clone();
            self.client.use_model(&chat, model).await.unwrap();
        }
        let task = self.task(kind);
        match kind {
            Kind::Queue => self.ask_more_meanwhile(task).await,
            Kind::Background => self.leave_running(task).await,
            Kind::Long => {
                let before = self.record.fresh_stretches;
                let turn = self.ask(task).await;
                assert!(self.record.fresh_stretches > before, "{turn:?}");
            }
            _ => drop(self.ask(task).await),
        }
        // They're only for tests that look at them.
        self.client.events.clear();
    }

    /// No two prompts have the same name, and no two commands.
    fn next_name(&self) -> String {
        match self.record.asked.len() {
            0 => self.record.title.clone(),
            count => format!("{}, prompt {}", self.record.title, count + 1),
        }
    }

    fn task(&mut self, kind: Kind) -> Task {
        let title = self.next_name();
        let mut commands = Vec::new();
        let mut run = |arguments: Value, fate: Fate| {
            let id = format!("{} {}", title.replace(' ', "-"), commands.len());
            let id = id.replace(' ', "-");
            commands.push((id.clone(), fate));
            let mut arguments = arguments;
            arguments["id"] = id.into();
            call("run", arguments)
        };
        let (dice, amounts) = (&mut self.dice, &mut self.amounts);
        let file = format!("{}.md", title.replace(' ', "-"));
        let (mut pictures, mut answers) = (Vec::new(), Vec::new());
        let (mut stop_after, mut end) = (None, TurnState::Complete);
        let last = streamed(dice);
        let steps = match kind {
            Kind::Talk | Kind::Change => vec![Step {
                think: words(dice, 1),
                ..last
            }],
            Kind::Fill => vec![Step {
                think: words(dice, 1),
                tokens: FULL,
                ..last
            }],
            Kind::Work => vec![
                Step {
                    think: words(dice, 1),
                    say: "First, a file for my notes.".into(),
                    ..write(&file, &words(dice, 12))
                },
                calls_at_once([
                    ("read", json!({ "path": file })),
                    ("read", json!({ "path": "guide.md" })),
                    ("print", json!({ "bytes": 5_000 + amounts.roll(20_000) })),
                ]),
                run(
                    json!({ "ms": dice.roll(400), "lines": amounts.roll(300) }),
                    Fate::Once,
                ),
                shell(&print_lines(200 + amounts.roll(800))),
                Step {
                    say: "Now the change itself.".into(),
                    ..call(
                        "edit",
                        json!({ "path": file, "old_text": START, "new_text": "# New" }),
                    )
                },
                shell(LOOK_AROUND),
                run(json!({ "ms": 50, "lines": 20 }), Fate::Once),
                shell(&remove(&file)),
                last,
            ],
            Kind::Ask => {
                answers = vec![true, false, true];
                let mut ask = |fate| run(json!({ "ms": 30, "ask": true }), fate);
                vec![ask(Fate::Once), ask(Fate::Never), ask(Fate::Once), last]
            }
            Kind::StopTalk => {
                stop_after = Some(Duration::from_millis(200 + dice.below(800)));
                end = TurnState::Cancelled;
                vec![Step { hang: true, ..last }]
            }
            Kind::StopWork => {
                stop_after = Some(Duration::from_millis(500 + dice.below(1_500)));
                end = TurnState::Cancelled;
                match dice.roll(2) {
                    0 => vec![run(json!({ "ms": 600_000, "lines": 6_000 }), Fate::Stopped)],
                    _ => vec![shell(WAIT_LONG)],
                }
            }
            Kind::Retry => vec![
                run(json!({ "ms": 20 }), Fate::Once),
                Step { fail: 1, ..last },
            ],
            Kind::Refuse => {
                end = TurnState::Error;
                let error = Some(Failure::Rejected("The test wants it.".into()));
                let refused = Step {
                    error,
                    ..Step::default()
                };
                vec![run(json!({ "ms": 20 }), Fate::Once), refused]
            }
            Kind::Look => {
                pictures = vec![picture(dice, 480, 320), picture(dice, 320, 240)];
                vec![call("read", json!({ "path": "picture.png" })), last]
            }
            Kind::Queue => vec![run(json!({ "ms": 1_500, "lines": 30 }), Fate::Once), last],
            Kind::Long => {
                let print = |_| ("print", json!({ "bytes": 60_000 }));
                vec![calls_at_once((0..16).map(print)), last]
            }
            Kind::Big => vec![
                call("print", json!({ "bytes": 3_000_000 })),
                shell(&print_lines(20_000)),
                run(json!({ "ms": 200, "lines": 5_000 }), Fate::Once),
                last,
            ],
            Kind::Background => vec![
                run(
                    json!({ "background": "server", "lines": 200 }),
                    Fate::Stopped,
                ),
                run(json!({ "background": "task", "lines": 2_000 }), Fate::Once),
                say("Both run."),
                last,
            ],
        };
        Task {
            title,
            steps,
            pictures,
            answers,
            stop_after,
            commands,
            end,
        }
    }

    async fn ask(&mut self, task: Task) -> Turn {
        for picture in &task.pictures {
            self.record.pictures.count += 1;
            self.record.pictures.bytes += picture.len() as u64;
        }
        let talk = self.record.talk.clone();
        let turn = Uuid::now_v7().to_string();
        let text = prompt(&task.title, &task.steps);
        let action = match task.pictures.is_empty() {
            true => turn_started(&turn, &text),
            false => with_pictures(turn_started(&turn, &text), &task.pictures),
        };
        self.client
            .client
            .dispatch(&talk.chat, &action)
            .await
            .unwrap();
        let mut answered = String::new();
        for is_allowed in task.answers {
            let question = self.next_question(&answered).await;
            let answer = self.client.answer(&talk, &question, is_allowed, None);
            answer.await.unwrap();
            answered = question.1;
        }
        if let Some(time) = task.stop_after {
            let begins = |it: &Follower| {
                let active = it.chat(&talk).active_turn.as_ref();
                active.filter(|it| it.id == turn && !it.response_parts.is_empty())?;
                Some(())
            };
            self.client.until("the start of a turn", begins).await;
            sleep(time).await;
            self.client.stop(&talk, &turn).await.unwrap();
        }
        self.end(turn, task.end, task.commands).await
    }

    /// The first call that needs approval, unless it's the one that has it already.
    async fn next_question(&mut self, answered: &str) -> (String, String) {
        let chat = self.record.talk.chat.clone();
        let look = |it: &Follower| {
            let turn = it.mirror.chats.get(&chat)?.active_turn.as_ref()?;
            let id = calls(&turn.response_parts).find_map(|call| match call {
                ToolCallState::PendingConfirmation(call) => Some(&call.tool_call_id),
                _ => None,
            })?;
            (id != answered).then(|| (turn.id.clone(), id.clone()))
        };
        self.client.until("a question", look).await
    }

    /// Waits for the end of a turn, and writes down what it was.
    async fn end(&mut self, turn: String, end: TurnState, commands: Vec<(String, Fate)>) -> Turn {
        let found = self.client.end_of(&self.record.talk, &turn).await;
        let title = &self.record.title;
        assert_eq!(found.state, end, "in {title}: {found:?}");
        if end == TurnState::Complete {
            let problem = first_failure(&found);
            assert!(problem.is_none(), "in {title}: {problem:?}");
        }
        let notes = json!(found.response_parts).to_string();
        self.record.fresh_stretches += notes.matches(FRESH_STRETCH).count();
        self.record.asked.push(Asked {
            turn,
            end,
            commands,
        });
        found
    }

    async fn ask_more_meanwhile(&mut self, task: Task) {
        let talk = self.record.talk.clone();
        let first = Uuid::now_v7().to_string();
        let text = prompt(&task.title, &task.steps);
        self.client.prompt(&talk, &first, &text).await.unwrap();
        // The one for now comes before everything that hasn't begun, and the command should run.
        let begins = |it: &Follower| {
            let turn = it.chat(&talk).active_turn.as_ref()?;
            let runs = |call: &ToolCallState| matches!(call, ToolCallState::Running(_));
            calls(&turn.response_parts).any(runs).then_some(())
        };
        self.client.until("the first command", begins).await;
        let mut more = Vec::new();
        for (kind, when) in [
            (PendingMessageKind::Queued, "later"),
            (PendingMessageKind::Steering, "now"),
        ] {
            let id = Uuid::now_v7().to_string();
            let text = prompt(&format!("{}, {when}", task.title), &[say("Done.")]);
            let sent = self.client.pending(&talk, kind, &id, &text);
            sent.await.unwrap();
            more.push(id);
        }
        self.end(first, task.end, task.commands).await;
        // The one for now comes first.
        for id in more.into_iter().rev() {
            self.end(id, TurnState::Complete, Vec::new()).await;
        }
    }

    /// The job only ends when its agent has nothing to do any more.
    async fn leave_running(&mut self, task: Task) {
        let talk = self.record.talk.clone();
        let commands = task.commands.iter().map(|(id, _)| id.clone());
        let [server, job] = &commands.collect::<Vec<_>>()[..] else {
            unreachable!("there are two of them");
        };
        self.rig.hold(server);
        self.rig.hold(job);
        let first = self.ask(task).await.id;
        self.rig.release(job);
        let is_awake = |it: &Follower| {
            let last = it.chat(&talk).turns.last()?;
            (last.id != first).then(|| last.id.clone())
        };
        let second = self.client.until("the turn after a job", is_awake).await;
        self.end(second, TurnState::Complete, Vec::new()).await;

        let all = StopBackground {
            channel: talk.chat.clone(),
            id: None,
            by_agent: false,
        };
        let stopped = self.client.client.request::<Value>(STOP_BACKGROUND, all);
        stopped.await.unwrap();
        let is_over = |it: &Follower| it.extra(&talk).background.is_empty().then_some(());
        self.client.until("the end of a server", is_over).await;
        self.rig.release(server);
    }

    /// The last look at the session is over.
    pub fn leave(self) -> Record {
        self.record
    }
}

/// The first call that hasn't worked although the user has allowed it.
fn first_failure(turn: &Turn) -> Option<&ToolCallState> {
    let mut calls = calls(&turn.response_parts);
    calls.find(|call| match call {
        ToolCallState::Completed(call) => !call.success,
        ToolCallState::Cancelled(_) => false,
        _ => true,
    })
}

fn with_pictures(
    action: ahp_types::actions::StateAction,
    pictures: &[Vec<u8>],
) -> ahp_types::actions::StateAction {
    let mut action = json!(action);
    let attachments = pictures.iter().map(|picture| {
        json!({
            "type": "embeddedResource",
            "label": "screenshot",
            "contentType": "image/png",
            "data": BASE64_STANDARD.encode(picture),
        })
    });
    action["message"]["attachments"] = attachments.collect();
    serde_json::from_value(action).unwrap()
}

/// A little more than a conversation may have before the host makes it shorter.
const FULL: u64 = 92_000;

/// How the host calls that in a turn.
const FRESH_STRETCH: &str = r#""kind":"freshStretch""#;

/// How each file of [`words`] starts.
const START: &str = "# Notes";

fn write(path: &str, text: &str) -> Step {
    let content = format!("{START}\n\n{text}");
    call("write", json!({ "path": path, "content": content }))
}

/// A real command, for PowerShell on Windows and for bash elsewhere.
fn shell(command: &str) -> Step {
    call("shell", json!({ "command": command }))
}

const LOOK_AROUND: &str = if cfg!(windows) {
    "Get-ChildItem | Select-Object -First 20; $env:LOOKED = 'yes'; Get-Location"
} else {
    "ls -l | head -20; export LOOKED=yes; pwd"
};

const WAIT_LONG: &str = if cfg!(windows) {
    "Write-Output 'Now it takes long'; Start-Sleep -Seconds 600"
} else {
    "echo 'Now it takes long'; sleep 600"
};

fn print_lines(count: usize) -> String {
    match cfg!(windows) {
        true => format!("1..{count} | ForEach-Object {{ \"Line $_ of what a command prints\" }}"),
        false => {
            format!("for i in $(seq {count}); do echo \"Line $i of what a command prints\"; done")
        }
    }
}

fn remove(file: &str) -> String {
    match cfg!(windows) {
        true => format!("Remove-Item '{file}'"),
        false => format!("rm '{file}'"),
    }
}

/// As if it came from a real model, for one to three seconds.
fn streamed(dice: &mut Dice) -> Step {
    let paragraphs = 4 + dice.roll(8);
    Step {
        say: words(dice, paragraphs),
        pieces: 100 + dice.roll(100),
        pause: 8 + dice.below(8),
        ..Step::default()
    }
}

/// Everything that a reply can have in it.
pub fn words(dice: &mut Dice, paragraphs: usize) -> String {
    const PARAGRAPHS: &[&str] = &[
        "The position is saved **twice**, once in the frame and once in the pane. So the second one \
         is enough, see [the design](https://example.com/design#positions).",
        "- `Frame::save` writes it at the end.\n- `Pane::place` knows it all the time.\n- Nobody \
         else needs it.",
        "```rust\nfn place(&self) -> Option<Position> {\n    // Only while it's visible.\n    \
         self.transcript.position().filter(|_| self.is_visible)\n}\n```",
        "```ts\nexport const total = (items: Item[]) =>\n  items.reduce((sum, item) => sum + \
         item.price, 0);\n```",
        "| File | Lines | Why |\n|---|---:|---|\n| `pane.rs` | 1,042 | It *does* too much |\n| \
         `frame.rs` | 911 | The same |",
        "> Whoever changes this has to change the other one, too.\n\nThat's what the comment says, \
         and it's ~~true~~ half true. 😀 日本語 Привет",
        "1. Read the file.\n2. Change it.\n   - Only this line.\n   - And its test.\n3. Run the tests \
         once more.",
    ];
    let paragraphs = (0..paragraphs).map(|_| {
        let number = dice.below(1_000_000);
        format!("Number {number}.\n\n{}", dice.pick(PARAGRAPHS))
    });
    paragraphs.collect::<Vec<_>>().join("\n\n")
}

/// Each is another one, and they can't be made smaller.
pub fn picture(dice: &mut Dice, width: u32, height: u32) -> Vec<u8> {
    let picture = RgbImage::from_fn(width, height, |_, _| {
        let [red, green, blue, ..] = dice.number().to_le_bytes();
        image::Rgb([red, green, blue])
    });
    let mut file = Cursor::new(Vec::new());
    picture.write_to(&mut file, ImageFormat::Png).unwrap();
    file.into_inner()
}
