//! What else happens around the agents: extensions, Copilot, the command line and the network.

use std::{fs, future::ready, path::PathBuf, process::Stdio, time::Duration};

use ahp_types::state::{ResponsePart, ToolCallState};
use futures_util::{StreamExt, stream};
use sepulkit_link::{
    extension::{self, HOST, ImportReport, TRUST_FOLDER},
    extensions::{
        CHANGE_EXTENSION, ChangeExtension, ChangedTo, EXTENSIONS, Event, ExtensionChange,
        PANEL_EVENT, Panel, PanelEvent,
    },
};
use sepulkit_tests::{
    CLIENT_LOGS,
    dice::Dice,
    script::{Step, call, prompt, say},
};
use serde_json::{Value, json};
use tokio::{
    task::spawn_blocking,
    time::{Instant, sleep},
};
use uuid::Uuid;

use super::agents::{Site, picture, words};
use crate::{
    copilot::{Copilot, Log},
    pair::{Line, Weather},
    rig::{Follower, Rig, Talk, calls, in_time, is_complete},
};

/// An extension that stays the whole time. Its panel is always open, and it looks for something new
/// every few seconds.
const STEADY: &str = r#"
import { button, column, extension, list, text } from "sepulkit";

export default extension({
  name: "steady",
  description: "Is there all the time.",
  sessionState: { count: 0, looks: 0, lines: [] as string[] },
  tools: {
    add: {
      description: "Adds one.",
      run(_, { sessionState }) {
        sessionState.count += 1;
        return `It's ${sessionState.count} now.`;
      },
    },
  },
  panels: {
    main: {
      title: "Steady",
      refresh: {
        seconds: 5,
        run({ sessionState }) {
          sessionState.looks = (sessionState.looks + 1) % 1000;
        },
      },
      view: ({ sessionState }) =>
        column([
          text(`Count: ${sessionState.count}`),
          text(`Looks: ${sessionState.looks}`),
          button({
            id: "more",
            label: "More",
            onClick() {
              sessionState.count += 1;
              const text = `after ${sessionState.count} clicks`;
              sessionState.lines = Array.from({ length: 300 }, (_, line) => `Line ${line} ${text}`);
            },
          }),
          list({
            id: "lines",
            items: sessionState.lines.map((line, key) => ({ key, line })),
            key: (it) => it.key,
            row: (it) => text(it.line),
          }),
        ]),
    },
  },
});
"#;

/// Another one that gets new versions all the time. `VERSION` is its name in there, and `CLICK` is
/// what happens after a click.
const COUNTER: &str = r#"
import { button, column, extension, text } from "sepulkit";

export default extension({
  name: "counter",
  description: "Counts.",
  sessionState: { count: 0 },
  tools: {
    add: {
      description: "Adds one.",
      run(_, { sessionState }) {
        sessionState.count += 1;
        return `VERSION: ${sessionState.count}`;
      },
    },
  },
  panels: {
    main: {
      title: "Count",
      view: ({ sessionState }) =>
        column([
          text(`VERSION: ${sessionState.count}`),
          button({
            id: "more",
            label: "More",
            onClick() {
              CLICK
              sessionState.count += 1;
            },
          }),
        ]),
    },
  },
});
"#;

/// A call of an extension's tool, as a model writes it.
fn ext(tool: &str, arguments: Value) -> Step {
    let arguments = json!({ "tool": tool, "arguments": arguments.to_string() });
    call("ext", arguments)
}

/// Somebody who has a panel open and clicks in it.
pub struct Viewer {
    client: Follower,
    panel: String,
}

impl Viewer {
    async fn new(rig: &Rig, talk: &Talk, extension: &str) -> Self {
        let client = rig.client().await;
        client.client.subscribe(EXTENSIONS, None).await.unwrap();
        let panel = Panel {
            extension,
            panel: "main",
            session: talk.name(),
        };
        let panel = panel.uri();
        client.client.subscribe(&panel, None).await.unwrap();
        Self { client, panel }
    }

