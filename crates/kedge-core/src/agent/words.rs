//! Everything Kedge itself says to a model.
//!
//! Changing a text is safe. What was already sent is saved word for word and stays as it was.

use std::path::Path;

use crate::message::{Author, Part, UserMessage};

pub(super) fn note(text: impl Into<String>) -> UserMessage {
    UserMessage {
        author: Author::Kedge,
        parts: vec![Part::Text(text.into())],
    }
}

pub(super) fn lost(read_only: bool) -> String {
    if read_only {
        "Kedge stopped while this was running, so there's no result. It only reads, so you can \
         repeat it."
    } else {
        "Outcome unknown: Kedge stopped while this was running. It may have been done completely, \
         partly or not at all. Check before you repeat it."
    }
    .into()
}

pub(super) const NO_OUTPUT: &str = "(No output.)";

pub(super) const NOT_STARTED: &str = "Not run: the user stopped you first.";

pub(super) const CANCELLED_BY_USER: &str =
    "The user stopped this before it was finished. What's above may be incomplete.";

pub(super) const INTERRUPTED: &str = "Kedge had to stop this before it was finished, to restart \
     itself. What's above may be incomplete. Check what was done before you repeat it.";

pub(super) const UNRESPONSIVE: &str = "Outcome unknown: the user stopped this, but it didn't \
     react. It may still be running.";

pub(super) const CALL_CUT_OFF: &str = "Not run: your reply hit the output limit in the middle of \
     this call. Make it smaller, for example by writing a file in several steps.";

pub(super) const DECLINED: &str = "Not run, because you declined to go on.";

pub(super) const TOOL_IS_GONE: &str = "Not run: this tool isn't available any more.";

pub(super) const APPROVAL_IS_GONE: &str = "Not run: this was approved from a device that isn't \
     allowed to do that any more. If you still need it, make the same call again, so that the user \
     can decide.";

pub(super) fn denied(message: Option<&str>) -> String {
    match message {
        Some(message) => format!("Not run: the user didn't allow it. They say: {message}"),
        None => "Not run: the user didn't allow it.".into(),
    }
}

pub(super) fn broken_arguments(problem: &str) -> String {
    format!("Not run: the arguments aren't a valid JSON object ({problem}).")
}

pub(super) fn unknown_tool<'a>(name: &str, tools: impl Iterator<Item = &'a str>) -> String {
    let tools = tools.collect::<Vec<_>>().join(", ");
    format!("Not run: there's no tool called \"{name}\". You have: {tools}.")
}

pub(super) fn repeating(tool: &str, calls: u32, failing: bool) -> String {
    let what = if failing {
        "and it keeps failing"
    } else {
        "and it won't tell you anything new"
    };
    format!(
        "You've now made the same `{tool}` call {calls} times in a row, {what}. Think about why \
         and try something else. If you can't get any further, tell the user what's in the way."
    )
}

pub(super) const REPLY_CUT_OFF: &str = "Your last reply hit the output limit. Go on where it \
     ended, in smaller steps.";

pub(super) const NO_CALL: &str = "You stopped to call a tool, but there's no call in your last \
     reply. Make it now. If you don't need it any more, finish your answer.";

pub(super) const NO_REPLY: &str = "Your last reply was empty. If there's still something to do, \
     go on. If not, tell the user how it ended.";

pub(super) const STOPPED: &str =
    "The user stopped you here. Don't go on with this unless they ask for it.";

pub(super) const REFUSED: &str = "You declined to go on here. What you had got last was removed \
     from this conversation, so that you can go on with what follows.";

pub(super) const OUTPUT_REFUSED: &str = "[Removed, because you declined to go on after this.]";

pub(super) fn moved(from: &Path, to: &Path) -> String {
    format!(
        "The user has moved this session from {} to {}. Your commands and relative paths start \
         there now. What you know about files in the old folder may be different in the new one.",
        from.display(),
        to.display()
    )
}

pub(super) const NO_IMAGES: &str = "[An image. You can't see images.]";

pub(super) const IMAGE_CLEARED: &str = "[An image was here. It was cleared to save space.]";

pub(super) fn output_cleared(bytes: usize, images: usize) -> String {
    let images = match images {
        0 => String::new(),
        1 => " and an image".into(),
        more => format!(" and {more} images"),
    };
    format!(
        "[{}{images} of old output cleared to save space.]",
        size(bytes)
    )
}

pub(super) fn left_out(bytes: usize) -> String {
    format!("\n[… {} left out to save space …]\n", size(bytes))
}

fn size(bytes: usize) -> String {
    match bytes {
        0..1_000 => format!("{bytes} bytes"),
        _ => format!("{} KB", bytes / 1_000),
    }
}

pub(super) const SUMMARISE: &str = "\
This conversation has become too long. Write a summary that replaces everything up to here. You'll \
go on working with nothing but this summary, the user's latest prompts and your most recent steps.

Don't call any tools, and write only the summary. It has to say:

