//! What the user can do with a host and its sessions.
//!
//! All of this can be repeated if nobody knows whether it has worked: names and IDs come from
//! here, and the host counts each of them once.

use std::{path::Path, time::Duration};

use ahp_types::{
    actions::StateAction,
    commands::{ResourceReadParams, ResourceReadResult},
    common::Uri,
    errors::{
        ahp_error_codes::{CONFLICT, SESSION_ALREADY_EXISTS, SESSION_NOT_FOUND},
        json_rpc_error_codes::INTERNAL_ERROR,
    },
    state::{Message, ModelSelection, PendingMessageKind},
};
use jiff::Timestamp;
use kedge_link::{
    client::Failure,
    extension::{self, HOST, ImportSessions, MoveSession, StartSignIn, TrustFolder, UseModel},
    files,
    versions::{DECIDE_CHANGE, DecideChange, Decision, WINDOW_WORKS, WindowWorks},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::sleep;
use uuid::Uuid;

use crate::link::Link;

/// How long to wait before something is sent again that the host couldn't save.
const PAUSES: [Duration; 4] = [
    Duration::from_millis(300),
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(10),
];

/// When a prompt should reach the agent, if it's working.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// At its next step.
    #[default]
    Now,
    /// When it's done.
    Later,
}

impl When {
    pub fn of(kind: Option<PendingMessageKind>) -> Self {
        match kind {
            Some(PendingMessageKind::Steering) => Self::Now,
            _ => Self::Later,
        }
    }

    fn kind(self) -> PendingMessageKind {
        match self {
            Self::Now => PendingMessageKind::Steering,
            Self::Later => PendingMessageKind::Queued,
        }
    }
}

fn action(action: Value) -> StateAction {
    // It would be a mistake in here, and the host refuses what it doesn't know.
    serde_json::from_value(action.clone()).unwrap_or(StateAction::Unknown(action))
}

type Done = Result<(), Failure>;

/// Goes on with something until the host has saved it or doesn't want it. Tells `trouble` why that
/// takes a while.
///
/// If the host can't save it, maybe it has done so all the same, or does it as soon as there's
/// space on the disk again. So it isn't certain that the host doesn't have it.
pub async fn insist<F: Future<Output = Done>>(
    mut work: impl FnMut() -> F,
    mut trouble: impl FnMut(String),
) -> Done {
    let mut pauses = PAUSES.into_iter();
    let mut pause = PAUSES[0];
    loop {
        match work().await {
            Err(failure) if failure.code() == Some(INTERNAL_ERROR) => {
                trouble(failure.to_string());
                pause = pauses.next().unwrap_or(pause);
                sleep(pause).await;
            }
            done => return done,
        }
    }
}

/// Sessions.
impl Link {
    /// It's fine if there's one with this name already. This may have created it before the
    /// connection broke.
    pub async fn create(&self, session: &str, folder: &Path) -> Done {
        let folder = files::uri(folder);
        let params = json!({ "channel": session, "workingDirectories": [folder] });
        match self.request::<Value>("createSession", params).await {
            Err(failure) if failure.code() == Some(SESSION_ALREADY_EXISTS) => Ok(()),
            done => done.map(drop),
        }
    }

    pub async fn delete(&self, session: &str) -> Done {
        let params = json!({ "channel": session });
        match self.request::<Value>("disposeSession", params).await {
            Err(failure) if failure.code() == Some(SESSION_NOT_FOUND) => Ok(()),
            done => done.map(drop),
        }
    }

    pub async fn rename(&self, session: &str, title: &str) -> Done {
        let change = json!({ "type": "session/titleChanged", "title": title });
        self.dispatch(session, &action(change)).await.map(drop)
    }

    pub async fn archive(&self, session: &str, is_archived: bool) -> Done {
        let change = json!({ "type": "session/isArchivedChanged", "isArchived": is_archived });
        self.dispatch(session, &action(change)).await.map(drop)
    }

    pub async fn mark_read(&self, session: &str, is_read: bool) -> Done {
        let change = json!({ "type": "session/isReadChanged", "isRead": is_read });
        self.dispatch(session, &action(change)).await.map(drop)
    }