    /// Waits until the panel shows this.
    async fn sees(&mut self, expected: &str) {
        let looks = |it: &Follower| {
            let tree = it.mirror.panels.get(&self.panel)?.tree.as_ref()?;
            tree.get().contains(expected).then_some(())
        };
        self.client.until(expected, looks).await;
    }

    async fn clicks(&mut self) -> Result<(), String> {
        let event = PanelEvent {
            id: Uuid::now_v7(),
            channel: self.panel.clone(),
            event: Event::Click { id: "more".into() },
            confirmed: None,
        };
        let done = self.client.client.request::<Value>(PANEL_EVENT, event);
        let done = in_time("the end of a click", done).await;
        done.map(drop).map_err(|problem| problem.to_string())
    }

    async fn changes(&self, extension: &str, change: ExtensionChange) -> Option<u32> {
        let params = ChangeExtension {
            id: Uuid::now_v7(),
            channel: EXTENSIONS.into(),
            extension: extension.into(),
            change,
            seen: None,
        };
        let changed = self
            .client
            .client
            .request::<ChangedTo>(CHANGE_EXTENSION, params);
        let changed = in_time("a change of an extension", changed).await;
        changed.unwrap().version
    }
}

/// Puts an extension live that stays the whole time. Its panel has to be open all the time, too, or
/// its process would end.
pub async fn install(rig: &Rig) -> Viewer {
    let mut author = rig.client().await;
    let talk = author.new_session(rig).await;
    rig.file("steady.ts", STEADY);
    publish(&mut author, &talk, "steady", "steady.ts").await;
    Viewer::new(rig, &talk, "steady").await
}

/// Its process keeps the states of the last 32 sessions. Without this, it would take as many rounds
/// until it has all that it wants to keep.
pub async fn fill_states(rig: &Rig) {
    let mut client = rig.client().await;
    for _ in 0..32 {
        let talk = client.new_session(rig).await;
        let mut viewer = Viewer::new(rig, &talk, "steady").await;
        viewer.clicks().await.unwrap();
        viewer.sees("Count: 1").await;
    }
}

/// The same for a host. It remembers what came of the last 5,000 requests.
pub async fn fill_answers(rig: &Rig) {
    let client = rig.client().await;
    let refused = stream::iter(0..5_000).map(|_| {
        let params = json!({ "channel": HOST, "folder": "not complete", "trusted": true });
        client.client.request::<Value>(TRUST_FOLDER, params)
    });
    let refused = refused.buffer_unordered(50);
    let refused = refused.filter(|answer| ready(answer.is_err()));
    assert_eq!(refused.count().await, 5_000);
}

/// Works with the extension that stays, and with another one that gets new versions. Some of those
/// are broken, so they're rolled back. Returns whoever has the panel open from now on.
pub async fn work_with_extensions(rig: &Rig, last: Viewer) -> Viewer {
    let mut author = rig.client().await;
    let talk = author.new_session(rig).await;
    let mut steady = Viewer::new(rig, &talk, "steady").await;
    steady.sees("Count: 0").await;
    drop(last);
    for _ in 0..60 {
        steady.clicks().await.unwrap();
    }
    let steps: Vec<Step> = (0..20).map(|_| ext("steady.add", json!({}))).collect();
    let turn = author.ask(&talk, &prompt("Count on", &steps)).await;
    assert!(is_complete(&turn), "{turn:?}");
    steady.sees("Count: 80").await;
    steady.client.events.clear();

    let source = |version: &str, click: &str| {
        let source = COUNTER.replace("VERSION", version);
        source.replace("CLICK", click)
    };
    let file = "counter.ts";
    rig.file(file, &source("v1", ""));
    let first = publish(&mut author, &talk, "counter", file).await;
    let mut viewer = Viewer::new(rig, &talk, "counter").await;
    for _ in 0..10 {
        viewer.clicks().await.unwrap();
    }
    viewer.sees("v1: 10").await;

    // It never comes to an end, or it needs too much.
    for (version, trouble) in [
        ("v2", "while (true) {}"),
        (
            "v3",
            "const all: number[][] = []; while (true) all.push(new Array(100_000).fill(1));",
        ),
    ] {
        rig.file(file, &source(version, trouble));
        publish(&mut author, &talk, "counter", file).await;
        viewer.sees(&format!("{version}: 10")).await;
        let problem = viewer.clicks().await.unwrap_err();
        let expected = format!("went back to version {first}");
        assert!(problem.contains(&expected), "{problem}");
        viewer.sees("v1: 10").await;
    }

    // One with a mistake gets nowhere.
    rig.file(file, "import");
    let step = ext("sepulkit.publish", json!({ "path": file }));
    let text = prompt("Publish it", &[step, say("It doesn't work.")]);
    author.ask(&talk, &text).await;

    // The user doesn't like the next one.
    rig.file(file, &source("v4", ""));
    publish(&mut author, &talk, "counter", file).await;
    viewer.sees("v4: 10").await;
    let back = viewer.changes("counter", ExtensionChange::Undo).await;
    assert_eq!(back, Some(first));
    viewer.sees("v1: 10").await;
    viewer.changes("counter", ExtensionChange::TurnOff).await;
    viewer.changes("counter", ExtensionChange::TurnOn).await;
    viewer.clicks().await.unwrap();
    viewer.sees("v1: 11").await;
    viewer.changes("counter", ExtensionChange::Remove).await;
    steady
}

