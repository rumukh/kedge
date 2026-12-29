//! The messages of JSON-RPC 2.0, as AHP uses it.

use std::{borrow::Cow, sync::Arc};

use ahp_types::{
    actions::{ActionOrigin, StateAction},
    commands::DispatchActionParams,
    errors::{ahp_error_codes as ahp, json_rpc_error_codes as rpc},
};
use sepulkit_core::agent::Refusal;
use sepulkit_store::StoreError;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, error::Category, value::RawValue};

/// A message on its way out. All clients that get it share it.
pub type Frame = Arc<str>;

/// The ID of a request, exactly as the client wrote it.
pub type RequestId = Box<RawValue>;

/// In bytes.
const LONGEST_ID: usize = 256;

#[derive(Debug)]
pub enum Incoming<'a> {
    Request {
        id: RequestId,
        method: Cow<'a, str>,
        params: &'a RawValue,
    },
    Notification {
        method: Cow<'a, str>,
        params: &'a RawValue,
    },
    /// An answer. We never ask clients anything, so it can be ignored.
    Answer,
}

/// Why a request didn't work.
#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub code: i32,
    /// For the user.
    pub message: String,
    pub data: Option<Value>,
}

impl Fault {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(rpc::INVALID_PARAMS, message)
    }

    /// It would have been fine a moment ago.
    pub fn too_late(message: impl Into<String>) -> Self {
        Self::new(ahp::CONFLICT, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(rpc::INTERNAL_ERROR, message)
    }

    pub fn no_session() -> Self {
        Self::new(ahp::SESSION_NOT_FOUND, "There's no such session.")
    }
}

impl From<StoreError> for Fault {
    fn from(error: StoreError) -> Self {
        let code = match error {
            StoreError::NotFound => ahp::SESSION_NOT_FOUND,
            StoreError::AlreadyExists => ahp::SESSION_ALREADY_EXISTS,
            StoreError::AlreadyOpen
            | StoreError::Damaged(_)
            | StoreError::InUse
            | StoreError::Disk(_) => rpc::INTERNAL_ERROR,
        };
        Self::new(code, error.to_string())
    }
}

impl From<Refusal> for Fault {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Empty | Refusal::UnknownPrompt => Self::invalid(refusal.to_string()),
            Refusal::Busy => Self::new(ahp::TURN_IN_PROGRESS, refusal.to_string()),
            Refusal::AlreadyStarted
            | Refusal::Removed
            | Refusal::NotOpen
            | Refusal::NotRunning
            | Refusal::NotResumable => Self::too_late(refusal.to_string()),
        }
    }
}

/// Reads a message. The error is what the client gets as an answer.
pub fn parse(text: &[u8]) -> Result<Incoming<'_>, Frame> {
    #[derive(Deserialize)]
    struct Message<'a> {
        #[serde(borrow, default)]
        jsonrpc: Option<&'a RawValue>,
        #[serde(borrow, default)]
        id: Option<&'a RawValue>,
        #[serde(borrow, default)]
        method: Option<&'a RawValue>,
        #[serde(borrow, default)]
        params: Option<&'a RawValue>,
        #[serde(borrow, default)]
        result: Option<&'a RawValue>,
        #[serde(borrow, default)]
        error: Option<&'a RawValue>,
    }

    let broken = |id: Option<&RawValue>, code, message: &str| {
        refusal(id.unwrap_or(RawValue::NULL), &Fault::new(code, message))
    };
    let message: Message =
        serde_json::from_slice(text).map_err(|error| match error.classify() {
            Category::Data => broken(None, rpc::INVALID_REQUEST, "This isn't a request."),
            _ => broken(None, rpc::PARSE_ERROR, "This isn't JSON."),
        })?;

    // Only numbers and texts can be IDs, and only short ones, because some are remembered.
    let is_id = |id: &&RawValue| {
        let id = id.get().as_bytes();
        id.len() <= LONGEST_ID && matches!(id[0], b'-' | b'"' | b'0'..=b'9')
    };
    let id = message.id.filter(is_id);
    if message.method.is_none() && (message.result.is_some() || message.error.is_some()) {
        return Ok(Incoming::Answer);
    }
    let method = message.method.map(RawValue::get).unwrap_or_default();
    let method: Option<Cow<str>> = serde_json::from_str(method).ok();
    let is_version_2 = message.jsonrpc.is_some_and(|it| it.get() == r#""2.0""#);
    let (Some(method), true) = (method, is_version_2 && id.is_some() == message.id.is_some())
    else {
        let text = "This isn't a JSON-RPC 2.0 request.";
        return Err(broken(id, rpc::INVALID_REQUEST, text));
    };
    let params = message.params.unwrap_or(RawValue::NULL);
    Ok(match id {
        Some(id) => Incoming::Request {
            id: id.to_owned(),
            method,
            params,
        },
        None => Incoming::Notification { method, params },
    })
}

