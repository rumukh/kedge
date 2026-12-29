//! The loop: saves each step before acting on it and keeps credentials fresh.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use std::{fmt, io};

use crate::convo::{Api, Conversation, Item, Reply, Step, next_step};
use crate::secret::Secret;
use crate::tools::{ToolSpec, Tools};
use crate::wire::{CallError, Request, Thinking};

/// Where and how to call one model. Only the names of headers may be printed.
#[derive(Clone, Debug)]
pub struct Endpoint {
    pub api: Api,
    pub base_url: String,
    pub headers: Vec<(String, Secret)>,
    pub expires_at: Option<SystemTime>,
}

/// Gets a fresh endpoint. The real one asks the Copilot runtime and starts it if needed.
pub trait EndpointSource {
    async fn fetch(&self, model: &str) -> Result<Endpoint, String>;
}

/// Performs one call and returns the finished reply.
pub trait Model {
    async fn call(&self, endpoint: &Endpoint, request: &Request<'_>) -> Result<Reply, CallError>;
}

#[derive(Debug)]
pub enum AgentError {
    Storage(io::Error),
    /// No usable credential, and none could be fetched.
    Access(String),
    Call(CallError),
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(error) => write!(f, "couldn't save the conversation: {error}"),
            Self::Access(reason) => write!(f, "couldn't get access to the model: {reason}"),
            Self::Call(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for AgentError {}

impl From<io::Error> for AgentError {
    fn from(error: io::Error) -> Self {
        Self::Storage(error)
    }
}

/// Holds the current endpoint of each model and replaces it shortly before it expires.
pub struct Access<S> {
    source: S,
    margin: Duration,
    held: Mutex<HashMap<String, Endpoint>>,
}

impl<S: EndpointSource> Access<S> {
    pub fn new(source: S, margin: Duration) -> Self {
        Self {
            source,
            margin,
            held: Mutex::default(),
        }
    }

    pub async fn endpoint(&self, model: &str, now: SystemTime) -> Result<Endpoint, AgentError> {
        let held = self.held.lock().expect("endpoint lock").get(model).cloned();
        let lasts_until = |time: SystemTime| {
            held.clone()
                .filter(|held| held.expires_at.is_none_or(|expiry| expiry > time))
        };
        if let Some(endpoint) = lasts_until(now + self.margin) {
            return Ok(endpoint);
        }
        match self.renew(model).await {
            Ok(endpoint) => Ok(endpoint),
            // The runtime may be down. What we hold still works until it really expires.
            Err(error) => lasts_until(now).ok_or(error),
        }
    }

    pub async fn renew(&self, model: &str) -> Result<Endpoint, AgentError> {
        let endpoint = self.source.fetch(model).await.map_err(AgentError::Access)?;
        self.held
            .lock()
            .expect("endpoint lock")
            .insert(model.to_owned(), endpoint.clone());
        Ok(endpoint)
    }
}

/// What stays the same for a whole stretch of the conversation.
#[derive(Clone)]
pub struct Settings {
    pub model: String,
    pub system: String,
    pub tools: Vec<ToolSpec>,
    pub thinking: Thinking,
    pub max_output: u32,
    pub cache_key: String,
}

pub struct Agent<'a, S, M> {
    pub access: &'a Access<S>,
    pub model: &'a M,
    pub tools: &'a Tools,
}

const TEMPORARY_FAILURES_ALLOWED: u32 = 3;

impl<S: EndpointSource, M: Model> Agent<'_, S, M> {
    /// Continues from whatever was saved until the model has nothing more to do.
    pub async fn run(
        &self,
        conversation: &mut Conversation,
        settings: &Settings,
    ) -> Result<(), AgentError> {
        while self.step(conversation, settings).await? {}
        Ok(())
    }

