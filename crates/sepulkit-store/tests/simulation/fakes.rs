//! A model, its server and some tools. None of them is reliable.

use std::{collections::HashMap, sync::Arc, time::Duration};

use sepulkit_core::{
    agent::{Limits, ModelChoice, Setup, Work},
    blob::BlobId,
    id::RequestId,
    message::{
        AssistantMessage, AssistantPart, Author, Message, NativeReply, Part, Picture, StopReason,
        ToolCall, Usage,
    },
    model::{ModelError, ModelErrorKind, ModelRequest, ReplyEvent},
    tool::{Background, CallCheck, ToolOutcome, ToolSpec},
};
use serde_json::{json, value::RawValue};

use crate::world::Time;

/// SplitMix64. The same seed always gives the same run.
#[derive(Clone)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    pub fn below(&mut self, end: u64) -> u64 {
        self.next() % end.max(1)
    }

    pub fn percent(&mut self, chance: u64) -> bool {
        self.below(100) < chance
    }

    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize]
    }
}

/// A model as its server knows it.
#[derive(Clone)]
pub struct Kind {
    name: String,
    /// More tokens than this are too many.
    limit: u64,
    /// Every server counts in its own way.
    bytes_for_ten_tokens: u64,
    /// With more tokens than this, they cost more.
    price_step: Option<u64>,
    /// Its server keeps a conversation for this many minutes, from the first request on.
    promise: Option<u32>,
    /// Whether its server accepts what was finished of a reply that has made way.
    takes_back: bool,
    /// Whether it gets recordings.
    hears: bool,
    /// More bytes than this are too many, however few tokens they are.
    most_bytes: u64,
    /// Whether the host knows that. Then no request may ever have more.
    says_most_bytes: bool,
}

/// The models that the user can choose.
#[derive(Clone)]
pub struct Kinds {
    kinds: Vec<Kind>,
    /// The host knows all of the above, except for how they count. Then no request may ever be too
    /// large or cost more than the user wants.
    pub are_known: bool,
    /// How many calls return an image or a recording, in percent. For models as small as the known ones, a
    /// few of them would have too many tokens.
    files: u64,
    /// Some of these take many minutes, longer than a server keeps what it only has to keep for a short time.
    pub slow: Option<Slow>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Slow {
    Thoughts,
    Commands,
    /// In the background.
    Tasks,
}

impl Kinds {
    /// The host's own limit is `context`.
    pub fn unknown(rng: &mut Rng, context: u64) -> Self {
        // Often a bit less than the host thinks it is.
        let limit = context * rng.pick(&[70, 100, 150, 1_000]) / 100;
        let bytes_for_ten_tokens = rng.pick(&[12, 30, 30, 50]);
        let takes_back = rng.percent(80);
        let kind = Kind {
            name: String::new(),
            // What the model hasn't seen yet never goes out, so all prompts have to fit, with what Sepulkit says
            // about them. That may also be what a model was thinking.
            limit: limit.max(70_000 / bytes_for_ten_tokens),
            bytes_for_ten_tokens,
            price_step: None,
            promise: None,
            takes_back,
            hears: false,
            most_bytes: rng.pick(&[5 << 20, 10_000_000, 20_000_000]),
            says_most_bytes: rng.percent(50),
        };
        let kind = |number| Kind {
            name: format!("model-{number}"),
            hears: number > 0,
            ..kind.clone()
        };
        Self {
            kinds: (0..3).map(kind).collect(),
            are_known: false,
            files: rng.pick(&[5, 60, 60]),
            slow: None,
        }
    }

    /// As different as real ones, only smaller.
    pub fn known(rng: &mut Rng) -> Self {
        let refuses = rng.below(6);
        let kind = |name: &str, limit, bytes_for_ten_tokens, price_step, promise| Kind {
            name: name.into(),
            limit,
            bytes_for_ten_tokens,
            price_step,
            promise,
            takes_back: name.len() as u64 != 10 + refuses,
            hears: false,
            most_bytes: u64::MAX,
            says_most_bytes: false,
        };
        let bytes = rng.pick(&[24, 30, 36]);
        Self {
            kinds: vec![
                kind("first-large", 30_000, 36, Some(12_000), Some(240)),
                kind("second-large", 25_000, 24, None, None),
                kind("third-small", 12_000, bytes, None, None),
            ],
            are_known: true,
            files: 0,
            slow: rng.pick(&[
                None,
                None,
                None,
                Some(Slow::Thoughts),
                Some(Slow::Commands),
                Some(Slow::Tasks),
            ]),
        }
    }

