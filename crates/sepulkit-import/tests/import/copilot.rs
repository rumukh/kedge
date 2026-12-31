//! A made-up Copilot folder. The logs look like real ones, with everything that matters.

use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{Cursor, Write as _},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use image::{ImageFormat, RgbImage};
use rusqlite::Connection;
use sepulkit_core::{blob::BlobId, id::SessionId};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use uuid::Uuid;

pub struct Copilot(TempDir);

impl Copilot {
    pub fn new() -> Self {
        let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        fs::create_dir(home.path().join("session-state")).unwrap();
        Self(home)
    }

    pub fn home(&self) -> &Path {
        self.0.path()
    }

    /// A new session. The higher its number, the later it was started.
    pub fn session(&self, number: u128) -> Log {
        let id = SessionId(Uuid::from_u128(number));
        let folder = self.home().join(format!("session-state/{id}"));
        fs::create_dir(&folder).unwrap();
        let about = format!(
            "id: {id}\ncwd: C:\\work\\project\nclient_name: github/cli\nname: Session {number}\n"
        );
        fs::write(folder.join("workspace.yaml"), about).unwrap();
        let mut log = Log {
            id,
            folder,
            model: "m-1",
            count: 0,
            time: number as u64 * 1_000,
        };
        log.add(
            "session.start",
            json!({ "selectedModel": "m-1", "reasoningEffort": "high" }),
        );
        log
    }

    /// Writes a file that Copilot can name in a log. It's older than all of those.
    pub fn file(&self, name: &str, content: &[u8]) -> String {
        let path = self.path(name);
        fs::write(&path, content).unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        file.set_modified(time).unwrap();
        path
    }

    pub fn path(&self, name: &str) -> String {
        self.home().join(name).to_str().unwrap().to_owned()
    }

    /// The database of the desktop app.
    pub fn database(&self) -> Connection {
        let db = Connection::open(self.home().join("data.db")).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS sessions (id TEXT PRIMARY KEY, title TEXT,
                 archived_at TEXT);
             CREATE TABLE IF NOT EXISTS workspaces (session_id TEXT, name TEXT,
                 archived_at TEXT);",
        )
        .unwrap();
        db
    }
}

/// The log of one session. Every event gets a new ID and is a second later than the last one.
pub struct Log {
    pub id: SessionId,
    pub folder: PathBuf,
    pub model: &'static str,
    count: u32,
    time: u64,
}

impl Log {
    pub fn file(&self) -> PathBuf {
        self.folder.join("events.jsonl")
    }

    pub fn text(&self) -> Vec<u8> {
        fs::read(self.file()).unwrap()
    }

    /// Goes back to how the log was before.
    pub fn go_back_to(&self, text: &[u8]) {
        let file = OpenOptions::new().write(true).open(self.file()).unwrap();
        file.set_len(text.len() as u64).unwrap();
        assert_eq!(self.text(), text);
    }

    /// Starts a new file, which repeats what Copilot still needs of the old one.
    pub fn rotate(&mut self) {
        let old = String::from_utf8(self.text()).unwrap();
        fs::rename(self.file(), self.folder.join("events.1.jsonl")).unwrap();
        let link = json!({ "previousFile": "events.1.jsonl" });
        self.add("session.journal_link", link);
        let needed = ["user.message", "session.start"];
        let is_needed = |line: &&str| needed.iter().any(|kind| line.contains(kind));
        for line in old.lines().filter(is_needed) {
            let line = line.strip_suffix('}').unwrap();
            self.raw(format!("{line},\"checkpoint\":true}}\n"));
        }
    }

    pub fn raw(&self, text: impl AsRef<[u8]>) {
        let mut options = OpenOptions::new();
        let mut file: File = options.create(true).append(true).open(self.file()).unwrap();
        file.write_all(text.as_ref()).unwrap();
    }

    /// The line for a new event.
    pub fn line(&mut self, agent: Option<&str>, kind: &str, data: Value) -> String {
        self.count += 1;
        self.time += 1;
        let id = Uuid::from_u64_pair(self.time, u64::from(self.count));
        let (hours, minutes, seconds) = (self.time / 3600, self.time / 60 % 60, self.time % 60);
        let agent = agent.map(|agent| format!(",\"agentId\":\"{agent}\""));
        format!(
            "{{\"type\":\"{kind}\",\"data\":{data},\"id\":\"{id}\",\"timestamp\":\
             \"2026-01-{:02}T{:02}:{minutes:02}:{seconds:02}.007Z\",\"parentId\":null{}}}\n",
            hours / 24 + 1,
            hours % 24,
            agent.unwrap_or_default(),
        )
    }

    pub fn add(&mut self, kind: &str, data: Value) {
        let line = self.line(None, kind, data);
        self.raw(line);
    }

