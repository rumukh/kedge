//! The runs behind each criterion of the gate.

use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::agent::{Access, Agent, Endpoint, EndpointSource, Model, Settings};
use crate::call::{Http, Measured, Way};
use crate::convo::{Api, Conversation, Item, Reply, Step, next_step};
use crate::lab::Lab;
use crate::runtime::Options;
use crate::secret::Secret;
use crate::source::RuntimeSource;
use crate::wire::{CallError, Request, Thinking};

/// How long before a credential expires a new one is fetched.
const MARGIN: Duration = Duration::from_secs(120);

type Result<T> = std::result::Result<T, String>;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Lets each model do a task that needs one tool call after another.
pub async fn task(options: Options, effort: &str, models: &[String]) -> Result<()> {
    // Whether the runtime can be stopped as soon as it has answered.
    let stop_when_idle = std::env::var_os("STOP_WHEN_IDLE").is_some();
    let lab = Lab::new(options, stop_when_idle).await?;
    for (number, model) in models.iter().enumerate() {
        let access = Access::new(&lab.source, MARGIN);
        let mut conversation = lab.conversation(&format!("task-{number}"))?;
        let settings = lab.settings(model, effort)?;
        println!("{model}, thinking {:?}", settings.thinking);
        chain(&lab, &access, &mut conversation, &settings, number as u64).await?;
        println!("  {}", thinking_seen(&conversation));
        println!("  runtime running: {}", lab.source.is_running().await);
    }
    lab.source.stop().await;
    Ok(())
}

/// Asks for one chain of files to be followed and checks the answer the model wrote. Returns it.
async fn chain<S: EndpointSource>(
    lab: &Lab,
    access: &Access<S>,
    conversation: &mut Conversation,
    settings: &Settings,
    seed: u64,
) -> Result<u64> {
    let task = lab.new_chain(4, seed)?;
    let before = conversation.items().len();
    let prompt = Item::Prompt { text: task.prompt };
    conversation.append(prompt).map_err(text)?;
    lab.go(access, conversation, settings).await.map_err(text)?;
    check(lab, &conversation.items()[before..], task.answer, 5)?;
    Ok(task.answer)
}

fn check(lab: &Lab, items: &[Item], expected: u64, least: usize) -> Result<()> {
    let tools = items
        .iter()
        .filter(|item| matches!(item, Item::ToolResult { .. }))
        .count();
    let answer = lab.answer();
    let right = answer == expected.to_string();
    println!("  {tools} tool calls, answer {answer}, right: {right}");
    if right && tools >= least {
        Ok(())
    } else {
        Err(format!("expected {expected} after at least {least} tools"))
    }
}

/// How many replies contain thinking, and in which form it came.
fn thinking_seen(conversation: &Conversation) -> String {
    let mut parts = Vec::new();
    for item in conversation.items() {
        let Item::Reply(reply) = item else { continue };
        for part in &reply.native {
            let length = |name: &str| part[name].as_str().map_or(0, str::len);
            match part["type"].as_str() {
                Some("thinking") => parts.push(format!(
                    "thinking(text {}, signature {})",
                    length("thinking"),
                    length("signature")
                )),
                Some("redacted_thinking") => parts.push("redacted_thinking".to_owned()),
                Some("reasoning") => parts.push(format!(
                    "reasoning(encrypted {}, summaries {})",
                    length("encrypted_content"),
                    part["summary"].as_array().map_or(0, Vec::len)
                )),
                _ if length("reasoning_opaque") + length("reasoning_text") > 0 => {
                    parts.push(format!(
                        "reasoning(opaque {}, text {})",
                        length("reasoning_opaque"),
                        length("reasoning_text")
                    ));
                }
                _ => {}
            }
        }
    }
    format!("thinking sent back: {parts:?}")
}

