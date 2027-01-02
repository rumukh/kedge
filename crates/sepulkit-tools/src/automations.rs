//! What a command does to [automations](Automations).
//!
//! They start agents when nobody is there. So the user has to know of those that never end by
//! themselves, and of a command that runs again and again for them. The check of commands finds
//! `sepulkit automation` in a script, but only the host knows what's there already and which folders
//! the user trusts.
//!
//! The same goes for [work](WorkCall) that an agent gives to another one at once. Whether anything asks the
//! user there is something that only the host knows.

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
    pub session_folder: &'a Path,
    /// Where this command would run.
    pub folder: &'a str,
    /// Whether that's on another computer.
    pub is_remote: bool,
    /// Everything after `sepulkit`.
    pub arguments: &'a [String],
    /// The same for those that run before this one in the same script. Whoever knows the automations
    /// doesn't know yet what comes of these.
    pub before: &'a [Vec<String>],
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

/// `sepulkit` with arguments that may give work to an agent, such as `prompt`. A NUL stands for what only
/// running it would tell.
pub struct WorkCall<'a> {
    /// The session of the agent that does this. An extension has none.
    pub session: Option<SessionId>,
    /// Whether it runs on another computer.
    pub is_remote: bool,
    /// Everything after `sepulkit`.
    pub arguments: &'a [String],
    /// What it gets through the pipe.
    pub input: &'a [String],
}

pub(crate) const STARTS_AGENTS: &str = "It runs again and again and uses Sepulkit itself. So it \
                                        could start agents each time, and nobody would count that.";

/// Whether a command that looks first uses `sepulkit` for more than to look. An agent that runs it once
/// could do that, too, but then somebody knows what comes of it.
fn may_start_agents(command: &str) -> bool {
    const WORDS: [&str; 6] = [
        "new",
        "chat",
        "prompt",
        "resume",
        "automation",
        "automations",
    ];
    let command = command.to_lowercase();
    let mut words = command.split(|letter: char| !letter.is_alphanumeric());
    command.contains("sepulkit") && words.any(|word| WORDS.contains(&word))
}

pub trait Automations: Send + Sync {
    /// May block for a moment.
    fn look_at(&self, call: &AutomationCall) -> AutomationEffect;

    /// Why the user has to agree that somebody gets this work. May block for a moment.
    fn why_ask_for_work(&self, call: &WorkCall) -> Option<String>;
}

/// Whoever knows them. Empty until there's a host.
#[derive(Clone, Default)]
pub struct KnownAutomations(Arc<OnceLock<Arc<dyn Automations>>>);

impl KnownAutomations {
    /// Only the first one counts.
    pub fn set(&self, automations: Arc<dyn Automations>) {
        let _ = self.0.set(automations);
    }

    /// See [`Automations::why_ask_for_work`].
    pub fn why_ask_for_work(&self, call: &WorkCall) -> Option<String> {
        match self.0.get() {
            Some(automations) => automations.why_ask_for_work(call),
            None => Some("This is about other agents, and Sepulkit can't check it.".into()),
        }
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
        let reason = look.and_then(|(command, folder)| match may_start_agents(&command) {
            true => Some(STARTS_AGENTS.into()),
            false => check(&command, &folder),
        });
        let about_look = AutomationEffect {
            why_ask: reason.map(|reason| format!("The command that looks first: {reason}")),
            look: None,
        };
        effect.with(about_look).why_ask
    }
}
