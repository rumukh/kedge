//! What the user can do with a host and its sessions.
//!
//! All of this can be repeated if nobody knows whether it has worked: names and IDs come from
//! here, and the host counts each of them once.

use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{AutomationRemovedAction, AutomationUpdateRequestedAction, StateAction},
    commands::{
        ContentEncoding, ResourceListResult, ResourceReadParams, ResourceReadResult,
        ResourceResolveResult, ResourceType, RunAutomationParams,
    },
    common::{ROOT_RESOURCE_URI, Uri},
    errors::{
        ahp_error_codes::{CONFLICT, NOT_FOUND, SESSION_ALREADY_EXISTS, SESSION_NOT_FOUND},
        json_rpc_error_codes::{INTERNAL_ERROR, METHOD_NOT_FOUND},
    },
    state::{AutomationDefinitionPatch, Message, ModelSelection, PendingMessageKind},
};
use jiff::Timestamp;
use sepulkit_core::id::PromptId;
use sepulkit_editor::{Part, Prompt};
use sepulkit_link::{
    automations::{AUTOMATIONS, CHANGE_AUTOMATION, ChangeAutomation},
    changes::{Changes, Summary, UNDO, Undid},
    choices::{CHOOSE, Choose, What},
    client::Failure,
    devices::{
        CHANGE_DEVICE, ChangeDevice, DEVICES, PAIR, PairingCode, REMOVE_DEVICE, RemoveDevice,
        Rights, STOP_PAIRING, StartPairing, StopPairing, TakenBack,
    },
    extension::{
        self, ALLOW_ALL, AllowAll, Along, BackgroundOutput, DeleteSession, FindFiles, FoundFiles,
        FoundText, GoesAlong, HOST, ImportSessions, MoveSession, ReadBackground, ReadImage,
        SmallerImage, StartSignIn, StillTrusted, StopBackground, TrustFolder, UseModel,
    },
    files,
    remote::key::DeviceId,
    versions::{
        DECIDE_CHANGE, DecideChange, Decision, LOOK_FOR_UPDATE, LatestRelease, UPDATE,
        UpdateSepulkit, Updated, WINDOW_WORKS, WindowWorks,
    },
};
use sepulkit_transcript::{
    contents::{Read, whole_text},
    gallery::{self, Order},
    undo,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::sleep;
use uuid::Uuid;

use crate::{
    folder::{self, Folder},
    host::Said,
    link::Link,
    mentions, words,
};

/// How long to wait before something is sent again that the host couldn't save.
const PAUSES: [Duration; 4] = [
    Duration::from_millis(300),
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(10),
];

/// How many bytes come at once of something large, see [`Work::read_all`]. The next piece is larger if this one
/// was quick, and smaller if it was slow.
const FIRST_PIECE: u64 = 256 * 1024;
const SMALLEST_PIECE: u64 = 32 * 1024;
const LARGEST_PIECE: u64 = 1024 * 1024;
const QUICK: Duration = Duration::from_millis(100);
const SLOW: Duration = Duration::from_millis(400);

/// In bytes. All of it has to be in memory.
const MOST_TO_READ: u64 = 100_000_000;

/// When a prompt should reach the agent, if it's working.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// Before it starts anything else.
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

    pub fn other(self) -> Self {
        match self {
            Self::Now => Self::Later,
            Self::Later => Self::Now,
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

/// What has come of it if somebody wanted to take something back.
#[derive(Debug)]
pub struct Undone {
    pub answer: Undid,
    /// The new list of that turn. `None` if nothing has changed, or if the turn is still running.
    pub list: Option<NewList>,
}

#[derive(Debug)]
pub struct NewList {
    pub read: Read,
    /// `None` if it couldn't be loaded. Whoever wants to see it has to try that again.
    pub content: Option<ResourceReadResult>,
    /// What it says about the turn.
    pub summary: Option<Summary>,
}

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
    /// connection broke. Without a folder, it's a chat.
    pub async fn create(&self, session: &str, folder: Option<&str>) -> Done {
        let mut params = json!({ "channel": session });
        if let Some(folder) = folder {
            params["workingDirectories"] = json!([folder]);
        }
        match self.request::<Value>("createSession", params).await {
            Err(failure) if failure.code() == Some(SESSION_ALREADY_EXISTS) => Ok(()),
            done => done.map(drop),
        }
    }

    /// `with_folders` are the ones of chats that go along with everything in them, because the user knows that.
    pub async fn delete(&self, session: &str, with_folders: Vec<Uri>) -> Done {
        let extra = extension::to_meta(&DeleteSession { with_folders });
        let params = json!({ "channel": session, "_meta": extra });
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

    /// Whether a session can go without a folder there. An older host would take the user's home folder for that.
    pub async fn has_chats(&self) -> Result<bool, Failure> {
        // That's the one thing that it doesn't know.
        match self.goes_along(Vec::new()).await {
            Err(failure) if failure.code() == Some(METHOD_NOT_FOUND) => Ok(false),
            asked => asked.map(|_| true),
        }
    }

    /// What would be deleted together with these sessions.
    pub async fn goes_along(&self, sessions: Vec<Uri>) -> Result<Along, Failure> {
        let params = GoesAlong {
            channel: ROOT_RESOURCE_URI.into(),
            sessions,
        };
        self.request(extension::GOES_ALONG, params).await
    }

    /// From now on, the agent works in this folder. Without one, it's a chat. Only while it isn't working.
    pub async fn move_session(&self, session: &str, folder: Option<Uri>) -> Done {
        let params = MoveSession {
            channel: session.to_owned(),
            folder,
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

/// Automations.
impl Link {
    /// Starts one now, whatever its times say. If there's no connection, it doesn't start later either: by then,
    /// nobody expects it any more, and it costs something.
    pub async fn run_automation(&self, automation: &str) -> Done {
        let params = RunAutomationParams {
            channel: AUTOMATIONS.into(),
            automation: automation.to_owned(),
            request_id: Uuid::now_v7().to_string(),
            meta: None,
        };
        let done = self.request_now::<Value>("runAutomation", params).await;
        done.map(drop)
    }

    /// If it gets another command that looks first, that one looks right away, and nothing has changed if
    /// it doesn't work.
    pub async fn change_automation(
        &self,
        automation: &str,
        changes: AutomationDefinitionPatch,
    ) -> Done {
        let resource = automation.to_owned();
        let update = AutomationUpdateRequestedAction { resource, changes };
        let update = StateAction::AutomationUpdateRequested(Box::new(update));
        self.with_automations(update).await
    }

    pub async fn remove_automation(&self, automation: &str) -> Done {
        let resource = automation.to_owned();
        let removed = StateAction::AutomationRemoved(AutomationRemovedAction { resource });
        self.with_automations(removed).await
    }

    async fn with_automations(&self, action: StateAction) -> Done {
        let params = ChangeAutomation {
            channel: AUTOMATIONS.into(),
            action,
            // The user wants it, and not an agent.
            session: None,
            work: None,
            call: None,
        };
        let done = self.request::<Value>(CHANGE_AUTOMATION, params).await;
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

    /// Copies the files of a prompt that are only [on this device](sepulkit_editor::File::is_here), and
    /// tells the agent where they are now. `tell` gets the name of each one.
    ///
    /// A prompt with the same `id` always has them in the same places. So if it's sent again after a restart,
    /// it's still the same for the host, which may have it already.
    ///
    /// The error is for the user.
    pub async fn bring_files(
        &self,
        session: &str,
        id: PromptId,
        prompt: &mut Prompt,
        mut tell: impl FnMut(&str),
    ) -> Result<(), String> {
        let files = prompt.parts.iter_mut().filter_map(|part| match part {
            Part::File(file) if file.is_here => Some(file),
            _ => None,
        });
        for (number, file) in (1..).zip(files) {
            tell(&file.label);
            let id = Uuid::from_u128(id.0.as_u128().wrapping_add(number));
            let there = self.add_file(session, Path::new(&file.path), id);
            let there = there.await?;
            let path = folder::path_of(&there);
            file.path = path.ok_or("The host has the file, but says strange things about it.")?;
            file.is_here = false;
        }
        Ok(())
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

    /// Stops this in the background, or everything that goes on there. It takes a moment to end.
    pub async fn stop_background(&self, chat: &str, id: Option<String>) -> Done {
        let params = StopBackground {
            channel: chat.to_owned(),
            id,
            by_agent: false,
        };
        let done = self.request::<Value>(extension::STOP_BACKGROUND, params);
        done.await.map(drop)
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

    /// Takes back something that an agent has done, or puts it back again. Nobody wants that to happen hours later, so
    /// this doesn't wait for a connection.
    pub async fn undo(
        &self,
        order: &undo::Order,
        session: &str,
        chat: &str,
    ) -> Result<Undone, Failure> {
        let wish = order.params(session.to_owned());
        let answer: Undid = self.request_now(UNDO, wish).await?;
        let Undid::Done {
            list: Some(list), ..
        } = &answer
        else {
            return Ok(Undone { answer, list: None });
        };
        let read = Read::whole(list, None);
        let params = read.params(chat.to_owned());
        // It's done, also if this doesn't work.
        let content: Option<ResourceReadResult> =
            self.request_now("resourceRead", params).await.ok();
        let text = content.as_ref().and_then(|it| whole_text(it).ok());
        let changes = text.and_then(|it| serde_json::from_str::<Changes>(&it).ok());
        let list = NewList {
            read,
            content,
            summary: changes.and_then(|it| it.summary),
        };
        Ok(Undone {
            answer,
            list: Some(list),
        })
    }

    /// All of a content that isn't text, such as a recording. It comes in pieces, because everything else on
    /// the same connection waits for one of them at most. If there's no connection, this doesn't wait for one:
    /// when it's back, nobody expects it any more. The error is for the user.
    pub async fn read_all(&self, mut read: Read, chat: Uri) -> Result<Vec<u8>, String> {
        let mut content = Vec::new();
        let mut length = FIRST_PIECE;
        loop {
            (read.position, read.length) = (Some(content.len() as u64), Some(length));
            let start = Instant::now();
            let params = read.params_of_bytes(chat.clone());
            let answer = self.request_now::<ResourceReadResult>("resourceRead", params);
            let answer = answer.await.map_err(|failure| match failure {
                // What these say is about changes.
                Failure::Away | Failure::Lost => "There's no connection at the moment.".to_owned(),
                failure => failure.to_string(),
            })?;
            let piece = gallery::content(&answer).ok_or("What came is damaged.")?;
            // Without a size, it's all of it.
            let Some(size) = answer.size.and_then(|size| u64::try_from(size).ok()) else {
                return Ok(piece);
            };
            if size > MOST_TO_READ {
                return Err(format!(
                    "With {}, it's too large for that.",
                    words::size(size)
                ));
            }
            let is_empty = piece.is_empty();
            content.extend(piece);
            if content.len() as u64 >= size {
                return Ok(content);
            }
            if is_empty {
                return Err("The end is missing.".into());
            }
            length = match start.elapsed() {
                time if time < QUICK => (length * 2).min(LARGEST_PIECE),
                time if time > SLOW => (length / 2).max(SMALLEST_PIECE),
                _ => length,
            };
        }
    }

    /// The latest lines of something in the background.
    pub async fn read_background(&self, chat: &str, id: &str) -> Result<String, Failure> {
        let params = ReadBackground {
            channel: chat.to_owned(),
            id: id.to_owned(),
        };
        let output = self.request::<BackgroundOutput>(extension::READ_BACKGROUND, params);
        Ok(output.await?.text)
    }

    /// An image for a conversation. If the host `is_far`, only as many pixels come as anybody can see,
    /// because all of a screenshot can take seconds on a slow line.
    pub async fn read_image(
        &self,
        order: Order,
        chat: Uri,
        is_far: bool,
    ) -> Result<ResourceReadResult, Failure> {
        if is_far {
            let params = ReadImage {
                channel: chat.clone(),
                uri: order.read.uri.clone(),
                width: order.most.0,
                height: order.most.1,
            };
            let smaller = self.request::<SmallerImage>(extension::READ_IMAGE, params);
            match smaller.await {
                // An older version of Sepulkit runs there.
                Err(failure) if failure.code() == Some(METHOD_NOT_FOUND) => {}
                smaller => {
                    return smaller.map(|image| ResourceReadResult {
                        data: image.data,
                        encoding: ContentEncoding::Base64,
                        content_type: Some(image.content_type),
                        size: None,
                    });
                }
            }
        }
        self.read(order.params(chat)).await
    }

    /// What fits to this text in a folder of the host. If it isn't complete, there may be more the
    /// next time.
    pub async fn find_files(
        &self,
        folder: &str,
        text: &str,
        most: u32,
    ) -> Result<FoundFiles, Failure> {
        let params = FindFiles {
            channel: HOST.into(),
            folder: folder.to_owned(),
            text: text.to_owned(),
            most,
        };
        self.request(extension::FIND_FILES, params).await
    }

    /// What was said in all conversations there, with up to so many of them. If that isn't complete, there may
    /// be more the next time. Without a connection, this doesn't wait for the next one.
    pub async fn find_text(&self, text: &str, most: u32) -> Result<FoundText, Failure> {
        let params = mentions::params(text, most);
        self.request_now(extension::FIND_TEXT, params).await
    }

    /// The names of the folders in a folder of the host.
    pub async fn folders_in(&self, folder: &str) -> Result<Vec<String>, NoFolder> {
        let params = json!({ "channel": HOST, "uri": folder });
        let list: ResourceListResult = self.request("resourceList", params).await?;
        let folders = list.entries.into_iter();
        let folders = folders.filter(|entry| entry.r#type == "directory");
        Ok(folders.map(|entry| entry.name).collect())
    }

    /// The true name of a folder of the host, without links.
    pub async fn find_folder(&self, folder: &str) -> Result<Uri, NoFolder> {
        let params = json!({ "channel": HOST, "uri": folder });
        let found: ResourceResolveResult = self.request("resourceResolve", params).await?;
        match found.r#type == ResourceType::Directory {
            true => Ok(found.uri),
            false => Err(NoFolder::File),
        }
    }
}

/// Why something isn't a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoFolder {
    Nothing,
    File,
    /// Nobody could find out, for this reason.
    Unknown(String),
}

impl From<Failure> for NoFolder {
    fn from(failure: Failure) -> Self {
        match failure.code() {
            Some(NOT_FOUND) => Self::Nothing,
            _ => Self::Unknown(failure.to_string()),
        }
    }
}

/// The same as [`Link::find_folder`] for this computer, also if its host isn't there yet. Blocks.
pub fn find_folder_here(folder: &str) -> Result<Uri, NoFolder> {
    let path = files::path(folder).ok_or(NoFolder::Nothing)?;
    match files::real_path(&path) {
        Ok(real) if real.is_dir() => Ok(files::uri(&real)),
        Ok(_) => Err(NoFolder::File),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(NoFolder::Nothing),
        Err(error) => Err(NoFolder::Unknown(words::problem(&error))),
    }
}

/// The host itself.
impl Link {
    /// Whether agents may work in this folder without asking. If they may, that only counts now: hours
    /// later, nobody expects it any more, and maybe the user has said something else by then.
    pub async fn trust(
        &self,
        folder: &Folder,
        trusted: bool,
    ) -> Result<Option<StillTrusted>, Failure> {
        let params = trust(folder, trusted);
        match trusted {
            true => self.request_now(extension::TRUST_FOLDER, params).await,
            false => self.request(extension::TRUST_FOLDER, params).await,
        }
    }

    /// Tells the host already before the first prompt of a new session that the user trusts its folder.
    /// If it can't hear that now, that's fine, because [the prompt](Self::trust_with_prompt) brings it
    /// along.
    pub async fn trust_before_prompt(&self, folder: &Folder) -> Done {
        match self.trust(folder, true).await {
            Err(Failure::Away | Failure::Lost) => Ok(()),
            done => done.map(drop),
        }
    }

    /// The same together with the first prompt. This waits for a connection, like the prompt. The user
    /// sees that one waiting, and can take it back.
    pub async fn trust_with_prompt(&self, folder: &Folder) -> Done {
        let params = trust(folder, true);
        let done = self.request::<Value>(extension::TRUST_FOLDER, params).await;
        done.map(drop)
    }

    /// Whether the host does something by itself that costs something.
    pub async fn choose(&self, what: What, is_on: bool) -> Done {
        let params = Choose {
            channel: HOST.into(),
            what,
            choice: is_on.into(),
        };
        self.request::<Value>(CHOOSE, params).await.map(drop)
    }

    /// Whether nothing asks the user in a session or in the runs of an automation, or with [`HOST`] in all sessions.
    /// See [`ALLOW_ALL`]. `allows` is what they want, and `said` is how to say it.
    pub async fn allow_all(&self, channel: &str, allows: bool, said: Said) -> Done {
        let params = AllowAll {
            channel: channel.to_owned(),
            on: said.allows_all,
            call: None,
            for_all_runs: said.for_all_runs,
        };
        self.say_allow_all(allows, params).await
    }

    /// The same for a session, as a yes to the question about this call. If somebody has answered that in
    /// the meantime, nothing changes.
    pub async fn answer_allow_all(&self, session: &str, call: String, said: Said) -> Done {
        let params = AllowAll {
            channel: session.to_owned(),
            on: said.allows_all,
            call: Some(call),
            for_all_runs: said.for_all_runs,
        };
        self.say_allow_all(true, params).await
    }

    async fn say_allow_all(&self, allows: bool, params: AllowAll) -> Done {
        let done = match allows {
            // Hours later, nobody expects any more that everything is allowed.
            true => self.request_now::<Value>(ALLOW_ALL, params).await,
            false => self.request(ALLOW_ALL, params).await,
        };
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

    /// Says how it should go on with another version of Sepulkit that waits.
    pub async fn decide_change(&self, id: Uuid, decision: Decision) -> Done {
        let params = DecideChange {
            channel: HOST.into(),
            id,
            decision,
        };
        self.request::<Value>(DECIDE_CHANGE, params).await.map(drop)
    }

    /// Whether there's a later release of Sepulkit for that device.
    pub async fn look_for_update(&self) -> Result<LatestRelease, Failure> {
        let channel: Uri = HOST.into();
        let params = json!({ "channel": channel });
        self.request(LOOK_FOR_UPDATE, params).await
    }

    /// Lets the device change to the latest release. Returns when it has, and when the window knows
    /// that.
    pub async fn update_sepulkit(&self) -> Result<Updated, Failure> {
        let params = UpdateSepulkit {
            channel: HOST.into(),
            id: Uuid::now_v7(),
            anyway: false,
            at_once: false,
        };
        let updated = self.request(UPDATE, params).await;
        self.arrived().await;
        updated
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

/// The devices that get in there.
impl Link {
    /// Whoever has this code gets in. An older one isn't good any more.
    pub async fn make_code(&self, rights: Rights) -> Result<PairingCode, Failure> {
        let channel = DEVICES.into();
        self.request(PAIR, StartPairing { channel, rights }).await
    }

    pub async fn take_code_back(&self, id: &str) -> Done {
        let params = StopPairing {
            channel: DEVICES.into(),
            id: id.to_owned(),
        };
        self.request::<Value>(STOP_PAIRING, params).await.map(drop)
    }

    /// What it's called, or what it may do. Without one of them, that stays as it is. Returns what
    /// had to end because it may do less now. If it may do more, that only counts now, like
    /// [trust](Self::trust).
    pub async fn change_guest(
        &self,
        device: DeviceId,
        name: Option<String>,
        rights: Option<Rights>,
    ) -> Result<Option<TakenBack>, Failure> {
        let params = ChangeDevice {
            channel: DEVICES.into(),
            device,
            name,
            rights,
        };
        match rights {
            Some(Rights::Full) => self.request_now(CHANGE_DEVICE, params).await,
            Some(Rights::ViewOnly) | None => self.request(CHANGE_DEVICE, params).await,
        }
    }

    /// Returns what had to end because of that.
    pub async fn lock_out(&self, device: DeviceId) -> Result<Option<TakenBack>, Failure> {
        let channel = DEVICES.into();
        self.request(REMOVE_DEVICE, RemoveDevice { channel, device })
            .await
    }
}

/// What the user hears after [`Link::trust`]. If they still trust a folder because of another one, that's not
/// what they wanted, although it has worked.
pub fn as_wanted(trust: Result<Option<StillTrusted>, Failure>) -> Result<(), String> {
    match trust {
        Ok(None) => Ok(()),
        Ok(Some(still)) => Err(still.words()),
        Err(failure) => Err(failure.to_string()),
    }
}

fn trust(folder: &Folder, trusted: bool) -> TrustFolder {
    TrustFolder {
        channel: HOST.into(),
        folder: folder.as_str().to_owned(),
        trusted,
    }
}

/// Why one of the files of a prompt can't go to another device, if that's clear already. Blocks.
pub fn obstacle_in(prompt: &Prompt) -> Option<String> {
    prompt.parts.iter().find_map(|part| {
        let Part::File(file) = part else { return None };
        let info = file.is_here.then(|| fs::metadata(&file.path))?;
        match info {
            Ok(info) if info.is_file() => None,
            Ok(_) => Some(format!(
                "{} is a folder. Only files can go to another device.",
                file.path
            )),
            Err(_) => Some(format!("{} isn't there any more.", file.path)),
        }
    })
}

#[cfg(test)]
mod tests {
    use ahp_types::messages::JsonRpcError;
    use sepulkit_editor::File;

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
    fn only_a_folder_is_one() {
        let folder = tempfile::tempdir().unwrap();
        let find = |path: &Path| find_folder_here(&files::uri(path));
        let real = files::real_path(folder.path()).unwrap();
        assert_eq!(find(folder.path()), Ok(files::uri(&real)));
        let file = folder.path().join("a.txt");
        assert_eq!(find(&file), Err(NoFolder::Nothing));
        fs::write(&file, "a").unwrap();
        assert_eq!(find(&file), Err(NoFolder::File));
    }

    #[test]
    fn only_files_can_go_to_another_device() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.txt");
        fs::write(&path, "a").unwrap();
        let prompt = |path: &Path, is_here: bool| Prompt {
            parts: vec![Part::File(File {
                path: path.to_string_lossy().into_owned(),
                label: "a".into(),
                is_here,
            })],
        };
        assert_eq!(obstacle_in(&prompt(&path, true)), None);
        let problem = obstacle_in(&prompt(folder.path(), true)).unwrap();
        assert!(problem.contains("is a folder"), "{problem}");
        fs::remove_file(&path).unwrap();
        let problem = obstacle_in(&prompt(&path, true)).unwrap();
        assert!(problem.ends_with("isn't there any more."), "{problem}");
        // Those on the other device are none of our business.
        assert_eq!(obstacle_in(&prompt(&path, false)), None);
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
