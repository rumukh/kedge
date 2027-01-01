//! Made-up chats for tests, pictures and measurements. They change like real ones, through the
//! actions that Sepulkit's host would send.

#![allow(dead_code)]

use std::time::Duration;

use ahp::reducers::apply_action_to_chat;
use ahp_types::{
    actions::StateAction,
    state::{ChatState, Turn},
};
use jiff::Timestamp;
use sepulkit_link::{
    changes::Summary,
    extension::{ImageExtra, ImageInText, NoteExtra},
    extensions::{Manifest, Question},
};
use serde_json::{Value, json};

pub mod outcome;
pub mod pictures;

pub struct Chat {
    pub state: ChatState,
    /// How many names were given.
    count: usize,
    /// The turn that everything belongs to.
    turn: String,
    /// Turns that the client hasn't loaded, from the oldest to the newest.
    older: Vec<Turn>,
    /// When it has started. Turns come one minute after the other.
    start: Timestamp,
}

impl Default for Chat {
    fn default() -> Self {
        Self::starting("2026-12-28T09:00:00Z".parse().unwrap())
    }
}

impl Chat {
    pub fn starting(start: Timestamp) -> Self {
        let state = json!({
            "resource": "ahp-chat:/1",
            "title": "Chat",
            "status": 1,
            "modifiedAt": "2026-12-28T09:00:00.000Z",
            "turns": [],
        });
        Self {
            state: serde_json::from_value(state).unwrap(),
            count: 0,
            turn: String::new(),
            older: Vec::new(),
            start,
        }
    }

    pub fn act(&mut self, action: Value) {
        let action: StateAction = serde_json::from_value(action).unwrap();
        assert!(!matches!(action, StateAction::Unknown(_)), "{action:?}");
        apply_action_to_chat(&mut self.state, &action);
    }

    fn name(&mut self) -> String {
        self.count += 1;
        format!("id-{}", self.count)
    }

    /// When the turn has started.
    fn now(&self) -> String {
        let turn = self.state.active_turn.as_ref();
        turn.map_or(String::new(), |turn| turn.started_at.clone())
    }

    pub fn turn(&self) -> &str {
        &self.turn
    }

    pub fn is_live(&self) -> bool {
        self.state.active_turn.is_some()
    }

    pub fn prompt(&mut self, text: &str) {
        let message = json!({
            "text": text,
            "origin": { "kind": "user" },
            "model": { "id": "claude-opus-5.6" },
        });
        self.start(message);
    }

    pub fn start(&mut self, message: Value) {
        self.turn = self.name();
        let before = self.state.turns.len() + self.older.len();
        let time = self.start + Duration::from_secs(60 * before as u64);
        self.act(json!({
            "type": "chat/turnStarted",
            "turnId": self.turn,
            "startedAt": time.to_string(),
            "message": message,
        }));
    }

    pub fn part(&mut self, part: Value) {
        self.act(json!({ "type": "chat/responsePart", "turnId": self.turn, "part": part }));
    }

    pub fn say(&mut self, text: &str) -> String {
        let id = self.name();
        self.part(json!({ "kind": "markdown", "id": id, "content": text }));
        id
    }

    /// Writes more of a text.
    pub fn more(&mut self, id: &str, text: &str) {
        self.act(json!({
            "type": "chat/delta",
            "turnId": self.turn,
            "partId": id,
            "content": text,
        }));
    }

    pub fn think(&mut self, text: &str) -> String {
        let id = self.name();
        self.part(json!({
            "kind": "reasoning",
            "id": id,
            "content": text,
            "startedAt": self.start.to_string(),
        }));
        id
    }

    pub fn thought(&mut self, id: &str, text: &str, took: Option<i64>) {
        let mut action = json!({
            "type": "chat/reasoning",
            "turnId": self.turn,
            "partId": id,
            "content": text,
        });
        if let Some(took) = took {
            action["duration"] = took.into();
        }
        self.act(action);
    }

    /// The model starts to write a call.
    pub fn plan(&mut self, tool: &str) -> String {
        let id = self.name();
        self.act(json!({
            "type": "chat/toolCallStart",
            "turnId": self.turn,
            "toolCallId": id,
            "toolName": tool,
            "displayName": tool,
        }));
        id
    }

    pub fn write_arguments(&mut self, id: &str, json: &str) {
        self.act(json!({
            "type": "chat/toolCallDelta",
            "turnId": self.turn,
            "toolCallId": id,
            "content": json,
        }));
    }

