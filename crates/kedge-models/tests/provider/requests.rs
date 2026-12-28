//! What the server gets.

use std::{env, fs, path::Path, process::Command};

use kedge_core::message::{AssistantPart, StopReason, ToolCall, ToolResult};
use serde_json::Value;
use tokio::task::spawn_blocking;

use super::{replies::replay, replies::stream, server::*, *};

const PICTURE: &[u8] = b"not really a picture";

fn blobs() -> Arc<TestBlobs> {
    Arc::new(TestBlobs(HashMap::from([
        ("picture", Ok(PICTURE)),
        ("locked", Err(io::ErrorKind::PermissionDenied)),
    ])))
}

fn picture(blob: &str) -> Part {
    Part::Image {
        blob: BlobId(blob.into()),
        media_type: "image/png".into(),
    }
}

fn result(call: &str, parts: Vec<Part>, is_error: bool) -> Arc<Message> {
    Arc::new(Message::ToolResult(ToolResult {
        call_id: call.into(),
        parts,
        is_error,
    }))
}

fn reply(parts: Vec<AssistantPart>) -> Arc<Message> {
    Arc::new(Message::Assistant(AssistantMessage {
        model: "gone".into(),
        parts,
        native: None,
        stop: StopReason::EndTurn,
        usage: None,
    }))
}

fn call(id: &str, arguments: &str) -> AssistantPart {
    AssistantPart::ToolCall(ToolCall {
        id: id.into(),
        name: "read".into(),
        arguments: arguments.into(),
    })
}

/// A saved conversation with everything that can happen: replies of all APIs and a note that
/// arrived between two results, a failed call, images of which one is gone, an empty result, and
/// a reply that the user has cut short.
fn conversation() -> Vec<Arc<Message>> {
    serde_json::from_str(include_str!("../requests/conversation.json")).unwrap()
}
/// The request that the server gets for a conversation.
async fn sent(api: Api, history: Vec<Arc<Message>>) -> server::Request {
    let server = Server::start([Answer::new(400, "text/plain", "enough")]).await;
    send(&server.url, api, history).await;
    server.requests().remove(0)
}

async fn send(url: &str, api: Api, history: Vec<Arc<Message>>) {
    let provider = Provider::new(TestAccess::new(url), blobs()).unwrap();
    let refused = provider.reply(request(api, history)).await;
    assert_eq!(
        refused.err().unwrap().message,
        "The model's server refused the request: enough"
    );
}

/// Compares requests with saved ones, byte by byte.
///
/// If this fails, **every running session loses its prompt cache and the newest models lose
/// their earlier thinking** with the next version of Kedge. If it's worth that, run the test with
/// `ACCEPT_NEW_REQUESTS=1`.
#[tokio::test]
async fn requests_stay_the_same_in_every_version() {
    let history = conversation();
    for (api, name) in APIS
        .into_iter()
        .zip(["messages", "responses", "chat-completions"])
    {
        let body = sent(api, history.clone()).await.body;
        let path = Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = path.join(format!("tests/requests/{name}.json"));
        if env::var_os("ACCEPT_NEW_REQUESTS").is_some() {
            fs::write(&path, &body).unwrap();
        }
        let saved = fs::read(&path).unwrap_or_default();
        if body != saved {
            let same = body.iter().zip(&saved).take_while(|(a, b)| a == b);
            let start = same.count().saturating_sub(60);
            let part = |bytes: &[u8]| {
                let end = bytes.len().min(start + 160);
                String::from_utf8_lossy(&bytes[start..end]).into_owned()
            };
            panic!(
                "Read the comment of this test.\n{name} was: {}\n{name} is:  {}",
                part(&saved),
                part(&body)
            );
        }
    }
}

