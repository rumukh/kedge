//! What happens when something goes wrong.

use std::time::Duration;

use sepulkit_models::Limits;
use tokio::time::Instant;

use super::{replies::stream, server::*, *};

const EXAMPLES: [(Api, &str, &str); 3] = [
    (
        Api::Messages,
        "claude-tools",
        r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
    ),
    (
        Api::Responses,
        "gpt-tools",
        r#"{"type":"response.failed","response":{"status":"failed","error":{"code":"server_error","message":"The server had an error"}}}"#,
    ),
    (
        Api::ChatCompletions,
        "gemini-tools",
        r#"{"error":{"message":"The model is overloaded","code":"model_overloaded"}}"#,
    ),
];

/// How the server of this API says in the middle of a stream that something is wrong.
pub fn problem(api: Api) -> &'static str {
    let example = EXAMPLES.iter().find(|example| example.0 == api);
    example.unwrap().2
}

/// The first half of a recorded stream, up to the end of an event.
fn half(name: &str) -> &'static str {
    let all = stream(name);
    let end = all[..all.len() / 2].rfind("\n\n").unwrap();
    &all[..end + 2]
}

/// A stream without its last `events`.
fn without_last(name: &str, events: usize) -> &'static str {
    let all = stream(name);
    let (end, _) = all
        .trim_end()
        .rmatch_indices("\n\n")
        .nth(events - 1)
        .unwrap();
    &all[..end + 2]
}

async fn failure(provider: &Provider<TestAccess>, api: Api) -> ModelError {
    ask(provider, hello(api))
        .await
        .expect_err("there should be no reply")
}

#[tokio::test]
async fn an_error_in_the_middle_of_a_stream_ends_it() {
    for (api, name, problem) in EXAMPLES {
        let broken = format!("{}data: {problem}\n\n{}", half(name), half(name));
        let server = Server::start([Answer::stream(&broken)]).await;
        let stream = provider(&server.url)
            .reply(hello(api), MakeWay::default())
            .await
            .unwrap();

        let (events, end) = read(stream).await;

        let server = Server::start([Answer::stream(half(name))]).await;
        let stream = provider(&server.url)
            .reply(hello(api), MakeWay::default())
            .await
            .unwrap();
        let (expected, _) = read(stream).await;
        assert_eq!(format!("{events:?}"), format!("{expected:?}"), "{name}");
        assert!(!events.is_empty(), "{name}");
        assert_eq!(end.unwrap_err().kind, ModelErrorKind::Unavailable, "{name}");
    }
}

#[tokio::test]
async fn half_a_reply_is_not_a_reply() {
    for (api, name, _) in EXAMPLES {
        for answer in [
            Answer::stream(half(name)),
            Answer::stream(half(name)).then_break(),
            Answer::stream("").then_break(),
        ] {
            let server = Server::start([answer]).await;
            let reason = failure(&provider(&server.url), api).await;
            assert_eq!(reason.kind, ModelErrorKind::Connection, "{name}: {reason}");
        }
    }
}

/// The reply has been paid for, so it isn't thrown away because of its last line.
#[tokio::test]
async fn a_complete_reply_survives_a_broken_end() {
    for (api, name, missing) in [
        (Api::Messages, "claude-tools", 2),
        (Api::ChatCompletions, "gemini-tools", 1),
    ] {
        let expected = replies::replay(api, name).await;
        for answer in [
            Answer::stream(without_last(name, missing)),
            Answer::stream(without_last(name, missing)).then_break(),
            Answer::stream(without_last(name, missing)).then_silence(),
        ] {
            let server = Server::start([answer]).await;
            let reply = ask(&provider(&server.url), hello(api)).await.unwrap();
            assert_eq!(reply.parts, expected.parts, "{name}");
            assert_eq!(reply.usage, expected.usage, "{name}");
        }
    }
}

