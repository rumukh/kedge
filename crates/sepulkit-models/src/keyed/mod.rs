//! Models of a [`Company`] for which the user has a key: Claude from Anthropic, and nearly all others from
//! OpenRouter.

mod anthropic;
mod copy;
mod openrouter;

use std::{
    cmp::Reverse,
    path::PathBuf,
    sync::{Arc, PoisonError, RwLock},
    time::Duration,
};

use async_trait::async_trait;
use copy::PriceList;
use reqwest::{
    Client,
    header::{ACCEPT, AUTHORIZATION, HeaderValue, USER_AGENT},
    redirect::Policy,
};
use sepulkit_core::{
    message::Cost,
    model::{ModelError, ModelErrorKind, ModelInfo, PriceStep, TokenPrices},
};
use serde_json::Value;
use tokio::{
    sync::Mutex,
    time::{Instant, timeout_at},
};

use crate::{
    access::{Access, Endpoint, Model, Secrets},
    api::Api,
    company::{Company, Key, refused_key},
    error::error,
    family::{can_change_effort, has_cache_options, is_ahead, keeps_thoughts, version},
    http::{NO_NETWORK, connection, listen, presentable},
    prices::{Prices, of_forgetting},
};

/// How long a list may take. OpenRouter's has a megabyte.
const PATIENCE: Duration = Duration::from_secs(60);

/// A script of an agent can ask hundreds of questions in a row, and each of them wants to know the models.
const OLD: Duration = Duration::from_secs(600);

/// How these servers see who asks.
const US: &str = concat!("Sepulkit/", env!("CARGO_PKG_VERSION"));

/// An agent needs at least so much room. Its first request alone can have a third of that.
const SMALLEST_WINDOW: u64 = 32_000;

/// No reply gets more room than this. Many models could write a million tokens, but then there would be no
/// room for what they should read.
const LONGEST_REPLY: u64 = 128_000;

/// From the lowest to the highest. Each company has its own order.
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// See [the module](self).
pub struct Keyed {
    company: &'static Company,
    key: Key,
    /// What comes before the path of every request.
    address: String,
    client: Client,
    prices: PriceList,
    known: RwLock<Vec<Arc<Model>>>,
    /// When the company has sent it. `None` if that's too old by now. Whoever asks for the list holds this.
    since: Mutex<Option<Instant>>,
}

/// Where a list comes from, beside the company itself.
pub struct Options {
    /// For the prices that Anthropic's own list doesn't have. This file keeps the last ones that were found.
    pub prices: PathBuf,
    /// Another server for everything. For tests, because it gets the key.
    pub server: Option<String>,
}

impl Keyed {
    pub fn new(company: &'static Company, key: Key, options: Options) -> Result<Self, ModelError> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            // A key only goes where it belongs.
            .redirect(Policy::none())
            .build()
            .map_err(|reason| connection(&reason, NO_NETWORK))?;
        let Options { prices, server } = options;
        Ok(Self {
            address: server.clone().unwrap_or_else(|| company.address.into()),
            prices: PriceList::new(prices, server),
            company,
            key,
            client,
            known: RwLock::default(),
            since: Mutex::default(),
        })
    }

    fn find(&self, id: &str) -> Option<Arc<Model>> {
        let known = self.known.read().unwrap_or_else(PoisonError::into_inner);
        known.iter().find(|model| model.info.id == id).cloned()
    }

    async fn refresh(&self) -> Result<(), ModelError> {
        let offers = match self.company.sends_on {
            true => openrouter::offers(self).await,
            false => anthropic::offers(self).await,
        }?;
        let models: Vec<_> = offers
            .into_iter()
            .map(|offer| offer.with(self).map(Arc::new))
            .collect::<Result<_, _>>()?;
        if models.is_empty() {
            let message = format!("{} has no models for this key.", self.company.name);
            return Err(error(ModelErrorKind::NotAllowed, message));
        }
        *self.known.write().unwrap_or_else(PoisonError::into_inner) = models;
        Ok(())
    }

    /// A list of the company, for the user.
    async fn ask(&self, path: &str) -> Result<Value, ModelError> {
        let address = format!("{}{path}", self.address);
        get(&self.client, &address, self.company, Some(&self.key)).await
    }

    fn refused(&self) -> ModelError {
        let Company { id, name, .. } = self.company;
        let way = format!("`sepulkit source add {id}` takes a new one.");
        error(
            ModelErrorKind::SignInNeeded,
            format!("{} {way}", refused_key(name)),
        )
    }
}