/// An agent puts this file live. Returns the number of its version.
async fn publish(client: &mut Follower, talk: &Talk, name: &str, file: &str) -> u32 {
    let step = ext("sepulkit.publish", json!({ "path": file }));
    let text = prompt(&format!("Publish {name}"), &[step, say("It's live.")]);
    let id = Uuid::now_v7().to_string();
    client.prompt(talk, &id, &text).await.unwrap();
    // Sepulkit asks before it brings one back that the user has removed.
    let asks_or_ends = |it: &Follower| {
        let chat = it.chat(talk);
        let turn = chat.active_turn.as_ref();
        let has_ended = chat.turns.last().is_some_and(|turn| turn.id == id);
        (has_ended || turn.is_some_and(|turn| is_asking(&turn.response_parts))).then_some(has_ended)
    };
    if !client.until("a question or the end", asks_or_ends).await {
        let question = client.question(talk).await;
        client.answer(talk, &question, true, None).await.unwrap();
    }
    let turn = client.end_of(talk, &id).await;
    let text = json!(turn.response_parts).to_string();
    let (before, _) = text
        .split_once(&format!(" of {name} is live"))
        .unwrap_or_else(|| panic!("{name} isn't live: {text}"));
    let number = before.rsplit(' ').next().unwrap();
    number.parse().unwrap()
}

fn is_asking(parts: &[ResponsePart]) -> bool {
    calls(parts).any(|call| matches!(call, ToolCallState::PendingConfirmation(_)))
}

/// A session of the Copilot CLI that somebody works with at the same time.
pub struct CopilotSession {
    log: Log,
    prompts: Vec<String>,
}

