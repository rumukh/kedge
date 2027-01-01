//! How a record is written to a row, and read by any version of Sepulkit.
//!
//! The heavy part of a record, such as the full output of a call, is in a column of its own.
//! Whoever only wants to show a turn doesn't even have to load it.

use std::sync::Arc;

use sepulkit_core::{
    agent::{CallEnd, Carried, LeftOut, Record, Saying, Stretch, StretchReason, TurnEnd},
    message::{
        AssistantPart, Author, Cost, Message, NativeReply, Part, StopReason, Usage, UserMessage,
    },
    tool::ToolSpec,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json, value::RawValue};

type Result<T> = std::result::Result<T, serde_json::Error>;

pub(crate) struct Row {
    pub kind: String,
    pub body: String,
    pub bulk: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct CallBulk {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parts: Option<Vec<Part>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    details: Option<Value>,
}

pub(crate) fn to_row(record: &Record) -> Result<Row> {
    let (body, bulk) = match record {
        Record::Replied {
            request,
            reply,
            calls,
            thinking,
            pictures,
        } if reply.native.is_some() => {
            let mut light = reply.clone();
            let native = light.native.take();
            let light = Record::Replied {
                request: *request,
                reply: light,
                calls: calls.clone(),
                thinking: thinking.clone(),
                pictures: pictures.clone(),
            };
            let bulk = serde_json::to_string(&native)?;
            (serde_json::to_string(&light)?, Some(bulk))
        }
        Record::StretchStarted(stretch) => {
            let light = Record::StretchStarted(Box::new(stretch.outline()));
            let bulk = serde_json::to_string(stretch)?;
            (serde_json::to_string(&light)?, Some(bulk))
        }
        Record::CallEnded(ended) => {
            let mut light = ended.clone();
            let left_out = LeftOut::from_large(&mut light.parts, &mut light.details);
            if left_out == LeftOut::default() {
                (serde_json::to_string(record)?, None)
            } else {
                let bulk = CallBulk {
                    parts: (left_out.parts > 0).then(|| ended.parts.clone()),
                    details: (left_out.details > 0).then(|| ended.details.clone()),
                };
                let mut body = serde_json::to_value(Record::CallEnded(light))?;
                body["call_ended"]["left_out"] =
                    json!({ "parts": left_out.parts, "details": left_out.details });
                (body.to_string(), Some(serde_json::to_string(&bulk)?))
            }
        }
        Record::Changed(changed) => {
            let all = (!changed.all.is_empty()).then(|| changed.all.to_string());
            (serde_json::to_string(record)?, all)
        }
        _ => (serde_json::to_string(record)?, None),
    };
    // A record is written as `{"kind":{…}}`.
    let kind = body.split('"').nth(1).unwrap_or_default().to_owned();
    Ok(Row { kind, body, bulk })
}

/// Reads a record. Without `bulk` it's complete enough to be shown.
///
/// `None` if only a newer version knows this kind. Anything else that's unknown is replaced by
/// something harmless.
pub(crate) fn from_row(kind: &str, body: &str, bulk: Option<&str>) -> Result<Option<Record>> {
    if !Record::KINDS.contains(&kind) {
        return Ok(None);
    }
    let mut record: Record = strict_or_soft(body)?;
    match (&mut record, bulk) {
        (Record::Replied { reply, .. }, Some(bulk)) => reply.native = serde_json::from_str(bulk)?,
        (Record::StretchStarted(stretch), Some(bulk)) => **stretch = read_stretch(bulk)?,
        (Record::CallEnded(ended), Some(bulk)) => {
            let bulk: CallBulk = strict_or_soft(bulk)?;
            ended.parts = bulk.parts.unwrap_or(std::mem::take(&mut ended.parts));
            ended.details = bulk.details.unwrap_or(ended.details.take());
        }
        (Record::CallEnded(ended), None) => ended.left_out = read_left_out(body)?,
        (Record::Changed(changed), Some(bulk)) => changed.all = bulk.into(),
        _ => {}
    }
    Ok(Some(record))
}

fn read_left_out(body: &str) -> Result<LeftOut> {
    #[derive(Default, Deserialize)]
    struct Sizes {
        #[serde(default)]
        parts: u64,
        #[serde(default)]
        details: u64,
    }
    #[derive(Deserialize)]
    struct Call {
        #[serde(default)]
        left_out: Sizes,
    }
    #[derive(Deserialize)]
    struct Body {
        call_ended: Call,
    }
    let Sizes { parts, details } = serde_json::from_str::<Body>(body)?.call_ended.left_out;
    Ok(LeftOut { parts, details })
}

fn read_stretch(json: &str) -> Result<Stretch> {
    /// With every message on its own, because one unknown thing mustn't spoil the others, and a
    /// reply in its original form only survives as raw text.
    #[derive(Deserialize)]
    struct Raw<'a> {
        why: Value,
        system: Arc<str>,
        #[serde(default)]
        trust: Value,
        tools: Arc<[ToolSpec]>,
        #[serde(borrow)]
        history: Vec<&'a RawValue>,
        #[serde(default)]
        cleared: u32,
        #[serde(default)]
        cleared_images: u32,
        #[serde(default)]
        cleared_recordings: u32,
        #[serde(borrow, default)]
        summary: Option<&'a RawValue>,
        #[serde(default)]
        summary_at: Option<usize>,
        #[serde(default)]
        against: Vec<usize>,
        #[serde(default)]
        sayings: Vec<Saying>,
        #[serde(default)]
        short_cache: bool,
        #[serde(borrow)]
        carried: &'a RawValue,
    }
    if let Ok(stretch) = serde_json::from_str(json) {
        return Ok(stretch);
    }
    let raw: Raw<'_> = serde_json::from_str(json)?;
    let history = raw.history.into_iter().map(read_message);
    Ok(Stretch {
        why: serde_json::from_value(raw.why).unwrap_or(StretchReason::Full),
        system: raw.system,
        trust: serde_json::from_value(raw.trust).unwrap_or_default(),
        tools: raw.tools,
        history: history.collect::<Result<_>>()?,
        cleared: raw.cleared,
        cleared_images: raw.cleared_images,
        cleared_recordings: raw.cleared_recordings,
        summary: match raw.summary {
            Some(usage) => strict_or_soft::<Option<Usage>>(usage.get())?,
            None => None,
        },
        summary_at: raw.summary_at,
        against: raw.against,
        sayings: raw.sayings,
        short_cache: raw.short_cache,
        carried: strict_or_soft::<Carried>(raw.carried.get())?,
    })
}

