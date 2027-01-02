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

use crate::link::{Link, Result, Talk};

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

/// The same for this file. `FILE:LINE` is only about one of its changes.
pub fn about(wish: &Undo, file: &str) -> Result<Undo> {
    let (file, line) = match file.rsplit_once(':') {
        // `C:\a.txt` has one, too.
        Some((name, line)) if !wish.puts_back && !line.contains(['/', '\\']) => {
            let number = line.parse();
            let problem = |_| format!("\"{line}\" isn't the number of a line.");
            (name, Some(number.map_err(problem)?))
        }
        _ => (file, None),
    };
    Ok(Undo {
        file: file.into(),
        line,
        ..wish.clone()
    })
}

/// Takes back what an agent has done in a file, or puts it back again.
pub async fn undo(link: &mut Link, wish: &Undo) -> Result<Undid> {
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