    pub fn run(&mut self, id: &str, title: &str, arguments: Value) {
        self.act(json!({
            "type": "chat/toolCallReady",
            "turnId": self.turn,
            "toolCallId": id,
            "invocationMessage": title,
            "toolInput": arguments.to_string(),
            "confirmed": "not-needed",
            "_meta": { "sepulkit": { "startedAt": self.now() } },
        }));
    }

    pub fn ask(&mut self, id: &str, title: &str, arguments: Value, reason: &str) {
        self.act(json!({
            "type": "chat/toolCallReady",
            "turnId": self.turn,
            "toolCallId": id,
            "invocationMessage": title,
            "toolInput": arguments.to_string(),
            "confirmationTitle": reason,
        }));
    }

    /// The agent publishes an extension that wants something new. `others` are reasons that have
    /// nothing to do with that.
    pub fn ask_extension(&mut self, id: &str, question: &Value, others: &str) {
        let name = question["extension"].as_str().unwrap();
        self.act(json!({
            "type": "chat/toolCallReady",
            "turnId": self.turn,
            "toolCallId": id,
            "invocationMessage": format!("Add the extension {name}: a panel for the checks"),
            "toolInput": json!({
                "tool": "sepulkit.publish",
                "arguments": json!({
                    "file": format!("{name}.ts"),
                    "change": "a panel for the checks",
                }).to_string(),
            }).to_string(),
            "confirmationTitle": format!("{others}\n{}", question_text(question)),
            "_meta": { "sepulkit": { "question": question } },
        }));
    }

    pub fn answer(&mut self, id: &str, approved: bool) {
        let mut action = json!({
            "type": "chat/toolCallConfirmed",
            "turnId": self.turn,
            "toolCallId": id,
            "approved": approved,
        });
        match approved {
            true => action["confirmed"] = "user-action".into(),
            false => action["reason"] = "denied".into(),
        }
        self.act(action);
    }

    /// What a running command has printed so far.
    pub fn print(&mut self, id: &str, output: &str) {
        self.act(json!({
            "type": "chat/toolCallContentChanged",
            "turnId": self.turn,
            "toolCallId": id,
            "content": [{ "type": "text", "text": output }],
        }));
    }

    /// The call has come to its end. It has failed if `details` say so.
    pub fn finish(&mut self, id: &str, output: &str, details: Value, took: i64) {
        let has_failed = details.get("exit_code").is_some_and(|code| code != 0)
            && details["exit_code_means"].is_null()
            || details.get("problem").is_some();
        let mut result = json!({
            "success": !has_failed,
            "pastTenseMessage": self.title(id),
            "content": [{ "type": "text", "text": output }],
            "structuredContent": details,
        });
        if has_failed {
            let last = output.trim().lines().last().unwrap_or_default();
            result["error"] = json!({ "message": last });
        }
        self.act(json!({
            "type": "chat/toolCallComplete",
            "turnId": self.turn,
            "toolCallId": id,
            "result": result,
            "_meta": self.meta(id, json!({ "duration": took })),
        }));
    }

    /// The same, but its output has to be loaded from this address.
    pub fn finish_large(&mut self, id: &str, uri: &str, size: i64) {
        self.act(json!({
            "type": "chat/toolCallComplete",
            "turnId": self.turn,
            "toolCallId": id,
            "result": {
                "success": true,
                "pastTenseMessage": self.title(id),
                "content": [{ "type": "resource", "uri": uri, "sizeHint": size }],
            },
            "_meta": self.meta(id, json!({ "duration": 100 })),
        }));
    }

    /// Such as `cancelled` or `unknown`.
    pub fn lose(&mut self, id: &str, end: &str) {
        self.act(json!({
            "type": "chat/toolCallComplete",
            "turnId": self.turn,
            "toolCallId": id,
            "result": {
                "success": false,
                "pastTenseMessage": self.title(id),
                "content": [],
                "error": { "message": "It ended early." },
            },
            "_meta": self.meta(id, json!({ "duration": 3_000, "end": end })),
        }));
    }

    fn call(&self, id: &str) -> Value {
        let state = serde_json::to_value(self.state.active_turn.as_ref().unwrap()).unwrap();
        let parts = state["responseParts"].as_array().unwrap();
        let mut calls = parts.iter().map(|part| &part["toolCall"]);
        calls.find(|call| call["toolCallId"] == id).unwrap().clone()
    }

    fn title(&self, id: &str) -> Value {
        self.call(id)["invocationMessage"].clone()
    }

    /// What the user was asked stays there for the life of the call.
    fn meta(&self, id: &str, mut more: Value) -> Value {
        let question = &self.call(id)["_meta"]["sepulkit"]["question"];
        if !question.is_null() {
            more["question"] = question.clone();
        }
        json!({ "sepulkit": more })
    }

