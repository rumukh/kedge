//! The provider against a local server that replays recorded streams, and against a program that
//! stands in for the Copilot runtime.

mod copilot;
mod failures;
mod hearing;
mod keyed;
#[path = "../shared/logs.rs"]
mod logs;
mod replies;
mod requests;
mod scenario;
mod search;
mod server;
mod sign_in;
mod way;

use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::StreamExt;
use sepulkit_core::{
    blob::{BlobId, Blobs},
    message::{AssistantMessage, Author, Cost, Message, Part, UserMessage},
    model::{
        Asked, CachePrices, Expected, MakeWay, ModelError, ModelErrorKind, ModelInfo,
        ModelProvider, ModelRequest, PriceStep, ReplyEvent, ReplyStream,
    },
    tool::ToolSpec,
};
use sepulkit_models::{Access, Api, Company, Endpoint, Model, Provider};
use serde_json::json;

const APIS: [Api; 3] = [Api::Messages, Api::Responses, Api::ChatCompletions];

/// Gives access to one model for each API, all on the same server.
struct TestAccess {
    url: String,
    /// The current token, and what the next renewals bring.
    tokens: Mutex<VecDeque<Result<&'static str, ModelErrorKind>>>,
    renewals: AtomicUsize,
    /// Whether the models know nothing of what came with the newer ones.
    is_old: bool,
    has_prices: bool,
    price_step: Option<PriceStep>,
    max_request_bytes: Option<u64>,
    /// Where the models are from if that's not Copilot.
    origin: Option<&'static str>,
    company: Option<&'static Company>,
}

impl TestAccess {
    fn new(url: &str) -> Self {
        Self::with_tokens(url, [Ok("gho_first")])
    }

    fn with_tokens(
        url: &str,
        tokens: impl IntoIterator<Item = Result<&'static str, ModelErrorKind>>,
    ) -> Self {
        Self {
            url: url.to_owned(),
            tokens: Mutex::new(tokens.into_iter().collect()),
            renewals: AtomicUsize::new(0),
            is_old: false,
            has_prices: false,
            price_step: None,
            max_request_bytes: None,
            origin: None,
            company: None,
        }
    }

    fn id(&self, api: Api) -> String {
        let name = model_id(api);
        self.origin
            .map_or(name.into(), |origin| format!("{origin}/{name}"))
    }
}

/// The price of a token that costs this many credits for a million of them.
fn credits(count: u64) -> Cost {
    Cost::credits(count * 1_000)
}

fn model_id(api: Api) -> &'static str {
    match api {
        Api::Messages => "claude",
        Api::Responses => "gpt",
        Api::ChatCompletions => "gemini",
    }
}

#[async_trait]
impl Access for TestAccess {
    async fn models(&self) -> Result<Vec<Arc<Model>>, ModelError> {
        let token = self.tokens.lock().unwrap()[0];
        let token = token.map_err(|kind| ModelError {
            kind,
            message: "no token".into(),
            retry_after: None,
        })?;
        let model = |api| {
            let headers = [
                ("Authorization".into(), format!("Bearer {token}")),
                ("X-Initiator".into(), "user".into()),
            ];
            Arc::new(Model {
                info: ModelInfo {
                    id: self.id(api),
                    name: "Test".into(),
                    vendor: "Test".into(),
                    max_input_tokens: 100_000,
                    max_output_tokens: 64_000,
                    max_request_bytes: self.max_request_bytes,
                    efforts: ["none", "low", "medium", "high"].map(String::from).into(),
                    accepts_images: true,
                    accepts_audio: true,
                    price_step: self.price_step,
                    cache_minutes: None,
                    // Copilot keeps it for that long without taking more.
                    cache_minutes_from_start: self.company.is_none().then_some(12 * 60),
                    cache_renews: false,
                    short_cache_minutes: None,
                    new_effort_price: None,
                    cache_prices: self.has_prices.then_some(CachePrices {
                        found: credits(1),
                        forgotten: credits(20),
                    }),
                    token_prices: None,
                },
                name_there: model_id(api).into(),
                origin: self.origin.map(str::to_owned),
                company: self.company,
                endpoint: Endpoint::new(api, &self.url, headers, vec![token.into()]).unwrap(),
                system_role: self.origin.map_or("developer", |_| "system"),
                adaptive_thinking: true,
                default_effort: Some("medium".into()),
                can_change_effort: !self.is_old,
                has_cache_options: api == Api::Responses && !self.is_old,
                keeps_thoughts: !self.is_old,
                input_price: self.has_prices.then_some(credits(10)),
                output_price: self.has_prices.then_some(credits(50)),
                short_cache_price: self.has_prices.then_some(credits(12)),
            })
        };
        Ok(APIS.map(model).to_vec())
    }