    /// Those that keep a conversation for so long, whenever the last request was.
    pub fn promises(&self) -> HashMap<String, Time> {
        let promises = self.kinds.iter().filter_map(|kind| {
            let minutes = Time::from(kind.promise?);
            Some((kind.name.clone(), minutes * 60_000))
        });
        promises.collect()
    }

    pub fn choose(&self, rng: &mut Rng) -> ModelChoice {
        let number = rng.below(self.kinds.len() as u64) as usize;
        let kind = &self.kinds[number];
        ModelChoice {
            effort: rng.pick(&[None, Some("low"), Some("high")]).map(Into::into),
            max_input_tokens: if self.are_known { kind.limit } else { 0 },
            max_request_bytes: kind.says_most_bytes.then_some(kind.most_bytes),
            price_step: kind.price_step,
            long_context: kind
                .price_step
                .and_then(|_| rng.pick(&[None, Some(false), Some(true), Some(true)])),
            cache_minutes: match kind.promise {
                Some(_) => Some(30),
                None => self.are_known.then_some(60),
            },
            cache_minutes_from_start: kind.promise,
            cache_renews: self.are_known && kind.promise.is_none() && rng.percent(80),
            short_cache_minutes: (self.are_known && kind.promise.is_none() && rng.percent(80))
                .then_some(5),
            accepts_audio: kind.hears,
            ..ModelChoice::unknown(&kind.name)
        }
    }

    /// How large the outputs of tools are. Known models have long conversations, so that they get
    /// too long for some of them. But each single step has to fit in the smallest one.
    fn outputs(&self) -> &'static [u64] {
        match self.are_known {
            true => &[100, 900, 1_500, 1_500],
            false => &[0, 10, 100, 900, 3_000, 9_000],
        }
    }

    /// How often a model is done, in percent.
    fn done(&self) -> u64 {
        match self.are_known {
            true if self.slow == Some(Slow::Tasks) => 15,
            true => 4,
            // There have to be some before they're too many.
            false if self.files > 50 => 12,
            false => 25,
        }
    }
}

/// What a version of Sepulkit brings along. The rest is up to the user.
pub fn setup(version: u64, tools: u64, is_trusted: bool, limits: Limits) -> Setup {
    let tool = |name: &str| ToolSpec {
        name: name.into(),
        description: format!("{name}, as of version {tools}"),
        parameters: json!({"type": "object", "properties": {"n": {"type": "integer"}}}),
    };
    Setup {
        system: format!("You are Sepulkit, version {version}. {}", trust(is_trusted)).into(),
        trust: [("somewhere".into(), is_trusted)].into(),
        tools: Arc::from([tool("shell"), tool("read"), tool("edit")]),
        earlier: Arc::default(),
        limits,
    }
}

/// What the system prompt says about it.
pub fn trust(is_trusted: bool) -> &'static str {
    match is_trusted {
        true => "The user trusts you.",
        false => "Ask before you do something.",
    }
}

pub struct Model {
    pub rng: Rng,
    pub kinds: Kinds,
    /// The one that was asked last.
    kind: Kind,
    /// The one that the host would ask now.
    pub chosen: String,
    /// How many of its replies hit the output limit, in percent.
    pub cut_off: u64,
    /// Like Claude, it refuses everything as long as it gets something that it has refused.
    bears_grudges: bool,
    grudges: Vec<Grudge>,
    /// The one whose refusal the host has in mind. It still gets what it has refused.
    refused: Option<String>,
    /// It has refused only because it still gets something that the host knew about.
    pub refuses_again: bool,
    /// The last request didn't work because of what was finished of a reply that has made way. The host
    /// can do something about that.
    pub minds_way: bool,
    /// The same because of an image or a recording.
    pub minds_file: bool,
    /// It's about to reject this request.
    pub rejects: Option<(RequestId, String)>,
    /// What it has rejected last, and the host knows that. Until the end of the turn, nobody may send it again
    /// unless the user has done something since.
    pub rejected: Option<String>,
    /// Fewer calls and no trouble, so that everything comes to an end.
    pub calm: bool,
    calls: u64,
    last_call: Option<(String, String)>,
    /// Whether the images of the conversation are really there.
    pub has_images: bool,
}

struct Grudge {
    model: String,
    message: String,
    /// It was in the last request, after the last answer of any model. If it's older, nobody can
    /// know what the refusal is about.
    is_new: bool,
    /// The host got a refusal and could know what it's about.
    is_known: bool,
}

