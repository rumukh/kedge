//! Turns and events of an agent, the way AHP clients see them.
//!
//! A client gets the state of a chat once, and then only actions that change it. Someone who
//! subscribes later has to see the same. So for every event, the actions in here must lead to
//! what [`turn`] and [`active_turn`] make of the same turn when it comes from the disk.
//! `tests/show.rs` checks that with random conversations.

use ahp_types::{
    actions::{
        ChatActivityChangedAction, ChatDeltaAction, ChatErrorAction, ChatIsReadChangedAction,
        ChatPendingMessageRemovedAction, ChatPendingMessageSetAction,
        ChatQueuedMessagesReorderedAction, ChatReasoningAction, ChatResponsePartAction,
        ChatToolCallCompleteAction, ChatToolCallConfirmedAction, ChatToolCallDeltaAction,
        ChatToolCallReadyAction, ChatToolCallStartAction, ChatTurnCancelledAction,
        ChatTurnCompleteAction, ChatTurnResumeAction, ChatTurnStartedAction, ChatUsageAction,
        StateAction,
    },
    common::{JsonObject, StringOrMarkdown, Uri},
    state::{
        ActiveTurn, ChatState, ContentRef, ErrorInfo, ErrorResponsePart, MarkdownResponsePart,
        PendingMessage, PendingMessageKind, ReasoningResponsePart, ResourceResponsePart,
        ResponsePart, SessionStatus, SystemNotificationResponsePart, ToolCallCancellationReason,
        ToolCallCancelledState, ToolCallCompletedState, ToolCallConfirmationReason,
        ToolCallPendingConfirmationState, ToolCallResponsePart, ToolCallResult,
        ToolCallRunningState, ToolCallState, ToolCallStreamingState, ToolInput, ToolResultContent,
        ToolResultResourceContent, ToolResultTextContent, Turn, TurnState, UsageInfo,
    },
};
use sepulkit_core::{
    agent::{
        self, Call, CallEnd, CallResult, CallState, Changed, Delivery, Event, Failure, FailureKind,
        Item, ModelChoice, NoteReason, PartId, StretchReason, TurnEnd, TurnHead,
    },
    id::{ExecutionId, PromptId},
    message::{Cost, CostUnit, InText, Part, Picture, Usage, UserMessage},
    time::Timestamp,
};
use sepulkit_extensions::plain_title;
use sepulkit_link::{
    extension::{
        self, CallEnding, CallExtra, ImageExtra, ImageInText, NoteExtra, ShownPicture, UsageExtra,
        select_model,
    },
    extensions::Question,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::time::Duration;

use crate::{
    content::{Content, Talk},
    names, prompts,
    session::changes,
};

/// Inputs of more bytes than this are only referenced.
const LARGEST_INPUT: usize = 4_000;

/// The longest error in a tool call, in characters. The whole output is there anyway.
const LONGEST_ERROR: usize = 200;

/// A turn that has ended.
pub fn turn(talk: Talk, turn: &agent::Turn) -> Turn {
    let head = &turn.head;
    let mut parts = parts(talk, turn);
    let (state, took) = match &head.ended {
        Some(ended) => (turn_state(&ended.end), ended.took),
        None => (TurnState::Cancelled, Duration::ZERO),
    };
    match head.ended.as_ref().map(|ended| &ended.end) {
        Some(TurnEnd::Failed(failure)) => parts.push(ResponsePart::Error(error(failure))),
        Some(TurnEnd::Refused) => parts.push(refused()),
        Some(TurnEnd::Steered) => parts.push(steered()),
        _ => {}
    }
    Turn {
        id: prompts::name(head.id, &head.extra),
        started_at: Some(names::time(head.started)),
        duration: Some(millis(took)),
        message: message(head),
        response_parts: parts,
        usage: usage(&head.usage, &head.model),
        state,
    }
}

/// A turn that's still running.
pub fn active_turn(talk: Talk, turn: &agent::Turn) -> ActiveTurn {
    let head = &turn.head;
    ActiveTurn {
        id: prompts::name(head.id, &head.extra),
        started_at: names::time(head.started),
        message: message(head),
        response_parts: parts(talk, turn),
        usage: usage(&head.usage, &head.model),
    }
}

fn message(head: &TurnHead) -> ahp_types::state::Message {
    let model = select_model(&head.model, head.effort.as_deref());
    prompts::show(&head.message, &head.extra, Some(model))
}

fn parts(talk: Talk, turn: &agent::Turn) -> Vec<ResponsePart> {
    let is_over = turn.head.ended.is_some();
    let mut parts = Vec::with_capacity(turn.items.len());
    for item in &turn.items {
        match item {
            Item::Call(call) => {
                let show = ShowCall {
                    talk,
                    turn: turn.head.id,
                    call,
                };
                parts.push(tool_call(show.state(is_over)));
            }
            Item::Text { id, text, pictures } => parts.extend(text_parts(*id, text, pictures)),
            Item::Changed(changed) => parts.extend(changes(talk, changed)),
            other => parts.extend(part(other)),
        }
    }
    parts
}

/// A text, and the pictures that it names at their places. They divide it into several parts.
fn text_parts(id: PartId, text: &str, pictures: &[InText]) -> Vec<ResponsePart> {
    let (mut parts, mut count, mut start) = (Vec::new(), 0, 0);
    let mut add = |parts: &mut Vec<ResponsePart>, text: &str| {
        if !text.is_empty() || pictures.is_empty() {
            parts.push(piece_of_text(id, count, text.to_owned()));
            count += 1;
        }
    };
    for picture in pictures {
        let end = picture.at.max(start);
        add(&mut parts, text.get(start..end).unwrap_or_default());
        parts.push(picture_in_text(picture));
        start = end;
    }
    add(&mut parts, text.get(start..).unwrap_or_default());
    parts
}

/// `number` says how many others come before it in the same text.
fn piece_of_text(id: PartId, number: usize, content: String) -> ResponsePart {
    let id = match number {
        0 => id.to_string(),
        _ => format!("{id}{NEXT}{number}"),
    };
    ResponsePart::Markdown(MarkdownResponsePart { id, content })
}

/// Comes before the number of a further piece in the name of a part.
const NEXT: char = '+';

fn is_piece_of(id: &str, whole: &str) -> bool {
    let rest = id.strip_prefix(whole);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(NEXT))
}

