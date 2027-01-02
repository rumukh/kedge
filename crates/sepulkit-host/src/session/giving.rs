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
//! a model for a session themselves, a prompt for that one needs no yes because of that. But no agent takes a
//! session, an automation, or all new sessions to another company without one.

use std::sync::Arc;

use ahp_types::state::AutomationEntry;
use sepulkit_core::id::SessionId;
use sepulkit_link::{
    automations::DefinitionExtra,
    sources::fitting,
    work::{Models, UNKNOWN, Whom, Whose, Work},
};
use sepulkit_tools::WorkCall;
use tokio::sync::oneshot;

use super::{
    Job,
    allow_all::{Called, There},
};
use crate::{
    host::Host,
    sources::{origin, source_of_runs},
};

/// A model that a command chooses.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Chosen {
    /// What it's called, and the ID of its source. `None` is Copilot.
    This(String, Option<String>),
    /// Who would know that, in words.
    Unclear(String),
}

/// The model that would be used otherwise.
struct Before {
    /// Whose that is.
    whose: String,
    /// What the company of another one would get to read.
    reads: &'static str,
    company: Company,
}

impl Before {
    /// If something else goes there.
    fn chosen(self) -> Chosen {
        match self.company {
            Company::Of(source) => Chosen::This(self.whose, source),
            Company::Unclear => only_running_tells(),
        }
    }
}

/// Where a model is from.
enum Company {
    /// The ID of its source. `None` is Copilot.
    Of(Option<String>),
    Unclear,
}

impl Company {
    fn of(model: Option<String>) -> Self {
        model.map_or(Self::Unclear, |model| {
            Self::Of(origin(&model).map(str::to_owned))
        })
    }
}

/// The automation that a model is for.
pub enum Automated<'a> {
    New,
    Known(&'a AutomationEntry),
    /// Only the host there knows which ones it has. The device is in marks, and `None` if nobody knows its name.
    Elsewhere {
        device: Option<String>,
        is_new: bool,
    },
}