/// Claude's server only finds a conversation in its cache if it gets the same once more. That's how
/// Kedge keeps it there while the user is away.
#[tokio::test]
async fn asking_for_a_single_token_changes_nothing_else() {
    let refusals = [(); 2].map(|()| Answer::new(400, "text/plain", "enough"));
    let server = Server::start(refusals).await;
    let provider = Provider::new(TestAccess::new(&server.url), blobs()).unwrap();
    for max_output_tokens in [None, Some(1)] {
        let request = ModelRequest {
            max_output_tokens,
            ..request(Api::Messages, conversation())
        };
        assert!(provider.reply(request).await.is_err());
    }
    let bodies = server.requests().into_iter();
    let bodies: Vec<_> = bodies
        .map(|request| String::from_utf8(request.body).unwrap())
        .collect();
    let expected = bodies[0].replacen("\"max_tokens\":64000", "\"max_tokens\":1", 1);
    assert_ne!(bodies[0], expected);
    assert_eq!(bodies[1], expected);
}

const SAVED: &str = "KEDGE_TEST_CONVERSATION";
const SERVER: &str = "KEDGE_TEST_SERVER";

/// A process that goes on with a conversation has to send what the first one would have sent.
#[tokio::test]
async fn another_process_sends_the_same_bytes() {
    let mut history = vec![says(Author::User, "Compare the files.")];
    for (api, name) in APIS.into_iter().zip(EXAMPLES) {
        let reply = replay(api, name).await;
        let results: Vec<_> = reply
            .parts
            .iter()
            .filter_map(|part| match part {
                AssistantPart::ToolCall(call) => Some(result(&call.id, vec![], false)),
                _ => None,
            })
            .collect();
        history.push(Arc::new(Message::Assistant(reply)));
        history.extend(results);
    }
    let folder = tempfile::tempdir().unwrap();
    let saved = folder.path().join("conversation.json");
    fs::write(&saved, serde_json::to_vec(&history).unwrap()).unwrap();
    let answers = (0..6).map(|_| Answer::new(400, "text/plain", "enough"));
    let server = Server::start(answers).await;

    for api in APIS {
        send(&server.url, api, history.clone()).await;
    }
    let mut other = Command::new(env::current_exe().unwrap());
    other
        .args(["--exact", "requests::the_other_process", "--ignored"])
        .env(SAVED, &saved)
        .env(SERVER, &server.url);
    let other = spawn_blocking(move || other.output().unwrap())
        .await
        .unwrap();

    assert!(other.status.success(), "{other:?}");
    let requests = server.requests();
    assert_eq!(requests.len(), 6);
    for (first, second) in requests.iter().zip(&requests[3..]) {
        assert_eq!(first.path, second.path);
        assert!(first.body == second.body, "{} differs", first.path);
    }
}

#[tokio::test]
#[ignore = "is started by another_process_sends_the_same_bytes"]
async fn the_other_process() {
    let saved = fs::read(env::var(SAVED).unwrap()).unwrap();
    let history: Vec<Arc<Message>> = serde_json::from_slice(&saved).unwrap();
    for api in APIS {
        send(&env::var(SERVER).unwrap(), api, history.clone()).await;
    }
}
fn messages(api: Api, body: &Value) -> Vec<Value> {
    let field = if api == Api::Responses {
        "input"
    } else {
        "messages"
    };
    body[field].as_array().unwrap().clone()
}

fn without_cache_marks(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.remove("cache_control");
            fields.values_mut().for_each(without_cache_marks);
        }
        Value::Array(items) => items.iter_mut().for_each(without_cache_marks),
        _ => {}
    }
}

/// Requests are sent after a prompt or when all results are there. Each has to start with
/// everything the one before had.
#[tokio::test]
async fn what_was_sent_before_stays_as_it_was() {
    let history = conversation();
    for api in APIS {
        let mut last = Vec::new();
        for length in [1, 5, 8, 11, 13] {
            let mut body = sent(api, history[..length].to_vec()).await.json();
            without_cache_marks(&mut body);
            let now = messages(api, &body);
            assert_eq!(last, now[..last.len()], "{api:?} after {length} messages");
            assert!(now.len() > last.len());
            last = now;
        }
    }
}

