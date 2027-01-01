//! Extensions in the engine, with a host that's only a few lines long.

use sepulkit_engine::{Engine, answer};
use sepulkit_extension_messages::{Failure, FailureKind};
use serde_json::{Value, json};

struct Host {
    engine: Option<Engine>,
    manifest: Value,
}

/// An extension with these fields.
fn source(fields: &str) -> String {
    format!(
        "import * as sepulkit from \"sepulkit\";\n\
         const {{ board, button, checkbox, column, image, input, link, list, row, select, table, text }} = sepulkit;\n\
         export default sepulkit.extension({{ name: \"example\", description: \"An example.\",\n\
         {fields}\n}});\n"
    )
}

impl Host {
    fn load(fields: &str) -> Self {
        Self::load_file(&source(fields)).unwrap()
    }

    fn load_file(javascript: &str) -> Result<Self, Failure> {
        let mut engine = None;
        let order = json!({ "order": "load", "javascript": javascript });
        let reply = answer(&mut engine, &order.to_string())?;
        let mut reply: Value = serde_json::from_str(&reply).unwrap();
        let manifest = reply["manifest"].take();
        let mut host = Self { engine, manifest };
        for owner in ["", "project:p", "s"] {
            host.open(owner, None, false);
        }
        Ok(host)
    }

    fn try_order(&mut self, order: Value) -> Result<Value, Failure> {
        let reply = answer(&mut self.engine, &order.to_string())?;
        Ok(serde_json::from_str(&reply).unwrap())
    }

    fn order(&mut self, order: Value) -> Value {
        self.try_order(order).unwrap()
    }

    fn open(&mut self, owner: &str, state: Option<Value>, is_foreign: bool) -> Value {
        self.order(json!({
            "order": "open", "owner": owner, "state": state, "isForeign": is_foreign,
        }))
    }

    fn try_start(&mut self, work: u64, task: Value) -> Result<Value, Failure> {
        let session = session("s");
        self.try_order(json!({ "order": "start", "work": work, "session": session, "task": task }))
    }

    fn start(&mut self, work: u64, task: Value) -> Value {
        self.try_start(work, task).unwrap()
    }

    fn call(&mut self, name: &str, input: Value) -> Value {
        self.start(1, json!({ "task": "tool", "name": name, "input": input }))
    }

    fn show(&mut self, panel: &str, rows: Value) -> Value {
        let session = session("s");
        self.order(json!({ "order": "show", "session": session, "panel": panel, "rows": rows }))
    }

    fn event(&mut self, panel: &str, event: Value) -> Value {
        self.start(
            1,
            json!({ "task": "event", "panel": panel, "event": event }),
        )
    }
}

fn session(id: &str) -> Value {
    json!({ "id": id, "folder": "/project", "project": "project:p" })
}

const TODO: &str = r#"
    sessionState: { items: [], draft: "" },
    tools: {
      add: {
        description: "Adds one.",
        parameters: { title: { type: "string", description: "What" }, first: { type: "boolean", optional: true } },
        run({ title, first }, { sessionState }) {
          sessionState.items[first ? "unshift" : "push"]({ title, done: false });
          return `There are ${sessionState.items.length}.`;
        },
      },
    },
    panels: {
      main: {
        title: "Todo",
        view: ({ sessionState }) => column([
          text(`${sessionState.items.length} items`, { style: "heading" }),
          sessionState.items.length > 5 && "Many!",
          list({
            id: "items",
            items: sessionState.items,
            key: (item) => item.title,
            row: (item) => checkbox({ id: "done", label: item.title, checked: item.done, onChange: (it) => { item.done = it; } }),
          }),
        ]),
      },
    },
"#;

#[test]
fn it_says_what_it_adds() {
    let host = Host::load(TODO);
    let expected = json!([{
        "name": "add", "description": "Adds one.", "readOnly": false, "confirms": false,
        "parameters": [
            { "name": "title", "type": "string", "description": "What" },
            { "name": "first", "type": "boolean", "optional": true },
        ],
    }]);
    assert_eq!(host.manifest["tools"], expected);
    assert_eq!(
        host.manifest["panels"],
        json!([{ "name": "main", "title": "Todo" }])
    );
}

#[test]
fn a_tool_changes_the_state_and_what_the_user_sees() {
    let mut host = Host::load(TODO);
    let shown = host.show("main", json!({}));
    assert_eq!(
        shown["panels"][0]["tree"]["done"]["children"][0]["value"],
        "0 items"
    );

    let reply = host.call("add", json!({ "title": "Milk" }));
    assert_eq!(
        reply["ended"],
        json!([{ "work": 1, "result": { "done": { "text": "There are 1." } } }])
    );
    let state = json!({ "items": [{ "title": "Milk", "done": false }], "draft": "" });
    assert_eq!(reply["states"], json!([{ "owner": "s", "state": state }]));
    let rows = &reply["panels"][0]["tree"]["done"]["children"][1];
    assert_eq!(rows["total"], 1);
    let id = rows["rows"][0]["content"]["id"].as_str().unwrap();
    assert_eq!(id, "items/Milk/done");

    let reply = host.event("main", json!({ "change": { "id": id, "value": true } }));
    assert_eq!(reply["states"][0]["state"]["items"][0]["done"], true);
    assert_eq!(reply["panels"].as_array().unwrap().len(), 1);

    // It's gone by now. Nobody needs a late text, but nobody may believe that a click has worked.
    for (event, works) in [
        (json!({ "click": { "id": "gone" } }), false),
        (json!({ "change": { "id": "gone", "value": true } }), false),
        (json!({ "change": { "id": "gone", "value": "Mil" } }), true),
    ] {
        let reply = host.event("main", event.clone());
        assert_eq!(reply["states"], json!([]));
        assert_eq!(reply["panels"], json!([]));
        let result = &reply["ended"][0]["result"];
        let threw = result["threw"]["message"].as_str().unwrap_or_default();
        let is_right = threw.contains("isn't there any more") != works;
        assert!(is_right, "{event}: {result}");
    }

    host.order(json!({ "order": "hide", "session": "s", "panel": "main" }));
    let reply = host.call("add", json!({ "title": "Bread" }));
    assert_eq!(reply["panels"], json!([]));
}

#[test]
fn only_the_rows_that_somebody_sees_are_described() {
    let mut host = Host::load(TODO);
    let items: Vec<_> = (0..5000)
        .map(|index| json!({ "title": format!("{index}"), "done": false }))
        .collect();
    host.open("s", Some(json!({ "items": items, "draft": "" })), false);
    let rows = |reply: &Value| -> Vec<u64> {
        let list = &reply["panels"][0]["tree"]["done"]["children"][2];
        assert_eq!(list["total"], 5000);
        let rows = list["rows"].as_array().unwrap();
        rows.iter()
            .map(|row| row["index"].as_u64().unwrap())
            .collect()
    };
    let first = host.show("main", json!({}));
    assert_eq!(rows(&first), (0..100).collect::<Vec<_>>());
    let later = host.show("main", json!({ "items": [4000, 4001, 9000] }));
    assert_eq!(rows(&later), [4000, 4001]);
    for (row, works) in [("4000", true), ("7", false)] {
        let id = format!("items/{row}/done");
        let reply = host.event("main", json!({ "change": { "id": id, "value": true } }));
        let threw = !reply["ended"][0]["result"]["threw"].is_null();
        assert_eq!(threw, !works, "{row}");
    }
}

