//! Messages between client, host and supervisor.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientToHost {
    /// Send me everything after this event, and whatever follows.
    Follow { session: String, after: i64 },
    /// The client picks the ID and repeats the message until it's answered.
    Prompt {
        session: String,
        id: String,
        text: String,
    },
    /// Answer to `Undecided`.
    Decide { swap: String, interrupt: bool },
    /// Sent by `sepulkit handover`, from inside a command of that session.
    Handover {
        session: String,
        call: String,
        version: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostToClient {
    Welcome {
        version: String,
        build: String,
        instance: String,
    },
    Event {
        session: String,
        event: Event,
    },
    /// The prompt is saved. `duplicate` means it already was.
    Accepted {
        id: String,
        seq: i64,
        duplicate: bool,
    },
    HandoverSaved {
        swap: String,
    },
    Refused {
        reason: String,
    },
    /// Commands outlast the grace period. The user chooses to wait or to interrupt them.
    Undecided {
        swap: String,
        commands: Vec<RunningCommand>,
    },
    /// This host is about to close. Connect again.
    Leaving,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: i64,
    pub kind: String,
    pub body: Value,
    pub build: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunningCommand {
    pub session: String,
    pub call: String,
    pub command: String,
    pub running_ms: u64,
}

/// What a host is doing. Repeated whenever it connects to a supervisor, so that a restarted one catches up.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Starting,
    /// On standby: started and checked itself, but hasn't touched a session.
    Ready,
    TakingOver,
    Serving,
    Draining,
    /// No step and no command is running, and none will start.
    Drained,
    Unhealthy(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostToSupervisor {
    /// Always the first message.
    Hello {
        instance: String,
        version: String,
        pid: u32,
        phase: Phase,
    },
    Now {
        phase: Phase,
    },
    /// Asks for a handover. Said again after every reconnect until the outcome is known. The ID makes that harmless.
    Handover {
        swap: String,
        version: String,
    },
    /// Returns the time from the ping, and says for how long the main loop has been busy with the same thing and
    /// whether that's the disk.
    Pong {
        sent_ms: u64,
        busy_ms: u64,
        on_disk: bool,
    },
}

/// Every one of these can arrive twice, because a restarted supervisor says them again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SupervisorToHost {
    TakeOver,
    Drain {
        swap: String,
    },
    /// The handover is off. Carry on.
    Resume,
    /// Close everything and exit.
    Release,
    /// How a handover ended.
    Outcome {
        swap: String,
        version: String,
        ok: bool,
        detail: String,
    },
    /// `sent_ms` is on the clock of the supervisor. An answer may be read much later on a busy computer, so
    /// counting from then would make a hang look younger than it is.
    Ping {
        sent_ms: u64,
    },
}
