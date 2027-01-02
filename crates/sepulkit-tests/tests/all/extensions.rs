//! Extensions through the real protocol and a real host: agents publish them, users see and use
//! them, and whatever goes wrong stays in its place.

use std::{fs, time::Duration};

use ahp_types::state::{ResponsePart, ToolCallState, Turn, TurnState};
use sepulkit_link::{
    client::{Event, Failure},
    extension::{self, CallExtra, MessageExtra, NoteExtra},
    extensions::{
        self as link, ChangeExtension, ChangedTo, CommandDone, Event as Done, ExtensionChange,
        Listed, ListedStatus, Panel, PanelEvent, PublishExtension, PublishResult, Render, Rendered,
        RunCommand, ShowRows, Suggested, other_reasons, parts,
    },
};
use sepulkit_tests::{
    REAL_TOOLS,
    script::{OTHER_SOURCE, SHORT_CACHE, Step, call, prompt, say},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::rig::{Follower, Proxy, Rig, Talk, calls, eventually, in_time, is_complete};

const TODO: &str = include_str!("../../../sepulkit-extensions/api/examples/todo.ts");
const NIGHT: &str = include_str!("../../../sepulkit-extensions/api/examples/night.ts");

/// A call of `ext` as a model writes it.
pub fn ext(tool: &str, arguments: Value) -> Step {
    call(
        "ext",
        json!({ "tool": tool, "arguments": arguments.to_string() }),
    )
}

pub fn publish(file: &str) -> Step {
    ext("sepulkit.publish", json!({ "path": file }))
}

/// What the calls of a turn have returned.
pub fn results(turn: &Turn) -> Vec<String> {
    let calls = calls(&turn.response_parts);
    let results = calls.map(|call| {
        let call = serde_json::to_value(call).unwrap();
        let texts = call["content"].as_array().into_iter().flatten();
        let texts = texts.filter_map(|part| part["text"].as_str());
        texts.collect::<Vec<_>>().join("\n")
    });
    results.collect()
}

/// What Sepulkit or an extension has told the agent in this turn.
pub fn notes(turn: &Turn, kind: &NoteExtra) -> Vec<String> {
    let notes = turn.response_parts.iter().filter_map(|part| match part {
        ResponsePart::SystemNotification(note) => {
            let extra: NoteExtra = extension::from_meta(note.meta.as_ref())?;
            let text = serde_json::to_value(&note.content).ok()?;
            let text = text.as_str().or(text["markdown"].as_str())?.to_owned();
            (extra == *kind).then_some(text)
        }
        _ => None,
    });
    notes.collect()
}

pub fn panel(talk: &Talk, name: &str) -> String {
    let (extension, panel) = name.split_once('.').unwrap();
    let session = talk.session.strip_prefix("ahp-session:/").unwrap();
    let panel = Panel {
        extension,
        panel,
        session,
    };
    panel.uri()
}

/// A host that can build and run extensions, a client, and a session in a folder that the user
/// trusts.
pub async fn start() -> (Rig, Follower, Talk) {
    start_on(Rig::with_extensions()).await
}

pub async fn start_on(rig: Rig) -> (Rig, Follower, Talk) {
    start_with(rig, &[]).await
}

pub async fn start_with(rig: Rig, variables: &[(&str, &str)]) -> (Rig, Follower, Talk) {
    rig.start_host_with(variables);
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    client.follow_extensions().await;
    let trust = json!({ "channel": extension::HOST, "folder": rig.project(), "trusted": true });
    let trusted = client.ask_host::<Value>(extension::TRUST_FOLDER, trust);
    trusted.await.unwrap();
    let talk = client.new_session(&rig).await;
    (rig, client, talk)
}

impl Follower {
    pub async fn ask_host<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<R, Failure> {
        let answer = self.client.request(method, params);
        in_time(&format!("an answer to {method}"), answer).await
    }

    pub async fn follow_extensions(&self) {
        self.client.subscribe(link::EXTENSIONS, None).await.unwrap();
    }

    /// Waits until an extension is like this.
    pub async fn extension(&mut self, name: &str, is_it: impl Fn(&Listed) -> bool) -> Listed {
        let found = |it: &Self| {
            let listed = it.mirror.extensions.as_ref()?.get(name)?;
            is_it(listed).then(|| listed.clone())
        };
        self.until(&format!("the extension {name}"), found).await
    }

    pub async fn open_panel(&self, uri: &str) {
        self.client.subscribe(uri, None).await.unwrap();
    }

    /// Waits until the user sees this in a panel.
    pub async fn sees(&mut self, uri: &str, expected: &str) {
        let what = format!("{expected:?} in {uri}");
        let looks = |it: &Self| look(it, uri).contains(expected).then_some(());
        self.until(&what, looks).await;
    }

    /// Does something in a panel. When this returns, everything that follows from it is there.
    pub async fn does(&mut self, uri: &str, event: Done) -> Result<(), Failure> {
        let done = self.ask_host::<Value>(link::PANEL_EVENT, event_in(uri, event));
        let done = done.await.map(drop);
        self.catch_up().await;
        done
    }

    /// What has already arrived.
    async fn catch_up(&mut self) {
        // Whatever the host had sent before the answer to this comes before it.
        self.list().await;
        let count = self.events.len();
        let _ = tokio::time::timeout(Duration::from_millis(50), async {
            loop {
                self.next().await;
            }
        })
        .await;
        let _ = count;
    }
}

pub fn event_in(uri: &str, event: Done) -> PanelEvent {
    PanelEvent {
        id: Uuid::now_v7(),
        channel: uri.into(),
        event,
        confirmed: None,
    }
}

pub fn click(id: &str) -> Done {
    Done::Click { id: id.into() }
}

/// What a client shows of a panel, as text.
fn look(client: &Follower, uri: &str) -> String {
    let Some(state) = client.mirror.panels.get(uri) else {
        return String::new();
    };
    let tree = state.tree.as_ref().map(|tree| {
        let part = parts::Part::read(tree.get()).unwrap();
        parts::as_text(&part)
    });
    let problem = state.problem.clone().unwrap_or_default();
    format!("{}\n{problem}", tree.unwrap_or_default())
}

/// Whether the client has this row of the list in `toolbox`. As text, a long list is cut.
fn has_row(client: &Follower, uri: &str, number: u32) -> bool {
    let tree = client.mirror.panels[uri].tree.as_ref();
    tree.is_some_and(|tree| tree.get().contains(&format!("\"Row {number}\"")))
}

/// Counts, and shows its name in front, so that tests can tell versions apart.
fn counter(version: &str) -> String {
    r#"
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
              sessionState.count += 1;
            },
          }),
        ]),
    },
  },
});
"#
    .replace("VERSION", version)
}

