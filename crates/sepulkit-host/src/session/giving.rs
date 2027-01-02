//! When the user has to agree that an agent gives work to another one, or to a model of another company.
//!
//! Where they're asked before a call, an agent could let another one do it where nothing asks them. So a
//! prompt for that one needs a yes, and the question says why. The same goes for an automation that works
//! there, see [`Check`](crate::automations::Check).
//!
//! An agent that it starts itself gets the same rights as it has, so that's no way around anything. And
//! whatever it lets go on that was there before, such as a waiting prompt or a turn that has failed, needs
//! no yes either: it can't say what that is.
//!
//! An agent also stays with the company that its own model is from, and so does everything that it starts. Another
//! one would get to read what's going on here, and wants money of its own for it. If the user has chosen such
//! a model for a session themselves, a prompt for that one needs no yes because of that.

use std::sync::Arc;

use sepulkit_core::id::SessionId;
use sepulkit_link::{
    sources::fitting,
    work::{Models, UNKNOWN, Whom, Work},
};
use sepulkit_tools::WorkCall;
use tokio::sync::oneshot;

use super::{
    Job,
    allow_all::{Called, There},
};
use crate::{host::Host, sources::origin};

/// A model that a command chooses.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Chosen {
    /// What it's called, and the ID of its source. `None` is Copilot.
    This(String, Option<String>),
    /// Only running the command would tell.
    Unclear,
}

/// Only what Sepulkit says itself has no marks.
pub fn quote(text: &str) -> String {
    format!("`{}`", text.replace('`', "'"))
}

impl Host {
    /// Why they have to agree to this. `None` if they don't. Blocks.
    pub fn why_ask_for_work(self: &Arc<Self>, call: &WorkCall) -> Option<String> {
        let own = |session: SessionId| self.find_called(&session.to_string());
        let (agent, models) = (
            Work::read(call.arguments, call.input),
            Models::read(call.arguments, call.input),
        );
        if agent.is_none() && models.is_none()
            || call
                .session
                .is_some_and(|session| own(session).there == There::AllowsAll)
        {
            return None;
        }
        let of_agent = agent.and_then(|work| self.why_ask_for_agent(call, work));
        let of_models = models.and_then(|Models { on, names }| {
            let is_elsewhere = on.is_some() || call.is_remote;
            let mut names = names.iter();
            names.find_map(|name| self.why_ask_for_model(call.session, name, is_elsewhere))
        });
        let reasons: Vec<String> = of_agent.into_iter().chain(of_models).collect();
        (!reasons.is_empty()).then(|| reasons.join(" "))
    }

    fn why_ask_for_agent(&self, call: &WorkCall, Work { on, whom }: Work) -> Option<String> {
        // Only the host there knows what's allowed.
        let device = on.map(|on| quote(&on));
        let device = device.or_else(|| call.is_remote.then(|| "another computer".into()));
        let called = match &whom {
            _ if device.is_some() => Called::default(),
            Whom::Of(session) => self.find_called(session),
            Whom::New(Some(id)) if id.contains(UNKNOWN) => self.find_called(id),
            Whom::New(id) => {
                let known = id.as_ref().and_then(|id| self.find_exactly(id));
                known.unwrap_or_else(|| Called {
                    there: match call.session {
                        Some(_) => There::Asks,
                        None => self.in_new(),
                    },
                    title: None,
                })
            }
        };
        why_ask(&whom, device.as_deref(), &called)
    }

    /// Why they have to agree to the model with this name, for somebody in this session. Blocks.
    pub fn why_ask_for_model(
        self: &Arc<Self>,
        session: Option<SessionId>,
        name: &str,
        is_elsewhere: bool,
    ) -> Option<String> {
        let chosen = self.find_chosen(name, is_elsewhere)?;
        let own = self.model_of_agent(session);
        let own = own.as_deref().and_then(origin);
        why_ask_for(&chosen, own, session.is_some(), &|source| {
            self.name_of_source(source)
        })
    }

    /// Whether the model with this name takes dollars, and not credits of Copilot. Without a name, it's about what
    /// somebody in this session would start. Blocks.
    pub fn is_in_dollars(self: &Arc<Self>, session: Option<SessionId>, name: Option<&str>) -> bool {
        match name {
            _ if !self.sources.has_others() => false,
            Some(name) => {
                let chosen = self.find_chosen(name, false);
                matches!(chosen, Some(Chosen::This(_, Some(_))))
            }
            None => {
                let own = self.model_of_agent(session);
                own.is_some_and(|own| origin(&own).is_some())
            }
        }
    }

    /// `None` if there's no such model, or if there's only one source. Then it doesn't matter.
    fn find_chosen(&self, name: &str, is_elsewhere: bool) -> Option<Chosen> {
        if !is_elsewhere && !self.sources.has_others() {
            return None;
        }
        if name.contains(UNKNOWN) {
            return Some(Chosen::Unclear);
        }
        let this = |name: &str, id: &str| Chosen::This(quote(name), origin(id).map(str::to_owned));
        if is_elsewhere {
            // Only the host there knows which ones it has. But what isn't from Copilot says so.
            return Some(this(name, name));
        }
        let memory = self.remembered.get();
        let all: Vec<_> = memory.all_models().collect();
        let sources = self.sources.ids();
        let mut name = name;
        loop {
            let found = fitting(&all, |info| (&info.id, &info.name), &sources, name);
            if let [only] = found[..] {
                return Some(this(&only.name, &only.id));
            }
            // What comes after a colon isn't a part of its name.
            name = name.rsplit_once(':')?.0;
        }
    }