fn picture_in_text(picture: &InText) -> ResponsePart {
    let InText {
        address, picture, ..
    } = picture;
    let content = picture
        .blob
        .clone()
        .map_or(Content::NotFound, Content::Blob);
    let media_type = match picture.blob {
        Some(_) => picture.media_type.clone(),
        None => "image/*".into(),
    };
    let image = ImageInText {
        content: content.uri(),
        address: address.clone(),
        size: size_of(picture),
        millis: picture.millis,
    };
    ResponsePart::ContentRef(ResourceResponsePart {
        uri: image.uri(),
        size_hint: None,
        content_type: Some(media_type),
        nonce: None,
    })
}

fn size_of(picture: &Picture) -> Option<ImageExtra> {
    let (width, height) = picture.size?;
    Some(ImageExtra { width, height })
}

fn tool_call(tool_call: ToolCallState) -> ResponsePart {
    ResponsePart::ToolCall(Box::new(ToolCallResponsePart { tool_call }))
}

/// One line about what has changed in a turn. Whoever doesn't know that kind sees it like any other note.
fn changes(talk: Talk, changed: &Changed) -> Option<ResponsePart> {
    let summary = changes::summary(talk, changed)?;
    Some(notification(summary.text(), NoteExtra::Changes(summary)))
}

/// Everything but texts and calls. `None` if nobody needs to see it.
fn part(item: &Item) -> Option<ResponsePart> {
    Some(match item {
        Item::Thinking {
            id,
            text,
            started,
            took,
        } => ResponsePart::Reasoning(ReasoningResponsePart {
            id: id.to_string(),
            content: text.clone(),
            started_at: started.map(names::time),
            duration: took.map(millis),
        }),
        // The state of the turn already says it.
        Item::Note {
            why: NoteReason::Stopped | NoteReason::Steered | NoteReason::LastThought,
            ..
        } => return None,
        Item::Note {
            why: NoteReason::AllowsAll,
            ..
        } => notification("Nothing asks you before a call any more.", NoteExtra::Other),
        Item::Note {
            why: NoteReason::AsksAgain,
            ..
        } => notification(
            "The agent asks you again before some calls.",
            NoteExtra::Other,
        ),
        Item::Note { message, why } => {
            let about = match why {
                NoteReason::Repeating => NoteExtra::Repeating,
                NoteReason::CutOff => NoteExtra::CutOff,
                NoteReason::Advice => NoteExtra::Extension,
                NoteReason::News => NoteExtra::News,
                NoteReason::Unfinished => NoteExtra::Unfinished,
                NoteReason::Background => NoteExtra::Background,
                NoteReason::Stopped
                | NoteReason::Steered
                | NoteReason::LastThought
                | NoteReason::WentOut
                | NoteReason::Prompt
                | NoteReason::AllowsAll
                | NoteReason::AsksAgain => NoteExtra::Other,
            };
            notification(texts(&message.parts), about)
        }
        Item::FreshStretch {
            why,
            cleared,
            images,
            recordings,
            summarised,
        } => fresh_stretch(*why, [*cleared, *images, *recordings], *summarised),
        Item::Failed(failure) => ResponsePart::Error(error(failure)),
        Item::Text { .. } | Item::Call(_) | Item::Changed(_) => return None,
    })
}

fn notification(text: impl Into<String>, about: NoteExtra) -> ResponsePart {
    ResponsePart::SystemNotification(SystemNotificationResponsePart {
        content: StringOrMarkdown::Plain(text.into()),
        meta: extension::to_meta(&about),
    })
}

fn refused() -> ResponsePart {
    notification("The model declined to go on.", NoteExtra::Refused)
}

fn steered() -> ResponsePart {
    let text = "The agent goes on with the next message.";
    notification(text, NoteExtra::Steered)
}

pub fn texts(parts: &[Part]) -> String {
    let texts = parts.iter().filter_map(|part| match part {
        Part::Text(text) => Some(text.as_str()),
        Part::Image { .. } | Part::File { .. } => None,
    });
    texts.collect::<Vec<_>>().join("\n")
}

fn fresh_stretch(why: StretchReason, counts: [u32; 3], summarised: bool) -> ResponsePart {
    use sepulkit_link::extension::StretchReason as Shown;
    let smaller = |purpose| made_smaller(counts, summarised, purpose);
    let (why, text) = match why {
        StretchReason::Full => (Shown::Full, smaller("to make room")),
        StretchReason::TooLong => {
            let smaller = smaller("to make room");
            let text = format!("The conversation was too long for the model. {smaller}");
            (Shown::TooLong, text)
        }
        StretchReason::Break => {
            let smaller = smaller("to save some of that");
            let text = format!(
                "After a long break, the whole conversation has to be paid for again. {smaller}"
            );
            (Shown::Break, text)
        }
        StretchReason::NewTools => (
            Shown::NewTools,
            "From here on, the agent has other tools.".into(),
        ),
        StretchReason::NewTrust => (
            Shown::NewTrust,
            "You've changed which folders you trust, so other instructions count from here on."
                .into(),
        ),
        StretchReason::Repair => (
            Shown::Repair,
            "The conversation wasn't accepted any more, so everything that could be the reason, \
             such as images, is now left out for the model."
                .into(),
        ),
        StretchReason::First => {
            return notification("The conversation starts here.", NoteExtra::Other);
        }
    };
    let [cleared, images, recordings] = counts;
    let about = NoteExtra::FreshStretch {
        why,
        cleared,
        images,
        recordings,
        summarised,
    };
    notification(text, about)
}

