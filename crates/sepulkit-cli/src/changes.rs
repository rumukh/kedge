//! What an agent has changed, and what was checked since then.

use std::time::Duration;

use ahp_types::{
    commands::ResourceReadResult,
    common::ROOT_RESOURCE_URI,
    state::{ResponsePart, Turn},
};
use sepulkit_link::{
    changes::{Changes, Summary, UNDO, Undid, Undo, latest},
    client::Client,
    extension::{self, NoteExtra},
};
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::{
    link::{Link, Result, Talk},
    work,
};

/// If the host is still looking at the files when a turn ends, somebody waits for it at most this long.
pub const LONGEST_LOOK: Duration = Duration::from_secs(10);

/// What the host says about a turn that has ended. `None` if the agent has only talked.
pub fn summary(turn: &Turn) -> Option<Summary> {
    let mut parts = turn.response_parts.iter().rev();
    parts.find_map(summary_in)
}

pub fn summary_in(part: &ResponsePart) -> Option<Summary> {
    let ResponsePart::SystemNotification(note) = part else {
        return None;
    };
    match extension::from_meta(note.meta.as_ref())? {
        NoteExtra::Changes(summary) => Some(summary),
        _ => None,
    }
}

/// The same as soon as the host knows all of it. `None` if nobody can find it out.
pub async fn look(client: Client, address: String) -> Option<Summary> {
    let params = params(&address);
    let read: ResourceReadResult = client.request("resourceRead", params).await.ok()?;
    let list: Changes = serde_json::from_str(&read.data).ok()?;
    list.summary.filter(|summary| !summary.is_looking)
}

/// The last word about a turn, for whoever waits for its end.
pub async fn settled(link: &Link, summary: Summary) -> Summary {
    if !summary.is_looking {
        return summary;
    }
    let looks = look(link.client(), summary.list.clone());
    let settled = timeout(LONGEST_LOOK, looks).await;
    settled.ok().flatten().unwrap_or(summary)
}

/// What has changed in the last turn of a session, or in all of them up to now.
pub async fn list(
    link: &mut Link,
    talk: &Talk,
    is_whole: bool,
    call: Option<&str>,
) -> Result<Changes> {
    let list = read(link, &latest(talk.id(), is_whole, call)).await?;
    serde_json::from_str(&list).map_err(|_| "This version can't read the list of the host.".into())
}

/// Brings along what was too long for the list.
pub async fn add_differences(link: &mut Link, list: &mut Changes) -> Result<()> {
    let files = list.files.iter_mut().chain(&mut list.others);
    for difference in files.flat_map(|file| &mut file.differences) {
        if let Some(content) = difference.content.take() {
            difference.diff = Some(read(link, &content.uri).await?);
        }
    }
    Ok(())
}

/// Takes back what the agent of this session has done in a file, or puts it back again. `file` can end with `:` and
/// the number of a line.
pub async fn undo(
    link: &mut Link,
    talk: &Talk,
    file: &str,
    puts_back: bool,
    is_sure: bool,
) -> Result<Undid> {
    let own = work::own_session().filter(|_| link.there().is_none());
    let is_own = own.as_ref() == Some(&talk.session);
    if work::is_agent() && !is_own {
        return Err(
            "That's the work of another agent. Only that one can take it back, or the user.".into(),
        );
    }
    let (file, line) = match file.rsplit_once(':') {
        Some((file, line)) if !puts_back && !file.is_empty() => match line.parse() {
            Ok(line) => (file, Some(line)),
            Err(_) => return Err(format!("\"{line}\" isn't the number of a line.")),
        },
        _ => (file, None),
    };
    let wish = Undo {
        channel: talk.session.clone(),
        file: file.into(),
        line,
        puts_back,
        is_sure,
        call: work::own_call()
            .filter(|_| is_own)
            .map(|call| call.to_string()),
        ..Undo::default()
    };
    // Nobody wants this to happen later.
    link.request_now(UNDO, wish).await
}

async fn read(link: &mut Link, address: &str) -> Result<String> {
    let read = link.request::<ResourceReadResult>("resourceRead", params(address));
    read.await.map(|read| read.data)
}

fn params(address: &str) -> Value {
    json!({ "channel": ROOT_RESOURCE_URI, "uri": address })
}
