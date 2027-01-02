//! What has come of [keeping](super::keep) a conversation in the server's cache: whether the next real request
//! still found it there.
//!
//! All of this follows from the records, and only from what servers have said about their requests. So it's also
//! known for what an earlier version has kept.

use super::{Entry, Record, keep::EARLY, state::sent_at};
use crate::{
    message::{Cost, Usage},
    time::Timestamp,
};

/// A time in which nobody asked anything, and the conversation was only kept.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    /// What that has cost. `None` if no server has said it.
    pub cost: Option<Cost>,
    /// When the first request was sent that was only for this.
    first: Timestamp,
    /// How many tokens the last one of them had.
    tokens: u64,
    /// `None` if nobody has asked anything since then.
    pub next: Option<NextRequest>,
}

/// The first real request after such a time.
#[derive(Clone, Debug, PartialEq)]
pub struct NextRequest {
    sent: Timestamp,
    /// `None` if the record doesn't say it.
    pub model: Option<String>,
    /// `None` if its server hasn't said it, for example because the user has stopped the reply.
    pub usage: Option<Usage>,
}

impl Kept {
    /// Whether the next request still found the conversation, and wouldn't have without this. `None` if nobody
    /// knows that, or if there was none yet.
    pub fn has_helped(&self) -> Option<bool> {
        let next = self.next.as_ref()?;
        let found = next.usage?.cache_read;
        // Other sessions begin in the same way, so the start of a long conversation can always be there.
        let is_there = found > 0 && found >= self.tokens / 10 * 9;
        // So soon after the first one, the server would still have had it from before.
        Some(is_there && next.sent > self.first + EARLY)
    }
}

/// Finds these times. It has to see the records from the first [`Record::Refreshed`] on, in their order. Earlier
/// versions haven't saved when such a request was sent, only its end.
#[derive(Debug, Default)]
pub struct TimesKept {
    all: Vec<Kept>,
    /// Since the last request that was only for this, a model has got its first one, or one with another effort or
    /// another beginning.
    is_other: bool,
}

impl TimesKept {
    pub fn see(&mut self, Entry { at, record }: &Entry) {
        // A whole reply says at its end what it has used.
        let (sent, model, usage, is_whole) = match record {
            // If it was for a turn, it's a part of that.
            Record::Refreshed {
                request,
                turn: None,
                usage: Some(usage),
                ..
            } if usage.input > 0 => {
                self.is_other = false;
                return self.keep(sent_at(*request, *at), usage);
            }
            Record::Asked { .. } => {
                self.is_other = true;
                return;
            }
            Record::Replied { request, reply, .. } | Record::CutShort { request, reply, .. } => {
                let model = Some(reply.model.clone());
                let is_cut = matches!(record, Record::CutShort { .. }) || reply.stop.is_made_way();
                (sent_at(*request, *at), model, reply.usage, !is_cut)
            }
            // That's a request as well. Without a summary, there was none for this.
            Record::StretchStarted(stretch) if stretch.summary.is_some() => {
                let model = stretch.carried.model.model.clone();
                (*at, Some(model), stretch.summary, true)
            }
            // Without that, it may not even have reached the server.
            Record::RequestFailed {
                usage: Some(usage), ..
            } => (*at, None, Some(*usage), false),
            _ => return,
        };
        // What any other one has used is an estimate. Only the server that has kept the conversation says at the
        // start of a reply how much of it was still there. If the cost is an estimate, that says nothing: not every
        // server says what it takes.
        let is_said = |usage: &Usage| {
            let is_estimate = usage.cost.is_some_and(|cost| cost.is_estimate);
            usage.input > 0 && (is_whole || !(is_estimate && self.is_other))
        };
        let next = NextRequest {
            sent,
            model,
            usage: usage.filter(is_said),
        };
        if let Some(open) = self.all.last_mut().filter(|it| it.next.is_none()) {
            open.next = Some(next);
        }
    }

    fn keep(&mut self, sent: Timestamp, usage: &Usage) {
        let Some(same) = self.all.last_mut().filter(|last| last.next.is_none()) else {
            self.all.push(Kept {
                cost: usage.cost,
                first: sent,
                tokens: usage.input,
                next: None,
            });
            return;
        };
        same.tokens = usage.input;
        same.cost = match (same.cost, usage.cost) {
            (Some(cost), Some(more)) => Some(cost + more),
            (cost, more) => cost.or(more),
        };
    }

    /// Whether nobody has asked anything since the last one.
    pub fn is_open(&self) -> bool {
        self.all.last().is_some_and(|last| last.next.is_none())
    }

