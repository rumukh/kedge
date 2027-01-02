//! What supervisor, hosts and clients tell each other.
//!
//! They talk over a pipe of their own, next to the one of the host. Every message is a line of
//! JSON. The two sides can be from different versions, so these may only grow: whoever doesn't know
//! a message ignores it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::{Outcome, Process, Request, State, Version, or_default};

/// In the environment of a host that a supervisor has started: the name for this run of it. Such a
/// host never touches a session before the supervisor wants it to. So if nobody remembers it any
/// more, it can't get in the way of another one.
///
/// A host without this was started by somebody else, and works without a supervisor.
pub const INSTANCE: &str = "SEPULKIT_INSTANCE";

/// In the environment of a supervisor that a host has started, because it couldn't find any. If the user has ended
/// everything before this one gets its turn, nobody needs it.
pub const BY_HOST: &str = "SEPULKIT_BY_HOST";

/// In the environment of a host that doesn't start from the folder of its version: that folder.
pub const VERSION_FOLDER: &str = "SEPULKIT_VERSION_FOLDER";

/// Tells a host that its version is new here. So it finds out whether everything works before it
/// says that it's ready.
pub const NEW: &str = "--new";

/// The exit code of a host that can't run here, whatever version it is. For example because the
/// disk is full or the folder belongs to another user.
pub const CANT_RUN_HERE: i32 = 4;

/// Where a host with this [`INSTANCE`] writes why it can't do its work. Whoever has started it
/// deletes that.
pub fn start_problem(logs: &Path, instance: Uuid) -> PathBuf {
    logs.join(format!("host-{instance}.txt"))
}

/// Where the supervisor of a folder listens. `pipe` is the one of the host.
pub fn pipe(pipe: &Path) -> PathBuf {
    let mut name = pipe.as_os_str().to_owned();
    name.push("-supervisor");
    name.into()
}

/// What a host is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// Waits for [`Order::TakeOver`]. If it can take over commands, it does so from now on.
    Ready,
    TakingOver,
    /// Clients can connect, and agents work.
    Serving,
    /// Nothing new starts, but something is still running.
    Pausing,
    /// Everything is saved, and nothing runs any more that has to end with this host. What its
    /// [`Heir`] can take may go on.
    Paused,
    /// It can't do its work, for this reason. If it did before, it can still hand over.
    Failed(String),
    /// Also stands for anything that only a newer version knows.
    #[default]
    #[serde(other)]
    Starting,
}

/// To the supervisor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ToSupervisor {
    // From a host.
    /// Always its first message.
    Hello {
        instance: Uuid,
        /// The folder with its programs.
        folder: PathBuf,
        process: Process,
        #[serde(deserialize_with = "or_default")]
        phase: Phase,
        /// See [`Self::Proven`].
        #[serde(default)]
        is_proven: bool,
        /// Where this host takes over the commands of another one, from [`Phase::Ready`] on. `None`
        /// if it can't do that. If this is the same for all hosts, only a [new](NEW) one may use it:
        /// an old host that crashes starts again while the next one is already waiting.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        takes_commands: Option<PathBuf>,
    },
    Now {
        #[serde(deserialize_with = "or_default")]
        phase: Phase,
    },
    /// The answer to a [`ToHost::Ping`]. It comes from a thread of its own, also while everything
    /// else in the host is stuck.
    Pong {
        number: u64,
        /// How long ago the threads that serve clients were free for the last time, in milliseconds.
        free: u64,
        /// What they're busy with.
        #[serde(default)]
        doing: Option<String>,
    },
    /// An agent or the user wants another version. Said again after each reconnect until the
    /// [outcome](ToHost::Ended) is known. The ID makes sure that it counts once.
    Change { request: Request },
    /// The user doesn't want this change after all. Only counts before the old host had to end.
    CallOff { id: Uuid },
    /// Everything that a new version has to prove works: the agent goes on, and so does the window.
    Proven,
    /// The user wants the host to end, and no other one should start.
    Leaving,

    // From a client.
    /// Answered with [`ToClient::Status`].
    Status,
    /// Back to an earlier version. Answered like a request for a change.
    Back {
        id: Uuid,
        /// The version before, if there's no name.
        #[serde(default)]
        to: Option<String>,
        /// See [`Request::at_once`].
        #[serde(default)]
        at_once: bool,
    },
    /// The window of this version doesn't work, for this reason. Said again until the version is
    /// out.
    WindowFailed {
        id: Uuid,
        version: Version,
        problem: String,
    },
    /// The programs of the first version are now also those of the second one, which stays as it is.
    Kept { version: Version, copy: Version },
    /// Ends the host and the supervisor.
    Stop,
    /// From a supervisor that takes over from this one: it's ready. When the answer comes, this one
    /// has let go of everything.
    Successor { process: Process, version: Version },
    #[serde(other)]
    Unknown,
}

