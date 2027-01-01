//! Turns what servers say about failures into errors that the loop and the user understand.

use std::time::Duration;

use reqwest::header::HeaderMap;
use sepulkit_core::model::{ModelError, ModelErrorKind};
use serde_json::Value;

pub(crate) fn error(kind: ModelErrorKind, message: impl Into<String>) -> ModelError {
    ModelError {
        kind,
        message: message.into(),
        retry_after: None,
    }
}

/// What a server said about a failure, in an answer or inside a stream.
#[derive(Debug, Default)]
pub(crate) struct Complaint {
    /// The HTTP status. There's none inside a stream.
    status: Option<u16>,
    /// What the server calls the failure: every `type` and `code` it gave.
    names: Vec<String>,
    message: String,
}

impl Complaint {
    /// Reads the body of an answer, whether it's JSON or plain text.
    pub fn from_answer(status: u16, body: &str) -> Self {
        let complaint = match serde_json::from_str(body) {
            Ok(json) => Self::from_stream(&json),
            Err(_) => Self {
                message: body.to_owned(),
                ..Self::default()
            },
        };
        Self {
            status: Some(status),
            ..complaint
        }
    }

    /// Reads an error object. Some have the details in an `error` field, others at the top.
    pub fn from_stream(json: &Value) -> Self {
        let inner = json.get("error").filter(|inner| !inner.is_null());
        let details = inner.unwrap_or(json);
        let names = [
            &json["type"],
            &json["code"],
            &details["type"],
            &details["code"],
        ];
        let message = [details, &details["message"], &json["message"]];
        Self {
            status: None,
            names: names
                .into_iter()
                .chain([&details["details"]["error_code"]])
                .filter_map(Value::as_str)
                .filter(|name| *name != "error")
                .map(str::to_lowercase)
                .collect(),
            message: message
                .into_iter()
                .find_map(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        }
    }

    fn is_named(&self, parts: &[&str]) -> bool {
        self.names
            .iter()
            .any(|name| parts.iter().any(|part| name.contains(part)))
    }

    /// Whether other credentials may help.
    ///
    /// GitHub answers 401 to a token it doesn't accept, 400 to one it can't read, and 421 if the
    /// user's plan has moved to another address. A 403 with a name is about something else, such
    /// as a policy.
    pub fn is_about_credentials(&self) -> bool {
        match self.status {
            Some(401 | 421) => true,
            Some(403) => self.names.is_empty(),
            Some(400) => {
                self.names.is_empty() && self.message.to_lowercase().contains("authorization")
            }
            _ => false,
        }
    }

    /// Whether the server may not know something that's in the request. Every name has to say so,
    /// because a policy or a model that's gone also comes with a general one.
    pub fn is_about_format(&self) -> bool {
        const NAMES: [&str; 4] = ["invalid_request", "invalid_value", "unsupported", "unknown"];
        let is_general = |name: &String| NAMES.iter().any(|part| name.contains(part));
        self.status == Some(400)
            && self.kind() == ModelErrorKind::Rejected
            && self.names.iter().all(is_general)
    }

    /// Whether the model can't hear. Copilot says that recordings aren't supported by it, or that they
    /// aren't available.
    pub fn is_about_hearing(&self) -> bool {
        self.status == Some(400) && self.message.to_lowercase().contains("audio input is not")
    }

    fn is_about_quota(&self) -> bool {
        const NAMES: [&str; 6] = [
            "quota",
            "billing",
            "credit",
            "spend",
            "usage_limit",
            "overage",
        ];
        self.status == Some(402) || self.is_named(&NAMES)
    }

    /// Copilot's own servers say this before a model gets the request, and they mean the bytes. If it has
    /// too many tokens, that's a 400. By OpenAI's documentation, `audio_too_large` means that all recordings
    /// together are too long. That's a 400, too, but the same helps: without the old ones, there's room again.
    fn is_about_bytes(&self) -> bool {
        self.status == Some(413) || self.is_named(&["too_large"])
    }

    fn is_about_length(&self) -> bool {
        const NAMES: [&str; 3] = ["context_length", "max_prompt_tokens", "too_long"];
        const WORDS: [&str; 5] = [
            "prompt is too long",
            "context window",
            "context length",
            "exceeds the limit of",
            "too many tokens",
        ];
        let message = self.message.to_lowercase();
        self.is_named(&NAMES) || WORDS.iter().any(|words| message.contains(words))
    }

    fn kind(&self) -> ModelErrorKind {
        const TOO_FAST: [&str; 3] = ["rate_limit", "too_many_requests", "slow_down"];
        const BUSY: [&str; 7] = [
            "overloaded",
            "unavailable",
            "degraded",
            "timeout",
            "server_error",
            "api_error",
            "internal_error",
        ];
        // Nothing is wrong with a request for a model that isn't there any more.
        const NOT_ALLOWED: [&str; 3] = ["policy", "permission", "model_not"];
        const REFUSED: [&str; 2] = ["invalid", "not_found"];
        if self.is_about_quota() || self.is_named(&NOT_ALLOWED) {
            ModelErrorKind::NotAllowed
        } else if self.is_about_bytes() {
            ModelErrorKind::TooManyBytes
        } else if self.is_about_length() {
            ModelErrorKind::InputTooLong
        } else if self.is_named(&TOO_FAST) {
            ModelErrorKind::RateLimited
        } else if self.is_named(&BUSY) {
            ModelErrorKind::Unavailable
        } else {
            match self.status {
                Some(400 | 401) if self.is_about_credentials() => ModelErrorKind::SignInNeeded,
                Some(429) => ModelErrorKind::RateLimited,
                Some(404) => ModelErrorKind::NotAllowed,
                Some(408 | 500..) => ModelErrorKind::Unavailable,
                Some(_) => ModelErrorKind::Rejected,
                None if self.is_named(&REFUSED) => ModelErrorKind::Rejected,
                // The server had accepted the request, so it's probably the server's problem.
                None => ModelErrorKind::Unavailable,
            }
        }
    }

    /// The error for the user. Its message can still contain a credential and be very long.
    pub fn into_error(self) -> ModelError {
        let kind = self.kind();
        // What a server says about limits can contain how much the user has used.
        let private = kind == ModelErrorKind::RateLimited || self.is_about_quota();
        let summary = match kind {
            ModelErrorKind::RateLimited if self.is_named(&["weekly"]) => {
                "You've reached the weekly limit"
            }
            ModelErrorKind::RateLimited if self.is_named(&["user_model"]) => {
                "You've reached the limit of this model. Another one may still work"
            }
            ModelErrorKind::RateLimited => "The model's server gets too many requests",
            ModelErrorKind::SignInNeeded => {
                "The model's server doesn't accept the sign-in any more"
            }
            ModelErrorKind::InputTooLong => "The conversation is too long for this model",
            ModelErrorKind::TooManyBytes => "The request has too many bytes for the model's server",
            ModelErrorKind::Unavailable => "The model's server has a problem",
            _ if private => "Your allowance for models is used up",
            _ => "The model's server refused the request",
        };
        let said = self.message.trim();
        error(
            kind,
            if private || said.is_empty() {
                format!("{summary}.")
            } else {
                format!("{summary}: {said}")
            },
        )
    }
}

/// One line of limited length.
pub(crate) fn shorten(text: &str) -> String {
    const LONGEST: usize = 400;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// How long the server asks us to wait.
pub(crate) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let number = |name| {
        let text = headers.get(name)?.to_str().ok()?;
        text.trim().parse::<f64>().ok()
    };
    let seconds = number("retry-after-ms")
        .map(|milliseconds| milliseconds / 1000.0)
        .or_else(|| number("retry-after"))?;
    Duration::try_from_secs_f64(seconds).ok()
}

#[cfg(test)]
mod tests {
    use ModelErrorKind::*;
    use reqwest::header::HeaderValue;