/// This is normal upkeep, so it shouldn't alarm anyone. The counts are of outputs, images and recordings.
fn made_smaller(counts: [u32; 3], summarised: bool, purpose: &str) -> String {
    let count = |count: u32, what: &str| match count {
        0 => None,
        1 => Some(format!("1 {what}")),
        more => Some(format!("{more} {what}s")),
    };
    let [outputs, images, recordings] = counts;
    let cleared = [
        count(outputs, "old output"),
        count(images, "image"),
        count(recordings, "recording"),
    ];
    let cleared: Vec<String> = cleared.into_iter().flatten().collect();
    let (were, them) = match counts.iter().map(|it| u64::from(*it)).sum::<u64>() {
        // Without old outputs, only long texts can get shorter.
        _ if summarised || cleared.is_empty() => {
            let what = if summarised {
                "summarised"
            } else {
                "shortened"
            };
            return format!(
                "The older part of the conversation was {what} {purpose}. You still see all of it \
                 here."
            );
        }
        1 => ("was", "it"),
        _ => ("were", "them"),
    };
    let cleared = match &cleared[..] {
        [first, second, last] => format!("{first}, {second} and {last}"),
        fewer => fewer.join(" and "),
    };
    let again = match (outputs, recordings) {
        (0, 0) => format!("look at {them} again"),
        (_, 0) => format!("read {them} again"),
        _ => format!("still use {them}"),
    };
    format!("{cleared} {were} cleared {purpose}. The agent can {again}.")
}

fn turn_state(end: &TurnEnd) -> TurnState {
    match end {
        TurnEnd::Completed | TurnEnd::Steered | TurnEnd::Refused => TurnState::Complete,
        TurnEnd::Failed(_) => TurnState::Error,
        TurnEnd::Stopped | TurnEnd::TakenBack | TurnEnd::Unfinished => TurnState::Cancelled,
    }
}

fn error(failure: &Failure) -> ErrorResponsePart {
    let kind = match failure.kind {
        FailureKind::SignInNeeded => "signInNeeded",
        FailureKind::RateLimited => "rateLimited",
        FailureKind::Unavailable => "unavailable",
        FailureKind::Connection => "connection",
        FailureKind::InputTooLong => "inputTooLong",
        FailureKind::TooManyBytes => "tooManyBytes",
        FailureKind::Rejected => "rejected",
        FailureKind::NotAllowed => "notAllowed",
        FailureKind::NoModel => "noModel",
        FailureKind::Protocol => "protocol",
        FailureKind::OutputLimit => "outputLimit",
        FailureKind::Repeating => "repeating",
        FailureKind::Limit => "limit",
        FailureKind::Missing => "missing",
        FailureKind::Other => "other",
    };
    ErrorResponsePart {
        error: ErrorInfo {
            error_type: kind.into(),
            message: failure.message.clone(),
            stack: None,
            meta: None,
            extra: Map::new(),
        },
        resumable: Some(true),
    }
}

pub fn usage(usage: &Usage, model: &str) -> Option<UsageInfo> {
    if *usage == Usage::default() {
        return None;
    }
    let count = |tokens: u64| i64::try_from(tokens).ok();
    let cost = usage.cost.map(|it| UsageExtra { cost: cost(it) });
    Some(UsageInfo {
        input_tokens: count(usage.input),
        output_tokens: count(usage.output),
        model: Some(model.to_owned()),
        cache_read_tokens: count(usage.cache_read),
        meta: cost.as_ref().and_then(extension::to_meta),
    })
}

pub fn cost(cost: Cost) -> extension::Cost {
    extension::Cost {
        nanos: cost.nanos,
        unit: match cost.unit {
            CostUnit::CopilotAiCredit => "copilot_ai_credit".into(),
        },
        in_dollars: cost.in_dollars,
        is_estimate: cost.is_estimate,
    }
}

fn millis(time: Duration) -> i64 {
    i64::try_from(time.as_millis()).unwrap_or(i64::MAX)
}

struct ShowCall<'a> {
    talk: Talk,
    turn: PromptId,
    call: &'a Call,
}