/// Pieces and the time before each of them, in milliseconds.
pub struct Stream {
    pub pieces: Vec<(u64, ReplyEvent)>,
    pub failure: Option<(u64, ModelError)>,
    /// After how many of them it can end if it has to make way, and what it is then.
    pub borders: Vec<(usize, AssistantMessage)>,
}

impl Model {
    pub fn new(mut rng: Rng, kinds: Kinds) -> Self {
        Self {
            kind: kinds.kinds[0].clone(),
            chosen: String::new(),
            kinds,
            cut_off: rng.pick(&[4, 4, 4, 4, 60]),
            bears_grudges: rng.percent(60),
            grudges: Vec::new(),
            refused: None,
            refuses_again: false,
            minds_way: false,
            minds_file: false,
            rejects: None,
            rejected: None,
            rng,
            calm: false,
            calls: 0,
            last_call: None,
            has_images: true,
        }
    }

    fn kind_of(&self, request: &ModelRequest) -> &Kind {
        let mut kinds = self.kinds.kinds.iter();
        let kind = kinds.find(|kind| kind.name == request.model);
        kind.expect("a model that doesn't exist")
    }

    /// As its server counts them.
    pub fn tokens(&self, request: &ModelRequest) -> u64 {
        size(request) * 10 / self.kind_of(request).bytes_for_ten_tokens
    }

    /// The size of its body. An image that's gone is only a few words.
    pub fn bytes(&self, request: &ModelRequest) -> u64 {
        let messages = request.history.iter();
        let texts = messages.map(|it| as_json(it).len() as u64).sum::<u64>();
        let images = images(request).filter(|_| self.has_images);
        let images = images.filter_map(size_of).map(|size| size.div_ceil(3) * 4);
        texts + images.sum::<u64>()
    }

    /// `choice` is the one that the request is for.
    pub fn answer(&mut self, request: &ModelRequest, choice: &ModelChoice) -> Stream {
        self.kind = self.kind_of(request).clone();
        (self.refuses_again, self.minds_way) = (false, false);
        self.minds_file = false;
        let (size, bytes) = (self.tokens(request), self.bytes(request));
        if bytes > self.kind.most_bytes {
            let about = format!("{bytes} of {} bytes", self.kind.most_bytes);
            assert!(
                !self.kind.says_most_bytes,
                "the host sends too much: {about}"
            );
            return self.fail(ModelErrorKind::TooManyBytes, 0, None);
        }
        if size > self.kind.limit {
            let about = format!("{size} of {} tokens", self.kind.limit);
            assert!(!self.kinds.are_known, "the host sends too much: {about}");
            return self.fail(ModelErrorKind::InputTooLong, 0, None);
        }
        if let (Some(step), false) = (self.kind.price_step, choice.long_context == Some(true)) {
            assert!(size <= step, "{size} tokens cost more than the user wants");
        }
        // A server looks at these before it asks any model.
        let files = request.history.iter().flat_map(|message| message.parts());
        let files: Vec<&Part> = files.filter(|part| part.blob().is_some()).collect();
        let hears = self.kind.hears || !files.iter().any(|file| file.is_recording());
        assert!(hears, "it can't hear, and the host knows that");
        let lengths = files.iter().map(|file| match file {
            Part::File { millis, .. } => millis.unwrap_or(0),
            _ => 0,
        });
        let fits = !self.has_images || lengths.sum::<u64>() <= MOST_SOUND;
        assert!(fits, "the host sends more sound than any server takes");
        let is_broken = |file: &&Part| file.blob().is_some_and(|blob| blob.0.starts_with(BROKEN));
        if files.iter().any(is_broken) {
            self.minds_file = true;
            return self.fail(ModelErrorKind::Rejected, 0, None);
        }
        let made_way = made_way(&request.history, &self.kind.name);
        if !made_way.is_empty() && !is_summary(request) {
            if !self.kind.takes_back {
                self.minds_way = true;
                return self.fail(ModelErrorKind::Rejected, 0, None);
            }
            // Somebody asks what it has found so far, and it doesn't talk about its thoughts.
            let is_thought = |part: &AssistantPart| matches!(part, AssistantPart::Thinking(_));
            let is_silent = |reply: &&AssistantMessage| reply.parts.iter().all(is_thought);
            if made_way.iter().any(is_silent) && self.rng.percent(60) {
                self.minds_way = true;
                return self.refuse(size);
            }
        }
        if !self.calm && self.rng.percent(18) {
            let kind = self.rng.pick(&[
                ModelErrorKind::RateLimited,
                ModelErrorKind::RateLimited,
                ModelErrorKind::Unavailable,
                ModelErrorKind::Connection,
                ModelErrorKind::Connection,
                ModelErrorKind::SignInNeeded,
                ModelErrorKind::Rejected,
                ModelErrorKind::NotAllowed,
                ModelErrorKind::NoModel,
                ModelErrorKind::Protocol,
            ]);
            let retry_after = self.rng.percent(30).then(|| 1 + self.rng.below(90));
            let pieces = self.rng.below(5);
            return self.fail(kind, pieces, retry_after);
        }
        let messages: Vec<String> = request.history.iter().map(|it| as_json(it)).collect();
        let last_answer = last_answer(&request.history);
        let mut grudges = self.grudges.iter_mut().filter_map(|grudge| {
            let place = messages.iter().position(|it| *it == grudge.message)?;
            (grudge.model == self.kind.name).then_some((grudge, place))
        });
        if let Some((grudge, place)) = grudges.next() {
            grudge.is_new = last_answer.is_none_or(|last| place > last);
            self.refuses_again = grudge.is_known;
            return self.refuse(size);
        }
        if is_summary(request) {
            return self.summary(size);
        }
        if !self.calm && self.rng.percent(5) {
            // It's about something new, and something that can be told apart from everything else.
            let new = request.history.iter().enumerate().rev();
            let new = new.take_while(|(_, it)| !is_answer(it));
            let mut new = new.map(|(place, it)| (place, as_json(it)));
            let about = new.find(|(_, it)| is_unique(it));
            if let (true, Some((place, message))) = (self.bears_grudges, about) {
                self.grudges.push(Grudge {
                    model: self.kind.name.clone(),
                    message,
                    is_new: last_answer.is_none_or(|last| place > last),
                    is_known: false,
                });
            }
            return self.refuse(size);
        }
        self.reply(size, request)
    }

