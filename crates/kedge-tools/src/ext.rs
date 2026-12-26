//! The `ext` tool, which leads to the tools that extensions add.
//!
//! The list of tools never changes during a session, because that would throw away the prompt
//! cache. That's why there's one tool for all extensions, and why its description is final although
//! there are no such tools yet.

use async_trait::async_trait;
use kedge_core::{
    message::Part,
    tool::{CallCheck, Tool, ToolContext, ToolOutcome, ToolSpec, Workplace},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{arguments, failure};

pub struct Ext {
    spec: ToolSpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    tool: Option<String>,
    /// Text is what we ask for. Some models will send the object itself, and that's just as good.
    #[expect(dead_code, reason = "there's no tool yet that could take them")]
    arguments: Option<Value>,
}

impl Ext {
    pub fn new() -> Self {
        Self {
            spec: ToolSpec {
                name: "ext".into(),
                description: "Uses a tool that an extension has added to Kedge. Extensions can \
                              add, change and remove tools at any time. Without `tool`, this \
                              lists the tools there are and the arguments they take."
                    .into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "tool": { "type": "string" },
                        "arguments": {
                            // Not an object, because some servers refuse one whose properties
                            // aren't known.
                            "type": "string",
                            "description": "A JSON object with the tool's arguments.",
                        },
                    },
                    "additionalProperties": false,
                }),
            },
        }
    }
}

#[async_trait]
impl Tool for Ext {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn check(&self, arguments_: &Value, _: &Workplace) -> Result<CallCheck, String> {
        let Arguments { tool, .. } = arguments(arguments_)?;
        Ok(CallCheck {
            title: match tool {
                Some(tool) => format!("Use {tool}"),
                None => "List the tools of extensions".into(),
            },
            // Nothing can happen yet.
            read_only: true,
            needs_approval: None,
        })
    }

    async fn run(&self, arguments_: Value, _: ToolContext) -> ToolOutcome {
        const NONE: &str = "No extension has added a tool.";
        match arguments(&arguments_) {
            Err(problem) => failure(problem),
            Ok(Arguments { tool: None, .. }) => ToolOutcome {
                parts: vec![Part::Text(NONE.into())],
                ..ToolOutcome::default()
            },
            Ok(Arguments {
                tool: Some(tool), ..
            }) => failure(format!("There's no tool called {tool}. {NONE}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Session, text};

    #[tokio::test]
    async fn it_says_that_there_are_no_tools() {
        let mut session = Session::new();
        for (arguments, expected, is_error) in [
            (json!({}), "No extension has added a tool.", false),
            (
                json!({ "tool": "todo", "arguments": "{\"a\": 1}" }),
                "There's no tool called todo. No extension has added a tool.",
                true,
            ),
            (
                json!({ "tool": "todo", "arguments": { "a": 1 } }),
                "There's no tool called todo. No extension has added a tool.",
                true,
            ),
        ] {
            let outcome = session.call(&Ext::new(), arguments).await;
            assert_eq!(
                (text(&outcome).as_str(), outcome.is_error),
                (expected, is_error)
            );
        }
    }
}