impl ShowCall<'_> {
    fn id(&self) -> String {
        self.call.id.to_string()
    }

    fn title(&self) -> StringOrMarkdown {
        let call = self.call;
        let title = call.title.clone().or_else(|| match &*call.tool {
            "ext" => plain_title(&call.arguments),
            _ => None,
        });
        StringOrMarkdown::Plain(title.unwrap_or_else(|| call.tool.clone()))
    }

    fn input(&self) -> Option<ToolInput> {
        let arguments = &self.call.arguments;
        Some(if arguments.len() <= LARGEST_INPUT {
            ToolInput::Inline(arguments.clone())
        } else {
            let content = Content::Input {
                talk: self.talk,
                turn: self.turn,
                call: self.call.id,
            };
            ToolInput::ContentRef(reference(
                &content,
                arguments.len() as u64,
                "application/json",
            ))
        })
    }

    /// The state of a call that comes from the disk.
    fn state(&self, turn_is_over: bool) -> ToolCallState {
        let call = self.call;
        let (tool_call_id, tool_name) = (self.id(), call.tool.clone());
        let display_name = tool_name.clone();
        match &call.state {
            CallState::Writing | CallState::Planned => {
                let arguments = Some(call.arguments.clone());
                ToolCallState::Streaming(ToolCallStreamingState {
                    tool_call_id,
                    tool_name,
                    display_name,
                    intention: None,
                    contributor: None,
                    meta: None,
                    partial_input: arguments.filter(|arguments| !arguments.is_empty()),
                    invocation_message: None,
                })
            }
            CallState::NeedsApproval { reason } => {
                ToolCallState::PendingConfirmation(ToolCallPendingConfirmationState {
                    tool_call_id,
                    tool_name,
                    display_name,
                    intention: None,
                    contributor: None,
                    meta: self.meta(CallExtra::default()),
                    invocation_message: self.title(),
                    tool_input: self.input(),
                    confirmation_title: Some(StringOrMarkdown::Plain(reason.clone())),
                    risk_assessment: None,
                    edits: None,
                    editable: None,
                    options: None,
                })
            }
            CallState::Approved => self.running(None, true),
            CallState::Running { since, approved } => self.running(Some(*since), *approved),
            // It looks as if it was running until the turn has ended, see `Show::call_changed`. But a
            // question that nobody has answered goes away at once, and only that has a title already.
            CallState::Ended(result)
                if result.end == CallEnd::Skipped
                    && !turn_is_over
                    && (result.approved || call.title.is_none()) =>
            {
                self.running(None, result.approved)
            }
            CallState::Ended(result)
                if matches!(result.end, CallEnd::Denied | CallEnd::Skipped) =>
            {
                let (reason, message) = match result.end {
                    CallEnd::Denied => (ToolCallCancellationReason::Denied, Some(refusal(result))),
                    _ => (ToolCallCancellationReason::Skipped, None),
                };
                ToolCallState::Cancelled(ToolCallCancelledState {
                    tool_call_id,
                    tool_name,
                    display_name,
                    intention: None,
                    contributor: None,
                    meta: self.meta(CallExtra::default()),
                    invocation_message: self.title(),
                    tool_input: self.input(),
                    reason,
                    reason_message: message,
                    user_suggestion: None,
                    selected_option: None,
                })
            }
            CallState::Ended(result) => {
                let ToolCallResult {
                    success,
                    past_tense_message,
                    content,
                    structured_content,
                    result_metadata,
                    error,
                } = self.result(result);
                ToolCallState::Completed(ToolCallCompletedState {
                    tool_call_id,
                    tool_name,
                    display_name,
                    intention: None,
                    contributor: None,
                    meta: self.result_meta(result),
                    invocation_message: self.title(),
                    tool_input: self.input(),
                    success,
                    past_tense_message,
                    content,
                    structured_content,
                    result_metadata,
                    error,
                    confirmed: confirmed(result.approved),
                    selected_option: None,
                })
            }
        }
    }

    fn running(&self, since: Option<Timestamp>, approved: bool) -> ToolCallState {
        ToolCallState::Running(ToolCallRunningState {
            tool_call_id: self.id(),
            tool_name: self.call.tool.clone(),
            display_name: self.call.tool.clone(),
            intention: None,
            contributor: None,
            meta: self.started(since),
            invocation_message: self.title(),
            tool_input: self.input(),
            confirmed: confirmed(approved),
            selected_option: None,
            content: None,
        })
    }

    fn result(&self, result: &CallResult) -> ToolCallResult {
        let text = |text: &str| {
            ToolResultContent::Text(ToolResultTextContent {
                text: text.to_owned(),
            })
        };
        let resource = |uri: Uri, size: Option<u64>, content_type: &str| {
            ToolResultContent::Resource(ToolResultResourceContent {
                uri,
                size_hint: size.and_then(|size| i64::try_from(size).ok()),
                content_type: Some(content_type.to_owned()),
                nonce: None,
            })
        };
        let mut content = Vec::with_capacity(result.parts.len());
        if result.left_out.parts > 0 {
            let output = Content::Output {
                talk: self.talk,
                call: self.call.id,
            };
            let size = Some(result.left_out.parts);
            content.push(resource(output.uri(), size, "text/plain"));
        }
        // If the rest is left out, the images and recordings are still there.
        content.extend(result.parts.iter().map(|part| match part {
            Part::Text(part) => text(part),
            Part::Image { blob, media_type } => {
                resource(Content::Blob(blob.clone()).uri(), None, media_type)
            }
            Part::File {
                blob,
                media_type,
                millis,
            } => {
                let uri = Content::Blob(blob.clone()).uri();
                resource(extension::recording(uri, *millis), None, media_type)
            }
        }));
        ToolCallResult {
            content: Some(content),
            ..self.bare_result(result)
        }
    }

    fn bare_result(&self, result: &CallResult) -> ToolCallResult {
        let details = match &result.details {
            Value::Object(details) => Some(details.clone()),
            _ => None,
        };
        ToolCallResult {
            success: !result.is_error,
            past_tense_message: self.title(),
            content: None,
            structured_content: details,
            result_metadata: None,
            error: result
                .is_error
                .then(|| json!({ "message": problem(result) })),
        }
    }

    /// AHP's reducers keep what's in there until there's something else. So it always has all of it,
    /// or clients that follow the chat would see something else than those that come later.
    fn meta(&self, extra: CallExtra) -> Option<JsonObject> {
        let asked = self.call.asked.as_deref();
        let question = asked.and_then(|asked| asked.get("question"));
        let question = question.and_then(|it| Box::<Question>::deserialize(it).ok());
        let extra = CallExtra { question, ..extra };
        (extra != CallExtra::default())
            .then(|| extension::to_meta(&extra))
            .flatten()
    }

    fn started(&self, since: Option<Timestamp>) -> Option<JsonObject> {
        self.meta(CallExtra {
            started_at: since.map(names::time),
            ..CallExtra::default()
        })
    }

    fn result_meta(&self, result: &CallResult) -> Option<JsonObject> {
        let details = Content::Details {
            talk: self.talk,
            call: self.call.id,
        };
        let size = result.left_out.details;
        self.meta(CallExtra {
            duration: result.took.map(millis),
            end: match result.end {
                CallEnd::Cancelled => Some(CallEnding::Cancelled),
                CallEnd::Unknown => Some(CallEnding::Unknown),
                CallEnd::NotRun => Some(CallEnding::NotRun),
                CallEnd::Unfinished => Some(CallEnding::Unfinished),
                CallEnd::Denied | CallEnd::Skipped | CallEnd::Finished => None,
            },
            details: (size > 0).then(|| reference(&details, size, "application/json")),
            pictures: result.pictures.iter().map(picture).collect(),
            ..CallExtra::default()
        })
    }
}

