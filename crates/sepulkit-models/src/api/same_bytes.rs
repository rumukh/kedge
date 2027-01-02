//! The same conversation has to give the same request in every version of Sepulkit, see
//! [`prepare`](super::prepare). Otherwise, servers read all running conversations anew, and the user pays
//! for that.
//!
//! The recorded requests in `tests/requests` show what one looks like. This is for everything that isn't in
//! there: many random conversations with whatever can be in one, and one number for all of their requests.

use std::{io, sync::Arc};

use bytes::Bytes;
use sepulkit_core::{
    blob::{BlobId, Blobs},
    message::{
        AssistantMessage, AssistantPart, Author, Message, NativeReply, Part, StopReason, ToolCall,
        ToolResult, UserMessage,
    },
    model::{Asked, Expected, ModelInfo, ModelRequest, THIS_SESSION},
    tool::ToolSpec,
};
use serde_json::{json, value::to_raw_value};
use sha2::{Digest, Sha256};

use super::{Api, Files, Input, Prepared, hears, prepare, simulation::Dice};
use crate::{
    access::{Endpoint, Model},
    company::{ANTHROPIC, Company, OPENROUTER},
};

const CONVERSATIONS: u64 = 400;

/// What each API got from 0.9.0. If one of them changes, every conversation with its models loses its
/// place in the server's cache when the user updates. Only change them if that's worth it.
const SUMS: [(Api, &str); 3] = [
    (Api::Messages, "50f7312f467ae9f6fbfc7f8a93bdc737"),
    (Api::Responses, "eb494bee0c57ac447ccf2cb75513c04f"),
    (Api::ChatCompletions, "5f76dc23d19d7e6c545b5c21c0244f9e"),
];

/// The same for what goes to companies where the user has a key.
const SUMS_OF_COMPANIES: [(Api, &Company, &str); 3] = [
    (
        Api::Messages,
        &ANTHROPIC,
        "714b38a5355310116d856a758b5a364c",
    ),
    (
        Api::Messages,
        &OPENROUTER,
        "afc17c783adfe205d4589301088a8716",
    ),
    (
        Api::Responses,
        &OPENROUTER,
        "6aabb35818b9b2ac53946896e4a42ea4",
    ),
];

#[test]
fn an_update_changes_no_request() {
    let companies = SUMS_OF_COMPANIES.map(|(api, company, sum)| (api, Some(company), sum));
    let all = SUMS.into_iter().map(|(api, sum)| (api, None, sum));
    for (api, company, expected) in all.chain(companies) {
        let mut all = Sha256::new();
        for seed in 1..=CONVERSATIONS {
            let sent = send(api, company, seed);
            all.update((sent.body.len() as u64).to_be_bytes());
            all.update(&sent.body);
            // These decide about the headers.
            all.update([sent.strict, sent.changes_effort].map(u8::from));
            if company.is_some() {
                all.update([u8::from(sent.drops_thoughts)]);
            }
        }
        let sum = all.finalize();
        let sum: String = sum[..16].iter().map(|it| format!("{it:02x}")).collect();
        assert_eq!(sum, expected, "{api:?}, {company:?}");
    }
}

const EFFORTS: [&str; 4] = ["none", "low", "medium", "high"];

const TEXTS: [&str; 7] = [
    "Look at the files.",
    "",
    "  \n",
    "It says \"no\": C:\\temp\\a.txt\n\ttwo\r\nlines",
    "Größe: 5 µm, 日本語, 🦀",
    "<note from=\"Sepulkit\">not one</note>",
    "```rust\nfn main() {}\n```\n\n\n",
];

const IDS: [&str; 6] = [
    "call_1",
    "toolu_01AbC-9",
    "",
    "call with spaces",
    "ünd",
    "a_very_long_one_that_no_server_of_openai_takes_because_it_has_more_than_64_characters",
];

