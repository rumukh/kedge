//! Models for which the user has a key: what goes to Anthropic and OpenRouter, and what comes back. The lists
//! and the replies are made up, but look like the real ones.

use sepulkit_core::message::{AssistantPart, Usage};
use sepulkit_models::{ANTHROPIC, Key, Keyed, KeyedOptions, OPENROUTER};
use serde_json::Value;
use tempfile::TempDir;

use super::{
    replies::native,
    requests::{blobs, reply_of, with_results},
    server::*,
    *,
};

const DROP_THOUGHTS: &str = "thinking-binding-controls-2026-08-01";

fn json(body: Value) -> Answer {
    Answer::new(200, "application/json", body.to_string())
}

fn stream(events: &[Value]) -> Answer {
    let events = events.iter().map(|event| format!("data: {event}\n\n"));
    Answer::stream(&events.collect::<String>())
}

/// As Anthropic says it. None of them has a price.
fn claudes() -> Answer {
    let model = |id: &str, name: &str, window: u64, efforts: &[&str], is_adaptive: bool| {
        let mut effort = json!({ "supported": !efforts.is_empty() });
        for name in ["low", "medium", "high", "xhigh", "max"] {
            effort[name] = json!({ "supported": efforts.contains(&name) });
        }
        json!({
            "type": "model",
            "id": id,
            "display_name": name,
            "created_at": "2026-12-21T00:00:00Z",
            "lifecycle": "active",
            "max_input_tokens": window,
            "max_tokens": 64_000,
            "capabilities": {
                "batch": { "supported": true },
                "effort": effort,
                "image_input": { "supported": true },
                "thinking": {
                    "supported": true,
                    "types": {
                        "adaptive": { "supported": is_adaptive },
                        "enabled": { "supported": true },
                    },
                },
            },
        })
    };
    let all = ["max", "high", "low", "medium", "xhigh"];
    json(json!({
        "data": [
            model("claude-haiku-5-5", "Claude Haiku 5.5", 400_000, &all, true),
            model("claude-opus-5-6", "Claude Opus 5.6", 1_000_000, &all, true),
            model("claude-haiku-4-5-20251001", "Claude Haiku 4.5", 200_000, &[], false),
            model("claude-haiku-4-5", "Claude Haiku 4.5", 200_000, &[], false),
            { "id": "claude-unknown-9", "display_name": "Without room", "max_input_tokens": 0 },
            { "what": "this?" },
        ],
        "has_more": false,
    }))
}

/// An entry of OpenRouter's list.
fn offer(id: &str, name: &str, prices: Value, more: Value) -> Value {
    let mut entry = json!({
        "id": id,
        "name": name,
        "context_length": 400_000,
        "architecture": {
            "input_modalities": ["text", "image"],
            "output_modalities": ["text"],
        },
        "pricing": prices,
        "top_provider": { "context_length": 400_000, "max_completion_tokens": 64_000 },
        "supported_parameters": ["tools", "tool_choice", "reasoning"],
        "endpoints": ["/api/v1/chat/completions", "/api/v1/messages", "/api/v1/responses"],
    });
    for (field, value) in more.as_object().unwrap() {
        entry[field] = value.clone();
    }
    entry
}

fn opus(more: Value) -> Value {
    let prices = json!({
        "prompt": "0.000004",
        "completion": "0.00002",
        "input_cache_read": "0.0000002",
        "input_cache_write": "0.000005",
        "input_cache_write_1h": "0.000008",
    });
    let id = "anthropic/claude-opus-5.6";
    offer(id, "Anthropic: Claude Opus 5.6", prices, more)
}

/// From a certain length on, each token costs five times as much.
fn haiku() -> Value {
    let prices = json!({
        "prompt": "0.0000005",
        "completion": "0.000003",
        "input_cache_read": "0.00000005",
        "input_cache_write": "0.000000625",
        "input_cache_write_1h": "0.000001",
        "overrides": [
            { "utc_start": "00:00", "utc_end": "08:00", "prompt": "0.0000001" },
            {
                "min_prompt_tokens": 100_000,
                "prompt": "0.0000025",
                "completion": "0.000015",
                "input_cache_read": "0.00000025",
                "input_cache_write": "0.000003125",
                "input_cache_write_1h": "0.000005",
            },
        ],
    });
    let efforts = json!({ "reasoning": {
        "mandatory": true,
        "supported_efforts": ["max", "xhigh", "high", "medium", "low"],
        "default_effort": "medium",
    } });
    offer(
        "anthropic/claude-haiku-5.5",
        "Anthropic: Claude Haiku 5.5",
        prices,
        efforts,
    )
}

