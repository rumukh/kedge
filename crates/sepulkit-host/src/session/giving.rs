//! When the user has to agree that an agent gives work to another one.
//!
//! Where they're asked before a call, an agent could let another one do it where nothing asks them. So a
//! prompt for that one needs a yes, and the question says why. The same goes for an automation that works
//! there, see [`Check`](crate::automations::Check).
//!
//! An agent that it starts itself gets the same rights as it has, so that's no way around anything. And
//! whatever it lets go on that was there before, such as a waiting prompt or a turn that has failed, needs
//! no yes either: it can't say what that is.

use sepulkit_link::work::{UNKNOWN, Whom, Work};
use sepulkit_tools::WorkCall;

use super::allow_all::{Called, There};
use crate::host::Host;

/// Only what Sepulkit says itself has no marks.
pub fn quote(text: &str) -> String {
    format!("`{}`", text.replace('`', "'"))
}

impl Host {
    /// Why they have to agree to this. `None` if they don't. Blocks.
    pub fn why_ask_for_work(&self, call: &WorkCall) -> Option<String> {
        let Work { on, whom } = Work::read(call.arguments, call.input)?;
        let own = call.session.map(|own| self.find_called(&own.to_string()));
        if own
            .as_ref()
            .is_some_and(|own| own.there == There::AllowsAll)
        {
            return None;
        }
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
                    there: match own {
                        Some(_) => There::Asks,
                        None => self.in_new(),
                    },
                    title: None,
                })
            }
        };
        why_ask(&whom, device.as_deref(), &called)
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