    pub fn add_for(&mut self, agent: &str, kind: &str, data: Value) {
        let line = self.line(Some(agent), kind, data);
        self.raw(line);
    }

    pub fn prompt(&mut self, text: &str) {
        self.add(
            "user.message",
            json!({ "content": text, "attachments": [] }),
        );
    }

    pub fn reply(&mut self, text: &str) {
        let data = json!({ "content": text, "model": self.model, "toolRequests": [] });
        self.add("assistant.message", data);
    }

    /// A reply that only asks for this, and the start of the call.
    pub fn call(&mut self, id: &str, tool: &str, arguments: Value) {
        let request = json!({ "toolCallId": id, "name": tool, "arguments": arguments });
        let data = json!({ "content": "", "model": self.model, "toolRequests": [request] });
        self.add("assistant.message", data);
        let data = json!({ "toolCallId": id, "toolName": tool, "arguments": arguments });
        self.add("tool.execution_start", data);
    }

    pub fn result(&mut self, id: &str, text: &str) {
        let data = json!({ "toolCallId": id, "success": true, "result": { "content": text } });
        self.add("tool.execution_complete", data);
    }

    /// Adds the content of an image. Returns what a result or a prompt has instead of it.
    pub fn image(&mut self, content: &[u8]) -> Value {
        let asset = format!("sha256:{}", blob(content).0);
        let mut about = json!({
            "type": "image",
            "mimeType": "image/png",
            "assetId": asset,
            "byteLength": content.len(),
        });
        about["data"] = BASE64_STANDARD.encode(content).into();
        self.add("session.binary_asset", about.clone());
        about.as_object_mut().unwrap().remove("data");
        about
    }
}

/// An image with this size.
pub fn drawn(width: u32, height: u32) -> Vec<u8> {
    let mut content = Cursor::new(Vec::new());
    let image = RgbImage::new(width, height);
    image.write_to(&mut content, ImageFormat::Png).unwrap();
    content.into_inner()
}

/// What a result says about something that was published. The file is as it was, unless `content`
/// says something else.
pub fn published(kind: &str, title: &str, path: &str, content: Option<&[u8]>) -> Value {
    let content = content.map_or_else(|| fs::read(path).unwrap_or_default(), <[u8]>::to_vec);
    json!({ "kind": kind, "title": title, "file": {
        "absolutePath": path, "contentHash": format!("sha256:{}", blob(&content).0),
        "size": content.len(),
    } })
}

pub fn blob(content: &[u8]) -> BlobId {
    let mut hash = String::new();
    for byte in Sha256::digest(content) {
        write!(hash, "{byte:02x}").unwrap();
    }
    BlobId(hash)
}

