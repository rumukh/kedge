//! One process with the engine or the builder, and what watches over it.
//!
//! Whoever asks it something gets an answer in any case: the process answers, or it's ended because
//! it needs too long. Its own limits come first and say more about what's wrong. These are for code
//! that's stuck where the engine can't stop it.

use std::{
    io,
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use sepulkit_contain::{
    Contained, Limits, be_silent_if_ending,
    inside::{OUT_OF_MEMORY, PANICKED},
};
use sepulkit_extension_messages::{Failure, FailureKind, read_json, write_json};
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// How often to look at a process that's busy.
const LOOK: Duration = Duration::from_millis(50);

/// How long a process may need for an answer.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    /// That it has really run.
    pub cpu: Duration,
    /// Altogether. If this is over first, the computer is busy or was asleep.
    pub total: Duration,
}

pub struct Process {
    contained: Contained,
    orders: mpsc::Sender<String>,
    replies: UnboundedReceiver<io::Result<Option<String>>>,
}

impl Process {
    /// Takes as long as the system needs to start a program, so don't call it on an async thread.
    pub fn start(program: &Path, memory: u64) -> io::Result<Self> {
        Self::try_start(program, memory).inspect_err(|_| be_silent_if_ending())
    }

    fn try_start(program: &Path, memory: u64) -> io::Result<Self> {
        let mut contained = Contained::spawn(program, Limits { memory })?;
        let pipes = contained.pipes();
        let (mut input, mut output) = pipes.ok_or_else(|| io::Error::other("it has no pipes"))?;
        let (orders, todo) = mpsc::channel::<String>();
        let (done, replies) = unbounded_channel();
        thread::Builder::new()
            .name("extension".into())
            .stack_size(256 << 10)
            .spawn(move || {
                for order in todo {
                    let sent = write_json(&mut input, &order);
                    let reply = sent.and_then(|()| read_json(&mut output));
                    let is_over = !matches!(reply, Ok(Some(_)));
                    if done.send(reply).is_err() || is_over {
                        return;
                    }
                }
            })?;
        Ok(Self {
            contained,
            orders,
            replies,
        })
    }

    /// Sends a message and waits for the answer. After a failure, the process is gone.
    pub async fn ask<T: DeserializeOwned>(
        &mut self,
        message: &impl Serialize,
        patience: Patience,
    ) -> Result<T, Failure> {
        let strange = |error: serde_json::Error| Failure::new(FailureKind::Died, error.to_string());
        let message = serde_json::to_string(message).map_err(strange)?;
        let used = |process: &Self| process.contained.usage().unwrap_or_default().cpu;
        let (begun, before) = (Instant::now(), used(self));
        if self.orders.send(message).is_err() {
            return Err(self.how_it_ended().await);
        }
        loop {
            tokio::select! {
                reply = self.replies.recv() => {
                    let Some(Ok(Some(reply))) = reply else {
                        return Err(self.how_it_ended().await);
                    };
                    return serde_json::from_str(&reply).map_err(strange);
                }
                () = tokio::time::sleep(LOOK) => {}
            }
            let cpu = used(self).saturating_sub(before);
            let problem = if self.contained.is_too_large() {
                Some((FailureKind::TooMuchMemory, NO_MEMORY.to_owned()))
            } else if cpu > patience.cpu {
                let text = format!(
                    "It ran for more than {} ms without a break, so Sepulkit has ended it.",
                    patience.cpu.as_millis()
                );
                Some((FailureKind::NoReply, text))
            } else if begun.elapsed() > patience.total {
                let text = "It didn't get to run for a long time, because this computer is busy or \
                            was asleep.";
                Some((FailureKind::Stalled, text.to_owned()))
            } else {
                None
            };
            if let Some((kind, text)) = problem {
                self.end();
                return Err(Failure::new(kind, text));
            }
        }
    }

    pub fn end(&mut self) {
        if let Err(error) = self.contained.kill() {
            tracing::warn!(%error, "couldn't end the process of an extension");
        }
    }

    async fn how_it_ended(&mut self) -> Failure {
        // The pipes close a moment before the process has ended.
        let mut exit = None;
        for _ in 0..100 {
            exit = self.contained.exit().ok().flatten();
            if exit.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let code = exit.and_then(|exit| exit.code());
        if self.contained.ran_out_of_memory() || code == Some(OUT_OF_MEMORY) {
            return Failure::new(FailureKind::TooMuchMemory, NO_MEMORY);
        }
        let how = match (code, exit) {
            (Some(PANICKED), _) => "because of a mistake in Sepulkit".to_owned(),
            (_, Some(exit)) => format!("without a reason ({exit})"),
            (_, None) => "without a reason".to_owned(),
        };
        Failure::new(FailureKind::Died, format!("Its process has ended {how}."))
    }
}

const NO_MEMORY: &str = "It needs more memory than it may have.";
