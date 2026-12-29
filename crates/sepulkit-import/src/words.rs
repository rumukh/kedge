//! Everything that the import itself says to users and models.

use crate::Totals;

/// The name of the program that all of this comes from.
pub(crate) const COPILOT: &str = "GitHub Copilot";

/// The longest title that's made from a prompt, in characters.
const LONGEST_TITLE: usize = 60;

/// The title of a session. Without one, it's the start of the first prompt.
pub(crate) fn title(title: &str, first_words: Option<&str>, copy: u32) -> String {
    let title = match (title.trim(), first_words) {
        ("", Some(words)) => match words.char_indices().nth(LONGEST_TITLE) {
            Some((end, _)) => {
                let start = &words[..end];
                let start = start.rsplit_once(' ').map_or(start, |(words, _)| words);
                format!("{}…", start.trim_end())
            }
            None => words.to_owned(),
        },
        (title, _) => title.to_owned(),
    };
    match copy {
        0 => title,
        _ => format!("{title} (from Copilot)"),
    }
}

/// The name of what the user has left behind by going back to an earlier prompt.
pub(crate) const LEFT: &str = "Before going back";

/// The same for a sub-agent that was at work then.
pub(crate) fn before_going_back(title: &str) -> String {
    format!("{title} (before going back)")
}

/// Tells the model who has written a prompt, if it wasn't the user.
pub(crate) fn sender(kind: &str, name: Option<&str>) -> String {
    match (kind, name) {
        ("agent", Some(name)) => format!("[From another agent, \"{name}\":]"),
        ("agent", None) => "[From another agent:]".into(),
        ("automation", _) => "[From an automation:]".into(),
        _ => "[Not written by the user:]".into(),
    }
}

/// Stands for the prompt of a turn whose beginning isn't there yet.
pub(crate) const BEGINNING_MISSING: &str =
    "The beginning of this turn follows when the import is done.";

/// The same for its middle.
pub(crate) const MIDDLE_MISSING: &str = "The middle of this turn follows when the import is done.";

/// The name of a sub-agent that nobody has named.
pub(crate) const AGENT: &str = "Sub-agent";

pub(crate) const GO_ON: &str = "Copilot told the agent to go on, because it wasn't done yet.";

pub(crate) const WENT_ON: &str = "The agent went on by itself.";

pub(crate) const EMPTY: &str = "(An empty message.)";

pub(crate) const INTERRUPTED: &str = "Copilot was closed while the agent was working on this.";

pub(crate) const STILL_WORKING: &str = "The agent was still working on this in Copilot when Sepulkit \
     looked. Whatever it did after that is missing here.";

pub(crate) const STOPPED_CALL: &str = "The user stopped this before it was finished.";

pub(crate) const RUNNING_CALL: &str = "This was still running in Copilot when Sepulkit looked.";

pub(crate) const LOST_CALL: &str = "Outcome unknown: Copilot has no result for this. It may have \
     been done completely, partly or not at all.";

pub(crate) const NO_OUTPUT: &str = "(No output.)";

pub(crate) const MISSING_IMAGE: &str = "[An image was here, but Copilot hasn't kept it.]";

/// The name of an image that has none.
pub(crate) const IMAGE: &str = "Image";

pub(crate) fn missing(totals: &Totals) -> Option<String> {
    let parts = [
        (
            totals.images_missing,
            "an image that Copilot hasn't kept",
            "images that Copilot hasn't kept",
        ),
        (
            totals.unreadable,
            "an entry that can't be read",
            "entries that can't be read",
        ),
        (
            totals.surprises,
            "a detail that Sepulkit doesn't know",
            "details that Sepulkit doesn't know",
        ),
    ];
    let parts = parts
        .into_iter()
        .filter_map(|(count, one, more)| match count {
            0 => None,
            1 => Some(one.to_owned()),
            count => Some(format!("{count} {more}")),
        });
    let parts: Vec<String> = parts.collect();
    (!parts.is_empty()).then(|| format!("Missing: {}.", parts.join(", ")))
}

/// What Copilot has put into the conversation without showing it to the user. For the list of
/// what's left out.
pub(crate) const HIDDEN: &str = "hidden messages";

pub(crate) fn other_file(media_type: &str) -> String {
    match media_type {
        "" => "[A file was here.]".into(),
        media_type => format!("[A file was here ({media_type}).]"),
    }
}

/// The same words as for attachments in Sepulkit itself.
pub(crate) fn attached(name: &str, url: Option<&str>, text: Option<&str>) -> String {
    let url = url.map(|url| format!(" ({url})")).unwrap_or_default();
    let text = text.map(|text| format!(":\n{text}")).unwrap_or_default();
    format!("Attached: {name}{url}{text}")
}

pub(crate) const CLEARED: &str = "The conversation was cleared here, so nothing before it counts.";

pub(crate) fn cleared(first_message: &str) -> String {
    let mut text = CLEARED.to_owned();
    if !first_message.trim().is_empty() {
        text += &format!(" It started again with this:\n\n{first_message}");
    }
    text
}

/// Notifications are wrapped in tags for the model.
pub(crate) fn without_tags(text: &str) -> &str {
    let inner = text.trim().strip_prefix("<system_notification>");
    let inner = inner.and_then(|text| text.strip_suffix("</system_notification>"));
    inner.map_or(text, str::trim)
}
