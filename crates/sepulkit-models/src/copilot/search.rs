//! GitHub's search of the web.
//!
//! It's a tool of GitHub's MCP server, and that takes the same token as the models. GitHub doesn't
//! document it, so it can change or go away at any time. Whatever isn't as expected ends with a
//! sentence about that. Only `tests/live.rs` asks the real one.
//!
//! GitHub has no price for it: only the tokens of models cost credits, and there's no model in here.

use std::time::Duration;

use reqwest::{
    Client, Response, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderName, HeaderValue},
    redirect::Policy,
};
use sepulkit_core::model::{ModelError, ModelErrorKind};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::{Copilot, runtime::without_tokens};
use crate::{
    access::Model,
    error::{error, retry_after, shorten},
    http::{KEEP, connection},
    sse::Decoder,
};

/// Where it is on the server of the models.
const PATH: &str = "/mcp/";

/// Without this, the server doesn't have the tool.
const TOOLSET: (HeaderName, HeaderValue) = (
    HeaderName::from_static("x-mcp-toolsets"),
    HeaderValue::from_static("web_search"),
);

const TOOL: &str = "web_search";

/// The server refuses more, in characters.
const LONGEST_QUESTION: usize = 1000;

/// Usually, it takes half a second.
const LONGEST: Duration = Duration::from_secs(30);

/// In bytes. Usually, it's 5,000.
const LARGEST: usize = 1 << 20;

const NOT_THERE: &str = "GitHub's web search isn't there for this account. Copilot Free doesn't have \
                         it, a company can switch it off, and with other plans, you may have to \
                         switch it on: https://github.com/settings/copilot/features";

const CHANGED: &str =
    "GitHub's web search has changed, and this version of Sepulkit doesn't understand it.";

/// Finds pages in the web, with the user's sign-in.
pub struct Search {
    copilot: Copilot,
    client: Client,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The best one first.
    pub pages: Vec<FoundPage>,
    /// What GitHub says if it's not a list of pages. That's how it was before 2026.
    pub other: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundPage {
    pub title: String,
    pub address: String,
    /// The day when it was changed, such as `2026-12-30`. Often nobody knows.
    pub changed: Option<String>,
    /// The day when the search has read it.
    pub seen: Option<String>,
    /// What it says about the question.
    pub text: String,
}

/// Why there's nothing.
enum Problem {
    /// The server doesn't accept the token.
    Credential,
    Other(ModelError),
}

impl From<ModelError> for Problem {
    fn from(error: ModelError) -> Self {
        Self::Other(error)
    }
}

impl Search {
    pub fn new(copilot: Copilot) -> Result<Self, ModelError> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .pool_idle_timeout(KEEP)
            .user_agent(concat!("sepulkit/", env!("CARGO_PKG_VERSION")))
            // The token only goes where it belongs.
            .redirect(Policy::none())
            .build()
            .map_err(|reason| connection(&reason, "Can't use the network"))?;
        Ok(Self { copilot, client })
    }

    /// `question` should be a whole question.
    pub async fn find(&self, question: &str) -> Result<Found, ModelError> {
        if question.chars().count() > LONGEST_QUESTION {
            let message = "A question for GitHub's web search can have 1,000 characters at most.";
            return Err(error(ModelErrorKind::Rejected, message));
        }
        let known = match self.copilot.offer() {
            // However old it is: the token is still the same, or the server says so.
            Some(offer) => offer,
            None => self.copilot.refresh(None).await?,
        };
        match self.ask(known.any()?, question).await {
            Ok(found) => return Ok(found),
            Err(Problem::Other(reason)) => return Err(reason),
            Err(Problem::Credential) => {}
        }
        let new = self.copilot.refresh(Some(known)).await?;
        self.ask(new.any()?, question)
            .await
            .map_err(|problem| match problem {
                Problem::Other(reason) => reason,
                Problem::Credential => error(
                    ModelErrorKind::SignInNeeded,
                    "GitHub's web search doesn't accept the sign-in.",
                ),
            })
    }

    /// Every model has the same server and the same token.
    async fn ask(&self, model: &Model, question: &str) -> Result<Found, Problem> {
        let unusable = || error(ModelErrorKind::Protocol, "Copilot's address is unusable.");
        let endpoint = &model.endpoint;
        let url = endpoint.url.join(PATH).map_err(|_| unusable())?;
        let token = endpoint.headers.get(AUTHORIZATION).ok_or_else(unusable)?;
        let call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": TOOL, "arguments": { "query": question } },
        });
        let request = self
            .client
            .post(url)
            .header(AUTHORIZATION, token)
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            // The server insists on both.
            .header(ACCEPT, "application/json, text/event-stream")
            .header(TOOLSET.0, TOOLSET.1)
            .body(call.to_string());
        let answer = async {
            let sent = request.send().await;
            let response =
                sent.map_err(|reason| connection(&reason, "Can't reach GitHub's web search"))?;
            read(response).await
        };
        timeout(LONGEST, answer).await.unwrap_or_else(|_| {
            let seconds = LONGEST.as_secs();
            let message = format!("GitHub's web search didn't answer within {seconds} seconds.");
            Err(error(ModelErrorKind::Connection, message).into())
        })
    }
}