#[tokio::test]
async fn silence_has_an_end() {
    let short = Duration::from_millis(300);
    let long = Duration::from_secs(600);
    for (first_byte, silence, answer, said) in [
        (short, long, Answer::nothing(), "didn't answer"),
        (
            short,
            long,
            Answer::stream("").then_silence(),
            "fell silent",
        ),
        (
            long,
            short,
            Answer::stream(half("claude-tools")).then_silence(),
            "fell silent",
        ),
    ] {
        let server = Server::start([answer]).await;
        let limits = Limits {
            first_byte,
            silence,
            ..Limits::default()
        };
        let access = TestAccess::new(&server.url);
        let provider = Provider::with_limits(access, Arc::new(TestBlobs::default()), limits);
        let start = Instant::now();

        let reason = failure(&provider.unwrap(), Api::Messages).await;

        assert_eq!(reason.kind, ModelErrorKind::Connection);
        assert!(reason.message.contains(said), "{reason}");
        assert!(start.elapsed() >= short);
        server.client_gone().await;
    }
}

#[tokio::test]
async fn dropping_the_stream_cancels_the_request() {
    let server = Server::start([Answer::stream(half("claude-tools")).then_silence()]).await;
    let mut stream = provider(&server.url)
        .reply(hello(Api::Messages), MakeWay::default())
        .await
        .unwrap();
    stream.next().await.unwrap().unwrap();

    drop(stream);

    server.client_gone().await;
}

fn refused() -> Answer {
    Answer::new(
        401,
        "text/plain",
        "unauthorized: token authentication failed\n",
    )
}

#[tokio::test]
async fn a_refused_token_is_renewed_once() {
    for (api, name, _) in EXAMPLES {
        let server = Server::start([refused(), Answer::stream(stream(name))]).await;
        let access = TestAccess::with_tokens(&server.url, [Ok("gho_old"), Ok("gho_new")]);
        let provider = Provider::new(access, Arc::new(TestBlobs::default())).unwrap();

        assert!(ask(&provider, hello(api)).await.is_ok(), "{name}");

        let [first, second] = &server.requests()[..] else {
            panic!("not two requests");
        };
        assert_eq!(first.header("authorization"), Some("Bearer gho_old"));
        assert_eq!(second.header("authorization"), Some("Bearer gho_new"));
        assert_eq!(first.body, second.body);
    }
}