#[test]
fn what_only_the_host_can_do_comes_back_as_an_answer() {
    let mut host = Host::load(
        r#"
        needs: { network: { "a.example": "Why" }, secrets: { KEY: { server: "a.example", why: "Why" } } },
        tools: {
          both: {
            description: "Waits twice.",
            async run(_, { progress, session }) {
              progress("Reading");
              const name = await session.readFile("name.txt");
              const headers = { authorization: `Bearer ${sepulkit.secret("KEY")}` };
              const answer = await fetch(`https://a.example/${name}`, { headers });
              return `${answer.status} ${answer.headers.get("X-Name")} ${(await answer.json()).size}`;
            },
          },
        },"#,
    );
    let reply = host.call("both", json!({}));
    assert_eq!(reply["ended"], json!([]));
    assert_eq!(
        reply["wishes"],
        json!([
            { "id": 1, "work": 1, "want": { "want": "progress", "text": "Reading" } },
            { "id": 2, "work": 1, "want": { "want": "readFile", "path": "name.txt" } },
        ])
    );
    let reply = host.order(json!({ "order": "answer", "wish": 2, "answer": { "done": "x" } }));
    let want = &reply["wishes"][0]["want"];
    assert_eq!(want["url"], "https://a.example/x");
    assert_eq!(want["headers"]["authorization"], "Bearer {{secret:KEY}}");

    let done = json!({ "status": 200, "headers": { "x-name": "n" }, "text": r#"{"size":3}"# });
    let reply = host.order(json!({ "order": "answer", "wish": 3, "answer": { "done": done } }));
    assert_eq!(reply["ended"][0]["result"]["done"]["text"], "200 n 3");
}

/// A server that wants to be greeted, and then answers.
const SERVER: &str = r#"
    needs: { programs: { "LEVEL=2 node server.js": "Why" } },
    tools: {
      ask: {
        description: "A.",
        async run(_, { session }) {
          const begin = async (server) => {
            await server.write("hello\n");
            if (await server.readLine() !== "welcome") throw new Error("It isn't ready.");
          };
          const options = { begin, env: { LEVEL: 2 }, ownFolder: true, minutes: 30 };
          const server = await session.start("node", ["server.js"], options);
          await server.write("how\n");
          return `${await server.readLine({ seconds: 5 })} ${server.exitCode} ${server.folder}`;
        },
      },
    },"#;

#[test]
fn a_program_that_stays_is_greeted_once() {
    let mut host = Host::load(SERVER);
    let wish = |reply: &Value| {
        let wishes = reply["wishes"].as_array().unwrap();
        assert_eq!(wishes.len(), 1, "{reply}");
        wishes[0]["want"].clone()
    };
    let start = |is_new: bool| json!({ "done": { "id": 7, "isNew": is_new, "folder": "/own" } });
    let line = |text: &str| json!({ "done": { "text": text, "stderr": "" } });
    let mut number = 0;
    let mut answer = |host: &mut Host, answer: Value| {
        number += 1;
        host.order(json!({ "order": "answer", "wish": number, "answer": answer }))
    };

    let expected = json!({
        "want": "start", "program": "node", "args": ["server.js"], "env": { "LEVEL": "2" },
        "ownFolder": true, "minutes": 30,
    });
    assert_eq!(wish(&host.call("ask", json!({}))), expected);
    let write = |text: &str| json!({ "want": "write", "id": 7, "text": text });
    assert_eq!(wish(&answer(&mut host, start(true))), write("hello\n"));
    let reply = answer(&mut host, json!({ "done": null }));
    assert_eq!(
        wish(&reply),
        json!({ "want": "read", "id": 7, "line": true })
    );
    assert_eq!(wish(&answer(&mut host, line("welcome"))), write("how\n"));
    let reply = answer(&mut host, json!({ "done": null }));
    let expected = json!({ "want": "read", "id": 7, "line": true, "seconds": 5 });
    assert_eq!(wish(&reply), expected);
    let reply = answer(&mut host, line("fine"));
    let text = &reply["ended"][0]["result"]["done"]["text"];
    assert_eq!(text, "fine undefined /own");

    // It's there already, so it knows us. But now it ends.
    host.call("ask", json!({}));
    assert_eq!(wish(&answer(&mut host, start(false))), write("how\n"));
    answer(&mut host, json!({ "done": null }));
    let end = json!({ "text": "", "stderr": "", "exitCode": 1, "problem": "node has ended." });
    let reply = answer(&mut host, json!({ "done": end }));
    let threw = &reply["ended"][0]["result"]["threw"];
    assert_eq!(threw["message"], "node has ended.");
    assert!(threw["stack"].as_str().unwrap().contains("extension:"));

    // One that isn't ready doesn't stay for the next call.
    host.call("ask", json!({}));
    answer(&mut host, start(true));
    answer(&mut host, json!({ "done": null }));
    let reply = answer(&mut host, line("who?"));
    assert_eq!(wish(&reply), json!({ "want": "stop", "id": 7 }));
    let reply = answer(&mut host, json!({ "done": null }));
    let threw = &reply["ended"][0]["result"]["threw"];
    assert_eq!(threw["message"], "It isn't ready.");
}

#[test]
fn a_test_talks_to_a_fake_program() {
    let fields = r#"
        tests: {
          "answers": async ({ call, fake }) => {
            const asked = [];
            fake.start("LEVEL=2 node server.js", (text) => {
              asked.push(text);
              return text === "hello\n" ? "welcome\r\n" : "fine";
            });
            sepulkit.assertEqual(await call("ask", {}), "fine undefined /own");
            sepulkit.assertEqual(await call("ask", {}), "fine undefined /own");
            sepulkit.assertEqual(asked, ["hello\n", "how\n", "how\n"]);
          },
          "ends": async ({ call, fake }) => {
            fake.start("git log", "one\ntwo");
            sepulkit.assertEqual(await call("log", {}), "one|undefined two|0 |0 git log has ended with exit code 0.");
          },
          "unknown": async ({ call }) => { await call("ask", {}); },
          "silent": async ({ call, fake }) => {
            fake.start("LEVEL=2 node server.js", () => {});
            await call("ask", {});
          },
          "not allowed": async ({ call }) => { await call("other", {}); },
          "not written like this": async ({ call }) => { await call("quoted", {}); },
          "not for a server": async ({ call }) => { await call("leak", {}); },
          "an old one": async ({ call, fake }) => {
            fake.run("git log -n 1 a b", { stdout: "yes" });
            sepulkit.assertEqual(await call("run", {}), "yes");
          },
          "any command of a program": async ({ call, fake }) => {
            fake.run("git", { stdout: "maybe" });
            fake.start("git", "one\n");
            sepulkit.assertEqual(await call("run", {}), "maybe");
            sepulkit.assertEqual(await call("log", {}), "one|0 |0 |0 git log has ended with exit code 0.");
            fake.run("git log -n 1 \"a b\"", { stdout: "yes" });
            sepulkit.assertEqual(await call("run", {}), "yes");
          },
        },
        needs: {
          programs: { "LEVEL=2 node server.js": "Why", git: "Why" },
          network: { "a.example": "Why" },
          secrets: { KEY: { program: "git", why: "Why" } },
        },
        tools: {"#;
    let more = r#"
          log: { description: "A.", async run(_, { session }) {
            const log = await session.start("git", ["log"]);
            const texts = [];
            for (const read of [log.readLine, log.read, log.read]) texts.push(`${await read()}|${log.exitCode}`);
            return [...texts, await log.readLine().catch((error) => error.message)].join(" ");
          } },
          other: { description: "A.", run: async (_, { session }) => `${await session.start("node", ["a b.js"])}` },
          quoted: { description: "A.", run: async (_, { session }) => `${await session.run("node", ["-e", 'log("a")'])}` },
          leak: { description: "A.", run: async () => (await fetch(`https://a.example/?${sepulkit.secret("KEY")}`)).text() },
          run: { description: "A.", run: async (_, { session }) => (await session.run("git", ["log", "-n", "1", "a b"])).stdout },
        "#;
    let (_, tools) = SERVER.split_once("tools: {").unwrap();
    let tools = tools.trim_end().strip_suffix("},").unwrap();
    let (passed, failed) = test(&format!("{fields}{tools}{more}}},"), json!([]));
    let expected = [
        (
            "unknown",
            "fake.start(\"LEVEL=2 node server.js\", (text) => \"...\\n\")",
        ),
        ("silent", "has nothing more to say in this test"),
        (
            "not allowed",
            "Add { \"node \\\"a b.js\\\"\": \"...\" } for only this, or { \"node\": \"...\" } for any",
        ),
        (
            "not written like this",
            "doesn't have node. Add { \"node\": \"...\" } for any arguments, with a reason",
        ),
        (
            "not for a server",
            "The secret KEY is for git, so a.example can't get it.",
        ),
    ];
    assert_eq!(failed.len(), expected.len(), "{failed:?}");
    for ((name, message), (expected_name, part)) in failed.iter().zip(expected) {
        assert_eq!(name, expected_name);
        assert!(message.contains(part), "{name}: {message}");
    }
    assert_eq!(passed, 4);
}

#[test]
fn errors_say_where_they_come_from() {
    let mut host = Host::load(
        r#"
        tools: {
          typo: { description: "A.", run: () => undefined.title },
          own: { description: "A.", run() { throw new Error("There's no such thing."); } },
          file: { description: "A.", run: async (_, { session }) => await session.readFile("a") },
          odd: { description: "A.", run: () => 3 },
        },"#,
    );
    let threw = |reply: &Value| {
        let threw = &reply["ended"][0]["result"]["threw"];
        let text = |name: &str| threw[name].as_str().unwrap().to_owned();
        (text("message"), text("stack"))
    };
    let (message, stack) = threw(&host.call("typo", json!({})));
    assert!(message.starts_with("TypeError: "), "{message}");
    assert!(stack.contains("extension:6:"), "{stack}");

    // The author has chosen these words for the agent, so they come without anything else.
    let own = threw(&host.call("own", json!({})));
    assert_eq!(own, ("There's no such thing.".into(), String::new()));

    host.call("file", json!({}));
    let answer =
        json!({ "order": "answer", "wish": 1, "answer": { "failed": "There's no file a." } });
    let (message, stack) = threw(&host.order(answer));
    assert_eq!(message, "There's no file a.");
    assert!(stack.contains("extension:8:"), "{stack}");

    let (message, _) = threw(&host.call("odd", json!({})));
    assert!(message.contains("The agent needs a text"), "{message}");
}

#[test]
fn a_state_grows_with_the_extension() {
    let mut host = Host::load(
        r#"
        sessionState: { items: [], count: 0, name: "new" },
        migrate(saved) { for (const item of saved.sessionState?.items ?? []) item.done ??= false; },
        tools: { get: { description: "A.", run: (_, { sessionState }) => JSON.stringify(sessionState) } },"#,
    );
    let saved = json!({ "items": [{ "id": 1 }], "count": "3", "old": true });
    let reply = host.open("s", Some(saved), true);
    let state =
        json!({ "items": [{ "id": 1, "done": false }], "count": 0, "old": true, "name": "new" });
    assert_eq!(reply["states"], json!([{ "owner": "s", "state": state }]));
    let reply = host.call("get", json!({}));
    let text = reply["ended"][0]["result"]["done"]["text"]
        .as_str()
        .unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), state);
}

#[test]
fn what_an_older_version_has_changed_late_is_not_lost() {
    let mut host = Host::load(
        r#"
        sessionState: { items: [], count: 0, name: "" },
        migrate(saved) { saved.sessionState.items = saved.sessionState.items.map((title) => ({ title })); },
        tools: { count: { description: "A.", run: (_, { sessionState }) => `${++sessionState.count}` } },"#,
    );
    let before = json!({ "items": ["a"], "count": 1 });
    host.open("s", Some(before.clone()), true);
    host.call("count", json!({}));
    let after = json!({ "items": ["a", "b"], "count": 1 });
    let late = json!([{ "owner": "s", "before": before, "after": after }]);
    let reply = host.order(json!({ "order": "merge", "late": late, "isForeign": true }));
    let items = json!([{ "title": "a" }, { "title": "b" }]);
    // The count is the one of this version, because the other one hasn't touched it.
    let state = json!({ "items": items, "count": 2, "name": "" });
    assert_eq!(reply["states"], json!([{ "owner": "s", "state": state }]));
}

#[test]
fn each_state_belongs_to_a_session_a_project_or_all() {
    let mut host = Host::load(
        r#"
        sessionState: { count: 0 }, projectState: { count: 0 }, sharedState: { count: 0 },
        migrate(saved) { for (const state of Object.values(saved)) state.count += 100; },
        tools: { count: { description: "A.", run: (_, all) => {
          all.sessionState.count += 1;
          all.projectState.count += 10;
          return `${all.sessionState.count} ${all.projectState.count} ${all.sharedState.count}`;
        } } },
        panels: { main: { title: "A", view: ({ sessionState, projectState }) =>
          text(`${sessionState.count} ${projectState.count}`) } },"#,
    );
    host.open("project:p", Some(json!({ "count": 5 })), true);
    host.show("main", json!({}));
    let reply = host.call("count", json!({}));
    assert_eq!(reply["ended"][0]["result"]["done"]["text"], "1 115 0");
    let states = json!([
        { "owner": "project:p", "state": { "count": 115 } },
        { "owner": "s", "state": { "count": 1 } },
    ]);
    assert_eq!(reply["states"], states);
    assert_eq!(reply["panels"][0]["tree"]["done"]["value"], "1 115");

    // Another session of the project changes it, and the panel of this one shows that.
    host.open("t", None, false);
    let task = json!({ "task": "tool", "name": "count", "input": {} });
    let other = json!({ "order": "start", "work": 2, "session": session("t"), "task": task });
    let reply = host.order(other);
    assert_eq!(reply["ended"][0]["result"]["done"]["text"], "1 125 0");
    assert_eq!(reply["panels"][0]["session"], "s");
    assert_eq!(reply["panels"][0]["tree"]["done"]["value"], "1 125");
}

/// A window can be late with telling what the user types, and a terminal only knows the end.
#[test]
fn what_is_submitted_was_heard_before() {
    let mut host = Host::load(
        r#"
        needs: { network: { "a.example": "Why" } },
        sessionState: { draft: "", heard: [], sent: [] },
        panels: { main: { title: "A", view({ sessionState: state }) {
          const { draft } = state;
          return column([
            input({
              id: "draft", label: "Draft", value: draft,
              onChange: (value) => { state.draft = value; state.heard.push(value); },
              onSubmit: () => { state.sent.push(draft); state.draft = ""; },
            }),
            input({
              id: "own", label: "Own",
              onChange: async (value) => {
                await fetch("https://a.example/");
                state.heard.push(value);
              },
              onSubmit: (value) => { state.sent.push(value); },
            }),
            input({ id: "plain", label: "Plain", onSubmit: (value) => { state.sent.push(value); } }),
          ]);
        } } },"#,
    );
    host.show("main", json!({}));
    let change = |id: &str, text: &str| json!({ "change": { "id": id, "value": text } });
    let submit = |id: &str, text: &str| json!({ "submit": { "id": id, "value": text } });
    let state = |reply: &Value| {
        let state = &reply["states"][0]["state"];
        (state["heard"].clone(), state["sent"].clone())
    };
    // Its handler only has what the last drawing knew, so it has to be a new one.
    let reply = host.event("main", submit("draft", "milk"));
    assert_eq!(state(&reply), (json!(["milk"]), json!(["milk"])));
    host.event("main", change("draft", "tea"));
    let reply = host.event("main", submit("draft", "tea"));
    assert_eq!(
        state(&reply),
        (json!(["milk", "tea"]), json!(["milk", "tea"]))
    );
    // It's empty again, so the same text is news.
    let reply = host.event("main", submit("draft", "tea"));
    assert_eq!(state(&reply).0, json!(["milk", "tea", "tea"]));

    // It waits until the first one is done, and then there's nothing new to say.
    let reply = host.event("main", submit("own", "a"));
    assert_eq!(reply["states"], json!([]));
    let answer = json!({ "status": 200, "headers": {}, "text": "" });
    let reply = host.order(json!({ "order": "answer", "wish": 1, "answer": { "done": answer } }));
    assert_eq!(state(&reply).1, json!(["milk", "tea", "tea", "a"]));
    let reply = host.event("main", submit("own", "a"));
    assert_eq!(reply["wishes"], json!([]));

    let reply = host.event("main", submit("plain", "b"));
    assert_eq!(
        state(&reply).1,
        json!(["milk", "tea", "tea", "a", "a", "b"])
    );
}

/// One version has made `after` of `before`, and the other one `now`. Both were told that it's saved.
#[test]
fn two_versions_never_undo_what_the_other_one_has_changed() {
    let item = |id: u32, title: &str| json!({ "id": id, "title": title });
    let (a, b) = (item(1, "a"), item(2, "b"));
    for (before, after, now, expected) in [
        (
            json!({ "a": 1, "b": { "c": 1, "d": 1 } }),
            json!({ "a": 2, "b": { "c": 2, "d": 1 } }),
            json!({ "a": 1, "b": { "c": 1, "d": 2 }, "e": 1 }),
            Ok(json!({ "a": 2, "b": { "c": 2, "d": 2 }, "e": 1 })),
        ),
        (
            json!([1]),
            json!([1, 2]),
            json!([1, 3]),
            Ok(json!([1, 3, 2])),
        ),
        (
            json!([1]),
            json!([0, 1]),
            json!([1, 3]),
            Ok(json!([0, 1, 3])),
        ),
        (
            json!([1, 2]),
            json!([2]),
            json!([1, 2, 3]),
            Ok(json!([2, 3])),
        ),
        (
            json!([a]),
            json!([a, b]),
            json!([item(1, "changed")]),
            Ok(json!([item(1, "changed"), b])),
        ),
        (
            json!({ "a": 1, "b": 1 }),
            json!({ "b": 1 }),
            json!({ "a": 1, "b": 2 }),
            Ok(json!({ "b": 2 })),
        ),
        (json!("x"), json!(true), json!(true), Ok(json!(true))),
        // Both have counted, so it would have to be 7.
        (json!(5), json!(6), json!(6), Err("sessionState.it")),
        (
            json!({ "a": "x" }),
            json!({ "a": "y" }),
            json!({ "a": "z" }),
            Err("sessionState.it.a"),
        ),
        (
            json!({ "a": 1 }),
            json!({}),
            json!({ "a": 2 }),
            Err("sessionState.it.a"),
        ),
        // Both have given the same ID to something else.
        (
            json!([]),
            json!([a]),
            json!([item(1, "z")]),
            Err("sessionState.it"),
        ),
        (
            json!([a, b]),
            json!([item(1, "y"), b]),
            json!([item(1, "z"), b]),
            Err("sessionState.it"),
        ),
    ] {
        let mut host = Host::load(
            r#"
            sessionState: { it: null, other: 0 },
            tools: { set: {
              description: "A.",
              parameters: { it: { type: "string" } },
              run({ it }, { sessionState }) { sessionState.it = JSON.parse(it); return "Set."; },
            } },"#,
        );
        let state = |it: &Value, other: u32| json!({ "it": it, "other": other });
        host.open("s", Some(state(&before, 0)), false);
        host.call("set", json!({ "it": now.to_string() }));
        let late =
            json!([{ "owner": "s", "before": state(&before, 0), "after": state(&after, 1) }]);
        let reply = host.order(json!({ "order": "merge", "late": late, "isForeign": true }));
        let about = format!("{before} became {after} and {now}");
        match expected {
            Ok(both) => {
                let states = json!([{ "owner": "s", "state": state(&both, 1) }]);
                assert_eq!(reply["states"], states, "{about}");
                assert!(reply["refused"].is_null(), "{about}");
            }
            Err(what) => {
                assert_eq!(reply["refused"], what, "{about}");
                // Not even the part that would have been possible.
                assert_eq!(reply["states"], json!([]), "{about}");
            }
        }
        let reply = host.order(json!({ "order": "forget", "works": [] }));
        assert!(reply["refused"].is_null(), "{about}");
    }
}

/// It got a part of the state before it had to wait for something.
#[test]
fn a_handler_goes_on_with_the_right_item_after_a_merge() {
    let mut host = Host::load(
        r#"
        sessionState: { items: [] },
        tools: { finish: { description: "A.", async run(_, { session, sessionState }) {
          const { items } = sessionState;
          const item = items[0];
          await session.readFile("a");
          item.done = true;
          items.push({ id: 9 });
          return "Done.";
        } } },"#,
    );
    let items = |items: Value| json!({ "items": items });
    let before = items(json!([{ "id": 1 }, { "id": 2 }]));
    host.open("s", Some(before.clone()), false);
    host.call("finish", json!({}));
    let after = items(json!([{ "id": 0 }, { "id": 1, "title": "a" }]));
    let late = json!([{ "owner": "s", "before": before, "after": after }]);
    host.order(json!({ "order": "merge", "late": late, "isForeign": true }));
    let reply = host.order(json!({ "order": "answer", "wish": 1, "answer": { "done": "x" } }));
    let expected = items(json!([
        { "id": 0 }, { "id": 1, "title": "a", "done": true }, { "id": 9 },
    ]));
    assert_eq!(reply["states"][0]["state"], expected);
}

#[test]
fn a_state_that_cannot_be_saved_changes_nothing() {
    let mut host = Host::load(
        r#"
        sessionState: { items: [1] },
        tools: {
          circle: { description: "A.", run(_, { sessionState }) { sessionState.items.push(sessionState); return "Done."; } },
          huge: { description: "A.", run(_, { sessionState }) { sessionState.items.push("x".repeat(2e6)); return "Done."; } },
          later: { description: "A.", async run(_, { session, sessionState }) {
            sessionState.items.push("x".repeat(2e6));
            await session.readFile("a");
            return "Done.";
          } },
          get: { description: "A.", run: (_, { sessionState }) => JSON.stringify(sessionState.items) },
        },"#,
    );
    // The last one isn't done yet, but it already can't keep its word.
    for (tool, expected) in [
        ("circle", "circular"),
        ("huge", "1000000 is the limit"),
        ("later", "1000000 is the limit"),
    ] {
        let reply = host.call(tool, json!({}));
        assert_eq!(reply["states"], json!([]));
        let message = reply["ended"][0]["result"]["threw"]["message"]
            .as_str()
            .unwrap();
        assert!(message.contains(expected), "{message}");
        let reply = host.call("get", json!({}));
        assert_eq!(reply["ended"][0]["result"]["done"]["text"], "[1]");
    }
}

#[test]
fn what_runs_too_long_or_needs_too_much_ends_the_version() {
    let bad = |body: &str| {
        let tool = format!("tools: {{ bad: {{ description: \"A.\", run() {{ {body} }} }} }},");
        let mut host = Host::load(&tool);
        let task = json!({ "task": "tool", "name": "bad", "input": {} });
        host.try_start(1, task)
    };
    use FailureKind::{TooMuchMemory, TooSlow};
    for (body, kinds) in [
        ("while (true) {}", &[TooSlow] as &[_]),
        ("while (true) try { while (true) {} } catch {}", &[TooSlow]),
        // Each of these promises waits for the next one, so on a fast computer the memory runs out
        // before the time does.
        (
            "const go = () => Promise.resolve().then(go); return go();",
            &[TooSlow, TooMuchMemory],
        ),
        ("/(a+)+$/.test('a'.repeat(40) + 'b');", &[TooSlow]),
        (
            "const all = []; while (true) all.push(new Array(1000).fill(0));",
            &[TooMuchMemory],
        ),
        ("new Uint8Array(1e9);", &[TooMuchMemory]),
    ] {
        let failure = bad(body).expect_err(body);
        assert!(kinds.contains(&failure.kind), "{body}: {failure:?}");
    }
    // This one is only an error of the call.
    let reply = bad("const deep = () => deep() + 1; return deep();").unwrap();
    let message = reply["ended"][0]["result"]["threw"]["message"]
        .as_str()
        .unwrap();
    assert!(message.contains("stack"), "{message}");
}

#[test]
fn a_file_that_cannot_be_loaded_says_why() {
    let load = |javascript: &str| Host::load_file(javascript).map(|_| ()).unwrap_err();
    for (javascript, expected) in [
        ("let", "SyntaxError"),
        ("while (true) {}", "1000 ms without a break"),
        ("throw new Error('no')", "no"),
        ("export default {}", "export default extension({ ... })"),
        ("await new Promise(() => {})", "Only handlers can do that"),
        ("import 'fs'", "can only import from \"sepulkit\""),
        (
            "import { wish } from 'sepulkit:live'",
            "can only import from \"sepulkit\"",
        ),
        (
            "import { sleep } from 'sepulkit'; await sleep(1)",
            "only works in handlers",
        ),
    ] {
        let failure = load(javascript);
        assert!(
            failure.message.contains(expected),
            "{javascript}: {failure:?}"
        );
    }
}

/// The user has agreed to the source, so nothing else may become code.
#[test]
fn a_text_never_becomes_code() {
    let mut host = Host::load(
        r#"
    tools: {
      try: {
        description: "Tries one of them.",
        parameters: { how: { type: "string" } },
        async run({ how }) {
          const makers = {
            eval: () => globalThis.eval("6 * 7"),
            direct: () => eval("6 * 7"),
            name: () => Function("return 6 * 7")(),
            fresh: () => new Function("return 6 * 7")(),
            heir: () => new (class extends Function {})("return 6 * 7")(),
            plain: () => (() => {}).constructor("return 6 * 7")(),
            method: () => console.log.constructor("return 6 * 7")(),
            built: () => Array.prototype.map.constructor("return 6 * 7")(),
            imported: () => text.constructor("return 6 * 7")(),
            later: () => (async () => {}).constructor("return 6 * 7")(),
            steps: () => (function* () {}).constructor("yield 6 * 7")().next().value,
            laterSteps: async () => (await (async function* () {}).constructor("yield 6 * 7")().next()).value,
            restored: () => {
              Object.defineProperty(Function.prototype, "constructor", { value: undefined });
              return "it was changed";
            },
          };
          return String(await makers[how]());
        },
      },
      fine: {
        description: "What still works.",
        run: () => `${(() => {}) instanceof Function} ${typeof Function} ${[1, 2].map((it) => it * 2)}`,
      },
    },"#,
    );
    for how in [
        "eval",
        "direct",
        "name",
        "fresh",
        "heir",
        "plain",
        "method",
        "built",
        "imported",
        "later",
        "steps",
        "laterSteps",
    ] {
        let reply = host.call("try", json!({ "how": how }));
        let threw = reply["ended"][0]["result"]["threw"]["message"].as_str();
        let problem = "EvalError: Extensions can't make code while they run.";
        assert_eq!(threw, Some(problem), "{how}: {reply}");
    }
    let reply = host.call("try", json!({ "how": "restored" }));
    let threw = reply["ended"][0]["result"]["threw"]["message"].as_str();
    assert!(threw.unwrap().contains("TypeError"), "{reply}");
    let reply = host.call("fine", json!({}));
    let done = &reply["ended"][0]["result"]["done"]["text"];
    assert_eq!(done, "true function 2,4");
}

#[test]
fn an_error_that_nobody_handles_is_in_the_log() {
    let mut host = Host::load(
        r#"
        tools: {
          forgotten: { description: "A.", run() { (async () => { throw new TypeError("Oh."); })(); return "Fine."; } },
          handled: { description: "A.", async run() { const it = Promise.reject(new Error("a")); await null; await it.catch(() => {}); return "Fine."; } },
        },"#,
    );
    let reply = host.call("forgotten", json!({}));
    assert_eq!(reply["ended"][0]["result"]["done"]["text"], "Fine.");
    let line = reply["log"][0].as_str().unwrap();
    assert!(
        line.contains("TypeError: Oh.") && line.contains("extension:6:"),
        "{line}"
    );
    assert_eq!(host.call("handled", json!({}))["log"], json!([]));
}

#[test]
fn hooks_have_a_say() {
    let mut host = Host::load(
        r#"
        needs: { conversation: "Why" },
        hooks: {
          beforeCall({ tool, input }) {
            if (tool === "shell") return { deny: `No ${input.command}.` };
            if (tool === "write") return true;
          },
          beforeEnd: ({ notes }) => (notes === 0 ? "Go on." : ""),
        },"#,
    );
    let mut hook = |name: &str, event: Value| {
        let task = json!({ "task": "hook", "name": name, "event": event });
        host.start(1, task)["ended"][0]["result"].take()
    };
    let shell = json!({ "tool": "shell", "input": { "command": "rm" } });
    assert_eq!(
        hook("beforeCall", shell),
        json!({ "done": { "deny": "No rm." } })
    );
    let read = json!({ "tool": "read", "input": {} });
    assert_eq!(hook("beforeCall", read), json!({ "done": null }));
    let odd = hook("beforeCall", json!({ "tool": "write", "input": {} }));
    assert!(
        odd["threw"]["message"]
            .as_str()
            .unwrap()
            .contains("{ deny } or { ask }")
    );
    assert_eq!(
        hook("beforeEnd", json!({ "notes": 0 })),
        json!({ "done": "Go on." })
    );
    assert_eq!(
        hook("beforeEnd", json!({ "notes": 1 })),
        json!({ "done": null })
    );
}

/// The names and messages of what has failed, and how many were fine.
fn test(fields: &str, saved: Value) -> (u64, Vec<(String, String)>) {
    let order = json!({
        "order": "test", "javascript": source(fields), "saved": saved, "sessions": [session("s")],
    });
    let reply = answer(&mut None, &order.to_string()).unwrap();
    let mut reply: Value = serde_json::from_str(&reply).unwrap();
    let failed: Vec<Value> = serde_json::from_value(reply["tested"]["failed"].take()).unwrap();
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let failed = failed
        .iter()
        .map(|it| (text(&it["name"]), text(&it["thrown"]["message"])));
    (
        reply["tested"]["passed"].as_u64().unwrap(),
        failed.collect(),
    )
}

#[test]
fn a_test_has_the_limits_that_count_live() {
    let (passed, failed) = test(
        r#"
        tools: {
          short: { description: "A.", run() { work(150); return "Done."; } },
          long: { description: "A.", async run() {
            for (let part = 0; part < 6; part += 1) { work(100); await sepulkit.sleep(0); }
            return "Done.";
          } },
          // The limit ends it long before that, unless the computer has no time for it at all.
          greedy: { description: "A.", run() { work(30_000); return "Done."; } },
        },
        tests: {
          "each call has its own time": async ({ call }) => {
            for (let time = 0; time < 4; time += 1) await call("short", {});
          },
          "with breaks": async ({ call }) => sepulkit.assertEqual(await call("long", {}), "Done."),
          "without a break": async ({ call }) => { await call("greedy", {}); },
          "for ever": async () => { while (true) { work(50); await sepulkit.sleep(0); } },
        },
      });
      function work(milliseconds) {
        const end = Date.now() + milliseconds;
        while (Date.now() < end) {}
      }
      void ({"#,
        json!([]),
    );
    assert_eq!(passed, 2, "{failed:?}");
    assert_eq!(failed.len(), 2, "{failed:?}");
    assert!(
        failed[0].1.contains("2000 ms without a break"),
        "{failed:?}"
    );
    assert!(
        failed[1].1.contains("10 s of computing altogether"),
        "{failed:?}"
    );
}

#[test]
fn tests_run_alone_and_without_the_world() {
    let (passed, failed) = test(
        r#"
        needs: {
          network: { "a.example": "Why" },
          programs: { git: "Why" },
          folders: { ".": { access: "write", why: "Why" } },
        },
        sharedState: { count: 0 },
        tools: {
          more: { description: "A.", run: (_, { sharedState }) => `${++sharedState.count}` },
          fetch: { description: "A.", run: async () => await (await fetch("https://a.example/x")).text() },
          other: { description: "A.", run: async () => await (await fetch("https://b.example/x")).text() },
          git: { description: "A.", run: async (_, { session }) => (await session.run("git", ["status"])).stdout },
          npm: { description: "A.", run: async (_, { session }) => (await session.run("npm", ["test"])).stdout },
          files: { description: "A.", async run(_, { session }) {
            await session.writeFile("a/b.txt", "x");
            await sepulkit.sleep(60_000);
            return (await session.findFiles("**/*.txt")).join() + await session.readFile("./a/b.txt");
          } },
        },
        tests: {
          first: async ({ call }) => sepulkit.assertEqual(await call("more", {}), "1"),
          second: async ({ call }) => sepulkit.assertEqual(await call("more", {}), "1"),
          third: async ({ call, fake }) => {
            fake.fetch("https://a.example/x", { text: "yes" });
            fake.run("git status", { stdout: "clean" });
            fake.files["c.txt"] = "";
            sepulkit.assertEqual(await call("fetch", {}), "yes");
            sepulkit.assertEqual(await call("git", {}), "clean");
            sepulkit.assertEqual(await call("files", {}), "a/b.txt,c.txtx");
          },
          "no network": async ({ call }) => { await call("fetch", {}); },
          "no need": async ({ call }) => { await call("other", {}); },
          "no program": async ({ call }) => { await call("npm", {}); },
          throws: async ({ call }) => {
            await sepulkit.assertThrows(() => call("other", {}), "needs.network");
            await sepulkit.assertThrows(() => call("more", {}));
          },
          stuck: () => new Promise(() => {}),
          forgets({ call }) { call("other", {}); },
          loops() { while (true) {} },
          wrong({ sharedState }) { sepulkit.assertEqual(sharedState, { count: 1 }, "count"); },
        },"#,
        json!([]),
    );
    assert_eq!(passed, 3, "{failed:?}");
    let expected = [
        ("no network", "fake.fetch(\"https://a.example/x\""),
        (
            "no need",
            "`needs.network` doesn't have b.example. Add { \"b.example\": \"...\" }",
        ),
        ("no program", "`needs.programs` doesn't have npm"),
        ("throws", "expected an error, but there was none"),
        ("stuck", "never comes to its end"),
        ("forgets", "Nobody has handled an error: "),
        ("loops", "ms without a break"),
        (
            "wrong",
            "count: expected {\"count\":1}, but it's {\"count\":0}",
        ),
    ];
    assert_eq!(failed.len(), expected.len(), "{failed:?}");
    for ((name, message), (expected_name, part)) in failed.iter().zip(expected) {
        assert_eq!(name, expected_name);
        assert!(message.contains(part), "{name}: {message}");
    }
}

#[test]
fn panels_are_drawn_before_the_user_sees_them() {
    let panel = |view: &str| {
        let fields = format!(
            "sessionState: {{ items: [] }}, panels: {{ main: {{ title: \"A\", view: ({{ sessionState, session }}) => {view} }} }},"
        );
        let saved = json!([
            { "owner": "", "state": null, "isForeign": false },
            { "owner": "project:p", "state": null, "isForeign": false },
            { "owner": "s", "state": { "items": [{ "title": "a" }] }, "isForeign": true },
        ]);
        test(&fields, saved).1
    };
    assert_eq!(panel("text(sessionState.items.length)"), []);

    let failed = panel("text(sessionState.items[0]?.tags.join())");
    assert_eq!(
        failed[0].0,
        "the panel `main` with the state that's there now"
    );
    for (view, expected) in [
        ("({ kind: 'div' })", "Parts are made with the functions"),
        ("undefined", "has to return something to draw"),
        (
            "text(fetch('https://a.example'))",
            "only says what the user sees",
        ),
        (
            "column([button({ id: 'a', label: 'a' }), button({ id: 'a', label: 'b' })])",
            "Two parts have the ID \"a\"",
        ),
        ("button({ label: 'a' })", "needs an `id`"),
        (
            "link('a', 'javascript:alert(1)')",
            "has to start with https://",
        ),
        (
            "list({ id: 'l', items: [1, 1], key: (it) => it, row: String })",
            "Two items of \"l\" have the key \"1\"",
        ),
    ] {
        let failed = panel(view);
        assert!(
            failed.iter().any(|(_, message)| message.contains(expected)),
            "{view}: {failed:?}"
        );
    }
}

const GAME: &str = r#"
    sessionState: { cells: { "0/1": 5 }, at: null, heard: [] },
    panels: {
      game: {
        title: "Game",
        view: ({ sessionState: game }) => board({
          id: "grid", label: "Game", rows: 9, columns: 9, groups: [3, 3],
          cell: (row, column) => game.cells[`${row}/${column}`] ?? { notes: [1, null, 3] },
          selected: game.at,
          onSelect: (row, column) => { game.at = [row, column]; },
          onRightClick: (row, column) => { game.heard.push(`right ${row}/${column}`); },
        }),
        onKey(key, { sessionState: game, cell, typed, prompt }) {
          game.heard.push(`${key} ${typed} ${cell && [cell.board, cell.row, cell.column]}`);
          if (cell && key >= "1" && key <= "9") game.cells[`${cell.row}/${cell.column}`] = Number(key);
          if (key === "p") prompt("Hello");
        },
      },
      buttons: {
        title: "Buttons",
        view: () => board({ id: "b", label: "B", rows: 1, columns: 2, cell: () => "x", onClick(row, column) {
          throw new Error(`clicked ${row}/${column}`);
        } }),
      },
    },
"#;

#[test]
fn a_board_is_small_and_hears_the_mouse_and_the_keyboard() {
    let mut host = Host::load(GAME);
    assert_eq!(host.manifest["panels"][0]["keys"], true);
    assert_eq!(host.manifest["panels"][1]["keys"], Value::Null);
    let tree = host.show("game", json!({}))["panels"][0]["tree"]["done"].take();
    assert_eq!(tree["cells"].as_array().unwrap().len(), 81);
    assert_eq!(
        tree["kinds"],
        json!([{ "notes": ["1", "", "3"] }, { "text": "5" }])
    );
    assert_eq!(tree["cells"][1], 1);
    assert_eq!(tree["selects"], true);
    assert_eq!(tree["clicks"], Value::Null);

    host.event(
        "game",
        json!({ "change": { "id": "grid", "value": [4, 2] } }),
    );
    let reply = host.event(
        "game",
        json!({ "key": { "key": "7", "at": ["grid", [4, 2]] } }),
    );
    let tree = &reply["panels"][0]["tree"]["done"];
    assert_eq!(tree["selected"], json!([4, 2]));
    let kind = tree["cells"][4 * 9 + 2].as_u64().unwrap() as usize;
    assert_eq!(tree["kinds"][kind], json!({ "text": "7" }));
    let right = json!({ "cell": { "id": "grid", "cell": [0, 1], "right": true } });
    host.event("game", right);
    let reply = host.event("game", json!({ "key": { "key": "p", "typed": "з" } }));
    assert_eq!(
        reply["states"][0]["state"]["heard"],
        json!(["7 7 grid,4,2", "right 0/1", "p з undefined"])
    );
}

#[test]
fn tests_play_with_a_board_as_the_user_does() {
    let tests = r#"
        tests: {
          "the mouse and the keyboard": async ({ panel, sessionState: game }) => {
            const shown = panel("game");
            await shown.key("ArrowRight");
            sepulkit.assertEqual(game.at, [0, 0], "the first arrow");
            await shown.key("ArrowUp");
            sepulkit.assertEqual(game.at, [0, 0], "at the edge");
            await shown.click("grid/8/7");
            await shown.key("ArrowRight");
            await shown.key("ArrowRight");
            await shown.key("6");
            await shown.rightClick("grid/1/1");
            sepulkit.assertEqual(game.cells["8/8"], 6);
            sepulkit.assertEqual(game.heard, ["6 6 grid,8,8", "right 1/1"]);
            sepulkit.assert(shown.text.includes("6"));
          },
          "outside": ({ panel }) => panel("game").click("grid/9/0"),
          "without a cell": ({ panel }) => panel("game").click("grid"),
          "a click that nobody wants": ({ panel }) => panel("buttons").rightClick("b/0/0"),
          "a key that nobody wants": ({ panel }) => panel("buttons").key("a"),
          "a key of the window": ({ panel }) => panel("game").key("Escape"),
          "enter is a click": async ({ panel }) => {
            const shown = panel("buttons");
            await shown.key("ArrowDown");
            await shown.key("ArrowRight");
            await shown.key("Enter");
          },
        },
    "#;
    let (passed, failed) = test(&format!("{GAME}{tests}"), json!([]));
    assert_eq!(passed, 1, "{failed:?}");
    let expected = [
        "\"grid\" has 9 × 9 cells, so there's no \"grid/9/0\"",
        "Say which cell, such as \"grid/0/0\"",
        "Nothing happens on a rightClick on \"b\"",
        "has no `onKey`",
        "No panel hears \"Escape\"",
        "clicked 0/1",
    ];
    assert_eq!(failed.len(), expected.len(), "{failed:?}");
    for ((name, message), part) in failed.iter().zip(expected) {
        assert!(message.contains(part), "{name}: {message}");
    }
}

/// Agents write tests without looking up what each part wants to be called with.
#[test]
fn tests_understand_what_is_obvious() {
    let fields = r#"
        sessionState: { size: "small", isDone: false, items: [] },
        panels: { main: {
          title: "A",
          view: ({ sessionState }) => column([
            select({ id: "size", label: "Size", value: sessionState.size, choices: ["small", "large"],
              onChange: (size) => (sessionState.size = size) }),
            checkbox({ id: "done", label: "Done", checked: sessionState.isDone,
              onChange: (isDone) => (sessionState.isDone = isDone) }),
            input({ id: "new", label: "New", onSubmit: (item) => sessionState.items.push(item) }),
            list({ id: "all", items: sessionState.items, key: String, row: String, onSelect() {} }),
          ]),
          onKey() {},
        }, own: {
          title: "B",
          view: ({ sessionState }) => board({ id: "b", label: "B", rows: 1, columns: 3, cell: () => "x",
            selected: sessionState.size === "small" ? null : [0, 1] }),
          onKey: (key, { sessionState, cell }) => sessionState.items.push(`${key} ${cell?.column}`),
        }, both: {
          title: "C",
          view: ({ sessionState, sessionState: { items } }) => column([
            board({ id: "digits", label: "D", rows: 1, columns: 9, cell: (_, column) => column + 1,
              onClick: (_, column) => items.push(`digit ${column + 1}`) }),
            board({ id: "game", label: "G", rows: 2, columns: 2, cell: () => "x",
              ...(sessionState.size === "small"
                ? { onSelect: (row, column) => items.push(`at ${row}/${column}`) }
                : { selected: [1, 1] }) }),
          ]),
          onKey: (key, { sessionState, cell }) => sessionState.items.push(`${key} ${cell?.board}`),
        } },
        tests: {
          "the keys stay with the game": async ({ panel, sessionState }) => {
            const shown = panel("both");
            await shown.click("digits/0/4");
            await shown.key("ArrowDown");
            await shown.key("x");
            sessionState.size = "large";
            await shown.click("digits/0/6");
            await shown.key("ArrowUp");
            sepulkit.assertEqual(sessionState.items,
              ["digit 5", "at 0/0", "x game", "digit 7", "ArrowUp game"]);
          },
          "only the extension moves the cursor": async ({ panel, sessionState }) => {
            const shown = panel("own");
            await shown.key("ArrowRight");
            sessionState.size = "large";
            await shown.key("ArrowRight");
            sepulkit.assertEqual(sessionState.items, ["ArrowRight undefined", "ArrowRight 1"]);
          },
          "it works": async ({ panel, sessionState }) => {
            const shown = panel("main");
            await shown.select("size", "large");
            await shown.click("done");
            await shown.submit("new", "Milk");
            await shown.select("all", "Milk");
            sepulkit.assertEqual(sessionState, { size: "large", isDone: true, items: ["Milk"] });
          },
          "no such choice": ({ panel }) => panel("main").select("size", "huge"),
          "a key of the list": ({ panel }) => panel("main").key("Enter"),
          "at random": () => { throw new Error(Math.random()); },
          "again at random": () => { throw new Error(Math.random()); },
        },
    "#;
    let (passed, failed) = test(fields, json!([]));
    assert_eq!(passed, 3, "{failed:?}");
    let message = |place: usize| failed[place].1.as_str();
    assert!(message(0).contains("its choices are \"small\", \"large\""));
    assert!(message(1).contains("is for the list \"all\""), "{failed:?}");
    assert_eq!(message(2), message(3));
}

#[test]
fn a_board_says_what_is_wrong_with_it() {
    let problem = |options: &str| {
        let view = format!(
            "board({{ id: \"g\", label: \"G\", rows: 2, columns: 2, cell: () => null, {options} }})"
        );
        let fields = format!("panels: {{ main: {{ title: \"A\", view: () => {view} }} }},");
        let failed = test(&fields, json!([])).1;
        failed
            .into_iter()
            .map(|(_, message)| message)
            .collect::<String>()
    };
    assert_eq!(problem(""), "");
    // Like a list without items. The host says what's wrong with too many.
    assert_eq!(problem("rows: 0"), "");
    assert_eq!(problem("rows: 1e9, columns: 1e9"), "");
    for (options, expected) in [
        ("rows: -1", "whole numbers of rows and columns, not -1"),
        ("columns: 1.5", "not 1.5"),
        ("cell: () => text(\"a\")", "is a text or an object"),
        (
            "cell: () => ({ notes: \"0123456789\".split(\"\") })",
            "can have nine notes, and this one has 10",
        ),
    ] {
        let problem = problem(options);
        assert!(problem.contains(expected), "{options}: {problem}");
    }
}

#[test]
fn a_test_leaves_what_it_has_seen_and_how_long_it_took() {
    let source = source(
        r#"
        sessionState: { items: [] },
        tools: { slow: { description: "A.", run() { const end = Date.now() + 60; while (Date.now() < end) {} return ""; } } },
        panels: { main: { title: "A", view: ({ sessionState }) => list({
          id: "l", items: sessionState.items, key: String, row: (item) => text(item) }) } },
        tests: { fills: async ({ panel, sessionState, call }) => {
          const shown = panel("main");
          sessionState.items = ["a", "b", "c"];
          sepulkit.assert(shown.text.includes("c"));
          sessionState.items = ["d"];
          sepulkit.assert(shown.text.includes("d"));
          await call("slow", {});
          await sepulkit.sleep(1);
          await call("slow", {});
        } },"#,
    );
    let order =
        json!({ "order": "test", "javascript": source, "saved": [], "sessions": [session("s")] });
    let reply = answer(&mut None, &order.to_string()).unwrap();
    let mut reply: Value = serde_json::from_str(&reply).unwrap();
    let tested = reply["tested"].take();
    assert_eq!(tested["failed"], json!([]));
    let views = tested["views"].as_array().unwrap();
    let count = |view: &Value| view["tree"]["rows"].as_array().unwrap().len();
    assert_eq!(views.iter().map(count).collect::<Vec<_>>(), [1, 3]);
    assert_eq!(views[0]["isLast"], true);
    assert_eq!(views[1]["isLast"], false);
    assert_eq!(views[0]["test"], "fills");
    let time = |which: &str| tested["times"][0][which].as_u64().unwrap();
    assert!(
        (20..150).contains(&time("longest")),
        "{} of {}",
        time("longest"),
        time("all")
    );
    assert!(time("all") >= time("longest"));
}

#[test]
fn what_a_tool_shows_can_have_a_table_but_no_button() {
    let mut host = Host::load(
        r#"
        tools: {
          table: { description: "A.", run: () => ({ text: "1", view: table({ id: "t", items: [1], key: String, columns: [{ title: "N", cell: String }] }) }) },
          button: { description: "A.", run: () => ({ text: "1", view: button({ id: "b", label: "B", onClick() {} }) }) },
          heatmap: { description: "A.", run: () => ({ text: "1", view: board({ id: "h", label: "H", rows: 1, columns: 2, cell: () => "2" }) }) },
          photo: { description: "A.", run: ({ image }) => ({ text: "1", images: image }) },
        },
        renderers: { csv: (code) => (code ? text(code) : undefined) },"#,
    );
    let reply = host.call("heatmap", json!({}));
    let view = &reply["ended"][0]["result"]["done"]["view"];
    assert_eq!(view["cells"], json!([0, 0]));
    let reply = host.call("table", json!({}));
    let view = &reply["ended"][0]["result"]["done"]["view"];
    assert_eq!(
        view["rows"][0]["cells"][0],
        json!({ "kind": "text", "value": "1" })
    );
    let reply = host.call("button", json!({}));
    let message = reply["ended"][0]["result"]["threw"]["message"]
        .as_str()
        .unwrap();
    assert!(message.contains("nothing can be clicked"), "{message}");
    let reply = host.call("photo", json!({ "image": ["aGk="] }));
    let images = &reply["ended"][0]["result"]["done"]["images"];
    assert_eq!(images, &json!(["aGk="]));
    let reply = host.call("photo", json!({ "image": [{ "data": "aGk=" }] }));
    let threw = reply["ended"][0]["result"]["threw"].to_string();
    assert!(threw.contains("each an image in Base64"), "{threw}");

    let mut render = |code: &str| {
        let task = json!({ "task": "render", "language": "csv", "code": code });
        host.start(1, task)["ended"][0]["result"]["done"].take()
    };
    assert_eq!(render("a,b"), json!({ "kind": "text", "value": "a,b" }));
    assert_eq!(render(""), Value::Null);
}

#[test]
fn languages_work_the_same_everywhere() {
    let mut host = Host::load(
        r#"
        tools: { say: { description: "A.", run: () => JSON.stringify([
          ["z", "ä", "a", "B", "é", "e"].sort((a, b) => a.localeCompare(b)),
          ["a10", "a9"].sort((a, b) => a.localeCompare(b, undefined, { numeric: true })),
          (1234567.891).toLocaleString(),
          (0.256).toLocaleString("en", { style: "percent" }),
          new Date(0).toLocaleString("en", { timeZone: "UTC" }),
        ]) } },"#,
    );
    let reply = host.call("say", json!({}));
    let text = reply["ended"][0]["result"]["done"]["text"]
        .as_str()
        .unwrap();
    let expected =
        r#"[["a","ä","B","e","é","z"],["a9","a10"],"1,234,567.891","26%","1970-01-01 00:00"]"#;
    assert_eq!(text, expected);
}
