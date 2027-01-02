//! Replies that have to make way for something new. They only end between two pieces, and everything
//! before that is as it came.

use std::time::Duration;

use futures_util::{future::join_all, stream};
use sepulkit_core::message::{AssistantPart, StopReason, Usage};
use sepulkit_models::{Limits, OPENROUTER};
use serde_json::{Value, json};
use tokio::{sync::mpsc::UnboundedSender, time::timeout};

use super::{
    replies::{add_up, native, replay, stream as recorded},
    server::*,
    *,
};

/// How long more of a reply may come when it could end. Usually, it's less, but computers that run
/// tests may be busy.
const MORE: Duration = Duration::from_secs(1);
/// By then, a reply has ended if it can, and somebody has read everything that was sent.
const LONG: Duration = Duration::from_millis(1_500);
/// For tests in which nothing may end by itself.
const NEVER: Duration = Duration::from_secs(3_600);

const REPLIES: [(Api, &str); 6] = [
    (Api::Messages, "claude-thinking"),
    (Api::Messages, "claude-tools"),
    (Api::Responses, "gpt-text"),
    (Api::Responses, "gpt-tools"),
    (Api::Responses, "grok-tools"),
    (Api::ChatCompletions, "gemini-tools"),
];

/// A reply that arrives while the test looks at it.
struct Live {
    server: Server,
    provider: Provider<TestAccess>,
    events: UnboundedSender<String>,
    reply: ReplyStream,
    way: MakeWay,
}

impl Live {
    async fn start(api: Api) -> Self {
        Self::with(hello(api), MORE, |_| ()).await
    }

    async fn with(
        request: ModelRequest,
        more: Duration,
        change: impl FnOnce(&mut TestAccess),
    ) -> Self {
        let (events, answer) = Answer::live();
        let next = Answer::new(400, "text/plain", "enough");
        let server = Server::start([answer, next]).await;
        let mut access = TestAccess::new(&server.url);
        change(&mut access);
        let limits = Limits {
            more,
            ..Limits::default()
        };
        let provider = Provider::with_limits(access, Arc::new(TestBlobs::default()), limits);
        let provider = provider.unwrap();
        let way = MakeWay::default();
        let reply = provider.reply(request, way.clone()).await.unwrap();
        Self {
            server,
            provider,
            events,
            reply,
            way,
        }
    }

    fn send(&self, events: &[&str]) {
        // Nothing would break the connection.
        if !events.concat().is_empty() {
            self.events.send(events.concat()).unwrap();
        }
    }

    /// What's shown until nothing more comes for a long time. The reply must not end by then.
    async fn goes_on(&mut self) -> Vec<ReplyEvent> {
        let mut events = Vec::new();
        while let Ok(event) = timeout(LONG, self.reply.next()).await {
            match event.expect("it has ended").unwrap() {
                ReplyEvent::Finished(reply) => panic!("it has ended: {reply:?}"),
                event => events.push(event),
            }
        }
        events
    }

    /// The rest of a reply that has to end without anything more from the server.
    async fn ends(self) -> (Vec<ReplyEvent>, AssistantMessage) {
        let (shown, reply) = timeout(Duration::from_secs(60), read(self.reply))
            .await
            .expect("it doesn't end");
        // There's no way back to a reply that nobody reads any more.
        self.server.client_gone().await;
        (shown, reply.unwrap())
    }
}

/// The recorded events of a reply, and for each place between them, how many pieces have begun by then
/// and how many are finished.
fn events(name: &str) -> (Vec<&'static str>, Vec<(usize, usize)>) {
    let events: Vec<_> = recorded(name).split_inclusive("\n\n").collect();
    let mut places = vec![(0, 0)];
    for event in &events {
        let is = |kind: &str| usize::from(event.contains(&format!("\"type\":\"{kind}\"")));
        // Each call of Gemini comes all at once.
        let is_call = usize::from(event.contains("\"tool_calls\":[{"));
        let (begun, finished) = places[places.len() - 1];
        places.push((
            begun + is("content_block_start") + is("response.output_item.added") + is_call,
            finished + is("content_block_stop") + is("response.output_item.done") + is_call,
        ));
    }
    (events, places)
}

