//! Talking to a contained process: one request, one reply, and never waiting forever.

use std::io;
use std::path::Path;
use std::process::ChildStdin;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;
use spike_contain::{Contained, Limits, Usage, inside};
use spike_protocol::{Failure, FailureKind};

/// How long the host waits for a reply.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    /// Time the process has really been running. A loop uses this up. A process that is waiting for
    /// its turn on a busy computer, or that slept along with it, doesn't.
    pub busy: Duration,
    /// Time on the clock, whatever the reason.
    pub total: Duration,
}

/// A contained process that answers every request with an `R`.
#[derive(Debug)]
pub struct Process<R> {
    contained: Contained,
    input: ChildStdin,
    replies: Receiver<io::Result<R>>,
}

impl<R: DeserializeOwned + Send + 'static> Process<R> {
    /// `ended` gets the number of the process once it's gone or has stopped making sense.
    pub fn start(
        program: &Path,
        memory: u64,
        ended: impl FnOnce(u32) + Send + 'static,
    ) -> io::Result<Self> {
        let mut contained = Contained::spawn(program, &[], Limits { memory })?;
        let number = contained.id();
        let (input, mut output) = contained.pipes();
        let (sender, replies) = channel();
        std::thread::Builder::new()
            .name("replies".into())
            .spawn(move || {
                loop {
                    match spike_protocol::read(&mut output) {
                        Ok(Some(reply)) => {
                            if sender.send(Ok(reply)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            let _ = sender.send(Err(error));
                            break;
                        }
                    }
                }
                drop(sender);
                ended(number);
            })?;
        Ok(Self {
            contained,
            input,
            replies,
        })
    }

    /// Asks something. After an error the process is no good any more.
    pub fn call(&mut self, request: &impl Serialize, patience: Patience) -> Result<R, Failure> {
        let start = Instant::now();
        let used_before = self.cpu();
        if spike_protocol::write(&mut self.input, request).is_err() {
            return Err(self.why_it_ended());
        }
        let mut wait = patience.busy;
        loop {
            match self.replies.recv_timeout(wait) {
                Ok(Ok(reply)) => return Ok(reply),
                Ok(Err(error)) => {
                    self.kill();
                    return Err(Failure::new(
                        FailureKind::Died,
                        format!("it sent something the host can't read: {error}"),
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => return Err(self.why_it_ended()),
                Err(RecvTimeoutError::Timeout) => {
                    let used = self.cpu().saturating_sub(used_before);
                    let kind = if used >= patience.busy {
                        FailureKind::NoReply
                    } else if start.elapsed() >= patience.total {
                        FailureKind::Stalled
                    } else {
                        wait = (patience.busy - used).max(Duration::from_millis(10));
                        continue;
                    };
                    self.kill();
                    return Err(Failure::new(
                        kind,
                        format!(
                            "no reply after {:.1?}, of which it was running for {used:.1?}",
                            start.elapsed()
                        ),
                    ));
                }
            }
        }
    }

    fn cpu(&self) -> Duration {
        self.usage().cpu
    }

    pub fn usage(&self) -> Usage {
        self.contained.usage().unwrap_or_default()
    }

    pub fn id(&self) -> u32 {
        self.contained.id()
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.contained.exit(), Ok(None))
    }

    /// Doesn't wait until it's gone.
    pub fn kill(&mut self) {
        // The only way this fails is that it has ended already.
        let _ = self.contained.kill();
    }

    fn why_it_ended(&mut self) -> Failure {
        // The exit code usually follows within a millisecond. Rolling back doesn't depend on it.
        let start = Instant::now();
        let status = loop {
            match self.contained.exit() {
                Ok(None) if start.elapsed() < Duration::from_millis(100) => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(status) => break status,
                Err(_) => break None,
            }
        };
        let code = status.and_then(|status| status.code());
        if self.contained.ran_out_of_memory() || code == Some(inside::OUT_OF_MEMORY) {
            return Failure::new(
                FailureKind::TooMuchMemory,
                "the process hit its memory limit",
            );
        }
        let how = status.map_or("it is still ending".into(), |status| status.to_string());
        Failure::new(FailureKind::Died, format!("the process ended: {how}"))
    }
}