/// Changes the model between prompts, then after every single reply inside a tool loop.
pub async fn switch(options: Options, effort: &str, models: &[String]) -> Result<()> {
    let lab = Lab::new(options, false).await?;
    let access = Access::new(&lab.source, MARGIN);
    let mut conversation = lab.conversation("switch")?;
    let mut sums = Vec::new();

    println!("between prompts");
    for (number, model) in models.iter().chain(models.first()).enumerate() {
        println!(" {model}");
        let settings = lab.settings(model, effort)?;
        sums.push(chain(&lab, &access, &mut conversation, &settings, number as u64).await?);
    }

    println!("inside a tool loop");
    let task = lab.new_chain(models.len() * 2, 99)?;
    sums.push(task.answer);
    let before = conversation.items().len();
    let prompt = Item::Prompt { text: task.prompt };
    conversation.append(prompt).map_err(text)?;
    let mut order = models.iter().cycle();
    while next_step(conversation.items()) != Step::Done {
        let asks = next_step(conversation.items()) == Step::AskModel;
        let model = if asks { order.next() } else { models.first() };
        let settings = lab.settings(model.ok_or("no models")?, effort)?;
        let from = conversation.items().len();
        step(&lab, &access, &mut conversation, &settings).await?;
        lab.report(&conversation.items()[from..]);
    }
    let least = models.len() * 2 + 1;
    check(&lab, &conversation.items()[before..], task.answer, least)?;

    println!("does each model know what the others did?");
    let expected: Vec<String> = sums.iter().map(u64::to_string).collect();
    for model in models {
        let settings = lab.settings(model, effort)?;
        let question = "List the sums of all tasks so far, oldest first, separated by single \
                        spaces. Write nothing else and use no tools.";
        let prompt = Item::Prompt {
            text: question.into(),
        };
        conversation.append(prompt).map_err(text)?;
        lab.go(&access, &mut conversation, &settings)
            .await
            .map_err(text)?;
        let said = last_text(&conversation);
        println!(
            "  {model} said {said:?}, right: {}",
            said == expected.join(" ")
        );
        if said != expected.join(" ") {
            return Err(format!("expected {expected:?}"));
        }
    }
    lab.source.stop().await;
    Ok(())
}

async fn step<S: EndpointSource>(
    lab: &Lab,
    access: &Access<S>,
    conversation: &mut Conversation,
    settings: &Settings,
) -> Result<bool> {
    let agent = Agent {
        access,
        model: &lab.http,
        tools: &lab.tools(),
    };
    agent.step(conversation, settings).await.map_err(text)
}

fn last_text(conversation: &Conversation) -> String {
    match conversation.items().last() {
        Some(Item::Reply(reply)) => reply.text.trim().to_owned(),
        _ => String::new(),
    }
}

/// Passes on real endpoints, but can spoil the credential or give it an early expiry.
struct Tampered<'a> {
    source: &'a RuntimeSource,
    spoil_first: std::sync::atomic::AtomicBool,
    lifetime: Option<Duration>,
}

impl EndpointSource for Tampered<'_> {
    async fn fetch(&self, model: &str) -> std::result::Result<Endpoint, String> {
        let mut endpoint = self.source.fetch(model).await?;
        if self
            .spoil_first
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            for (name, value) in &mut endpoint.headers {
                if name.eq_ignore_ascii_case("authorization") {
                    // Made up, but in the right format. The server answers 400 to anything else.
                    *value = Secret::new(format!("Bearer gho_{}", "0".repeat(36)));
                }
            }
            println!("  [test] this endpoint got an invalid credential on purpose");
        }
        if let Some(lifetime) = self.lifetime {
            endpoint.expires_at = Some(SystemTime::now() + lifetime);
        }
        Ok(endpoint)
    }
}