/// Where so many pieces are finished for the first time.
fn end_of(piece: usize, places: &[(usize, usize)]) -> usize {
    places.iter().position(|place| place.1 >= piece).unwrap()
}

/// As they go back to the server.
fn pieces(api: Api, reply: &AssistantMessage) -> Vec<String> {
    let native: Value = serde_json::from_str(native(reply)).unwrap();
    let pieces = match api {
        Api::ChatCompletions => &native["tool_calls"],
        _ => &native,
    };
    let pieces = pieces.as_array().unwrap().iter();
    pieces.map(Value::to_string).collect()
}

/// The reply ends with so many of the pieces of the whole one, and that's what everybody has seen.
fn check(
    about: &str,
    api: Api,
    (whole, count): (&AssistantMessage, usize),
    (shown, reply): (Vec<ReplyEvent>, AssistantMessage),
) {
    assert_eq!(reply.stop, StopReason::made_way(), "{about}");
    assert_eq!(pieces(api, &reply), pieces(api, whole)[..count], "{about}");
    assert!(whole.parts.starts_with(&reply.parts), "{about}");
    assert_eq!(add_up(shown), reply.parts, "{about}");
}

/// Somebody wants something from the start, and then it depends on what arrives.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_ends_between_two_pieces() {
    let mut cases = Vec::new();
    for (api, name) in REPLIES {
        let whole = Arc::new(replay(api, name).await);
        let (events, places) = events(name);
        let all = places[places.len() - 1].1;
        assert_eq!(pieces(api, &whole).len(), all, "{name}");
        for count in 1..=all {
            let end = end_of(count, &places);
            cases.push((api, name, events[..end].concat(), count, whole.clone()));
            // Also if there's a bit of the next one.
            if count < all && places[end + 1].1 == count {
                cases.push((api, name, events[..=end].concat(), count, whole.clone()));
            }
        }
    }
    let cases = cases
        .into_iter()
        .map(|(api, name, events, count, whole)| async move {
            let live = Live::start(api).await;
            live.way.set(true);
            live.send(&[&events]);
            let about = format!("{name}, {count} pieces");
            check(&about, api, (&whole, count), live.ends().await);
        });
    join_all(cases).await;
}

/// It's being read all the time, and the wish comes somewhere in the middle of it.
#[tokio::test(flavor = "multi_thread")]
async fn whatever_has_begun_is_finished_first() {
    let mut cases = Vec::new();
    for (api, name) in REPLIES {
        let whole = Arc::new(replay(api, name).await);
        let places = events(name).1;
        let is_change = |at: &usize| places[*at] != places[at - 1];
        let changes: Vec<usize> = (1..places.len()).filter(is_change).collect();
        // The places where a piece begins or ends, and the ones directly before.
        for at in changes.iter().flat_map(|at| [at - 1, *at]) {
            cases.push((api, name, at, whole.clone()));
        }
    }
    assert!(cases.len() > 50, "only {} cases", cases.len());
    let cases = stream::iter(cases).map(|(api, name, at, whole)| async move {
        let (events, places) = events(name);
        let mut live = Live::start(api).await;
        live.send(&events[..at]);
        let mut shown = live.goes_on().await;

        live.way.set(true);
        let count = places[at].0.max(1);
        if places[at].1 < count {
            // It's in the middle of something. That only ends with its last event.
            shown.extend(live.goes_on().await);
            let end = end_of(count, &places);
            live.send(&events[at..end - 1]);
            shown.extend(live.goes_on().await);
            live.send(&events[end - 1..end]);
        }
        let (rest, reply) = live.ends().await;
        shown.extend(rest);
        let about = format!("{name}, wanted after event {at}");
        check(&about, api, (&whole, count), (shown, reply));
    });
    cases.buffer_unordered(100).count().await;
}

