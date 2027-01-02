//! Turns what servers say about failures into errors that the loop and the user understand.

use std::time::Duration;

use reqwest::header::HeaderMap;
use sepulkit_core::model::{ModelError, ModelErrorKind};
use serde_json::Value;

use crate::company::Company;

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
    /// Whose server that is. `None` if it's Copilot's.
    company: Option<&'static Company>,
    /// The HTTP status. Inside a stream, only some say what it would have been.
    status: Option<u16>,
    /// What the server calls the failure: every `type` and `code` it gave.
    names: Vec<String>,
    message: String,
}

impl Complaint {
    /// Reads the body of an answer, whether it's JSON or plain text.
    pub fn from_answer(company: Option<&'static Company>, status: u16, body: &str) -> Self {
        let complaint = match serde_json::from_str(body) {
            Ok(json) => Self::from_stream(company, &json),
            Err(_) => Self {
                company,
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
    pub fn from_stream(company: Option<&'static Company>, json: &Value) -> Self {
        let inner = json.get("error").filter(|inner| !inner.is_null());
        let details = inner.unwrap_or(json);
        let metadata = &details["metadata"];
        // OpenRouter has a name of its own for everything. The ones that the API has can say something else then.
        let exact = [
            &json["error_type"],
            &details["error_type"],
            &metadata["error_type"],
        ];
        let exact = exact.into_iter().find(|name| name.is_string());
        let names = match exact.filter(|_| company.is_some()) {
            Some(exact) => vec![exact],
            None => vec![
                &json["type"],
                &json["code"],
                &details["type"],
                &details["code"],
                &details["details"]["error_code"],
            ],
        };
        // And these say which limit it was.
        let limits = [&metadata["limit_source"], &metadata["reason"]];
        let limits = limits.into_iter().filter(|_| company.is_some());
        let message = [details, &details["message"], &json["message"]];
        let status = details["code"].as_u64().filter(|_| company.is_some());
        let status = status.and_then(|status| u16::try_from(status).ok());
        Self {
            company,
            status: status.filter(|status| (400..600).contains(status)),
            names: names
                .into_iter()
                .chain(limits)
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
    /// as a policy. With all others, a 401 is the only sign: OpenRouter says 403 without a name if a model
    /// isn't there for the user's country.
    pub fn is_about_credentials(&self) -> bool {
        if self.company.is_some() {
            return self.status == Some(401);
        }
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
        let message = self.message.to_lowercase();
        match self.company {
            None => self.status == Some(400) && message.contains("audio input is not"),
            Some(_) => {
                matches!(self.status, Some(400 | 404))
                    && message.contains("audio")
                    && message.contains("support")
            }
        }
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
        // OpenRouter's. The user can set a limit for each key, and a company for all of them.
        const ALSO: [&str; 3] = ["payment", "key_limit", "budget"];
        // Anthropic gives no name to these. The second one is a limit that the user has set.
        const WORDS: [&str; 2] = ["credit balance is too low", "api usage limits"];
        let message = self.message.to_lowercase();
        let is_said = || WORDS.iter().any(|words| message.contains(words));
        !self.is_about_waiting()
            && (self.status == Some(402)
                || self.is_named(&NAMES)
                || self.company.is_some()
                    && (self.is_named(&ALSO) || self.status == Some(400) && is_said()))
    }

    /// OpenRouter keeps back what the running requests may cost at most. If there isn't enough credit for all of
    /// them, the next one has to wait.
    fn is_about_waiting(&self) -> bool {
        self.company.is_some() && self.is_named(&["in_flight_budget"])
    }

    /// OpenRouter knows nobody for this model who promises not to keep what they get, see `routing` in
    /// [the APIs](crate::api).
    fn is_about_privacy(&self) -> bool {
        self.company.is_some() && self.message.to_lowercase().contains("data policy")
    }

    /// The key is for a whole organization at Anthropic. So each request would have to say for which of its
    /// workspaces it is, and nobody here knows that.
    fn is_about_workspace(&self) -> bool {
        self.company.is_some() && self.message.contains("anthropic-workspace-id")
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
        const NOT_ALLOWED: [&str; 2] = ["policy", "permission"];
        const REFUSED: [&str; 2] = ["invalid", "not_found"];
        // OpenRouter's.
        const ALSO_REFUSED: [&str; 3] = ["refusal", "unprocessable", "image"];
        let is_refused =
            || self.is_named(&REFUSED) || self.company.is_some() && self.is_named(&ALSO_REFUSED);
        if self.is_about_waiting() {
            ModelErrorKind::RateLimited
        } else if self.is_about_quota()
            || self.is_about_privacy()
            || self.is_about_workspace()
            || self.is_named(&NOT_ALLOWED)
        {
            ModelErrorKind::NotAllowed
        } else if self.is_named(&["model_not"]) {
            ModelErrorKind::NoModel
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
                Some(404) => ModelErrorKind::NoModel,
                Some(408 | 500..) => ModelErrorKind::Unavailable,
                Some(_) => ModelErrorKind::Rejected,
                None if is_refused() => ModelErrorKind::Rejected,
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
        let who = self.company.map_or("The model's server", |it| it.name);
        let summary = match (kind, self.company) {
            (ModelErrorKind::RateLimited, Some(_)) if self.is_about_waiting() => {
                format!("The credit at {who} isn't enough for everything at once")
            }
            (ModelErrorKind::RateLimited, _) if self.is_named(&["weekly"]) => {
                "You've reached the weekly limit".into()
            }
            (ModelErrorKind::RateLimited, _) if self.is_named(&["user_model"]) => {
                "You've reached the limit of this model. Another one may still work".into()
            }
            (ModelErrorKind::RateLimited, _) => format!("{who} gets too many requests"),
            (ModelErrorKind::SignInNeeded, None) => {
                "The model's server doesn't accept the sign-in any more".into()
            }
            (ModelErrorKind::SignInNeeded, Some(_)) => format!("{who} doesn't accept the key"),
            (ModelErrorKind::InputTooLong, _) => {
                "The conversation is too long for this model".into()
            }
            (ModelErrorKind::TooManyBytes, _) => {
                "The request has too many bytes for the model's server".into()
            }
            (ModelErrorKind::Unavailable, _) => format!("{who} has a problem"),
            (_, None) if private => "Your allowance for models is used up".into(),
            (_, Some(company)) if private => format!(
                "There's no credit left at {who}, or a limit there is reached ({})",
                company.credit
            ),
            (_, Some(company)) if self.is_about_workspace() => format!(
                "This key is for a whole organization at {who}, and Sepulkit needs one for a single workspace. \
                 Make a new one at {}, and choose the workspace under \"Scope\"",
                company.keys
            ),
            _ if self.is_about_privacy() => format!(
                "{who} knows nobody with this model who promises not to keep what they get, and \
                 Sepulkit sends nothing to others"
            ),
            _ => format!("{who} refused the request"),
        };
        let said = self.message.trim();
        let is_all = private || self.is_about_privacy() || self.is_about_workspace();
        error(
            kind,
            if is_all || said.is_empty() {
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
    use crate::company::{ANTHROPIC, OPENROUTER};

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
            (400, github("model_not_supported", "The requested model is not supported."), NoModel),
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
            (404, claude("not_found_error", "model: x"), NoModel),
            (408, String::new(), Unavailable),
            (429, String::new(), RateLimited),
            (429, github("user_weekly_rate_limited", "x"), RateLimited),
            // What this means at OpenRouter doesn't count here.
            (429, github("budget_exceeded", "x"), RateLimited),
            (429, github("quota_exceeded", "x"), NotAllowed),
            (429, r#"{"error":{"type":"insufficient_quota","code":"credit_balance_exhausted"}}"#.into(), NotAllowed),
            (429, r#"{"type":"error","error":{"type":"rate_limit_error","message":"","details":{"error_code":"enforced_spend_limit_reached"}}}"#.into(), NotAllowed),
            (500, claude("api_error", "Internal server error"), Unavailable),
            (502, "<html>Bad gateway</html>".into(), Unavailable),
            (529, claude("overloaded_error", "Overloaded"), Unavailable),
        ] {
            let error = Complaint::from_answer(None, status, &body).into_error();
            assert_eq!(error.kind, kind, "{status} {body}");
        }
    }

    /// Everything here is from their documentation.
    #[test]
    fn companies_have_words_of_their_own() {
        let claude = |kind: &str, message: &str| {
            format!(r#"{{"type":"error","error":{{"type":"{kind}","message":"{message}"}}}}"#)
        };
        let spent = r#"{"type":"error","error":{"type":"rate_limit_error","message":"You have reached your API usage limits: your organization has crossed its monthly API usage threshold.","details":{"error_code":"enforced_spend_limit_reached"}}}"#;
        let router = |code: u16, message: &str, more: &str| {
            format!(r#"{{"error":{{"code":{code},"message":"{message}"{more}}}}}"#)
        };
        let source = |name: &str| format!(r#","metadata":{{"limit_source":"{name}"}}"#);
        let no_credit = "There's no credit left at";
        for (company, status, body, kind, said) in [
            (
                &ANTHROPIC,
                401,
                claude("authentication_error", "x"),
                SignInNeeded,
                "Anthropic doesn't accept the key: x",
            ),
            (
                &ANTHROPIC,
                400,
                claude(
                    "invalid_request_error",
                    "Your credit balance is too low to access the Anthropic API.",
                ),
                NotAllowed,
                no_credit,
            ),
            (
                &ANTHROPIC,
                400,
                claude(
                    "invalid_request_error",
                    "You have reached your specified API usage limits. You will regain access on 2027-02-01.",
                ),
                NotAllowed,
                no_credit,
            ),
            (
                &ANTHROPIC,
                400,
                claude(
                    "invalid_request_error",
                    "You have reached your specified workspace API usage limits.",
                ),
                NotAllowed,
                no_credit,
            ),
            (
                &ANTHROPIC,
                402,
                claude("billing_error", "x"),
                NotAllowed,
                no_credit,
            ),
            (&ANTHROPIC, 429, spent.into(), NotAllowed, no_credit),
            (
                &ANTHROPIC,
                429,
                claude("rate_limit_error", "x"),
                RateLimited,
                "Anthropic gets too many requests.",
            ),
            (
                &ANTHROPIC,
                400,
                claude("invalid_request_error", "messages: unexpected"),
                Rejected,
                "Anthropic refused the request: messages: unexpected",
            ),
            (
                &ANTHROPIC,
                400,
                claude(
                    "invalid_request_error",
                    "This API key is not scoped to a workspace, so this request must include the \
                     anthropic-workspace-id header with the ID of the workspace to use.",
                ),
                NotAllowed,
                "This key is for a whole organization at Anthropic, and Sepulkit needs one for a single workspace.",
            ),
            (
                &ANTHROPIC,
                403,
                claude(
                    "permission_error",
                    "The account linked to this API key does not have permission for this endpoint.",
                ),
                NotAllowed,
                "Anthropic refused the request: The account linked to this API key does not have permission",
            ),
            (
                &ANTHROPIC,
                400,
                claude(
                    "invalid_request_error",
                    "prompt is too long: 9 tokens > 8 maximum",
                ),
                InputTooLong,
                "The conversation is too long",
            ),
            (
                &ANTHROPIC,
                413,
                claude("request_too_large", "x"),
                TooManyBytes,
                "The request has too many bytes",
            ),
            (
                &ANTHROPIC,
                404,
                claude("not_found_error", "model: x"),
                NoModel,
                "Anthropic refused the request: model: x",
            ),
            (
                &ANTHROPIC,
                529,
                claude("overloaded_error", "Overloaded"),
                Unavailable,
                "Anthropic has a problem: Overloaded",
            ),
            (
                &OPENROUTER,
                401,
                router(401, "API key expired", ""),
                SignInNeeded,
                "OpenRouter doesn't accept the key: API key expired",
            ),
            (
                &OPENROUTER,
                402,
                router(402, "Insufficient credits", ""),
                NotAllowed,
                no_credit,
            ),
            (
                &OPENROUTER,
                402,
                router(402, "x", &source("openrouter_credits")),
                NotAllowed,
                no_credit,
            ),
            (
                &OPENROUTER,
                403,
                router(
                    403,
                    "Budget limit exceeded",
                    &source("openrouter_key_limit"),
                ),
                NotAllowed,
                no_credit,
            ),
            (
                &OPENROUTER,
                403,
                router(403, "x", &source("openrouter_guardrail_budget")),
                NotAllowed,
                no_credit,
            ),
            // This one only has to wait until others are finished.
            (
                &OPENROUTER,
                402,
                router(
                    402,
                    "x",
                    r#","metadata":{"reason":"in_flight_budget_exhausted","limit_source":"openrouter_in_flight_budget"}"#,
                ),
                RateLimited,
                "The credit at OpenRouter isn't enough for everything at once.",
            ),
            (
                &OPENROUTER,
                429,
                router(429, "x", &source("openrouter_guardrail_rate_limit")),
                RateLimited,
                "OpenRouter gets too many requests.",
            ),
            (
                &OPENROUTER,
                403,
                router(403, "This model is not available in your region.", ""),
                Rejected,
                "OpenRouter refused the request: This model",
            ),
            (
                &OPENROUTER,
                404,
                router(404, "No endpoints found matching your data policy.", ""),
                NotAllowed,
                "OpenRouter knows nobody with this model who promises not to keep",
            ),
            (
                &OPENROUTER,
                400,
                router(
                    400,
                    "x",
                    r#","metadata":{"error_type":"context_length_exceeded"}"#,
                ),
                InputTooLong,
                "The conversation is too long",
            ),
            (
                &OPENROUTER,
                413,
                router(413, "x", ""),
                TooManyBytes,
                "The request has too many bytes",
            ),
            (
                &OPENROUTER,
                502,
                router(
                    502,
                    "x",
                    r#","metadata":{"error_type":"provider_unavailable"}"#,
                ),
                Unavailable,
                "OpenRouter has a problem: x",
            ),
        ] {
            let complaint = Complaint::from_answer(Some(company), status, &body);
            assert_eq!(complaint.is_about_credentials(), status == 401, "{body}");
            let error = complaint.into_error();
            assert_eq!(error.kind, kind, "{status} {body}");
            assert!(error.message.starts_with(said), "{}", error.message);
        }

        // In the middle of a stream. The status was 200, and one of them is an error for the API that isn't one for
        // whoever has the key.
        let failed = |code: &str, kind: &str| {
            format!(r#"{{"error":{{"code":"{code}","message":"x"}},"error_type":"{kind}"}}"#)
        };
        for (body, kind) in [
            (failed("server_error", "payment_required"), NotAllowed),
            (failed("server_error", "provider_overloaded"), Unavailable),
            (failed("server_error", "authentication"), Unavailable),
            (failed("invalid_prompt", "context_length_exceeded"), InputTooLong),
            (failed("invalid_prompt", "refusal"), Rejected),
            (failed("server_error", "unprocessable"), Rejected),
            (r#"{"type":"error","error":{"type":"invalid_request_error","message":"x","error_type":"refusal"}}"#.into(), Rejected),
            (r#"{"type":"error","error":{"type":"overloaded_error","message":"x","error_type":"timeout"}}"#.into(), Unavailable),
            (r#"{"error":{"code":402,"message":"x"}}"#.into(), NotAllowed),
        ] {
            let json = serde_json::from_str(&body).unwrap();
            let error = Complaint::from_stream(Some(&OPENROUTER), &json).into_error();
            assert_eq!(error.kind, kind, "{body}");
        }
    }

    #[test]
    fn whoever_cannot_hear_says_so_in_different_words() {
        for (company, status, message, expected) in [
            (
                None,
                400,
                "Audio input is not supported by this model.",
                true,
            ),
            (
                None,
                404,
                "No endpoints found that support input audio",
                false,
            ),
            (
                Some(&OPENROUTER),
                404,
                "No endpoints found that support input audio",
                true,
            ),
            (Some(&OPENROUTER), 400, "The audio is broken", false),
            (
                Some(&OPENROUTER),
                404,
                "No endpoints found that support tool use",
                false,
            ),
        ] {
            let body = format!(r#"{{"error":{{"code":{status},"message":"{message}"}}}}"#);
            let complaint = Complaint::from_answer(company, status, &body);
            assert_eq!(complaint.is_about_hearing(), expected, "{message}");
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
            let error =
                Complaint::from_stream(None, &serde_json::from_str(json).unwrap()).into_error();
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
                r#"{"error":{"message":"No.","metadata":{"reason":"x"}}}"#,
                true,
            ),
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
            let complaint = Complaint::from_answer(None, status, body);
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
            let complaint = Complaint::from_answer(None, status, body);
            assert_eq!(complaint.is_about_format(), expected, "{status} {body}");
        }
    }

    #[test]
    fn how_much_the_user_has_used_stays_private() {
        for (status, code) in [(429, "rate_limited"), (402, "quota_exceeded")] {
            let body = format!(r#"{{"error":{{"code":"{code}","message":"1499 of 1500 used"}}}}"#);
            let error = Complaint::from_answer(None, status, &body).into_error();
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