/// Renewal after the server refuses a credential, and before a credential expires.
pub async fn renew(options: Options, models: &[String]) -> Result<()> {
    let lab = Lab::new(options, false).await?;
    println!("the server refuses the credential");
    for (number, model) in models.iter().enumerate() {
        println!(" {model}");
        let settings = lab.settings(model, "low")?;
        let tampered = Tampered {
            source: &lab.source,
            spoil_first: true.into(),
            lifetime: None,
        };
        let refused = tampered.fetch(model).await?;
        let probe = [Item::Prompt { text: "Hi".into() }];
        let request = request(&settings, &probe);
        match lab.http.call(&refused, &request).await {
            Err(error @ CallError::Rejected { .. }) => println!("  server: {error}"),
            other => return Err(format!("expected a refusal, got {other:?}")),
        }
        tampered
            .spoil_first
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let mut conversation = lab.conversation(&format!("refused-{number}"))?;
        let access = Access::new(tampered, MARGIN);
        chain(&lab, &access, &mut conversation, &settings, number as u64).await?;
    }

    println!("a credential that is about to expire (the lifetime of 8 s is made up)");
    let model = models.first().ok_or("no models")?;
    let settings = lab.settings(model, "low")?;
    let short = Tampered {
        source: &lab.source,
        spoil_first: false.into(),
        lifetime: Some(Duration::from_secs(8)),
    };
    let access = Access::new(short, Duration::from_secs(5));
    let mut conversation = lab.conversation("expiry")?;
    for number in 10..13 {
        chain(&lab, &access, &mut conversation, &settings, number).await?;
    }
    println!("{}", lab.source.summary());
    lab.source.stop().await;
    Ok(())
}

/// Kills the runtime while a reply streams and between two tool calls.
pub async fn kill(options: Options, models: &[String]) -> Result<()> {
    let lab = Lab::new(options, false).await?;
    for (number, model) in models.iter().enumerate() {
        println!("{model}: runtime killed while the second reply streams");
        let settings = lab.settings(model, "low")?;
        let access = Access::new(&lab.source, MARGIN);
        let mut conversation = lab.conversation(&format!("kill-{number}"))?;
        let killer = async {
            lab.http.streaming.notified().await;
            lab.http.streaming.notified().await;
            println!("  [test] killed: {}", lab.source.kill().await);
        };
        let seed = number as u64;
        let (task, ()) = tokio::join!(
            chain(&lab, &access, &mut conversation, &settings, seed),
            killer
        );
        task?;
        println!("  runtime running: {}", lab.source.is_running().await);

        println!("{model}: runtime killed between two tool calls, then a new credential is needed");
        access.renew(model).await.map_err(text)?;
        let task = lab.new_chain(4, seed + 50)?;
        let before = conversation.items().len();
        let prompt = Item::Prompt { text: task.prompt };
        conversation.append(prompt).map_err(text)?;
        let mut results = 0;
        while step(&lab, &access, &mut conversation, &settings).await? {
            if matches!(conversation.items().last(), Some(Item::ToolResult { .. })) {
                results += 1;
                if results == 2 {
                    println!("  [test] killed: {}", lab.source.kill().await);
                    access.renew(model).await.map_err(text)?;
                }
            }
        }
        lab.report(&conversation.items()[before..]);
        check(&lab, &conversation.items()[before..], task.answer, 5)?;

        let path = lab.path(&format!("kill-{number}"));
        let saved = Conversation::open(&path).map_err(text)?;
        println!(
            "  saved conversation complete: {}",
            saved.items() == conversation.items()
        );
    }
    println!("{}", lab.source.summary());
    lab.source.stop().await;
    Ok(())
}

fn request<'a>(settings: &'a Settings, items: &'a [Item]) -> Request<'a> {
    Request {
        model: &settings.model,
        system: &settings.system,
        tools: &settings.tools,
        items,
        thinking: &settings.thinking,
        max_output: settings.max_output,
        cache_key: &settings.cache_key,
    }
}

