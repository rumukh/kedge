//! Which of the things that a host says are worth a notification, and which of those a ring.
//!
//! Each reason rings once. What has rung is on the disk, because Android ends the app whenever it
//! likes. After that, the host says everything again, and nobody wants to hear all of it again.

use std::collections::BTreeMap;

use ahp_types::common::Uri;
use sepulkit_link::attention::{Attention, MOST_NEEDS, Need, NeedKind};
use sepulkit_transcript::{
    markdown::{Markdown, Marker},
    safe,
    want::Want,
};
use serde::{Deserialize, Serialize};

/// So many sessions are remembered that need nobody at the moment. The user can mark one as unread,
/// or bring it back from the archive, and that's not a reason to ring.
const MOST_QUIET: usize = 200;

/// What the user has heard of a device.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Heard {
    /// Whether the device has ever said what needs the user. What was there before isn't news.
    is_known: bool,
    sessions: BTreeMap<Uri, Known>,
}

/// What the user has heard of a session the last time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Known {
    /// See [`Need::id`].
    id: String,
    at: String,
    /// Whether there's a notification.
    is_shown: bool,
}

/// What the user does with a session at the moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eyes {
    /// Something else.
    Elsewhere,
    /// They see on the screen that it needs them.
    There,
    /// They've given an answer, and it's still on its way.
    Answered,
}

#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// There should be a notification for this. It comes each time as long as that's so.
    Shown {
        need: Need,
        /// It's new, and it's the most urgent of those that are.
        rings: bool,
    },
    /// This one isn't true any more.
    Over(Uri),
}

impl Heard {
    /// Takes over what a device says.
    pub fn take(&mut self, attention: &Attention, eyes: impl Fn(&Need) -> Eyes) -> Vec<News> {
        if !self.is_known && !attention.is_complete {
            return Vec::new();
        }
        let is_first = !std::mem::replace(&mut self.is_known, true);
        // Twenty rings at once don't say more than one.
        let mut can_ring = true;
        let mut news = Vec::new();
        for need in &attention.needs {
            let eyes = eyes(need);
            if eyes == Eyes::Answered {
                continue;
            }
            let known = self.sessions.get(&need.session);
            let was_shown = known.is_some_and(|known| known.is_shown);
            let is_new = !is_first && known.is_none_or(|known| known.id != need.id);
            let is_shown = eyes == Eyes::Elsewhere && (is_new || was_shown);
            if is_shown {
                news.push(News::Shown {
                    need: need.clone(),
                    rings: is_new && std::mem::take(&mut can_ring),
                });
            } else if was_shown {
                news.push(News::Over(need.session.clone()));
            }
            let known = Known {
                id: need.id.clone(),
                at: need.at.clone(),
                is_shown,
            };
            self.sessions.insert(need.session.clone(), known);
        }
        // If there are too many, the last ones are missing, and nobody knows what they are.
        if attention.is_complete && attention.needs.len() < MOST_NEEDS {
            let needs = &attention.needs;
            let is_over = |session: &Uri| needs.iter().all(|need| need.session != *session);
            for (session, known) in &mut self.sessions {
                if known.is_shown && is_over(session) {
                    known.is_shown = false;
                    news.push(News::Over(session.clone()));
                }
            }
        }
        self.forget_old_ones();
        news
    }

    fn forget_old_ones(&mut self) {
        let quiet = self.sessions.iter().filter(|(_, known)| !known.is_shown);
        let mut quiet: Vec<(&str, &Uri)> = quiet
            .map(|(session, known)| (known.at.as_str(), session))
            .collect();
        let Some(too_many) = quiet.len().checked_sub(MOST_QUIET).filter(|it| *it > 0) else {
            return;
        };
        quiet.sort_unstable();
        quiet.truncate(too_many);
        let old: Vec<Uri> = quiet.into_iter().map(|(_, it)| it.clone()).collect();
        self.sessions.retain(|session, _| !old.contains(session));
    }

    /// The user has seen it, or doesn't want to. Returns whether there was a notification.
    pub fn put_away(&mut self, session: &str) -> bool {
        let known = self.sessions.get_mut(session);
        known.is_some_and(|known| std::mem::take(&mut known.is_shown))
    }

    /// The user has given an answer. If it doesn't arrive, they have to hear of the question again.
    pub fn forget(&mut self, session: &str) {
        self.sessions.remove(session);
    }

