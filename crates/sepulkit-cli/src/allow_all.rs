//! Whether anything asks the user before a call, see [`ALLOW_ALL`].

use sepulkit_link::extension::{ALLOW_ALL, AllowAll, HOST};
use serde_json::Value;

use crate::{
    link::{Link, Result, Talk},
    work::{self, only_for_users},
};

/// Whether nothing asks them in all sessions where they haven't said anything else.
pub fn for_all(link: &Link) -> Result<bool> {
    let too_old = || match link.there() {
        Some(device) => format!("The Sepulkit on {device} is too old for that."),
        None => "The host is too old for that.".into(),
    };
    link.host().allows_all.ok_or_else(too_old)
}

/// Whether this can be changed from here. Whoever creates a session for it asks this first, so that no
/// empty one is left.
pub fn check(link: &Link) -> Result<()> {
    only_for_users()?;
    for_all(link).map(drop)
}

/// For one session, or for all of them. `None` is only for one, and means that it's like all others
/// again. Returns when it's saved.
pub async fn change(link: &mut Link, talk: Option<&Talk>, on: Option<bool>) -> Result<()> {
    check(link)?;
    let params = AllowAll {
        channel: talk.map_or_else(|| HOST.into(), |talk| talk.session.clone()),
        on,
        call: None,
    };
    let done = match on {
        Some(false) => link.request::<Value>(ALLOW_ALL, params).await,
        // The user may have said something else by the time that there's a connection again.
        _ => link.request_now(ALLOW_ALL, params).await,
    };
    done.map(drop)
}

/// How it is in this session. `command` changes it, for example `/allow-all`.
pub fn describe(link: &Link, talk: &Talk, command: &str) -> String {
    let extra = work::extra_of(link, talk);
    let all = match extra.allows_all {
        Some(_) => "",
        None => ", like in all others",
    };
    match link.host().allows_all_in(&extra) {
        true => format!(
            "Nothing asks you before a call in this session{all}. `{command} off` changes that."
        ),
        false => format!(
            "The agent asks you before some of its calls in this session{all}. `{command} on` changes \
             that."
        ),
    }
}

/// The same for all sessions.
pub fn describe_all(link: &Link, command: &str) -> Result<String> {
    Ok(match for_all(link)? {
        true => format!(
            "Nothing asks you before a call, except in sessions where you've switched that off. \
             `{command} off` changes that."
        ),
        false => format!(
            "The agents ask you before some of their calls, except in sessions where you've allowed \
             everything. `{command} on` changes that."
        ),
    })
}