fn read_message(raw: &RawValue) -> Result<Arc<Message>> {
    #[derive(Deserialize)]
    struct Reply {
        #[serde(default)]
        native: Option<NativeReply>,
    }
    #[derive(Deserialize)]
    struct OnlyReply {
        assistant: Reply,
    }
    if let Ok(message) = serde_json::from_str(raw.get()) {
        return Ok(Arc::new(message));
    }
    let mut value: Value = serde_json::from_str(raw.get())?;
    let is_known = ["user", "assistant", "tool_result"]
        .iter()
        .any(|kind| value.get(kind).is_some());
    if !is_known {
        return Ok(Arc::new(Message::User(UserMessage {
            author: Author::Sepulkit,
            parts: vec![Part::Text(UNKNOWN.into())],
        })));
    }
    let native = serde_json::from_str(raw.get())
        .ok()
        .and_then(|OnlyReply { assistant }| assistant.native);
    if native.is_some() {
        value["assistant"]["native"] = Value::Null;
    }
    soften(&mut value);
    let mut message: Message = serde_json::from_value(value)?;
    if let Message::Assistant(reply) = &mut message {
        reply.native = native;
    }
    Ok(Arc::new(message))
}

const UNKNOWN: &str = "[Something that only a newer version of Sepulkit can show.]";

fn strict_or_soft<T: DeserializeOwned>(json: &str) -> Result<T> {
    if let Ok(value) = serde_json::from_str(json) {
        return Ok(value);
    }
    let mut value = serde_json::from_str(json)?;
    soften(&mut value);
    serde_json::from_value(value)
}

/// Replaces what a newer version has added to our enums. Unknown fields need nothing, and unknown
/// plain variants are caught by the enums themselves, except for those in messages.
fn soften(value: &mut Value) {
    match value {
        Value::Object(fields) => soften_fields(fields),
        Value::Array(values) => values.iter_mut().for_each(soften),
        _ => {}
    }
}