async fn read(mut response: Response) -> Result<Found, Problem> {
    let status = response.status();
    if status == StatusCode::UNAUTHORIZED {
        return Err(Problem::Credential);
    }
    let wait = retry_after(response.headers());
    let kind = response.headers().get(CONTENT_TYPE);
    let is_stream = kind.is_some_and(|kind| kind.as_bytes().starts_with(b"text/event-stream"));
    let mut decoder = is_stream.then(Decoder::default);
    let mut body = Vec::new();
    let mut size = 0;
    let broke = |reason| connection(&reason, "The connection to GitHub's web search broke");
    while let Some(piece) = response.chunk().await.map_err(broke)? {
        size += piece.len();
        if size > LARGEST {
            return Err(error(ModelErrorKind::Protocol, CHANGED).into());
        }
        let Some(decoder) = &mut decoder else {
            body.extend_from_slice(&piece);
            continue;
        };
        let mut events = Vec::new();
        // One that's too long is over the limit above.
        let _ = decoder.push(&piece, &mut events);
        // The server could also say something else, and keep the connection open.
        let messages = events.iter().filter_map(|it| serde_json::from_str(it).ok());
        if let Some(answer) = { messages }.find(|it: &Value| it["id"] == 1) {
            return understand(&answer);
        }
    }
    let said = String::from_utf8_lossy(&body);
    if status == StatusCode::OK {
        let answer = serde_json::from_str(&said);
        return understand(&answer.unwrap_or_default());
    }
    Err(refusal(status, &said, wait).into())
}

fn refusal(status: StatusCode, said: &str, wait: Option<Duration>) -> ModelError {
    let said = match shorten(&without_tokens(said)) {
        said if said.is_empty() => format!("{status}"),
        said => format!("{said} ({})", status.as_u16()),
    };
    let (kind, message) = match status.as_u16() {
        429 => {
            let wait = wait.map(|wait| format!(" Try again in {} seconds.", wait.as_secs().max(1)));
            let message = "GitHub's web search gets too many questions at the moment.";
            let message = format!("{message}{}", wait.unwrap_or_default());
            (ModelErrorKind::RateLimited, message)
        }
        408 | 500.. => {
            let message = format!("GitHub's web search has a problem: {said}");
            (ModelErrorKind::Unavailable, message)
        }
        404 | 405 | 410 => (ModelErrorKind::Protocol, format!("{CHANGED} {said}")),
        _ => {
            let message = format!("GitHub's web search refuses this: {said}");
            (ModelErrorKind::NotAllowed, message)
        }
    };
    ModelError {
        retry_after: wait,
        ..error(kind, message)
    }
}

/// Takes the pages out of an answer. It's JSON-RPC, with a text in it that's JSON again.
fn understand(answer: &Value) -> Result<Found, Problem> {
    #[derive(Deserialize)]
    struct Groups {
        search_result_groups: Vec<Value>,
        error_message: Option<String>,
    }
    let problem = |kind, message: String| Err(error(kind, message).into());
    if let Some(said) = answer["error"]["message"].as_str() {
        if said.contains("unknown tool") {
            return problem(ModelErrorKind::NotAllowed, NOT_THERE.into());
        }
        let message = format!("{CHANGED} It says: {}", shorten(said));
        return problem(ModelErrorKind::Protocol, message);
    }
    let result = &answer["result"];
    let texts = result["content"].as_array().into_iter().flatten();
    let texts: Vec<_> = texts.filter_map(|part| part["text"].as_str()).collect();
    let text = texts.join("\n");
    if result["isError"] == true {
        let message = format!("GitHub's web search refuses this: {}", shorten(&text));
        return problem(ModelErrorKind::Rejected, message);
    }
    let Ok(groups) = serde_json::from_str::<Groups>(&text) else {
        if text.trim().is_empty() {
            return problem(ModelErrorKind::Protocol, CHANGED.into());
        }
        return Ok(Found {
            other: Some(text),
            ..Found::default()
        });
    };
    if let Some(said) = groups.error_message.filter(|said| !said.is_empty()) {
        let message = format!("GitHub's web search has a problem: {}", shorten(&said));
        return problem(ModelErrorKind::Unavailable, message);
    }
    let groups = groups.search_result_groups.iter();
    let items = groups.flat_map(|group| group["items"].as_array().into_iter().flatten());
    Ok(Found {
        pages: items.filter_map(page).collect(),
        other: None,
    })
}

fn page(item: &Value) -> Option<FoundPage> {
    let day = |name: &str| {
        let time = item[name].as_str()?;
        time.get(..10).map(str::to_owned)
    };
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let snippets = item["snippets"].as_array().into_iter().flatten();
    let snippets: Vec<_> = snippets.filter_map(Value::as_str).collect();
    Some(FoundPage {
        title: text(&item["title"]),
        address: item["url"].as_str()?.to_owned(),
        changed: day("last_updated_date"),
        seen: day("crawled_at"),
        text: passages(&snippets.join(" ... ")),
    })
}

/// In a snippet, passages of the page follow each other with dots in between. The first one often
/// comes again at the end, and names have backslashes for Markdown.
fn passages(snippet: &str) -> String {
    let mut passages: Vec<String> = Vec::new();
    for passage in snippet.split(" ... ") {
        let lines = passage.lines().map(str::trim);
        let lines: Vec<_> = lines.filter(|line| !line.is_empty()).collect();
        let passage = lines.join("\n").replace("\\_", "_");
        if !passage.is_empty() && !passages.contains(&passage) {
            passages.push(passage);
        }
    }
    passages.join(" … ")
}