    use super::*;

    /// Answers as the servers behind Copilot really give them, or as their documentation says.
    #[test]
    fn answers_are_sorted_by_what_helps() {
        let github = |code: &str, message: &str| {
            format!(r#"{{"error":{{"message":"{message}","code":"{code}"}}}}"#)
        };
        let claude = |kind: &str, message: &str| {
            format!(
                r#"{{"type":"error","error":{{"type":"{kind}","message":"{message}"}},"request_id":"r"}}"#
            )
        };
        for (status, body, kind) in [
            (401, "unauthorized: token authentication failed\n".into(), SignInNeeded),
            (400, "bad request: Authorization header is badly formatted\n".into(), SignInNeeded),
            (400, github("model_not_supported", "The requested model is not supported."), NotAllowed),
            (400, github("invalid_request_body", "No tool output found."), Rejected),
            (400, github("model_max_prompt_tokens_exceeded", "prompt token count of 9 exceeds the limit of 8"), InputTooLong),
            (400, github("context_length_exceeded", ""), InputTooLong),
            (400, claude("invalid_request_error", "prompt is too long: 9 tokens > 8 maximum"), InputTooLong),
            (400, claude("invalid_request_error", "messages: text content blocks must be non-empty"), Rejected),
            (413, claude("request_too_large", "Request body too large."), TooManyBytes),
            (413, github("", "failed to parse request"), TooManyBytes),
            (413, "Request Entity Too Large".into(), TooManyBytes),
            (400, github("audio_too_large", "Total audio is too large."), TooManyBytes),
            (402, "no money".into(), NotAllowed),
            (403, github("cyber_policy", "Not allowed."), NotAllowed),
            (403, claude("permission_error", "Not for you."), NotAllowed),
            (403, "forbidden\n".into(), Rejected),
            (404, claude("not_found_error", "model: x"), NotAllowed),
            (408, String::new(), Unavailable),
            (429, String::new(), RateLimited),
            (429, github("user_weekly_rate_limited", "x"), RateLimited),
            (429, github("quota_exceeded", "x"), NotAllowed),
            (429, r#"{"error":{"type":"insufficient_quota","code":"credit_balance_exhausted"}}"#.into(), NotAllowed),
            (429, r#"{"type":"error","error":{"type":"rate_limit_error","message":"","details":{"error_code":"enforced_spend_limit_reached"}}}"#.into(), NotAllowed),
            (500, claude("api_error", "Internal server error"), Unavailable),
            (502, "<html>Bad gateway</html>".into(), Unavailable),
            (529, claude("overloaded_error", "Overloaded"), Unavailable),
        ] {
            let error = Complaint::from_answer(status, &body).into_error();
            assert_eq!(error.kind, kind, "{status} {body}");
        }
    }

    #[test]
    fn failures_inside_a_stream_are_sorted_too() {
        for (json, kind) in [
            (
                r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
                Unavailable,
            ),
            (
                r#"{"type":"error","code":"rate_limit_exceeded","message":"x","param":null}"#,
                RateLimited,
            ),
            (
                r#"{"code":"server_error","message":"The server had an error"}"#,
                Unavailable,
            ),
            (
                r#"{"code":"context_length_exceeded","message":"x"}"#,
                InputTooLong,
            ),
            (
                r#"{"type":"error","error":{"type":"request_too_large","message":"x"}}"#,
                TooManyBytes,
            ),
            (r#"{"code":"invalid_prompt","message":"x"}"#, Rejected),
            (r#"{"error":{"message":"x","code":500}}"#, Unavailable),
            ("null", Unavailable),
        ] {
            let error = Complaint::from_stream(&serde_json::from_str(json).unwrap()).into_error();
            assert_eq!(error.kind, kind, "{json}");
        }
    }

    #[test]
    fn only_refused_credentials_ask_for_new_ones() {
        for (status, body, expected) in [
            (401, "unauthorized: token authentication failed\n", true),
            (
                400,
                "bad request: Authorization header is badly formatted\n",
                true,
            ),
            (421, "misdirected request", true),
            (403, "forbidden", true),
            (
                403,
                r#"{"error":{"code":"cyber_policy","message":"No."}}"#,
                false,
            ),
            (
                400,
                r#"{"error":{"code":"invalid_request_body","message":"authorization"}}"#,
                false,
            ),
            (429, "", false),
        ] {
            let complaint = Complaint::from_answer(status, body);
            assert_eq!(
                complaint.is_about_credentials(),
                expected,
                "{status} {body}"
            );
        }
    }

    /// Such a request may work without everything that only newer models know.
    #[test]
    fn only_a_doubtful_format_is_worth_another_one() {
        for (status, body, expected) in [
            // What Copilot said to GPT-5.3 and to Sonnet 5.
            (
                400,
                r#"{"error":{"message":"prompt_cache_options is not supported on this model","code":"invalid_request_body"}}"#,
                true,
            ),
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"output_config.effort requires a model that supports per-turn effort; this model does not"}}"#,
                true,
            ),
            (
                400,
                r#"{"error":{"type":"invalid_request_error","code":"unknown_parameter"}}"#,
                true,
            ),
            (400, "bad request", true),
            (
                400,
                r#"{"error":{"type":"invalid_request_error","code":"cyber_policy"}}"#,
                false,
            ),
            (400, r#"{"error":{"code":"model_not_supported"}}"#, false),
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 9 tokens > 8 maximum"}}"#,
                false,
            ),
            (404, "not found", false),
        ] {
            let complaint = Complaint::from_answer(status, body);
            assert_eq!(complaint.is_about_format(), expected, "{status} {body}");
        }
    }

    #[test]
    fn how_much_the_user_has_used_stays_private() {
        for (status, code) in [(429, "rate_limited"), (402, "quota_exceeded")] {
            let body = format!(r#"{{"error":{{"code":"{code}","message":"1499 of 1500 used"}}}}"#);
            let error = Complaint::from_answer(status, &body).into_error();
            assert!(!error.message.contains("1500"), "{}", error.message);
        }
    }

    #[test]
    fn the_wait_a_server_asks_for_is_understood() {
        let wait = |name: &'static str, value: &'static str| {
            retry_after(&HeaderMap::from_iter([(
                name.parse().unwrap(),
                HeaderValue::from_static(value),
            )]))
        };
        assert_eq!(wait("retry-after", "7"), Some(Duration::from_secs(7)));
        assert_eq!(
            wait("retry-after-ms", "250"),
            Some(Duration::from_millis(250))
        );
        assert_eq!(wait("retry-after", "-1"), None);
        assert_eq!(wait("retry-after", "Sat, 26 Dec 2026 15:30:33 GMT"), None);
    }
}