/// What a host should do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Order {
    /// Opens the sessions and lets clients in. The version is on probation, unless the host is
    /// [trusted](ToHost::Trusted).
    TakeOver,
    /// Starts nothing new, and says when nothing runs any more that its [`Heir`] can't take.
    Pause,
    /// There's no change after all.
    GoOn,
    /// Gives what's running to its [`Heir`] or stops it, closes everything and ends.
    End,
}

/// The host that comes next. Commands can go on there, so nobody has to wait for them or to stop
/// them. How they get there is up to the two hosts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Heir {
    pub instance: Uuid,
    pub process: Process,
    /// Where it takes them over, see [`ToSupervisor::Hello`].
    pub pipe: PathBuf,
}

/// To a host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ToHost {
    /// Always the first message.
    Welcome {
        /// Whether the system starts the supervisor again when it's gone. Otherwise, the host does.
        is_service: bool,
    },
    /// All of these can come twice, because a supervisor that was started again says them again.
    Do {
        order: Order,
        /// Comes with [`Order::Pause`] and [`Order::End`] if there's one. Whatever a newer version
        /// makes of this, the order has to arrive.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "or_default"
        )]
        heir: Option<Heir>,
    },
    Ping {
        number: u64,
    },
    /// How a change has ended.
    Ended {
        outcome: Outcome,
    },
    /// There's no probation, or it's over. From now on, this version may save things that older ones
    /// don't know.
    Trusted,
    #[serde(other)]
    Unknown,
}

/// To a client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ToClient {
    Status {
        state: Box<State>,
        supervisor: Process,
        /// What the host is doing. `None` if there's none at the moment.
        #[serde(default, deserialize_with = "or_default")]
        host: Option<Phase>,
        /// Why there's no host, as far as that's known.
        #[serde(default)]
        problem: Option<String>,
        /// How long ago the supervisor has looked after everything for the last time, in
        /// milliseconds. The answer comes from a thread of its own, also if the rest is stuck.
        #[serde(default)]
        age: u64,
    },
    /// It's done, or it will be.
    Accepted,
    Refused {
        problem: String,
    },
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_version_can_say_more() {
        let read = |text: &str| serde_json::from_str::<ToSupervisor>(text).unwrap();
        assert_eq!(
            read(r#"{"type":"dream","of":"sheep"}"#),
            ToSupervisor::Unknown
        );
        let now = read(r#"{"type":"now","phase":"dreaming","deep":true}"#);
        let phase = Phase::Starting;
        assert_eq!(now, ToSupervisor::Now { phase });
        // Also if it has more to say about that.
        let now = read(r#"{"type":"now","phase":{"dreaming":{"of":"sheep"}}}"#);
        let phase = Phase::Starting;
        assert_eq!(now, ToSupervisor::Now { phase });
        let failed = ToSupervisor::Now {
            phase: Phase::Failed("No disk.".into()),
        };
        let text = serde_json::to_string(&failed).unwrap();
        assert_eq!(text, r#"{"type":"now","phase":{"failed":"No disk."}}"#);
        assert_eq!(read(&text), failed);
        let read = |text: &str| serde_json::from_str::<ToHost>(text).unwrap();
        assert_eq!(read(r#"{"type":"sing"}"#), ToHost::Unknown);
        let end = ToHost::Do {
            order: Order::End,
            heir: None,
        };
        let text = r#"{"type":"do","order":"end","heir":{"name":"Eve"}}"#;
        assert_eq!(read(text), end);
        // Without one, it's what older hosts know.
        let text = serde_json::to_string(&end).unwrap();
        assert_eq!(text, r#"{"type":"do","order":"end"}"#);
    }
}