    /// The user's answer is there, and the device only says a bit later that it doesn't need them for this any
    /// more. If the answer has taken long, it may already need them for something else. Returns whether there was
    /// a notification.
    pub fn settle(&mut self, session: &str, answer: &Want, attention: &Attention) -> bool {
        let is_over = |need: &&Need| match answer {
            Want::Approve { call, .. } | Want::Deny { call, .. } => need.id == *call,
            // The device says yes to all others itself.
            Want::ApproveAll { .. } => need.kind == NeedKind::Asks,
            _ => false,
        };
        let mut needs = attention.needs.iter();
        let need = needs.find(|need| need.session == session).filter(is_over);
        let Some(need) = need else { return false };
        let known = Known {
            id: need.id.clone(),
            at: need.at.clone(),
            is_shown: false,
        };
        let before = self.sessions.insert(need.session.clone(), known);
        before.is_some_and(|known| known.is_shown)
    }

    /// The sessions with a notification.
    pub fn shown(&self) -> impl Iterator<Item = &str> {
        let shown = self.sessions.iter().filter(|(_, known)| known.is_shown);
        shown.map(|(session, _)| session.as_str())
    }
}

/// What a notification says.
pub fn words(need: &Need) -> String {
    let mut text = match need.kind {
        NeedKind::Asks | NeedKind::Failed => safe::text(&need.text).trim().to_owned(),
        NeedKind::Done => plain(&need.text),
    };
    if need.is_cut {
        text.push('…');
    }
    match need.kind {
        NeedKind::Asks if text.is_empty() => "The agent needs your answer.".into(),
        NeedKind::Asks => format!("Needs your answer: {text}"),
        NeedKind::Failed if text.is_empty() => "The agent couldn't go on.".into(),
        NeedKind::Failed => format!("Couldn't go on: {text}"),
        NeedKind::Done if text.is_empty() => "The agent is done.".into(),
        NeedKind::Done => text,
    }
}

