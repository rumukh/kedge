//! A conversation, independent of any model API.
//!
//! These types are stored, so they may only grow: add optional fields and new variants, but don't
//! rename or remove anything. The enums use serde's default form on purpose, because [`RawValue`]
//! doesn't survive the other ones.

use std::{
    ops::{Add, AddAssign},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::{blob::BlobId, id::ExecutionId};

/// One entry of the history that a model gets.
///
/// Once a message was sent to a model, it never changes. That keeps the prompt cache valid, and
/// the newest Claude models lose their earlier thinking if anything before it changes.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Message {
    User(UserMessage),
    Assistant(AssistantMessage),
    ToolResult(ToolResult),
}

impl Message {
    /// What the model gets with it. There's nothing if it has written the message itself.
    pub fn parts(&self) -> &[Part] {
        match self {
            Self::User(message) => &message.parts,
            Self::ToolResult(result) => &result.parts,
            Self::Assistant(_) => &[],
        }
    }

    pub fn parts_mut(&mut self) -> Option<&mut Vec<Part>> {
        match self {
            Self::User(message) => Some(&mut message.parts),
            Self::ToolResult(result) => Some(&mut result.parts),
            Self::Assistant(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserMessage {
    pub author: Author,
    pub parts: Vec<Part>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    User,
    /// A note from Sepulkit itself, for example that an extension was rolled back. Models get it as
    /// a user message.
    Sepulkit,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Text(String),
    Image {
        blob: BlobId,
        media_type: String,
    },
    /// Another file that some models can take as it is. For now, that's only a recording. Versions before
    /// 0.9 don't know this. They show a text in its place, and its content stays.
    File {
        blob: BlobId,
        /// For example `audio/ogg`.
        media_type: String,
        /// How long it takes to hear all of it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        millis: Option<u64>,
    },
}

impl Part {
    /// What's kept apart from the conversation, because it's too large for that. Whoever loads, counts or
    /// keeps such content only asks this, so that a new kind of it can't be forgotten anywhere.
    pub fn blob(&self) -> Option<&BlobId> {
        match self {
            Self::Text(_) => None,
            Self::Image { blob, .. } | Self::File { blob, .. } => Some(blob),
        }
    }

    pub fn is_recording(&self) -> bool {
        matches!(self, Self::File { media_type, .. } if media_type.starts_with("audio/"))
    }
}

/// An image or a recording that somebody shows to the user, and that no model gets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    pub name: String,
    /// Missing if nobody could find it. Then the user learns at least that there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<BlobId>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub media_type: String,
    /// Width and height in pixels, when it's the right way up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<(u32, u32)>,
    /// How long it takes to hear all of it, if it's a recording.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub millis: Option<u64>,
}

/// A picture that a text names, as in `![A chart](out/chart.png)`, and where it belongs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InText {
    /// How much of the text comes before it, in bytes. What the text calls it is in there.
    pub at: usize,
    /// In the example, that's `out/chart.png`.
    pub address: String,
    #[serde(flatten)]
    pub picture: Picture,
}

/// A complete reply of a model.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssistantMessage {
    pub model: String,
    /// In the order in which the model wrote them.
    pub parts: Vec<AssistantPart>,
    pub native: Option<NativeReply>,
    pub stop: StopReason,
    pub usage: Option<Usage>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantPart {
    /// Readable thinking, for people only. Models get their thinking back through
    /// [`NativeReply`].
    Thinking(String),
    Text(String),
    ToolCall(ToolCall),
}

/// The reply exactly as the server sent it.
///
/// Every model with the same `api` gets `body` back unchanged. All others get the text and the tool calls
/// from [`AssistantMessage::parts`] instead.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeReply {
    /// Who can read it. Only its provider knows what that means, for example `anthropic-messages`.
    pub api: String,
    pub body: Arc<RawValue>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Chosen by the model's server, and not always unique within a session.
    pub id: String,
    pub name: String,
    /// JSON as the model wrote it. It may be invalid.
    pub arguments: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    /// The [`ToolCall::id`] this answers.
    pub call_id: String,
    pub parts: Vec<Part>,
    pub is_error: bool,
    /// Under which ID the whole result is saved. No model gets this one. `None` if an older version has
    /// saved this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<ExecutionId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The model has finished its turn.
    EndTurn,
    /// The model waits for the results of its tool calls.
    ToolCalls,
    /// The output limit cut the reply off. Its last tool call may be incomplete.
    OutputLimit,
    /// The model declined. The reply is billed like any other.
    Refusal,
    Other(String),
}

const MADE_WAY: &str = "made_way";

impl StopReason {
    /// Something new was to come first, so the reply has ended early, between two finished pieces,
    /// see [`MakeWay`](crate::model::MakeWay). Nobody knows what else the model wanted to say.
    ///
    /// It's one of the others, because a version that doesn't know it couldn't read a new variant.
    pub fn made_way() -> Self {
        Self::Other(MADE_WAY.into())
    }

