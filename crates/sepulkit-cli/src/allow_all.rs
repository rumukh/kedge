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

/// For a session or an automation with this address, or for all sessions. `on` is only `None` for one, and
/// means that it's as if nobody had said anything about it. Returns when it's saved.
pub async fn change(link: &mut Link, one: Option<&str>, on: Option<bool>) -> Result<()> {
    check(link)?;
    let params = AllowAll {
        channel: one.unwrap_or(HOST).to_owned(),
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

/// How it is in this session. `command` says how to switch it `on` or `off`, for example `/allow-all on`.
pub fn describe(link: &Link, talk: &Talk, command: impl Fn(&str) -> String) -> String {
    let extra = work::extra_of(link, talk);
    let place = match (extra.for_all_runs, extra.allows_all) {
        (true, Some(_)) => "in the runs of this automation",
        (true, None) => "in the runs of this automation, like in all other sessions",
        (false, Some(_)) => "in this session",
        (false, None) => "in this session, like in all others",
    };
    describe_in(link.host().allows_all_in(&extra), place, command)
}

/// The same for all runs of the automation with this name.
pub fn describe_runs(allows_all: bool, name: &str, command: impl Fn(&str) -> String) -> String {
    describe_in(allows_all, &format!("in the runs of \"{name}\""), command)
}

fn describe_in(allows_all: bool, place: &str, command: impl Fn(&str) -> String) -> String {
    let (off, on) = (command("off"), command("on"));
    match allows_all {
        true => format!("Nothing asks you before a call {place}. `{off}` changes that."),
        false => {
            format!("The agent asks you before some of its calls {place}. `{on}` changes that.")
        }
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
