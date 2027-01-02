//! What the server gets.

use std::{env, fs, path::Path, process::Command};

use sepulkit_core::{
    message::{AssistantPart, StopReason, ToolCall, ToolResult},
    model::THIS_SESSION,
};
use serde_json::Value;
use tokio::task::spawn_blocking;

use super::{replies::replay, replies::stream, server::*, *};

const PICTURE: &[u8] = b"not really a picture";
const RECORDING: &[u8] = b"not really a recording";

pub fn blobs() -> Arc<TestBlobs> {
    Arc::new(TestBlobs(HashMap::from([
        ("picture", Ok(PICTURE)),
        ("recording", Ok(RECORDING)),
        ("locked", Err(io::ErrorKind::PermissionDenied)),
    ])))
}

fn picture(blob: &str) -> Part {
    Part::Image {
        blob: BlobId(blob.into()),
        media_type: "image/png".into(),
    }
}

pub fn recording(blob: &str) -> Part {
    Part::File {
        blob: BlobId(blob.into()),
        media_type: "audio/ogg".into(),
        millis: Some(156_400),
    }
}

pub fn result(call: &str, parts: Vec<Part>, is_error: bool) -> Arc<Message> {
    Arc::new(Message::ToolResult(ToolResult {
        call_id: call.into(),
        parts,
        is_error,
        execution: None,
    }))
}

/// A reply, and empty results for its calls.
pub fn with_results(reply: AssistantMessage) -> Vec<Arc<Message>> {
    let results = reply.parts.iter().filter_map(|part| match part {
        AssistantPart::ToolCall(call) => Some(result(&call.id, vec![], false)),
        _ => None,
    });
    let results: Vec<_> = results.collect();
    [vec![Arc::new(Message::Assistant(reply))], results].concat()
}

pub fn reply(parts: Vec<AssistantPart>) -> Arc<Message> {
    reply_of("gone", parts)
}

pub fn reply_of(model: &str, parts: Vec<AssistantPart>) -> Arc<Message> {
    Arc::new(Message::Assistant(AssistantMessage {
        model: model.into(),
        parts,
        native: None,
        stop: StopReason::EndTurn,
        usage: None,
    }))
}

