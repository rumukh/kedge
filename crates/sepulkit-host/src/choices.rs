//! What the host does by itself only if the user wants it, see [`sepulkit_link::choices`].
//!
//! The answers are in `settings.json`, where people can write them by hand as well. A new user has no
//! answer yet, so both are written there as off: an older version doesn't ask, and would do both. That
//! somebody still has to be asked is in `host.json`.
//!
//! Whoever had Sepulkit before it asked isn't new. For them, whatever isn't in their settings is on,
//! as it always was.

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use sepulkit_core::{agent::ModelChoice, message::Cost};
use sepulkit_link::choices::{self as shown, Choice, Keeping, NotCopied, What};

use crate::{
    host::{Host, not_saved},
    rpc::Fault,
    session::Job,
    settings::{Answer, Memory, Questions, Remembered, Settings},
    show,
};

pub struct Choices {
    folder: PathBuf,
    now: Mutex<Now>,
    /// Held while a change is saved. Whoever only wants to know something doesn't wait for that.
    changing: Mutex<()>,
}

#[derive(Clone, Copy)]
struct Now {
    import_all: Choice,
    keep_cache: Choice,
    /// `None` if the user isn't new.
    questions: Option<Questions>,
}

impl Now {
    fn of(&mut self, what: What) -> &mut Choice {
        match what {
            What::ImportAll => &mut self.import_all,
            What::KeepCache => &mut self.keep_cache,
        }
    }
}