    /// A whole command.
    pub fn command(&mut self, command: &str, output: &str, exit_code: i64, took: i64) -> String {
        let id = self.plan("shell");
        let first = command.lines().next().unwrap_or_default();
        self.run(&id, &format!("Run {first}"), json!({ "command": command }));
        let details = json!({ "exit_code": exit_code, "folder": "/work/app" });
        let output = format!("{output}\nExit code: {exit_code}");
        self.finish(&id, &output, details, took);
        id
    }

    /// A command that goes on after its call has returned.
    pub fn command_in_background(&mut self, command: &str, kind: &str) -> String {
        let id = self.plan("shell");
        let arguments = json!({ "command": command, "background": kind });
        self.run(&id, &format!("Run {command}"), arguments);
        let output = "It goes on in the background.";
        self.finish(&id, output, json!({ "ended": "goes_on" }), 3_000);
        id
    }

    /// A search that finds nothing. It says so with its exit code, and that's no failure.
    pub fn search_in_vain(&mut self, command: &str) -> String {
        let id = self.plan("shell");
        self.run(
            &id,
            &format!("Run {command}"),
            json!({ "command": command }),
        );
        let details = json!({
            "exit_code": 1,
            "exit_code_means": "nothing found",
            "folder": "/work/app",
        });
        self.finish(&id, "Exit code: 1 (nothing found)", details, 40);
        id
    }

    pub fn read(&mut self, path: &str, content: &str) -> String {
        let id = self.plan("read");
        self.run(&id, &format!("Read {path}"), json!({ "path": path }));
        self.finish(
            &id,
            content,
            json!({ "path": format!("/work/app/{path}") }),
            12,
        );
        id
    }

    /// The agent looks at a file that's an image. Its content is at this address.
    pub fn look_at(&mut self, path: &str, uri: &str) -> String {
        let id = self.plan("read");
        self.run(&id, &format!("Read {path}"), json!({ "path": path }));
        self.finish_with_images(&id, "It's a picture.", &[uri]);
        id
    }

    /// The agent makes images, or takes them, with another tool than Sepulkit's.
    pub fn make_images(&mut self, tool: &str, title: &str, uris: &[&str]) -> String {
        let id = self.plan(tool);
        self.run(&id, title, json!({ "prompt": "something" }));
        self.finish_with_images(&id, "Done.", uris);
        id
    }

    /// The agent hears a file. The host has it at this address.
    pub fn hear(&mut self, path: &str, uri: &str) -> String {
        let id = self.plan("read");
        self.run(&id, &format!("Read {path}"), json!({ "path": path }));
        self.finish_with(&id, "It's a recording.", &[uri], "audio/ogg");
        id
    }

    /// The host has found a recording that the text before it names.
    pub fn find_recording(&mut self, address: &str, uri: &str, millis: Option<u64>) {
        let recording = ImageInText {
            content: uri.into(),
            address: address.into(),
            size: None,
            millis,
        };
        let uri = recording.uri();
        self.part(json!({ "kind": "contentRef", "uri": uri, "contentType": "audio/ogg" }));
    }

    /// The same for an image.
    pub fn find_image(&mut self, address: &str, uri: &str, size: Option<(u32, u32)>) {
        let size = size.map(|(width, height)| ImageExtra { width, height });
        let image = ImageInText {
            content: uri.into(),
            address: address.into(),
            size,
            millis: None,
        };
        let part = json!({ "kind": "contentRef", "uri": image.uri(), "contentType": "image/png" });
        self.part(part);
    }

    /// The agent shows images to the user, see [`sepulkit_link::extension::ShownPicture`].
    pub fn publish(&mut self, title: &str, images: &Value) -> String {
        let id = self.plan("publish_chat_update");
        self.run(&id, title, json!({ "message": "something" }));
        self.act(json!({
            "type": "chat/toolCallComplete",
            "turnId": self.turn,
            "toolCallId": id,
            "result": {
                "success": true,
                "pastTenseMessage": title,
                "content": [{ "type": "text", "text": "{}" }],
            },
            "_meta": self.meta(&id, json!({ "duration": 100, "pictures": images })),
        }));
        id
    }

    pub fn finish_with_images(&mut self, id: &str, output: &str, uris: &[&str]) {
        self.finish_with(id, output, uris, "image/png");
    }