/// Gets some JSON. Without a key, it's something that everybody may see.
async fn get(
    client: &Client,
    address: &str,
    company: &'static Company,
    key: Option<&Key>,
) -> Result<Value, ModelError> {
    let name = company.name;
    let mut request = client
        .get(address)
        .header(USER_AGENT, HeaderValue::from_static(US))
        .header(ACCEPT, HeaderValue::from_static("application/json"));
    if let Some(key) = key {
        request = request.header(AUTHORIZATION, bearer(key)?);
    }
    if !company.sends_on {
        request = request.header("anthropic-version", "2023-06-01");
    }
    let secrets = Secrets::new(key.map(|key| key.reveal().to_owned()));
    let until = Instant::now() + PATIENCE;
    let silent = |_| {
        let message = format!("{name} didn't answer for {} seconds.", PATIENCE.as_secs());
        error(ModelErrorKind::Connection, message)
    };
    let broken = |reason| connection(&reason, &format!("Can't reach {name}"));
    let response = timeout_at(until, request.send()).await.map_err(silent)?;
    let response = response.map_err(broken)?;
    let status = response.status().as_u16();
    if status >= 400 {
        let (complaint, wait) = listen(response, Some(company), until).await;
        let reason = presentable(complaint.into_error(), &secrets);
        return Err(ModelError {
            retry_after: wait,
            ..reason
        });
    }
    let body = timeout_at(until, response.bytes()).await.map_err(silent)?;
    let body = body.map_err(broken)?;
    serde_json::from_slice(&body).map_err(|_| {
        let message = format!("{name} answered with something else than a list ({status}).");
        error(ModelErrorKind::Protocol, message)
    })
}

fn bearer(key: &Key) -> Result<HeaderValue, ModelError> {
    let value = HeaderValue::from_str(&format!("Bearer {}", key.reveal()));
    let mut value = value.map_err(|_| error(ModelErrorKind::Rejected, "The key is unusable."))?;
    value.set_sensitive(true);
    Ok(value)
}

#[async_trait]
impl Access for Keyed {
    async fn models(&self) -> Result<Vec<Arc<Model>>, ModelError> {
        let mut since = self.since.lock().await;
        if since.is_none_or(|since| since.elapsed() > OLD) {
            *since = None;
            self.refresh().await?;
            *since = Some(Instant::now());
        }
        let known = self.known.read().unwrap_or_else(PoisonError::into_inner);
        Ok(known.clone())
    }

    async fn model(&self, id: &str) -> Result<Arc<Model>, ModelError> {
        if let Some(model) = self.find(id) {
            return Ok(model);
        }
        let mut since = self.since.lock().await;
        // Somebody else may have been faster.
        if self.find(id).is_none() {
            self.refresh().await?;
            *since = Some(Instant::now());
        }
        self.find(id).ok_or_else(|| {
            let message = format!("{} has no model {id} for this key.", self.company.name);
            error(ModelErrorKind::NoModel, message)
        })
    }

    /// There's only this one key. Whoever wants the list next should hear the same.
    async fn renew(&self, _: &Arc<Model>) -> Result<Arc<Model>, ModelError> {
        *self.since.lock().await = None;
        Err(self.refused())
    }
}

/// What a list says about a model that an agent can use.
struct Offer {
    /// Without the company.
    id: String,
    name_there: String,
    name: String,
    vendor: String,
    /// How many tokens fit, with the reply.
    window: u64,
    /// How many it can write.
    longest_reply: u64,
    efforts: Vec<String>,
    default_effort: Option<String>,
    accepts_images: bool,
    accepts_audio: bool,
    adaptive_thinking: bool,
    listed: Listed,
}

/// What a model's tokens cost, in dollars for each of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Listed {
    prices: Prices,
    step: Option<PriceStep>,
}

impl Offer {
    fn is_claude(&self) -> bool {
        self.family().starts_with("claude-")
    }

    /// The name without who has made it, and without what comes after a colon.
    fn family(&self) -> &str {
        let name = self.id.rsplit('/').next().unwrap_or_default();
        name.split(':').next().unwrap_or_default()
    }

    /// Claude only works well over its own API: with any other, its cache has to be told everything in
    /// another way, and can't last for an hour.
    fn api(&self) -> Api {
        match self.is_claude() {
            true => Api::Messages,
            false => Api::Responses,
        }
    }

