//! Whoever follows a chat live has to see the same as someone who opens it later.
//!
//! This lets a real agent have random conversations. After every step, the state that the actions
//! have led to is compared with what the same conversation looks like when it's read from the
//! disk.

use std::{collections::BTreeMap, time::Duration};

use ahp::reducers::{ReduceOutcome, apply_action_to_chat};
use ahp_types::state::{
    ActiveTurn, ChatState, ResponsePart, ToolCallCancellationReason, ToolCallState,
};
use sepulkit_core::{
    agent::{
        Action, Agent, CallState, Changed, Decision, Delivery, Entry, Event, Input, Item, Limits,
        ModelChoice, NoteReason, Prompt, Record, Setup, Turn,
    },
    blob::BlobId,
    id::{ExecutionId, PromptId, RequestId, SessionId},
    message::{
        AssistantMessage, AssistantPart, Author, Cost, CostUnit, NativeReply, Part, Picture,
        StopReason, ToolCall, Usage, UserMessage,
    },
    model::{ModelError, ModelErrorKind, ReplyEvent},
    time::Timestamp,
    tool::{Background, CallCheck, ToolOutcome, ToolSpec},
};
use sepulkit_host::show::{Show, active_turn, turn};
use serde_json::{Value, json, value::RawValue};
use uuid::Uuid;

/// SplitMix64. Good enough, and a seed always leads to the same conversation.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        (self.roll() % end as u64) as usize
    }

    fn one_in(&mut self, chances: usize) -> bool {
        self.below(chances) == 0
    }

    fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())].clone()
    }

    fn uuid(&mut self) -> Uuid {
        Uuid::from_u64_pair(self.roll(), self.roll())
    }
}

/// What the model has written so far.
struct Writing {
    request: RequestId,
    parts: Vec<AssistantPart>,
}

struct Conversation {
    dice: Dice,
    now: Timestamp,
    agent: Agent,
    log: Vec<Entry>,
    chat: ChatState,
    model: String,
    writing: Option<Writing>,
    /// Others have to be heard before the agent goes on.
    consulting: Option<RequestId>,
    checking: Vec<ExecutionId>,
    running: Vec<ExecutionId>,
    prompts: Vec<PromptId>,
    calls: u32,
    /// How many turns there were at the last comparison, and whether one was running.
    compared: (usize, bool),
    /// How often there was a question that nobody had answered, although its turn went on.
    unanswered: u32,
}

fn choice(model: &str) -> ModelChoice {
    ModelChoice {
        effort: Some("high".into()),
        max_input_tokens: 4_000,
        price_step: Some(2_000),
        long_context: Some(true),
        ..ModelChoice::unknown(model)
    }
}

/// At the end of a turn, the host may have something to say about it.
fn what_has_changed(dice: &mut Dice, turn: PromptId) -> Option<Changed> {
    let extra = dice.pick(&[
        Value::Null,
        json!({ "is_silent": true }),
        json!({ "title": "Looking at what has changed", "is_looking": true }),
        json!({ "title": "1 file changed +1 −0", "note": "no check seen", "from": "first" }),
    ]);
    (!extra.is_null()).then(|| Changed {
        turn,
        from: None,
        extra,
        is_late: false,
        all: "".into(),
    })
}

const DELIVERIES: [Delivery; 4] = [
    Delivery::Queue,
    Delivery::Queue,
    Delivery::Steer,
    Delivery::Note,
];

impl Conversation {
    fn new(seed: u64) -> Self {
        let tool = |name: &str| ToolSpec {
            name: name.into(),
            description: "A tool.".into(),
            parameters: json!({ "type": "object" }),
        };
        let setup = Setup {
            system: "Be nice.".into(),
            trust: Default::default(),
            tools: [tool("look"), tool("change")].into(),
            earlier: [].into(),
            limits: Limits {
                retries: 2,
                ..Limits::default()
            },
        };
        let now = Timestamp(1_800_000_000_000);
        let session = SessionId(Uuid::from_u128(1));
        let (agent, step) = Agent::new(session, choice("m"), setup, seed, now);
        let chat = json!({
            "resource": "ahp-chat:/1",
            "title": "Chat",
            "status": 1,
            "modifiedAt": "2027-01-15T08:00:00.000Z",
            "turns": [],
        });
        let mut conversation = Self {
            dice: Dice(seed),
            now,
            agent,
            log: step.records,
            chat: serde_json::from_value(chat).unwrap(),
            model: String::new(),
            writing: None,
            consulting: None,
            checking: Vec::new(),
            running: Vec::new(),
            prompts: Vec::new(),
            calls: 0,
            compared: (0, false),
            unanswered: 0,
        };
        let consults = conversation.dice.one_in(2);
        conversation.agent.consults(consults);
        conversation.give(Input::Release);
        conversation
    }

