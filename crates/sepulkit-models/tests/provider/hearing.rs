//! Recordings: who gets them, and what the others get instead.

use sepulkit_core::agent::instead_of;
use serde_json::Value;

use super::{replies::stream, requests::*, server::*, *};

/// One is in a prompt, and one in the result of a call.
pub fn talk(api: Api) -> ModelRequest {
    let text = |text: &str| Part::Text(text.into());
    let prompt = Message::User(UserMessage {
        author: Author::User,
        parts: vec![text("Compare them."), recording("recording")],
    });
    let output = vec![text("Recording, 2:36 min"), recording("recording")];
    let history = vec![
        Arc::new(prompt),
        reply(vec![call("1", r#"{"path": "b.ogg"}"#)]),
        result("1", output, false),
    ];
    request(api, history)
}

fn as_text(request: &server::Request) -> String {
    request.json().to_string()
}

#[tokio::test]
async fn a_recording_goes_out_as_it_is_or_as_a_text() {
    for api in APIS {
        let body = get(talk(api), |provider| provider).await.json();
        if api == Api::Responses {
            // The last mark doesn't matter here.
            let place = |path: &str| body.pointer(path).unwrap()["audio_url"].clone();
            let expected = json!("data:audio/ogg;base64,bm90IHJlYWxseSBhIHJlY29yZGluZw==");
            assert_eq!(place("/input/1/content/1"), expected);
            assert_eq!(place("/input/3/output/1"), expected);
            assert_eq!(
                body.pointer("/input/3/output/1/type"),
                Some(&json!("input_audio"))
            );
            continue;
        }
        let told = instead_of(&recording("recording"));
        assert!(told.starts_with("[A recording, 2:36 min. You can't hear it"));
        let told = serde_json::to_string(&told).unwrap();
        let body = body.to_string();
        assert_eq!(
            body.matches(told.trim_matches('"')).count(),
            2,
            "{api:?}: {body}"
        );
    }
}

#[tokio::test]
async fn a_recording_thats_gone_ends_nothing() {
    let message = Message::User(UserMessage {
        author: Author::User,
        parts: vec![recording("gone")],
    });
    let sent = sent(Api::Responses, vec![Arc::new(message)]).await;
    assert!(as_text(&sent).contains("[This recording is no longer available.]"));
}

/// Nothing says before the first request whether a new model can hear. If it can't, the conversation has to
/// go on all the same.
#[tokio::test]
async fn a_model_that_turns_out_to_be_deaf_gets_a_text() {
    for reason in [
        "Audio input is not supported by this model.",
        "Audio input is not available.",
    ] {
        let reason = json!({"error": {"message": reason, "code": "invalid_request_body"}});
        let refused = Answer::new(400, "application/json", reason.to_string());
        let reply = || Answer::stream(stream("gpt-tools"));
        let server = Server::start([refused, reply(), reply()]).await;
        let provider = Provider::new(TestAccess::new(&server.url), blobs()).unwrap();
        let hears = async || {
            let models = provider.models().await.unwrap();
            let heard = models.into_iter().map(|model| model.accepts_audio);
            heard.collect::<Vec<_>>()
        };
        // Only one of the APIs has a word for it.
        assert_eq!(hears().await, [false, true, false]);

        for _ in 0..2 {
            assert!(ask(&provider, talk(Api::Responses)).await.is_ok());
        }

        let sent: Vec<Value> = server
            .requests()
            .iter()
            .map(server::Request::json)
            .collect();
        let gets_it = |body: &Value| body.to_string().contains("input_audio");
        assert_eq!(
            sent.iter().map(gets_it).collect::<Vec<_>>(),
            [true, false, false]
        );
        assert_eq!(sent[1], sent[2]);
        // Nothing else was wrong with it.
        assert_eq!(
            sent[1]["prompt_cache_options"],
            sent[0]["prompt_cache_options"]
        );
        assert_eq!(hears().await, [false; 3]);
    }
}

/// An answer to a single question has to be about the recording, or it would only sound like one.
#[tokio::test]
async fn a_single_question_to_a_deaf_model_is_an_error() {
    let reason = json!({"error": {"message": "Audio input is not supported by this model."}});
    let refused = Answer::new(400, "application/json", reason.to_string());
    let server = Server::start([refused]).await;
    let provider = Provider::new(TestAccess::new(&server.url), blobs()).unwrap();
    let once = ModelRequest {
        once: true,
        ..talk(Api::Responses)
    };
    // The second time, it's known.
    for _ in 0..2 {
        let error = ask(&provider, once.clone()).await.unwrap_err();
        assert_eq!(error.message, "This model can't hear.");
        assert_eq!(server.requests().len(), 1);
    }
    let models = provider.models().await.unwrap();
    assert!(models.iter().all(|model| !model.accepts_audio));
}

/// Otherwise, each question of `sepulkit ask` would pay for a cache that nobody ever reads.
#[tokio::test]
async fn a_request_that_never_comes_again_isnt_kept() {
    for api in APIS {
        let once = ModelRequest {
            once: true,
            ..request(api, vec![says(Author::User, "What's a bell made of?")])
        };
        let body = get(once, |provider| provider).await.json();
        for mark in ["cache_control", "prompt_cache_breakpoint", "ttl"] {
            assert!(!body.to_string().contains(mark), "{api:?}: {mark}");
        }
        let options = (api == Api::Responses).then(|| json!({"mode": "explicit"}));
        assert_eq!(body.get("prompt_cache_options"), options.as_ref());
    }
}