/// The text of an answer without the marks of Markdown. A notification can't show what they stand
/// for.
fn plain(text: &str) -> String {
    let markdown = Markdown::new(text, true);
    let lines = markdown.blocks().iter().filter_map(|block| {
        let text = block.text()?.text().trim();
        let marker = block.markers.last().map(|marker| match marker {
            Marker::Bullet | Marker::Task { .. } => "• ".to_owned(),
            Marker::Number(number, end) => format!("{number}{end} "),
        });
        (!text.is_empty()).then(|| format!("{}{text}", marker.unwrap_or_default()))
    });
    lines.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need(session: &str, kind: NeedKind, id: &str) -> Need {
        Need {
            session: session.into(),
            title: session.into(),
            kind,
            id: id.into(),
            at: format!("2026-06-10T12:00:00.{id:0>3}Z"),
            text: String::new(),
            is_cut: false,
        }
    }

    fn all(needs: &[Need]) -> Attention {
        Attention {
            needs: needs.to_vec(),
            is_complete: true,
        }
    }

    /// What a phone does that nobody looks at: `a!` rings, `a` is there without a sound, and `-a` goes.
    fn hear(heard: &mut Heard, attention: &Attention) -> String {
        see(heard, attention, |_| Eyes::Elsewhere)
    }

    fn see(heard: &mut Heard, attention: &Attention, eyes: impl Fn(&Need) -> Eyes) -> String {
        // It's always the one from the disk.
        let saved = serde_json::to_string(heard).unwrap();
        *heard = serde_json::from_str(&saved).unwrap();
        let news = heard.take(attention, eyes).into_iter();
        let news = news.map(|news| match news {
            News::Shown { need, rings: true } => format!("{}!", need.session),
            News::Shown { need, .. } => need.session,
            News::Over(session) => format!("-{session}"),
        });
        news.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn each_reason_rings_once() {
        let mut heard = Heard::default();
        let old = need("old", NeedKind::Done, "1");
        let mut coming = all(std::slice::from_ref(&old));
        coming.is_complete = false;
        assert_eq!(hear(&mut heard, &coming), "");
        assert_eq!(hear(&mut heard, &all(std::slice::from_ref(&old))), "");
        assert_eq!(hear(&mut heard, &all(std::slice::from_ref(&old))), "");

        let asks = need("a", NeedKind::Asks, "2");
        let failed = need("b", NeedKind::Failed, "3");
        let both = all(&[asks.clone(), failed.clone(), old.clone()]);
        assert_eq!(hear(&mut heard, &both), "a! b");
        assert_eq!(hear(&mut heard, &both), "a b");
        // A host that has just started doesn't know all of them yet.
        coming.needs = vec![failed.clone()];
        assert_eq!(hear(&mut heard, &coming), "b");
        let done = need("a", NeedKind::Done, "4");
        assert_eq!(hear(&mut heard, &all(&[failed, done, old])), "b a!");
        assert_eq!(hear(&mut heard, &all(&[])), "-a -b");
        // Somebody has marked it as unread.
        let done = need("a", NeedKind::Done, "4");
        assert_eq!(hear(&mut heard, &all(&[done])), "");
    }

    #[test]
    fn what_the_user_has_put_away_stays_away() {
        let mut heard = Heard::default();
        hear(&mut heard, &all(&[]));
        let (a, b) = (
            need("a", NeedKind::Asks, "1"),
            need("b", NeedKind::Done, "2"),
        );
        let both = all(&[a.clone(), b]);
        assert_eq!(hear(&mut heard, &both), "a! b");
        assert!(heard.put_away("a"));
        assert!(!heard.put_away("a"));
        assert_eq!(hear(&mut heard, &both), "b");
        // They see the other one on the screen now.
        assert_eq!(see(&mut heard, &both, |_| Eyes::There), "-b");
        assert_eq!(hear(&mut heard, &both), "");
        let c = need("c", NeedKind::Done, "3");
        assert_eq!(see(&mut heard, &all(&[a, c]), |_| Eyes::There), "");
    }

    #[test]
    fn an_answer_that_gets_lost_is_asked_for_again() {
        let mut heard = Heard::default();
        hear(&mut heard, &all(&[]));
        let asks = all(&[need("a", NeedKind::Asks, "1")]);
        assert_eq!(see(&mut heard, &asks, |_| Eyes::There), "");
        heard.forget("a");
        assert_eq!(see(&mut heard, &asks, |_| Eyes::Answered), "");
        assert_eq!(hear(&mut heard, &asks), "a!");
    }

    #[test]
    fn an_answer_is_only_about_its_own_question() {
        let mut heard = Heard::default();
        hear(&mut heard, &all(&[]));
        let asks = |id| all(&[need("a", NeedKind::Asks, id)]);
        let (turn, call) = (String::from("turn"), String::from("1"));
        assert_eq!(hear(&mut heard, &asks("1")), "a!");
        heard.forget("a");
        let yes = Want::Approve {
            turn: turn.clone(),
            call: call.clone(),
        };
        assert!(!heard.settle("a", &yes, &asks("2")));
        assert_eq!(hear(&mut heard, &asks("2")), "a!");

        assert_eq!(hear(&mut heard, &asks("1")), "a!");
        assert!(heard.settle("a", &yes, &asks("1")));
        assert_eq!(hear(&mut heard, &asks("1")), "");
        let yes_to_all = Want::ApproveAll { turn, call };
        assert!(!heard.settle("a", &yes_to_all, &asks("3")));
        assert_eq!(hear(&mut heard, &asks("3")), "");
    }

    #[test]
    fn a_list_that_is_full_says_nothing_about_the_others() {
        let mut heard = Heard::default();
        hear(&mut heard, &all(&[]));
        let done = need("done", NeedKind::Done, "1");
        assert_eq!(hear(&mut heard, &all(&[done])), "done!");
        let many = (0..MOST_NEEDS).map(|it| need(&format!("n{it:02}"), NeedKind::Asks, "1"));
        let many: Vec<Need> = many.collect();
        let news = hear(&mut heard, &all(&many));
        assert!(news.starts_with("n00! n01 ") && !news.contains("done"));
        assert_eq!(hear(&mut heard, &all(&many[1..])), {
            let rest = many[1..].iter().map(|need| need.session.clone());
            format!("{} -done -n00", rest.collect::<Vec<_>>().join(" "))
        });
    }

    #[test]
    fn it_does_not_remember_everything_forever() {
        let mut heard = Heard::default();
        hear(&mut heard, &all(&[]));
        for number in 0..MOST_QUIET + 50 {
            let id = number.to_string();
            let session = format!("s{number}");
            hear(&mut heard, &all(&[need(&session, NeedKind::Done, &id)]));
        }
        hear(&mut heard, &all(&[]));
        assert_eq!(heard.sessions.len(), MOST_QUIET);
        assert!(heard.sessions.contains_key("s249") && !heard.sessions.contains_key("s49"));
    }

    #[test]
    fn a_notification_can_be_read() {
        let say = |kind, text: &str, is_cut| {
            words(&Need {
                text: text.into(),
                is_cut,
                ..need("a", kind, "1")
            })
        };
        let answer =
            "I've **done** it, see `a.rs`:\n\n1. One\n2. Two\n   - more\n\n```\nlet x\n```";
        assert_eq!(
            say(NeedKind::Done, answer, true),
            "I've done it, see a.rs:\n1. One\n2. Two\n• more\nlet x…"
        );
        assert_eq!(say(NeedKind::Done, " ", false), "The agent is done.");
        assert_eq!(
            say(NeedKind::Asks, "Run `cargo test`", false),
            "Needs your answer: Run `cargo test`"
        );
        assert_eq!(
            say(NeedKind::Failed, "", false),
            "The agent couldn't go on."
        );
        let hidden = say(NeedKind::Asks, "Open \u{202e}txt.exe", false);
        assert!(!hidden.contains('\u{202e}'), "{hidden}");
    }
}