    fn with(self, keyed: &Keyed) -> Result<Model, ModelError> {
        let company = keyed.company;
        let (api, is_claude) = (self.api(), self.is_claude());
        let base = match (company.sends_on, api) {
            (false, _) => keyed.address.clone(),
            (true, Api::Messages) => format!("{}/api", keyed.address),
            (true, _) => format!("{}/api/v1", keyed.address),
        };
        let key = keyed.key.reveal();
        let headers = [
            ("Authorization".into(), format!("Bearer {key}")),
            ("User-Agent".into(), US.into()),
        ];
        let family = self.family();
        let Listed { prices, step } = self.listed;
        let of_token = |price: Option<f64>| price.map(Cost::dollars);
        let cache_prices = prices.of_cache(|price| Some(Cost::dollars(price)));
        let is_ahead = is_ahead(family);
        // At Copilot, nobody has tried it with Opus 5 either.
        let can_change_effort = can_change_effort(family) || is_ahead || family == "claude-opus-5";
        let forgets = !self.efforts.is_empty() && !can_change_effort;
        let has_cache_options = has_cache_options(family);
        let cache_minutes = match api {
            Api::Messages => Some(60),
            // That's the least that OpenAI promises. It would also keep everything for twelve hours, but takes
            // twice as much for that.
            _ => has_cache_options.then_some(30),
        };
        // Some say that the model could fill all of its window with a reply.
        let max_output_tokens = self.longest_reply.min(self.window / 4).min(LONGEST_REPLY);
        Ok(Model {
            endpoint: Endpoint::new(api, &base, headers, vec![key.into()])?,
            origin: Some(match company.sends_on {
                // Behind the same name, there's always the same maker. All others are strangers to each other.
                true => format!("{}/{}", company.id, self.name_there),
                false => company.id.into(),
            }),
            company: Some(company),
            system_role: match self.name_there.starts_with("openai/") {
                true => "developer",
                false => "system",
            },
            adaptive_thinking: self.adaptive_thinking,
            can_change_effort,
            has_cache_options,
            keeps_thoughts: keeps_thoughts(family) || is_ahead,
            input_price: of_token(prices.input),
            output_price: of_token(prices.output),
            short_cache_price: of_token(prices.written).filter(|_| is_claude),
            default_effort: self.default_effort,
            info: ModelInfo {
                max_input_tokens: self.window - max_output_tokens,
                max_output_tokens,
                max_request_bytes: Some(api.max_request_bytes()),
                accepts_images: self.accepts_images,
                accepts_audio: self.accepts_audio,
                price_step: step,
                cache_minutes,
                cache_minutes_from_start: None,
                cache_renews: is_claude,
                short_cache_minutes: is_claude.then_some(5),
                new_effort_price: cache_prices.filter(|_| forgets).map(of_forgetting),
                cache_prices,
                token_prices: of_token(prices.input)
                    .zip(of_token(prices.output))
                    .map(|(input, output)| TokenPrices { input, output }),
                efforts: self.efforts,
                id: format!("{}/{}", company.id, self.id),
                name: self.name,
                vendor: self.vendor,
            },
            name_there: self.name_there,
        })
    }
}

/// In the usual order. Those that nobody here knows come last.
fn sorted(mut efforts: Vec<String>) -> Vec<String> {
    let rank = |effort: &String| EFFORTS.iter().position(|known| known == effort);
    efforts.sort_by_key(|effort| rank(effort).unwrap_or(EFFORTS.len()));
    efforts
}

/// Claude comes first, with the newest versions in front, and then everything else in the order that the company
/// has chosen.
///
/// Whoever has never chosen a model gets the first one of the list. So that's the newest Opus. Fable and Mythos
/// cost several times as much, and nobody should get those without having asked for them.
fn in_order(offers: &mut [Offer]) {
    const LINES: [&str; 3] = ["claude-opus-", "claude-sonnet-", "claude-haiku-"];
    offers.sort_by_key(|offer| {
        let name = offer.family();
        let line = LINES.iter().position(|line| name.starts_with(line));
        let newest_first = match offer.is_claude() {
            true => Reverse(version(name)),
            false => Reverse(None),
        };
        (!offer.is_claude(), line.is_none(), newest_first, line)
    });
    let is_opus = |offer: &Offer| offer.family().starts_with(LINES[0]);
    if let Some(opus) = offers.iter().position(is_opus) {
        offers[..=opus].rotate_right(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_one_is_the_newest_opus() {
        let offer = |id: &str| Offer {
            id: id.into(),
            name_there: id.into(),
            name: id.into(),
            vendor: String::new(),
            window: 200_000,
            longest_reply: 10_000,
            efforts: Vec::new(),
            default_effort: None,
            accepts_images: false,
            accepts_audio: false,
            adaptive_thinking: false,
            listed: Listed::default(),
        };
        let mut offers = [
            "moonshotai/kimi-k3.2",
            "anthropic/claude-fable-7",
            "anthropic/claude-haiku-6",
            "anthropic/claude-haiku-4.5",
            "anthropic/claude-sonnet-5.6",
            "openai/gpt-6.3-astra",
            "anthropic/claude-opus-5.6",
            "anthropic/claude-opus-5",
        ]
        .map(offer);

        in_order(&mut offers);

        let order = offers.map(|offer| offer.id);
        let expected = [
            "anthropic/claude-opus-5.6",
            "anthropic/claude-haiku-6",
            "anthropic/claude-sonnet-5.6",
            "anthropic/claude-opus-5",
            "anthropic/claude-haiku-4.5",
            "anthropic/claude-fable-7",
            "moonshotai/kimi-k3.2",
            "openai/gpt-6.3-astra",
        ];
        assert_eq!(order, expected);
    }
}