pub fn params<T: DeserializeOwned>(params: &RawValue) -> Result<T, Fault> {
    serde_json::from_str(params.get()).map_err(|error| Fault::invalid(error.to_string()))
}

/// The parameters of `dispatchAction`. In AHP, a duration may have a fraction, and clients in
/// JavaScript send some. The types for Rust don't know that.
pub fn action_params(json: &RawValue) -> Result<DispatchActionParams, Fault> {
    let mut read: DispatchActionParams = params(json)?;
    if let StateAction::Unknown(action) = &read.action {
        let mut action = action.clone();
        round(&mut action);
        let action = serde_json::from_value(action);
        if let Some(known) = action
            .ok()
            .filter(|it| !matches!(it, StateAction::Unknown(_)))
        {
            read.action = known;
        }
    }
    Ok(read)
}

fn round(value: &mut Value) {
    match value {
        Value::Number(number) if number.is_f64() => {
            let whole = number.as_f64().unwrap_or_default().round() as i64;
            *value = whole.into();
        }
        Value::Array(values) => values.iter_mut().for_each(round),
        Value::Object(values) => values.values_mut().for_each(round),
        _ => {}
    }
}

pub fn answer(id: &RawValue, result: &impl Serialize) -> Frame {
    #[derive(Serialize)]
    struct Answer<'a, T> {
        jsonrpc: &'static str,
        id: &'a RawValue,
        result: &'a T,
    }
    frame(&Answer {
        jsonrpc: "2.0",
        id,
        result,
    })
}

pub fn refusal(id: &RawValue, fault: &Fault) -> Frame {
    #[derive(Serialize)]
    struct Refused<'a> {
        jsonrpc: &'static str,
        id: &'a RawValue,
        error: Details<'a>,
    }
    #[derive(Serialize)]
    struct Details<'a> {
        code: i32,
        message: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        data: &'a Option<Value>,
    }
    frame(&Refused {
        jsonrpc: "2.0",
        id,
        error: Details {
            code: fault.code,
            message: &fault.message,
            data: &fault.data,
        },
    })
}

pub fn notification(method: &str, params: &impl Serialize) -> Frame {
    #[derive(Serialize)]
    struct Notification<'a, T> {
        jsonrpc: &'static str,
        method: &'a str,
        params: &'a T,
    }
    frame(&Notification {
        jsonrpc: "2.0",
        method,
        params,
    })
}

const BEFORE_ENVELOPE: &str = r#"{"jsonrpc":"2.0","method":"action","params":"#;
const AFTER_ENVELOPE: &str = "}";

/// An `action` notification.
pub fn action(
    channel: &str,
    action: &RawValue,
    server_seq: u64,
    origin: Option<&ActionOrigin>,
    rejection_reason: Option<&str>,
) -> Frame {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Envelope<'a> {
        channel: &'a str,
        action: &'a RawValue,
        server_seq: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        origin: Option<&'a ActionOrigin>,
        #[serde(skip_serializing_if = "Option::is_none")]
        rejection_reason: Option<&'a str>,
    }
    let envelope = json(&Envelope {
        channel,
        action,
        server_seq,
        origin,
        rejection_reason,
    });
    [BEFORE_ENVELOPE, envelope.get(), AFTER_ENVELOPE]
        .concat()
        .into()
}

