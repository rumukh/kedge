//! Imports sessions while the user does something else.

use std::{
    ops::ControlFlow,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
};

use sepulkit_core::id::SessionId;

use crate::{Found, FoundState, ImportError, Imported, Importer, List, Progress, importer::Who};

/// What happens in the background.
#[derive(Clone, Debug)]
pub enum News {
    /// Whether the user has wanted a [long context](sepulkit_core::agent::ModelChoice::long_context)
    /// the last time. Missing if nobody has said so in any of the newest sessions.
    LongContext(bool),
    /// These sessions are there. If this round `imports` something, those that
    /// [need](Found::needs_import) it follow, one after the other. There's one of the next four for
    /// each.
    Found { list: List, imports: bool },
    /// Except for this one, which can come any number of times before that.
    Progress {
        session: SessionId,
        progress: Progress,
    },
    Imported {
        /// The one that was [found](crate::Found).
        session: SessionId,
        /// After [`What::Copied`](crate::What::Copied), this has the ID that the session is found
        /// with from then on.
        imported: Imported,
    },
    /// It didn't work, and `problem` says why, in words for the user. The others go on. Unless it's
    /// [lasting](crate::FoundState::Failed), the next look tries it again.
    Failed {
        /// `None` if not even the list of sessions could be read.
        session: Option<SessionId>,
        problem: String,
    },
    /// It's open in Sepulkit, or by now it's gone, or the user doesn't want it.
    Skipped(SessionId),
    /// Everything is done that somebody has asked for in this [round](Background::look_again) or in
    /// one before it.
    Finished {
        round: u64,
        /// Whether that was everything that needed an import.
        has_all: bool,
    },
}

/// Looks for sessions in the background until it's dropped, and imports them.
pub struct Background {
    wishes: Arc<Wishes>,
    thread: Option<JoinHandle<()>>,
}

struct Wishes {
    wish: Mutex<Wish>,
    changed: Condvar,
}

struct Wish {
    look: bool,
    /// Together with `look`: import everything, also if that usually doesn't happen.
    import: bool,
    /// See [`Background::set_imports_all`].
    imports_all: bool,
    stop: bool,
    /// How many have begun.
    rounds: u64,
}

struct Round {
    number: u64,
    /// Somebody has asked for the import of everything.
    is_asked: bool,
    /// Whether everything is imported, for that reason or because it always is.
    imports: bool,
}

impl Wishes {
    fn lock(&self) -> MutexGuard<'_, Wish> {
        self.wish.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until there's something to do. `None` if it's time to stop.
    fn next_round(&self) -> Option<Round> {
        let is_nothing = |wish: &mut Wish| !wish.look && !wish.stop;
        let wish = self.changed.wait_while(self.lock(), is_nothing);
        let mut wish = wish.unwrap_or_else(PoisonError::into_inner);
        if wish.stop {
            return None;
        }
        wish.look = false;
        wish.rounds += 1;
        let is_asked = std::mem::take(&mut wish.import);
        Some(Round {
            number: wish.rounds,
            is_asked,
            imports: is_asked || wish.imports_all,
        })
    }

    fn is_over(&self) -> bool {
        self.lock().stop
    }

    /// Whether the user still wants this round to import everything.
    fn wants(&self, round: &Round) -> bool {
        round.is_asked || self.lock().imports_all
    }

    /// Whether somebody wants another look. That goes first, because it doesn't take long, and what
    /// this round hasn't done yet is left for the next one.
    fn gives_way(&self, round: &Round) -> bool {
        let mut wish = self.lock();
        if wish.look {
            wish.import |= round.is_asked;
        }
        wish.look
    }
}

impl Background {
    /// Looks for new sessions and for changes. Call it now and then, for example when the user
    /// comes back to Sepulkit. Returns the number of the round that does it, see [`News::Finished`].
    pub fn look_again(&self) -> u64 {
        self.ask(false)
    }