    fn finish_with(&mut self, id: &str, output: &str, uris: &[&str], kind: &str) {
        let mut content = vec![json!({ "type": "text", "text": output })];
        content.extend(
            uris.iter()
                .map(|uri| json!({ "type": "resource", "uri": uri, "contentType": kind })),
        );
        self.act(json!({
            "type": "chat/toolCallComplete",
            "turnId": self.turn,
            "toolCallId": id,
            "result": {
                "success": true,
                "pastTenseMessage": self.title(id),
                "content": content,
            },
            "_meta": self.meta(id, json!({ "duration": 100 })),
        }));
    }

    pub fn edit(&mut self, path: &str, diff: &str) -> String {
        let id = self.plan("edit");
        let arguments = json!({ "path": path, "old_text": "a", "new_text": "b" });
        self.run(&id, &format!("Edit {path}"), arguments);
        let details = json!({ "path": format!("/work/app/{path}"), "is_new": false, "diff": diff });
        self.finish(&id, &format!("Edited {path} at line 1."), details, 30);
        id
    }

    /// The same in several files at once. Each has its difference, how many lines are new, and how many are gone.
    pub fn edit_all(&mut self, files: &[(&str, &str, u32, u32)]) -> String {
        let id = self.plan("edit");
        let changes = files
            .iter()
            .map(|(path, ..)| json!({ "path": path, "old_text": "a", "new_text": "b" }));
        let arguments = json!({ "changes": changes.collect::<Vec<_>>() });
        let title = match files.len() - 1 {
            1 => format!("Edit {} and 1 more file", files[0].0),
            others => format!("Edit {} and {others} more files", files[0].0),
        };
        self.run(&id, &title, arguments);
        let files = files.iter().map(|(name, diff, added, removed)| {
            json!({
                "path": format!("/work/app/{name}"), "name": name, "is_new": false, "diff": diff,
                "added": added, "removed": removed,
            })
        });
        let details = json!({ "files": files.collect::<Vec<_>>() });
        self.finish(&id, "Edited them.", details, 40);
        id
    }

    /// A whole call of an extension's tool that has something for the user, which is a tree of
    /// parts.
    pub fn show(&mut self, tool: &str, view: Value) -> String {
        let id = self.use_tool(tool);
        let (extension, name) = tool.split_once('.').unwrap();
        let details = json!({ "extension": extension, "version": 1, "tool": name, "view": view });
        self.finish(&id, "For the agent", details, 200);
        id
    }

    /// The same, but it's so large that it has to be loaded from this address.
    pub fn show_large(&mut self, tool: &str, uri: &str) -> String {
        let id = self.use_tool(tool);
        let details = json!({ "uri": uri, "sizeHint": 90_000, "contentType": "application/json" });
        self.act(json!({
            "type": "chat/toolCallComplete",
            "turnId": self.turn,
            "toolCallId": id,
            "result": {
                "success": true,
                "pastTenseMessage": self.title(&id),
                "content": [{ "type": "text", "text": "For the agent" }],
            },
            "_meta": self.meta(&id, json!({ "duration": 200, "details": details })),
        }));
        id
    }

    fn use_tool(&mut self, tool: &str) -> String {
        let id = self.plan("ext");
        let arguments = json!({ "tool": tool, "arguments": "{\"days\":7}" });
        self.run(&id, &format!("Use {tool} {{\"days\":7}}"), arguments);
        id
    }

    pub fn note(&mut self, text: &str, about: Value) {
        self.part(json!({
            "kind": "systemNotification",
            "content": text,
            "_meta": { "sepulkit": about },
        }));
    }

    /// What has come of everything since the last prompt.
    pub fn outcome(&mut self, summary: &Summary) {
        let text = match summary.note.is_empty() {
            true => summary.title.clone(),
            false => format!("{} · {}", summary.title, summary.note),
        };
        let about = NoteExtra::Changes(summary.clone());
        self.note(&text, serde_json::to_value(about).unwrap());
    }

    pub fn usage(&mut self, nanos: u64) {
        self.act(json!({
            "type": "chat/usage",
            "turnId": self.turn,
            "usage": {
                "inputTokens": 52_000,
                "outputTokens": 1_800,
                "model": "claude-opus-5.6",
                "_meta": { "sepulkit": { "cost": { "nanos": nanos, "unit": "copilot_ai_credit" } } },
            },
        }));
    }

    pub fn activity(&mut self, activity: Option<&str>) {
        let mut action = json!({ "type": "chat/activityChanged" });
        if let Some(activity) = activity {
            action["activity"] = activity.into();
        }
        self.act(action);
    }

    pub fn end(&mut self, took: i64) {
        self.act(json!({ "type": "chat/turnComplete", "turnId": self.turn, "duration": took }));
    }