/// The envelope inside an `action` notification.
pub fn envelope_in(frame: &Frame) -> &str {
    &frame[BEFORE_ENVELOPE.len()..frame.len() - AFTER_ENVELOPE.len()]
}

pub fn json_of(action: &StateAction) -> Box<RawValue> {
    json(action)
}

/// Everything we send is made of structs and maps with texts as keys, so this can't fail.
fn json(value: &impl Serialize) -> Box<RawValue> {
    serde_json::value::to_raw_value(value).expect("it can be written as JSON")
}

fn frame(value: &impl Serialize) -> Frame {
    serde_json::to_string(value)
        .expect("it can be written as JSON")
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_of(text: &str) -> (Value, i64) {
        let answer = parse(text.as_bytes()).expect_err("it's broken");
        let answer: Value = serde_json::from_str(&answer).unwrap();
        let code = answer["error"]["code"].as_i64().unwrap();
        (answer["id"].clone(), code)
    }

    #[test]
    fn broken_messages_get_the_answer_that_json_rpc_asks_for() {
        let invalid = i64::from(rpc::INVALID_REQUEST);
        let cases = [
            (
                r#"{"jsonrpc":"2.0","id":"#,
                Value::Null,
                i64::from(rpc::PARSE_ERROR),
            ),
            ("42", Value::Null, invalid),
            (
                r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#,
                Value::Null,
                invalid,
            ),
            (r#"{"jsonrpc":"2.0","id":71}"#, 71.into(), invalid),
            (
                r#"{"jsonrpc":"2.0","id":72,"method":42}"#,
                72.into(),
                invalid,
            ),
            (r#"{"id":73,"method":"ping"}"#, 73.into(), invalid),
            (
                r#"{"jsonrpc":"1.0","id":"a","method":"ping"}"#,
                "a".into(),
                invalid,
            ),
            (
                r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#,
                Value::Null,
                invalid,
            ),
        ];
        for (text, id, code) in cases {
            assert_eq!(code_of(text), (id, code), "{text}");
        }
    }

    #[test]
    fn ids_come_back_exactly_as_they_were() {
        for id in ["9007199254740993", r#""\u0041""#, "-1"] {
            let text = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"p\u0069ng"}}"#);
            let Ok(Incoming::Request {
                id: read, method, ..
            }) = parse(text.as_bytes())
            else {
                panic!("not a request: {text}");
            };
            assert_eq!((read.get(), &*method), (id, "ping"));
        }
    }

    #[test]
    fn durations_can_have_fractions() {
        let read = |action: &str| {
            let json = format!(r#"{{"channel":"c","clientSeq":1,"action":{action}}}"#);
            action_params(&RawValue::from_string(json).unwrap())
                .unwrap()
                .action
        };
        let stop = read(r#"{"type":"chat/turnCancelled","turnId":"t","duration":1234.56}"#);
        let StateAction::ChatTurnCancelled(stop) = stop else {
            panic!("it's another action: {stop:?}");
        };
        assert_eq!(stop.duration, 1235);

        let other = r#"{"type":"x/other","value":0.5}"#;
        let expected = StateAction::Unknown(serde_json::from_str(other).unwrap());
        assert_eq!(read(other), expected);
    }

    #[test]
    fn an_envelope_can_be_taken_out_of_its_notification() {
        let json = RawValue::from_string(r#"{"type":"x"}"#.into()).unwrap();
        let frame = action("ahp-root://", &json, 7, None, None);

        let envelope: Value = serde_json::from_str(envelope_in(&frame)).unwrap();
        let message: Value = serde_json::from_str(&frame).unwrap();

        assert_eq!(envelope["serverSeq"], 7);
        assert_eq!(message["params"], envelope);
    }
}