    /// What comes of a request that only keeps the conversation in the cache.
    pub fn keep(&mut self, request: &ModelRequest) -> Result<Usage, ModelErrorKind> {
        let input = self.tokens(request);
        let found = Usage {
            input,
            cache_read: input,
            output: 1,
            ..Usage::default()
        };
        match self.rng.below(12) {
            _ if self.calm => Ok(found),
            0 => Err(ModelErrorKind::Connection),
            1 => Err(ModelErrorKind::RateLimited),
            2 => Ok(Usage {
                cache_read: 0,
                cache_write: input,
                ..found
            }),
            3 if self.rng.percent(20) => Err(ModelErrorKind::Rejected),
            _ => Ok(found),
        }
    }

    fn refuse(&mut self, size: u64) -> Stream {
        let mut parts = vec![AssistantPart::Text("I can't help with that.".into())];
        match self.rng.below(4) {
            0 => parts.clear(),
            1 => parts.push(self.call()),
            // If this has to make way, nobody hears how it would have ended.
            2 => parts.insert(0, AssistantPart::Thinking("I won't do that.".into())),
            _ => {}
        }
        self.stream(parts, StopReason::Refusal, size)
    }

    /// The host has saved this.
    pub fn reply_arrived(&mut self, reply: &AssistantMessage) {
        let model = &reply.model;
        let is_same = self.refused.as_ref() == Some(model);
        if reply.stop != StopReason::Refusal {
            // Nobody knows how one that has made way would have ended.
            self.refused
                .take_if(|_| is_same && !reply.stop.is_made_way());
            return;
        }
        // Nobody asks it once more if the user has chosen another one by then.
        self.refuses_again &= self.chosen == *model;
        self.others_are_forgotten(model);
        self.refused = Some(model.clone());
        for grudge in &mut self.grudges {
            // If it had refused something before, the host takes that for the reason.
            grudge.is_known |= !is_same && grudge.is_new && grudge.model == *model;
        }
    }

    /// The host has begun a fresh stretch. The model that's chosen doesn't get what it has refused. But what
    /// others have refused is still there.
    pub fn stretch_began(&mut self) {
        self.refused = None;
        self.others_are_forgotten(&self.chosen.clone());
    }

    /// The host only remembers the last refusal.
    fn others_are_forgotten(&mut self, model: &str) {
        let others = self.grudges.iter_mut().filter(|it| it.model != model);
        others.for_each(|grudge| grudge.is_known = false);
    }

    fn fail(&mut self, kind: ModelErrorKind, pieces: u64, retry_after: Option<u64>) -> Stream {
        let pieces = (0..pieces).map(|_| {
            let event = match self.rng.below(4) {
                0 => ReplyEvent::Thinking("hm ".into()),
                1 => ReplyEvent::ToolCallStarted {
                    id: "call_0".into(),
                    name: "shell".into(),
                },
                _ => ReplyEvent::Text("la ".into()),
            };
            (self.rng.below(50), event)
        });
        let pieces = pieces.collect();
        let error = ModelError {
            kind,
            message: format!("{kind:?}"),
            retry_after: retry_after.map(Duration::from_secs),
        };
        Stream {
            pieces,
            failure: Some((self.rng.below(2_000), error)),
            borders: Vec::new(),
        }
    }