    /// The same, and imports everything that's new, also if that usually doesn't happen.
    pub fn import_all(&self) -> u64 {
        self.ask(true)
    }

    /// Whether each look imports everything that's new. That counts at once: it begins now, or it
    /// ends in the middle of a session, which then stays as it was.
    pub fn set_imports_all(&self, imports_all: bool) {
        let mut wish = self.wishes.lock();
        let is_new = imports_all && !wish.imports_all;
        wish.imports_all = imports_all;
        wish.look |= is_new;
        self.wishes.changed.notify_all();
    }

    fn ask(&self, import: bool) -> u64 {
        let mut wish = self.wishes.lock();
        wish.look = true;
        wish.import |= import;
        self.wishes.changed.notify_all();
        wish.rounds + 1
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        self.wishes.lock().stop = true;
        self.wishes.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) fn start(
    importer: Importer,
    imports_all: bool,
    mut news: impl FnMut(News) + Send + 'static,
) -> Background {
    let wish = Wish {
        look: true,
        import: false,
        imports_all,
        stop: false,
        rounds: 0,
    };
    let wishes = Arc::new(Wishes {
        wish: Mutex::new(wish),
        changed: Condvar::new(),
    });
    let work = {
        let wishes = wishes.clone();
        move || {
            while let Some(round) = wishes.next_round() {
                do_round(&importer, &wishes, &round, &mut news);
            }
        }
    };
    let thread = thread::Builder::new().name("import".into()).spawn(work);
    if let Err(error) = &thread {
        tracing::error!(%error, "couldn't start the import");
    }
    Background {
        wishes,
        thread: thread.ok(),
    }
}

impl Found {
    /// Whether an import would do something, as far as one can tell without reading the log.
    pub fn needs_import(&self) -> bool {
        let is_new = matches!(self.state, FoundState::New | FoundState::Outdated);
        is_new && !self.is_left_out
    }
}

fn do_round(importer: &Importer, wishes: &Wishes, round: &Round, news: &mut impl FnMut(News)) {
    let imports = round.imports;
    let mut needed = Vec::new();
    match importer.list() {
        Ok(list) => {
            /// In the others, the user may have wanted something else.
            const NEWEST: usize = 10;
            let all = list.sessions.iter();
            let newest: Vec<_> = all.clone().take(NEWEST).map(|found| found.id).collect();
            let found = all.filter(|found| imports && found.needs_import());
            needed.extend(found.map(|found| found.id));
            news(News::Found { list, imports });
            if let Some(long_context) = importer.long_context(&newest) {
                news(News::LongContext(long_context));
            }
        }
        Err(error) => news(News::Failed {
            session: None,
            problem: error.to_string(),
        }),
    }
    for session in needed {
        if wishes.gives_way(round) {
            return;
        }
        if !wishes.wants(round) {
            break;
        }
        let mut watch = |progress| {
            news(News::Progress { session, progress });
            match wishes.is_over() || !wishes.wants(round) {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            }
        };
        let who = if round.is_asked {
            Who::User
        } else {
            Who::Nobody
        };
        let import = || importer.import_if_wanted(session, who, &mut watch);
        // A mistake of ours shouldn't keep all other sessions away.
        let result = catch_unwind(AssertUnwindSafe(import));
        news(match result {
            Ok(Ok(Some(imported))) => News::Imported { session, imported },
            Ok(Err(ImportError::Stopped)) if wishes.is_over() => return,
            Ok(Err(ImportError::Stopped)) => News::Skipped(session),
            // Some of these are tried again the next time.
            Ok(Ok(None) | Err(ImportError::InUse | ImportError::NotFound)) => {
                News::Skipped(session)
            }
            Ok(Err(error)) => News::Failed {
                session: Some(session),
                problem: error.to_string(),
            },
            Err(_) => News::Failed {
                session: Some(session),
                problem: "Something in there is more than Sepulkit can handle.".into(),
            },
        });
    }
    news(News::Finished {
        round: round.number,
        has_all: imports && wishes.wants(round),
    });
}