/// The model with which an automation works.
pub enum Which<'a> {
    /// The one that's called like this.
    Named(&'a str),
    /// The one of the session that's called like this.
    OfSession(&'a str),
    /// The one of the agent that sets it up or changes it.
    OfAgent,
    /// Any one from this source. `None` is Copilot.
    From(Option<String>),
}

/// Whether a name says that the model isn't one of Copilot's. Who that is can be somebody else on each device: where
/// there's only OpenRouter, it's also the one for `anthropic/opus`.
fn is_from_others(name: &str) -> bool {
    origin(name).is_some()
}

/// Only the host there knows which models it has.
fn unclear(device: Option<String>) -> Chosen {
    let device = device.unwrap_or_else(|| "that computer".into());
    Chosen::Unclear(format!("Only {device} knows"))
}

fn only_running_tells() -> Chosen {
    Chosen::Unclear("Only running this tells".into())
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
        let is_asked = of_agent.is_some();
        let of_models = models.and_then(|it| self.why_ask_for_models(call, &it, is_asked));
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
                    ..Called::default()
                })
            }
        };
        why_ask(&whom, device.as_deref(), &called)
    }

    /// `is_asked` if they have to agree to the rest of this anyway.
    fn why_ask_for_models(
        self: &Arc<Self>,
        call: &WorkCall,
        Models { on, whose, names }: &Models,
        is_asked: bool,
    ) -> Option<String> {
        if on.is_some() || call.is_remote {
            // Whoever reads the other question already knows that nobody here can tell what happens there. But it's worth
            // a word of its own if the name says that it isn't one of Copilot's.
            if is_asked && !names.iter().any(|name| is_from_others(name)) {
                return None;
            }
            let before = self.before(call.session, whose, true);
            return self.why_ask_for(&unclear(on.as_deref().map(quote)), &before);
        }
        if !self.sources.has_others() {
            return None;
        }
        let before = self.before(call.session, whose, false);
        let mut names = names.iter();
        names.find_map(|name| self.why_ask_for(&self.find_chosen(name)?, &before))
    }

    /// Why they have to agree that an automation works with this model from then on. Blocks.
    pub fn why_ask_for_model(
        self: &Arc<Self>,
        session: Option<SessionId>,
        which: &Which,
        automation: &Automated,
    ) -> Option<String> {
        let chosen = match (which, automation) {
            (Which::Named(name), Automated::Elsewhere { device, .. }) if is_from_others(name) => {
                unclear(device.clone())
            }
            (_, Automated::Elsewhere { .. }) => return None,
            _ if !self.sources.has_others() => return None,
            (Which::Named(name), _) => self.find_chosen(name)?,
            // A new one is like a prompt for that session.
            (_, Automated::New) => return None,
            (Which::OfSession(name), _) => self.of_called(self.find_called(name)).chosen(),
            (Which::OfAgent, _) => self.of_agent(session).chosen(),
            (Which::From(source), _) => Chosen::This("a model".into(), source.clone()),
        };
        let now = |company| Before {
            whose: "the model that it has now".into(),
            reads: "this",
            company,
        };
        let before = match automation {
            Automated::Known(it) => {
                let session = DefinitionExtra::of(&it.definition).session;
                let model = session.and_then(|name| self.model_of(self.find_called(&name).id?));
                now(match model {
                    Some(model) => Company::of(Some(model)),
                    // That's also the best guess if its session is gone.
                    None => Company::Of(source_of_runs(it)),
                })
            }
            Automated::Elsewhere { is_new: false, .. } => now(Company::Unclear),
            Automated::New | Automated::Elsewhere { .. } => self.of_agent(session),
        };
        self.why_ask_for(&chosen, &before)
    }

    fn why_ask_for(&self, chosen: &Chosen, before: &Before) -> Option<String> {
        why_ask_for(chosen, before, &|source| self.name_of_source(source))
    }

    /// The model that they would get if the command didn't choose any.
    fn before(
        self: &Arc<Self>,
        session: Option<SessionId>,
        whose: &Whose,
        is_elsewhere: bool,
    ) -> Before {
        let called = match whose {
            Whose::Agent(Whom::Of(_)) if is_elsewhere => Some(Called::default()),
            Whose::Agent(Whom::Of(name)) => Some(self.find_called(name)),
            // If only running the command tells its ID, it's hardly one that's there already.
            Whose::Agent(Whom::New(Some(id))) if !is_elsewhere => self.find_exactly(id),
            Whose::Agent(Whom::New(_)) | Whose::Question => None,
            Whose::Usual => {
                let (whose, company) = match is_elsewhere {
                    true => ("the usual model there", Company::Unclear),
                    false => ("your usual model", Company::of(self.usual_model())),
                };
                return Before {
                    whose: whose.into(),
                    reads: "all new sessions",
                    company,
                };
            }
        };
        match called {
            Some(called) => self.of_called(called),
            None => self.of_agent(session),
        }
    }

    fn of_called(self: &Arc<Self>, Called { id, title, .. }: Called) -> Before {
        Before {
            whose: match title {
                Some(title) => format!("the model of the session {}", quote(&title)),
                None => "the model of that session".into(),
            },
            reads: "all of that session",
            company: Company::of(id.and_then(|id| self.model_of(id))),
        }
    }

    /// An extension has no model of its own.
    fn of_agent(self: &Arc<Self>, session: Option<SessionId>) -> Before {
        let whose = match session {
            Some(_) => "the model of this agent",
            None => "your usual model",
        };
        Before {
            whose: whose.into(),
            reads: "this",
            company: Company::of(self.model_of_agent(session)),
        }
    }

    /// Whether that takes dollars, and not credits of Copilot, for somebody in this session. Blocks.
    pub fn is_in_dollars(self: &Arc<Self>, session: Option<SessionId>, which: &Which) -> bool {
        let model = match which {
            Which::Named(name) => {
                return match self.find_chosen(name) {
                    Some(Chosen::This(_, source)) => source.is_some(),
                    // It may be there on another device.
                    _ => is_from_others(name),
                };
            }
            Which::From(source) => return source.is_some(),
            _ if !self.sources.has_others() => return false,
            Which::OfSession(name) => {
                let id = self.find_called(name).id;
                let model = id.and_then(|id| self.model_of(id));
                model.or_else(|| self.model_of_agent(session))
            }
            Which::OfAgent => self.model_of_agent(session),
        };
        model.is_some_and(|model| origin(&model).is_some())
    }

    /// `None` if there's no such model, or if there's only one source. Then it doesn't matter.
    fn find_chosen(&self, name: &str) -> Option<Chosen> {
        if !self.sources.has_others() {
            return None;
        }
        if name.contains(UNKNOWN) {
            return Some(only_running_tells());
        }
        let memory = self.remembered.get();
        let all: Vec<_> = memory.all_models().collect();
        let sources = self.sources.ids();
        let mut name = name;
        loop {
            let found = fitting(&all, |info| (&info.id, &info.name), &sources, name);
            if let [only] = found[..] {
                let source = origin(&only.id).map(str::to_owned);
                return Some(Chosen::This(quote(&only.name), source));
            }
            // What comes after a colon isn't a part of its name.
            name = name.rsplit_once(':')?.0;
        }
    }

    /// Without a session, it's the one for new ones.
    fn model_of_agent(self: &Arc<Self>, session: Option<SessionId>) -> Option<String> {
        let of_session = session.and_then(|session| self.model_of(session));
        of_session.or_else(|| self.usual_model())
    }

    fn model_of(self: &Arc<Self>, session: SessionId) -> Option<String> {
        let (answer, about) = oneshot::channel();
        self.sessions.send(self, session, Job::About(None, answer));
        Some(about.blocking_recv().ok()?.ok()?.model)
    }

    /// The one that new sessions get.
    fn usual_model(&self) -> Option<String> {
        Some(self.remembered.get().next_model()?.model)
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

fn why_ask_for(
    chosen: &Chosen,
    before: &Before,
    name_of: &dyn Fn(Option<&str>) -> String,
) -> Option<String> {
    let Before {
        whose,
        reads,
        company,
    } = before;
    let name_of = |source: &Option<String>| name_of(source.as_deref());
    let start = match (chosen, company) {
        (Chosen::This(_, source), Company::Of(own)) if source == own => return None,
        (Chosen::This(model, source), Company::Of(own)) => format!(
            "This uses {model} from {}, and {whose} is from {}. So",
            name_of(source),
            name_of(own)
        ),
        (Chosen::This(model, source), Company::Unclear) => format!(
            "This uses {model} from {}. If {whose} isn't from there,",
            name_of(source)
        ),
        (Chosen::Unclear(who), Company::Of(own)) => format!(
            "{who} which model it uses. If that isn't from {} like {whose},",
            name_of(own)
        ),
        (Chosen::Unclear(who), Company::Unclear) => {
            format!("{who} which model it uses. If that isn't from the same company as {whose},")
        }
    };
    Some(format!(
        "{start} another company gets to read {reads}, and you pay for it there."
    ))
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
        let unclear = || Chosen::Unclear("Only `server` knows".into());
        let of = |source: Option<&str>| Company::Of(source.map(str::to_owned));
        for (chosen, company, expected) in [
            (this(None), of(None), None),
            (this(Some("a")), of(Some("a")), None),
            (
                this(Some("a")),
                of(None),
                Some("This uses `x` from a, and the model of `T` is from Copilot. So"),
            ),
            (
                this(None),
                of(Some("a")),
                Some("This uses `x` from Copilot, and the model of `T` is from a. So"),
            ),
            (
                this(None),
                Company::Unclear,
                Some("This uses `x` from Copilot. If the model of `T` isn't from there,"),
            ),
            (
                unclear(),
                of(None),
                Some(
                    "Only `server` knows which model it uses. If that isn't from Copilot like the model \
                     of `T`,",
                ),
            ),
            (
                unclear(),
                Company::Unclear,
                Some(
                    "Only `server` knows which model it uses. If that isn't from the same company as \
                     the model of `T`,",
                ),
            ),
        ] {
            let before = Before {
                whose: "the model of `T`".into(),
                reads: "all of it",
                company,
            };
            let end = " another company gets to read all of it, and you pay for it there.";
            let why = why_ask_for(&chosen, &before, &name_of);
            assert_eq!(why, expected.map(|start| format!("{start}{end}")));
        }
    }

    #[test]
    fn the_question_says_who_gets_it_and_what_counts_there() {
        let called = |there, title: Option<&str>| Called {
            there,
            title: title.map(str::to_owned),
            id: None,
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
