//! How a request says the effort, and that it has changed within the conversation.

use std::{cmp::Ordering, sync::Arc};

use sepulkit_core::message::Message;

use super::{Api, Input};

/// A GPT that shouldn't think at all.
const NONE: Option<&str> = Some("none");

pub(super) struct Efforts<'a> {
    /// For the request as a whole.
    pub whole: Option<&'a str>,
    /// In the order of the conversation.
    pub changes: Vec<Change<'a>>,
    /// Where earlier requests to this model ended that had exactly what this one starts with: the
    /// first message that they didn't have. So the server may have everything before it in its
    /// cache. At most two.
    pub ends: Vec<usize>,
}

/// A new effort from a certain point of the conversation on.
#[derive(Clone, Copy)]
pub(super) struct Change<'a> {
    /// The index of the first message that comes after it.
    pub from: usize,
    /// Whether there's one before the next reply.
    pub has_input: bool,
    pub effort: &'a str,
    /// Compared with the one before.
    pub order: Ordering,
}

/// One or more requests to this model in a row, all with the same effort.
struct Requests<'a> {
    /// The first message that was new.
    from: usize,
    /// The first one that the last of them didn't have, apart from its reply.
    until: usize,
    effort: Option<&'a str>,
}

impl<'a> Input<'a> {
    /// A server only finds the conversation in its cache if the effort of the whole request is the
    /// same as before. So that one stays as it was for the first request to this model, and every
    /// other one is said where it began to count. Models that don't know this get the current
    /// effort for the whole request. Then only requests with the same effort are of any use.
    pub(super) fn efforts(&self) -> Efforts<'a> {
        let now = self.offered(&self.request.effort);
        if let (None, Some(effort)) = (now, &self.request.effort) {
            tracing::warn!(
                model = self.request.model,
                effort,
                "unknown effort left out"
            );
        }
        let own = self.own_requests(now);
        let fits = self.fits(&own);
        let fitting = own.iter().zip(&fits).filter(|(_, fits)| **fits);
        let fitting: Vec<_> = fitting.map(|(own, _)| (own.from, own.effort)).collect();
        let whole = fitting.first().map_or(now, |(_, effort)| *effort);
        Efforts {
            whole,
            changes: self.changes(whole, &fitting),
            ends: self.ends(&own, &fits),
        }
    }

    /// The effort, if the model still offers it.
    fn offered(&self, effort: &'a Option<String>) -> Option<&'a str> {
        let mut offers = self.model.info.efforts.iter();
        effort
            .as_deref()
            .filter(|effort| offers.any(|offer| offer == effort))
    }

    /// All requests to this model. The last ones have the current effort.
    fn own_requests(&self, now: Option<&'a str>) -> Vec<Requests<'a>> {
        let request = self.request;
        let end = request.history.len();
        let mut own = Vec::new();
        for (number, asked) in request.asked.iter().enumerate() {
            if asked.model == request.model {
                let next = request.asked.get(number + 1);
                own.push(Requests {
                    from: asked.from,
                    until: next.map_or(end, |next| next.from),
                    effort: self.offered(&asked.effort),
                });
            }
        }
        if own.last().is_none_or(|last| last.effort != now) {
            own.push(Requests {
                from: end,
                until: end,
                effort: now,
            });
        }
        own
    }

    /// With which of them this request can start.
    ///
    /// Once a GPT was told not to think at all, a higher effort doesn't reliably make it think
    /// again. So this is only said as long as it counts. After that, the server has to read the
    /// part since then again.
    fn fits(&self, own: &[Requests]) -> Vec<bool> {
        let default = self.model.default_effort.as_deref();
        let has_names = default.is_some() || own.iter().all(|own| own.effort.is_some());
        if !self.can_change_effort() || !has_names {
            let now = own.last().and_then(|last| last.effort);
            return own.iter().map(|own| own.effort == now).collect();
        }
        let thinks = |own: &Requests| own.effort.or(default) != NONE;
        let last_thinking = own.iter().rposition(thinks);
        let fits = |(number, own): (usize, &Requests)| thinks(own) || Some(number) > last_thinking;
        own.iter().enumerate().map(fits).collect()
    }

    /// What to say, from which message on each effort has counted.
    fn changes(
        &self,
        whole: Option<&'a str>,
        efforts: &[(usize, Option<&'a str>)],
    ) -> Vec<Change<'a>> {
        let mut said = vec![(0, whole)];
        for (from, effort) in efforts {
            if said.len() > 1 && self.is_one_place(said[said.len() - 1].0, *from) {
                said.pop();
            }
            if said[said.len() - 1].1 != *effort {
                said.push((*from, *effort));
            }
        }
        let default = self.model.default_effort.as_deref();
        let offers = &self.model.info.efforts;
        let rank = |effort: &str| offers.iter().position(|offer| offer == effort);
        let change = |efforts: &[(usize, Option<&'a str>)]| {
            let [(_, last), (from, effort)] = [efforts[0], efforts[1]];
            let (last, effort) = (last.or(default)?, effort.or(default)?);
            let next = self.request.history.get(from);
            Some(Change {
                from,
                has_input: next.is_some_and(|message| !is_reply(message)),
                effort,
                order: rank(effort).cmp(&rank(last)),
            })
        };
        said.windows(2).filter_map(change).collect()
    }

    /// See [`Efforts::ends`].
    fn ends(&self, own: &[Requests], fits: &[bool]) -> Vec<usize> {
        let model = &self.request.model;
        let is_known = |(index, message): (usize, &Arc<Message>)| {
            let is_own = matches!(&**message, Message::Assistant(reply) if reply.model == *model);
            // A conversation from an older version doesn't say how it began.
            let number = own.iter().rposition(|own| own.from <= index);
            is_own && fits[number.unwrap_or(0)]
        };
        let history = self.request.history.iter();
        let last_reply = history.enumerate().rposition(is_known);
        // If the last request before a switch was stopped, there's no reply. It may also have
        // failed before the server knew it, so the one before is still worth a look.
        let last_switch = (0..own.len() - 1).rev().find(|number| fits[*number]);
        let last_switch = last_switch.map(|number| own[number].until);
        let is_stopped = |until: &usize| last_reply.is_none_or(|reply| *until > reply + 1);
        let stopped = last_switch.filter(is_stopped);
        last_reply.into_iter().chain(stopped).collect()
    }
    /// Whether two changes come before the same message, so that only the second one counts. Claude
    /// gets both behind what the user has said until the next reply.
    fn is_one_place(&self, first: usize, second: usize) -> bool {
        let history = &self.request.history;
        let mut between = history.iter().take(second).skip(first);
        match self.model.endpoint.api {
            Api::Messages => !between.any(is_reply),
            _ => first == second,
        }
    }
}

impl Change<'_> {
    /// For the model, if nothing else would come behind the change. It also says what the new
    /// effort means. Without that, Haiku 5.5 hardly changes how much it thinks before the next
    /// prompt.
    pub fn explain(&self) -> String {
        let (change, advice) = match self.order {
            Ordering::Greater => ("raised", "Think longer and more thoroughly from now on"),
            Ordering::Less => ("lowered", "Think less from now on"),
            Ordering::Equal => ("set", "It counts from now on"),
        };
        format!(
            "The user has {change} your effort to {}. {advice}, also between tool calls. Go on \
             with what you were doing.",
            self.effort
        )
    }
}

pub(super) fn is_reply(message: &Arc<Message>) -> bool {
    matches!(**message, Message::Assistant(_))
}