    fn summary(&mut self, size: u64) -> Stream {
        let text = |text: &str| vec![AssistantPart::Text(text.into())];
        let (parts, stop) = match self.rng.below(10) {
            0 => (Vec::new(), StopReason::EndTurn),
            1 => (vec![self.call()], StopReason::EndTurn),
            2 => (text(HALF_A_SUMMARY), StopReason::Refusal),
            _ => (text("In short: it works."), StopReason::EndTurn),
        };
        self.stream(parts, stop, size)
    }

    fn reply(&mut self, size: u64, request: &ModelRequest) -> Stream {
        let waits = request.history.last().is_some_and(|it| goes_on(it));
        let calls = match self.rng.below(100) {
            _ if self.calm && self.rng.percent(80) => 0,
            _ if waits && self.rng.percent(80) => 0,
            number if number < self.kinds.done() => 0,
            ..75 => 1,
            75..85 => 2,
            // With more, a single step could be too large for the smallest of the known ones.
            _ if self.kinds.are_known => 3 + self.rng.below(4),
            _ => 3 + self.rng.below(6),
        };
        let mut parts = Vec::new();
        for _ in 0..self.rng.below(3) {
            let longest = if self.kinds.are_known { 250 } else { 1_500 };
            let length = self.rng.pick(&[3, 40, 40, 40, longest]);
            let text: String = (0..length)
                .map(|_| self.rng.pick(&['a', 'é', ' ']))
                .collect();
            parts.push(match self.rng.below(3) {
                0 => AssistantPart::Thinking(text),
                _ => AssistantPart::Text(text),
            });
        }
        // What it does because of this prompt. The checks look for these words.
        if self.rng.percent(30) {
            let steps = request.history.len();
            parts.push(AssistantPart::Text(format!("After {steps} messages.")));
        }
        for _ in 0..calls {
            parts.push(self.call());
        }
        let is_cut_off = !self.calm && self.rng.percent(self.cut_off);
        let stop = match self.rng.below(100) {
            _ if is_cut_off => StopReason::OutputLimit,
            0..2 => StopReason::Other("pause".into()),
            2..10 if calls == 0 => StopReason::Other("tool_use".into()),
            _ if calls > 0 => StopReason::ToolCalls,
            _ => StopReason::EndTurn,
        };
        self.stream(parts, stop, size)
    }

    /// The arguments say what the tool is going to do.
    fn call(&mut self) -> AssistantPart {
        self.calls += 1;
        let repeats = self.rng.percent(35);
        if let (true, Some((name, arguments))) = (repeats, &self.last_call) {
            return tool_call(name, arguments);
        }
        let name = match self.rng.below(100) {
            0..3 => "fly",
            3..40 => "read",
            40..80 => "shell",
            _ => "edit",
        };
        let trouble = !self.calm;
        let mut arguments = json!({
            "n": self.calls,
            "ms": self.rng.pick(&[0, 5, 50, 500, 3_000]),
            "size": self.rng.pick(self.kinds.outputs()),
            "read": name == "read" || self.rng.percent(10),
            "fail": trouble && self.rng.percent(25),
            "bad": trouble && self.rng.percent(4),
            "ask": self.rng.percent(12),
            "file": self.rng.percent(self.kinds.files).then(|| kind_of_file(&mut self.rng)),
            // The largest one is more than some servers take.
            "bytes": self.rng.pick(&[50, 1_000, 3_000, 9_000]) * 1_000,
            "stubborn": trouble && self.rng.percent(10),
        });
        if name == "shell" {
            // With known models, there's mostly something else to do by then.
            let waits = self.kinds.slow == Some(Slow::Tasks);
            let often = if self.kinds.are_known && !waits {
                20
            } else {
                80
            };
            if self.rng.percent(often) {
                let kinds = ["task", "task", "server"];
                arguments["background"] = self.rng.pick(&kinds).into();
                let long = if waits { 1_500_000 } else { 20_000 };
                let more = [0, 3_000, long, long, 60_000, FOREVER];
                let more = self.rng.pick(&more);
                arguments["more"] = more.into();
            } else if self.rng.percent(30) {
                let times = match self.kinds.slow {
                    Some(Slow::Commands) => [20_000, 280_000, 1_500_000],
                    _ => [20_000; 3],
                };
                arguments["ms"] = self.rng.pick(&times).into();
            }
            arguments["lets_go"] = self.rng.percent(80).into();
        }
        let mut arguments = arguments.to_string();
        if trouble && self.rng.percent(3) {
            arguments.truncate(arguments.len() / 2);
        }
        self.last_call = Some((name.into(), arguments.clone()));
        tool_call(name, &arguments)
    }