    pub fn is_made_way(&self) -> bool {
        matches!(self, Self::Other(why) if why == MADE_WAY)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// All input tokens, including the cached ones.
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// All output tokens, including thinking.
    pub output: u64,
    /// What the server says the request cost. If it doesn't, that may be an estimate.
    pub cost: Option<Cost>,
}

impl AddAssign for Usage {
    fn add_assign(&mut self, more: Self) {
        self.input += more.input;
        self.cache_read += more.cache_read;
        self.cache_write += more.cache_write;
        self.output += more.output;
        self.cost = match (self.cost, more.cost) {
            (Some(cost), Some(more)) => Some(cost + more),
            (cost, more) => cost.or(more),
        };
    }
}

/// What something has cost, or what it would.
///
/// Sepulkit counts in AI credits, and GitHub sells one for a cent. So whatever the user pays to somebody
/// else in dollars is counted here as well, with [a hundred credits](Self::CREDITS_FOR_A_DOLLAR) for each
/// of them. Then one limit is enough for everything. People want to know whom they pay, so
/// [`in_dollars`](Self::in_dollars) says how much of it that was.
///
/// It's on purpose that this is one sum and not two: whoever doesn't know about dollars still counts them,
/// such as an earlier version of Sepulkit that reads what this one has saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cost {
    /// Billionths of one `unit`.
    pub nanos: u64,
    pub unit: CostUnit,
    /// So much of `nanos` isn't paid in credits, but in dollars.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub in_dollars: u64,
    /// Nobody has said what all of it, or a part of it, really was. A server only does that when a
    /// reply is complete, and not if it has [made way](StopReason::made_way).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_estimate: bool,
}

fn is_zero(nanos: &u64) -> bool {
    *nanos == 0
}

impl Cost {
    /// This is a part of what's saved. So it stays, even if GitHub's price changes one day.
    pub const CREDITS_FOR_A_DOLLAR: u64 = 100;

    /// In billionths of a credit.
    pub const fn credits(nanos: u64) -> Self {
        Self {
            nanos,
            unit: CostUnit::CopilotAiCredit,
            in_dollars: 0,
            is_estimate: false,
        }
    }

    /// Something that the user pays in dollars.
    pub fn dollars(dollars: f64) -> Self {
        let nanos = (dollars * 1e9 * Self::CREDITS_FOR_A_DOLLAR as f64).round() as u64;
        Self {
            in_dollars: nanos,
            ..Self::credits(nanos)
        }
    }

    /// What so many of them cost.
    pub fn times(self, count: f64) -> Self {
        let times = |nanos: u64| (nanos as f64 * count) as u64;
        Self {
            nanos: times(self.nanos),
            in_dollars: times(self.in_dollars),
            ..self
        }
    }

    /// What this is more than `other`, or nothing.
    pub fn saturating_sub(self, other: Self) -> Self {
        let nanos = self.nanos.saturating_sub(other.nanos);
        let in_dollars = self.in_dollars.saturating_sub(other.in_dollars);
        Self {
            nanos,
            // An earlier version may have saved `other` without saying that it was in dollars.
            in_dollars: in_dollars.min(nanos),
            ..self
        }
    }
}

impl Add for Cost {
    type Output = Self;

    fn add(self, more: Self) -> Self {
        Self {
            nanos: self.nanos + more.nanos,
            in_dollars: self.in_dollars + more.in_dollars,
            is_estimate: self.is_estimate || more.is_estimate,
            ..self
        }
    }
}

/// There's only this one, and it has to stay like that: no earlier version could open a session with
/// another one in it. That's why dollars are [counted in credits](Cost).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostUnit {
    CopilotAiCredit,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn dollars_count_as_credits_and_stay_dollars() {
        let of = |cost| Usage {
            cost: Some(cost),
            ..Usage::default()
        };
        let mut all = of(Cost::credits(2_500_000_000));
        all += Usage::default();
        all += of(Cost::dollars(0.42));
        let sum = all.cost.unwrap();
        assert_eq!(
            (sum.nanos, sum.in_dollars),
            (44_500_000_000, 42_000_000_000)
        );
        assert_eq!(
            sum.saturating_sub(Cost::dollars(0.42)),
            Cost::credits(2_500_000_000)
        );
        let forgotten = Cost {
            in_dollars: 0,
            ..Cost::dollars(0.42)
        };
        let more = sum.saturating_sub(forgotten);
        assert_eq!(
            (more.nanos, more.in_dollars),
            (2_500_000_000, 2_500_000_000)
        );
        // A token of the cheapest models costs 28 billionths of a dollar, and nothing of that gets lost.
        let token = Cost::dollars(0.028 / 1e6);
        assert_eq!(token.times(1e6), Cost::dollars(0.028));

        // Earlier versions only know the first two, and refuse any other unit.
        let saved = serde_json::to_value(sum).unwrap();
        let expected = json!({
            "nanos": 44_500_000_000_u64,
            "unit": "copilot_ai_credit",
            "in_dollars": 42_000_000_000_u64,
        });
        assert_eq!(saved, expected);
        let saved = serde_json::to_string(&Cost::credits(5)).unwrap();
        assert_eq!(saved, r#"{"nanos":5,"unit":"copilot_ai_credit"}"#);
    }

    #[test]
    fn a_native_reply_survives_storage_byte_for_byte() {
        // Key order and number format matter, because the server's cache depends on them.
        let body = r#"[{"type":"tool_use","input":{"b":1.0,"a":"\u00e9"}},  {"z":0}]"#;
        let message = Message::Assistant(AssistantMessage {
            model: "m".into(),
            parts: vec![AssistantPart::Text("hi".into())],
            native: Some(NativeReply {
                api: "anthropic-messages".into(),
                body: Arc::from(RawValue::from_string(body.into()).unwrap()),
            }),
            stop: StopReason::Other("pause".into()),
            usage: None,
        });

        let stored = serde_json::to_string(&message).unwrap();
        let Message::Assistant(loaded) = serde_json::from_str(&stored).unwrap() else {
            panic!("not an assistant message");
        };

        assert_eq!(loaded.native.unwrap().body.get(), body);
        assert_eq!(loaded.stop, StopReason::Other("pause".into()));
    }
}
