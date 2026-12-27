//! Imports sessions while the user does something else.

use std::{
    ops::ControlFlow,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
};

use kedge_core::id::SessionId;

use crate::{FoundState, ImportError, Imported, Importer, List, Progress};

/// What happens in the background.
#[derive(Clone, Debug)]
pub enum News {
    /// These sessions are there. Those that need it are imported now.
    Found(List),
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
    /// Everything is done, until someone [looks again](Background::look_again).
    Finished,
}

/// Imports sessions in the background until it's dropped.
pub struct Background {
    wishes: Arc<Wishes>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Wishes {
    wish: Mutex<Wish>,
    changed: Condvar,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Wish {
    #[default]
    Look,
    Wait,
    Stop,
}

impl Wishes {
    fn lock(&self) -> MutexGuard<'_, Wish> {
        self.wish.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn make(&self, new: Wish) {
        let mut wish = self.lock();
        if *wish != Wish::Stop {
            *wish = new;
        }
        self.changed.notify_all();
    }

    /// Returns `false` if it's time to stop.
    fn wait(&self) -> bool {
        let is_nothing = |wish: &mut Wish| *wish == Wish::Wait;
        let wish = self.changed.wait_while(self.lock(), is_nothing);
        let mut wish = wish.unwrap_or_else(PoisonError::into_inner);
        if *wish == Wish::Look {
            *wish = Wish::Wait;
        }
        *wish != Wish::Stop
    }
}

impl Background {
    /// Looks for new sessions and for changes. Call it now and then, for example when the user
    /// comes back to Kedge.
    pub fn look_again(&self) {
        self.wishes.make(Wish::Look);
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        self.wishes.make(Wish::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) fn start(importer: Importer, mut news: impl FnMut(News) + Send + 'static) -> Background {
    let wishes = Arc::new(Wishes::default());
    let work = {
        let wishes = wishes.clone();
        move || {
            while wishes.wait() {
                import_all(&importer, &wishes, &mut news);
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

fn import_all(importer: &Importer, wishes: &Wishes, news: &mut impl FnMut(News)) {
    let list = match importer.list() {
        Ok(list) => list,
        Err(error) => {
            return news(News::Failed {
                session: None,
                problem: error.to_string(),
            });
        }
    };
    let is_needed = |state: &FoundState| matches!(state, FoundState::New | FoundState::Outdated);
    let needed = list.sessions.iter();
    let needed = needed.filter(|found| is_needed(&found.state) && !found.is_left_out);
    let needed: Vec<SessionId> = needed.map(|found| found.id).collect();
    news(News::Found(list));

    for session in needed {
        let is_over = || *wishes.lock() == Wish::Stop;
        let mut watch = |progress| {
            news(News::Progress { session, progress });
            match is_over() {
                true => ControlFlow::Break(()),
                false => ControlFlow::Continue(()),
            }
        };
        let import = || importer.import_if_wanted(session, false, &mut watch);
        // A mistake of ours shouldn't keep all other sessions away.
        let result = catch_unwind(AssertUnwindSafe(import));
        match result {
            Ok(Ok(Some(imported))) => news(News::Imported { session, imported }),
            Ok(Ok(None)) => {}
            Ok(Err(ImportError::Stopped)) => return,
            // It's tried again the next time. Or it's gone by now, and nobody misses it.
            Ok(Err(ImportError::InUse | ImportError::NotFound)) => {}
            Ok(Err(error)) => news(News::Failed {
                session: Some(session),
                problem: error.to_string(),
            }),
            Err(_) => news(News::Failed {
                session: Some(session),
                problem: "Something in there is more than Kedge can handle.".into(),
            }),
        }
    }
    news(News::Finished);
}
