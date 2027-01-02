//! What no log may have, whatever somebody asks for with `SEPULKIT_LOG`.

use tracing::{Level, Metadata};

/// When these trace, they write down each line that they draw, each character from an input method and each message
/// of a WebSocket. Any of those can have a key for a company in it, and everything else that people type.
const TELLTALES: [&str; 3] = ["cosmic_text", "zed_xim", "tungstenite"];

/// Whether this may go into a log. It's for a filter on top of the one that somebody has chosen.
pub fn is_discreet(entry: &Metadata) -> bool {
    *entry.level() <= Level::INFO
        || !TELLTALES
            .iter()
            .any(|name| entry.target().starts_with(name))
}
