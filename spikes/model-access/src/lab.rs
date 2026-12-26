//! Sets up runs: a task folder, a saved conversation, and a record of what each call cost.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use copilot_sdk::rpc::{AdaptiveThinkingSupport, Model as CatalogueEntry};
use serde_json::json;

use crate::agent::{Access, Agent, AgentError, EndpointSource, Settings};
use crate::call::{Http, Way};
use crate::convo::{Conversation, Item, Reply};
use crate::runtime::{Options, Runtime};
use crate::secret::Scrubber;
use crate::source::RuntimeSource;
use crate::tools::{Chain, Tools, lay_out_chain, specs};
use crate::wire::Thinking;

pub struct Lab {
    pub source: RuntimeSource,
    pub http: Http,
    pub catalogue: Vec<CatalogueEntry>,
    pub run: String,
    pub scrubber: Scrubber,
    folder: PathBuf,
}

impl Lab {
    pub async fn new(options: Options, stop_when_idle: bool) -> Result<Self, String> {
        let first = Runtime::start(&options).await?;
        let catalogue = first
            .client
            .list_models()
            .await
            .map_err(|error| format!("models: {error}"))?;
        println!("runtime {}", first.version);
        first.stop().await?;

        let scrubber = Scrubber::default();
        let way = match std::env::var("WAY").as_deref() {
            Ok("socket") => Way::Socket,
            Ok("socket-only-new") => Way::SocketOnlyNew,
            _ => Way::Http,
        };
        let run = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_millis()
            .to_string();
        let folder = Path::new("target").join("runs").join(&run);
        fs::create_dir_all(folder.join("files")).map_err(|error| error.to_string())?;
        Ok(Self {
            source: RuntimeSource::new(options, scrubber.clone(), stop_when_idle),
            http: Http::new(scrubber.clone(), way)?,
            scrubber,
            catalogue,
            run,
            folder,
        })
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.jsonl"))
    }

    pub fn conversation(&self, name: &str) -> Result<Conversation, String> {
        Conversation::open(&self.path(name)).map_err(|error| error.to_string())
    }

    pub fn tools(&self) -> Tools {
        Tools::new(self.folder.join("files"))
    }

    /// Writes the files of a new task and returns what to ask and what to expect.
    pub fn new_chain(&self, files: usize, seed: u64) -> Result<Chain, String> {
        let _ = fs::remove_file(self.folder.join("files").join("answer.txt"));
        let run: u64 = self.run.parse().unwrap_or(1);
        lay_out_chain(&self.folder.join("files"), files, run ^ (seed << 48))
            .map_err(|error| error.to_string())
    }

    pub fn answer(&self) -> String {
        fs::read_to_string(self.folder.join("files").join("answer.txt"))
            .map(|text| text.trim().to_owned())
            .unwrap_or_else(|_| "<no answer.txt>".to_owned())
    }

    pub fn settings(&self, model: &str, effort: &str) -> Result<Settings, String> {
        let entry = self
            .catalogue
            .iter()
            .find(|entry| entry.id == model)
            .ok_or_else(|| format!("{model} isn't in the catalogue"))?;
        Ok(Settings {
            model: model.to_owned(),
            system: self.system_prompt(400),
            tools: specs(),
            thinking: thinking_for(entry, effort),
            max_output: 8000,
            cache_key: self.run.clone(),
        })
    }

    /// Long enough to be cached by every model, and different in each run so that the first call
    /// of a run can't profit from an earlier one.
    pub fn system_prompt(&self, lines: usize) -> String {
        const COLOURS: [&str; 7] = [
            "amber", "blue", "coral", "green", "ivory", "olive", "violet",
        ];
        const THINGS: [&str; 5] = ["anchors", "buoys", "cleats", "ropes", "sails"];
        let mut text = format!(
            "Run {}. You are the agent of a small test program. Use the tools to do what the user \
             asks, one step at a time. The stock list below is only background and not needed.\n\n",
            self.run
        );
        for line in 0..lines {
            text.push_str(&format!(
                "Shelf {line}: {} {} {}, checked on day {}.\n",
                line * 37 % 91 + 3,
                COLOURS[line % COLOURS.len()],
                THINGS[line % THINGS.len()],
                line * 13 % 365,
            ));
        }
        text
    }

