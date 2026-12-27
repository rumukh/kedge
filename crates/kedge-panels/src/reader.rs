//! What the host says about extensions, ready for the window.
//!
//! Taking a panel apart, colouring its code and decoding its pictures takes a while. So this
//! belongs on the thread of the connection, and not on the one of the window.

use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

use ahp_types::{actions::StateAction, common::Uri};
use kedge_link::extensions::{
    EXTENSIONS, ExtensionsState, PANEL, PanelState, Suggested, panel_from_action, parts::Part,
    read_panel,
};
use kedge_transcript::parts::Sheet;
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
    sheets: HashMap<Uri, Weak<Sheet>>,
}

impl Reader {
    /// The whole state of a channel, for whoever has subscribed to it.
    pub fn state(&mut self, channel: &str, state: Value) -> Option<Update> {
        if channel == EXTENSIONS {
            let state = ExtensionsState::deserialize(state);
            let state = state.map_err(|error| tracing::warn!("strange extensions: {error}"));
            return Some(Update::Extensions(state.ok()?));
        }
        let shown = self.panel(channel, read_panel(&state)?);
        Some(Update::Panel {
            channel: channel.to_owned(),
            shown,
            is_start: true,
        })
    }

    pub fn action(&mut self, channel: &str, action: &StateAction) -> Option<Update> {
        if channel == EXTENSIONS {
            let changed = ExtensionsState::from_action(action).map(Update::Extensions);
            return changed.or_else(|| Suggested::from_action(action).map(Update::Suggested));
        }
        let shown = self.panel(channel, panel_from_action(action)?);
        Some(Update::Panel {
            channel: channel.to_owned(),
            shown,
            is_start: false,
        })
    }

    fn panel(&mut self, channel: &str, state: PanelState) -> Arc<Shown> {
        self.sheets.retain(|_, sheet| sheet.strong_count() > 0);
        let old = self.sheets.get(channel).and_then(Weak::upgrade);
        let mut problem = state.problem;
        let part = state.tree.map(|tree| Part::read(tree.get()));
        let sheet = match part {
            Some(Ok(part)) => Some(Arc::new(Sheet::live(part, old.as_deref()))),
            Some(Err(why)) => {
                problem.get_or_insert(why);
                old
            }
            None => None,
        };
        if let Some(sheet) = &sheet {
            let sheet = Arc::downgrade(sheet);
            self.sheets.insert(channel.to_owned(), sheet);
        }
        Arc::new(Shown {
            title: state.title,
            version: state.version,
            sheet,
            problem,
        })
    }
}

#[cfg(test)]
mod tests {
    use kedge_link::extensions::panel_changed;
    use serde_json::{json, value::RawValue};

    use super::*;

    const PANEL: &str = "x-kedge-panel:/todo/todos/1";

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
        assert_eq!(reader.sheets[PANEL].strong_count(), 0);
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