    fn stream(&mut self, parts: Vec<AssistantPart>, stop: StopReason, size: u64) -> Stream {
        let mut pieces = Vec::new();
        let as_it_is = self.rng.percent(90);
        // Some providers send nothing but the end, and some send something else first.
        let streams = self.rng.percent(90);
        let can_make_way = self.rng.percent(80);
        // Some take their time, so that a lot can happen until they're done.
        let longest = if self.rng.percent(10) { 3_000 } else { 30 };
        let mut borders = Vec::new();
        for (number, part) in parts.iter().enumerate().filter(|_| streams) {
            let mut push = |rng: &mut Rng, event| pieces.push((rng.below(longest), event));
            match part {
                AssistantPart::Text(text) | AssistantPart::Thinking(text) => {
                    let is_text = matches!(part, AssistantPart::Text(_));
                    for chunk in chunks(text, &mut self.rng) {
                        let chunk = if as_it_is {
                            chunk
                        } else {
                            chunk.to_uppercase()
                        };
                        let event = match is_text {
                            true => ReplyEvent::Text(chunk),
                            false => ReplyEvent::Thinking(chunk),
                        };
                        push(&mut self.rng, event);
                    }
                }
                AssistantPart::ToolCall(call) => {
                    let (id, name) = (call.id.clone(), call.name.clone());
                    push(&mut self.rng, ReplyEvent::ToolCallStarted { id, name });
                    for json in chunks(&call.arguments, &mut self.rng) {
                        let id = call.id.clone();
                        push(&mut self.rng, ReplyEvent::ToolCallArguments { id, json });
                    }
                }
            }
            if can_make_way {
                borders.push((pieces.len(), self.made_way(&parts[..=number], size)));
            }
        }
        let native = self.rng.percent(70).then(|| {
            // Odd on purpose. It has to come back exactly like this.
            let body = format!(
                r#"[ {{"b":1.0,"a":"\u00e9","n":{}}}, "{}"]"#,
                self.rng.below(1_000),
                "z".repeat(self.rng.below(300) as usize)
            );
            NativeReply {
                api: "fake".into(),
                body: Arc::from(RawValue::from_string(body).unwrap()),
            }
        });
        let usage = self.rng.percent(85).then(|| Usage {
            input: size,
            cache_read: self.rng.pick(&[size / 2, size]),
            output: parts.iter().map(part_size).sum::<u64>() * 10 / self.kind.bytes_for_ten_tokens,
            ..Usage::default()
        });
        let reply = AssistantMessage {
            model: self.kind.name.clone(),
            parts,
            native,
            stop,
            usage,
        };
        let finished = ReplyEvent::Finished(Box::new(reply));
        pieces.push((self.rng.below(100), finished));
        if self.kinds.slow == Some(Slow::Thoughts) && self.rng.percent(15) {
            pieces[0].0 += self.rng.pick(&[280_000, 600_000, 1_500_000]);
        }
        Stream {
            pieces,
            failure: None,
            borders,
        }
    }

    /// The reply if it ends after these parts.
    fn made_way(&mut self, parts: &[AssistantPart], size: u64) -> AssistantMessage {
        let native = self.rng.percent(90).then(|| {
            let body = format!(r#"[{{"b":1.0,"sealed":{}}}]"#, self.rng.next());
            NativeReply {
                api: "fake".into(),
                body: Arc::from(RawValue::from_string(body).unwrap()),
            }
        });
        AssistantMessage {
            model: self.kind.name.clone(),
            parts: parts.to_vec(),
            native,
            stop: StopReason::made_way(),
            // Not even the size of the request is always known.
            usage: self.rng.percent(80).then(|| Usage {
                input: size,
                output: parts.iter().map(part_size).sum(),
                ..Usage::default()
            }),
        }
    }
}

/// In milliseconds. Every server that can hear has this limit, and the host knows it.
const MOST_SOUND: u64 = 23 * 60_000;

/// What a tool or a user can come up with. Mostly, a server takes it.
fn kind_of_file(rng: &mut Rng) -> &'static str {
    match rng.percent(7) {
        true => rng.pick(&["broken image", "broken recording"]),
        false => rng.pick(&["image", "recording"]),
    }
}

