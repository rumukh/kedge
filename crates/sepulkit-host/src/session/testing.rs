//! A session whose host has nothing else to do, for tests of what happens in here. It has no clients and no
//! tools, and the only model always says the same.

use std::{
    sync::{Arc, mpsc::Receiver},
    time::Duration,
};

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use sepulkit_core::{
    agent::{Delivery, Input, Limits, Prompt},
    id::{PromptId, SessionId},
    message::{AssistantMessage, AssistantPart, Author, Part, StopReason, UserMessage},
    model::{MakeWay, ModelError, ModelInfo, ModelProvider, ModelRequest, ReplyEvent, ReplyStream},
};
use sepulkit_instructions::UserFolders;
use sepulkit_link::web;
use sepulkit_store::{NewSession, Store};
use sepulkit_tools::{Hidden, Tools};
use serde_json::Value;
use tempfile::TempDir;
use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;

use super::{Job, now, open::Open};
use crate::{
    Account, FORGET, KEEP_CONTENT, LINGER, LOOK_AT_CLOCK, OVERTIME, PATIENCE, Parts, Programs,
    SILENCE, Search, SignedIn, User,
    choices::Choices,
    devices::Devices,
    handover::Handover,
    host::{Found, Host},
    sessions::Inbox,
    settings::{Remembered, Settings},
};

/// How long its agent waits before it [starts a turn](Limits::gather) about something in the background.
pub const GATHER: Duration = Duration::from_millis(200);

pub struct Testing {
    pub open: Open,
    /// What would come back to its thread.
    jobs: Receiver<Job>,
    _work: Runtime,
    _folder: TempDir,
}

impl Testing {
    pub fn new() -> Self {
        let mut work = Builder::new_multi_thread();
        let work = work.worker_threads(1).enable_all().build().unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let folder = temporary.path();
        let stop = CancellationToken::new();
        let tools = Tools::new(Vec::new()).unwrap();
        let (settings, remembered) = (Settings::careful(), Remembered::open(folder).unwrap());
        remembered
            .change(|memory| memory.models = vec![model()])
            .unwrap();
        let found = Found {
            choices: Choices::open(folder, &settings, &remembered, false),
            settings,
            store: Store::open(folder, Duration::ZERO).unwrap(),
            remembered,
            devices: Devices::open(folder, work.handle().clone(), stop.clone()).unwrap(),
            handover: Handover::new(folder, folder, None, PATIENCE),
            hidden: Hidden::default(),
        };
        let parts = Parts {
            models: Arc::new(Nothing),
            sources: Vec::new(),
            offers: Vec::new(),
            account: Arc::new(Nothing),
            search: Arc::new(Nothing),
            first_use: "",
            tools: Vec::new(),
            ongoing: tools.ongoing().clone(),
            locks: tools.locks().clone(),
            shell: "none",
            programs: Programs {
                engine: folder.join("engine"),
                builder: folder.join("builder"),
                app: None,
            },
            access: tools.access(),
            commands: tools.commands(),
            clock: Box::new(jiff::Timestamp::now),
            look_at_clock: LOOK_AT_CLOCK,
            user_folders: UserFolders {
                sepulkit: folder.to_owned(),
                copilot: None,
                shared: None,
            },
            copilot: None,
            protect: Box::new(|_| {}),
            warm_up: Box::new(|| {}),
            clean: Box::new(|| {}),
            limits: Limits {
                gather: GATHER,
                ..Limits::default()
            },
            linger: LINGER,
            patience: PATIENCE,
            forget: FORGET,
            silence: SILENCE,
            overtime: OVERTIME,
            keep_content: KEEP_CONTENT,
        };
        let host = Host::new(folder, found, parts, (work.handle().clone(), stop)).unwrap();
        let host = Arc::new(host);
        let new = NewSession {
            id: SessionId::new(),
            title: String::new(),
            folder: folder.to_owned(),
            model: host.default_model().unwrap(),
        };
        let agent = host.store.create(new, host.setup(None), now()).unwrap();
        let (reports, jobs) = Inbox::new();
        let mut open = Open::new(host, agent, reports).unwrap();
        open.look_at_change();
        Self {
            open,
            jobs,
            _work: work,
            _folder: temporary,
        }
    }

    /// A turn of the user, up to its end.
    pub fn turn(&mut self) -> PromptId {
        self.turn_of(prompt(Author::User, Delivery::Queue))
    }

    pub fn turn_of(&mut self, prompt: Prompt) -> PromptId {
        let id = prompt.id;
        assert!(self.open.pass_on(Input::Prompt(prompt)).is_ok());
        self.finish();
        id
    }

    /// Up to the end of the running turn.
    pub fn finish(&mut self) {
        while self.open.agent.agent().turn().is_some() {
            let job = self.jobs.recv_timeout(Duration::from_secs(20));
            if let Job::Report(input) = job.expect("the model answers") {
                self.open.report(input);
            }
        }
    }
}

pub fn prompt(author: Author, delivery: Delivery) -> Prompt {
    Prompt {
        id: PromptId::new(),
        message: UserMessage {
            author,
            parts: vec![Part::Text("Something.".into())],
        },
        delivery,
        model: None,
        extra: Value::Null,
        work: None,
        from_agent: false,
        by: None,
        ended: None,
        silent: None,
        missing: None,
    }
}

fn model() -> ModelInfo {
    ModelInfo {
        id: "m".into(),
        name: "M".into(),
        vendor: "v".into(),
        max_input_tokens: 100_000,
        max_output_tokens: 10_000,
        max_request_bytes: None,
        efforts: Vec::new(),
        accepts_images: false,
        accepts_audio: false,
        price_step: None,
        cache_minutes: None,
        cache_minutes_from_start: None,
        cache_renews: false,
        short_cache_minutes: None,
        new_effort_price: None,
        cache_prices: None,
        token_prices: None,
    }
}

/// Nobody is signed in, nothing can be found, and the model has nothing to say either.
struct Nothing;

#[async_trait]
impl ModelProvider for Nothing {
    async fn models(&self) -> Result<Vec<ModelInfo>, ModelError> {
        Ok(vec![model()])
    }

    async fn reply(&self, request: ModelRequest, _: MakeWay) -> Result<ReplyStream, ModelError> {
        let reply = AssistantMessage {
            model: request.model,
            parts: vec![AssistantPart::Text("Nothing.".into())],
            native: None,
            stop: StopReason::EndTurn,
            usage: None,
        };
        Ok(stream::iter([Ok(ReplyEvent::Finished(reply.into()))]).boxed())
    }
}

#[async_trait]
impl Account for Nothing {
    async fn find(&self) -> Result<Option<SignedIn>, String> {
        Ok(None)
    }

    async fn sign_in(&self, _: &mut dyn User) -> Result<SignedIn, String> {
        Err("Nobody can sign in.".into())
    }

    async fn sign_out(&self) -> Result<bool, String> {
        Ok(false)
    }
}

#[async_trait]
impl Search for Nothing {
    async fn find(&self, _: &str) -> Result<web::Found, String> {
        Ok(web::Found::default())
    }
}
