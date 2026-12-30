//! The search of the web, against a server that says what GitHub's says. The answers have its form,
//! which nobody has documented.

use sepulkit_models::copilot::{Found, FoundPage, Search};
use serde_json::Value;

use super::{
    copilot::{Computer, signed_in},
    scenario::Scenario,
    server::*,
    *,
};

/// What the tool returns, the way the server sends it.
fn says(text: &str) -> Answer {
    let result = json!({ "content": [{ "type": "text", "text": text }] });
    message(&json!({ "jsonrpc": "2.0", "id": 1, "result": result }))
}

fn message(message: &Value) -> Answer {
    Answer::stream(&format!("event: message\ndata: {message}\n\n"))
}

fn pages(items: Value) -> String {
    json!({
        "search_result_groups": [{ "search_result_type": "webResults", "items": items }],
        "error_message": null,
        "no_results_message": null,
        "cached": false,
    })
    .to_string()
}

async fn find(
    question: &str,
    answers: impl IntoIterator<Item = Answer>,
) -> (Result<Found, ModelError>, Vec<Request>) {
    let server = Server::start(answers).await;
    let computer = Computer::new(Scenario {
        url: server.url.clone(),
        ..signed_in()
    });
    let search = Search::new(computer.copilot()).unwrap();
    (search.find(question).await, server.requests())
}

#[tokio::test]
async fn a_question_finds_pages() {
    let snippet = "A heron\\_1 is a bird.  ... \n\nIt eats\n\n fish. ... A heron\\_1 is a bird.";
    let items = json!([
        {
            "index": null,
            "title": "Herons",
            "snippets": [snippet],
            "url": "https://birds.example/heron",
            "last_updated_date": "2026-07-09T00:00:00.0000000",
            "crawled_at": "2026-12-29T06:28:00.0000000Z",
            "safety_signal": { "is_adult": false },
        },
        { "title": "Without an address" },
        { "url": "https://birds.example/", "snippets": [], "last_updated_date": null },
    ]);

    let (found, requests) = find("What does a heron eat?", [says(&pages(items))]).await;

    let page = |title: &str, address: &str| FoundPage {
        title: title.into(),
        address: address.into(),
        changed: None,
        seen: None,
        text: String::new(),
    };
    let heron = FoundPage {
        changed: Some("2026-07-09".into()),
        seen: Some("2026-12-29".into()),
        text: "A heron_1 is a bird. … It eats\nfish.".into(),
        ..page("Herons", "https://birds.example/heron")
    };
    let expected = Found {
        pages: vec![heron, page("", "https://birds.example/")],
        other: None,
    };
    assert_eq!(found.unwrap(), expected);

    let [request] = &requests[..] else {
        panic!("one request is enough")
    };
    assert_eq!(request.path, "/mcp/");
    assert_eq!(request.header("authorization"), Some("Bearer gho_first"));
    assert_eq!(request.header("x-mcp-toolsets"), Some("web_search"));
    let accepts = Some("application/json, text/event-stream");
    assert_eq!(request.header("accept"), accepts);
    let call = request.json();
    assert_eq!(call["method"], "tools/call");
    let arguments = json!({ "query": "What does a heron eat?" });
    let expected = json!({ "name": "web_search", "arguments": arguments });
    assert_eq!(call["params"], expected);
}

/// Nobody has promised how the answer looks.
#[tokio::test]
async fn an_answer_in_another_form_isnt_lost() {
    let (nothing, _) = find("?", [says(&pages(json!([])))]).await;
    assert_eq!(nothing.unwrap(), Found::default());

    let (other, _) = find("?", [says("Herons eat fish [1].")]).await;
    let expected = Found {
        other: Some("Herons eat fish [1].".into()),
        ..Found::default()
    };
    assert_eq!(other.unwrap(), expected);

    // Without a stream, or after something else.
    let text = pages(json!([{ "url": "https://birds.example/" }]));
    let result = json!({ "content": [{ "type": "text", "text": text }] });
    let answer = json!({ "jsonrpc": "2.0", "id": 1, "result": result });
    let plain = Answer::new(200, "application/json", answer.to_string());
    let note = json!({ "jsonrpc": "2.0", "method": "notifications/message" });
    let late = Answer::stream(&format!("data: {note}\n\ndata: {answer}\n\n")).then_silence();
    for answer in [plain, late] {
        let (found, _) = find("?", [answer]).await;
        assert_eq!(found.unwrap().pages.len(), 1);
    }
}

#[tokio::test]
async fn a_refused_token_is_replaced_once() {
    let refused = || Answer::new(401, "text/plain", "unauthorized\n");
    let (found, requests) = find("?", [refused(), says(&pages(json!([])))]).await;
    assert!(found.is_ok());
    let tokens: Vec<_> = requests
        .iter()
        .map(|request| request.header("authorization"))
        .collect();
    assert_eq!(
        tokens,
        [Some("Bearer gho_first"), Some("Bearer gho_second")]
    );

    let (found, _) = find("?", [refused(), refused()]).await;
    assert_eq!(found.unwrap_err().kind, ModelErrorKind::SignInNeeded);
}

/// An agent can go on without the search if it knows why there's none.
#[tokio::test]
async fn whatever_is_missing_has_a_reason() {
    let error = |code: i64, text: &str| {
        let error = json!({ "code": code, "message": text });
        message(&json!({ "jsonrpc": "2.0", "id": 1, "error": error }))
    };
    let failed = |text: &str| {
        let content = json!([{ "type": "text", "text": text }]);
        let result = json!({ "content": content, "isError": true });
        message(&json!({ "jsonrpc": "2.0", "id": 1, "result": result }))
    };
    let broken = json!({ "search_result_groups": [], "error_message": "No engine." });
    let status = |status, text: &str| Answer::new(status, "text/plain", text);
    use ModelErrorKind::*;
    for (answer, kind, words) in [
        // That's what the real server says without the header for the tool.
        (
            error(-32602, "unknown tool \"web_search\""),
            NotAllowed,
            "github.com/settings/copilot/features",
        ),
        (error(-32601, "no such method"), Protocol, "no such method"),
        (failed("Too long."), Rejected, "Too long."),
        (says(&broken.to_string()), Unavailable, "No engine."),
        (says(""), Protocol, "has changed"),
        (status(200, "Hello"), Protocol, "has changed"),
        (status(404, "not found\n"), Protocol, "not found (404)"),
        (
            status(403, "MCP is off for gho_first."),
            NotAllowed,
            "MCP is off for <hidden>.",
        ),
        (status(503, ""), Unavailable, "503"),
        (
            status(429, "slow down").with_header("retry-after", "7"),
            RateLimited,
            "Try again in 7 seconds.",
        ),
        (Answer::stream("").then_break(), Connection, "broke"),
        (
            Answer::new(200, "application/json", vec![b' '; 2 << 20]),
            Protocol,
            "has changed",
        ),
    ] {
        let (found, _) = find("?", [answer]).await;
        let reason = found.unwrap_err();
        assert_eq!(reason.kind, kind, "{reason}");
        assert!(reason.message.contains(words), "{words}: {reason}");
        assert!(!reason.message.contains("gho_"), "{reason}");
    }

    let nobody = Computer::new(Scenario {
        copilot_cli: None,
        ..signed_in()
    });
    let search = Search::new(nobody.copilot()).unwrap();
    let reason = search.find("?").await.unwrap_err();
    assert_eq!(reason.kind, SignInNeeded);
}