impl CopilotSession {
    pub fn new(copilot: &Copilot, rig: &Rig, number: u128, title: &str) -> Self {
        let mut log = copilot.session(number);
        log.model = "scripted-large";
        // The desktop app writes most folders like this.
        let prefix = if cfg!(windows) { r"\\?\" } else { "" };
        let about = format!(
            "id: {}\ncwd: {prefix}{}\nclient_name: github/cli\nname: {title}\n",
            log.id,
            rig.project().display()
        );
        fs::write(log.folder.join("workspace.yaml"), about).unwrap();
        let model = json!({ "newModel": "scripted-large" });
        log.add("session.model_change", model);
        Self {
            log,
            prompts: Vec::new(),
        }
    }

    pub fn talk(&self) -> Talk {
        Talk::named(&self.log.id.to_string())
    }

    /// Copilot does more in it.
    pub fn grow(&mut self, dice: &mut Dice, turns: usize) {
        for _ in 0..turns {
            let number = self.prompts.len() + 1;
            let text = format!("Prompt {number} in Copilot");
            self.log.prompt(&text);
            self.prompts.push(text);
            for call in 0..5 {
                let id = format!("{number}-{call}");
                let input = json!({ "command": "rg position crates" });
                self.log.call(&id, "powershell", input);
                self.log.result(&id, &words(dice, 20));
            }
            self.log.image(&picture(dice, 200, 150));
            self.log.reply(&words(dice, 5));
        }
    }

    /// Whether Sepulkit has all of it. If not, it may still come.
    async fn is_complete_in(&self, client: &mut Follower) -> bool {
        let turns = &client.chat(&self.talk()).turns;
        let found = turns.iter().map(|turn| &turn.message.text);
        found.eq(&self.prompts)
    }

    /// Copilot forgets it.
    pub fn delete(self) {
        fs::remove_dir_all(&self.log.folder).unwrap();
    }
}

async fn import(client: &Follower) -> ImportReport {
    let params = json!({ "channel": HOST, "all": true });
    let report = client.client.request(extension::IMPORT, params);
    in_time("the end of an import", report).await.unwrap()
}

/// Two sessions grow while Sepulkit imports them, and somebody goes on with one of them. Returns both,
/// and the other sessions that Sepulkit has made of them.
pub async fn work_with_copilot(
    site: &Site<'_>,
    copilot: &Copilot,
    round: usize,
    mut dice: Dice,
) -> Vec<CopilotSession> {
    let mut client = site.client().await;
    let sessions = [1, 2].map(|number| {
        let title = format!("Round {round:03}, Copilot {number}");
        CopilotSession::new(copilot, site.rig, (round * 10 + number) as u128, &title)
    });
    let mut sessions = Vec::from(sessions);
    for session in &mut sessions {
        session.grow(&mut dice, 10);
    }
    let report = import(&client).await;
    assert!(report.problems.is_empty(), "{report:?}");
    for session in &sessions {
        client.open(&session.talk(), Some(1_000)).await;
    }
    for _ in 0..6 {
        for session in &mut sessions {
            session.grow(&mut dice, 1);
        }
        import(&client).await;
        sleep(Duration::from_secs(3)).await;
    }
    for session in &sessions {
        let start = Instant::now();
        while !session.is_complete_in(&mut client).await {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "it isn't all there"
            );
            let _ = tokio::time::timeout(Duration::from_millis(200), client.next()).await;
        }
    }
    let talk = sessions[0].talk();
    let title = format!("Round {round:03}, on from Copilot");
    let turn = client.ask(&talk, &prompt(&title, &[say("Gladly.")])).await;
    assert!(is_complete(&turn), "{turn:?}");
    // From here on, what Copilot does is a session of its own.
    sessions[0].grow(&mut dice, 1);
    import(&client).await;
    sessions
}

/// Runs `sepulkit` and returns how long that took. It has to work.
pub async fn sepulkit(
    rig: &Rig,
    places: &[(&'static str, PathBuf)],
    arguments: &[&str],
) -> Duration {
    let start = Instant::now();
    loop {
        let mut command = rig.sepulkit(arguments);
        command.env_remove(CLIENT_LOGS);
        command.envs(places.iter().cloned());
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let running = spawn_blocking(move || {
            let start = Instant::now();
            (command.output(), start.elapsed())
        });
        let (output, time) = in_time("the end of `sepulkit`", running).await.unwrap();
        let output = output.unwrap();
        if output.status.success() {
            return time;
        }
        // It gives up if there's no network for a few seconds. People try again.
        let may_fail = arguments[0] == "--on" && start.elapsed() < Duration::from_secs(60);
        assert!(may_fail, "{arguments:?}: {output:?}");
    }
}

/// The network between the two devices is as bad as real ones, and in the end it's fine.
pub async fn bad_network(line: &Line, mut dice: Dice) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(90) {
        match dice.roll(8) {
            0 | 1 => line.set(Weather::Gone),
            2 => line.set(Weather::Slow(Duration::from_millis(80), 500_000)),
            3 => line.cut(),
            4 => line.forget(),
            5 => line.garble(),
            _ => line.set(Weather::Fine),
        }
        sleep(Duration::from_millis(500 + dice.below(4_000))).await;
        line.set(Weather::Fine);
        sleep(Duration::from_millis(1_000 + dice.below(8_000))).await;
    }
}