fn picture(picture: &Picture) -> ShownPicture {
    let content = picture.blob.clone().map_or(Content::Missing, Content::Blob);
    ShownPicture {
        uri: content.uri(),
        name: picture.name.clone(),
        size: size_of(picture),
    }
}

fn confirmed(approved: bool) -> ToolCallConfirmationReason {
    match approved {
        true => ToolCallConfirmationReason::UserAction,
        false => ToolCallConfirmationReason::NotNeeded,
    }
}

fn reference(content: &Content, size: u64, content_type: &str) -> ContentRef {
    ContentRef {
        uri: content.uri(),
        size_hint: i64::try_from(size).ok(),
        content_type: Some(content_type.to_owned()),
        nonce: None,
        extra: Map::new(),
    }
}

/// What the model was told when the user didn't allow a call.
fn refusal(result: &CallResult) -> StringOrMarkdown {
    StringOrMarkdown::Plain(texts(&result.parts))
}

/// One line about what went wrong.
fn problem(result: &CallResult) -> String {
    let texts = result.parts.iter().rev().filter_map(|part| match part {
        Part::Text(text) => text.trim().lines().last(),
        Part::Image { .. } | Part::File { .. } => None,
    });
    let line = texts.map(str::trim).find(|line| !line.is_empty());
    let line = line.unwrap_or("It failed. Its output says more.");
    match line.char_indices().nth(LONGEST_ERROR) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

/// Makes actions from events. They depend on what clients see at the moment.
pub struct Show<'a> {
    pub talk: Talk,
    pub chat: &'a ChatState,
    /// The model that the running turn has started with.
    pub model: &'a str,
    pub now: Timestamp,
}