/// Finds out what a model accepts after replies that contain thinking.
///
/// Refusals are visible. Dropped thinking isn't, except in the number of input tokens, so each
/// variant is compared with the same request without any thinking.
pub async fn thinking(options: Options, effort: &str, author: &str, other: &str) -> Result<()> {
    let lab = Lab::new(options, false).await?;
    let access = Access::new(&lab.source, MARGIN);
    let mut settings = lab.settings(author, effort)?;
    settings.system = "You solve small puzzles about files.".into();
    let task = lab.new_chain(6, 1)?;
    let mut conversation = lab.conversation(&format!("thinking-{author}"))?;
    let puzzle = format!(
        "{} One special rule: a value that is a prime number counts three times. Together with each \
         tool call, say in one sentence whether the last value was prime.",
        task.prompt
    );
    conversation
        .append(Item::Prompt { text: puzzle })
        .map_err(text)?;
    // Enough steps for two replies with thinking and a tool result between them.
    while thinking_replies(conversation.items()) < 2
        || !matches!(conversation.items().last(), Some(Item::ToolResult { .. }))
    {
        if !step(&lab, &access, &mut conversation, &settings).await? {
            println!("{author} | thought fewer than two times");
            break;
        }
    }
    lab.report(conversation.items());
    println!("{}", thinking_seen(&conversation));
    let mut items = conversation.items().to_vec();
    while !matches!(items.last(), Some(Item::ToolResult { .. }) | None) {
        items.pop();
    }

    let edit = |change: &dyn Fn(usize, &mut Reply)| {
        let mut items = items.clone();
        let mut number = 0;
        for item in &mut items {
            if let Item::Reply(reply) = item
                && reply.native.iter().any(is_thinking)
            {
                change(number, reply);
                number += 1;
            }
        }
        items
    };
    let forget = |reply: &mut Reply| {
        reply.native.retain(|part| {
            !part["type"]
                .as_str()
                .is_some_and(|kind| kind.contains("thinking") || kind == "reasoning")
        });
        for part in &mut reply.native {
            if let Some(message) = part.as_object_mut() {
                message.retain(|name, _| !name.starts_with("reasoning_"));
            }
        }
    };
    const SEALED: &[&str] = &["signature", "encrypted_content", "reasoning_opaque"];
    const READABLE: &[&str] = &["thinking", "reasoning_text"];
    let set = |reply: &mut Reply, fields: &[&str], value: &str| {
        for part in &mut reply.native {
            for field in fields {
                if part.get(*field).is_some_and(Value::is_string) {
                    part[*field] = json!(value);
                }
            }
            // GPT keeps its readable part in a list.
            if fields == READABLE
                && let Some(summary) = part.get_mut("summary")
            {
                *summary = json!([{"type": "summary_text", "text": value}]);
            }
        }
    };
    let mut other_result = items.clone();
    if let Some(Item::ToolResult { output, .. }) = other_result
        .iter_mut()
        .find(|item| matches!(item, Item::ToolResult { .. }))
    {
        output.push_str("Checked twice.\n");
    }
    let mut other_prompt = items.clone();
    if let Some(Item::Prompt { text }) = other_prompt.first_mut() {
        text.push_str(" Thanks.");
    }
    // Only the number of input tokens matters from here on.
    settings.max_output = least_output(&settings.thinking);
    let with = |change: &dyn Fn(&mut Settings)| {
        let mut settings = settings.clone();
        change(&mut settings);
        settings
    };
    let mut foreign = lab.settings(other, effort)?;
    foreign.system.clone_from(&settings.system);
    foreign.max_output = least_output(&foreign.thinking);
    let same = || settings.clone();

    let variants = [
        (
            "no thinking at all",
            same(),
            edit(&|_, reply| forget(reply)),
        ),
        ("unchanged", same(), items.clone()),
        (
            "first thinking left out",
            same(),
            edit(&|number, reply| {
                if number == 0 {
                    forget(reply);
                }
            }),
        ),
        (
            "system prompt changed",
            with(&|settings| settings.system.push_str(" Be brief.")),
            items.clone(),
        ),
        (
            "one tool removed",
            with(&|settings| {
                settings.tools.pop();
            }),
            items.clone(),
        ),
        (
            "effort changed",
            with(&|settings| settings.thinking = Thinking::Effort("low".into())),
            items.clone(),
        ),
        ("first prompt changed", same(), other_prompt),
        ("first tool result changed", same(), other_result),
        (
            "thinking text changed",
            same(),
            edit(&|_, reply| set(reply, READABLE, "Something else.")),
        ),
        (
            "sealed part damaged",
            same(),
            edit(&|_, reply| set(reply, SEALED, "AAAA")),
        ),
        (
            "other model, no thinking",
            foreign.clone(),
            edit(&|_, reply| forget(reply)),
        ),
        ("other model, with thinking", foreign, items.clone()),
    ];
    for (name, mut settings, items) in variants {
        let endpoint = access
            .endpoint(&settings.model, SystemTime::now())
            .await
            .map_err(text)?;
        if endpoint.api != Api::Messages {
            // A reply cut off by the limit can come without any usage.
            settings.max_output = 500;
        }
        let request = request(&settings, &items);
        let outcome = match lab.http.call(&endpoint, &request).await {
            Ok(reply) => {
                let line = format!(
                    "accepted, in {} (cached {})",
                    reply.usage.input, reply.usage.cached
                );
                lab.report(&[Item::Reply(reply)]);
                line
            }
            Err(error) => error.to_string(),
        };
        println!("{author} -> {} | {name}: {outcome}", settings.model);
    }
    lab.source.stop().await;
    Ok(())
}