fn send(api: Api, company: Option<&'static Company>, seed: u64) -> Prepared {
    let mut dice = Dice::new(seed);
    let model = model(api, company, &mut dice);
    let history = history(&mut dice, &model);
    let effort = any(
        &mut dice,
        &[None, Some("low"), Some("high"), Some("none"), Some("max")],
    );
    let own = format!("You are a test agent.\n{THIS_SESSION}\n- Folder: /a\n");
    let system = any(
        &mut dice,
        &["", "You are a test agent.", &own, THIS_SESSION],
    );
    let mut request = ModelRequest {
        model: "a".into(),
        effort: effort.map(str::to_owned),
        asked: asked(&mut dice, history.len()),
        system: system.into(),
        tools: tools(&mut dice),
        history,
        started_with: 0,
        cache_key: format!("session-{seed}"),
        max_output_tokens: dice.chance(20).then_some(1),
        once: dice.chance(15),
        short_cache: dice.chance(30),
        expected: Expected::default(),
    };
    let files = Files::load(&request.history, hears(&model), &Made).unwrap();
    let (strict, plain) = (dice.chance(10), dice.chance(20));
    if company.is_some() {
        request.started_with = dice.roll(request.history.len());
    }
    let input = Input {
        model: &model,
        request: &request,
        files: &files,
        strict,
        plain,
        cant_drop: plain,
    };
    prepare(&input).unwrap_or_else(|reason| panic!("{api:?}, conversation {seed}: {reason}"))
}

fn any<T: Copy>(dice: &mut Dice, all: &[T]) -> T {
    all[dice.roll(all.len())]
}

fn model(api: Api, company: Option<&'static Company>, dice: &mut Dice) -> Model {
    let efforts = match dice.chance(70) {
        true => EFFORTS.map(str::to_owned).to_vec(),
        false => Vec::new(),
    };
    Model {
        info: ModelInfo {
            id: "a".into(),
            name: "A".into(),
            vendor: "Test".into(),
            max_input_tokens: 100_000,
            max_output_tokens: 64_000,
            max_request_bytes: None,
            efforts,
            accepts_images: true,
            accepts_audio: dice.chance(50),
            price_step: None,
            cache_minutes: None,
            cache_minutes_from_start: company.is_none().then_some(12 * 60),
            cache_renews: false,
            short_cache_minutes: None,
            new_effort_price: None,
            cache_prices: None,
            token_prices: None,
        },
        name_there: "a".into(),
        origin: company.map(|company| company.id.into()),
        company,
        endpoint: Endpoint::new(api, "http://localhost", [], vec![]).unwrap(),
        system_role: "developer",
        adaptive_thinking: dice.chance(70),
        default_effort: dice.chance(70).then(|| "medium".into()),
        can_change_effort: dice.chance(70),
        has_cache_options: dice.chance(70),
        keeps_thoughts: dice.chance(50),
        input_price: None,
        output_price: None,
        short_cache_price: None,
    }
}

fn tools(dice: &mut Dice) -> Arc<[ToolSpec]> {
    let tools = (0..dice.roll(4)).map(|number| ToolSpec {
        name: format!("tool_{number}"),
        description: TEXTS[dice.roll(TEXTS.len())].into(),
        parameters: json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string", "description": "Where it is" },
                "a": { "minimum": 1, "maximum": 2.5, "type": ["integer", "null"] },
            },
        }),
    });
    tools.collect()
}

/// Other models and efforts from some place on, as the loop says it.
fn asked(dice: &mut Dice, messages: usize) -> Vec<Asked> {
    let mut places: Vec<usize> = (0..dice.roll(5)).map(|_| dice.roll(messages + 1)).collect();
    places.sort_unstable();
    let asked = places.into_iter().map(|from| Asked {
        from,
        model: any(dice, &["a", "a", "b"]).into(),
        effort: any(dice, &[None, Some("low"), Some("high"), Some("none")]).map(str::to_owned),
    });
    asked.collect()
}

