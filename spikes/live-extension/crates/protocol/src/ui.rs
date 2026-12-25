//! A panel as data. The app draws it, so no extension code runs while drawing.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// Everything the app lays out on every frame has to stay small, or the extension could make the
/// app slow without breaking any other rule. List rows are different: only the visible ones are
/// drawn, so there can be many of them.
pub mod limits {
    /// The whole panel as JSON.
    pub const BYTES: usize = 4 << 20;
    pub const DEPTH: usize = 16;
    /// Outside lists.
    pub const NODES: usize = 500;
    /// Outside lists, all texts and labels together, in bytes.
    pub const TEXT: usize = 64 << 10;
    /// Describing a row with a button and two texts takes the extension about 30 µs. Longer lists
    /// need another way: the app asking for the rows it shows.
    pub const ROWS: usize = 5_000;
    /// In one row.
    pub const ROW_NODES: usize = 32;
    pub const ROW_TEXT: usize = 2 << 10;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Panel {
    pub title: String,
    pub root: Node,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Node {
    Column {
        #[serde(default)]
        gap: Gap,
        children: Vec<Node>,
    },
    Row {
        #[serde(default)]
        gap: Gap,
        children: Vec<Node>,
    },
    Text {
        value: String,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        style: Style,
    },
    Button {
        id: String,
        label: String,
        #[serde(default)]
        tone: Tone,
        #[serde(default)]
        disabled: bool,
    },
    Input {
        id: String,
        label: String,
        value: Option<String>,
        #[serde(default)]
        placeholder: String,
        #[serde(default)]
        disabled: bool,
        /// The last edit the extension has seen. `value` is ignored while the user is ahead of it.
        #[serde(default)]
        edit: u64,
    },
    List {
        id: String,
        items: Vec<Item>,
        #[serde(default)]
        empty: String,
        #[serde(default)]
        selectable: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Item {
    pub key: String,
    pub content: Option<Node>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    #[default]
    Normal,
    Muted,
    Accent,
    Good,
    Warning,
    Bad,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Gap {
    None,
    #[default]
    Small,
    Medium,
    Large,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Style {
    #[default]
    Body,
    Heading,
    Code,
}

/// Something the user did, named by the control's id. An event for a control that is gone by the
/// time it arrives does nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Event {
    Click {
        id: String,
    },
    Change {
        id: String,
        value: String,
        edit: u64,
    },
    Submit {
        id: String,
        value: String,
        edit: u64,
    },
    Select {
        id: String,
        key: String,
    },
}

impl Panel {
    /// Reads a panel an extension described. The error says which rule it broke.
    pub fn parse(json: &str) -> Result<Self, String> {
        if json.len() > limits::BYTES {
            return Err(format!(
                "the panel is {} bytes, and {} is the limit",
                json.len(),
                limits::BYTES
            ));
        }
        let panel: Self = serde_json::from_str(json).map_err(|error| error.to_string())?;
        let mut ids = HashSet::new();
        let mut budget = Budget {
            what: "the panel",
            nodes: limits::NODES,
            text: limits::TEXT,
            depth: limits::DEPTH,
        };
        budget.spend_text(&panel.title)?;
        budget.check(&panel.root, 0, &mut ids)?;
        Ok(panel)
    }
}

struct Budget {
    what: &'static str,
    nodes: usize,
    text: usize,
    depth: usize,
}

impl Budget {
    fn spend_text(&mut self, text: &str) -> Result<(), String> {
        self.text = self.text.checked_sub(text.len()).ok_or_else(|| {
            format!(
                "{} has too much text. Put long content in a list",
                self.what
            )
        })?;
        Ok(())
    }

    fn check<'a>(
        &mut self,
        node: &'a Node,
        depth: usize,
        ids: &mut HashSet<&'a str>,
    ) -> Result<(), String> {
        if depth == self.depth {
            return Err(format!(
                "{} is nested more than {} levels deep",
                self.what, self.depth
            ));
        }
        self.nodes = self
            .nodes
            .checked_sub(1)
            .ok_or_else(|| format!("{} has too many parts. Use a list", self.what))?;
        if let Node::Button { id, .. } | Node::Input { id, .. } | Node::List { id, .. } = node
            && !ids.insert(id)
        {
            return Err(format!("two controls have the id {id:?}"));
        }
        match node {
            Node::Column { children, .. } | Node::Row { children, .. } => {
                for child in children {
                    self.check(child, depth + 1, ids)?;
                }
            }
            Node::Text { value, .. } => self.spend_text(value)?,
            Node::Button { label, .. } => self.spend_text(label)?,
            Node::Input {
                label,
                value,
                placeholder,
                ..
            } => {
                self.spend_text(label)?;
                self.spend_text(value.as_deref().unwrap_or_default())?;
                self.spend_text(placeholder)?;
            }
            Node::List {
                id, items, empty, ..
            } => {
                self.spend_text(empty)?;
                if items.len() > limits::ROWS {
                    return Err(format!("{id:?} has more than {} rows", limits::ROWS));
                }
                for content in items.iter().filter_map(|item| item.content.as_ref()) {
                    let mut row = Budget {
                        what: "a list row",
                        nodes: limits::ROW_NODES,
                        text: limits::ROW_TEXT,
                        depth: self.depth - depth,
                    };
                    row.check(content, 0, ids)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Node {
        Node::Text {
            value: value.into(),
            tone: Tone::Normal,
            style: Style::Body,
        }
    }

    fn column(children: Vec<Node>) -> Node {
        Node::Column {
            gap: Gap::Small,
            children,
        }
    }

    fn list(rows: impl Iterator<Item = Node>) -> Node {
        let items = rows.enumerate().map(|(key, row)| Item {
            key: key.to_string(),
            content: Some(row),
        });
        Node::List {
            id: "rows".into(),
            items: items.collect(),
            empty: String::new(),
            selectable: false,
        }
    }

    fn parse(root: Node) -> Result<Panel, String> {
        let panel = Panel {
            title: "Test".into(),
            root,
        };
        Panel::parse(&serde_json::to_string(&panel).unwrap())
    }

    #[test]
    fn reads_what_the_extension_side_writes() {
        let panel = Panel::parse(
            r#"{"title":"Todo","root":{"column":{"gap":"medium","children":[
                {"text":{"value":"1 open","tone":"muted"}},
                {"input":{"id":"draft","label":"New todo","value":"","edit":3}},
                {"list":{"id":"todos","items":[{"key":"1","content":{"text":{"value":"Milk"}}}]}}
            ]}}}"#,
        )
        .unwrap();
        let Node::Column {
            gap: Gap::Medium,
            children,
        } = &panel.root
        else {
            panic!("{panel:?}")
        };
        assert_eq!(children.len(), 3);
        assert!(matches!(children[1], Node::Input { edit: 3, .. }));
    }

    #[test]
    fn long_lists_are_fine_but_long_columns_are_not() {
        assert!(parse(list((0..limits::ROWS).map(|_| text("row")))).is_ok());
        assert!(
            parse(list((0..=limits::ROWS).map(|_| text("row"))))
                .unwrap_err()
                .contains("rows")
        );
        let many = vec![text("row"); limits::NODES];
        assert!(parse(column(many)).unwrap_err().contains("too many parts"));
    }

    #[test]
    fn refuses_what_would_be_slow_to_lay_out() {
        let long = "x".repeat(limits::TEXT + 1);
        assert!(parse(text(&long)).unwrap_err().contains("too much text"));
        let long = "x".repeat(limits::ROW_TEXT + 1);
        assert!(
            parse(list(std::iter::once(text(&long))))
                .unwrap_err()
                .contains("a list row")
        );
        let deep = (0..limits::DEPTH).fold(text("deep"), |node, _| column(vec![node]));
        assert!(parse(deep).unwrap_err().contains("nested"));
    }

    #[test]
    fn refuses_ambiguous_and_unknown_controls() {
        let button = |id: &str| Node::Button {
            id: id.into(),
            label: "Go".into(),
            tone: Tone::Normal,
            disabled: false,
        };
        assert!(parse(column(vec![button("a"), button("b")])).is_ok());
        assert!(
            parse(column(vec![button("a"), button("a")]))
                .unwrap_err()
                .contains("\"a\"")
        );
        let error = Panel::parse(r#"{"title":"","root":{"iframe":{}}}"#).unwrap_err();
        assert!(error.contains("iframe"), "{error}");
        let error = Panel::parse(r#"{"title":"","root":{"text":{"value":"","tone":"red"}}}"#);
        assert!(error.unwrap_err().contains("red"));
    }

    #[test]
    fn extreme_nesting_is_an_error_not_a_crash() {
        let levels = 100_000;
        let json = format!(
            r#"{{"title":"","root":{}{}"#,
            r#"{"column":{"children":["#.repeat(levels),
            "]}}".repeat(levels)
        );
        assert!(Panel::parse(&json).is_err());
    }
}