    fn give(&mut self, input: Input) {
        let shown = format!("{input:?}");
        let mut step = self.agent.handle(self.now, input);
        let dice = &mut self.dice;
        step.say_at_end(|turn, _| what_has_changed(dice, turn));
        self.log.extend(step.records);
        for action in step.output.actions {
            match action {
                Action::Ask { id, .. } => {
                    let (request, parts) = (id, Vec::new());
                    self.writing = Some(Writing { request, parts });
                }
                Action::Abort { .. } => (self.writing, self.consulting) = (None, None),
                Action::Consult { id, .. } => self.consulting = Some(id),
                Action::Check(work) => self.checking.push(work.call),
                Action::Run(work) => self.running.push(work.call),
                Action::MakeWay { .. }
                | Action::Cancel { .. }
                | Action::Detach { .. }
                | Action::EndBackground { .. }
                | Action::Wake { .. }
                | Action::Refresh { .. } => {}
            }
        }
        for event in step.output.events {
            if let Event::TurnStarted { model, .. } = &event {
                self.model.clone_from(&model.model);
            }
            let show = Show {
                talk: self.agent.session().into(),
                chat: &self.chat,
                model: &self.model,
                now: self.now,
            };
            for action in show.event(event.clone()) {
                let outcome = apply_action_to_chat(&mut self.chat, &action);
                let is_applied = outcome == ReduceOutcome::Applied;
                assert!(
                    is_applied,
                    "{action:?}\n  for {event:?}\n  after {shown}\n  had no effect"
                );
            }
        }
        self.compare(&shown);
    }

    /// What a newcomer gets. Turns that have ended don't change, so they aren't always there.
    fn read_from_disk(&self, with_all: bool) -> (Vec<Value>, Option<ActiveTurn>) {
        let session = self.agent.session();
        let starts = self.log.iter().enumerate();
        let starts = starts.filter_map(|(index, entry)| match &entry.record {
            Record::TurnStarted { turn, .. } => Some((index, *turn)),
            _ => None,
        });
        let (mut turns, mut active) = (Vec::new(), None);
        for (start, id) in starts {
            if !with_all && self.agent.turn() != Some(id) {
                continue;
            }
            let entries = self.log[start..].iter().cloned();
            let mut read = Turn::from_entries(id, entries).unwrap();
            for item in &mut read.items {
                if let Item::Call(call) = item
                    && let CallState::Ended(result) = &mut call.state
                {
                    result.leave_out_large();
                }
            }
            if self.agent.turn() == Some(id) {
                read.items.extend(self.agent.unsaved_items());
                active = Some(active_turn(session.into(), &read));
            } else {
                turns.push(json!(turn(session.into(), &read)));
            }
        }
        (turns, active)
    }

    fn compare(&mut self, after: &str) {
        let count = (self.chat.turns.len(), self.chat.active_turn.is_some());
        let with_all = count != std::mem::replace(&mut self.compared, count);
        let (turns, active) = self.read_from_disk(with_all);
        let live = &self.chat;
        if with_all {
            let live_turns: Vec<Value> = live.turns.iter().map(|turn| json!(turn)).collect();
            assert_eq!(live_turns.len(), turns.len(), "after {after}");
            for (live, read) in live_turns.iter().zip(&turns) {
                assert_eq!(pretty(live), pretty(read), "after {after}");
            }
        }
        let shown = live.active_turn.iter().flat_map(|it| &it.response_parts);
        self.unanswered += u32::from(shown.into_iter().any(is_unanswered));
        let (live_active, active) = (json!(live.active_turn), json!(active));
        assert_eq!(pretty(&live_active), pretty(&active), "after {after}");

        let waiting = self.agent.waiting().iter();
        let waiting = waiting.filter(|prompt| !prompt.delivery.is_note());
        let waiting: Vec<String> = waiting.map(|prompt| prompt.id.to_string()).collect();
        let shown = live.queued_messages.iter().flatten();
        let shown: Vec<String> = shown.map(|waiting| waiting.id.clone()).collect();
        assert_eq!(shown, waiting, "after {after}");
        let (is_working, has_question) = (live.status & 8 != 0, live.status & 16 != 0);
        assert_eq!(is_working, self.agent.turn().is_some(), "after {after}");
        let questions = self.agent.questions();
        assert_eq!(has_question, !questions.is_empty(), "after {after}");
    }

