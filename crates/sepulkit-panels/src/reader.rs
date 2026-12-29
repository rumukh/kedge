//! What the host says about extensions, ready for the window.
//!
//! Taking a panel apart, colouring its code and decoding its pictures takes a while. So this
//! belongs on the thread of the connection, and not on the one of the window.

use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

use ahp_types::{actions::StateAction, common::Uri};
use sepulkit_link::extensions::{
    EXTENSIONS, ExtensionsState, PANEL, PanelState, Suggested, panel_from_action, parts::Part,
    read_panel,
};
use sepulkit_transcript::parts::Sheet;
use serde::Deserialize as _;
use serde_json::Value;

#[derive(Debug)]
pub enum Update {
    /// All extensions there are.
    Extensions(ExtensionsState),
    Suggested(Suggested),
    Panel {
        channel: Uri,
        shown: Arc<Shown>,
        /// Somebody has just subscribed, or the connection is back. The host doesn't know then which
        /// rows somebody wants to see.
        is_start: bool,
    },
    /// The host can't show this panel, for this reason.
    Trouble {
        channel: Uri,
        problem: String,
    },
}

/// A panel as its extension wants it.
#[derive(Debug, Default)]
pub struct Shown {
    pub title: String,
    pub version: u32,
    /// The extension wants to know which keys the user presses in it.
    pub keys: bool,
    /// Missing until the extension has drawn it for the first time.
    pub sheet: Option<Arc<Sheet>>,
    /// Why there's nothing new to see. The sheet is from before that.
    pub problem: Option<String>,
}

/// Whether this channel is about extensions.
pub fn is_ours(channel: &str) -> bool {
    channel == EXTENSIONS || channel.starts_with(PANEL)
}

/// Reads one channel after the other, in the order in which the host has said it.
#[derive(Default)]
pub struct Reader {
    /// What each panel showed last, as long as anybody has it. So not everything has to be made
    /// again.
    sheets: HashMap<Uri, Last>,
    connections: u64,
}

struct Last {
    sheet: Weak<Sheet>,
    /// The number of the connection that it came with.
    connection: u64,
}

impl Reader {
    /// There's a connection, for the first time or again.
    pub fn connected(&mut self) {
        self.connections += 1;
    }

    /// The whole state of a channel, for whoever has subscribed to it.
    pub fn state(&mut self, channel: &str, state: Value) -> Option<Update> {
        if channel == EXTENSIONS {
            let state = ExtensionsState::deserialize(state);
            let state = state.map_err(|error| tracing::warn!("strange extensions: {error}"));
            return Some(Update::Extensions(state.ok()?));
        }
        let state = read_panel(&state)?;
        self.sheets
            .entry(channel.to_owned())
            .and_modify(|last| last.connection = 0);
        Some(self.panel(channel, state))
    }

    pub fn action(&mut self, channel: &str, action: &StateAction) -> Option<Update> {
        if channel == EXTENSIONS {
            let changed = ExtensionsState::from_action(action).map(Update::Extensions);
            return changed.or_else(|| Suggested::from_action(action).map(Update::Suggested));
        }
        Some(self.panel(channel, panel_from_action(action)?))
    }

    fn panel(&mut self, channel: &str, state: PanelState) -> Update {
        self.sheets.retain(|_, last| last.sheet.strong_count() > 0);
        let last = self.sheets.get(channel);
        let is_start = last.is_none_or(|last| last.connection != self.connections);
        let old = last.and_then(|last| last.sheet.upgrade());
        let mut problem = state.problem;
        let part = state.tree.map(|tree| Part::read(tree.get()));
        let sheet = match part {
            Some(Ok(part)) => Some(Arc::new(Sheet::live(part, old.as_deref()))),
            Some(Err(why)) => {
                problem.get_or_insert(why.into());
                old
            }
            None => None,
        };
        if let Some(sheet) = &sheet {
            let last = Last {
                sheet: Arc::downgrade(sheet),
                connection: self.connections,
            };
            self.sheets.insert(channel.to_owned(), last);
        }
        let shown = Shown {
            title: state.title,
            version: state.version,
            keys: state.keys,
            sheet,
            problem,
        };
        Update::Panel {
            channel: channel.to_owned(),
            shown: Arc::new(shown),
            is_start,
        }
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_link::extensions::panel_changed;
    use serde_json::{json, value::RawValue};

    use super::*;

    const PANEL: &str = "x-sepulkit-panel:/todo/todos/1";

    fn state(tree: &str) -> PanelState {
        PanelState {
            title: "Todo".into(),
            tree: Some(RawValue::from_string(tree.into()).unwrap()),
            ..PanelState::default()
        }
    }

    fn shown(update: Option<Update>) -> Arc<Shown> {
        match update {
            Some(Update::Panel { channel, shown, .. }) if channel == PANEL => shown,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_panel_stays_there_if_something_new_makes_no_sense() {
        let mut reader = Reader::default();
        let first = json!(state(r#"{ "kind": "text", "value": "One" }"#));
        let first = shown(reader.state(PANEL, first));
        assert_eq!(first.sheet.as_ref().unwrap().rows().len(), 1);

        let strange = panel_changed(&state(r#"{ "kind": "text" }"#));
        let next = shown(reader.action(PANEL, &strange));
        assert!(Arc::ptr_eq(
            next.sheet.as_ref().unwrap(),
            first.sheet.as_ref().unwrap()
        ));
        assert!(next.problem.as_ref().unwrap().contains("value"));

        // Nobody keeps what nobody shows.
        drop((first, next));
        assert_eq!(reader.sheets[PANEL].sheet.strong_count(), 0);
    }

    /// Whichever way the host tells what has happened in the meantime.
    #[test]
    fn a_new_connection_is_a_new_start() {
        let mut reader = Reader::default();
        reader.connected();
        let row = || state(r#"{ "kind": "text", "value": "One" }"#);
        let mut all = Vec::new();
        let mut take = |update: Option<Update>| match update {
            Some(Update::Panel {
                shown, is_start, ..
            }) => {
                all.push(shown);
                is_start
            }
            other => panic!("{other:?}"),
        };
        assert!(take(reader.state(PANEL, json!(row()))));
        assert!(!take(reader.action(PANEL, &panel_changed(&row()))));
        assert!(take(reader.state(PANEL, json!(row()))));
        reader.connected();
        assert!(take(reader.action(PANEL, &panel_changed(&row()))));
        assert!(!take(reader.action(PANEL, &panel_changed(&row()))));
    }

    #[test]
    fn it_tells_the_channels_apart() {
        assert!(is_ours(EXTENSIONS) && is_ours(PANEL) && !is_ours("ahp-session:/1"));
        let mut reader = Reader::default();
        let all = ExtensionsState::default();
        let update = reader.action(EXTENSIONS, &all.changed());
        assert!(matches!(update, Some(Update::Extensions(it)) if it == all));
        assert!(reader.action(PANEL, &all.changed()).is_none());
    }
}
