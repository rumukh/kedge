//! The web: a search, and pages as text. `sepulkit web` does both.
//!
//! The host asks the search, because it takes the user's sign-in. It never reads a page itself: strangers
//! have written that, and whatever is wrong with it should only end a single command. So a client gets
//! pages on its own. If it wants one that another device should get, the host there starts `sepulkit web`.

use ahp_types::common::Uri;
use serde::{Deserialize, Serialize};

/// A request to [`HOST`](crate::extension::HOST) with [`SearchWeb`], answered with [`Found`].
pub const SEARCH_WEB: &str = "x-sepulkit/searchWeb";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchWeb {
    pub channel: Uri,
    /// Best a whole one, with up to 1,000 characters.
    pub question: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    /// The best one first.
    pub pages: Vec<FoundPage>,
    /// What the search says if it isn't a list of pages. Nobody has promised that it's always one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundPage {
    pub title: String,
    pub address: String,
    /// The day when the page was changed, such as `2026-12-30`. Often, nobody knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<String>,
    /// The day when the search has read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<String>,
    /// The passages that fit to the question.
    pub text: String,
}

/// A request to [`HOST`](crate::extension::HOST) with [`OpenPage`], answered with [`Page`]. It's for
/// devices that want to see what the host's computer sees, for example at `localhost`.
pub const OPEN_PAGE: &str = "x-sepulkit/openPage";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenPage {
    pub channel: Uri,
    pub address: String,
    /// Also what's around the text, such as navigation.
    #[serde(default)]
    pub all: bool,
}

/// A page as text. If it was HTML, that's Markdown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    /// Where it really was. The one that somebody asked for may have led there.
    pub address: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub text: String,
    /// Why the end of it isn't there, for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<String>,
}