    fn wait(&mut self, millis: u64) {
        self.now = self.now + Duration::from_millis(millis);
    }

    fn step(&mut self) {
        let pause = self.dice.roll() % 3_000;
        self.wait(pause);
        match self.dice.below(20) {
            0 => self.prompt(&DELIVERIES),
            1 if self.dice.one_in(3) => {
                if let Some(turn) = self.agent.turn() {
                    self.give(Input::Stop { turn });
                }
            }
            2 if self.dice.one_in(3) => {
                self.give(Input::Hold);
                self.give(Input::Interrupt);
                self.give(Input::Release);
            }
            3 => {
                let waiting = self.agent.waiting().iter().map(|prompt| prompt.id);
                let mut waiting: Vec<PromptId> = waiting.collect();
                waiting.reverse();
                self.give(Input::OrderPrompts(waiting));
            }
            4 if !self.prompts.is_empty() => {
                let id = self.dice.pick(&self.prompts);
                self.give(Input::RemovePrompt(id));
            }
            5 if !self.prompts.is_empty() => {
                let id = self.dice.pick(&self.prompts);
                self.give(Input::StartPrompt(id));
            }
            6 if self.dice.one_in(2) => {
                let model = self.dice.pick(&["m", "n"]);
                self.give(Input::UseModel(choice(model)));
            }
            _ => self.go_on(),
        }
    }

    fn prompt(&mut self, deliveries: &[Delivery]) {
        let id = match self.prompts.is_empty() || !self.dice.one_in(5) {
            true => PromptId(self.dice.uuid()),
            false => self.dice.pick(&self.prompts),
        };
        let delivery = self.dice.pick(deliveries);
        self.prompts.retain(|known| *known != id);
        // Notes come from Sepulkit itself, so no client can send one again.
        if delivery != Delivery::Note {
            self.prompts.push(id);
        }
        let image = Part::Image {
            blob: BlobId("ab".into()),
            media_type: "image/png".into(),
        };
        let mut parts = vec![Part::Text(self.words(30))];
        parts.extend(self.dice.one_in(4).then_some(image));
        let prompt = Prompt {
            id,
            message: UserMessage {
                author: Author::User,
                parts,
            },
            delivery,
            model: self.dice.one_in(5).then(|| choice("n")),
            extra: Value::Null,
            work: None,
            from_agent: false,
            by: None,
            ended: None,
            silent: None,
            missing: None,
        };
        self.give(Input::Prompt(prompt));
    }

    fn words(&mut self, most: usize) -> String {
        let count = 1 + self.dice.below(most);
        let words = (0..count).map(|_| self.dice.pick(&["yes", "no", "well", "\n", "ä"]));
        words.collect::<Vec<_>>().join(" ")
    }

    /// Whatever the agent waits for happens.
    fn go_on(&mut self) {
        if let Some(call) = self.agent.questions().first() {
            // They may also write something new instead.
            if self.dice.one_in(3) {
                return self.prompt(&[Delivery::Steer]);
            }
            let decision = match self.dice.below(3) {
                0 => Decision::Deny { message: None },
                1 => Decision::Deny {
                    message: Some("Not today.\nMaybe tomorrow.".into()),
                },
                _ => Decision::Approve,
            };
            let call = call.id;
            return self.give(Input::Decide { call, decision });
        }
        if let Some(call) = self.checking.pop() {
            let check = match self.dice.one_in(6) {
                true => Err("Not run: this makes no sense.".into()),
                false => Ok(CallCheck {
                    title: format!("Do {}", self.words(2)),
                    read_only: self.dice.one_in(2),
                    needs_approval: self.dice.one_in(3).then(|| "It's risky.".into()),
                    details: match self.dice.one_in(3) {
                        true => json!({ "question": { "extension": "todo", "version": 3 } }),
                        false => Value::Null,
                    },
                }),
            };
            return self.give(Input::Checked { call, check });
        }
        if !self.running.is_empty() {
            return self.end_call();
        }
        let background: Vec<_> = self.agent.background().iter().map(|it| it.call).collect();
        if !background.is_empty() && self.dice.one_in(4) {
            let call = self.dice.pick(&background);
            let outcome = ToolOutcome {
                parts: vec![Part::Text(self.words(30))],
                ..ToolOutcome::default()
            };
            return self.give(Input::BackgroundEnded { call, outcome });
        }
        if self.writing.is_some() {
            return self.write();
        }
        if let Some(request) = self.consulting.take() {
            let has_note = self.dice.one_in(3);
            let note = has_note.then(|| {
                let why = self.dice.pick(&[NoteReason::Advice, NoteReason::News]);
                let message = UserMessage {
                    author: Author::Sepulkit,
                    parts: vec![Part::Text(self.words(9))],
                };
                (why, message)
            });
            let notes = note.into_iter().collect();
            return self.give(Input::Advised { request, notes });
        }
        if self.agent.turn().is_some() {
            self.wait(300_000);
            return self.give(Input::Wake);
        }
        match self.chat.turns.last() {
            Some(turn) if self.dice.one_in(2) => {
                let turn = PromptId(Uuid::parse_str(&turn.id).unwrap());
                self.give(Input::Resume { turn });
            }
            _ => self.prompt(&DELIVERIES),
        }
    }