pub fn change(source: &str, old: &str, new: &str) -> String {
    assert!(source.contains(old), "{old}");
    source.replace(old, new)
}

/// The owner's wish, word for word: "the app should be able to extend itself on the fly without
/// restarts and reboots, including UI".
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_adds_a_tool_a_panel_and_a_theme_while_everything_keeps_running() {
    let (rig, mut client, talk) = start().await;
    let host = client.mirror.host.clone().unwrap().identity;

    // Somebody else is busy the whole time.
    let busy = client.new_session(&rig).await;
    rig.hold("long");
    let steps = [call("run", json!({ "id": "long" })), say("Done.")];
    let busy_turn = Uuid::now_v7().to_string();
    let long = prompt("Something long", &steps);
    client.prompt(&busy, &busy_turn, &long).await.unwrap();
    rig.command("long").await;

    rig.file("todo.ts", TODO);
    let steps = [
        publish("todo.ts"),
        // In the same turn, with the same list of tools.
        ext("todo.add", json!({ "title": "Buy milk" })),
        ext(
            "sepulkit.show",
            json!({ "extension": "todo", "panel": "todos" }),
        ),
        say("There it is."),
    ];
    let turn = client.ask(&talk, &prompt("Add a list", &steps)).await;
    assert!(turn.state == TurnState::Complete, "{turn:?}");
    let results = results(&turn);
    assert!(
        results[0].starts_with("Version 1 of todo is live."),
        "{results:?}"
    );
    assert_eq!(results[1], "Added as number 1.");
    let listed = client.extension("todo", |it| it.version == 1).await;
    assert_eq!(listed.status, ListedStatus::On);
    assert_eq!(listed.author.title.as_deref(), Some("Add a list"));
    let suggested = |event: &Event| match event {
        Event::Changed(change) => Suggested::from_action(&change.action),
        _ => None,
    };
    let suggestion = client.events.iter().find_map(suggested).unwrap();
    assert_eq!(suggestion.session, talk.session);
    assert_eq!(suggestion.panel.as_deref(), Some("todos"));

    // The user sees it and uses it.
    let todos = panel(&talk, "todo.todos");
    client.open_panel(&todos).await;
    client.sees(&todos, "[ ] Buy milk").await;
    let tick = Done::Change {
        id: "todos/1/done".into(),
        value: link::Changed::Checked(true),
    };
    client.does(&todos, tick).await.unwrap();
    assert!(look(&client, &todos).contains("[x] Buy milk"));

    // A theme, and somebody who only gets to know the tools because they're there now.
    rig.file("night.ts", NIGHT);
    let other = client.new_session(&rig).await;
    let steps = [
        publish("night.ts"),
        ext(
            "sepulkit.show",
            json!({ "extension": "night", "theme": "night" }),
        ),
        ext("todo.add", json!({ "title": "Sleep" })),
    ];
    let id = Uuid::now_v7().to_string();
    let dark = prompt("Make it dark", &steps);
    client.prompt(&other, &id, &dark).await.unwrap();
    // It also wants to see what agents do, so the user is asked.
    let asked = client.question(&other).await;
    client.answer(&other, &asked, true, None).await.unwrap();
    let turn = client.end_of(&other, &id).await;
    let news = notes(&turn, &NoteExtra::News);
    assert_eq!(news.len(), 1, "{news:?}");
    assert!(news[0].contains("- todo.add(title: string"), "{news:?}");
    let night = client.extension("night", |it| it.version == 1).await;
    assert!(night.manifest.themes[0].dark);
    let suggestions = client.events.iter().filter_map(suggested);
    let themes: Vec<_> = suggestions.filter_map(|it| it.theme).collect();
    assert_eq!(themes, ["night"]);

    // Both work on the same project, so they have the list together. Nothing else has noticed any
    // of this.
    client.sees(&todos, "[ ] Sleep").await;
    assert_eq!(client.mirror.host.clone().unwrap().identity, host);
    rig.release("long");
    assert!(is_complete(&client.end_of(&busy, &busy_turn).await));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_version_goes_back_on_its_own_and_its_author_hears_why() {
    let (rig, mut client, talk) = start().await;
    rig.file("counter.ts", &counter("v1"));
    client
        .ask(&talk, &prompt("Count", &[publish("counter.ts")]))
        .await;
    let count = panel(&talk, "counter.main");
    client.open_panel(&count).await;
    client.sees(&count, "v1: 0").await;
    client.does(&count, click("more")).await.unwrap();
    client.sees(&count, "v1: 1").await;

    let bad = change(
        &counter("v2"),
        "onClick() {",
        "onClick() {\n              while (true) {}",
    );
    rig.file("counter.ts", &bad);
    client
        .ask(&talk, &prompt("Improve it", &[publish("counter.ts")]))
        .await;
    client.sees(&count, "v2: 1").await;
    let problem = client.does(&count, click("more")).await.unwrap_err();
    assert!(
        problem.to_string().contains("went back to version 1"),
        "{problem}"
    );
    client.sees(&count, "v1: 1").await;
    let listed = client.extension("counter", |it| it.setback.is_some()).await;
    assert_eq!((listed.version, listed.newest), (1, 2));

    // One with mistakes gets nowhere, and everyone sees what the agent has tried.
    rig.file("broken.ts", "import");
    let turn = client
        .ask(&talk, &prompt("How is it?", &[publish("broken.ts")]))
        .await;
    let call = calls(&turn.response_parts).next().unwrap();
    let ToolCallState::Completed(call) = call else {
        panic!("{call:?}");
    };
    assert_eq!(call.invocation_message.as_text(), "Publish an extension");
    assert!(results(&turn)[0].contains("broken.ts:1:"), "{turn:?}");
    let news = notes(&turn, &NoteExtra::News);
    assert!(news[0].contains("Version 2 of counter, which you've published, didn't work"));
    assert!(news[0].contains("counter.ts:"), "{news:?}");

    // The user undoes it with one step, too.
    rig.file("counter.ts", &counter("v3"));
    client
        .ask(&talk, &prompt("Once more", &[publish("counter.ts")]))
        .await;
    client.sees(&count, "v3: 1").await;
    let undo = ChangeExtension {
        id: Uuid::now_v7(),
        channel: link::EXTENSIONS.into(),
        extension: "counter".into(),
        change: ExtensionChange::Undo,
        seen: Some(3),
    };
    let undone: ChangedTo = client
        .ask_host(link::CHANGE_EXTENSION, &undo)
        .await
        .unwrap();
    assert_eq!(undone.version, Some(1));
    client.sees(&count, "v1: 1").await;
    // Whoever repeats this after a lost connection doesn't undo it twice.
    let again: Result<ChangedTo, _> = client.ask_host(link::CHANGE_EXTENSION, &undo).await;
    assert_eq!(again.unwrap().version, Some(1));
    // Somebody else who still sees version 3 doesn't undo another one.
    let late = ChangeExtension {
        id: Uuid::now_v7(),
        ..undo
    };
    let late: Result<ChangedTo, _> = client.ask_host(link::CHANGE_EXTENSION, &late).await;
    let late = late.unwrap_err().to_string();
    assert!(late.contains("By now, version 1 of counter"), "{late}");
}

/// What the user is asked, and everything else that it says.
fn question(client: &Follower, talk: &Talk) -> (link::Question, String) {
    let turn = client.chat(talk).active_turn.as_ref().unwrap();
    let pending = calls(&turn.response_parts).find_map(|call| match call {
        ToolCallState::PendingConfirmation(call) => Some(call),
        _ => None,
    });
    let pending = pending.unwrap();
    let extra: CallExtra = extension::from_meta(pending.meta.as_ref()).unwrap();
    let title = pending.confirmation_title.as_ref().unwrap().as_text();
    (*extra.question.unwrap(), title.to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_is_asked_what_an_extension_may_do() {
    let (rig, mut client, talk) = start().await;
    let source = r#"
import { extension } from "sepulkit";
export default extension({
  name: "news",
  description: "Shows the news.",
  needs: { network: { "news.example": "Reads the news" } },
  commands: { read: { title: "Read the news", run: () => "Nothing new." } },
});
"#;
    rig.file("news.ts", source);
    let mut ask = async |title: &str, approved: bool| {
        let id = Uuid::now_v7().to_string();
        let text = prompt(title, &[publish("news.ts")]);
        client.prompt(&talk, &id, &text).await.unwrap();
        let asked = client.question(&talk).await;
        let (question, title) = question(&client, &talk);
        client.answer(&talk, &asked, approved, None).await.unwrap();
        (question, title, client.end_of(&talk, &id).await)
    };
    let (asked, title, turn) = ask("Show me the news", false).await;
    assert_eq!(asked.wants[0].title, "reach `news.example`");
    assert_eq!(asked.wants[0].why, "Reads the news");
    let means = "could send every file in the folders of your sessions to `news.example`.";
    let later = "Later versions can do the same without asking again.";
    assert_eq!(asked.means, [&format!("It {means}"), later]);
    assert!(
        title.starts_with(&format!("The extension news {means}\n")),
        "{title}"
    );
    assert_eq!(other_reasons(&title, &asked), Vec::<&str>::new());
    assert!(results(&turn)[0].is_empty());

    // Whoever looks at it later sees what it was about.
    let (_, _, turn) = ask("Please", true).await;
    let call = calls(&turn.response_parts).next().unwrap();
    let ToolCallState::Completed(call) = call else {
        panic!("{call:?}");
    };
    let extra: CallExtra = extension::from_meta(call.meta.as_ref()).unwrap();
    assert_eq!(extra.question.unwrap().fingerprint, asked.fingerprint);
    let listed = client.extension("news", |it| it.version == 1).await;
    assert_eq!(listed.manifest.needs.network[0].name, "news.example");

    // The same privileges in the next version are no new question.
    rig.file("news.ts", &change(source, "Shows the news.", "Shows it."));
    let turn = client
        .ask(&talk, &prompt("Say less", &[publish("news.ts")]))
        .await;
    assert!(results(&turn)[0].starts_with("Version 2 of news is live."));

    // Somebody at the keyboard is asked the same.
    let more = change(source, "news.example", "*.example");
    let mut wanted = PublishExtension {
        id: Uuid::now_v7(),
        channel: link::EXTENSIONS.into(),
        source: more,
        file: Some("news.ts".into()),
        change: "More news".into(),
        replaces: None,
        approved: None,
    };
    let mut send = async |change: &dyn Fn(&mut PublishExtension)| {
        wanted.id = Uuid::now_v7();
        change(&mut wanted);
        let result = client.ask_host::<PublishResult>(link::PUBLISH_EXTENSION, &wanted);
        result.await.unwrap()
    };
    let PublishResult::Conflict { newest, .. } = send(&|_| ()).await else {
        panic!("they don't know that there's one already");
    };
    let PublishResult::Question(asked) = send(&|it| it.replaces = Some(newest)).await else {
        panic!("it wants more");
    };
    assert_eq!(asked.wants[0].title, "reach every server of `example`");
    let approve = |it: &mut PublishExtension| it.approved = Some(asked.fingerprint.clone());
    let published = PublishResult::Published {
        extension: "news".into(),
        version: 3,
    };
    assert_eq!(send(&approve).await, published);
    let broken = send(&|it| it.source = "import".into()).await;
    let PublishResult::Problems { problems } = broken else {
        panic!("{broken:?}");
    };
    assert!(problems[0].starts_with("news.ts:1:"), "{problems:?}");
    let listed = client.extension("news", |it| it.version == 3).await;
    assert_eq!(listed.author, link::Author::default());
}

/// Publishes an extension that says what agents have cost.
async fn publish_costs(client: &Follower) {
    let source = r#"
import { costs, extension } from "sepulkit";
export default extension({
  name: "costs",
  description: "Shows the costs.",
  needs: { costs: "Shows them" },
  commands: {
    all: { title: "All", run: async () => JSON.stringify(await costs({ days: 1 })) },
  },
});
"#;
    let mut wanted = PublishExtension {
        id: Uuid::now_v7(),
        channel: link::EXTENSIONS.into(),
        source: source.into(),
        file: None,
        change: String::new(),
        replaces: None,
        approved: None,
    };
    let result = client.ask_host::<PublishResult>(link::PUBLISH_EXTENSION, &wanted);
    let PublishResult::Question(question) = result.await.unwrap() else {
        panic!("nobody was asked");
    };
    wanted.id = Uuid::now_v7();
    wanted.approved = Some(question.fingerprint);
    let result = client.ask_host::<PublishResult>(link::PUBLISH_EXTENSION, &wanted);
    assert!(matches!(
        result.await.unwrap(),
        PublishResult::Published { .. }
    ));
}

/// What it says.
async fn costs(client: &Follower, talk: &Talk) -> Vec<Value> {
    let command = RunCommand {
        extension: "costs".into(),
        ..command(talk, "all", "")
    };
    let done = client.ask_host::<CommandDone>(link::RUN_COMMAND, command);
    let costs = done.await.unwrap().text.unwrap();
    serde_json::from_str(&costs).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_extension_knows_what_agents_have_cost() {
    let (rig, mut client, talk) = start().await;
    publish_costs(&client).await;
    assert_eq!(costs(&client, &talk).await, Vec::<Value>::new());
    client.ask(&talk, &prompt("One", &[say("One.")])).await;
    let first = costs(&client, &talk).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["credits"], 0.02);
    assert_eq!(first[0]["cacheCredits"], 0.0);
    assert_eq!(first[0]["dollars"], 0.0);
    let project = rig.project();
    assert_eq!(first[0]["project"], json!(project.to_str().unwrap()));
    let id = talk.session.strip_prefix("ahp-session:/").unwrap();
    assert_eq!(first[0]["session"], id);

    // The newest one is the first, whichever session it's from.
    let other = client.new_session(&rig).await;
    client.ask(&other, &prompt("Two", &[say("Two.")])).await;
    client.ask(&talk, &prompt("Three", &[say("Three.")])).await;
    let all = costs(&client, &talk).await;
    let sessions: Vec<_> = all.iter().map(|cost| cost["session"].clone()).collect();
    let second = other.session.strip_prefix("ahp-session:/").unwrap();
    assert_eq!(sessions, [id, second, id]);
    assert_eq!(all[2], first[0]);
    let sum: f64 = all.iter().filter_map(|cost| cost["credits"].as_f64()).sum();
    assert!((sum - 0.06).abs() < 1e-9, "{sum}");

    // Another company wants dollars. Each of them is a hundred credits.
    rig.kill_host();
    rig.start_host_with(&[(OTHER_SOURCE, "1")]);
    let mut client = rig.client().await;
    client.open(&talk, None).await;
    let model = json!({ "id": "other/scripted-large" });
    client.use_model(&talk.chat, model).await.unwrap();
    client.ask(&talk, &prompt("Four", &[say("Four.")])).await;
    let last = costs(&client, &talk).await.swap_remove(0);
    assert_eq!(last["model"], "other/scripted-large");
    assert_eq!(
        (&last["credits"], &last["dollars"]),
        (&json!(0.02), &json!(0.0002))
    );
}

/// While the user is away, a conversation gets more expensive although nobody does anything in it.
#[tokio::test(flavor = "multi_thread")]
async fn an_extension_knows_what_keeping_the_cache_has_cost() {
    let rig = Rig::with_extensions();
    rig.set(&json!({ "keep_cache": true }));
    fs::write(rig.place.folder.join(SHORT_CACHE), "").unwrap();
    let (_rig, mut client, talk) = start_on(rig).await;
    publish_costs(&client).await;
    let long = Step {
        tokens: 60_000,
        ..say("Yes.")
    };
    client.ask(&talk, &prompt("Long", &[long])).await;
    let has_all = async || {
        let all = costs(&client, &talk).await;
        (all[0]["cacheCredits"] == 0.08).then_some(all)
    };
    let all = eventually("all four times", has_all).await;
    assert_eq!((all.len(), &all[0]["credits"]), (1, &json!(0.02)));
}

pub const HOOKS: &str = r#"
import { extension, sleep } from "sepulkit";
export default extension({
  name: "hooks",
  description: "Has its say.",
  needs: { conversation: "It's a test" },
  hooks: {
    beforePrompt({ prompt }) {
      if (prompt.startsWith("Slow")) return sleep(60_000).then(() => "Too late");
      return `The prompt has ${prompt.split("\n")[0].length} characters.`;
    },
    beforeCall({ tool, input }) {
      if (tool === "run" && input.id === "no") return { deny: "Not that one." };
      if (tool === "run" && input.id === "maybe") return { ask: "Are you sure?" };
      if (tool === "crash") throw new Error("a mistake");
    },
    afterCall({ tool, input, output, failed }) {
      if (tool === "run") return `${input.id} ${failed ? "failed" : "worked"}: ${output.length > 0}`;
    },
    beforeEnd: ({ notes }) => (notes === 0 ? "Have you looked at it once more?" : undefined),
  },
});
"#;

#[tokio::test(flavor = "multi_thread")]
async fn hooks_have_their_say_in_the_loop() {
    let (rig, mut client, talk) = start().await;
    rig.file("hooks.ts", HOOKS);
    let id = Uuid::now_v7().to_string();
    let text = prompt("Watch me", &[publish("hooks.ts")]);
    client.prompt(&talk, &id, &text).await.unwrap();
    let asked = client.question(&talk).await;
    client.answer(&talk, &asked, true, None).await.unwrap();
    client.end_of(&talk, &id).await;

    let run = |id: &str| ("run", json!({ "id": id }));
    let steps = [
        sepulkit_tests::script::calls([run("yes"), run("no"), run("maybe")]),
        say("Done."),
        say("Really done."),
    ];
    let id = Uuid::now_v7().to_string();
    client
        .prompt(&talk, &id, &prompt("Do it", &steps))
        .await
        .unwrap();
    let asked = client.question(&talk).await;
    let turn = client.chat(&talk).active_turn.clone().unwrap();
    let reason = calls(&turn.response_parts).find_map(|call| match call {
        ToolCallState::PendingConfirmation(call) => call.confirmation_title.clone(),
        _ => None,
    });
    let expected = "The extension hooks wants you to look at this: \"Are you sure?\"";
    assert_eq!(reason.unwrap().as_text(), expected);
    client.answer(&talk, &asked, true, None).await.unwrap();
    let turn = client.end_of(&talk, &id).await;
    assert!(is_complete(&turn));
    let said: Vec<_> = notes(&turn, &NoteExtra::Extension)
        .into_iter()
        .map(|note| note.replace("The extension hooks says:\n", ""))
        .collect();
    let expected = [
        "The prompt has 5 characters.",
        "yes worked: true",
        "maybe worked: true",
        "Have you looked at it once more?",
    ];
    assert_eq!(said, expected);
    let results = results(&turn);
    let denied = "Not run: the extension hooks doesn't allow it. It says: \"Not that one.\"";
    assert_eq!(results[1], denied);
    let ledger = rig.ledger();
    assert_eq!(ledger.keys().collect::<Vec<_>>(), ["maybe", "yes"]);

    // The user doesn't have to wait for a slow one, and sees why nothing happens.
    let id = Uuid::now_v7().to_string();
    client.prompt(&talk, &id, "Slow down").await.unwrap();
    client
        .until("what the agent waits for", |it| {
            let activity = it.chat(&talk).activity.as_deref();
            (activity == Some("Waiting for extensions")).then_some(())
        })
        .await;
    client.stop(&talk, &id).await.unwrap();
    let turn = client.end_of(&talk, &id).await;
    assert_eq!(turn.state, TurnState::Cancelled);
    assert_eq!(client.chat(&talk).activity, None);

    // A hook that doesn't come to an end costs ten seconds once. Its version is too new for a
    // second chance, so it's off after that.
    let turn = client.ask(&talk, "Slow again").await;
    assert!(is_complete(&turn));
    assert_eq!(notes(&turn, &NoteExtra::Extension), Vec::<String>::new());
    let broken = client.extension("hooks", |it| it.setback.is_some()).await;
    assert_eq!(broken.status, ListedStatus::Broken);
}

/// A hook that protects a file may be from before an `edit` could have several changes.
#[tokio::test(flavor = "multi_thread")]
async fn a_hook_protects_its_file_in_an_edit_of_many() {
    let guard = r#"
import { extension } from "sepulkit";
export default extension({
  name: "guard",
  description: "Protects files.",
  needs: { conversation: "It's a test" },
  hooks: {
    beforeCall({ tool, input }) {
      if (tool === "edit" && input.path.endsWith("locked")) return { deny: `Not ${input.path}.` };
      if (tool === "edit" && input.new_text === "2") return { ask: "Is 2 right?" };
    },
    afterCall: ({ tool }) => (tool === "edit" ? "Look at it." : undefined),
  },
});
"#;
    let (rig, mut client, talk) = start_with(Rig::with_extensions(), &[(REAL_TOOLS, "1")]).await;
    rig.file("guard.ts", guard);
    let id = Uuid::now_v7().to_string();
    let text = prompt("Protect it", &[publish("guard.ts")]);
    client.prompt(&talk, &id, &text).await.unwrap();
    let asked = client.question(&talk).await;
    client.answer(&talk, &asked, true, None).await.unwrap();
    client.end_of(&talk, &id).await;

    for file in ["a", "b", "locked"] {
        rig.file(file, "1");
    }
    let edit = |files: &[&str]| {
        let change = |file| json!({ "path": file, "old_text": "1", "new_text": "2" });
        let changes: Vec<_> = files.iter().map(change).collect();
        call("edit", json!({ "changes": changes }))
    };
    let turn = client
        .ask(&talk, &prompt("Change all", &[edit(&["a", "locked"])]))
        .await;
    let denied = "Not run: the extension guard doesn't allow it. It says: \"Not locked.\"";
    assert_eq!(results(&turn), [denied]);
    let text = |file: &str| fs::read_to_string(rig.project().join(file)).unwrap();
    assert_eq!([text("a"), text("locked")], ["1", "1"]);

    // It says the same about both, and that's only said once.
    let id = Uuid::now_v7().to_string();
    let both = prompt("Change two", &[edit(&["a", "b"])]);
    client.prompt(&talk, &id, &both).await.unwrap();
    let asked = client.question(&talk).await;
    let turn = client.chat(&talk).active_turn.clone().unwrap();
    let reason = calls(&turn.response_parts).find_map(|call| match call {
        ToolCallState::PendingConfirmation(call) => call.confirmation_title.clone(),
        _ => None,
    });
    let expected = "The extension guard wants you to look at this: \"Is 2 right?\"";
    assert_eq!(reason.unwrap().as_text(), expected);
    client.answer(&talk, &asked, true, None).await.unwrap();
    let turn = client.end_of(&talk, &id).await;
    let said = notes(&turn, &NoteExtra::Extension);
    assert_eq!(said, ["The extension guard says:\nLook at it."]);
    assert_eq!([text("a"), text("b")], ["2", "2"]);
}

/// One of everything, for the tests of the command line, too.
pub const TOOLBOX: &str = r##"
import { button, column, extension, list, markdown, text } from "sepulkit";

const rows = Array.from({ length: 1000 }, (_, index) => `Row ${index}`);

export default extension({
  name: "toolbox",
  description: "Has one of everything.",
  sessionState: { clicks: 0, folder: "" },
  commands: {
    greet: {
      title: "Greet",
      run: (text) => `Hello, ${text || "you"}!`,
    },
    wipe: {
      title: "Wipe it",
      confirm: "This deletes everything.",
      run: () => "Gone.",
    },
    send: {
      title: "Send a prompt",
      run: (text, { prompt }) => prompt(`Please ${text}`),
    },
  },
  renderers: {
    shout: (code) => text(code.toUpperCase()),
  },
  panels: {
    main: {
      title: "Main",
      view: ({ session, sessionState }) =>
        column([
          text(`${sessionState.clicks} clicks in ${session.folder.split(/[\\/]/).pop()}`),
          button({ id: "more", label: "More", onClick: () => void sessionState.clicks++ }),
          button({
            id: "reset",
            label: "Reset",
            confirm: "Really?",
            onClick: () => void (sessionState.clicks = 0),
          }),
          list({ id: "rows", items: rows, key: (row) => row, row: (row) => text(row) }),
        ]),
    },
  },
});
"##;

/// What a client asks the host about a session.
fn command(talk: &Talk, command: &str, text: &str) -> RunCommand {
    RunCommand {
        id: Uuid::now_v7(),
        channel: talk.session.clone(),
        extension: "toolbox".into(),
        command: command.into(),
        text: text.into(),
        confirmed: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn users_run_commands_and_see_code_drawn() {
    let (rig, mut client, talk) = start().await;
    rig.file("toolbox.ts", TOOLBOX);
    client
        .ask(&talk, &prompt("Tools", &[publish("toolbox.ts")]))
        .await;
    let run = async |client: &Follower, command: RunCommand| {
        client
            .ask_host::<CommandDone>(link::RUN_COMMAND, command)
            .await
    };
    let greeting = run(&client, command(&talk, "greet", "Ada")).await.unwrap();
    assert_eq!(greeting.text.as_deref(), Some("Hello, Ada!"));
    let problem = run(&client, command(&talk, "wipe", "")).await.unwrap_err();
    assert!(
        problem.to_string().contains("This deletes everything."),
        "{problem}"
    );
    let sure = RunCommand {
        confirmed: link::confirmation(&problem),
        ..command(&talk, "wipe", "")
    };
    assert_eq!(sure.confirmed.as_ref().unwrap().version, 1);
    assert_eq!(
        run(&client, sure).await.unwrap().text.as_deref(),
        Some("Gone.")
    );
    let problem = run(&client, command(&talk, "gone", "")).await.unwrap_err();
    assert!(problem.to_string().contains("no command gone"), "{problem}");

    // It's a prompt of the user, but everyone sees where it comes from. As soon as the command is
    // done, it can't get lost any more.
    run(&client, command(&talk, "send", "help me"))
        .await
        .unwrap();
    rig.kill_host();
    rig.start_host();
    let last = |it: &Follower, text: &str| {
        let turn = it.chat(&talk).turns.last()?;
        (turn.message.text == text).then(|| turn.clone())
    };
    let turn = client
        .until("the turn", |it| last(it, "Please help me"))
        .await;
    let sender: MessageExtra = extension::from_meta(turn.message.meta.as_ref()).unwrap();
    assert_eq!(sender.sender, "toolbox");
    assert_eq!(
        serde_json::to_value(&turn.message.origin.kind).unwrap(),
        "tool"
    );

    let draw = |language: &str| Render {
        channel: talk.chat.clone(),
        language: language.into(),
        code: "hey".into(),
    };
    let drawn = client.ask_host::<Rendered>(link::RENDER, draw("shout"));
    let tree = drawn.await.unwrap().tree.unwrap();
    assert_eq!(
        parts::as_text(&parts::Part::read(tree.get()).unwrap()),
        "HEY"
    );
    let drawn = client.ask_host::<Rendered>(link::RENDER, draw("whisper"));
    assert!(drawn.await.unwrap().tree.is_none());

    // The disk refuses for so long that nobody can wait for it.
    let file = rig.lock_file_of(&talk);
    let late = run(&client, command(&talk, "send", "later")).await;
    let late = late.unwrap_err().to_string();
    assert!(
        late.contains("The prompt isn't saved yet, but it still counts"),
        "{late}"
    );
    drop(file);
    client
        .until("the late turn", |it| last(it, "Please later"))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn panels_follow_every_client_that_shows_them() {
    let (rig, mut client, talk) = start().await;
    rig.file("toolbox.ts", TOOLBOX);
    client
        .ask(&talk, &prompt("Tools", &[publish("toolbox.ts")]))
        .await;
    let main = panel(&talk, "toolbox.main");
    client.open_panel(&main).await;
    client.sees(&main, "0 clicks in project").await;
    assert!(has_row(&client, &main, 99) && !has_row(&client, &main, 100));

    // Another device, behind a bad connection.
    let proxy = Proxy::new(&rig).await;
    let mut other = Follower::connect(proxy.options()).await;
    other.open_panel(&main).await;
    other.sees(&main, "0 clicks").await;
    client.does(&main, click("more")).await.unwrap();
    other.sees(&main, "1 clicks").await;

    // Each of them sees another part of the list, and both get what they need.
    let rows = ShowRows {
        channel: main.clone(),
        rows: [("rows".to_owned(), (500..520).collect())].into(),
    };
    other
        .ask_host::<Value>(link::SHOW_ROWS, rows)
        .await
        .unwrap();
    let both = |it: &Follower| (has_row(it, &main, 510) && has_row(it, &main, 99)).then_some(());
    other.until("its rows", both).await;
    client.until("all rows", both).await;

    let problem = client.does(&main, click("reset")).await.unwrap_err();
    assert!(problem.to_string().contains("Really?"), "{problem}");
    let mut sure = event_in(&main, click("reset"));
    sure.confirmed = link::confirmation(&problem);
    client
        .ask_host::<Value>(link::PANEL_EVENT, sure)
        .await
        .unwrap();
    client.sees(&main, "0 clicks").await;

    // What happens while a client is away isn't lost, and what it repeats counts once.
    let twice = event_in(&main, click("more"));
    proxy.cut();
    client
        .ask_host::<Value>(link::PANEL_EVENT, &twice)
        .await
        .unwrap();
    other
        .ask_host::<Value>(link::PANEL_EVENT, &twice)
        .await
        .unwrap();
    other.sees(&main, "1 clicks").await;
    client.does(&main, click("more")).await.unwrap();
    other.sees(&main, "2 clicks").await;
    assert!(
        other
            .events
            .iter()
            .any(|event| matches!(event, Event::Lost { .. }))
    );

    // In another folder, the extension works there.
    fs::create_dir(rig.project().join("below")).unwrap();
    let folder = sepulkit_link::files::uri(&rig.project().join("below"));
    let place = json!({ "channel": talk.session, "folder": folder });
    client
        .ask_host::<Value>(extension::MOVE_SESSION, place)
        .await
        .unwrap();
    client.sees(&main, "2 clicks in below").await;

    // A panel goes with its session.
    client.client.unsubscribe(&main);
    let params = json!({ "channel": talk.session });
    client
        .ask_host::<Value>("disposeSession", params)
        .await
        .unwrap();
    let gone = client.client.subscribe(&main, None).await;
    assert_eq!(gone.unwrap_err().code(), Some(-32001));
    let is_gone = |it: &Follower| (!it.mirror.panels.contains_key(&main)).then_some(());
    other.until("the end of the panel", is_gone).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_click_gets_its_answer_after_what_it_has_changed() {
    let (rig, mut client, talk) = start().await;
    rig.file("counter.ts", &counter("v1"));
    client
        .ask(&talk, &prompt("Count", &[publish("counter.ts")]))
        .await;
    let count = panel(&talk, "counter.main");
    client.open_panel(&count).await;
    client.sees(&count, "v1: 0").await;
    let proxy = Proxy::holding(&rig, link::PANEL_CHANGED).await;
    let mut other = Follower::connect(proxy.options()).await;
    other.open_panel(&count).await;
    other.sees(&count, "v1: 0").await;

    // The session waits for the disk, so everything that needs it comes late.
    let file = rig.lock_file_of(&talk);
    let id = Uuid::now_v7().to_string();
    let prompt = client.prompt(&talk, &id, "Wait");
    let click = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let clicked = other
            .client
            .request::<Value>(link::PANEL_EVENT, event_in(&count, click("more")));
        let cut = async {
            // It's done, but whoever has clicked never hears about it.
            in_time("the answer", proxy.caught()).await;
            proxy.cut();
            tokio::time::sleep(Duration::from_millis(100)).await;
            proxy.release();
            tokio::time::sleep(Duration::from_millis(700)).await;
            drop(file);
        };
        tokio::join!(clicked, cut).0.unwrap();
    };
    tokio::join!(prompt, click).0.unwrap();
    other.until("what's already there", |_| Some(())).await;
    assert!(
        look(&other, &count).contains("v1: 1"),
        "{}",
        look(&other, &count)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_is_wrong_with_extensions_sepulkit_starts_and_works() {
    let (rig, mut client, talk) = start().await;
    rig.file("counter.ts", &counter("v1"));
    client
        .ask(&talk, &prompt("Count", &[publish("counter.ts")]))
        .await;
    let count = panel(&talk, "counter.main");
    client.open_panel(&count).await;
    client.sees(&count, "v1: 0").await;
    let status = |wanted: ListedStatus| move |it: &Listed| it.status == wanted;

    // The user can switch off all of them at once.
    rig.kill_host();
    rig.set(&json!({ "extensions": false }));
    rig.start_host();
    client.extension("counter", status(ListedStatus::Off)).await;
    client.sees(&count, "The extension counter is off.").await;
    assert!(is_complete(&client.ask(&talk, "Are you there?").await));
    let on = ChangeExtension {
        id: Uuid::now_v7(),
        channel: link::EXTENSIONS.into(),
        extension: "counter".into(),
        change: ExtensionChange::TurnOn,
        seen: None,
    };
    let on = client.ask_host::<ChangedTo>(link::CHANGE_EXTENSION, on);
    on.await.unwrap();
    client.sees(&count, "v1: 0").await;

    // Its code has worked until now, but it doesn't any more.
    rig.kill_host();
    rig.set(&json!({}));
    let file = rig.place.folder.join("extensions.db");
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute("UPDATE versions SET javascript = 'while (true) {}'", [])
        .unwrap();
    db.close().unwrap();
    rig.start_host();
    let broken = client.extension("counter", status(ListedStatus::Broken));
    let setback = broken.await.setback.unwrap();
    assert!(setback.why.contains("without a break"), "{setback:?}");
    client.sees(&count, "without a break").await;
    assert!(is_complete(&client.ask(&talk, "And now?").await));

    // Not even the file with all of them is left.
    rig.kill_host();
    fs::write(&file, "This is no database at all. ".repeat(1_000)).unwrap();
    rig.start_host();
    let problem = client.until("the problem", |it| {
        it.mirror.extensions.as_ref()?.problem.clone()
    });
    let problem = problem.await;
    assert!(problem.contains("damaged"), "{problem}");
    let is_gone = |it: &Follower| (!it.mirror.panels.contains_key(&count)).then_some(());
    client.until("the end of the panel", is_gone).await;
    assert!(is_complete(&client.ask(&talk, "Still there?").await));
    rig.file("counter.ts", &counter("v2"));
    let turn = client
        .ask(&talk, &prompt("Count again", &[publish("counter.ts")]))
        .await;
    let results = results(&turn);
    assert!(
        results[0].starts_with("Version 1 of counter is live."),
        "{results:?}"
    );
    client.open_panel(&count).await;
    client.sees(&count, "v2: 0").await;
}