#[tokio::test]
async fn if_the_new_token_is_refused_too_the_user_has_to_sign_in() {
    let server = Server::start([refused(), refused()]).await;
    let access = TestAccess::with_tokens(&server.url, [Ok("gho_old"), Ok("gho_new")]);
    let access = Arc::new(access);
    let provider = Provider::new(Shared(access.clone()), Arc::new(TestBlobs::default())).unwrap();

    let reason = provider
        .reply(hello(Api::Messages), MakeWay::default())
        .await
        .err()
        .unwrap();

    assert_eq!(reason.kind, ModelErrorKind::SignInNeeded);
    assert_eq!(server.requests().len(), 2);
    assert_eq!(access.renewals.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn if_there_is_no_new_token_its_reason_counts() {
    for kind in [ModelErrorKind::SignInNeeded, ModelErrorKind::Connection] {
        let server = Server::start([refused()]).await;
        let access = TestAccess::with_tokens(&server.url, [Ok("gho_old"), Err(kind)]);
        let provider = Provider::new(access, Arc::new(TestBlobs::default())).unwrap();
        assert_eq!(failure(&provider, Api::Responses).await.kind, kind);
    }
}

/// The loop has the only retry budget. A second request here would make the server's work, and
/// the user's bill, larger than the loop knows.
#[tokio::test]
async fn nothing_else_is_tried_again() {
    let named = |code: &str| format!(r#"{{"error":{{"code":"{code}"}}}}"#);
    for (status, code, kind) in [
        (400, "model_not_supported", ModelErrorKind::NotAllowed),
        (403, "cyber_policy", ModelErrorKind::NotAllowed),
        (413, "", ModelErrorKind::TooManyBytes),
        (429, "", ModelErrorKind::RateLimited),
        (500, "", ModelErrorKind::Unavailable),
        (529, "", ModelErrorKind::Unavailable),
    ] {
        for api in APIS {
            let answer = Answer::new(status, "application/json", named(code));
            let server = Server::start([answer.with_header("retry-after", "7")]).await;

            let reason = failure(&provider(&server.url), api).await;

            let requests = server.requests().len();
            assert_eq!((reason.kind, requests), (kind, 1), "{api:?} {status}");
            assert_eq!(reason.retry_after, Some(Duration::from_secs(7)));
        }
    }
}

/// Sending 40 MB only to hear that would take a while.
#[tokio::test]
async fn a_request_with_too_many_bytes_is_never_sent() {
    let long = |length: usize| {
        request(
            Api::Responses,
            vec![says(Author::User, &"x".repeat(length))],
        )
    };
    let body = {
        let server = Server::start([Answer::new(500, "text/plain", "enough")]).await;
        let _ = provider(&server.url)
            .reply(long(3_000), MakeWay::default())
            .await;
        server.requests().remove(0).body.len() as u64
    };
    for (most, kind, requests) in [
        (body, ModelErrorKind::Unavailable, 1),
        (body - 1, ModelErrorKind::TooManyBytes, 0),
    ] {
        let server = Server::start([Answer::new(500, "text/plain", "enough")]).await;
        let mut access = TestAccess::new(&server.url);
        access.max_request_bytes = Some(most);
        let provider = Provider::new(access, Arc::new(TestBlobs::default())).unwrap();
        let reason = provider.reply(long(3_000), MakeWay::default()).await;
        assert_eq!(reason.err().unwrap().kind, kind);
        assert_eq!(server.requests().len(), requests);
    }
}

#[tokio::test]
async fn no_error_contains_the_token() {
    // Long messages are cut, but not in the middle of a token.
    for padding in (340..370).chain([0]) {
        let message = format!("{} gho_first is not allowed here", "x".repeat(padding));
        let answer = json!({"error": {"message": message, "code": "no_access"}});
        let event = json!({"type": "error", "error": {"type": "invalid_request_error", "message": message}});
        for answer in [
            Answer::new(400, "application/json", answer.to_string()),
            Answer::new(500, "text/plain", message),
            Answer::stream(&format!("data: {event}\n\n")),
        ] {
            let server = Server::start([answer]).await;
            let reason = failure(&provider(&server.url), Api::Messages).await;
            assert!(
                reason.message.len() > 50 && reason.message.len() < 500,
                "{reason}"
            );
            assert!(
                padding > 0 || reason.message.contains("<hidden>"),
                "{reason}"
            );
            assert!(!format!("{reason:?}").contains("gho"), "{reason}");
        }
    }
}

#[tokio::test]
async fn an_answer_of_another_kind_is_not_a_stream() {
    let elsewhere =
        Answer::new(302, "text/html", "").with_header("location", "https://example.com");
    for answer in [
        Answer::new(200, "text/html", "<html>Please log in to the network"),
        Answer::stream("data: <html>\n\n"),
        elsewhere,
    ] {
        let server = Server::start([answer]).await;
        let reason = failure(&provider(&server.url), Api::Messages).await;
        assert_eq!(reason.kind, ModelErrorKind::Protocol, "{reason}");
    }
}

#[tokio::test]
async fn a_server_that_is_not_there_is_a_connection_problem() {
    // Nobody listens on this port, because it was free a moment ago.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let provider = provider(&format!("http://127.0.0.1:{port}"));
    assert_eq!(
        failure(&provider, Api::Messages).await.kind,
        ModelErrorKind::Connection
    );
}

/// Lets a test look at its access afterwards.
struct Shared(Arc<TestAccess>);

#[async_trait]
impl Access for Shared {
    async fn models(&self) -> Result<Vec<Arc<Model>>, ModelError> {
        self.0.models().await
    }

    async fn model(&self, id: &str) -> Result<Arc<Model>, ModelError> {
        self.0.model(id).await
    }

    async fn renew(&self, refused: &Arc<Model>) -> Result<Arc<Model>, ModelError> {
        self.0.renew(refused).await
    }
}