    fn end_call(&mut self) {
        let index = self.dice.below(self.running.len());
        let call = self.running.swap_remove(index);
        let long = if self.dice.one_in(3) { 1_500 } else { 5 };
        let image = Part::Image {
            blob: BlobId("cd".into()),
            media_type: "image/png".into(),
        };
        let outcome = ToolOutcome {
            parts: match self.dice.below(5) {
                0 => Vec::new(),
                1 => vec![image; 1 + self.dice.below(30)],
                2 => vec![image.clone(), Part::Text(self.words(long)), image],
                _ => vec![Part::Text(self.words(long))],
            },
            is_error: self.dice.one_in(4),
            details: match self.dice.below(3) {
                0 => json!({ "exitCode": 1 }),
                1 => json!({ "diff": self.words(long) }),
                _ => Value::Null,
            },
            background: match self.dice.below(9) {
                0 => Some(Background::Server),
                1 => Some(Background::Task),
                _ => None,
            },
            ..ToolOutcome::default()
        };
        self.give(Input::Ran { call, outcome });
    }

    /// The model writes a bit more, comes to an end or breaks off.
    fn write(&mut self) {
        let Some(mut writing) = self.writing.take() else {
            return;
        };
        let request = writing.request;
        let count = writing.parts.len();
        if let Some(AssistantPart::Text(text)) = writing.parts.last_mut()
            && self.dice.one_in(5)
        {
            let address = self.dice.pick(&["a b.png", "yes", "?"]);
            // What was said before stays the same, also if it's in the middle of a word.
            let is_known = self.dice.one_in(2);
            let event = (!is_known).then(|| {
                let more = format!("![]({address})\n");
                text.push_str(&more);
                ReplyEvent::Text(more)
            });
            let picture = Picture {
                name: self.words(2),
                blob: self.dice.one_in(2).then(|| BlobId("ef".into())),
                media_type: "image/png".into(),
                size: self.dice.one_in(2).then_some((40, 30)),
                millis: self.dice.one_in(4).then_some(2_500),
            };
            self.writing = Some(writing);
            if let Some(event) = event {
                self.give(Input::Reply { request, event });
            }
            let address = address.into();
            return self.give(Input::Picture {
                request,
                address,
                picture,
            });
        }
        let event = match self.dice.below(12) {
            0..=2 => {
                let text = self.words(3);
                match writing.parts.last_mut() {
                    Some(AssistantPart::Text(last)) => last.push_str(&text),
                    _ => writing.parts.push(AssistantPart::Text(text.clone())),
                }
                ReplyEvent::Text(text)
            }
            3..=4 => {
                let text = self.words(3);
                match writing.parts.last_mut() {
                    Some(AssistantPart::Thinking(last)) => last.push_str(&text),
                    _ => writing.parts.push(AssistantPart::Thinking(text.clone())),
                }
                ReplyEvent::Thinking(text)
            }
            5..=6 if count < 8 => {
                let name = self.dice.pick(&["look", "change", "change", "fly"]);
                let call = self.new_call(name, "");
                let (id, name) = (call.id.clone(), call.name.clone());
                writing.parts.push(AssistantPart::ToolCall(call));
                ReplyEvent::ToolCallStarted { id, name }
            }
            7..=8 => {
                let Some(AssistantPart::ToolCall(call)) = writing.parts.last_mut() else {
                    self.writing = Some(writing);
                    return;
                };
                if !call.arguments.is_empty() {
                    self.writing = Some(writing);
                    return;
                }
                let long = if self.dice.one_in(4) { 1_500 } else { 3 };
                let json = match self.dice.one_in(8) {
                    true => "{ \"broken\": ".to_owned(),
                    false => json!({ "path": self.words(long) }).to_string(),
                };
                call.arguments.push_str(&json);
                let id = call.id.clone();
                ReplyEvent::ToolCallArguments { id, json }
            }
            9 if self.dice.one_in(3) => {
                let kinds = [
                    ModelErrorKind::Connection,
                    ModelErrorKind::RateLimited,
                    ModelErrorKind::Rejected,
                    ModelErrorKind::InputTooLong,
                    ModelErrorKind::SignInNeeded,
                ];
                let error = ModelError {
                    kind: self.dice.pick(&kinds),
                    message: "It didn't work.".into(),
                    retry_after: None,
                };
                return self.give(Input::ReplyFailed { request, error });
            }
            _ => {
                let reply = self.finish(writing.parts);
                let event = ReplyEvent::Finished(Box::new(reply));
                return self.give(Input::Reply { request, event });
            }
        };
        self.writing = Some(writing);
        self.give(Input::Reply { request, event });
    }