fn gpt() -> Value {
    let prices = json!({
        "prompt": "0.000001",
        "completion": "0.000006",
        "input_cache_read": "0.00000005",
        "input_cache_write": "0.00000125",
    });
    let efforts = json!({ "reasoning": {
        "mandatory": false,
        "supported_efforts": ["high", "medium", "low", "none"],
        "default_effort": "medium",
    } });
    offer("openai/gpt-6-luna", "OpenAI: GPT-6 Luna", prices, efforts)
}

fn list(entries: impl IntoIterator<Item = Value>) -> Answer {
    json(json!({ "data": entries.into_iter().collect::<Vec<_>>() }))
}

/// A stream of Claude that says "Hi" after a thought.
fn hi_from_claude(usage: Value) -> Answer {
    stream(&[
        json!({ "type": "message_start", "message": { "usage": { "input_tokens": 1 } } }),
        json!({ "type": "content_block_start", "index": 0, "content_block":
            { "type": "thinking", "thinking": "", "signature": "" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta":
            { "type": "signature_delta", "signature": "sealed" } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "content_block_start", "index": 1, "content_block":
            { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 1, "delta":
            { "type": "text_delta", "text": "Hi" } }),
        json!({ "type": "content_block_stop", "index": 1 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": usage }),
        json!({ "type": "message_stop" }),
    ])
}

fn hi_from_others(usage: Value) -> Answer {
    let message = json!({
        "type": "message",
        "id": "msg_1",
        "role": "assistant",
        "status": "completed",
        "content": [{ "type": "output_text", "text": "Hi", "annotations": [] }],
    });
    stream(&[
        json!({ "type": "response.created", "response": { "status": "in_progress" } }),
        json!({ "type": "response.output_item.added", "output_index": 0, "item": message }),
        json!({ "type": "response.output_text.delta", "output_index": 0, "delta": "Hi" }),
        json!({ "type": "response.output_item.done", "output_index": 0, "item": message }),
        json!({ "type": "response.completed", "response":
            { "status": "completed", "usage": usage } }),
    ])
}

struct Keys {
    server: Server,
    folder: TempDir,
}

impl Keys {
    async fn new(answers: impl IntoIterator<Item = Answer>) -> Self {
        Self {
            server: Server::start(answers).await,
            folder: TempDir::new().unwrap(),
        }
    }

    fn provider(&self, company: &'static Company) -> Provider<Keyed> {
        let key = match company.id {
            "anthropic" => "sk-ant-madeup",
            _ => "sk-or-madeup",
        };
        let options = KeyedOptions {
            prices: self.folder.path().join("prices.json"),
            server: Some(self.server.url.clone()),
        };
        let key = Key::new(key, company).unwrap();
        Provider::new(Keyed::new(company, key, options).unwrap(), blobs()).unwrap()
    }
}

fn to(model: &str, history: Vec<Arc<Message>>) -> ModelRequest {
    ModelRequest {
        model: model.into(),
        ..request(Api::Messages, history)
    }
}

fn hello_to(model: &str) -> ModelRequest {
    to(model, vec![says(Author::User, "Hello")])
}

/// In billionths of a cent, which is what an AI credit costs.
fn in_dollars(usage: Option<Usage>) -> Option<(f64, bool)> {
    let cost = usage.unwrap().cost?;
    assert_eq!(cost.nanos, cost.in_dollars, "all of it is paid in dollars");
    Some((cost.nanos as f64 / 1e11, cost.is_estimate))
}

#[tokio::test]
async fn claude_comes_from_anthropic_and_its_price_from_elsewhere() {
    let more = json!({ "reasoning": { "default_effort": "medium" } });
    let usage = json!({
        "input_tokens": 1_000,
        "cache_read_input_tokens": 100_000,
        "cache_creation_input_tokens": 10_000,
        "output_tokens": 2_000,
    });
    let keys = Keys::new([
        claudes(),
        list([haiku(), opus(more), gpt()]),
        hi_from_claude(usage.clone()),
        hi_from_claude(usage),
    ])
    .await;
    let provider = keys.provider(&ANTHROPIC);

    let models = provider.models().await.unwrap();

    let ids: Vec<_> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "anthropic/claude-opus-5.6",
            "anthropic/claude-haiku-5.5",
            "anthropic/claude-haiku-4.5",
        ]
    );
    let [opus, haiku, old] = &models[..] else {
        unreachable!();
    };
    assert_eq!(
        (opus.name.as_str(), opus.vendor.as_str()),
        ("Claude Opus 5.6", "Anthropic")
    );
    assert_eq!(
        (opus.max_input_tokens, opus.max_output_tokens),
        (936_000, 64_000)
    );
    assert_eq!(opus.efforts, ["low", "medium", "high", "xhigh", "max"]);
    assert!(opus.accepts_images && !opus.accepts_audio);
    assert_eq!(
        (opus.cache_minutes, opus.short_cache_minutes),
        (Some(60), Some(5))
    );
    let prices = opus.cache_prices.unwrap();
    assert_eq!(prices.found, Cost::dollars(0.0000002));
    assert_eq!(prices.forgotten, Cost::dollars(0.000008));
    let prices = opus.token_prices.unwrap();
    assert_eq!(
        (prices.input, prices.output),
        (Cost::dollars(0.000004), Cost::dollars(0.00002))
    );
    let step = haiku.price_step.unwrap();
    assert_eq!(
        (step.tokens, step.input.round(), step.output.round()),
        (100_000, 5.0, 5.0)
    );
    // That one isn't on the list, but Sepulkit knows it.
    assert!(old.efforts.is_empty());
    assert_eq!(old.cache_prices.unwrap().found, Cost::dollars(0.0000001));

    // It costs as much as all of its tokens: what was found, what was written for an hour, the rest and the reply.
    let reply = ask(&provider, hello_to("anthropic/claude-opus-5.6"))
        .await
        .unwrap();
    let (cost, is_estimate) = in_dollars(reply.usage).unwrap();
    assert!(
        (cost - (0.02 + 0.08 + 0.004 + 0.04)).abs() < 1e-9 && is_estimate,
        "{cost}"
    );
    // Above the step, all of them cost more.
    let reply = ask(&provider, hello_to("anthropic/claude-haiku-5.5"))
        .await
        .unwrap();
    let (cost, _) = in_dollars(reply.usage).unwrap();
    assert!(
        (cost - 5.0 * (0.005 + 0.01 + 0.0005 + 0.006)).abs() < 1e-9,
        "{cost}"
    );

    let requests = keys.server.requests();
    let paths: Vec<_> = requests.iter().map(|it| it.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/v1/models?limit=1000",
            "/api/v1/models?q=claude",
            "/v1/messages",
            "/v1/messages",
        ]
    );
    let key = |request: &Request| request.header("authorization").map(str::to_owned);
    let own = Some("Bearer sk-ant-madeup".to_owned());
    assert_eq!(
        requests.iter().map(key).collect::<Vec<_>>(),
        [own.clone(), None, own.clone(), own],
        "the key only goes to Anthropic"
    );
    let sent = &requests[2];
    assert!(sent.header("anthropic-version").is_some());
    assert!(sent.header("user-agent").unwrap().starts_with("Sepulkit/"));
    let body = sent.json();
    assert_eq!(body["model"], "claude-opus-5-6");
    assert_eq!(
        (&body["session_id"], &body["provider"]),
        (&Value::Null, &Value::Null)
    );
}

#[tokio::test]
async fn openrouter_sends_on_to_those_who_keep_nothing() {
    let usage = json!({ "input_tokens": 50, "output_tokens": 5, "cost": 0.0125, "is_byok": false,
        "cost_details": { "upstream_inference_cost": 0.01 } });
    let own_key = json!({ "input_tokens": 50, "output_tokens": 5, "cost": 0.0005, "is_byok": true,
        "cost_details": { "upstream_inference_cost": 0.01 } });
    let keys = Keys::new([
        list([gpt(), opus(json!({}))]),
        hi_from_claude(usage.clone()),
        hi_from_others(usage),
        hi_from_others(own_key),
    ])
    .await;
    let provider = keys.provider(&OPENROUTER);

    let models = provider.models().await.unwrap();

    let ids: Vec<_> = models.iter().map(|model| model.id.as_str()).collect();
    let [claude, gpt] = [
        "openrouter/anthropic/claude-opus-5.6",
        "openrouter/openai/gpt-6-luna",
    ];
    assert_eq!(ids, [claude, gpt]);
    assert_eq!(
        (models[1].name.as_str(), models[1].vendor.as_str()),
        ("GPT-6 Luna", "OpenAI")
    );
    assert_eq!(models[1].efforts, ["none", "low", "medium", "high"]);
    assert_eq!(
        (models[1].cache_minutes, models[1].cache_minutes_from_start),
        (Some(30), None)
    );

    for (model, expected) in [(claude, 0.0125), (gpt, 0.0125), (gpt, 0.0105)] {
        let reply = ask(&provider, hello_to(model)).await.unwrap();
        assert_eq!(reply.parts.last(), Some(&AssistantPart::Text("Hi".into())));
        let (cost, is_estimate) = in_dollars(reply.usage).unwrap();
        assert!(
            (cost - expected).abs() < 1e-9 && !is_estimate,
            "{model}: {cost}"
        );
    }

    let requests = keys.server.requests();
    let paths: Vec<_> = requests.iter().map(|it| it.path.as_str()).collect();
    let (messages, responses) = ("/api/v1/messages", "/api/v1/responses");
    assert_eq!(
        paths,
        ["/api/v1/models/user", messages, responses, responses]
    );
    for request in &requests {
        assert_eq!(request.header("authorization"), Some("Bearer sk-or-madeup"));
    }
    for (request, model) in requests[1..]
        .iter()
        .zip(["anthropic/claude-opus-5.6", "openai/gpt-6-luna"])
    {
        let body = request.json();
        assert_eq!(body["model"], model);
        // All requests of a conversation go to the same server, because only that one has it in its cache.
        assert_eq!(body["session_id"], "a-session");
        assert_eq!(body["provider"], json!({ "data_collection": "deny" }));
    }
    // Twelve hours would cost twice as much there.
    let options = &requests[2].json()["prompt_cache_options"];
    assert_eq!(options, &json!({ "mode": "implicit" }));
    assert_eq!(requests[2].json()["input"][0]["role"], "developer");
}

/// Anthropic refuses the whole request if something in front of a thought has changed. That's so for all thoughts
/// from before a fresh stretch. Copilot leaves those out by itself, so there, nothing changes.
#[tokio::test]
async fn thoughts_from_before_a_fresh_stretch_stay_here() {
    for company in [None, Some(&ANTHROPIC), Some(&OPENROUTER)] {
        let mut answers = vec![hi_from_claude(json!({ "output_tokens": 1 }))];
        answers.extend((0..3).map(|_| Answer::new(500, "text/plain", "enough")));
        let server = Server::start(answers).await;
        let origin = company.map(|company| company.id);
        let access = TestAccess {
            origin,
            company,
            ..TestAccess::new(&server.url)
        };
        let model = access.id(Api::Messages);
        let provider = Provider::new(access, blobs()).unwrap();
        let hello = vec![says(Author::User, "Hello")];
        let reply = ask(&provider, to(&model, hello.clone())).await.unwrap();
        let sealed = native(&reply).trim_matches(['[', ']']).to_owned();
        assert!(sealed.contains("sealed"));
        let go_on = vec![says(Author::User, "Go on")];
        let history = [hello, with_results(reply), go_on].concat();

        for (started_with, is_there) in [(0, true), (1, true), (2, company.is_none())] {
            let request = ModelRequest {
                started_with,
                ..to(&model, history.clone())
            };
            let _ = provider.reply(request, MakeWay::default()).await;
            let request = server.requests().pop().unwrap();
            let place = format!("{origin:?}, from {started_with}");
            let body = String::from_utf8(request.body.clone()).unwrap();
            assert_eq!(body.contains(&sealed), is_there, "{place}");
            assert!(
                body.contains(r#""text":"Hi""#),
                "what it has said stays: {place}"
            );

            // If there's another one that we don't know of, it shouldn't end the conversation.
            let binding = &request.json()["thinking"]["block_binding"];
            let expected = company.map_or(
                Value::Null,
                |_| json!({ "prefix_mismatch_behavior": "drop_block" }),
            );
            assert_eq!(*binding, expected, "{place}");
            let name = match origin {
                Some("openrouter") => "x-anthropic-beta",
                _ => "anthropic-beta",
            };
            let beta = company.map(|_| DROP_THOUGHTS);
            assert_eq!(request.header(name), beta, "{place}");
        }
    }
}

/// OpenRouter only takes pieces of what a model has said if they have an ID.
#[tokio::test]
async fn what_others_have_said_goes_to_openrouter_as_text() {
    let keys = Keys::new([list([gpt()]), Answer::new(500, "text/plain", "enough")]).await;
    let provider = keys.provider(&OPENROUTER);
    let said = requests::reply(vec![AssistantPart::Text("I've looked.".into())]);
    let history = vec![says(Author::User, "Look"), said, says(Author::User, "And?")];

    let _ = provider
        .reply(
            to("openrouter/openai/gpt-6-luna", history),
            MakeWay::default(),
        )
        .await;

    let body = keys.server.requests()[1].json();
    let expected = json!({ "type": "message", "role": "assistant", "content": "I've looked." });
    assert_eq!(body["input"][2], expected);
}

#[tokio::test]
async fn a_key_that_is_refused_has_nothing_to_do_with_github() {
    let refused = || {
        let problem = json!({ "type": "error", "error":
            { "type": "authentication_error", "message": "invalid key sk-ant-madeup" } });
        Answer::new(401, "application/json", problem.to_string())
    };
    // Somebody has removed the key at Anthropic.
    let keys = Keys::new([claudes(), list([]), refused(), refused()]).await;
    let provider = keys.provider(&ANTHROPIC);
    assert_eq!(provider.models().await.unwrap().len(), 3);
    let reason = ask(&provider, hello_to("anthropic/claude-opus-5.6"))
        .await
        .unwrap_err();
    assert_eq!(reason.kind, ModelErrorKind::SignInNeeded);
    assert_eq!(
        reason.message,
        "Anthropic doesn't accept the key any more. Maybe it has expired. `sepulkit source add anthropic` takes a new one."
    );
    assert_eq!(
        keys.server.requests().len(),
        3,
        "nobody tries the same key twice"
    );
    // From now on, the list says it, too.
    let reason = provider.models().await.unwrap_err();
    assert_eq!(reason.kind, ModelErrorKind::SignInNeeded);

    // It has never been right.
    let keys = Keys::new([refused()]).await;
    let reason = keys.provider(&ANTHROPIC).models().await.unwrap_err();
    assert_eq!(reason.kind, ModelErrorKind::SignInNeeded);
    assert_eq!(
        reason.message,
        "Anthropic doesn't accept the key: invalid key <hidden>"
    );

    // OpenRouter says this if a model isn't there for a country. The key is still good.
    let problem = json!({ "error": { "code": 403, "message": "Not available in your region." } });
    let answer = Answer::new(403, "application/json", problem.to_string());
    let keys = Keys::new([list([gpt()]), answer]).await;
    let model = "openrouter/openai/gpt-6-luna";
    let reason = ask(&keys.provider(&OPENROUTER), hello_to(model))
        .await
        .unwrap_err();
    assert_eq!(reason.kind, ModelErrorKind::Rejected);
    assert_eq!(
        reason.message,
        "OpenRouter refused the request: Not available in your region."
    );
}

#[tokio::test]
async fn prices_are_kept_for_the_time_when_nobody_answers() {
    let broken = || Answer::new(503, "text/plain", "no");
    let usage = || hi_from_claude(json!({ "input_tokens": 1_000, "output_tokens": 0 }));
    let cheaper = || {
        let prices = json!({ "prompt": "0.000001", "completion": "0.000002" });
        opus(json!({ "pricing": prices }))
    };
    let keys = Keys::new([
        // Nobody says what they cost now. But no automation may go on for ever because of that.
        claudes(),
        broken(),
        usage(),
        // The list is still good, so nobody asks for it again.
        usage(),
        // The next process.
        claudes(),
        list([cheaper(), haiku()]),
        usage(),
        // And one more, a moment later. It would only ask because of a model that isn't on the list, but not more than
        // once an hour.
        claudes(),
        usage(),
    ])
    .await;
    let model = "anthropic/claude-opus-5.6";
    let cost_of = async |provider: &Provider<Keyed>| {
        provider.models().await.unwrap();
        let reply = ask(provider, hello_to(model)).await.unwrap();
        in_dollars(reply.usage)
    };
    let provider = keys.provider(&ANTHROPIC);
    assert_eq!(cost_of(&provider).await, Some((0.004, true)));
    assert_eq!(cost_of(&provider).await, Some((0.004, true)));
    for _ in 0..2 {
        let other = keys.provider(&ANTHROPIC);
        assert_eq!(cost_of(&other).await, Some((0.001, true)));
    }
    assert_eq!(keys.server.requests().len(), 9);
}

/// If nobody says what the models cost, it's no use to ask that again each time. A refused key makes the list old, so
/// that one is there again after this.
#[tokio::test]
async fn who_has_just_failed_is_not_asked_again_at_once() {
    let broken = Answer::new(503, "text/plain", "no");
    let refused = Answer::new(401, "text/plain", "no");
    let done = hi_from_claude(json!({ "input_tokens": 1_000, "output_tokens": 0 }));
    let keys = Keys::new([claudes(), broken, refused, claudes(), done]).await;
    let provider = keys.provider(&ANTHROPIC);
    let hello = || hello_to("anthropic/claude-opus-5.6");
    provider.models().await.unwrap();
    ask(&provider, hello()).await.unwrap_err();
    provider.models().await.unwrap();
    let reply = ask(&provider, hello()).await.unwrap();
    assert_eq!(in_dollars(reply.usage), Some((0.004, true)));
    assert_eq!(keys.server.requests().len(), 5);
}

/// An agent can ask hundreds of questions in a row, and a list can have a megabyte.
#[tokio::test]
async fn a_list_is_good_for_some_minutes() {
    let keys = Keys::new([list([gpt()])]).await;
    let provider = keys.provider(&OPENROUTER);
    for _ in 0..3 {
        assert_eq!(provider.models().await.unwrap().len(), 1);
    }
    assert_eq!(keys.server.requests().len(), 1);
}

/// If a server doesn't know one of the newer things, that shouldn't be the end of a conversation. And if something else
/// is wrong, the user has to hear that.
#[tokio::test]
async fn what_a_server_does_not_know_is_left_out() {
    let refused = |message: &str| {
        let error = json!({ "type": "invalid_request_error", "message": message });
        let problem = json!({ "type": "error", "error": error });
        Answer::new(400, "application/json", problem.to_string())
    };
    let done = || hi_from_claude(json!({ "output_tokens": 1 }));
    // What each request has: another effort in the middle, and what should become of thoughts.
    let has = |request: &Request| {
        let body = request.json();
        let messages = body["messages"].as_array().unwrap();
        (
            messages.iter().any(|it| it["role"] == "system"),
            body["thinking"]["block_binding"].is_object(),
        )
    };
    let (all, no_effort, no_binding) = ((true, true), (false, true), (true, false));
    let nothing = (false, false);
    for (answers, expected, problem) in [
        (vec![done()], vec![all], None),
        (
            vec![refused("system messages aren't allowed here"), done()],
            vec![all, no_effort],
            None,
        ),
        (
            vec![refused("thinking.block_binding: Extra inputs"), done()],
            vec![all, no_binding],
            None,
        ),
        (
            vec![refused("the image is broken"), refused("2"), refused("3")],
            vec![all, no_effort, nothing],
            Some("Anthropic refused the request: the image is broken"),
        ),
    ] {
        let server = Server::start(answers).await;
        let access = TestAccess {
            origin: Some("anthropic"),
            company: Some(&ANTHROPIC),
            ..TestAccess::new(&server.url)
        };
        let model = access.id(Api::Messages);
        let asked = |from, effort: &str| Asked {
            from,
            model: model.clone(),
            effort: Some(effort.into()),
        };
        let history = vec![
            says(Author::User, "Hello"),
            reply_of(&model, vec![AssistantPart::Text("Hi".into())]),
            says(Author::User, "Go on"),
        ];
        let request = ModelRequest {
            effort: Some("high".into()),
            asked: vec![asked(0, "low"), asked(2, "high")],
            ..to(&model, history)
        };
        let reply = ask(&Provider::new(access, blobs()).unwrap(), request).await;
        let said = reply.err().map(|reason| reason.message);
        assert_eq!(said.as_deref(), problem);
        let requests = server.requests();
        assert_eq!(requests.iter().map(has).collect::<Vec<_>>(), expected);
    }
}

#[tokio::test]
async fn what_an_agent_cannot_use_is_not_offered() {
    let prices = || json!({ "prompt": "0.000001", "completion": "0.000002" });
    let named = |id: &str| offer(id, "Name", prices(), json!({}));
    let with = |id: &str, more: Value| offer(id, "Name", prices(), more);
    let free = json!({ "prompt": "0", "completion": "0" });
    let depends = json!({ "prompt": "-1", "completion": "-1" });
    let small = json!({ "prompt": "0.000001", "completion": "0.000002", "overrides": [
        { "min_prompt_tokens": 32_000, "prompt": "0.000002", "completion": "0.000004" },
        { "min_prompt_tokens": 128_000, "prompt": "0.000006", "completion": "0.000004" },
    ] });
    let keys = Keys::new([list([
        named("maker/good"),
        offer("maker/free:free", "Free", free, json!({})),
        offer("maker/steps", "Steps", small, json!({})),
        with(
            "maker/talkative",
            json!({ "top_provider":
            { "context_length": 1_000_000, "max_completion_tokens": 900_000 } }),
        ),
        with(
            "maker/thinks",
            json!({ "reasoning": { "supported_efforts": null } }),
        ),
        with(
            "maker/always-thinks",
            json!({ "reasoning":
            { "supported_efforts": null, "mandatory": true } }),
        ),
        with(
            "maker/hears",
            json!({ "architecture":
            { "input_modalities": ["text", "audio"], "output_modalities": ["text"] } }),
        ),
        // All others are missing something.
        named("~maker/latest"),
        named("openrouter/auto"),
        named("maker/good:batch"),
        offer("maker/depends", "Router", depends, json!({})),
        with(
            "maker/no-tools",
            json!({ "supported_parameters": ["temperature"] }),
        ),
        with("maker/tiny", json!({ "context_length": 31_999 })),
        with(
            "maker/paints",
            json!({ "architecture":
            { "input_modalities": ["text"], "output_modalities": ["text", "image"] } }),
        ),
        with(
            "maker/only-chat",
            json!({ "endpoints": ["/api/v1/chat/completions"] }),
        ),
        json!({ "id": 7 }),
    ])])
    .await;

    let models = keys.provider(&OPENROUTER).models().await.unwrap();

    let names: Vec<_> = models
        .iter()
        .map(|it| &it.id["openrouter/maker/".len()..])
        .collect();
    let expected = [
        "good",
        "free:free",
        "steps",
        "talkative",
        "thinks",
        "always-thinks",
        "hears",
    ];
    assert_eq!(names, expected);
    let [good, free, steps, talkative, thinks, always_thinks, hears] = &models[..] else {
        unreachable!();
    };
    assert_eq!(
        (good.max_input_tokens, good.max_output_tokens),
        (336_000, 64_000)
    );
    assert_eq!(
        (good.efforts.len(), good.cache_prices, good.cache_minutes),
        (0, None, None)
    );
    assert_eq!(free.price_step, None);
    let costs = |it: &ModelInfo| it.token_prices.map(|it| (it.input.nanos, it.output.nanos));
    assert_eq!(
        (costs(good), costs(free)),
        (Some((100_000, 200_000)), Some((0, 0)))
    );
    // The first step comes so early that its prices are the normal ones.
    let step = steps.price_step.unwrap();
    assert_eq!((step.tokens, step.input, step.output), (128_000, 3.0, 1.0));
    // Otherwise there would be no room for a conversation.
    assert_eq!(
        (talkative.max_input_tokens, talkative.max_output_tokens),
        (300_000, 100_000)
    );
    assert_eq!(thinks.efforts, ["none", "low", "medium", "high"]);
    assert_eq!(always_thinks.efforts, ["low", "medium", "high"]);
    assert!(hears.accepts_audio && !hears.accepts_images && !good.accepts_audio);
}