/// A log with everything that can be in one.
pub fn write_everything(log: &mut Log) {
    let usage = json!({ "inputTokens": 100, "cacheReadTokens": 60, "outputTokens": 7,
        "copilotUsage": { "totalNanoAiu": 5 } });
    log.add("system.message", json!({ "content": "You are Copilot." }));
    log.add("something.new", json!({ "of": ["a", "newer", "version"] }));

    // A prompt with a file and an image, and an answer with thinking.
    let image = log.image(b"screenshot");
    log.add(
        "user.message",
        json!({ "content": "Look at this.\nPlease.", "transformedContent": "<now/>Look at this.",
            "attachments": [{ "type": "file", "path": "C:\\work\\a.txt", "displayName": "a.txt" },
                image, { "type": "file", "path": "C:\\work\\gone.png" }] }),
    );
    log.add("session.usage_record", json!({ "usage": usage }));
    let request = |id: &str, tool: &str, arguments: Value| json!({ "toolCallId": id, "name": tool, "arguments": arguments });
    log.add(
        "assistant.message",
        json!({ "content": "I'll look.", "reasoningText": "Hm.", "model": "m-1", "toolRequests": [
            request("1", "view", json!({ "path": "C:\\work\\project\\src\\main.rs" })),
            request("2", "powershell", json!({ "command": "cargo test", "description": "Run tests" })),
            request("3", "apply_patch", json!("*** Update File: b.rs\n+x")),
        ] }),
    );
    for (id, tool) in [("1", "view"), ("2", "powershell"), ("3", "apply_patch")] {
        let data = json!({ "toolCallId": id, "toolName": tool, "arguments": {} });
        log.add("tool.execution_start", data);
    }
    // They end in another order.
    log.add(
        "tool.execution_complete",
        json!({ "toolCallId": "2", "success": false, "error": { "message": "It failed." },
            "result": { "content": "1 test failed" }, "shellExecution": { "exitCode": 101 } }),
    );
    log.add("hook.start", json!({}));
    let mut image = log.image(b"picture");
    // Nobody has promised that it's always there.
    image.as_object_mut().unwrap().remove("byteLength");
    log.add(
        "tool.execution_complete",
        json!({ "toolCallId": "1", "success": true, "result": { "content": "fn main() {}",
            "binaryResultsForLlm": [image, { "type": "image", "mimeType": "image/png",
                "assetId": "sha256:gone", "byteLength": 5 }] } }),
    );
    log.add(
        "tool.execution_complete",
        json!({ "toolCallId": "3", "success": true, "result": { "content": "Done",
            "detailedContent": "diff --git a/b.rs b/b.rs\n+x" } }),
    );
    // Only encrypted thinking.
    log.add(
        "assistant.message",
        json!({ "content": "", "reasoningOpaque": "x", "toolRequests": [] }),
    );
    log.reply("It's fine.");

    // The user steers, then stops the agent in the middle of a command.
    log.prompt("Now the other one.");
    log.call(
        "4",
        "powershell",
        json!({ "command": "sleep 100", "description": "Wait" }),
    );
    log.add(
        "user.message",
        json!({ "content": "Faster!", "delivery": "steering" }),
    );
    log.add("abort", json!({ "reason": "user_initiated" }));

    // Two sub-agents at once. The second one is as older versions have recorded it.
    let choice = json!({ "newModel": "m-2", "contextTier": "long_context" });
    log.add("session.model_change", choice);
    log.model = "m-2";
    log.prompt("Ask the others.");
    log.call(
        "5",
        "task",
        json!({ "description": "Look for bugs", "prompt": "Look." }),
    );
    log.call(
        "6",
        "task",
        json!({ "description": "Write tests", "prompt": "Write." }),
    );
    log.add_for(
        "agent-5",
        "subagent.started",
        json!({ "toolCallId": "5", "agentDescription": "Bug hunter", "agentName": "explore" }),
    );
    // In the rest of a longer log, this can come first.
    log.add_for(
        "agent-5",
        "session.compaction_complete",
        json!({ "success": true, "summaryContent": "It has looked everywhere." }),
    );
    log.add_for(
        "agent-5",
        "user.message",
        json!({ "content": "Look.", "source": "agent-main" }),
    );
    log.add(
        "subagent.started",
        json!({ "toolCallId": "6", "agentName": "general-purpose", "model": "m-3" }),
    );
    log.add(
        "assistant.message",
        json!({ "content": "", "parentToolCallId": "6",
            "toolRequests": [request("7", "grep", json!({ "pattern": "test" }))] }),
    );
    log.add_for(
        "agent-5",
        "assistant.message",
        json!({ "content": "No bugs.", "toolRequests": [] }),
    );
    log.add_for(
        "agent-5",
        "subagent.completed",
        json!({ "toolCallId": "5" }),
    );
    log.result("5", "No bugs.");
    log.add(
        "tool.execution_complete",
        json!({ "toolCallId": "7", "parentToolCallId": "6", "success": true,
            "result": { "content": "3 matches" } }),
    );
    log.add(
        "subagent.failed",
        json!({ "toolCallId": "6", "error": "Too many tests." }),
    );
    // Nothing says where this one comes from, or that it's done.
    let hello = json!({ "content": "Hello.", "toolRequests": [] });
    log.add_for("agent-0", "assistant.message", hello);
    let hidden = json!({ "content": "", "reasoningOpaque": "x" });
    log.add_for("agent-0", "assistant.message", hidden);
    log.result("6", "Written.");
    log.add(
        "system.notification",
        json!({ "content": "<system_notification>\nA shell is done.\n</system_notification>" }),
    );
    log.add(
        "session.error",
        json!({ "errorType": "network", "message": "No network." }),
    );
    log.reply("Both are done.");

    // A summary, another agent's prompt, and the end of a task without any other words.
    log.add(
        "session.compaction_complete",
        json!({ "success": true, "summaryContent": "All is well so far.",
            "compactionTokensUsed": usage }),
    );
    log.add(
        "user.message",
        json!({ "content": "How is it going?", "source": "agent-7", "delivery": "queued",
            "transformedContent": "<cross_session_message>\nfrom_display_name: Boss\n\
                </cross_session_message>How is it going?" }),
    );
    log.add(
        "user.message",
        json!({ "content": "", "source": "autopilot" }),
    );
    log.add(
        "user.message",
        json!({ "content": "Secret", "source": "skill-pdf" }),
    );
    log.call(
        "8",
        "task_complete",
        json!({ "summary": "All tests pass." }),
    );
    log.result("8", "");
    log.add("session.shutdown", json!({ "totalPremiumRequests": 1 }));

    // Copilot was closed during this one.
    log.add("session.resume", json!({ "selectedModel": "m-2" }));
    log.prompt("One more thing.");
    log.call(
        "9",
        "powershell",
        json!({ "command": "x", "description": "Do it" }),
    );
}
