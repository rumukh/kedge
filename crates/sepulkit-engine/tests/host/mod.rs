//! A host that's only a few lines long.

#![allow(dead_code, reason = "each test program needs another part of it")]

use sepulkit_engine::{Engine, answer};
use sepulkit_extension_messages::Failure;
use serde_json::{Value, json};
pub struct Host {
    pub engine: Option<Engine>,
    pub manifest: Value,
}

/// An extension with these fields.
pub fn source(fields: &str) -> String {
    format!(
        "import * as sepulkit from \"sepulkit\";\n\
         const {{ board, button, checkbox, column, image, input, link, list, row, select, table, text }} = sepulkit;\n\
         export default sepulkit.extension({{ name: \"example\", description: \"An example.\",\n\
         {fields}\n}});\n"
    )
}

impl Host {
    pub fn load(fields: &str) -> Self {
        Self::load_file(&source(fields)).unwrap()
    }

    pub fn load_file(javascript: &str) -> Result<Self, Failure> {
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

    pub fn try_order(&mut self, order: Value) -> Result<Value, Failure> {
        let reply = answer(&mut self.engine, &order.to_string())?;
        Ok(serde_json::from_str(&reply).unwrap())
    }

    pub fn order(&mut self, order: Value) -> Value {
        self.try_order(order).unwrap()
    }

    pub fn open(&mut self, owner: &str, state: Option<Value>, is_foreign: bool) -> Value {
        self.order(json!({
            "order": "open", "owner": owner, "state": state, "isForeign": is_foreign,
        }))
    }

    pub fn try_start(&mut self, work: u64, task: Value) -> Result<Value, Failure> {
        let session = session("s");
        self.try_order(json!({ "order": "start", "work": work, "session": session, "task": task }))
    }

    pub fn start(&mut self, work: u64, task: Value) -> Value {
        self.try_start(work, task).unwrap()
    }

    pub fn call(&mut self, name: &str, input: Value) -> Value {
        self.start(1, json!({ "task": "tool", "name": name, "input": input }))
    }

    pub fn show(&mut self, panel: &str, rows: Value) -> Value {
        let session = session("s");
        self.order(json!({ "order": "show", "session": session, "panel": panel, "rows": rows }))
    }

    pub fn event(&mut self, panel: &str, event: Value) -> Value {
        self.start(
            1,
            json!({ "task": "event", "panel": panel, "event": event }),
        )
    }
}

pub fn session(id: &str) -> Value {
    json!({ "id": id, "folder": "/project", "project": "project:p" })
}