    /// The oldest comes first.
    pub fn all(self) -> Vec<Kept> {
        self.all
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            Carried, Failure, FailureKind, ModelChoice, Stretch, StretchReason, Trust, ids::Ids,
        },
        *,
    };
    use crate::{
        id::RequestId,
        message::{AssistantMessage, StopReason},
    };

    /// Minutes after something.
    fn at(minutes: u64) -> Timestamp {
        Timestamp(1_800_000_000_000 + minutes * 60_000)
    }

    fn request(minutes: u64) -> RequestId {
        Ids::new(minutes).request(at(minutes))
    }

    /// A tenth of a credit for each thousand tokens.
    fn used(input: u64, cache_read: u64) -> Usage {
        Usage {
            input,
            cache_read,
            output: 1,
            cost: Some(Cost::credits(input * 100_000)),
            ..Usage::default()
        }
    }

    fn kept(minutes: u64) -> Entry {
        let (turn, failure) = Default::default();
        let record = Record::Refreshed {
            request: request(minutes),
            turn,
            usage: Some(used(60_000, 60_000)),
            failure,
        };
        let at = at(minutes);
        Entry { at, record }
    }

    fn replied(minutes: u64, usage: Option<Usage>) -> Entry {
        let reply = AssistantMessage {
            model: "claude".into(),
            parts: Vec::new(),
            native: None,
            stop: StopReason::EndTurn,
            usage,
        };
        let (calls, thinking, pictures) = Default::default();
        let record = Record::Replied {
            request: request(minutes),
            reply,
            calls,
            thinking,
            pictures,
        };
        // It takes a while.
        let at = at(minutes + 2);
        Entry { at, record }
    }

    fn made_way(minutes: u64, usage: Option<Usage>) -> Entry {
        let mut entry = replied(minutes, usage);
        if let Record::Replied { reply, .. } = &mut entry.record {
            reply.stop = StopReason::made_way();
        }
        entry
    }

    fn asked(model: &str) -> Entry {
        let (model, effort) = (model.into(), None);
        Entry {
            at: at(0),
            record: Record::Asked { model, effort },
        }
    }

    fn failed(usage: Option<Usage>) -> Entry {
        let failure = Failure {
            kind: FailureKind::Connection,
            message: "No connection.".into(),
        };
        Entry {
            at: at(600),
            record: Record::RequestFailed {
                failure,
                retry_at: None,
                usage,
                bytes: None,
                without_files: false,
                of_another: false,
            },
        }
    }

    /// For each time: what it has cost in tenths of a credit, and whether it has helped.
    fn times(entries: &[Entry]) -> Vec<(u64, Option<bool>)> {
        let mut times = TimesKept::default();
        entries.iter().for_each(|entry| times.see(entry));
        let all = times.all().into_iter();
        all.map(|it| (it.cost.unwrap().nanos / 100_000_000, it.has_helped()))
            .collect()
    }

    #[test]
    fn what_the_next_request_finds_says_whether_it_has_helped() {
        let found = |tokens| Some(used(61_000, tokens));
        let (all, start) = (found(60_000), found(12_000));
        // A short pause, and a night.
        assert_eq!(times(&[kept(57), replied(91, all)]), [(60, Some(true))]);
        let night = [57, 114, 171, 228].map(kept);
        assert_eq!(times(&night), [(240, None)]);
        let morning = [&night[..], &[replied(700, start)]].concat();
        assert_eq!(times(&morning), [(240, Some(false))]);
        // What comes after that changes nothing, and the next time is another one.
        let later = [replied(703, all), kept(760), replied(790, all)];
        let expected = [(240, Some(false)), (60, Some(true))];
        assert_eq!(times(&[&morning[..], &later].concat()), expected);
        // The server would have had it anyway.
        assert_eq!(times(&[kept(57), replied(59, all)]), [(60, Some(false))]);
    }

    #[test]
    fn only_what_a_server_has_said_counts() {
        let (all, nothing) = (Some(used(61_000, 60_000)), Some(used(61_000, 0)));
        let estimate = all.map(|all| Usage {
            cost: all.cost.map(|cost| Cost {
                is_estimate: true,
                ..cost
            }),
            ..all
        });
        for (next, has_helped) in [
            (vec![replied(91, None)], None),
            (vec![replied(91, Some(Usage::default()))], None),
            // Nobody knows whether this one has found its way to the server.
            (vec![failed(None), replied(91, all)], Some(true)),
            (vec![failed(nothing), replied(91, all)], Some(false)),
            // It had to make way, but this server has said it at the start.
            (vec![made_way(91, estimate)], Some(true)),
            (vec![asked("gpt"), made_way(91, estimate)], None),
            (vec![asked("gpt"), replied(91, nothing)], Some(false)),
            // This one only doesn't say what it takes for all of that.
            (vec![asked("claude"), replied(91, estimate)], Some(true)),
        ] {
            let entries = [vec![kept(57)], next].concat();
            assert_eq!(times(&entries), [(60, has_helped)], "{entries:?}");
        }

        // A summary is a request, too.
        for (summary, has_helped) in [(None, None), (all, Some(true)), (nothing, Some(false))] {
            let stretch = Stretch {
                why: StretchReason::Full,
                system: "".into(),
                trust: Trust::new(),
                tools: [].into(),
                history: Vec::new(),
                cleared: 0,
                cleared_images: 0,
                cleared_recordings: 0,
                summary,
                summary_at: None,
                against: Vec::new(),
                sayings: Vec::new(),
                short_cache: false,
                carried: Carried::new(ModelChoice::unknown("claude")),
            };
            let record = Record::StretchStarted(Box::new(stretch));
            let next = Entry { at: at(91), record };
            assert_eq!(times(&[kept(57), next]), [(60, has_helped)]);
        }
    }
}
