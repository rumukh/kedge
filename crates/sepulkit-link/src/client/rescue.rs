//! Getting back to another device that doesn't answer.

use std::{
    future::pending,
    pin::Pin,
    time::{Duration, Instant},
};

use tokio::time::sleep_until;

use super::{FIRST_HELLO, Found, Greeting, Kind, LONGEST_HELLO, Problem, greet};
use crate::remote::reach::{Search, Way};

/// If a host takes the connection but then says nothing useful, it may be about to end, and the next
/// one isn't there yet.
const PAUSE: Duration = Duration::from_millis(100);

/// Looks for the device, and says hello. Meanwhile, the client goes on with the connection that it
/// has. If something arrives there after all, nobody needs this any more.
pub(super) struct Rescue {
    way: Way,
    greeting: Greeting,
    step: Step,
    /// How long the host may be silent before it says hello. It doubles each time, in case the line
    /// is only slow.
    patience: Duration,
    /// Not before this.
    next: Instant,
    /// Why the last connection didn't work.
    problem: Option<String>,
}

enum Step {
    Look(Search),
    Greet(Pin<Box<dyn Future<Output = Result<Found, Problem>> + Send>>),
}

impl Rescue {
    pub fn new(way: Way, greeting: Greeting) -> Self {
        Self {
            step: Step::Look(Search::new(way.clone())),
            way,
            greeting,
            patience: FIRST_HELLO,
            next: Instant::now(),
            problem: None,
        }
    }

    /// After an error, this can be called again. Nothing is lost if it's dropped before it's done, and
    /// the same goes for its two halves.
    pub async fn found(&mut self) -> Result<Found, Problem> {
        self.reach().await;
        self.hear_hello().await
    }

    /// Goes on until the device is found, however long that takes.
    pub async fn reach(&mut self) {
        sleep_until(self.next.into()).await;
        if let Step::Look(search) = &mut self.step {
            let stream = search.found().await;
            let greet = greet(stream, self.greeting.clone(), self.patience, false);
            self.step = Step::Greet(Box::pin(greet));
        }
    }

    /// Only after [`Rescue::reach`].
    pub async fn hear_hello(&mut self) -> Result<Found, Problem> {
        let Step::Greet(greet) = &mut self.step else {
            return pending().await;
        };
        let found = greet.await;
        self.step = Step::Look(Search::new(self.way.clone()));
        if let Err(problem) = &found {
            if problem.kind == Kind::Unclear {
                self.patience = (self.patience * 2).min(LONGEST_HELLO);
            }
            self.problem = Some(problem.text.clone());
            self.next = Instant::now() + PAUSE;
        }
        found
    }

    /// The network is another one, so what the search is waiting for won't come any more. If the
    /// device is found already, that goes on.
    pub fn look_anew(&mut self) {
        if let Step::Look(search) = &mut self.step {
            *search = Search::new(self.way.clone());
            self.next = Instant::now();
        }
    }

    /// Why there's no connection, for the user. `None` if nobody knows yet, or if there's one that
    /// may work.
    pub fn problem(&self) -> Option<String> {
        match &self.step {
            Step::Look(search) => search.problem().or_else(|| self.problem.clone()),
            Step::Greet(_) => None,
        }
    }
}