pub fn call(id: &str, arguments: &str) -> AssistantPart {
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
pub async fn sent(api: Api, history: Vec<Arc<Message>>) -> server::Request {
    get(request(api, history), |provider| provider).await
}

/// The request that the server gets from a provider.
pub async fn get(
    request: ModelRequest,
    set_up: impl FnOnce(Provider<TestAccess>) -> Provider<TestAccess>,
) -> server::Request {
    let server = Server::start([Answer::new(500, "text/plain", "enough")]).await;
    let provider = Provider::new(TestAccess::new(&server.url), blobs()).unwrap();
    send(&set_up(provider), request).await;
    server.requests().remove(0)
}

async fn send(provider: &Provider<TestAccess>, request: ModelRequest) {
    let failed = provider.reply(request, MakeWay::default()).await;
    assert_eq!(failed.err().unwrap().kind, ModelErrorKind::Unavailable);
}

/// A conversation as the agent loop knows it.
#[derive(Default)]
struct Talk {
    history: Vec<Arc<Message>>,
    asked: Vec<Asked>,
}

impl Talk {
    /// The next request, after `said`.
    fn ask(
        &mut self,
        api: Api,
        model: &str,
        effort: Option<&str>,
        said: impl IntoIterator<Item = Arc<Message>>,
    ) -> ModelRequest {
        let asked = Asked {
            from: self.history.len(),
            model: model.into(),
            effort: effort.map(String::from),
        };
        let last = self.asked.last();
        if last.is_none_or(|last| last.model != asked.model || last.effort != asked.effort) {
            self.asked.push(asked.clone());
        }
        self.history.extend(said);
        ModelRequest {
            model: asked.model,
            effort: asked.effort,
            asked: self.asked.clone(),
            ..request(api, self.history.clone())
        }
    }
}

/// The user changes the effort in the middle of a turn and at a prompt. In between, another model
/// answers, with an effort that this one doesn't know. Returns the requests to this one.
fn talk_with_new_efforts(api: Api) -> Vec<ModelRequest> {
    let me = model_id(api);
    let read = |id| vec![call(id, r#"{"path": "a.txt"}"#)];
    let text = |text: &str| vec![AssistantPart::Text(text.into())];
    let prompt = |text| says(Author::User, text);
    let output = |id| result(id, vec![Part::Text("one".into())], false);
    let steps = [
        (me, Some("low"), prompt("Read a.txt."), read("1")),
        (me, Some("high"), output("1"), read("2")),
        (me, Some("high"), output("2"), text("Read.")),
        ("other", Some("extreme"), prompt("Thanks."), text("Sure.")),
        (me, Some("high"), prompt("What's in it?"), text("One.")),
        (me, None, prompt("Really?"), text("Yes.")),
    ];
    let mut talk = Talk::default();
    let mut requests = Vec::new();
    for (model, effort, said, answer) in steps {
        let request = talk.ask(api, model, effort, [said]);
        talk.history.push(reply_of(model, answer));
        if model == me {
            requests.push(request);
        }
    }
    requests
}

/// Compares requests with saved ones, byte by byte.
///
/// If this fails, **every running session loses its prompt cache and the newest models lose
/// their earlier thinking** with the next version of Sepulkit. If it's worth that, run the test with
/// `ACCEPT_NEW_REQUESTS=1`.
#[tokio::test]
async fn requests_stay_the_same_in_every_version() {
    let everything = |api| request(api, conversation());
    let new_efforts = |api| talk_with_new_efforts(api).pop().unwrap();
    for (name, request) in [
        ("messages", everything(Api::Messages)),
        ("responses", everything(Api::Responses)),
        ("chat-completions", everything(Api::ChatCompletions)),
        ("messages-new-efforts", new_efforts(Api::Messages)),
        ("responses-new-efforts", new_efforts(Api::Responses)),
        ("responses-recordings", hearing::talk(Api::Responses)),
    ] {
        let body = get(request, |provider| provider).await.body;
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
/// Sepulkit keeps it there while the user is away.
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
        assert!(provider.reply(request, MakeWay::default()).await.is_err());
    }
    let bodies = server.requests().into_iter();
    let bodies: Vec<_> = bodies
        .map(|request| String::from_utf8(request.body).unwrap())
        .collect();
    let expected = bodies[0].replacen("\"max_tokens\":64000", "\"max_tokens\":1", 1);
    assert_ne!(bodies[0], expected);
    assert_eq!(bodies[1], expected);
}

const SAVED: &str = "SEPULKIT_TEST_CONVERSATION";
const SERVER: &str = "SEPULKIT_TEST_SERVER";

/// A process that goes on with a conversation has to send what the first one would have sent.
#[tokio::test]
async fn another_process_sends_the_same_bytes() {
    let mut history = vec![says(Author::User, "Compare the files.")];
    for (api, name) in APIS.into_iter().zip(EXAMPLES) {
        history.extend(with_results(replay(api, name).await));
    }
    let folder = tempfile::tempdir().unwrap();
    let saved = folder.path().join("conversation.json");
    fs::write(&saved, serde_json::to_vec(&history).unwrap()).unwrap();
    let answers = (0..6).map(|_| Answer::new(500, "text/plain", "enough"));
    let server = Server::start(answers).await;

    for api in APIS {
        send(&provider(&server.url), request(api, history.clone())).await;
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
    let provider = provider(&env::var(SERVER).unwrap());
    for api in APIS {
        send(&provider, request(api, history.clone())).await;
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

const CACHE_MARKS: [&str; 2] = ["cache_control", "prompt_cache_breakpoint"];

/// GPT needs a list for a mark. For the model, it's the same as the text in it.
fn without_cache_marks(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for mark in CACHE_MARKS {
                fields.remove(mark);
            }
            fields.values_mut().for_each(without_cache_marks);
            if let Some(output) = fields.get_mut("output")
                && let Some([part]) = output.as_array().map(Vec::as_slice)
                && part["type"] == "input_text"
            {
                *output = part["text"].clone();
            }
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

/// Two companies can have the same API, and even the same model. But only the one that has sealed a thought
/// can open it again.
#[tokio::test]
async fn an_original_goes_back_to_its_own_source_only() {
    for (api, name, mark) in [
        (Api::Messages, "claude-thinking", "anthropic-messages"),
        (Api::Responses, "gpt-tools", "openai-responses"),
        (
            Api::ChatCompletions,
            "gemini-tools",
            "openai-chat-completions",
        ),
    ] {
        let ask = async |origin, history| {
            let server = Server::start([Answer::stream(stream(name))]).await;
            let access = TestAccess {
                origin,
                ..TestAccess::new(&server.url)
            };
            let model = access.id(api);
            let provider = Provider::new(access, blobs()).unwrap();
            let request = ModelRequest {
                model,
                ..request(api, history)
            };
            let reply = ask(&provider, request).await.unwrap();
            (reply, server.requests().remove(0))
        };
        let hello = vec![says(Author::User, "Hello")];
        let there = Some("elsewhere");
        for (origin, other, id, mark) in [
            (None, there, model_id(api).to_owned(), mark.to_owned()),
            (
                there,
                None,
                format!("elsewhere/{}", model_id(api)),
                format!("{mark}@elsewhere"),
            ),
        ] {
            let (reply, request) = ask(origin, hello.clone()).await;
            let body = request.json();
            assert_eq!(body["model"], model_id(api), "its server doesn't know more");
            if api == Api::Responses {
                let role = origin.map_or("developer", |_| "system");
                assert_eq!(body["input"][0]["role"], role);
            }
            let original = reply.native.clone().unwrap();
            assert_eq!((&reply.model, &original.api), (&id, &mark));

            let sealed = original.body.get().trim_matches(['[', ']']).to_owned();
            let call = reply.parts.iter().find_map(|part| match part {
                AssistantPart::ToolCall(call) => Some(json!(call.id).to_string()),
                _ => None,
            });
            let call = call.unwrap();
            let history = [hello.clone(), with_results(reply)].concat();
            for (to, is_same) in [(origin, true), (other, false)] {
                let (_, request) = ask(to, history.clone()).await;
                let body = String::from_utf8(request.body).unwrap();
                assert_eq!(body.contains(&sealed), is_same, "{mark} to {to:?}");
                assert!(body.contains(&call), "{mark} to {to:?}");
            }
        }
    }
}

/// What there is in a request without its system prompt. A new effort is there by its name.
fn outline(api: Api, messages: &[Value]) -> String {
    let field = |value: &Value, name| value[name].as_str().map(str::to_owned);
    let kind = |value: &Value| field(value, "type").unwrap();
    let join = |parts: Vec<String>, between| parts.join(between);
    match api {
        Api::Messages => {
            let kinds = |message: &Value| {
                let blocks = message["content"].as_array().unwrap();
                let effort = field(&message["output_config"], "effort");
                effort.unwrap_or_else(|| join(blocks.iter().map(kind).collect(), " "))
            };
            join(messages.iter().map(kinds).collect(), "|")
        }
        Api::Responses => {
            let kind = |item: &Value| {
                let effort = field(&item["reasoning"], "effort");
                effort.unwrap_or_else(|| kind(item))
            };
            join(messages[1..].iter().map(kind).collect(), " ")
        }
        Api::ChatCompletions => {
            let role = |message: &Value| field(message, "role").unwrap();
            join(messages[1..].iter().map(role).collect(), " ")
        }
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
        assert_eq!(outline(api, &messages), kinds, "{api:?}");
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

/// Claude's server refuses a failed result with a picture.
#[tokio::test]
async fn a_failed_call_can_have_a_picture() {
    let failed = |more: Option<Part>| {
        let said = [Part::Text("It has failed.".into())];
        let parts = said.into_iter().chain(more).collect();
        vec![reply(vec![call("1", "{}")]), result("1", parts, true)]
    };
    for (more, expected) in [(None, true), (Some(picture("picture")), false)] {
        let count = 1 + usize::from(more.is_some());
        let sent = sent(Api::Messages, failed(more)).await;
        let body: Value = serde_json::from_slice(&sent.body).unwrap();
        let messages = body["messages"].as_array().unwrap();
        let result = &messages.last().unwrap()["content"][0];
        assert_eq!(result["content"].as_array().unwrap().len(), count);
        assert_eq!(result["is_error"], expected);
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
        .reply(request(Api::Messages, history), MakeWay::default())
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

/// The first request of a session finds what others have asked with the same start, up to a mark.
#[tokio::test]
async fn what_is_only_about_this_session_comes_after_a_mark() {
    let [shared, own] = [
        "You are a test agent.\n".to_owned(),
        format!("{THIS_SESSION}\n- Scratch folder: /a\n"),
    ];
    let request = |api| ModelRequest {
        system: format!("{shared}{own}").into(),
        ..request(api, vec![says(Author::User, "Hello.")])
    };
    let text = |kind: &str, text: &str| json!({ "type": kind, "text": text });
    let marked = |mut part: Value, mark: &str, how: Value| {
        part[mark] = how;
        part
    };

    let claude = get(request(Api::Messages), |it| it).await.json();
    let mark = json!({ "type": "ephemeral", "ttl": "1h" });
    let first = marked(text("text", &shared), CACHE_MARKS[0], mark);
    assert_eq!(claude["system"], json!([first, text("text", &own)]));

    let gpt = messages(
        Api::Responses,
        &get(request(Api::Responses), |it| it).await.json(),
    );
    let mark = json!({ "mode": "explicit" });
    let first = marked(text("input_text", &shared), CACHE_MARKS[1], mark);
    for (message, part) in gpt.iter().zip([first, text("input_text", &own)]) {
        let expected = json!({ "type": "message", "role": "developer", "content": [part] });
        assert_eq!(*message, expected);
    }

    // This one's server finds it without any help.
    let api = Api::ChatCompletions;
    let gemini = messages(api, &get(request(api), |it| it).await.json());
    assert_eq!(gemini[0]["content"], format!("{shared}{own}"));
}

/// For what an agent has started for another one. Writing costs less then.
#[tokio::test]
async fn what_is_only_needed_for_minutes_isnt_kept_for_an_hour() {
    for api in APIS {
        let long = request(api, conversation());
        let short = ModelRequest {
            short_cache: true,
            ..long.clone()
        };
        let long = get(long, |it| it).await.json().to_string();
        let short = get(short, |it| it).await.json().to_string();
        assert_eq!(long.contains(r#""ttl":"1h""#), api == Api::Messages);
        // Everything else is the same, with all of its marks.
        let same = long.replace(r#","ttl":"1h""#, "");
        assert_eq!(short, same.replace(r#""ttl":"1h","#, ""));
    }
}

/// The server only finds in its cache what's exactly as it was, including the effort of the whole
/// request.
#[tokio::test]
async fn a_new_effort_leaves_everything_before_as_it_was() {
    for (api, place, expected) in [
        (
            Api::Messages,
            "/output_config/effort",
            // The note in the middle of a turn, because results alone aren't a new input.
            "text|tool_use|tool_result text|high|tool_use|tool_result|text|\
             text|text|text|text|text|medium",
        ),
        (
            Api::Responses,
            "/reasoning/effort",
            // GPT doesn't follow it if it comes behind the results.
            "message function_call high function_call_output function_call function_call_output \
             message message message message message medium message",
        ),
    ] {
        let mut last = Vec::new();
        for request in talk_with_new_efforts(api) {
            let mut body = get(request, |provider| provider).await.json();
            without_cache_marks(&mut body);
            let now = messages(api, &body);
            assert_eq!(last, now[..last.len()], "{api:?}");
            assert_eq!(body.pointer(place), Some(&json!("low")), "{api:?}");
            last = now;
        }
        assert_eq!(outline(api, &last), expected, "{api:?}");
    }
}

/// From the end of a request, the servers only look back over about 20 messages for something in
/// their cache. If another model has worked for longer, they have to be told where to look.
#[tokio::test]
async fn after_another_model_the_end_of_the_last_request_is_marked() {
    let prompt = || says(Author::User, "Go on.");
    let text = |text: &str| Part::Text(text.into());
    let with_picture = Arc::new(Message::User(UserMessage {
        author: Author::User,
        parts: vec![text("Look."), picture("picture")],
    }));
    let ends = [
        prompt(),
        with_picture,
        result("1", vec![text("one")], false),
        result("1", vec![text("one"), picture("picture")], false),
        result("1", vec![text("one"), recording("recording")], false),
        result("1", vec![], false),
    ];
    for (api, mark) in [
        (Api::Messages, CACHE_MARKS[0]),
        (Api::Responses, CACHE_MARKS[1]),
    ] {
        for (number, end) in ends.iter().enumerate() {
            let answer = |model| reply_of(model, vec![AssistantPart::Text("Done.".into())]);
            let mut history = vec![prompt(), reply_of("other", vec![call("1", "{}")])];
            history.push(end.clone());
            let mut known = sent(api, history.clone()).await.json();
            without_cache_marks(&mut known);
            let known = messages(api, &known);
            history.extend([answer(model_id(api)), prompt()]);
            let mut marked = Vec::new();
            for _ in 0..2 {
                let mut body = sent(api, history.clone()).await.json();
                marked.push(ends_with(&messages(api, &body)[known.len() - 1], mark));
                without_cache_marks(&mut body);
                assert_eq!(known, messages(api, &body)[..known.len()]);
                history.extend([answer("other"), prompt()]);
            }
            // GPT finds it by itself if there's nothing in between.
            assert_eq!(marked, [api == Api::Messages, true], "{api:?} {number}");
        }
    }
}

/// Whether the last block of a message has this mark.
fn ends_with(message: &Value, mark: &str) -> bool {
    let content = message.get("content").or(message.get("output")).unwrap();
    let last = content.as_array().and_then(|blocks| blocks.last());
    last.is_some_and(|block| block.get(mark).is_some())
}

/// It would refuse the request. Then the conversation could never go on.
#[tokio::test]
async fn an_older_model_gets_nothing_that_it_does_not_know() {
    let expected = [
        (
            "/output_config/effort",
            "text|tool_use|tool_result|tool_use|tool_result|text|text|text|text",
        ),
        (
            "/reasoning/effort",
            "message function_call function_call_output function_call function_call_output message \
             message message message",
        ),
        (
            "/reasoning_effort",
            "user assistant tool assistant tool assistant user assistant user",
        ),
    ];
    for (api, (place, expected)) in APIS.into_iter().zip(expected) {
        let server = Server::start([Answer::new(500, "text/plain", "enough")]).await;
        let mut access = TestAccess::new(&server.url);
        // In this format, no model knows it.
        access.is_old = api != Api::ChatCompletions;
        let provider = Provider::new(access, blobs()).unwrap();

        // The effort is a new one, and another model has just replied.
        send(&provider, talk_with_new_efforts(api).remove(3)).await;

        let sent = server.requests().remove(0);
        let body = sent.json();
        assert_eq!(outline(api, &messages(api, &body)), expected);
        assert_eq!(body.pointer(place), Some(&json!("high")), "{api:?}");
        assert_eq!(sent.header("anthropic-beta"), None);
        let body = body.to_string();
        assert!(!body.contains("prompt_cache_breakpoint"), "{api:?}");
        assert!(!body.contains("prompt_cache_options"), "{api:?}");
    }
}

/// It leaves nothing in the history. But the server has everything in its cache, and that may be a
/// long conversation that another model has had before.
#[tokio::test]
async fn a_request_that_was_stopped_counts_too() {
    for (api, place, expected) in [
        (
            Api::Messages,
            "/output_config/effort",
            "text|text|text text|high",
        ),
        (
            Api::Responses,
            "/reasoning/effort",
            "message message message high message",
        ),
    ] {
        let say = |text| says(Author::User, text);
        let mut talk = Talk::default();
        talk.ask(api, "other", Some("medium"), [say("Hello")]);
        let answer = vec![AssistantPart::Text("Hello.".into())];
        talk.history.push(reply_of("other", answer));
        talk.ask(api, model_id(api), Some("low"), [say("Go on.")]);
        let think_harder = [say("Go on, but think harder.")];
        let request = talk.ask(api, model_id(api), Some("high"), think_harder);

        let body = get(request, |provider| provider).await.json();

        assert_eq!(body.pointer(place), Some(&json!("low")), "{api:?}");
        assert_eq!(outline(api, &messages(api, &body)), expected, "{api:?}");
    }
}

/// If a request fails and the user picks another effort before the next one, Claude only gets to
/// see the last one.
#[tokio::test]
async fn a_note_compares_the_new_effort_with_one_that_the_model_has_seen() {
    let api = Api::Messages;
    let me = model_id(api);
    for (effort, expected) in [("medium", Some("raised")), ("low", None)] {
        let mut talk = Talk::default();
        talk.ask(api, me, Some("low"), [says(Author::User, "Read a.txt.")]);
        talk.history.push(reply_of(me, vec![call("1", "{}")]));
        talk.ask(api, me, Some("high"), [result("1", vec![], false)]);
        let request = talk.ask(api, me, Some(effort), None);

        let body = get(request, |provider| provider).await.json().to_string();

        let note = expected.map(|change| format!("has {change} your effort to {effort}"));
        assert!(note.is_none_or(|note| body.contains(&note)), "{body}");
        assert_eq!(body.contains("your effort"), expected.is_some(), "{body}");
        assert_eq!(body.contains(r#""role":"system""#), expected.is_some());
    }
}
/// After it was told not to think at all, a GPT hardly thinks at a higher effort either.
#[tokio::test]
async fn that_a_model_did_not_think_is_only_said_as_long_as_it_counts() {
    let cases: [(&[&str], &str); 7] = [
        (&["low", "none"], "low none"),
        (&["low", "none", "none"], "low none"),
        (&["low", "none", "none", "high"], "low high"),
        (&["low", "none", "none", "high", "none"], "low high none"),
        (&["none", "none"], "none"),
        (&["none", "low"], "low"),
        (&["none", "low", "high"], "low high"),
    ];
    for (efforts, expected) in cases {
        let api = Api::Responses;
        let mut talk = Talk::default();
        let mut request = None;
        for effort in efforts {
            let hello = says(Author::User, "Hello");
            request = Some(talk.ask(api, model_id(api), Some(effort), [hello]));
            let answer = vec![AssistantPart::Text("Hello.".into())];
            talk.history.push(reply_of(model_id(api), answer));
        }

        let body = get(request.unwrap(), |provider| provider).await.json();

        let changes = messages(api, &body);
        let changes = changes.iter().map(|item| &item["reasoning"]);
        let said: Vec<_> = [&body["reasoning"]]
            .into_iter()
            .chain(changes)
            .filter_map(|reasoning| reasoning["effort"].as_str())
            .collect();
        assert_eq!(said.join(" "), expected, "{efforts:?}");
    }
}

#[tokio::test]
async fn features_that_claude_only_has_on_request_are_requested() {
    const STRICT: &str = "thinking-binding-controls-2026-08-01";
    const NEW_EFFORT: &str = "mid-conversation-output-config-2026-07-01";
    for (api, is_strict, expected) in [
        (Api::Messages, false, Some(NEW_EFFORT.to_owned())),
        (Api::Messages, true, Some(format!("{STRICT},{NEW_EFFORT}"))),
        (Api::Responses, true, None),
    ] {
        let request = talk_with_new_efforts(api).pop().unwrap();
        let strict = |provider: Provider<TestAccess>| match is_strict {
            true => provider.strict(),
            false => provider,
        };
        let sent = get(request, strict).await;
        assert_eq!(sent.header("anthropic-beta"), expected.as_deref());
    }
}

/// Otherwise no conversation with this model could ever go on.
#[tokio::test]
async fn a_server_that_knows_less_than_expected_gets_a_plain_request() {
    let refused = || {
        let reason = r#"{"error":{"message":"not supported","code":"invalid_request_body"}}"#;
        Answer::new(400, "application/json", reason)
    };
    let is_plain = |request: &server::Request| {
        let body = request.json().to_string();
        let news = [
            r#""role":"system""#,
            "configuration_update",
            "prompt_cache_options",
        ];
        !news.iter().any(|new| body.contains(new))
    };
    let new_effort = |api| talk_with_new_efforts(api).remove(1);
    for (api, request) in [
        (Api::Messages, new_effort(Api::Messages)),
        (Api::Responses, new_effort(Api::Responses)),
        // Every request to a GPT says how to use the cache.
        (Api::Responses, hello(Api::Responses)),
    ] {
        let reply = || Answer::stream(stream(EXAMPLES[api as usize]));

        // Once it's known, nobody asks again.
        let server = Server::start([refused(), reply(), reply()]).await;
        let one = provider(&server.url);
        for _ in 0..2 {
            assert!(ask(&one, request.clone()).await.is_ok());
        }
        let sent: Vec<_> = server.requests().iter().map(is_plain).collect();
        assert_eq!(sent, [false, true, true]);

        // If something else was the reason, nothing is known.
        let server = Server::start([refused(), refused(), refused(), reply()]).await;
        let one = provider(&server.url);
        let reason = ask(&one, request.clone()).await.unwrap_err();
        assert_eq!(reason.kind, ModelErrorKind::Rejected);
        assert!(ask(&one, request).await.is_ok());
        let sent: Vec<_> = server.requests().iter().map(is_plain).collect();
        assert_eq!(sent, [false, true, false, true]);
    }
}