/// How the names of those begin that no server takes, although nobody has noticed that before.
const BROKEN: &str = "bad";

/// `number` tells them apart, mostly already at the start of the ID. The end says how many bytes it has.
fn file(what: &str, number: u64, bytes: u64) -> Part {
    let start = match what.starts_with("broken") {
        true => BROKEN,
        false => "a11",
    };
    let first = number & 0xfffff;
    let blob = BlobId(format!("{start}{first:05x}{number:040x}{bytes:016x}"));
    match what.ends_with("recording") {
        // As many tokens as an image.
        true => Part::File {
            blob,
            media_type: "audio/ogg".into(),
            millis: Some(60_000),
        },
        false => Part::Image {
            blob,
            media_type: "image/png".into(),
        },
    }
}

pub fn size_of(blob: &BlobId) -> Option<u64> {
    u64::from_str_radix(blob.0.get(48..)?, 16).ok()
}

pub fn some_file(rng: &mut Rng) -> Part {
    let what = kind_of_file(rng);
    file(what, rng.next(), 1_000 * rng.pick(&[50, 1_000]))
}
/// The replies that have made way since the last complete one, if this model gets them back as they came.
fn made_way<'a>(history: &'a [Arc<Message>], model: &str) -> Vec<&'a AssistantMessage> {
    let history = history.iter().rev().take_while(|it| !is_answer(it));
    let family = |model: &str| model.split('-').next().map(str::to_owned);
    let replies = history.filter_map(|message| match &**message {
        Message::Assistant(reply) => Some(reply),
        _ => None,
    });
    let gets_it =
        |reply: &&AssistantMessage| reply.native.is_some() && family(&reply.model) == family(model);
    let replies = replies.filter(|reply| reply.stop.is_made_way());
    replies.filter(gets_it).collect()
}

pub const HALF_A_SUMMARY: &str = "To begin with,";

fn as_json(message: &Message) -> String {
    serde_json::to_string(message).unwrap()
}

fn is_answer(message: &Message) -> bool {
    matches!(message, Message::Assistant(reply) if is_complete(&reply.stop))
}

/// The host only looks for a reason after this one.
fn last_answer(history: &[Arc<Message>]) -> Option<usize> {
    history.iter().rposition(|message| match &**message {
        // Something was finished then, and that never goes out.
        Message::Assistant(reply) => is_complete(&reply.stop) || reply.stop.is_made_way(),
        // Neither does a summary.
        Message::User(message) => matches!(
            message.parts.first(),
            Some(Part::Text(text)) if text.starts_with("The conversation became too long")
        ),
        Message::ToolResult(_) => false,
    })
}
/// Whether a reply has ended by itself, and not with a refusal.
pub fn is_complete(stop: &StopReason) -> bool {
    let is_stopped = *stop == StopReason::Other("stopped".into());
    *stop != StopReason::Refusal && !is_stopped && !stop.is_made_way()
}

/// Whether a call has just returned that has left something behind.
fn goes_on(message: &Message) -> bool {
    let Message::ToolResult(result) = message else {
        return false;
    };
    matches!(&result.parts[..], [Part::Text(text), ..] if text.contains(GOES_ON))
}

/// Prompts, outcomes and most of the ends all have their own words.
fn is_unique(message: &str) -> bool {
    let words = [r#""author":"user""#, "outcome-of-", "end-of-"];
    words.iter().any(|words| message.contains(words))
}

fn tool_call(name: &str, arguments: &str) -> AssistantPart {
    AssistantPart::ToolCall(ToolCall {
        id: "call_0".into(),
        name: name.into(),
        arguments: arguments.into(),
    })
}

fn chunks(text: &str, rng: &mut Rng) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let size = 1 + rng.below(1 + chars.len() as u64 / 2) as usize;
    chars.chunks(size).map(|it| it.iter().collect()).collect()
}

fn part_size(part: &AssistantPart) -> u64 {
    let bytes = match part {
        AssistantPart::Text(text) | AssistantPart::Thinking(text) => text.len(),
        AssistantPart::ToolCall(call) => call.arguments.len(),
    };
    bytes as u64
}

