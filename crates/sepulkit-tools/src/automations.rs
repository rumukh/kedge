//! What a command does to [automations](Automations).
//!
//! They start agents when nobody is there. So the user has to know of those that never end by
//! themselves, and of a command that runs again and again for them. The check of commands finds
//! `sepulkit automation` in a script, but only the host knows what's there already and which folders
//! the user trusts.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use sepulkit_core::id::SessionId;

/// `sepulkit automation` with its arguments. A NUL stands for what only running it would tell.
pub struct AutomationCall<'a> {
    /// The session of the agent. An extension has none.
    pub session: Option<SessionId>,
    /// Where it works.
    pub project: &'a Path,
    /// Where this command would run.
    pub folder: &'a str,
    /// Whether that's on another computer.
    pub is_remote: bool,
    /// Everything after `sepulkit`.
    pub arguments: &'a [String],
}

/// What the user has to know before such a command runs.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AutomationEffect {
    /// Why the user has to agree.
    pub why_ask: Option<String>,
    /// A command that looks first from then on, and where. Nobody checks it later. The folder has to be
    /// one that the user trusts.
    pub look: Option<(String, PathBuf)>,
}

impl AutomationEffect {
    /// Both at once.
    pub fn with(self, more: Self) -> Self {
        let reasons: Vec<String> = self.why_ask.into_iter().chain(more.why_ask).collect();
        Self {
            why_ask: (!reasons.is_empty()).then(|| reasons.join(" ")),
            look: more.look.or(self.look),
        }
    }
}

pub trait Automations: Send + Sync {
    /// May block for a moment.
    fn look_at(&self, call: &AutomationCall) -> AutomationEffect;
}

/// Whoever knows them. Empty until there's a host.
#[derive(Clone, Default)]
pub struct KnownAutomations(Arc<OnceLock<Arc<dyn Automations>>>);

impl KnownAutomations {
    /// Only the first one counts.
    pub fn set(&self, automations: Arc<dyn Automations>) {
        let _ = self.0.set(automations);
    }

    /// Why the user has to agree to this call. A command that would look first is checked as if somebody
    /// ran it there now: `check` gets it with its folder, and says the same about it.
    pub fn why_ask(
        &self,
        call: &AutomationCall,
        check: impl FnOnce(&str, &Path) -> Option<String>,
    ) -> Option<String> {
        let Some(automations) = self.0.get() else {
            return Some("This is about automations, and Sepulkit can't check it.".into());
        };
        let mut effect = automations.look_at(call);
        let look = effect.look.take();
        let reason = look.and_then(|(command, folder)| check(&command, &folder));
        let about_look = AutomationEffect {
            why_ask: reason.map(|reason| format!("The command that looks first: {reason}")),
            look: None,
        };
        effect.with(about_look).why_ask
    }
}