/// The smallest output limit a request may have.
fn least_output(thinking: &Thinking) -> u32 {
    match thinking {
        Thinking::Budget(tokens) => tokens + 1,
        _ => 1,
    }
}

fn is_thinking(part: &Value) -> bool {
    let kind = part["type"].as_str().unwrap_or_default();
    kind.contains("thinking") || kind == "reasoning" || part["reasoning_opaque"].is_string()
}

fn thinking_replies(items: &[Item]) -> usize {
    items
        .iter()
        .filter(|item| matches!(item, Item::Reply(reply) if reply.native.iter().any(is_thinking)))
        .count()
}

/// Makes one small call and tells how the server answered.
pub async fn try_out(lab: &Lab, model: &str, endpoint: &Endpoint) -> Result<String> {
    let mut settings = lab.settings(model, "low")?;
    settings.system = "Answer with one word.".into();
    let items = [Item::Prompt {
        text: "Say OK.".into(),
    }];
    let answer = lab.http.call(endpoint, &request(&settings, &items)).await;
    Ok(match answer {
        Ok(reply) => format!("accepted, {:?}", reply.text.trim()),
        Err(error) => error.to_string(),
    })
}

/// Fetches a credential once, stops the runtime, and keeps using that credential.
pub async fn soak(options: Options, model: &str, minutes: u64) -> Result<()> {
    let lab = Lab::new(options, true).await?;
    let endpoint = (&lab.source).fetch(model).await?;
    println!("runtime running: {}", lab.source.is_running().await);
    let start = std::time::Instant::now();
    loop {
        let outcome = try_out(&lab, model, &endpoint).await?;
        let passed = start.elapsed().as_secs() / 60;
        println!("after {passed} min: {outcome}");
        if passed >= minutes {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

/// Lists what the server's model list says about endpoints.
pub async fn advertised(options: Options, model: &str) -> Result<()> {
    let lab = Lab::new(options, true).await?;
    let endpoint = (&lab.source).fetch(model).await?;
    let listed = lab.http.advertised(&endpoint).await.map_err(text)?;
    for entry in &lab.catalogue {
        let endpoints = listed.iter().find(|(id, _)| *id == entry.id);
        println!("{}: {}", entry.id, endpoints.map_or(&Value::Null, |e| &e.1));
    }
    Ok(())
}

/// Compares the time to the first word over HTTP and WebSocket, at the same size and with a warm
/// cache. The three conversations take turns, so that a busy moment hits all of them.
pub async fn compare(options: Options, model: &str, rounds: usize) -> Result<()> {
    let lab = Lab::new(options, true).await?;
    let endpoint = (&lab.source).fetch(model).await?;
    let mut settings = lab.settings(model, "none")?;
    println!("{model}, thinking {:?}", settings.thinking);
    for lines in [400, 6400] {
        settings.system = lab.system_prompt(lines);
        let mut ways = Vec::new();
        for way in [Way::Http, Way::Socket, Way::SocketOnlyNew] {
            let http = Http::new(lab.scrubber.clone(), way)?;
            ways.push((way, http, Vec::<Item>::new(), Vec::new()));
        }
        // The first round opens the connections and fills the cache. It doesn't count.
        for round in 0..=rounds {
            for (way, http, items, times) in &mut ways {
                settings.cache_key = format!("{}-{lines}-{way:?}", lab.run);
                items.push(Item::Prompt {
                    text: format!("Reply with the number {round} and nothing else. Use no tools."),
                });
                let call = http.call(&endpoint, &request(&settings, items)).await;
                let reply = call.map_err(|error| format!("{way:?}: {error}"))?;
                let measured = http.calls.lock().expect("calls lock").pop();
                if reply.text.trim() != round.to_string() {
                    println!(
                        "{way:?}, round {round} doesn't count: {}, {} tools, {:?}",
                        reply.stop,
                        reply.tool_calls.len(),
                        reply.text
                    );
                    items.pop();
                    continue;
                }
                let measured = measured.ok_or("nothing was measured")?;
                if round > 0 {
                    times.push((measured, reply.usage.clone()));
                }
                items.push(Item::Reply(reply));
            }
        }
        for (way, _, _, times) in &ways {
            let middle = |value: &dyn Fn(&Measured) -> Option<Duration>| {
                let mut all: Vec<u128> = times
                    .iter()
                    .filter_map(|(measured, _)| value(measured))
                    .map(|time| time.as_millis())
                    .collect();
                all.sort_unstable();
                (all[all.len() / 2], all[0], all[all.len() - 1])
            };
            let (event, _, _) = middle(&|measured| measured.first_event);
            let (word, fastest, slowest) = middle(&|measured| measured.first_text);
            let (total, _, _) = middle(&|measured| Some(measured.total));
            let last = times.last().ok_or("no rounds")?;
            println!(
                "{way:?}: {} tokens ({} cached), first event {event} ms, first word {word} ms ({fastest} to {slowest}), done {total} ms",
                last.1.input, last.1.cached
            );
        }
    }
    Ok(())
}

/// Loses the WebSocket during a task, then finds out how long an idle one lasts.
pub async fn socket(options: Options, model: &str, minutes: u64) -> Result<()> {
    let lab = Lab::new(options, false).await?;
    let access = Access::new(&lab.source, MARGIN);
    let settings = lab.settings(model, "low")?;
    let mut conversation = lab.conversation("socket")?;
    let task = lab.new_chain(4, 7)?;
    let prompt = Item::Prompt { text: task.prompt };
    conversation.append(prompt).map_err(text)?;
    let mut results = 0;
    while step(&lab, &access, &mut conversation, &settings).await? {
        if matches!(conversation.items().last(), Some(Item::ToolResult { .. })) {
            results += 1;
            if results % 2 == 0 {
                println!(
                    "  [test] connections lost: {}",
                    lab.http.drop_sockets().await
                );
            }
        }
    }
    lab.report(conversation.items());
    check(&lab, conversation.items(), task.answer, 5)?;

    let limit = Duration::from_secs(minutes * 60);
    match lab.http.rest(model, limit).await {
        Some(time) => println!("idle: the server ended it after {} s", time.as_secs()),
        None => println!("idle: still open after {minutes} min"),
    }
    chain(&lab, &access, &mut conversation, &settings, 8).await?;
    lab.source.stop().await;
    Ok(())
}