impl Show<'_> {
    pub fn event(&self, event: Event) -> Vec<StateAction> {
        // A turn that a client doesn't see can't change either.
        let turn_id = match (&self.chat.active_turn, self.chat.turns.last()) {
            (Some(turn), _) => turn.id.clone(),
            (None, Some(turn)) => turn.id.clone(),
            (None, None) => String::new(),
        };
        let mut actions = match event {
            Event::TurnStarted {
                turn,
                at,
                message,
                model,
                extra,
                waited,
                ..
            } => {
                let started = turn_started(turn, at, &message, &model, &extra, waited);
                // The order that AHP wants for queued prompts.
                let removed = self.prompt_removed(turn, Delivery::Queue);
                return removed.into_iter().chain([started]).collect();
            }
            Event::TurnResumed { .. } => vec![StateAction::ChatTurnResume(ChatTurnResumeAction {
                turn_id,
            })],
            Event::TurnEnded { end, took, .. } => turn_ended(turn_id, &end, millis(took)),
            Event::ItemAdded { turn, item } => self.item_added(turn, turn_id, item),
            Event::TextAdded { part, text, .. } => self.text_added(turn_id, part, text),
            Event::PictureAdded { picture, .. } => {
                vec![response_part(turn_id, picture_in_text(&picture))]
            }
            Event::ThinkingEnded { part, took, .. } => {
                vec![reasoning(turn_id, part, String::new(), Some(millis(took)))]
            }
            Event::ArgumentsAdded { call, json, .. } => vec![arguments(turn_id, call, json)],
            Event::CallChanged { turn, call } => self.call_changed(turn, turn_id, call),
            Event::ItemsDropped { parts, calls, .. } => return self.dropped(&parts, &calls),
            Event::UsageChanged { usage: used, .. } => {
                let usage = usage(&used, self.model);
                let action = usage.map(|usage| {
                    StateAction::ChatUsage(ChatUsageAction {
                        turn_id,
                        usage,
                        meta: None,
                    })
                });
                action.into_iter().collect()
            }
            Event::Summarising { .. } => {
                let doing = "Summarising the older part of the conversation";
                return vec![activity(Some(doing.into()))];
            }
            Event::Retrying { failure, at, .. } => {
                let seconds = at.since(self.now).as_secs().max(1);
                let problem = failure.message;
                let doing = format!("Trying again in {seconds} s. {problem}");
                return vec![activity(Some(doing))];
            }
            Event::PromptWaiting(prompt) => {
                let waiting = prompts::show_waiting(&prompt).into_iter();
                let show = |waiting: PendingMessage| {
                    StateAction::ChatPendingMessageSet(ChatPendingMessageSetAction {
                        kind: waiting.kind.unwrap_or(PendingMessageKind::Queued),
                        id: waiting.id,
                        message: waiting.message,
                    })
                };
                return waiting.map(show).collect();
            }
            Event::PromptRemoved { id, delivery } => {
                return self.prompt_removed(id, delivery).into_iter().collect();
            }
            Event::PromptsOrdered(order) => {
                let order = order.into_iter().filter_map(|id| self.waiting(id));
                let order: Vec<_> = order.map(|waiting| waiting.id.clone()).collect();
                if order.is_empty() {
                    return Vec::new();
                }
                return vec![StateAction::ChatQueuedMessagesReordered(
                    ChatQueuedMessagesReorderedAction { order },
                )];
            }
            // That's in the session, not in the chat.
            Event::ModelChosen(_) => return Vec::new(),
            Event::BackgroundChanged => return Vec::new(),
        };
        // Whatever it was waiting for, it goes on now.
        if self.chat.activity.is_some() {
            actions.insert(0, activity(None));
        }
        actions
    }

    fn item_added(&self, turn: PromptId, turn_id: String, item: Item) -> Vec<StateAction> {
        let call = match item {
            Item::Call(call) => call,
            other => {
                let parts = match &other {
                    Item::Text { id, text, pictures } => text_parts(*id, text, pictures),
                    Item::Changed(changed) => changes(self.talk, changed).into_iter().collect(),
                    other => part(other).into_iter().collect(),
                };
                let parts = parts.into_iter();
                return parts
                    .map(|part| response_part(turn_id.clone(), part))
                    .collect();
            }
        };
        let mut actions = vec![StateAction::ChatToolCallStart(ChatToolCallStartAction {
            turn_id: turn_id.clone(),
            tool_call_id: call.id.to_string(),
            meta: None,
            tool_name: call.tool.clone(),
            display_name: call.tool.clone(),
            intention: None,
            contributor: None,
        })];
        if !call.arguments.is_empty() {
            actions.push(arguments(turn_id.clone(), call.id, call.arguments.clone()));
        }
        if !matches!(call.state, CallState::Writing | CallState::Planned) {
            actions.extend(self.call_changed(turn, turn_id, call));
        }
        actions
    }

    fn text_added(&self, turn_id: String, part: PartId, text: String) -> Vec<StateAction> {
        let id = part.to_string();
        let parts = self.chat.active_turn.iter();
        let mut parts = parts.flat_map(|turn| turn.response_parts.iter().rev());
        let is_thinking =
            parts.any(|part| matches!(part, ResponsePart::Reasoning(it) if it.id == id));
        if is_thinking {
            return vec![reasoning(turn_id, part, text, None)];
        }
        let shown = self.chat.active_turn.as_ref();
        let shown = shown.map_or(&[][..], |turn| &turn.response_parts);
        let mut pieces = shown.iter().filter_map(|part| match part {
            ResponsePart::Markdown(part) if is_piece_of(&part.id, &id) => Some(&part.id),
            _ => None,
        });
        // What follows after a picture is a part of its own.
        if let Some(ResponsePart::ContentRef(_)) = shown.last() {
            let piece = piece_of_text(part, pieces.count(), text);
            return vec![response_part(turn_id, piece)];
        }
        vec![StateAction::ChatDelta(ChatDeltaAction {
            turn_id,
            part_id: pieces.next_back().cloned().unwrap_or(id),
            content: text,
            meta: None,
        })]
    }

    fn call_changed(&self, turn: PromptId, turn_id: String, mut call: Call) -> Vec<StateAction> {
        let shown = self.find_call(call.id);
        if let CallState::Ended(result) = &mut call.state {
            result.leave_out_large();
        }
        let show = ShowCall {
            talk: self.talk,
            turn,
            call: &call,
        };
        let is_streaming = matches!(shown, None | Some(ToolCallState::Streaming(_)));
        let ready = |confirmed, title, meta| {
            StateAction::ChatToolCallReady(ChatToolCallReadyAction {
                turn_id: turn_id.clone(),
                tool_call_id: show.id(),
                meta,
                contributor: None,
                intention: None,
                invocation_message: show.title(),
                tool_input: show.input(),
                confirmation_title: title,
                risk_assessment: None,
                edits: None,
                editable: None,
                confirmed,
                options: None,
            })
        };
        let decided = |approved: bool, reason, reason_message| {
            StateAction::ChatToolCallConfirmed(ChatToolCallConfirmedAction {
                turn_id: turn_id.clone(),
                tool_call_id: show.id(),
                meta: None,
                approved,
                confirmed: approved.then_some(ToolCallConfirmationReason::UserAction),
                reason,
                edited_tool_input: None,
                user_suggestion: None,
                reason_message,
                selected_option_id: None,
            })
        };
        let not_needed = || Some(ToolCallConfirmationReason::NotNeeded);
        match &call.state {
            CallState::Writing => Vec::new(),
            CallState::Planned => {
                let so_far = match shown {
                    Some(ToolCallState::Streaming(shown)) => shown.partial_input.as_deref(),
                    _ => return Vec::new(),
                };
                let rest = call.arguments.strip_prefix(so_far.unwrap_or_default());
                let rest = rest.filter(|rest| !rest.is_empty());
                rest.map(|rest| arguments(turn_id.clone(), call.id, rest.to_owned()))
                    .into_iter()
                    .collect()
            }
            CallState::NeedsApproval { reason } => {
                let title = StringOrMarkdown::Plain(reason.clone());
                vec![ready(None, Some(title), show.started(None))]
            }
            CallState::Approved => vec![decided(true, None, None)],
            CallState::Running { since, approved } => {
                vec![ready(
                    Some(confirmed(*approved)),
                    None,
                    show.started(Some(*since)),
                )]
            }
            CallState::Ended(result) => match result.end {
                CallEnd::Denied => {
                    let why = Some(ToolCallCancellationReason::Denied);
                    vec![decided(false, why, Some(refusal(result)))]
                }
                CallEnd::Skipped => match shown {
                    Some(ToolCallState::PendingConfirmation(_)) => {
                        let why = Some(ToolCallCancellationReason::Skipped);
                        vec![decided(false, why, None)]
                    }
                    // AHP has no way to skip a call that nobody was asked about. The end of the
                    // turn, which follows soon, does it.
                    _ if is_streaming => vec![ready(not_needed(), None, None)],
                    _ => Vec::new(),
                },
                _ => {
                    let complete = StateAction::ChatToolCallComplete(ChatToolCallCompleteAction {
                        turn_id: turn_id.clone(),
                        tool_call_id: show.id(),
                        meta: show.result_meta(result),
                        result: show.result(result),
                        requires_result_confirmation: None,
                    });
                    let first = is_streaming.then(|| ready(not_needed(), None, None));
                    first.into_iter().chain([complete]).collect()
                }
            },
        }
    }

    fn find_call(&self, id: ExecutionId) -> Option<&ToolCallState> {
        let id = id.to_string();
        let turn = self.chat.active_turn.as_ref()?;
        let calls = turn.response_parts.iter().rev();
        calls
            .filter_map(|part| match part {
                ResponsePart::ToolCall(part) => Some(&part.tool_call),
                _ => None,
            })
            .find(|call| tool_call_id(call) == Some(&id))
    }

    /// AHP can't take back a part. But a turn that starts again with the same ID replaces the
    /// running one, and then everything that's still true follows again.
    fn dropped(&self, parts: &[PartId], calls: &[ExecutionId]) -> Vec<StateAction> {
        let Some(turn) = &self.chat.active_turn else {
            return Vec::new();
        };
        let mut gone: Vec<String> = parts.iter().map(PartId::to_string).collect();
        gone.extend(calls.iter().map(ExecutionId::to_string));
        let mut was_gone = false;
        let mut is_gone = |part: &ResponsePart| {
            let id = match part {
                ResponsePart::Markdown(part) => Some(&part.id),
                ResponsePart::Reasoning(part) => Some(&part.id),
                ResponsePart::ToolCall(part) => tool_call_id(&part.tool_call),
                // A picture belongs to the text before it.
                ResponsePart::ContentRef(_) => return was_gone,
                _ => None,
            };
            was_gone = id.is_some_and(|id| gone.iter().any(|gone| is_piece_of(id, gone)));
            was_gone
        };
        let parts = turn.response_parts.iter().filter(|part| !is_gone(part));
        let mut actions = start_again(turn, parts);
        // A new turn counts as unread, but this one isn't new.
        if SessionStatus(self.chat.status).contains(SessionStatus::IsRead) {
            let read = ChatIsReadChangedAction { is_read: true };
            actions.push(StateAction::ChatIsReadChanged(read));
        }
        actions
    }

    /// `None` if clients don't see such a prompt.
    fn prompt_removed(&self, id: PromptId, delivery: Delivery) -> Option<StateAction> {
        let kind = prompts::pending_kind(delivery)?;
        let waiting = self.waiting(id).filter(|it| it.kind == Some(kind))?;
        let id = waiting.id.clone();
        Some(StateAction::ChatPendingMessageRemoved(
            ChatPendingMessageRemovedAction { kind, id },
        ))
    }

    fn waiting(&self, id: PromptId) -> Option<&PendingMessage> {
        let mut waiting = self.chat.queued_messages.iter().flatten();
        waiting.find(|waiting| names::prompt_id(&waiting.id) == id)
    }
}