/// In bytes.
fn size(request: &ModelRequest) -> u64 {
    let parts = |parts: &[Part]| -> u64 {
        let sizes = parts.iter().map(|part| match part {
            Part::Text(text) => text.len() as u64,
            Part::Image { .. } | Part::File { .. } => 3_000,
        });
        sizes.sum()
    };
    let history = request.history.iter().map(|message| match &**message {
        Message::User(message) => parts(&message.parts),
        Message::ToolResult(result) => parts(&result.parts),
        // Servers don't get the readable form of the thinking.
        Message::Assistant(reply) => {
            let parts = reply.parts.iter();
            let parts = parts.filter(|part| !matches!(part, AssistantPart::Thinking(_)));
            parts.map(part_size).sum()
        }
    });
    history.sum::<u64>() + 300
}

/// The same for two requests that only differ in their number.
pub fn whole(request: &ModelRequest) -> String {
    let messages = request.history.iter().map(|it| as_json(it));
    let start = format!(
        "{}\n{:?}\n{}",
        request.model, request.effort, request.system
    );
    std::iter::once(start)
        .chain(messages)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn is_summary(request: &ModelRequest) -> bool {
    let last = request.history.last().map(|message| &**message);
    matches!(last, Some(Message::User(note))
        if note.author == Author::Sepulkit
            && matches!(&note.parts[..], [Part::Text(text)] if text.contains("Write a summary")))
}

pub fn flag(work: &Work, name: &str) -> bool {
    work.arguments[name] == true
}

pub fn check(work: &Work) -> Result<CallCheck, String> {
    if flag(work, "bad") {
        return Err("That can't work.".into());
    }
    Ok(CallCheck {
        title: format!("{} number {}", work.tool, work.arguments["n"]),
        read_only: flag(work, "read"),
        needs_approval: flag(work, "ask").then(|| "It's dangerous.".into()),
        details: Default::default(),
    })
}

/// In milliseconds. That's longer than any run.
const FOREVER: u64 = 100_000_000;

/// How long the tool works.
pub fn time_of(work: &Work) -> u64 {
    let time = |name: &str| work.arguments[name].as_u64().unwrap_or(0);
    time("ms") + time("more")
}

/// When the call returns, although the rest goes on. `None` if it was over before that.
pub fn lets_go_after(work: &Work) -> Option<(u64, Background)> {
    let kind = match work.arguments["background"].as_str()? {
        "server" => Background::Server,
        _ => Background::Task,
    };
    let after = work.arguments["ms"].as_u64().unwrap_or(0);
    (after < time_of(work)).then_some((after, kind))
}

const GOES_ON: &str = "and the rest goes on";

pub fn let_go(work: &Work, kind: Background) -> ToolOutcome {
    ToolOutcome {
        parts: vec![Part::Text(format!("{}, {GOES_ON}", words_of(work)))],
        is_error: false,
        background: Some(kind),
        ..outcome(work, true)
    }
}

/// How that ends.
pub fn end(work: &Work, is_partial: bool) -> ToolOutcome {
    let how = if is_partial { "stopped" } else { "done" };
    ToolOutcome {
        parts: vec![Part::Text(format!("end-of-{} {how}", work.call))],
        state: None,
        ..outcome(work, is_partial)
    }
}

/// Every outcome has its own words, so that the checks can find it again.
pub fn outcome(work: &Work, is_partial: bool) -> ToolOutcome {
    let size = work.arguments["size"].as_u64().unwrap_or(0) as usize;
    let mut parts = vec![Part::Text(format!(
        "{} {}{}",
        words_of(work),
        if is_partial { "only half of it " } else { "" },
        "x".repeat(size)
    ))];
    if let Some(what) = work.arguments["file"].as_str() {
        let bytes = work.arguments["bytes"].as_u64().unwrap();
        parts.push(file(what, work.call.0.as_u128() as u64, bytes));
    }
    let count = match &work.state {
        Some(state) => state["count"].as_u64().unwrap() + 1,
        None => 1,
    };
    ToolOutcome {
        parts,
        is_error: flag(work, "fail"),
        details: json!({"exit_code": 0, "diff": "d".repeat(size / 4)}),
        state: (!flag(work, "read")).then(|| json!({ "count": count })),
        ..ToolOutcome::default()
    }
}

pub fn images(request: &ModelRequest) -> impl Iterator<Item = &BlobId> {
    let parts = request.history.iter().flat_map(|message| match &**message {
        Message::User(message) => &message.parts[..],
        Message::ToolResult(result) => &result.parts,
        Message::Assistant(_) => &[],
    });
    parts.filter_map(Part::blob)
}

pub fn picture() -> Picture {
    Picture {
        name: "A picture".into(),
        blob: Some(BlobId("cd".repeat(32))),
        media_type: "image/png".into(),
        size: None,
        millis: None,
    }
}

pub fn words_of(work: &Work) -> String {
    format!("outcome-of-{}", work.call)
}