    /// Runs until the model is done, then prints and records the new replies.
    pub async fn go<S: EndpointSource>(
        &self,
        access: &Access<S>,
        conversation: &mut Conversation,
        settings: &Settings,
    ) -> Result<(), AgentError> {
        let before = conversation.items().len();
        let agent = Agent {
            access,
            model: &self.http,
            tools: &self.tools(),
        };
        let result = agent.run(conversation, settings).await;
        self.report(&conversation.items()[before..]);
        result
    }

    pub fn report(&self, items: &[Item]) {
        let mut calls = self.http.calls.lock().expect("calls lock");
        let replies = items.iter().filter_map(|item| match item {
            Item::Reply(reply) => Some(reply),
            _ => None,
        });
        for (reply, measured) in replies.zip(calls.drain(..)) {
            let by_price = self.credits(reply);
            let billed = measured
                .cost
                .as_ref()
                .and_then(|cost| cost["total_nano_aiu"].as_f64())
                .map(|nano| nano / 1e9);
            let credits = billed.unwrap_or(by_price);
            let tools: Vec<&str> = reply.tool_calls.iter().map(|c| c.name.as_str()).collect();
            println!(
                "  {}: first text {}, total {}, in {} (cached {}, written {}), out {} (thinking {}), {} {:?}, {credits:.3} credits{}",
                measured.model,
                measured.first_text.map(millis).unwrap_or("-".into()),
                millis(measured.total),
                reply.usage.input,
                reply.usage.cached,
                reply.usage.cache_written,
                reply.usage.output,
                reply.usage.reasoning,
                reply.stop,
                tools,
                if reply.ignored.is_empty() {
                    String::new()
                } else {
                    format!(", not understood: {:?}", reply.ignored)
                },
            );
            self.record(&json!({
                "run": self.run,
                "model": measured.model,
                "credits": credits,
                "byPrice": by_price,
                "billed": billed,
                "usage": reply.usage.raw,
            }));
        }
    }

    /// What a reply cost by the prices in the catalogue.
    fn credits(&self, reply: &Reply) -> f64 {
        let prices = self
            .catalogue
            .iter()
            .find(|entry| entry.id == reply.origin.model)
            .and_then(|entry| entry.billing.as_ref()?.token_prices.as_ref());
        let Some(prices) = prices else {
            return 0.0;
        };
        let usage = &reply.usage;
        let fresh = usage
            .input
            .saturating_sub(usage.cached + usage.cache_written);
        let part = |tokens: u64, price: Option<f64>| tokens as f64 * price.unwrap_or(0.0);
        (part(fresh, prices.input_price)
            + part(usage.cached, prices.cache_read_price)
            + part(
                usage.cache_written,
                prices.cache_write_price.or(prices.input_price),
            )
            + part(usage.output, prices.output_price))
            / prices.batch_size.unwrap_or(1_000_000) as f64
    }

    fn record(&self, entry: &serde_json::Value) {
        let ledger = OpenOptions::new()
            .create(true)
            .append(true)
            .open("target/ledger.jsonl");
        if let Err(error) = ledger.and_then(|mut file| writeln!(file, "{entry}")) {
            eprintln!("couldn't write the ledger: {error}");
        }
    }
}

fn millis(duration: Duration) -> String {
    format!("{} ms", duration.as_millis())
}

/// Turns the effort into the form the model takes, going by its catalogue entry.
fn thinking_for(entry: &CatalogueEntry, effort: &str) -> Thinking {
    let adaptive = entry
        .capabilities
        .supports
        .as_ref()
        .and_then(|supports| supports.adaptive_thinking.clone());
    let offered = entry
        .supported_reasoning_efforts
        .as_deref()
        .unwrap_or_default();
    let is_claude = entry.vendor.as_deref() == Some("Anthropic");
    if is_claude && matches!(adaptive, None | Some(AdaptiveThinkingSupport::Unsupported)) {
        Thinking::Budget(2000)
    } else if offered.iter().any(|offer| offer == effort) {
        Thinking::Effort(effort.to_owned())
    } else {
        Thinking::Off
    }
}