- What the user wants, including every wish, decision and limit they have named.
- What has been done and found out, with exact file paths, commands, names, numbers and error \
messages.
- What didn't work and why, so that nobody tries it again.
- What's still open, and the next step.

Leave out what can easily be looked up again, such as the content of files.";

/// For a model that hasn't got the conversation itself.
pub(super) fn summarise_told(told: &str) -> String {
    format!(
        "This is what has happened in this conversation so far. Long texts and most outputs are cut \
         or missing.\n\n<conversation>\n{told}\n</conversation>\n\n{SUMMARISE}"
    )
}

pub(super) fn told_prompt(text: &str) -> String {
    format!("The user wrote:\n{text}")
}

pub(super) fn told_note(text: &str) -> String {
    format!("Kedge noted:\n{text}")
}

pub(super) fn told_reply(text: &str) -> String {
    format!("You wrote:\n{text}")
}

/// Without an output, nobody knows what it was.
pub(super) fn told_call(tool: &str, arguments: &str, output: &str, has_failed: bool) -> String {
    let result = match (output, has_failed) {
        ("", false) => String::new(),
        ("", true) => " It failed.".into(),
        (output, false) => format!(" It returned:\n{output}"),
        (output, true) => format!(" It failed:\n{output}"),
    };
    format!("You called `{tool}` with {arguments}.{result}")
}

pub(super) const TOLD_IMAGE: &str = "[An image.]";

pub(super) const TOLD_GAP: &str = "[There was more here, but it's too long.]";

pub(super) fn summary(text: &str) -> String {
    format!(
        "The conversation became too long. This summary replaces its older part. The user's \
         prompts before this message are in their own words.\n\n{text}\n\nThe most recent steps \
         follow unchanged."
    )
}

pub(super) const NO_SUMMARY: &str = "(There's no summary, because writing it failed. Look at the \
     files to find out what has been done.)";

pub(super) const NOTHING_SINCE: &str = "(What came after this summary is missing, because writing \
     a new one failed. Look at the files to find out what has been done since.)";

// What a model gets of a conversation that another program has recorded.

/// Comes before the part that's still there.
pub(super) fn adopted(
    from: &str,
    summary: Option<&str>,
    is_cut: bool,
    has_prompts: bool,
    files: &str,
) -> String {
    let mut text = format!(
        "This conversation began in {from}, and now it goes on in Kedge. You're the same agent, but \
         your tools are different ones. Notes like this one say what the old tools did.{files}"
    );
    if has_prompts {
        text += " The prompts before this message are older ones, in the user's own words.";
    }
    match (summary, is_cut) {
        (Some(summary), _) => {
            text += &format!(
                " This summary replaces everything else from the older part:\n\n{summary}\n\n"
            );
            text += match is_cut {
                true => {
                    "Some of what was done after this summary is missing. Look at the files to find \
                     out about it. The most recent part follows."
                }
                false => "What came after this summary follows.",
            };
        }
        (None, true) => {
            text += " Everything else from the older part is missing, because it was too long. Look \
                     at the files to find out what was done. The most recent part follows.";
        }
        (None, false) => {}
    }
    text
}

pub(super) fn adopted_files(from: &str, folder: &str, names: &[&str]) -> String {
    format!(
        " {from} still keeps files that belong to this conversation in the folder {folder}: {}. \
         Read them if you need them, but don't change anything in there.",
        names.join(", ")
    )
}

pub(super) fn adopted_calls(from: &str, calls: &str) -> String {
    format!("What the tools of {from} did next:\n\n{}", calls.trim_end())
}

/// One of the most recent calls. `has_failed` is `None` if it has no result.
pub(super) fn adopted_call(
    title: &str,
    tool: &str,
    arguments: &str,
    output: &str,
    has_failed: Option<bool>,
) -> String {
    let result = match (output, has_failed) {
        ("", Some(true)) => "It failed.".to_owned(),
        ("", Some(false)) => "It returned nothing.".to_owned(),
        (output, Some(true)) => format!("It failed:\n{output}"),
        (output, Some(false)) => format!("It returned:\n{output}"),
        (output, None) => output.to_owned(),
    };
    format!("- {title}\n`{tool}` with {arguments}\n{result}\n\n")
}

/// An older call. The model can look up again what it needs.
pub(super) fn adopted_old_call(title: &str, is_failure: bool) -> String {
    match is_failure {
        true => format!("- {title} (failed)\n"),
        false => format!("- {title}\n"),
    }
}

pub(super) const ADOPTED_IMAGE: &str = "[An image. It's attached.]";

pub(super) fn adopted_failure(problem: &str) -> String {
    format!("Your work was interrupted here, because something went wrong: {problem}")
}

/// For the log.
pub(super) const REFUSED_AGAIN: &str =
    "The model refused again, maybe because of what it had refused before.";

/// For the user.
pub(super) fn gave_up_repeating(tool: &str, calls: u32) -> String {
    format!("The agent made the same `{tool}` call {calls} times in a row, and it always failed.")
}

/// For the user.
pub(super) const GAVE_UP_CUT_OFF: &str =
    "The model's replies ended too early several times in a row.";
