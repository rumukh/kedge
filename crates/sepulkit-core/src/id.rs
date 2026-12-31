//! Identifiers. All of them sort by creation time.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            /// A new, unique ID.
            #[allow(clippy::new_without_default)]
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }
    };
}

id! {
    /// One conversation with an agent.
    SessionId
}

id! {
    /// One prompt. The client that sends it chooses the ID, so that a prompt sent twice after a
    /// lost connection is accepted once.
    PromptId
}

id! {
    /// One run of a tool. Model servers may reuse their own call IDs, so those can't tell two
    /// runs apart.
    ExecutionId
}

id! {
    /// One request to a model.
    RequestId
}

id! {
    /// The right of another device to do something, from when it gets that until somebody takes it
    /// away. If the device gets it back later, that's another one. The user of this computer needs
    /// none.
    GrantId
}