    fn new_call(&mut self, name: &str, arguments: &str) -> ToolCall {
        self.calls += 1;
        ToolCall {
            id: format!("call-{}", self.calls),
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    fn finish(&mut self, mut parts: Vec<AssistantPart>) -> AssistantMessage {
        // Some servers send calls or the last piece of a text only at the end.
        match self.dice.below(6) {
            0 => parts.push(AssistantPart::Text(self.words(3))),
            1 => {
                let call = self.new_call("look", "{\"late\": true}");
                parts.push(AssistantPart::ToolCall(call));
            }
            // And some send something else than what they have announced.
            2 if self.dice.one_in(4) => parts = vec![AssistantPart::Text("Never mind.".into())],
            _ => {}
        }
        for part in &mut parts {
            if let AssistantPart::ToolCall(call) = part
                && call.arguments.is_empty()
                && self.dice.one_in(2)
            {
                call.arguments = "{\"complete\": 1}".into();
            }
        }
        let is_call = |part: &AssistantPart| matches!(part, AssistantPart::ToolCall(_));
        let stop = match self.dice.below(12) {
            0 => StopReason::Refusal,
            1 => StopReason::OutputLimit,
            // Maybe for a prompt that isn't there any more.
            2 => StopReason::made_way(),
            _ if parts.iter().any(is_call) => StopReason::ToolCalls,
            _ => StopReason::EndTurn,
        };
        let native = stop.is_made_way().then(|| NativeReply {
            api: "fake".into(),
            body: RawValue::from_string("[]".into()).unwrap().into(),
        });
        let usage = Usage {
            input: 100 + self.dice.roll() % 1_000,
            output: self.dice.roll() % 1_000,
            cost: stop.is_made_way().then_some(Cost {
                nanos: 7,
                unit: CostUnit::CopilotAiCredit,
                is_estimate: true,
            }),
            ..Usage::default()
        };
        AssistantMessage {
            model: "m".into(),
            parts,
            native,
            stop,
            usage: (!self.dice.one_in(5)).then_some(usage),
        }
    }
}

fn is_unanswered(part: &ResponsePart) -> bool {
    let ResponsePart::ToolCall(part) = part else {
        return false;
    };
    let skipped = ToolCallCancellationReason::Skipped;
    matches!(&part.tool_call, ToolCallState::Cancelled(call) if call.reason == skipped)
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap()
}

#[test]
fn live_clients_and_newcomers_see_the_same() {
    let count = std::env::var("SEPULKIT_CONVERSATIONS").ok();
    let count = count.and_then(|count| count.parse().ok()).unwrap_or(60);
    let (mut turns, mut unanswered) = (0, 0);
    let mut kinds = BTreeMap::<String, u32>::new();
    for seed in 0..count {
        let mut conversation = Conversation::new(seed);
        for _ in 0..200 {
            conversation.step();
        }
        unanswered += conversation.unanswered;
        for turn in &conversation.chat.turns {
            turns += 1;
            for part in json!(turn)["responseParts"].as_array().unwrap() {
                let status = part["toolCall"]["status"].as_str().unwrap_or("");
                let kind = format!("{} {status}", part["kind"].as_str().unwrap());
                *kinds.entry(kind).or_default() += 1;
            }
        }
    }
    // Otherwise this proves less than it says.
    println!("{turns} turns with {kinds:?}, {unanswered} times without an answer");
    assert!(turns > count * 5, "only {turns} turns");
    assert!(unanswered > 0, "somebody has answered every question");
    for kind in [
        "markdown ",
        "contentRef ",
        "reasoning ",
        "toolCall completed",
        "toolCall cancelled",
        "systemNotification ",
        "error ",
    ] {
        assert!(kinds.contains_key(kind), "no {kind}: {kinds:?}");
    }
}