/// Everything that leads to a running turn with these parts, from its start on.
fn start_again<'a>(
    turn: &ActiveTurn,
    parts: impl Iterator<Item = &'a ResponsePart>,
) -> Vec<StateAction> {
    let turn_id = &turn.id;
    let mut actions = vec![StateAction::ChatTurnStarted(ChatTurnStartedAction {
        turn_id: turn_id.clone(),
        started_at: turn.started_at.clone(),
        message: turn.message.clone(),
        queued_message_id: None,
        meta: None,
    })];
    for part in parts {
        match part {
            // Such a part can't be added directly.
            ResponsePart::Error(part) => actions.extend([
                StateAction::ChatError(ChatErrorAction {
                    turn_id: turn_id.clone(),
                    duration: 0,
                    part: part.clone(),
                    meta: None,
                }),
                StateAction::ChatTurnResume(ChatTurnResumeAction {
                    turn_id: turn_id.clone(),
                }),
            ]),
            part => actions.push(response_part(turn_id.clone(), part.clone())),
        }
    }
    actions.extend(turn.usage.clone().map(|usage| {
        StateAction::ChatUsage(ChatUsageAction {
            turn_id: turn_id.clone(),
            usage,
            meta: None,
        })
    }));
    actions
}

/// Everything that leads to this turn, which has failed.
pub fn once_more(turn: &Turn) -> Vec<StateAction> {
    let Some((ResponsePart::Error(part), parts)) = turn.response_parts.split_last() else {
        return Vec::new();
    };
    let started = ActiveTurn {
        id: turn.id.clone(),
        started_at: turn.started_at.clone().unwrap_or_default(),
        message: turn.message.clone(),
        response_parts: Vec::new(),
        usage: turn.usage.clone(),
    };
    let mut actions = start_again(&started, parts.iter());
    actions.push(StateAction::ChatError(ChatErrorAction {
        turn_id: started.id,
        duration: turn.duration.unwrap_or_default(),
        part: part.clone(),
        meta: None,
    }));
    actions
}