    /// From now on, the agent works in this folder. Only while it isn't working.
    pub async fn move_session(&self, session: &str, folder: &Path) -> Done {
        let params = MoveSession {
            channel: session.to_owned(),
            folder: files::uri(folder),
        };
        let done = self.request::<Value>(extension::MOVE_SESSION, params).await;
        done.map(drop)
    }

    /// Counts from the next question to the model on. For [`HOST`], it's the model of new
    /// sessions.
    pub async fn use_model(&self, channel: &str, model: ModelSelection) -> Done {
        let channel = channel.to_owned();
        let params = UseModel { channel, model };
        let done = self.request::<Value>(extension::USE_MODEL, params).await;
        done.map(drop)
    }
}

/// Prompts.
impl Link {
    pub async fn prompt(&self, chat: &str, id: &str, message: &Message, when: When) -> Done {
        // If the agent isn't working, both start a turn.
        let prompt = action(match when {
            When::Now => json!({
                "type": "chat/pendingMessageSet",
                "kind": when.kind(),
                "id": id,
                "message": message,
            }),
            When::Later => json!({
                "type": "chat/turnStarted",
                "turnId": id,
                "startedAt": Timestamp::now().to_string(),
                "message": message,
            }),
        });
        self.dispatch(chat, &prompt).await.map(drop)
    }

    /// Changes a waiting prompt, or when the agent gets it.
    pub async fn change_waiting(
        &self,
        chat: &str,
        id: &str,
        message: &Message,
        when: When,
    ) -> Done {
        let change = json!({
            "type": "chat/pendingMessageSet",
            "kind": when.kind(),
            "id": id,
            "message": message,
        });
        self.dispatch(chat, &action(change)).await.map(drop)
    }

    pub async fn remove_waiting(&self, chat: &str, id: &str, when: When) -> Done {
        let change = json!({
            "type": "chat/pendingMessageRemoved",
            "kind": when.kind(),
            "id": id,
        });
        self.dispatch(chat, &action(change)).await.map(drop)
    }

    pub async fn order_waiting(&self, chat: &str, order: Vec<String>) -> Done {
        let change = json!({ "type": "chat/queuedMessagesReordered", "order": order });
        self.dispatch(chat, &action(change)).await.map(drop)
    }

    /// Starts a prompt that waits although the agent isn't working.
    pub async fn start_waiting(&self, chat: &str, id: &str, message: Message) -> Done {
        let change = json!({
            "type": "chat/turnStarted",
            "turnId": id,
            "queuedMessageId": id,
            "startedAt": Timestamp::now().to_string(),
            "message": message,
        });
        self.dispatch(chat, &action(change)).await.map(drop)
    }

    pub async fn stop(&self, chat: &str, turn: &str) -> Done {
        let change = json!({ "type": "chat/turnCancelled", "turnId": turn, "duration": 0 });
        self.dispatch(chat, &action(change)).await.map(drop)
    }
}

/// Contents.
impl Link {
    /// The turns before the ones that are known. They come as a change of the chat.
    pub async fn load_older(&self, chat: &str, cursor: &str) -> Done {
        let params = json!({ "channel": chat, "cursor": cursor });
        match self.request::<Value>("fetchTurns", params).await {
            // The host was restarted. By now, there's another cursor.
            Err(failure) if failure.code() == Some(CONFLICT) => Ok(()),
            done => done.map(drop),
        }
    }

    pub async fn read(&self, params: ResourceReadParams) -> Result<ResourceReadResult, Failure> {
        self.request("resourceRead", params).await
    }
}

/// The host itself.
impl Link {
    pub async fn trust(&self, folder: &Path, trusted: bool) -> Done {
        let params = TrustFolder {
            channel: HOST.into(),
            folder: folder.to_string_lossy().into_owned(),
            trusted,
        };
        let done = self.request::<Value>(extension::TRUST_FOLDER, params).await;
        done.map(drop)
    }