#[tokio::test]
async fn an_original_goes_back_to_its_own_api_only() {
    let history = conversation();
    let thoughts = ["encrypted_4", "opaque_3"];
    for (api, original, expected) in [
        (
            Api::Messages,
            r#""caller":{"type":"direct"}"#,
            [false, false],
        ),
        (Api::Responses, r#""phase":"commentary""#, [true, false]),
        (
            Api::ChatCompletions,
            r#""reasoning_opaque":"opaque_3""#,
            [false, true],
        ),
    ] {
        let body = String::from_utf8(sent(api, history.clone()).await.body).unwrap();
        assert!(body.contains(original), "{api:?}");
        assert_eq!(
            thoughts.map(|thought| body.contains(thought)),
            expected,
            "{api:?}"
        );
        // Its readable thinking doesn't go anywhere.
        assert!(!body.contains("Hm."), "{api:?}");
    }
}

/// Claude and Gemini refuse the request otherwise.
#[tokio::test]
async fn results_come_directly_after_their_calls() {
    let history = vec![
        says(Author::User, "Add a and b."),
        reply(vec![call("1", "{}"), call("2", "{}"), call("3", "{}")]),
        result("2", vec![Part::Text("b".into())], false),
        says(Author::User, "Be quick."),
        result("1", vec![Part::Text("a".into())], false),
        result("unknown", vec![Part::Text("x".into())], false),
        says(Author::User, "Are you done?"),
    ];
    for (api, kinds) in [
        (
            Api::Messages,
            "text|tool_use tool_use tool_use|tool_result tool_result tool_result text text",
        ),
        (
            Api::Responses,
            "message function_call function_call function_call function_call_output function_call_output function_call_output message message",
        ),
        (
            Api::ChatCompletions,
            "user assistant tool tool tool user user",
        ),
    ] {
        let messages = messages(api, &sent(api, history.clone()).await.json());
        let kind = |value: &Value| value["type"].as_str().unwrap().to_owned();
        let found = match api {
            Api::Messages => {
                let kinds = |message: &Value| {
                    let blocks = message["content"].as_array().unwrap();
                    blocks.iter().map(kind).collect::<Vec<_>>().join(" ")
                };
                messages.iter().map(kinds).collect::<Vec<_>>().join("|")
            }
            Api::Responses => messages[1..].iter().map(kind).collect::<Vec<_>>().join(" "),
            Api::ChatCompletions => {
                let role = |message: &Value| message["role"].as_str().unwrap().to_owned();
                messages[1..].iter().map(role).collect::<Vec<_>>().join(" ")
            }
        };
        assert_eq!(found, kinds, "{api:?}");
        let all = json!(messages).to_string();
        assert!(
            all.contains("The result of this call is missing."),
            "{api:?}"
        );
    }
}

#[tokio::test]
async fn calls_of_another_api_get_ids_and_arguments_that_fit() {
    let long = "x".repeat(65);
    // Some servers number their calls anew in each reply.
    let history = vec![
        reply(vec![
            call("odd:id/1", "[1]"),
            call(&long, r#"{"path": "a"#),
            call("0", ""),
        ]),
        result("odd:id/1", vec![], false),
        result(&long, vec![], false),
        result("0", vec![], false),
        reply(vec![call("odd:id/1", "null"), call("0", "x")]),
        result("0", vec![], false),
        result("odd:id/1", vec![], false),
        reply(vec![call("0", "{")]),
        result("0", vec![], false),
    ];
    for (api, call_id, result_id, arguments) in [
        (Api::Messages, "id", "tool_use_id", Some(json!({}))),
        (Api::Responses, "call_id", "call_id", None),
        (
            Api::ChatCompletions,
            "id",
            "tool_call_id",
            Some(json!("{}")),
        ),
    ] {
        let body = sent(api, history.clone()).await.json();
        let (mut calls, mut results) = (Vec::new(), Vec::new());
        visit(&json!(messages(api, &body)), &mut |fields| {
            let is_result = fields.contains_key("output") || fields.contains_key(result_id);
            if is_result && fields.get("arguments").is_none() {
                results.push(fields[result_id].as_str().unwrap().to_owned());
            } else if let Some(id) = fields.get(call_id) {
                calls.push(id.as_str().unwrap().to_owned());
                let function = fields.get("function");
                let found = fields.get("input").or(function.map(|f| &f["arguments"]));
                assert_eq!(found, arguments.as_ref(), "{api:?}");
            }
        });
        assert_eq!(calls.len(), 6, "{api:?}");
        // In the second reply, the results came in another order.
        results.swap(3, 4);
        assert_eq!(calls, results, "{api:?}");
        assert_eq!(calls[2], "0", "{api:?}: there's no need to change this one");
        for id in &calls {
            assert!(id.len() <= 64 && !id.contains([':', '/']), "{api:?}: {id}");
        }
        calls.sort();
        calls.dedup();
        assert_eq!(
            calls.len(),
            6,
            "{api:?}: Claude refuses an ID that comes twice"
        );
    }
}
fn visit(value: &Value, look: &mut impl FnMut(&serde_json::Map<String, Value>)) {
    match value {
        Value::Object(fields) => {
            look(fields);
            fields.values().for_each(|value| visit(value, look));
        }
        Value::Array(items) => items.iter().for_each(|value| visit(value, look)),
        _ => {}
    }
}

#[tokio::test]
async fn a_picture_that_cannot_be_read_right_now_is_an_error() {
    let history = vec![Arc::new(Message::User(UserMessage {
        author: Author::User,
        parts: vec![picture("locked")],
    }))];
    let provider = Provider::new(TestAccess::new("http://127.0.0.1:1"), blobs()).unwrap();
    let reason = provider
        .reply(request(Api::Messages, history))
        .await
        .err()
        .unwrap();
    assert_eq!(reason.kind, ModelErrorKind::Rejected);
    assert!(
        reason.message.starts_with("Can't read an image"),
        "{reason}"
    );
}

#[tokio::test]
async fn every_request_has_the_headers_of_the_endpoint() {
    for (api, path) in APIS
        .into_iter()
        .zip(["/v1/messages", "/responses", "/chat/completions"])
    {
        let request = sent(api, vec![says(Author::User, "Hello")]).await;
        assert_eq!(request.path, path);
        for (name, value) in [
            ("authorization", "Bearer gho_first"),
            ("x-initiator", "user"),
            ("content-type", "application/json"),
            ("accept", "text/event-stream"),
        ] {
            assert_eq!(request.header(name), Some(value), "{api:?}");
        }
        let version = request.header("anthropic-version");
        assert_eq!(version.is_some(), api == Api::Messages);
        assert_eq!(request.header("anthropic-beta"), None);
    }
}

#[tokio::test]
async fn only_efforts_that_the_model_offers_are_sent() {
    for (effort, expected) in [
        (Some("high"), json!("high")),
        (Some("extreme"), json!(null)),
        (None, json!(null)),
    ] {
        for (api, place) in APIS.into_iter().zip([
            "/output_config/effort",
            "/reasoning/effort",
            "/reasoning_effort",
        ]) {
            let server = Server::start([Answer::stream(stream(EXAMPLES[api as usize]))]).await;
            let request = ModelRequest {
                effort: effort.map(str::to_owned),
                ..hello(api)
            };
            ask(&provider(&server.url), request).await.unwrap();
            let body = server.requests()[0].json();
            assert_eq!(
                body.pointer(place).unwrap_or(&Value::Null),
                &expected,
                "{api:?}"
            );
        }
    }
}

const EXAMPLES: [&str; 3] = ["claude-tools", "gpt-tools", "gemini-tools"];