    pub fn stop(&mut self, took: i64) {
        self.act(json!({ "type": "chat/turnCancelled", "turnId": self.turn, "duration": took }));
    }

    pub fn fail(&mut self, kind: &str, message: &str) {
        self.act(json!({
            "type": "chat/error",
            "turnId": self.turn,
            "duration": 4_000,
            "part": {
                "kind": "error",
                "error": { "errorType": kind, "message": message },
                "resumable": true,
            },
        }));
    }

    pub fn resume(&mut self) {
        self.act(json!({ "type": "chat/turnResume", "turnId": self.turn }));
    }

    /// The reply broke off, and the model starts again. Everything that's still true, which is
    /// everything but the last parts, comes once more.
    pub fn start_again(&mut self, dropped: usize) {
        let turn = serde_json::to_value(self.state.active_turn.as_ref().unwrap()).unwrap();
        self.act(json!({
            "type": "chat/turnStarted",
            "turnId": self.turn,
            "startedAt": turn["startedAt"],
            "message": turn["message"],
        }));
        let parts = turn["responseParts"].as_array().unwrap();
        for part in &parts[..parts.len().saturating_sub(dropped)] {
            // AHP doesn't accept errors here.
            if part["kind"] != "error" {
                self.part(part.clone());
            }
        }
    }

    /// From now on, the client only has the newest turns, as if it had just connected.
    pub fn forget_older(&mut self, kept: usize) {
        let count = self.state.turns.len().saturating_sub(kept);
        self.older.extend(self.state.turns.drain(..count));
        self.state.turns_next_cursor = (!self.older.is_empty()).then(|| self.cursor());
    }

    fn cursor(&self) -> String {
        format!("before {}", self.older.len())
    }

    pub fn load_older(&mut self, count: usize) {
        let at = self.older.len().saturating_sub(count);
        let turns = self.older.split_off(at);
        let mut action = json!({ "type": "chat/turnsLoaded", "turns": turns });
        if !self.older.is_empty() {
            action["turnsNextCursor"] = self.cursor().into();
        }
        self.act(action);
    }
}

/// What an extension wants, as the host says it to clients that know this.
pub fn question() -> Value {
    question_after(None, 1, "3f9c2a41")
}

fn question_after(before: Option<&Manifest>, version: u32, fingerprint: &str) -> Value {
    let manifest = checks();
    let needs = before.map(|before| &before.needs);
    let question = Question::new(needs, &manifest.needs, "");
    json!(Question {
        extension: manifest.name,
        description: manifest.description,
        version,
        fingerprint: fingerprint.into(),
        ..question.unwrap()
    })
}

fn checks() -> Manifest {
    let manifest = json!({
        "name": "checks",
        "description": "Shows the state of the GitHub checks for the current commit.",
        "needs": {
            "network": [{ "name": "api.github.com", "why": "Reads the state of the checks" }],
            "secrets": [{
                "name": "GITHUB_TOKEN",
                "server": "api.github.com",
                "why": "GitHub only shows the checks with it",
            }],
            "programs": [
                { "name": "git", "why": "Finds out which repository and commit you work on" },
            ],
        },
    });
    serde_json::from_value(manifest).unwrap()
}
/// The next version of that extension. It wants nothing new, but it uses a secret.
pub fn next_question() -> Value {
    let diff = r#"@@ -45,7 +45,7 @@
   description: "Shows the state of the GitHub checks for the current commit.",
   needs: {
     programs: { git: "Finds out which repository and commit you work on" },
-    network: { "api.github.com": "Reads the state of the checks" },
+    network: { "api.github.com": "Reads the state of the checks, and starts them again" },
     secrets: {
       GITHUB_TOKEN: { server: "api.github.com", why: "GitHub only shows the checks with it" },
     },
@@ -68,6 +68,17 @@
     },
   },
 
+  commands: {
+    rerun: {
+      title: "Run the failed checks again",
+      async run(_, { session }) {
+        const failed = (await load(session)).filter((check) => check.state === "failure");
+        for (const check of failed) await start(check);
+        return `Started ${failed.length} checks again.`;
+      },
+    },
+  },
+
   panels: {
     main: {
       title: "Checks",
"#;
    let mut question = question_after(Some(&checks()), 2, "b81e07d5");
    question["changes"] = json!([
        "Adds the command `rerun`",
        "Adds 12 lines to its code and removes 1",
    ]);
    question["diff"] = diff.into();
    question
}

/// The same for all others, as Sepulkit's host says it.
pub fn question_text(question: &Value) -> String {
    let question: Question = serde_json::from_value(question.clone()).unwrap();
    question.text()
}