fn soften_fields(fields: &mut Map<String, Value>) {
    for (key, value) in fields {
        match key.as_str() {
            // These belong to tools and to the host.
            "details" | "extra" | "state" | "tool_states" | "parameters" => {}
            "parts" => {
                for part in value.as_array_mut().into_iter().flatten() {
                    if !fits::<Part>(part) && !fits::<AssistantPart>(part) {
                        *part = json!({ "text": UNKNOWN });
                    }
                }
            }
            "stop" if !fits::<StopReason>(value) => {
                if let Some(name) = variant(value) {
                    *value = json!({ "other": name });
                }
            }
            "author" if !fits::<Author>(value) => *value = json!("sepulkit"),
            "cost" if !fits::<Option<Cost>>(value) => *value = Value::Null,
            // As a plain name, it's caught by the enum.
            "end" | "why" | "kind" | "delivery" => {
                soften(value);
                let is_known = fits::<TurnEnd>(value) || fits::<CallEnd>(value);
                if let (true, false, Some(name)) = (value.is_object(), is_known, variant(value)) {
                    *value = json!(name);
                }
            }
            _ => soften(value),
        }
    }
}

fn fits<T: DeserializeOwned>(value: &Value) -> bool {
    T::deserialize(value).is_ok()
}

fn variant(value: &Value) -> Option<String> {
    match value {
        Value::String(name) => Some(name.clone()),
        Value::Object(fields) => fields.keys().next().cloned(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_core::{
        agent::{CallEnded, Delivery, FailureKind, NoteReason},
        blob::BlobId,
        id::ExecutionId,
    };

    use super::*;

    fn read(json: &str) -> Record {
        let kind = json.split('"').nth(1).unwrap();
        from_row(kind, json, None).unwrap().unwrap()
    }

    #[test]
    fn additions_of_a_newer_version_are_harmless() {
        assert!(
            from_row("dreamt", r#"{"dreamt":{}}"#, None)
                .unwrap()
                .is_none()
        );

        let id = "0191e000-0000-7000-8000-000000000001";
        let Record::PromptAccepted(prompt) = read(&format!(
            r#"{{"prompt_accepted":{{"id":"{id}","mood":"happy",
                "message":{{"author":"robot","parts":[{{"text":"a"}},{{"audio":{{"x":1}}}}]}},
                "delivery":{{"at":5}}}}}}"#
        )) else {
            panic!();
        };
        assert_eq!(prompt.delivery, Delivery::Queue);
        assert_eq!(prompt.message.author, Author::Sepulkit);
        let parts = [Part::Text("a".into()), Part::Text(UNKNOWN.into())];
        assert_eq!(prompt.message.parts, parts);

        let Record::Replied { reply, calls, .. } = read(&format!(
            r#"{{"replied":{{"request":"{id}","calls":[],"reply":{{"model":"m",
                "parts":[{{"text":"a"}},{{"drawing":[1]}}],"native":null,"stop":"pause",
                "usage":{{"input":1,"cache_read":0,"cache_write":0,"output":2,
                    "cost":{{"nanos":1,"unit":"shells"}}}}}}}}}}"#
        )) else {
            panic!();
        };
        assert!(calls.is_empty() && reply.parts.len() == 2);
        assert_eq!(reply.stop, StopReason::Other("pause".into()));
        assert_eq!(reply.usage.unwrap().output, 2);

        let Record::TurnEnded { end, .. } = read(&format!(
            r#"{{"turn_ended":{{"turn":"{id}","end":{{"asleep":{{"until":1}}}}}}}}"#
        )) else {
            panic!();
        };
        assert_eq!(end, TurnEnd::Stopped);
        let Record::TurnEnded { end, .. } = read(&format!(
            r#"{{"turn_ended":{{"turn":"{id}","end":{{"failed":
                {{"kind":{{"flood":3}},"message":"wet"}}}}}}}}"#
        )) else {
            panic!();
        };
        assert!(matches!(end, TurnEnd::Failed(failure) if failure.kind == FailureKind::Other));

        // What belongs to a tool stays as it is, even if it looks like one of ours.
        let Record::CallEnded(ended) = read(&format!(
            r#"{{"call_ended":{{"call":"{id}","end":{{"melted":1}},"is_error":false,"parts":[],
                "details":{{"why":{{"a":1}}}},"state":{{"kind":{{"b":2}}}}}}}}"#
        )) else {
            panic!();
        };
        assert_eq!(ended.end, CallEnd::Finished);
        assert_eq!(ended.details, json!({"why": {"a": 1}}));
        assert_eq!(ended.state, Some(json!({"kind": {"b": 2}})));

        let Record::Noted { why, .. } = read(
            r#"{"noted":{"prompt":null,"message":{"author":"sepulkit","parts":[]},"why":"poem"}}"#,
        ) else {
            panic!();
        };
        assert_eq!(why, NoteReason::Prompt);
    }

    #[test]
    fn a_stretch_with_unknown_parts_keeps_every_other_byte() {
        let native = r#"{"api":"x","body":[1.0, {"b":1,"a":"\u00e9"}]}"#;
        let model =
            r#"{"model":"m","effort":null,"max_input_tokens":1,"accepts_images":true,"eyes":2}"#;
        let bulk = format!(
            r#"{{"why":{{"moon":1}},"system":"s","trust":{{"/work":true}},"tools":[],"cleared":0,
                "summary":null,"history":[
                {{"user":{{"author":"user","parts":[{{"text":"hi"}}]}}}},
                {{"assistant":{{"model":"m","parts":[{{"hum":"la"}}],"native":{native},
                    "stop":"end_turn","usage":null}}}},
                {{"weather":"rain"}}],
                "carried":{{"model":{model},"waiting":[],"dreams":[1]}}}}"#
        );
        let stretch = read_stretch(&bulk).unwrap();
        assert_eq!(stretch.why, StretchReason::Full);
        assert_eq!(stretch.trust, [("/work".into(), true)].into());
        assert_eq!(stretch.history.len(), 3);
        let Message::Assistant(reply) = &*stretch.history[1] else {
            panic!();
        };
        let body = reply.native.as_ref().unwrap().body.get();
        assert_eq!(body, r#"[1.0, {"b":1,"a":"\u00e9"}]"#);
        assert!(
            matches!(&*stretch.history[2], Message::User(note) if note.author == Author::Sepulkit)
        );
    }

    #[test]
    fn large_outputs_are_left_out_of_the_light_part_only() {
        let ended = CallEnded {
            call: ExecutionId::new(),
            end: CallEnd::Finished,
            is_error: false,
            parts: vec![Part::Text("x".repeat(5_000))],
            details: json!({"exit_code": 0}),
            pictures: Vec::new(),
            state: None,
            by: None,
            background: None,
            instructions: Vec::new(),
            left_out: LeftOut::default(),
        };
        let row = to_row(&Record::CallEnded(ended.clone())).unwrap();
        assert_eq!(row.kind, "call_ended");
        assert!(row.body.len() < 300, "{}", row.body);
        let Some(Record::CallEnded(light)) = from_row(&row.kind, &row.body, None).unwrap() else {
            panic!();
        };
        assert!(light.parts.is_empty() && light.left_out.parts > 5_000);
        assert_eq!(
            (light.details, light.left_out.details),
            (json!({"exit_code": 0}), 0)
        );
        let full = from_row(&row.kind, &row.body, row.bulk.as_deref()).unwrap();
        assert!(matches!(full, Some(Record::CallEnded(full)) if full == ended));
    }

    /// Whoever looks at a turn sees its images. An older version ignores them there.
    #[test]
    fn images_stay_in_the_light_part() {
        let image = |number: usize| Part::Image {
            blob: BlobId(format!("{number:064}")),
            media_type: "image/png".into(),
        };
        let mut ended = CallEnded {
            call: ExecutionId::new(),
            end: CallEnd::Finished,
            is_error: false,
            parts: vec![image(1), Part::Text("x".repeat(5_000)), image(2)],
            details: Value::Null,
            pictures: Vec::new(),
            state: None,
            by: None,
            background: None,
            instructions: Vec::new(),
            left_out: LeftOut::default(),
        };
        let row = to_row(&Record::CallEnded(ended.clone())).unwrap();
        let Some(Record::CallEnded(light)) = from_row(&row.kind, &row.body, None).unwrap() else {
            panic!();
        };
        assert_eq!(light.parts, [image(1), image(2)]);
        assert!(light.left_out.parts > 5_000);
        let full = from_row(&row.kind, &row.body, row.bulk.as_deref()).unwrap();
        assert!(matches!(full, Some(Record::CallEnded(full)) if full == ended));

        // Without any text, there's nothing else to load, unless there are very many.
        ended.parts = (0..50).map(image).collect();
        assert!(
            to_row(&Record::CallEnded(ended.clone()))
                .unwrap()
                .bulk
                .is_none()
        );
        ended.parts = (0..500).map(image).collect();
        let row = to_row(&Record::CallEnded(ended)).unwrap();
        assert!(row.bulk.is_some() && row.body.len() < 20_000);
    }

    #[test]
    fn every_kind_of_record_is_known() {
        let error = serde_json::from_str::<Record>(r#"{"nonsense":1}"#).unwrap_err();
        let error = error.to_string();
        let (_, kinds) = error.split_once("expected one of ").unwrap();
        let kinds: Vec<&str> = kinds.split('`').skip(1).step_by(2).collect();
        assert_eq!(kinds, Record::KINDS);
    }
}
