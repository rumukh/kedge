//! The prompt editor of the desktop app: Markdown that gets its looks while the user types, with
//! chips for files, sessions, images and long texts.
//!
//! `Editor` is a GPUI view. What doesn't need a window is plain Rust. On Linux and macOS, it's only a
//! preview: there's no formatted text from the clipboard, for example. Without the feature `view`, there
//! are only [prompts](Prompt) and [drafts](Draft), for programs that have an editor of their own.
//!
//! # How the app uses it
//!
//! Call `init` once, and make an `Editor` for each session. It's as wide as its place, grows with
//! the text up to a part of the window, and then scrolls. It tells the app what happens with
//! [`Event`]s, and there's an example in its description.
//!
//! - **Save** the [`Draft`] soon after each [`Event::Changed`]. The content of images isn't in what
//!   serde writes. Save it once under its ID, and fill it in after loading.
//! - **Search** when an [`Event::Query`] comes, and give the answer whenever it's there.
//! - **Send** what comes with [`Event::Send`], but save the draft first. The prompt stays in it until
//!   the app says that it has arrived. So whatever happens in between, it's still there: the editor
//!   that gets the draft sends the prompt again with the same ID, and the host accepts it once.
//! - **If the agent is on another device,** say so with `Editor::set_is_elsewhere`. The files that
//!   the user adds from this one [are marked](File::is_here) then. Bring them there before sending
//!   the prompt. If the user chooses another device when the prompt is already written, call
//!   `Editor::move_to`.
//! - **At the start,** look at the drafts of all sessions. One that has [something on its
//!   way](Draft::sent) needs its editor right away, not only when the user opens the session.
//! - **A waiting prompt** can be changed with `Editor::change`. What the user sends then says
//!   [what it replaces](Outgoing::replaces). The draft stays as it is meanwhile. Tell the editor
//!   with `Editor::set_waiting` which prompts are waiting, because the agent can get one that the
//!   user is still changing.
//!
//! Keys that mean nothing to the editor go on to the app, for example Escape without an open list.
//!
//! GPUI ignores dropped files if the last thing the user did was press a key. The editor has its own
//! way around that, see `drop_files`. For files that are dropped next to its text, the app has to do
//! the same if not `Editor::is_dropping`, and can then give them to `Editor::add_files`.

#[cfg(feature = "view")]
mod boundaries;
#[cfg(feature = "view")]
mod clean;
#[cfg(feature = "view")]
mod code;
mod content;
#[cfg(feature = "view")]
mod desk;
#[cfg(feature = "view")]
mod device;
#[cfg(feature = "view")]
mod document;
#[cfg(feature = "view")]
mod field;
#[cfg(feature = "view")]
mod fragment;
#[cfg(feature = "view")]
mod history;
#[cfg(feature = "view")]
mod html;
#[cfg(feature = "view")]
mod images;
#[cfg(feature = "view")]
mod layout;
#[cfg(feature = "view")]
mod lists;
#[cfg(feature = "view")]
mod markdown;
#[cfg(feature = "view")]
mod suggest;
#[cfg(all(test, feature = "view"))]
mod testing;
#[cfg(feature = "view")]
mod text;
#[cfg(feature = "view")]
mod view;

pub use content::{Draft, File, Image, Outgoing, Part, Prompt, Session};
#[cfg(feature = "view")]
pub use field::Event;
#[cfg(feature = "view")]
pub use suggest::{Choice, Query, Suggestion, Trigger};
#[cfg(feature = "view")]
pub use view::{Editor, IN_USE, copy_image, init, init_for_tests};