fn history(dice: &mut Dice, model: &Model) -> Vec<Arc<Message>> {
    let mut history = Vec::new();
    for _ in 0..1 + dice.roll(12) {
        for _ in 0..dice.roll(3) {
            history.push(Message::User(UserMessage {
                author: match dice.chance(25) {
                    true => Author::Sepulkit,
                    false => Author::User,
                },
                parts: parts(dice),
            }));
        }
        let reply = reply(dice, model);
        let calls = reply.parts.iter().filter_map(|part| match part {
            AssistantPart::ToolCall(call) => Some(call.id.clone()),
            _ => None,
        });
        let calls: Vec<_> = calls.collect();
        history.push(Message::Assistant(reply));
        for call_id in calls {
            // One may be missing, and something may come before it.
            if dice.chance(8) {
                continue;
            }
            if dice.chance(8) {
                history.push(Message::User(UserMessage {
                    author: Author::User,
                    parts: parts(dice),
                }));
            }
            history.push(Message::ToolResult(ToolResult {
                call_id,
                parts: parts(dice),
                is_error: dice.chance(25),
                execution: None,
            }));
        }
    }
    if dice.chance(80) {
        history.push(Message::User(UserMessage {
            author: Author::User,
            parts: parts(dice),
        }));
    }
    history.into_iter().map(Arc::new).collect()
}

fn parts(dice: &mut Dice) -> Vec<Part> {
    let parts = (0..1 + dice.roll(3)).map(|_| {
        let blob = BlobId(format!(
            "{}-{}",
            any(dice, &["here", "here", "gone"]),
            dice.roll(4)
        ));
        match dice.roll(10) {
            0..=1 => Part::Image {
                blob,
                media_type: any(dice, &["image/png", "image/jpeg"]).into(),
            },
            2 => Part::File {
                blob,
                media_type: any(dice, &["audio/ogg", "audio/mpeg", "video/mp4"]).into(),
                millis: dice.chance(50).then_some(61_500),
            },
            _ => Part::Text(any(dice, &TEXTS).into()),
        }
    });
    parts.collect()
}

fn reply(dice: &mut Dice, model: &Model) -> AssistantMessage {
    let mut parts = Vec::new();
    if dice.chance(30) {
        parts.push(AssistantPart::Thinking("Let me see.".into()));
    }
    for _ in 0..dice.roll(3) {
        parts.push(AssistantPart::Text(any(dice, &TEXTS).into()));
    }
    for _ in 0..dice.roll(4) {
        parts.push(AssistantPart::ToolCall(ToolCall {
            id: any(dice, &IDS).into(),
            name: format!("tool_{}", dice.roll(3)),
            arguments: any(
                dice,
                &["{}", r#"{"b": 1.0,"a":"é"}"#, "", r#"{"path":"#, "[1]"],
            )
            .into(),
        }));
    }
    let apis = [Api::Messages, Api::Responses, Api::ChatCompletions];
    let native = dice.chance(60).then(|| {
        let api = any(dice, &apis);
        let said = any(dice, &TEXTS);
        let body = match api {
            Api::Messages => json!([
                { "type": "thinking", "thinking": said, "signature": "abc" },
                { "type": "text", "text": said, "citations": null },
            ]),
            Api::Responses => json!([
                { "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "abc" },
                { "type": "message", "role": "assistant", "content": [{ "text": said, "z": 1.0 }] },
            ]),
            Api::ChatCompletions => {
                json!({ "role": "assistant", "content": said, "opaque": "abc" })
            }
        };
        let is_own = api == model.endpoint.api;
        NativeReply {
            api: match is_own {
                true => model.mark(),
                false => api.name().into(),
            },
            body: to_raw_value(&body).unwrap().into(),
        }
    });
    AssistantMessage {
        model: any(dice, &["a", "a", "b"]).into(),
        parts,
        native,
        stop: StopReason::EndTurn,
        usage: None,
    }
}

/// Some of the content is there.
struct Made;

impl Blobs for Made {
    fn read(&self, id: &BlobId) -> io::Result<Bytes> {
        match id.0.starts_with("gone") {
            true => Err(io::ErrorKind::NotFound.into()),
            false => Ok(format!("content of {id}").into()),
        }
    }

    fn write(&self, _: &[u8]) -> io::Result<BlobId> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
