//! A panel as data. The app draws it, so no extension code runs while drawing.

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// A panel has to be quick to draw, or the extension could make the app slow without breaking any
/// other rule. An input takes as long as five texts, so counting the parts says little. What
/// counts is [`Node::drawing_time`].
pub mod limits {
    /// The whole panel as JSON.
    pub const BYTES: usize = 4 << 20;
    pub const DEPTH: usize = 16;
    /// Everything outside lists, in microseconds.
    pub const DRAWING: usize = 5_000;
    /// Only the visible rows of a list are drawn, so there can be many of them. But describing one
    /// with a button and two texts takes the extension about 30 µs. Longer lists need another way:
    /// the app asking for the rows it shows.
    pub const ROWS: usize = 5_000;
    /// One row, in microseconds. A window of usual height shows about 30.
    pub const ROW_DRAWING: usize = 400;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Panel {
    pub title: String,
    pub root: Node,
    /// The ids of all inputs, for whoever keeps the text of the ones that still exist.
    #[serde(skip)]
    pub inputs: HashSet<String>,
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
        /// Shared, so that nobody has to copy thousands of rows.
        items: Arc<Vec<Item>>,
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

impl Node {
    /// What drawing it for the first time costs the UI thread, in microseconds and without its
    /// children. Measured with `cargo run --release -p spike-panel --example draw` while compilers
    /// kept every core busy. On an idle PC it takes half as long.
    fn drawing_time(&self) -> usize {
        // Finding out how wide they are.
        let letters = |text: &str| text.len() * 2 / 5;
        match self {
            Self::Column { .. } => 20,
            // Every child gets a box of its own.
            Self::Row { children, .. } => 20 + 20 * children.len(),
            Self::Text { value, .. } => 50 + letters(value),
            Self::Button { label, .. } => 70 + letters(label),
            Self::Input {
                value, placeholder, ..
            } => 280 + letters(value.as_deref().unwrap_or_default()) + letters(placeholder),
            Self::List { empty, .. } => 50 + letters(empty),
        }
    }
}

impl Panel {
    pub fn new(title: String, root: Node) -> Self {
        let mut inputs = HashSet::new();
        find_inputs(&root, &mut inputs);
        Self {
            title,
            root,
            inputs,
        }
    }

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
        let mut left = limits::DRAWING;
        Check::default().part(&panel.root, 0, &mut left)?;
        Ok(Self::new(panel.title, panel.root))
    }
}

fn find_inputs(node: &Node, found: &mut HashSet<String>) {
    match node {
        Node::Input { id, .. } => {
            found.insert(id.clone());
        }
        Node::Column { children, .. } | Node::Row { children, .. } => {
            children.iter().for_each(|child| find_inputs(child, found));
        }
        Node::List { items, .. } => {
            let contents = items.iter().filter_map(|item| item.content.as_ref());
            contents.for_each(|content| find_inputs(content, found));
        }
        Node::Text { .. } | Node::Button { .. } => {}
    }
}

#[derive(Default)]
struct Check<'a> {
    ids: HashSet<&'a str>,
    in_row: bool,
}

impl<'a> Check<'a> {
    fn part(&mut self, node: &'a Node, depth: usize, left: &mut usize) -> Result<(), String> {
        let what = if self.in_row {
            "a list row"
        } else {
            "the panel"
        };
        if depth == limits::DEPTH {
            let limit = limits::DEPTH;
            return Err(format!("{what} is nested more than {limit} levels deep"));
        }
        if let Node::List { id, .. } = node
            && self.in_row
        {
            return Err(format!("the list {id:?} is inside a list row"));
        }
        *left = left.checked_sub(node.drawing_time()).ok_or_else(|| {
            let hint = if self.in_row {
                "Show less in each row"
            } else {
                "Use a list for what can get long"
            };
            format!("{what} takes too long to draw. {hint}")
        })?;
        if let Node::Button { id, .. } | Node::Input { id, .. } | Node::List { id, .. } = node
            && !self.ids.insert(id)
        {
            return Err(format!("two controls have the id {id:?}"));
        }
        match node {
            Node::Column { children, .. } | Node::Row { children, .. } => {
                for child in children {
                    self.part(child, depth + 1, left)?;
                }
            }
            Node::List { id, items, .. } => {
                if items.len() > limits::ROWS {
                    return Err(format!("{id:?} has more than {} rows", limits::ROWS));
                }
                self.in_row = true;
                for content in items.iter().filter_map(|item| item.content.as_ref()) {
                    let mut left = limits::ROW_DRAWING;
                    self.part(content, depth + 1, &mut left)?;
                }
                self.in_row = false;
            }
            Node::Text { .. } | Node::Button { .. } | Node::Input { .. } => {}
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
            items: Arc::new(items.collect()),
            empty: String::new(),
            selectable: false,
        }
    }

    fn parse(root: Node) -> Result<Panel, String> {
        let panel = Panel::new("Test".into(), root);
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
        let many = |count| parse(column(vec![text("row"); count]));
        assert!(many(90).is_ok());
        assert!(many(100).unwrap_err().contains("takes too long to draw"));
    }

    #[test]
    fn refuses_what_would_be_slow_to_lay_out() {
        let long = |bytes| text(&"x".repeat(bytes));
        assert!(parse(long(10_000)).is_ok());
        assert!(parse(long(30_000)).unwrap_err().contains("the panel takes"));
        let one_row = |content| parse(list(std::iter::once(content)));
        assert!(one_row(long(500)).is_ok());
        assert!(one_row(long(1_000)).unwrap_err().contains("a list row"));
        assert!(
            one_row(list(std::iter::empty()))
                .unwrap_err()
                .contains("inside a list row")
        );
        let deep = (0..limits::DEPTH).fold(text("deep"), |node, _| column(vec![node]));
        assert!(parse(deep).unwrap_err().contains("nested"));
    }

    #[test]
    fn finds_all_inputs() {
        let input = |id: &str| Node::Input {
            id: id.into(),
            label: "Name".into(),
            value: None,
            placeholder: String::new(),
            disabled: false,
            edit: 0,
        };
        let rows = ["rows/1/name", "rows/2/name"].map(input);
        let panel = parse(column(vec![input("filter"), list(rows.into_iter())])).unwrap();
        let expected = ["filter", "rows/1/name", "rows/2/name"];
        assert_eq!(panel.inputs, expected.map(str::to_owned).into());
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