/// The user takes the prompt back, so nothing may be different. What was held back until then is shown at
/// once.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_goes_on_if_nobody_wants_it_to_make_way_any_more() {
    let cases = REPLIES.map(|(api, name)| async move {
        let whole = replay(api, name).await;
        let (events, places) = events(name);
        let end = end_of(1, &places);
        let last = end_of(places[places.len() - 1].1, &places);
        let cases = (end - 1..=last.min(end + 3)).map(|at| {
            let (events, places, whole) = (&events, &places, &whole);
            async move {
                let mut live = Live::with(hello(api), NEVER, |_| ()).await;
                let mut other = Live::start(api).await;
                live.way.set(true);
                live.send(&events[..at.min(end)]);
                other.send(&events[..at]);
                let mut shown = live.goes_on().await;
                live.send(&events[at.min(end)..at]);
                let more = live.goes_on().await;
                if places[at].1 == 1 {
                    assert_eq!(add_up(more), [], "{name}: it may be left out");
                } else {
                    shown.extend(more);
                }

                live.way.set(false);
                shown.extend(live.goes_on().await);
                let expected = other.goes_on().await;
                assert_eq!(format!("{shown:?}"), format!("{expected:?}"), "{name}");
                live.send(&events[at..]);
                let (rest, reply) = read(live.reply).await;
                shown.extend(rest);
                let reply = reply.unwrap();
                assert_eq!(format!("{reply:?}"), format!("{whole:?}"), "{name}");
                assert_eq!(add_up(shown), reply.parts, "{name}");
            }
        });
        join_all(cases).await;
    });
    join_all(cases).await;
}

/// It was at its last piece. So it's no different from any other reply, and has its real price.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_that_comes_to_its_end_in_time_is_complete() {
    let cases = REPLIES.map(|(api, name)| async move {
        let whole = replay(api, name).await;
        let (events, places) = events(name);
        let last = end_of(places[places.len() - 1].1, &places);
        let mut live = Live::with(hello(api), NEVER, |_| ()).await;
        live.send(&events[..last]);
        live.goes_on().await;
        live.way.set(true);
        live.goes_on().await;
        live.send(&events[last..]);
        let reply = read(live.reply).await.1.unwrap();
        assert_eq!(format!("{reply:?}"), format!("{whole:?}"), "{name}");
    });
    join_all(cases).await;
}

/// How a stream can end without the end of a reply.
#[derive(Clone, Copy, Debug)]
enum Trouble {
    IsOver,
    BreaksOff,
    /// The server says so, maybe together with the last event before that.
    Says {
        at_once: bool,
    },
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_finished_survives_what_goes_wrong_after_that() {
    let (now, later) = (
        Trouble::Says { at_once: true },
        Trouble::Says { at_once: false },
    );
    let troubles = [Trouble::IsOver, Trouble::BreaksOff, now, later];
    let cases = REPLIES
        .iter()
        .flat_map(|reply| troubles.map(|trouble| (*reply, trouble)));
    let cases = cases.flat_map(|case| [true, false].map(|is_wanted| (case, is_wanted)));
    let cases = cases.map(|(((api, name), trouble), is_wanted)| async move {
        let (events, places) = events(name);
        let mut live = Live::with(hello(api), NEVER, |_| ()).await;
        live.way.set(is_wanted);
        let end = end_of(1, &places);
        let problem = format!("data: {}\n\n", failures::problem(api));
        let last = match trouble {
            Trouble::Says { at_once: true } => &problem,
            _ => "",
        };
        live.send(&[&events[..end].concat(), last]);
        match trouble {
            Trouble::Says { at_once: true } => {}
            _ => _ = live.goes_on().await,
        }
        match trouble {
            Trouble::IsOver => live.events = Answer::live().0,
            Trouble::BreaksOff => live.events.send(String::new()).unwrap(),
            Trouble::Says { at_once: false } => live.send(&[&problem]),
            Trouble::Says { at_once: true } => {}
        }
        match (is_wanted, read(live.reply).await.1) {
            (true, Ok(reply)) => {
                assert_eq!(reply.stop, StopReason::made_way(), "{name} {trouble:?}");
                assert_eq!(pieces(api, &reply).len(), 1, "{name} {trouble:?}");
            }
            (false, Err(_)) => {}
            (_, other) => panic!("{name} {trouble:?}: {other:?}"),
        }
    });
    join_all(cases).await;
}

/// Gemini could write something after a call, and nobody could say when that's complete. So it comes with
/// the next call, or not at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_text_after_a_call_isnt_cut_off() {
    let api = Api::ChatCompletions;
    let (events, places) = events("gemini-tools");
    let first = end_of(1, &places);
    let choice = json!({ "index": 0, "delta": { "content": "And now", "role": "assistant" } });
    let text = json!({ "id": "id_1", "model": "gemini", "choices": [choice] });
    let text = format!("data: {text}\n\n");
    let is_there = |reply: &AssistantMessage| format!("{:?}", reply.parts).contains("And now");

