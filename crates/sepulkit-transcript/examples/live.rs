//! Follows a real host with a scripted model, and checks after each message that the transcript is
//! what somebody would see who opens the chat at that moment. It also sends everything that the
//! user can want, to see whether the host accepts it. There's no window.
//!
//! ```sh
//! cargo build -p sepulkit-tests
//! cargo run -p sepulkit-transcript --example live -- target/debug/sepulkit-test-host
//! ```

use std::{
    error::Error,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{ChatPendingMessageSetAction, ChatTurnStartedAction, StateAction},
    commands::ResourceReadResult,
    state::{ChatState, PendingMessageKind},
};
use sepulkit_link::{
    client::{Client, Event, Options, Patience, Target},
    mirror::Mirror,
    place::Place,
};
use sepulkit_transcript::{
    call::Status,
    contents::Read,
    document::{Content, Document, End, Key, Row, What},
    spot::Spot,
    want::Want,
};
use serde_json::{Value, json};
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[tokio::main]
async fn main() -> Result<()> {
    let host = std::env::args().nth(1).ok_or("Where's the host?")?;
    let host = PathBuf::from(host).canonicalize()?;
    let folder = tempfile::tempdir()?;
    let project = folder.path().join("project");
    std::fs::create_dir_all(project.join(".git"))?;
    let place = Place::new(&folder.path().join("data"))?;
    let _host = start(&host, &place)?;
    watch(&place, &project).await
}

/// It ends together with this program, also after a panic.
struct Host(Child);

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(host: &Path, place: &Place) -> Result<Host> {
    let mut command = Command::new(host);
    command
        .env("SEPULKIT_FOLDER", &place.folder)
        .env("SEPULKIT_PIPE", &place.pipe)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    Ok(Host(command.spawn()?))
}

/// Somebody who reads along.
struct Reader {
    client: Client,
    events: UnboundedReceiver<Event>,
    mirror: Mirror,
    chat: String,
    document: Document,
    /// How long each update took.
    times: Vec<Duration>,
    /// The last turn that was started.
    turn: String,
    /// Whether the user has done something that only this document knows.
    is_special: bool,
}