    /// Without a session, it's the one for new ones.
    fn model_of_agent(self: &Arc<Self>, session: Option<SessionId>) -> Option<String> {
        let of_session = session.and_then(|session| {
            let (answer, about) = oneshot::channel();
            self.sessions.send(self, session, Job::About(None, answer));
            Some(about.blocking_recv().ok()?.ok()?.model)
        });
        of_session.or_else(|| Some(self.remembered.get().next_model()?.model))
    }

    fn name_of_source(&self, source: Option<&str>) -> String {
        let all = self.sources.all();
        let known = all.iter().find(|it| it.id.as_deref() == source);
        let known = known.map(|source| source.name.clone());
        let offered = || {
            let offered = self
                .offers
                .iter()
                .find(|it| Some(it.id.as_str()) == source)?;
            Some(offered.name.clone())
        };
        let known = known.or_else(offered);
        known.unwrap_or_else(|| "another company".into())
    }
}

/// `own` is the source of the agent's own model. Without an agent, it's the one of the user's usual model.
fn why_ask_for(
    chosen: &Chosen,
    own: Option<&str>,
    is_agent: bool,
    name_of: &dyn Fn(Option<&str>) -> String,
) -> Option<String> {
    let whose = match is_agent {
        true => "the model of this agent",
        false => "your usual model",
    };
    let of_own = name_of(own);
    match chosen {
        Chosen::This(_, source) if source.as_deref() == own => None,
        Chosen::This(model, source) => Some(format!(
            "This uses {model} from {}, and {whose} is from {of_own}. So another company gets to read \
             this, and you pay for it there.",
            name_of(source.as_deref())
        )),
        Chosen::Unclear => Some(format!(
            "Only running this tells which model it uses. If that isn't from {of_own} like {whose}, another \
             company gets to read this, and you pay for it there."
        )),
    }
}

fn why_ask(whom: &Whom, device: Option<&str>, called: &Called) -> Option<String> {
    let warning = called.there.warning()?;
    let does = match (whom, device, &called.title) {
        (Whom::New(_), Some(device), _) => format!("This starts an agent on {device}."),
        (Whom::Of(_), Some(device), _) => format!("This sends a prompt to an agent on {device}."),
        (_, None, Some(title)) => format!("This sends a prompt to the agent of {}.", quote(title)),
        (Whom::New(None), None, None) => "This starts an agent.".into(),
        (_, None, None) => "This sends a prompt to another agent.".into(),
    };
    Some(format!("{does} {warning}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_company_needs_a_yes() {
        let name_of = |source: Option<&str>| source.unwrap_or("Copilot").to_owned();
        let this = |source: Option<&str>| Chosen::This("`x`".into(), source.map(str::to_owned));
        for (chosen, own, is_agent, expected) in [
            (this(None), None, true, None),
            (this(Some("a")), Some("a"), true, None),
            (
                this(Some("a")),
                None,
                true,
                Some(
                    "This uses `x` from a, and the model of this agent is from Copilot. So another \
                     company gets to read this, and you pay for it there.",
                ),
            ),
            (
                this(None),
                Some("a"),
                true,
                Some(
                    "This uses `x` from Copilot, and the model of this agent is from a. So another \
                     company gets to read this, and you pay for it there.",
                ),
            ),
            (
                this(Some("b")),
                Some("a"),
                false,
                Some(
                    "This uses `x` from b, and your usual model is from a. So another company gets to \
                     read this, and you pay for it there.",
                ),
            ),
            (
                Chosen::Unclear,
                None,
                true,
                Some(
                    "Only running this tells which model it uses. If that isn't from Copilot like the \
                     model of this agent, another company gets to read this, and you pay for it there.",
                ),
            ),
        ] {
            let why = why_ask_for(&chosen, own, is_agent, &name_of);
            assert_eq!(why.as_deref(), expected, "{chosen:?} {own:?}");
        }
    }

    #[test]
    fn the_question_says_who_gets_it_and_what_counts_there() {
        let called = |there, title: Option<&str>| Called {
            there,
            title: title.map(str::to_owned),
        };
        let free = called(There::AllowsAll, Some("Tidy `up`"));
        let any = Called::default();
        let to = |session: &str| Whom::Of(session.into());
        for (whom, device, called, expected) in [
            (
                to("last"),
                None,
                &free,
                Some(
                    "This sends a prompt to the agent of `Tidy 'up'`. You've allowed everything \
                     there, so nothing asks you while it works.",
                ),
            ),
            (
                Whom::New(Some("tidy".into())),
                None,
                &free,
                Some(
                    "This sends a prompt to the agent of `Tidy 'up'`. You've allowed everything \
                     there, so nothing asks you while it works.",
                ),
            ),
            (
                to("\0"),
                None,
                &any,
                Some(
                    "This sends a prompt to another agent. Sepulkit can't tell whether anything asks \
                     you while it works.",
                ),
            ),
            (
                to("tidy"),
                Some("`server`"),
                &any,
                Some(
                    "This sends a prompt to an agent on `server`. Sepulkit can't tell whether \
                     anything asks you while it works.",
                ),
            ),
            (
                Whom::New(None),
                Some("another computer"),
                &any,
                Some(
                    "This starts an agent on another computer. Sepulkit can't tell whether anything \
                     asks you while it works.",
                ),
            ),
            // An extension has no session of its own, so this one goes by what counts for all.
            (
                Whom::New(None),
                None,
                &called(There::AllowsAll, None),
                Some(
                    "This starts an agent. You've allowed everything there, so nothing asks you \
                     while it works.",
                ),
            ),
            (to("tidy"), None, &called(There::Asks, Some("Tidy")), None),
            (Whom::New(None), None, &called(There::Asks, None), None),
        ] {
            assert_eq!(why_ask(&whom, device, called).as_deref(), expected);
        }
    }
}