pub fn tool_call_id(call: &ToolCallState) -> Option<&String> {
    match call {
        ToolCallState::Streaming(call) => Some(&call.tool_call_id),
        ToolCallState::PendingConfirmation(call) => Some(&call.tool_call_id),
        ToolCallState::Running(call) => Some(&call.tool_call_id),
        ToolCallState::AuthRequired(call) => Some(&call.tool_call_id),
        ToolCallState::PendingResultConfirmation(call) => Some(&call.tool_call_id),
        ToolCallState::Completed(call) => Some(&call.tool_call_id),
        ToolCallState::Cancelled(call) => Some(&call.tool_call_id),
        ToolCallState::Unknown(_) => None,
    }
}

fn turn_started(
    turn: PromptId,
    at: Timestamp,
    message: &UserMessage,
    model: &ModelChoice,
    extra: &Value,
    waited: bool,
) -> StateAction {
    let turn_id = prompts::name(turn, extra);
    // The same as in a turn that comes from the disk.
    let model = select_model(&model.model, model.effort.as_deref());
    StateAction::ChatTurnStarted(ChatTurnStartedAction {
        started_at: names::time(at),
        message: prompts::show(message, extra, Some(model)),
        queued_message_id: waited.then(|| turn_id.clone()),
        turn_id,
        meta: None,
    })
}

fn turn_ended(turn_id: String, end: &TurnEnd, duration: i64) -> Vec<StateAction> {
    let complete = |turn_id| {
        StateAction::ChatTurnComplete(ChatTurnCompleteAction {
            turn_id,
            duration,
            meta: None,
        })
    };
    match end {
        TurnEnd::Completed => vec![complete(turn_id)],
        TurnEnd::Steered => vec![response_part(turn_id.clone(), steered()), complete(turn_id)],
        TurnEnd::Refused => vec![response_part(turn_id.clone(), refused()), complete(turn_id)],
        TurnEnd::Failed(failure) => vec![StateAction::ChatError(ChatErrorAction {
            turn_id,
            duration,
            part: error(failure),
            meta: None,
        })],
        TurnEnd::Stopped | TurnEnd::TakenBack | TurnEnd::Unfinished => {
            vec![StateAction::ChatTurnCancelled(ChatTurnCancelledAction {
                turn_id,
                duration,
                meta: None,
            })]
        }
    }
}

fn response_part(turn_id: String, part: ResponsePart) -> StateAction {
    StateAction::ChatResponsePart(ChatResponsePartAction {
        turn_id,
        part,
        meta: None,
    })
}

fn reasoning(turn_id: String, part: PartId, content: String, duration: Option<i64>) -> StateAction {
    StateAction::ChatReasoning(ChatReasoningAction {
        turn_id,
        part_id: part.to_string(),
        content,
        started_at: None,
        duration,
        meta: None,
    })
}

fn arguments(turn_id: String, call: ExecutionId, json: String) -> StateAction {
    StateAction::ChatToolCallDelta(ChatToolCallDeltaAction {
        turn_id,
        tool_call_id: call.to_string(),
        meta: None,
        content: Some(json),
        invocation_message: None,
    })
}

fn activity(activity: Option<String>) -> StateAction {
    StateAction::ChatActivityChanged(ChatActivityChangedAction { activity })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_say_what_was_cleared() {
        let note = |why, cleared, summarised| {
            let part = fresh_stretch(why, cleared, summarised);
            let ResponsePart::SystemNotification(note) = part else {
                panic!("{part:?}");
            };
            match note.content {
                StringOrMarkdown::Plain(text) => text,
                other => panic!("{other:?}"),
            }
        };
        use StretchReason::{Break, Full, TooLong};
        for (why, cleared, summarised, expected) in [
            (
                Full,
                [25, 0, 0],
                false,
                "25 old outputs were cleared to make room. The agent can read them again.",
            ),
            (
                Full,
                [1, 0, 0],
                false,
                "1 old output was cleared to make room. The agent can read it again.",
            ),
            (
                Full,
                [3, 2, 0],
                false,
                "3 old outputs and 2 images were cleared to make room. The agent can read them \
                 again.",
            ),
            (
                Full,
                [0, 14, 0],
                false,
                "14 images were cleared to make room. The agent can look at them again.",
            ),
            (
                Full,
                [0, 0, 1],
                false,
                "1 recording was cleared to make room. The agent can still use it.",
            ),
            (
                Full,
                [2, 1, 3],
                false,
                "2 old outputs, 1 image and 3 recordings were cleared to make room. The agent can \
                 still use them.",
            ),
            (
                TooLong,
                [1, 1, 0],
                false,
                "The conversation was too long for the model. 1 old output and 1 image were \
                 cleared to make room. The agent can read them again.",
            ),
            (
                Full,
                [0, 0, 0],
                false,
                "The older part of the conversation was shortened to make room. You still see all \
                 of it here.",
            ),
            (
                Full,
                [2, 0, 0],
                true,
                "The older part of the conversation was summarised to make room. You still see all \
                 of it here.",
            ),
            (
                Break,
                [25, 0, 0],
                false,
                "After a long break, the whole conversation has to be paid for again. 25 old \
                 outputs were cleared to save some of that. The agent can read them again.",
            ),
            (
                Break,
                [25, 0, 0],
                true,
                "After a long break, the whole conversation has to be paid for again. The older \
                 part of the conversation was summarised to save some of that. You still see all \
                 of it here.",
            ),
        ] {
            assert_eq!(note(why, cleared, summarised), expected);
        }
    }
}