    /// How it goes on is in the state of the host.
    pub async fn sign_in(&self, plain_text: Option<bool>) -> Done {
        let params = StartSignIn {
            channel: HOST.into(),
            plain_text,
        };
        self.request::<Value>(extension::SIGN_IN, params)
            .await
            .map(drop)
    }

    /// Looks whether other programs have recorded anything new. The list shows it as soon as it's
    /// there. This returns when everything is imported, which can take minutes.
    pub async fn look_for_sessions(&self) -> Done {
        let params = ImportSessions {
            channel: HOST.into(),
            all: false,
        };
        let done = self.request::<Value>(extension::IMPORT, params).await;
        done.map(drop)
    }

    pub async fn sign_out(&self) -> Done {
        self.ask_host(extension::SIGN_OUT).await
    }

    /// Agents go on when a host starts again.
    pub async fn stop_host(&self) -> Done {
        self.ask_host(extension::STOP_HOST).await
    }

    /// Says how it should go on with another version of Kedge that waits.
    pub async fn decide_change(&self, id: Uuid, decision: Decision) -> Done {
        let params = DecideChange {
            channel: HOST.into(),
            id,
            decision,
        };
        self.request::<Value>(DECIDE_CHANGE, params).await.map(drop)
    }

    /// The window of this version shows a chat.
    pub async fn window_works(&self, version: &str) -> Done {
        let params = WindowWorks {
            channel: HOST.into(),
            version: version.to_owned(),
        };
        self.request::<Value>(WINDOW_WORKS, params).await.map(drop)
    }

    async fn ask_host(&self, method: &str) -> Done {
        let channel: Uri = HOST.into();
        let params = json!({ "channel": channel });
        self.request::<Value>(method, params).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use ahp_types::messages::JsonRpcError;

    use super::*;

    fn refused(code: i32) -> Failure {
        Failure::Refused(JsonRpcError {
            code,
            message: "The disk is full.".into(),
            data: None,
        })
    }

    #[tokio::test]
    async fn a_full_disk_is_no_reason_to_give_up() {
        let mut answers = vec![Ok(()), Err(refused(INTERNAL_ERROR))];
        let mut heard = Vec::new();
        let done = insist(
            || std::future::ready(answers.pop().expect("it goes on after the end")),
            |problem| heard.push(problem),
        );
        done.await.unwrap();
        assert_eq!(heard, ["The disk is full."]);
    }

    #[tokio::test]
    async fn a_refusal_is_the_last_word() {
        let mut count = 0;
        let done = insist(
            || {
                count += 1;
                std::future::ready(Err(refused(CONFLICT)))
            },
            |_| panic!("nobody has to wait"),
        );
        let failure = done.await.unwrap_err();
        assert_eq!(failure.code(), Some(CONFLICT));
        assert_eq!(count, 1);
    }

    #[test]
    fn the_host_knows_every_action() {
        let is_known = |change: Value| !matches!(action(change), StateAction::Unknown(_));
        let message = json!({ "text": "a", "origin": { "kind": "user" } });
        assert!(is_known(
            json!({ "type": "session/titleChanged", "title": "a" })
        ));
        assert!(is_known(
            json!({ "type": "session/isArchivedChanged", "isArchived": true })
        ));
        assert!(is_known(
            json!({ "type": "session/isReadChanged", "isRead": false })
        ));
        assert!(is_known(
            json!({ "type": "chat/queuedMessagesReordered", "order": ["a"] })
        ));
        assert!(is_known(
            json!({ "type": "chat/turnCancelled", "turnId": "a", "duration": 0 })
        ));
        for when in [When::Now, When::Later] {
            assert!(is_known(json!({
                "type": "chat/pendingMessageSet", "kind": when.kind(), "id": "a",
                "message": message,
            })));
            assert_eq!(When::of(Some(when.kind())), when);
        }
        assert!(is_known(json!({
            "type": "chat/turnStarted", "turnId": "a", "queuedMessageId": "a",
            "startedAt": Timestamp::now().to_string(), "message": message,
        })));
    }
}
