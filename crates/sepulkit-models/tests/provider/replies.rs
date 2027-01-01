//! What recorded streams become.

use sepulkit_core::message::{AssistantPart, StopReason, ToolCall, Usage};
use sepulkit_models::Api::{ChatCompletions, Messages, Responses};
use serde_json::{Value, value::RawValue};

use super::{requests::with_results, server::*, *};

macro_rules! streams {
    ($($name:literal)*) => {
        /// The recorded stream with this name.
        pub fn stream(name: &str) -> &'static str {
            match name {
                $($name => include_str!(concat!("../streams/", $name, ".sse")),)*
                _ => panic!("no such stream: {name}"),
            }
        }
    };
}

streams! {
    "claude-cut-off-call" "claude-cut-off-thinking" "claude-lost-thinking" "claude-refusal"
    "claude-thinking" "claude-tools"
    "gpt-cut-off-call" "gpt-cut-off-thinking" "gpt-lost-thinking" "gpt-refusal" "gpt-text"
    "gpt-tools" "grok-tools"
    "gemini-cut-off" "gemini-text" "gemini-tools"
}

/// The reply that a recorded stream becomes. Also checks that the pieces shown on the way add up
/// to its parts.
pub async fn replay(api: Api, name: &str) -> AssistantMessage {
    let server = Server::start([Answer::stream(stream(name))]).await;
    let stream = provider(&server.url)
        .reply(hello(api), MakeWay::default())
        .await
        .unwrap();
    let (events, reply) = read(stream).await;
    let reply = reply.unwrap();
    assert_eq!(add_up(events), reply.parts, "{name}");
    reply
}

pub fn add_up(events: Vec<ReplyEvent>) -> Vec<AssistantPart> {
    let mut parts: Vec<AssistantPart> = Vec::new();
    for event in events {
        match (event, parts.last_mut()) {
            (ReplyEvent::Text(piece), Some(AssistantPart::Text(text)))
            | (ReplyEvent::Thinking(piece), Some(AssistantPart::Thinking(text))) => {
                text.push_str(&piece);
            }
            (ReplyEvent::Text(piece), _) => parts.push(AssistantPart::Text(piece)),
            (ReplyEvent::Thinking(piece), _) => parts.push(AssistantPart::Thinking(piece)),
            (ReplyEvent::ToolCallStarted { id, name }, _) => {
                parts.push(call(&id, &name, ""));
            }
            (ReplyEvent::ToolCallArguments { id, json }, _) => {
                let call = parts.iter_mut().find_map(|part| match part {
                    AssistantPart::ToolCall(call) if call.id == id => Some(call),
                    _ => None,
                });
                call.unwrap().arguments.push_str(&json);
            }
            (ReplyEvent::Finished(_), _) => unreachable!(),
        }
    }
    parts
}

fn text(text: &str) -> AssistantPart {
    AssistantPart::Text(text.into())
}

fn call(id: &str, name: &str, arguments: &str) -> AssistantPart {
    AssistantPart::ToolCall(ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: arguments.into(),
    })
}

/// Input, output and billionths of an AI credit.
fn numbers(usage: Option<Usage>) -> (u64, u64, u64) {
    let usage = usage.expect("no usage");
    (
        usage.input,
        usage.output,
        usage.cost.map_or(0, |cost| cost.nanos),
    )
}

pub fn native(reply: &AssistantMessage) -> &str {
    reply.native.as_ref().unwrap().body.get()
}