    /// Does the next thing. Returns false if there is nothing left to do.
    pub async fn step(
        &self,
        conversation: &mut Conversation,
        settings: &Settings,
    ) -> Result<bool, AgentError> {
        match next_step(conversation.items()) {
            Step::Done => return Ok(false),
            Step::AskModel => {
                let reply = self.ask(conversation.items(), settings).await?;
                conversation.append(Item::Reply(reply))?;
            }
            Step::RunTool(call) => {
                let call = call.clone();
                conversation.append(Item::ToolStarted {
                    id: call.id.clone(),
                })?;
                let result = self.tools.run(&call);
                conversation.append(Item::ToolResult {
                    id: call.id,
                    is_error: result.is_err(),
                    output: result.unwrap_or_else(|error| error),
                })?;
            }
            Step::OutcomeUnknown(call) => {
                let id = call.id.clone();
                conversation.append(Item::ToolResult {
                    id,
                    is_error: true,
                    output: "Outcome unknown, check before repeating.".into(),
                })?;
            }
        }
        Ok(true)
    }
    async fn ask(&self, items: &[Item], settings: &Settings) -> Result<Reply, AgentError> {
        let request = Request {
            model: &settings.model,
            system: &settings.system,
            tools: &settings.tools,
            items,
            thinking: &settings.thinking,
            max_output: settings.max_output,
            cache_key: &settings.cache_key,
        };
        let mut renewed = false;
        let mut failures = 0;
        loop {
            let endpoint = self
                .access
                .endpoint(&settings.model, SystemTime::now())
                .await?;
            match self.model.call(&endpoint, &request).await {
                Ok(reply) => return Ok(reply),
                Err(CallError::Rejected { .. }) if !renewed => {
                    renewed = true;
                    self.access.renew(&settings.model).await?;
                }
                Err(error) if error.is_temporary() && failures < TEMPORARY_FAILURES_ALLOWED => {
                    failures += 1;
                    tokio::time::sleep(Duration::from_secs(1 << failures)).await;
                }
                Err(error) => return Err(AgentError::Call(error)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeSet, VecDeque};

    use super::*;
    use crate::convo::{Origin, Usage};

    /// Gives out credentials that last ten minutes, until it has no more to give.
    struct Runtime {
        left: Cell<u32>,
        start: SystemTime,
    }

    impl EndpointSource for &Runtime {
        async fn fetch(&self, _model: &str) -> Result<Endpoint, String> {
            let left = self
                .left
                .get()
                .checked_sub(1)
                .ok_or("the runtime is gone")?;
            self.left.set(left);
            Ok(Endpoint {
                api: Api::Messages,
                base_url: String::new(),
                headers: Vec::new(),
                expires_at: Some(self.start + minutes(10)),
            })
        }
    }

    struct Script(RefCell<VecDeque<Result<Reply, CallError>>>);

    impl Model for Script {
        async fn call(&self, _: &Endpoint, _: &Request<'_>) -> Result<Reply, CallError> {
            self.0.borrow_mut().pop_front().expect("a call too many")
        }
    }

    fn minutes(count: u64) -> Duration {
        Duration::from_secs(count * 60)
    }

    fn runtime(fetches: u32) -> Runtime {
        Runtime {
            left: Cell::new(fetches),
            start: SystemTime::now(),
        }
    }

    fn rejected() -> Result<Reply, CallError> {
        Err(CallError::from_status(401, String::new()))
    }

    fn answer() -> Result<Reply, CallError> {
        Ok(Reply {
            origin: Origin {
                model: "m".into(),
                api: Api::Messages,
            },
            text: "done".into(),
            tool_calls: Vec::new(),
            native: Vec::new(),
            stop: "end_turn".into(),
            usage: Usage::default(),
            ignored: BTreeSet::new(),
        })
    }

    #[tokio::test]
    async fn credentials_are_renewed_before_they_expire() {
        let runtime = runtime(2);
        let access = Access::new(&runtime, minutes(2));
        for (minute, left) in [(0, 1), (7, 1), (9, 0)] {
            let now = runtime.start + minutes(minute);
            access.endpoint("m", now).await.unwrap();
            assert_eq!(runtime.left.get(), left, "minute {minute}");
        }
    }

    #[tokio::test]
    async fn a_dead_runtime_matters_only_once_the_credential_expires() {
        let runtime = runtime(1);
        let access = Access::new(&runtime, minutes(2));
        for (minute, works) in [(0, true), (9, true), (11, false)] {
            let now = runtime.start + minutes(minute);
            let endpoint = access.endpoint("m", now).await;
            assert_eq!(endpoint.is_ok(), works, "minute {minute}");
        }
    }

    #[tokio::test]
    async fn a_refused_credential_is_renewed_once() {
        for (script, succeeds) in [
            (vec![rejected(), answer()], true),
            (vec![rejected(), rejected()], false),
        ] {
            let runtime = runtime(5);
            let path = std::env::temp_dir().join(format!(
                "sepulkit-agent-{}-{succeeds}.jsonl",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&path);
            let mut conversation = Conversation::open(&path).unwrap();
            conversation
                .append(Item::Prompt { text: "go".into() })
                .unwrap();
            let agent = Agent {
                access: &Access::new(&runtime, minutes(2)),
                model: &Script(RefCell::new(script.into())),
                tools: &Tools::new(std::env::temp_dir()),
            };
            let settings = Settings {
                model: "m".into(),
                system: String::new(),
                tools: Vec::new(),
                thinking: Thinking::Off,
                max_output: 100,
                cache_key: String::new(),
            };

            let result = agent.run(&mut conversation, &settings).await;

            assert_eq!(result.is_ok(), succeeds, "{result:?}");
            assert_eq!(runtime.left.get(), 3);
            drop(conversation);
            std::fs::remove_file(&path).unwrap();
        }
    }
}