    let mut live = Live::start(api).await;
    live.send(&[&events[..first].concat(), &text]);
    let mut shown = live.goes_on().await;
    live.way.set(true);
    shown.extend(live.goes_on().await);
    live.send(&events[first..=first]);
    let (rest, reply) = live.ends().await;
    shown.extend(rest);
    assert_eq!(pieces(api, &reply).len(), 2);
    assert!(is_there(&reply));
    assert_eq!(add_up(shown), reply.parts);

    let mut live = Live::with(hello(api), LONG * 3, |_| ()).await;
    live.send(&events[..first]);
    let mut shown = live.goes_on().await;
    live.way.set(true);
    live.send(&[&text]);
    let (rest, reply) = live.ends().await;
    shown.extend(rest);
    assert_eq!(pieces(api, &reply).len(), 1);
    assert!(!is_there(&reply));
    assert_eq!(add_up(shown), reply.parts);
}
/// Some models get none of their earlier thoughts with a new prompt. A thought alone would be lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_that_forgets_its_thoughts_has_to_say_something_first() {
    for (api, name) in [
        (Api::Messages, "claude-thinking"),
        (Api::Responses, "grok-tools"),
    ] {
        let (events, places) = events(name);
        let at = |finished| places.iter().position(|place| place.1 == finished).unwrap();
        let mut live = Live::with(hello(api), MORE, |access| access.is_old = true).await;
        live.way.set(true);
        live.send(&events[..at(1)]);
        live.goes_on().await;
        live.send(&events[at(1)..at(2)]);
        let reply = read(live.reply).await.1.unwrap();
        assert_eq!(reply.stop, StopReason::made_way(), "{name}");
        assert_eq!(pieces(api, &reply).len(), 2, "{name}");
    }
}