impl Choices {
    /// `is_new` says that nobody has ever used Sepulkit with this folder. Blocks.
    pub fn open(folder: &Path, settings: &Settings, remembered: &Remembered, is_new: bool) -> Self {
        let before = remembered.get().questions;
        let questions = match is_new {
            true => Some(Questions::default()),
            false => before,
        };
        let questions = questions.map(|mut questions| {
            for what in What::ALL {
                let answer = questions.of(what);
                *answer = match settings.of(what) {
                    // Whoever has written that by hand doesn't have to say it again.
                    Some(true) => Answer::Given,
                    Some(false) if is_new => Answer::Given,
                    Some(false) => *answer,
                    // It was there, and now it's gone.
                    None if *answer == Answer::Given => Answer::Open,
                    None => *answer,
                };
            }
            questions
        });
        let choice = |what: What| {
            let answer = questions.map(|mut questions| *questions.of(what));
            match (settings.of(what), answer) {
                (Some(true), _) | (None, None) => Choice::On,
                (_, Some(Answer::Open)) => Choice::Open,
                (_, Some(Answer::Asked)) => Choice::Asked,
                (Some(false), None) | (_, Some(Answer::Given)) => Choice::Off,
            }
        };
        let now = Now {
            import_all: choice(What::ImportAll),
            keep_cache: choice(What::KeepCache),
            questions,
        };

        // First this. If there were only the settings, nobody would ever be asked.
        if questions != before
            && let Err(error) = remembered.change(|memory| memory.questions = questions)
        {
            tracing::warn!(%error, "couldn't remember what the user has to be asked");
        }
        let missing = What::ALL.into_iter();
        let missing = missing.filter(|what| questions.is_some() && settings.of(*what).is_none());
        let missing: Vec<_> = missing.map(|what| (what, false)).collect();
        if !missing.is_empty()
            && let Err(error) = Settings::write(folder, &missing)
        {
            tracing::warn!(%error, "couldn't write into the settings what's off");
        }
        tracing::info!(
            import_all = ?now.import_all,
            keep_cache = ?now.keep_cache,
            is_new,
            "what the user wants the host to do by itself"
        );
        Self {
            folder: folder.to_owned(),
            now: Mutex::new(now),
            changing: Mutex::new(()),
        }
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn imports_all(&self) -> bool {
        self.now().import_all.is_on()
    }

    pub fn keeps_cache(&self) -> bool {
        self.now().keep_cache.is_on()
    }

    /// Saves it, and does it. If saving fails, nothing has changed. Blocks.
    pub fn choose(&self, host: &Host, what: What, choice: Choice) -> Result<(), Fault> {
        let changing = self.changing.lock();
        let _changing = changing.unwrap_or_else(PoisonError::into_inner);
        let mut now = *self.now();
        let answer = match choice {
            Choice::Open => return Err(Fault::invalid("There's no way back to an open question.")),
            Choice::Asked if *now.of(what) != Choice::Open => return Ok(()),
            Choice::Asked => Answer::Asked,
            Choice::On | Choice::Off => {
                let settings = [(what, choice.is_on())];
                Settings::write(&self.folder, &settings).map_err(not_saved)?;
                Answer::Given
            }
        };
        *now.of(what) = choice;
        if let Some(questions) = &mut now.questions {
            *questions.of(what) = answer;
            let questions = now.questions;
            if let Err(error) = (host.remembered).change(|memory| memory.questions = questions) {
                // At worst, the user is asked once more.
                tracing::warn!(%error, "couldn't remember that the user has answered");
            }
        }
        *self.now() = now;
        tracing::info!(?what, ?choice, "the user has chosen");
        if choice != Choice::Asked {
            match what {
                What::ImportAll => host.imports.set_all(choice.is_on()),
                What::KeepCache => host.sessions.tell_all(|| Job::KeepingChanged),
            }
        }
        host.show_choices();
        Ok(())
    }

    /// For clients. `memory` has the models.
    pub fn show(&self, memory: &Memory, not_copied: Option<NotCopied>) -> shown::Choices {
        let now = *self.now();
        shown::Choices {
            import_all: now.import_all,
            not_copied,
            keep_cache: now.keep_cache,
            keeping: keeping(memory),
        }
    }
}

/// What it costs to keep a conversation: with the model of the next new session, or if the servers
/// don't do that for it, with the first one where they do.
fn keeping(memory: &Memory) -> Option<Keeping> {
    /// That's a long one, but not an unusual one.
    const TOKENS: u64 = 200_000;
    let next = memory.next_model().map(|next| next.model);
    let models = memory.models.iter().filter(|info| info.cache_renews);
    let models = models.filter_map(|info| Some((info, info.cache_prices?)));
    let (info, prices) = models.min_by_key(|(info, _)| Some(&info.id) != next.as_ref())?;
    let longest = ModelChoice::new(info, None, None).context_limit();
    let tokens = TOKENS.min(longest) / 10_000 * 10_000;
    let cost = |nanos: u64| {
        show::cost(Cost {
            nanos: nanos * tokens,
            ..prices.found
        })
    };
    Some(Keeping {
        model: info.name.clone(),
        tokens,
        cost: cost(prices.found.nanos),
        saved: cost(prices.forgotten.nanos.saturating_sub(prices.found.nanos)),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::*;

    /// A folder of Sepulkit with these files.
    struct Computer(TempDir);

    impl Computer {
        fn new(settings: Option<Value>, host: Option<Value>) -> Self {
            let folder = tempfile::tempdir().unwrap();
            for (name, content) in [("settings.json", settings), ("host.json", host)] {
                if let Some(content) = content {
                    fs::write(folder.path().join(name), content.to_string()).unwrap();
                }
            }
            Self(folder)
        }

        /// What a host does when it starts, and how both are then.
        fn start(&self) -> [Choice; 2] {
            let folder = self.0.path();
            let settings = Settings::read(folder).unwrap_or_else(|_| Settings::careful());
            let remembered = Remembered::open(folder).unwrap();
            let is_new = remembered.is_new();
            let choices = Choices::open(folder, &settings, &remembered, is_new);
            let now = *choices.now();
            [now.import_all, now.keep_cache]
        }

        fn read(&self, name: &str) -> Value {
            serde_json::from_slice(&fs::read(self.0.path().join(name)).unwrap()).unwrap()
        }
    }

    #[test]
    fn nothing_that_costs_happens_to_new_users() {
        let computer = Computer::new(None, None);
        // It stays like that, however often the host starts.
        for _ in 0..3 {
            assert_eq!(computer.start(), [Choice::Open; 2]);
            // Older versions only look into this one.
            let off = json!({ "import_in_background": false, "keep_cache": false });
            assert_eq!(computer.read("settings.json"), off);
        }
        // Somebody has written it there instead of answering.
        let by_hand = json!({ "keep_cache": true, "import_in_background": false });
        fs::write(computer.0.path().join("settings.json"), by_hand.to_string()).unwrap();
        assert_eq!(computer.start(), [Choice::Open, Choice::On]);
        // Without that file, nobody knows any more what they've said.
        fs::remove_file(computer.0.path().join("settings.json")).unwrap();
        assert_eq!(computer.start(), [Choice::Open; 2]);
    }

    #[test]
    fn whoever_was_here_before_keeps_what_they_have() {
        let (on, off) = (Choice::On, Choice::Off);
        for (settings, expected) in [
            (None, [on, on]),
            (Some(json!({ "websocket_port": 1 })), [on, on]),
            (Some(json!({ "keep_cache": false })), [on, off]),
            (
                Some(json!({ "import_in_background": false, "keep_cache": true })),
                [off, on],
            ),
        ] {
            // That's what an earlier version leaves behind.
            let host = json!({ "trusted_folders": [], "has_imported": true });
            let computer = Computer::new(settings.clone(), Some(host.clone()));
            for _ in 0..2 {
                assert_eq!(computer.start(), expected, "{settings:?}");
            }
            assert_eq!(computer.read("host.json"), host);
            let has_settings = computer.0.path().join("settings.json").exists();
            assert_eq!(has_settings, settings.is_some(), "it belongs to the user");
        }
    }

    #[test]
    fn whoever_prepares_the_settings_isnt_asked() {
        let computer = Computer::new(Some(json!({ "keep_cache": false, "b": 1, "a": 2 })), None);
        for _ in 0..2 {
            assert_eq!(computer.start(), [Choice::Open, Choice::Off]);
        }
        let settings = fs::read_to_string(computer.0.path().join("settings.json")).unwrap();
        let expected =
            json!({ "keep_cache": false, "b": 1, "a": 2, "import_in_background": false });
        assert_eq!(settings, serde_json::to_string_pretty(&expected).unwrap());
    }

    #[test]
    fn nothing_costs_anything_when_in_doubt() {
        for host in [None, Some(json!({ "has_imported": true }))] {
            let computer = Computer::new(None, host);
            fs::write(computer.0.path().join("settings.json"), "{ keep_cache").unwrap();
            assert_eq!(computer.start(), [Choice::Off; 2]);
        }
        // The answers of a new user outlive this file.
        let computer = Computer::new(None, None);
        computer.start();
        fs::write(computer.0.path().join("host.json"), "{").unwrap();
        assert_eq!(computer.start(), [Choice::Off; 2]);
    }
}