async fn watch(place: &Place, project: &Path) -> Result<()> {
    let options = Options {
        to: Target::Here {
            place: place.clone(),
            host: None,
        },
        name: "an example".into(),
        version: "1".into(),
        patience: Patience::HERE,
    };
    let start = Instant::now();
    let (client, events) = loop {
        match Client::connect(options.clone()).await {
            Ok(connected) => break connected,
            Err(problem) if start.elapsed().as_secs() > 60 => return Err(problem.into()),
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    };
    let name = uuid::Uuid::now_v7();
    let (session, chat) = (format!("ahp-session:/{name}"), format!("ahp-chat:/{name}"));
    let folder = project.to_string_lossy().replace('\\', "/");
    let folder = format!("file:///{}", folder.trim_start_matches('/'));
    let params = json!({ "channel": session, "workingDirectories": [folder] });
    client.request::<Value>("createSession", params).await?;
    client.subscribe(&session, None).await?;
    client.subscribe(&chat, Some(5)).await?;
    let mut reader = Reader {
        client,
        events,
        mirror: Mirror::default(),
        chat,
        document: Document::default(),
        times: Vec::new(),
        turn: String::new(),
        is_special: false,
    };
    reader.until("the chat", |_| true).await?;
    reader.tell_story().await?;
    reader.times.sort();
    let count = reader.times.len();
    println!(
        "{count} updates, median {:?}, p99 {:?}, most {:?}",
        reader.times[count / 2],
        reader.times[count * 99 / 100],
        reader.times[count - 1]
    );
    Ok(())
}

const TEXT: &str = "I'll **look** at it.\n\n1. `Cache::insert` first\n2. Then [the docs](https://docs.rs)\n\n\
    ```rust\nfn main() {\n    println!(\"Hello\");\n}\n```\n\n| a | b |\n|---|---|\n| 1 | *2* |\n";

impl Reader {
    async fn tell_story(&mut self) -> Result<()> {
        // A long reply in small pieces, with calls.
        self.prompt(
            "Text and calls",
            json!([
                { "think": "**Thinking**\n\nabout it", "say": TEXT.repeat(4), "pieces": 200, "pause": 3,
                  "calls": [run("one", json!({ "lines": 20, "ms": 300 })), run("two", json!({}))] },
                { "calls": [run("three", json!({ "fail": true })), run("four", json!({}))] },
                { "say": "That's all.", "pieces": 5 },
            ]),
        )
        .await?;
        self.end().await?;
        self.show("Text and calls");

        // The connection breaks twice in the middle of a reply.
        self.prompt(
            "Broken off",
            json!([{ "say": TEXT, "pieces": 40, "pause": 3, "fail": 2 }]),
        )
        .await?;
        self.end().await?;
        self.show("Broken off");

        // Approvals.
        self.prompt(
            "Questions",
            json!([
                { "calls": [run("five", json!({ "ask": true }))] },
                { "calls": [run("six", json!({ "ask": true }))] },
                { "say": "Fine." },
            ]),
        )
        .await?;
        for spot in [Spot::Approve, Spot::Deny] {
            let (turn, call) = self
                .until("a question", |reader| reader.question().is_some())
                .await
                .and_then(|()| self.question().ok_or("no question".into()))?;
            self.show("A question");
            let want = match spot {
                Spot::Approve => Want::Approve { turn, call },
                _ => Want::Deny { turn, call },
            };
            self.act(&want).await?;
            let is_answered = |reader: &Self| {
                let mut rows = reader.document.rows().iter();
                !rows.any(|row| matches!(&*row.content, Content::Choice(_)))
            };
            self.until("the answer", is_answered).await?;
            self.is_special = false;
        }
        self.end().await?;
        self.show("Questions");

        // A failure, and going on.
        let error = json!({ "Rejected": "It's too warm." });
        self.prompt(
            "Failure",
            json!([
                { "calls": [run("seven", json!({}))] },
                { "error": error, "fail": 1, "say": "Now it works." },
            ]),
        )
        .await?;
        self.end().await?;
        self.show("Failure");
        let turn = self.turn.clone();
        self.act(&Want::Resume { turn }).await?;
        self.until("going on", |reader| reader.has_text("Now it works."))
            .await?;
        self.is_special = false;
        self.end().await?;
        self.show("After the failure");

        // Stopping.
        self.prompt("Stop", json!([{ "say": "I'll never end", "hang": true }]))
            .await?;
        self.until("some text", |reader| reader.has_text("never end"))
            .await?;
        let turn = self.document.live_turn().ok_or("no turn")?.to_owned();
        self.act(&Want::Stop { turn }).await?;
        self.end().await?;
        self.is_special = false;
        self.show("Stopped");

        // Steering ends the turn, and the work goes on in the next one.
        self.prompt(
            "Steered",
            json!([
                { "calls": [run("eight", json!({ "ms": 700 }))] },
                { "say": "This is never said." },
            ]),
        )
        .await?;
        self.until("a running call", |reader| {
            reader.has_line(|status| matches!(status, Status::Running(_)))
        })
        .await?;
        let steer = StateAction::ChatPendingMessageSet(ChatPendingMessageSetAction {
            kind: PendingMessageKind::Steering,
            id: uuid::Uuid::now_v7().to_string(),
            message: message("Rather do this"),
        });
        self.client.dispatch(&self.chat, &steer).await?;
        self.until("the next turn", |reader| {
            let mut rows = reader.document.rows().iter();
            rows.any(|row| matches!(&*row.content, Content::Footer(it) if it.end == End::Steered))
        })
        .await?;
        self.show("Steered");
        self.until("its end", |reader| {
            let chat = reader.chat();
            let last = chat.turns.last();
            chat.active_turn.is_none() && last.is_some_and(|turn| turn.id != reader.turn)
        })
        .await?;
        self.show("After that");

        // Older turns.
        for number in 0..8 {
            self.prompt(&format!("Short {number}"), json!([{ "say": "Yes." }]))
                .await?;
            self.end().await?;
        }
        self.come_again().await?;
        let before = self.document.rows().len();
        while let Some(cursor) = self.document.older_cursor() {
            let cursor = cursor.to_owned();
            let params = json!({ "channel": self.chat, "cursor": cursor });
            self.client.request::<Value>("fetchTurns", params).await?;
            self.until("older turns", |reader| {
                reader.document.older_cursor() != Some(&cursor)
            })
            .await?;
        }
        println!(
            "\n== Older turns: {before} rows, then {}",
            self.document.rows().len()
        );

        // A large output, which is only loaded when somebody opens it.
        let print = json!({ "tool": "print", "arguments": { "bytes": 1_500_000 } });
        self.prompt(
            "Large",
            json!([{ "calls": [print] }, { "say": "Printed." }]),
        )
        .await?;
        self.end().await?;
        let line = self.line("Print").ok_or("no line")?;
        self.is_special = true;
        self.document.toggle(line);
        let reads = self.document.take_wanted();
        for read in &reads {
            self.load(read).await;
        }
        let shown = self.document.rows().iter().map(|row| text(row).len());
        println!(
            "\n== Large: {} reads, {} bytes shown",
            reads.len(),
            shown.sum::<usize>()
        );
        Ok(())
    }

    fn chat(&self) -> &ChatState {
        &self.mirror.chats[&self.chat]
    }

    async fn prompt(&mut self, title: &str, script: Value) -> Result<()> {
        self.turn = uuid::Uuid::now_v7().to_string();
        let action = StateAction::ChatTurnStarted(ChatTurnStartedAction {
            turn_id: self.turn.clone(),
            started_at: "2026-01-01T00:00:00.000Z".into(),
            message: message(&format!("{title}\n```script\n{script}\n```")),
            queued_message_id: None,
            meta: None,
        });
        self.client.dispatch(&self.chat, &action).await?;
        Ok(())
    }

    /// Sends what the user wants, as the app will do it.
    async fn act(&mut self, want: &Want) -> Result<()> {
        let action = want.action().ok_or("no action")?;
        if let Some((id, wish)) = want.wish() {
            self.document.sent(id, wish, None);
            self.is_special = true;
        }
        self.client.dispatch(&self.chat, &action).await?;
        Ok(())
    }

    async fn load(&mut self, read: &Read) {
        let request = self
            .client
            .request::<ResourceReadResult>("resourceRead", read.params(self.chat.clone()));
        let result = request.await.map_err(|failure| failure.to_string());
        self.document.loaded(read, result);
    }

    /// Waits for the end of the last turn.
    async fn end(&mut self) -> Result<()> {
        self.until("the end", |reader| {
            let mut turns = reader.chat().turns.iter();
            turns.any(|turn| turn.id == reader.turn)
        })
        .await
    }

    async fn until(&mut self, what: &str, is_done: impl Fn(&Self) -> bool) -> Result<()> {
        loop {
            if self.mirror.chats.contains_key(&self.chat) && is_done(self) {
                return Ok(());
            }
            let event = timeout(Duration::from_secs(60), self.events.recv()).await;
            let event = event.map_err(|_| format!("waited too long for {what}"))?;
            self.take(&event.ok_or("the client has ended")?);
        }
    }

    fn take(&mut self, event: &Event) {
        self.mirror.apply(event);
        let Some(chat) = self.mirror.chats.get(&self.chat) else {
            return;
        };
        let start = Instant::now();
        self.document.update(chat);
        self.times.push(start.elapsed());
        if self.is_special {
            return;
        }
        let new = Document::new(chat);
        assert_eq!(self.document.rows().len(), new.rows().len(), "{event:?}");
        for (row, new) in self.document.rows().iter().zip(new.rows()) {
            assert_eq!(row.content, new.content, "after {event:?}");
            assert_eq!((row.gap, row.level), (new.gap, new.level));
        }
    }

    /// Opens the chat again, as if the app had been closed.
    async fn come_again(&mut self) -> Result<()> {
        self.client.unsubscribe(&self.chat);
        self.document = Document::default();
        self.mirror.chats.remove(&self.chat);
        self.client.subscribe(&self.chat, Some(5)).await?;
        self.until("the chat", |_| true).await
    }

    fn question(&self) -> Option<(String, String)> {
        let mut rows = self.document.rows().iter();
        rows.find_map(|row| match &*row.content {
            Content::Choice(choice) if choice.answer.is_none() => {
                Some((choice.turn.clone(), choice.call.clone()))
            }
            _ => None,
        })
    }

    /// Whether the agent has said this.
    fn has_text(&self, part: &str) -> bool {
        self.document
            .rows()
            .iter()
            .any(|row| matches!(&*row.content, Content::Block { .. }) && text(row).contains(part))
    }

    fn has_line(&self, is_it: impl Fn(Status) -> bool) -> bool {
        let mut rows = self.document.rows().iter();
        rows.any(|row| match &*row.content {
            Content::Line(line) => matches!(line.what, What::Call(status) if is_it(status)),
            _ => false,
        })
    }

    fn line(&self, title: &str) -> Option<Key> {
        let mut rows = self.document.rows().iter().rev();
        let row = rows.find(|row| match &*row.content {
            Content::Line(line) => line.title.text().contains(title),
            _ => false,
        });
        row.map(|row| row.key)
    }

    /// The rows of the last turns.
    fn show(&self, title: &str) {
        println!("\n== {title}");
        let rows = self.document.rows();
        let start = self.document.prompts().next_back().unwrap_or(0);
        for row in &rows[start..] {
            let indent = "  ".repeat(row.level.into());
            println!("{indent}{}", describe(row));
        }
    }
}

fn message(text: &str) -> ahp_types::state::Message {
    let message = json!({ "text": text, "origin": { "kind": "user" } });
    serde_json::from_value(message).expect("a message")
}

fn run(id: &str, more: Value) -> Value {
    let mut arguments = json!({ "id": id });
    if let (Some(all), Value::Object(more)) = (arguments.as_object_mut(), more) {
        all.extend(more);
    }
    json!({ "tool": "run", "arguments": arguments })
}

fn text(row: &Row) -> &str {
    row.content.text().map_or("", |text| text.text())
}

fn describe(row: &Row) -> String {
    let text = text(row);
    let first = text.lines().next().unwrap_or_default();
    let more = if text.contains('\n') { " …" } else { "" };
    match &*row.content {
        Content::Prompt(_) => format!("> {first}{more}"),
        Content::Line(line) => format!("[{:?}] {first} {}", line.what, line.note),
        Content::Question(question) => format!("? {}: {first}", question.title),
        Content::Choice(_) => "  (Allow) (Deny)".into(),
        Content::Footer(footer) => format!("-- {:?} {}", footer.end, footer.parts.join(", ")),
        Content::Failure(failure) => format!("! {first} {:?}", failure.way),
        Content::Note(note) => format!("{:?}: {first}", note.tone),
        _ => format!("{first}{more}"),
    }
}