/// A server only says at the end how much that was. Claude's says at least how large the request was. How
/// long a thought was shows in how long it is when it's sealed.
#[tokio::test(flavor = "multi_thread")]
async fn what_it_has_cost_is_an_estimate() {
    let sealed = |length: usize| "s".repeat(length);
    let used = json!({
        "input_tokens": 4, "cache_creation_input_tokens": 996, "cache_read_input_tokens": 4_000,
    });
    let thought = json!({ "type": "thinking", "thinking": "Hm.", "signature": "" });
    let seal = json!({ "type": "signature_delta", "signature": sealed(3_600) });
    let claude = vec![
        json!({ "type": "message_start", "message": { "usage": used } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": thought }),
        json!({ "type": "content_block_delta", "index": 0, "delta": seal }),
        json!({ "type": "content_block_stop", "index": 0 }),
    ];
    let thought = json!({
        "type": "reasoning", "id": "a", "summary": [], "encrypted_content": sealed(26_700),
    });
    let gpt = vec![json!({
        "type": "response.output_item.done", "output_index": 0, "item": thought,
    })];
    let function = json!({ "name": "read", "arguments": "{\"path\":\"a.txt\"}" });
    let call = json!({ "id": "a", "index": 0, "type": "function", "function": function });
    let delta = json!({ "reasoning_opaque": sealed(4_500), "tool_calls": [call] });
    let gemini = vec![json!({ "choices": [{ "index": 0, "delta": delta }] })];
    let expected = Expected {
        input: 9_000,
        cached: 8_000,
    };
    for (api, events, (input, cached, written), output) in [
        (Api::Messages, claude, (5_000, 4_000, 996), 1_000),
        (Api::Responses, gpt.clone(), (9_000, 8_000, 0), 1_000),
        (Api::ChatCompletions, gemini, (9_000, 8_000, 0), 1_055),
    ] {
        for (is_large, short_cache) in [(false, false), (true, false), (false, true)] {
            let request = ModelRequest {
                expected,
                short_cache,
                ..hello(api)
            };
            let live = Live::with(request, MORE, |access| {
                access.has_prices = true;
                access.price_step = is_large.then_some(PriceStep {
                    tokens: 4_999,
                    input: 2.0,
                    output: 1.5,
                });
            });
            let live = live.await;
            live.way.set(true);
            let events: Vec<String> = events.iter().map(|it| format!("data: {it}\n\n")).collect();
            live.send(&[&events.concat()]);
            let usage = live.ends().await.1.usage.unwrap();
            let read = cached + if short_cache { 12 } else { 20 } * (input - cached);
            let micros = match is_large {
                false => read + 50 * output,
                true => 2 * read + 75 * output,
            };
            let cost = Some(Cost {
                is_estimate: true,
                ..credits(micros)
            });
            let expected = Usage {
                input,
                cache_read: cached,
                cache_write: written,
                output,
                cost,
            };
            assert_eq!(usage, expected, "{api:?}, large: {is_large}");
        }
    }

    // If OpenRouter doesn't hear what was in the cache, it takes the normal price for all of it.
    let request = ModelRequest {
        model: "openrouter/gpt".into(),
        expected,
        ..hello(Api::Responses)
    };
    let live = Live::with(request, MORE, |access| {
        access.has_prices = true;
        (access.origin, access.company) = (Some("openrouter"), Some(&OPENROUTER));
    });
    let live = live.await;
    live.way.set(true);
    live.send(&[&format!("data: {}\n\n", gpt[0])]);
    let usage = live.ends().await.1.usage.unwrap();
    assert_eq!((usage.input, usage.cache_read), (9_000, 0));
    let cost = usage.cost.unwrap();
    assert_eq!(cost.nanos, credits(10 * 9_000 + 50 * 1_000).nanos);

    // By its server's count, the recorded one had 112 tokens. Limits have to hold, so more is better than less.
    let (events, places) = events("claude-tools");
    let live = Live::start(Api::Messages).await;
    live.way.set(true);
    live.send(&events[..end_of(3, &places)]);
    let output = live.ends().await.1.usage.unwrap().output;
    assert!((112..=150).contains(&output), "{output} tokens");
}

/// The next request has everything that was finished, exactly as it came, also a thought alone.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_finished_goes_back_to_the_server() {
    for (api, name, path) in [
        (Api::Messages, "claude-thinking", "/messages/1/content"),
        (Api::Responses, "grok-tools", "/input"),
        (
            Api::ChatCompletions,
            "gemini-tools",
            "/messages/2/tool_calls",
        ),
    ] {
        let (events, places) = events(name);
        let first = places.iter().position(|place| place.1 == 1).unwrap();
        let live = Live::start(api).await;
        live.way.set(true);
        live.send(&events[..first]);
        let reply = read(live.reply).await.1.unwrap();
        let kept = pieces(api, &reply);
        let is_thought = |part: &AssistantPart| matches!(part, AssistantPart::Thinking(_));
        assert_eq!(
            reply.parts.iter().all(is_thought),
            api != Api::ChatCompletions
        );
        let mut history = vec![
            says(Author::User, "Hello"),
            Arc::new(Message::Assistant(reply)),
            says(Author::User, "Wait."),
        ];
        let request = |history: &[Arc<Message>]| request(api, history.to_vec());
        ask(&live.provider, request(&history)).await.unwrap_err();
        let body = live.server.requests()[1].json();
        let sent = body.pointer(path).unwrap().as_array().unwrap().clone();
        let sent: Vec<String> = sent.iter().map(Value::to_string).collect();
        assert!(sent.contains(&kept[0]), "{name}: {body}");

        // Without its original, nothing is left of a thought. That's no reason to send an empty reply.
        let Message::Assistant(reply) = Arc::make_mut(&mut history[1]) else {
            unreachable!("it's the reply");
        };
        reply.native = None;
        let server = Server::start([Answer::new(400, "text/plain", "enough")]).await;
        ask(&provider(&server.url), request(&history))
            .await
            .unwrap_err();
        let body = String::from_utf8(server.requests()[0].body.clone()).unwrap();
        let is_there = body.contains("\"assistant\"") || body.contains("function_call");
        assert_eq!(is_there, api == Api::ChatCompletions, "{name}: {body}");
    }
}
