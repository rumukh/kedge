//! IDs for things that have other IDs in Copilot.

use sepulkit_core::{blob::BlobId, id::SessionId, time::Timestamp};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Makes IDs from Copilot's. The same thing gets the same ID every time, no matter where in the log
/// someone starts to read. So what was shown before a session was converted is still the same
/// afterwards.
///
/// Like all of Sepulkit's IDs, they sort by time.
pub(crate) struct Names(Sha256);

impl Names {
    /// Two sessions can have events with the same IDs, because a copy keeps them. So these IDs
    /// also depend on the session.
    ///
    /// Kedge was the first name of this project. All IDs still start from it, or everybody's
    /// sessions would be imported once more.
    pub fn new(session: &str) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"kedge import\0");
        hash.update(session);
        Self(hash)
    }

    /// **Never change this,** or sessions can't be imported again.
    pub fn id(&self, at: Timestamp, kind: &str, name: &str) -> Uuid {
        let mut hash = self.0.clone();
        for part in [kind, name] {
            hash.update(b"\0");
            hash.update(part);
        }
        let hash = hash.finalize();
        let mut rest = [0; 10];
        rest.copy_from_slice(&hash[..10]);
        uuid::Builder::from_unix_timestamp_millis(at.0, &rest).into_uuid()
    }

    /// Enough to tell the events of one session apart.
    pub fn short(&self, name: &str) -> u64 {
        // FNV-1a, because this happens for every single event.
        name.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    }
}

/// The name that an image gets in the store.
pub(crate) fn blob_id(content: &[u8]) -> BlobId {
    let hash = Sha256::digest(content);
    BlobId(hash.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The ID that a session of Copilot gets in Sepulkit. Usually it's the same.
///
/// `copy` is for a session that has been continued in both programs. Then what comes from Copilot
/// goes to a copy from there on.
pub(crate) fn session_id(name: &str, copy: u32) -> Uuid {
    match (Uuid::try_parse(name), copy) {
        (Ok(id), 0) => id,
        _ => {
            let hash = Sha256::digest(format!("kedge import\0{name}\0copy {copy}"));
            let mut bytes = [0; 16];
            bytes.copy_from_slice(&hash[..16]);
            uuid::Builder::from_custom_bytes(bytes).into_uuid()
        }
    }
}

/// The one that it has unless the user has gone on with it in both programs.
pub(crate) fn first_id(name: &str) -> SessionId {
    SessionId(session_id(name, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_never_change() {
        let names = Names::new("a");
        let id = names.id(Timestamp(1_800_000_000_000), "turn", "b");
        assert_eq!(id.to_string(), "01a3185c-5000-7a66-8f4f-802e00143869");
        assert_eq!(id, names.id(Timestamp(1_800_000_000_000), "turn", "b"));
        let others = [
            names.id(Timestamp(1_800_000_000_000), "call", "b"),
            names.id(Timestamp(1_800_000_000_000), "turn", "c"),
            Names::new("b").id(Timestamp(1_800_000_000_000), "turn", "b"),
        ];
        assert!(!others.contains(&id));
        assert!(names.id(Timestamp(1_800_000_000_001), "turn", "x") > id);

        let uuid = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
        assert_eq!(session_id(uuid, 0).to_string(), uuid);
        assert_eq!(
            session_id("a", 0).to_string(),
            "cc42e656-b28f-89dc-b649-559f7938092e"
        );
        assert_ne!(session_id(uuid, 1), session_id(uuid, 2));
    }
}