#[tokio::test]
async fn text_and_parallel_calls() {
    for (api, name, expected, used) in [
        (
            Messages,
            "claude-tools",
            [
                text("I'll read a.txt and b.txt at the same time."),
                call("toolu_2", "read", r#"{"path": "a.txt"}"#),
                call("toolu_3", "read", r#"{"path": "b.txt"}"#),
            ],
            (488, 112, 10_480_000),
        ),
        (
            Responses,
            "gpt-tools",
            [
                text("I’ll read `a.txt` and `b.txt` in parallel."),
                call("call_6", "read", r#"{"path": "a.txt"}"#),
                call("call_8", "read", r#"{"path": "b.txt"}"#),
            ],
            (81, 98, 5_710_000),
        ),
        (
            ChatCompletions,
            "gemini-tools",
            [
                text("I will read both a.txt and b.txt in parallel."),
                call("call_2", "read", r#"{"path":"a.txt"}"#),
                call("call_4", "read", r#"{"path":"b.txt"}"#),
            ],
            (117, 114, 206_100_000),
        ),
    ] {
        let reply = replay(api, name).await;
        assert_eq!(reply.parts, expected, "{name}");
        assert_eq!(reply.stop, StopReason::ToolCalls, "{name}");
        assert_eq!(numbers(reply.usage), used, "{name}");
        assert_eq!(reply.model, model_id(api));
    }
}

#[tokio::test]
async fn thinking_comes_before_the_rest() {
    for (api, name, starts, stop) in [
        (
            Messages,
            "claude-thinking",
            "I need to read a.txt first.",
            StopReason::ToolCalls,
        ),
        (
            Responses,
            "gpt-text",
            "**Summarizing Rayleigh scattering**\n\nI",
            StopReason::EndTurn,
        ),
        (
            Responses,
            "grok-tools",
            "I will trace the file chain",
            StopReason::ToolCalls,
        ),
        (
            ChatCompletions,
            "gemini-text",
            "**Solving the Bill Equation**",
            StopReason::EndTurn,
        ),
    ] {
        let reply = replay(api, name).await;
        assert_eq!(reply.stop, stop, "{name}");
        let [AssistantPart::Thinking(thinking), rest] = &reply.parts[..] else {
            panic!("{name}: {:?}", reply.parts);
        };
        assert!(thinking.starts_with(starts), "{name}: {thinking}");
        assert!(!matches!(rest, AssistantPart::Thinking(_)), "{name}");
    }
}

#[tokio::test]
async fn cached_tokens_are_part_of_the_input() {
    let usage = replay(Messages, "claude-thinking").await.usage.unwrap();
    assert_eq!(
        (usage.input, usage.cache_read, usage.cache_write),
        (7630, 0, 7626)
    );
}

/// In a list, Claude has to write JSON itself, and sometimes it forgets a backslash. The next request has the call as
/// it was meant.
#[tokio::test]
async fn a_call_with_too_few_backslashes_is_mended() {
    let broken = stream("claude-tools").replace(r#": \"a.tx"#, r#": \"a \"b\".tx"#);
    let server = Server::start([Answer::stream(&broken)]).await;
    let stream = provider(&server.url)
        .reply(hello(Messages), MakeWay::default())
        .await
        .unwrap();
    let reply = read(stream).await.1.unwrap();
    let meant = r#"{"path": "a \"b\".txt"}"#;
    assert_eq!(reply.parts[1], call("toolu_2", "read", meant));
    assert!(native(&reply).contains(&format!(r#""input":{meant}"#)));
}

/// The original goes back to the server, so nothing may be missing or changed.
#[tokio::test]
async fn the_original_is_kept() {
    let claude = replay(Messages, "claude-thinking").await;
    let blocks: Vec<Value> = serde_json::from_str(native(&claude)).unwrap();
    assert_eq!(blocks[0]["signature"], "signature_2");
    assert_eq!(
        serde_json::to_string(&blocks[1]).unwrap(),
        r#"{"caller":{"type":"direct"},"id":"toolu_3","input":{"path":"a.txt"},"name":"read","type":"tool_use"}"#
    );
    assert!(
        native(&claude).contains(r#""input":{"path": "a.txt"}"#),
        "not as the model wrote it"
    );

    for name in ["gpt-tools", "gpt-text", "grok-tools"] {
        let reply = replay(Responses, name).await;
        let kept: Vec<&RawValue> = serde_json::from_str(native(&reply)).unwrap();
        let sent: Vec<_> = stream(name)
            .lines()
            .filter(|line| line.ends_with(r#""type":"response.output_item.done"}"#))
            .map(|line| line.split_once(r#"{"item":"#).unwrap().1)
            .collect();
        assert_eq!(kept.len(), sent.len(), "{name}");
        for (kept, sent) in kept.into_iter().zip(sent) {
            assert!(sent.starts_with(kept.get()), "{name}: {kept} isn't {sent}");
        }
    }

    let gemini = replay(ChatCompletions, "gemini-tools").await;
    assert_eq!(
        serde_json::from_str::<Value>(native(&gemini)).unwrap(),
        json!({
            "role": "assistant",
            "content": "I will read both a.txt and b.txt in parallel.",
            "reasoning_opaque": "opaque_3",
            "tool_calls": [
                {"id": "call_2", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"a.txt\"}"}},
                {"id": "call_4", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"b.txt\"}"}},
            ],
        })
    );
}

/// The loop answers every call, so each has to be in the original too, even if its arguments make
/// no sense.
#[tokio::test]
async fn a_call_that_was_cut_off_is_still_a_call() {
    let claude = replay(Messages, "claude-cut-off-call").await;
    let gpt = replay(Responses, "gpt-cut-off-call").await;
    for (reply, id) in [(&claude, "toolu_2"), (&gpt, "call_2")] {
        assert_eq!(reply.stop, StopReason::OutputLimit);
        let [AssistantPart::ToolCall(call)] = &reply.parts[..] else {
            panic!("{:?}", reply.parts);
        };
        assert_eq!((call.id.as_str(), call.name.as_str()), (id, "write"));
        assert!(serde_json::from_str::<Value>(&call.arguments).is_err());
        assert!(native(reply).contains(id));
    }
    // Claude only accepts objects here.
    assert!(native(&claude).contains(r#""input":{}"#));

    let mut events: Vec<_> = stream("gpt-cut-off-call").split_inclusive("\n\n").collect();
    events.retain(|event| !event.contains(r#""type":"response.output_item.done""#));
    let server = Server::start([Answer::stream(&events.concat())]).await;
    let unfinished = ask(&provider(&server.url), hello(Responses)).await.unwrap();
    assert_eq!(unfinished.parts, gpt.parts);
    assert!(native(&unfinished).contains("call_2"));
}

/// It would be refused in the history.
#[tokio::test]
async fn nothing_is_not_a_reply_to_send_back() {
    let nothing = r#"data: {"choices":[{"delta":{"content":"","role":"assistant"},"finish_reason":"content_filter"}]}"#;
    let server = Server::start([
        Answer::stream(&format!("{nothing}\n\ndata: [DONE]\n\n")),
        Answer::stream(stream("gemini-text")),
    ])
    .await;
    let provider = provider(&server.url);

    let nothing = ask(&provider, hello(ChatCompletions)).await.unwrap();

    assert_eq!(
        (nothing.stop.clone(), nothing.parts.len()),
        (StopReason::Refusal, 0)
    );
    let history = vec![
        Arc::new(Message::Assistant(nothing)),
        says(Author::User, "Go on."),
    ];
    ask(&provider, request(ChatCompletions, history))
        .await
        .unwrap();
    let body = server.requests()[1].json();
    assert_eq!(body["messages"].as_array().unwrap().len(), 2, "{body}");
}

#[tokio::test]
async fn a_thought_that_was_cut_off_is_a_reply() {
    for (api, name) in [
        (Messages, "claude-cut-off-thinking"),
        (Responses, "gpt-cut-off-thinking"),
        (ChatCompletions, "gemini-cut-off"),
    ] {
        let reply = replay(api, name).await;
        assert_eq!(reply.stop, StopReason::OutputLimit, "{name}");
        let is_thinking = |part: &AssistantPart| matches!(part, AssistantPart::Thinking(_));
        assert!(reply.parts.iter().all(is_thinking), "{name}");
    }
}

#[tokio::test]
async fn a_refusal_says_why() {
    let server = Server::start([Answer::stream(stream("claude-refusal"))]).await;
    let claude = provider(&server.url);
    let claude = claude.reply(hello(Messages), MakeWay::default()).await;
    let (events, claude) = read(claude.unwrap()).await;
    let claude = claude.unwrap();
    let gpt = replay(Responses, "gpt-refusal").await;
    let why = "First you\n\nThis request was declined because it could enable cyber harm.";
    assert_eq!(
        (claude.stop, claude.parts),
        (StopReason::Refusal, vec![text(why)])
    );
    // Only then, because the agent may ask once more, and then nobody has to read it.
    assert_eq!(add_up(events), [text("First you")]);
    assert_eq!(
        (gpt.stop, gpt.parts),
        (StopReason::Refusal, vec![text("I can't help with that.")])
    );
}

/// The server's own words are for people who copy models. But users only wanted to know how far the
/// model is.
#[tokio::test]
async fn a_question_about_thoughts_is_refused_in_plain_words() {
    let details = json!({
        "type": "refusal",
        "category": "reasoning_extraction",
        "explanation": "This request was blocked as it seems to violate the Terms of Service.",
    });
    let end = json!({"stop_reason": "refusal", "stop_details": details});
    let server = Server::start([claude(&[
        json!({"type": "message_delta", "delta": end}),
        json!({"type": "message_stop"}),
    ])])
    .await;

    let reply = ask(&provider(&server.url), hello(Messages)).await.unwrap();

    let [AssistantPart::Text(why)] = &reply.parts[..] else {
        panic!("{:?}", reply.parts);
    };
    assert_eq!(reply.stop, StopReason::Refusal);
    assert!(
        why.starts_with("Claude doesn't say what it has thought"),
        "{why}"
    );
}

/// Seen with GPT when the output limit was reached.
#[tokio::test]
async fn a_reply_may_come_without_usage() {
    let recorded = stream("gpt-cut-off-thinking");
    let (start, end) = recorded.split_once(r#""usage":{"#).unwrap();
    let rest = end.split_once("},\"user\"").unwrap().1;
    let without = format!("{start}\"usage\":null,\"user\"{rest}");
    let server = Server::start([Answer::stream(&without)]).await;

    let reply = ask(&provider(&server.url), hello(Responses)).await.unwrap();

    assert_eq!((reply.stop, reply.usage), (StopReason::OutputLimit, None));
}

#[tokio::test]
async fn strict_mode_notices_lost_thinking() {
    for (api, name) in [
        (Messages, "claude-lost-thinking"),
        (Responses, "gpt-lost-thinking"),
    ] {
        let answers = || Server::start([Answer::stream(stream(name))]);
        let (relaxed, strict) = (answers().await, answers().await);
        assert!(ask(&provider(&relaxed.url), hello(api)).await.is_ok());

        let reason = ask(&provider(&strict.url).strict(), hello(api))
            .await
            .unwrap_err();

        assert_eq!(reason.kind, ModelErrorKind::Rejected);
        assert!(reason.message.contains("Lost thoughts"), "{reason}");
    }
}

/// What this thread says in the log, apart from small details.
#[derive(Clone, Default)]
struct Heard(Arc<Mutex<String>>);

impl io::Write for Heard {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        *self.0.lock().unwrap() += str::from_utf8(line).unwrap();
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The server says it again with each request until the next fresh stretch.
#[tokio::test]
async fn lost_thoughts_are_only_news_once() {
    let first = replay(Responses, "gpt-tools").await;
    let mut second = first.clone();
    let native = second.native.as_mut().unwrap();
    let body = native.body.get().replace("\"id_3\"", "\"another\"");
    native.body = RawValue::from_string(body).unwrap().into();
    let prompt = vec![says(Author::User, "Compare the files.")];
    let old = [prompt, with_results(first)].concat();
    let history = [old.clone(), with_results(second)].concat();

    let removed = |id: &str| {
        json!({ "action": "removed", "id": id, "reason": "prefix_mismatch", "type": "reasoning" })
            .to_string()
    };
    let lost = stream("gpt-lost-thinking");
    let both = [removed("id_3"), removed("another")].join(",");
    let more = &*lost.replace(&removed("id_3"), &both);
    // How much the stretch has started with, and what the log says.
    let (older, all) = (old.len(), history.len());
    let steps = [
        ("one", older, lost, "INFO session=one count=1"),
        ("two", all, more, "INFO session=two count=2"),
        ("one", older, lost, ""),
        ("one", older, more, "WARN session=one count=2 unexpected=1"),
        ("one", older, more, ""),
        // An update could do that if it didn't send the same bytes any more.
        ("three", 1, lost, "WARN session=three count=1 unexpected=1"),
    ];
    let server = Server::start(steps.map(|(_, _, answer, _)| Answer::stream(answer))).await;
    let provider = provider(&server.url);
    let heard = Heard::default();
    let writer = heard.clone();
    let log = tracing_subscriber::fmt().with_writer(move || writer.clone());
    let _log = tracing::subscriber::set_default(log.with_ansi(false).finish());
    for (session, started_with, _, expected) in steps {
        let request = ModelRequest {
            started_with,
            cache_key: session.into(),
            ..request(Responses, history.clone())
        };
        ask(&provider, request).await.unwrap();

        let line = std::mem::take(&mut *heard.0.lock().unwrap());
        let kinds = ["INFO", "WARN", "session=", "count=", "unexpected="];
        let words = line.split_whitespace();
        let words = words.filter(|word| kinds.iter().any(|kind| word.starts_with(kind)));
        assert_eq!(words.collect::<Vec<_>>().join(" "), expected, "{line}");
    }
}

/// They're only in there for information. A reply that has been paid for must not get lost
/// because a server changes them.
#[tokio::test]
async fn a_reply_survives_changes_to_the_numbers() {
    for (api, name) in APIS
        .into_iter()
        .zip(["claude-tools", "gpt-tools", "gemini-tools"])
    {
        let expected = replay(api, name).await;
        let changed = stream(name)
            .replace("\"total_nano_aiu\"", "\"other\"")
            .replace("_tokens\":", "_tokens\":-");
        let server = Server::start([Answer::stream(&changed)]).await;

        let reply = ask(&provider(&server.url), hello(api)).await.unwrap();

        assert_eq!(reply.parts, expected.parts, "{name}");
        assert_eq!(reply.usage.and_then(|usage| usage.cost), None, "{name}");
    }
}

fn claude(events: &[Value]) -> Answer {
    let events = events.iter().map(|event| format!("data: {event}\n\n"));
    Answer::stream(&events.collect::<String>())
}

#[tokio::test]
async fn a_call_without_arguments_has_empty_ones() {
    let block = json!({"type": "tool_use", "id": "toolu_1", "name": "list", "input": {}});
    let server = Server::start([claude(&[
        json!({"type": "content_block_start", "index": 0, "content_block": block}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
        json!({"type": "message_stop"}),
    ])])
    .await;
    let stream = provider(&server.url)
        .reply(hello(Messages), MakeWay::default())
        .await
        .unwrap();

    let (events, reply) = read(stream).await;

    let reply = reply.unwrap();
    assert_eq!(reply.parts, [call("toolu_1", "list", "{}")]);
    assert_eq!(add_up(events), reply.parts);
}

/// Claude sometimes says that it stops for a call, but there's none. It wasn't done yet, so the
/// loop should know.
#[tokio::test]
async fn a_forgotten_call_is_not_the_end_of_a_turn() {
    let block = json!({"type": "text", "text": "Let me look."});
    let server = Server::start([claude(&[
        json!({"type": "content_block_start", "index": 0, "content_block": block}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
        json!({"type": "message_stop"}),
    ])])
    .await;

    let reply = ask(&provider(&server.url), hello(Messages)).await.unwrap();

    assert_eq!(
        (reply.stop, reply.parts),
        (
            StopReason::Other("tool_use".into()),
            vec![text("Let me look.")]
        )
    );
}