    async fn model(&self, id: &str) -> Result<Arc<Model>, ModelError> {
        let models = self.models().await?;
        Ok(models
            .into_iter()
            .find(|model| model.info.id == id)
            .unwrap())
    }

    async fn renew(&self, refused: &Arc<Model>) -> Result<Arc<Model>, ModelError> {
        self.renewals.fetch_add(1, Ordering::Relaxed);
        self.tokens.lock().unwrap().pop_front();
        self.model(&refused.info.id).await
    }
}

#[derive(Default)]
struct TestBlobs(HashMap<&'static str, Result<&'static [u8], io::ErrorKind>>);

impl Blobs for TestBlobs {
    fn read(&self, id: &BlobId) -> io::Result<Bytes> {
        let content = self.0.get(id.0.as_str());
        let content = content.copied().unwrap_or(Err(io::ErrorKind::NotFound))?;
        Ok(Bytes::from_static(content))
    }

    fn write(&self, _: &[u8]) -> io::Result<BlobId> {
        unreachable!("a provider only reads")
    }
}

fn provider(url: &str) -> Provider<TestAccess> {
    Provider::new(TestAccess::new(url), Arc::new(TestBlobs::default())).unwrap()
}

fn says(author: Author, text: &str) -> Arc<Message> {
    Arc::new(Message::User(UserMessage {
        author,
        parts: vec![Part::Text(text.into())],
    }))
}

fn request(api: Api, history: Vec<Arc<Message>>) -> ModelRequest {
    let path = json!({
        "type": "object",
        "properties": {"path": {"type": "string"}},
        "required": ["path"],
        "additionalProperties": false,
    });
    ModelRequest {
        model: model_id(api).into(),
        effort: Some("low".into()),
        asked: Vec::new(),
        system: "You are a test agent.".into(),
        tools: Arc::new([ToolSpec {
            name: "read".into(),
            description: "Returns the text of a file.".into(),
            parameters: path,
        }]),
        history,
        started_with: 0,
        cache_key: "a-session".into(),
        max_output_tokens: None,
        once: false,
        short_cache: false,
        expected: Expected::default(),
    }
}

fn hello(api: Api) -> ModelRequest {
    request(api, vec![says(Author::User, "Hello")])
}

/// Everything that a stream brings until it ends.
async fn read(mut stream: ReplyStream) -> (Vec<ReplyEvent>, Result<AssistantMessage, ModelError>) {
    let mut events = Vec::new();
    let end = loop {
        match stream.next().await.expect("the stream just ended") {
            Ok(ReplyEvent::Finished(reply)) => break Ok(*reply),
            Ok(event) => events.push(event),
            Err(reason) => break Err(reason),
        }
    };
    assert!(
        stream.next().await.is_none(),
        "something came after the end"
    );
    (events, end)
}

async fn ask(
    provider: &Provider<impl Access>,
    request: ModelRequest,
) -> Result<AssistantMessage, ModelError> {
    read(provider.reply(request, MakeWay::default()).await?)
        .await
        .1
}
