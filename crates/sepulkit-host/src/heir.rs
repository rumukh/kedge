//! While Sepulkit changes to another version, the commands of agents go on. The old host gives them to the
//! next one, and nobody has to wait for them.
//!
//! The next host listens at a place of its own from its start until it takes over. The supervisor tells
//! the old one where that is, and both are there at the same time. For each command, the old host lets go
//! of it, sends everything that belongs to it, and waits for an answer. What hasn't moved by the time that
//! this host has to end is stopped, and its agent hears that.
//!
//! The next host can be of an earlier or a later version. So it says first what it understands.

use std::{
    io,
    path::PathBuf,
    sync::Arc,
    thread::{self, JoinHandle},
    time::Duration,
};

use sepulkit_core::id::ExecutionId;
use sepulkit_link::{
    pass::{Giver, Listener, Taker},
    place::Place,
};
use sepulkit_supervisor::message::Heir;
use sepulkit_tools::Ongoing;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    runtime::Builder,
    sync::{mpsc::unbounded_channel, oneshot},
    time::{Instant, sleep, timeout, timeout_at},
};
use uuid::Uuid;

use crate::{host::Host, session::Job};

/// How a command is packed, see [`Ongoing::take`]. If that changes so much that others can't read it any
/// more, it gets another number.
const FORMAT: u32 = 1;

/// How long the old host gives its commands away. The supervisor ends it if it takes much longer.
const LONGEST: Duration = Duration::from_secs(3);

/// How long its sessions have to let go of what they still wait for. It includes the last second that a
/// command gets to end by itself.
const LONGEST_LETTING_GO: Duration = Duration::from_secs(2);

/// The first words of the next host.
#[derive(Debug, Serialize, Deserialize)]
struct Greeting {
    /// Which one it is. An older one may still be there.
    instance: Uuid,
    formats: Vec<u32>,
}

/// What it says about each command.
#[derive(Debug, Serialize, Deserialize)]
struct Answer {
    /// `None` if it has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

/// A host that waits for its turn, and takes what the last one gives it.
pub struct Waiting {
    pub pipe: PathBuf,
    ongoing: Ongoing,
    end: oneshot::Sender<()>,
    thread: JoinHandle<()>,
}

impl Waiting {
    /// Listens on a thread of its own, because this one waits for the supervisor.
    pub fn start(place: &Place, instance: Uuid) -> io::Result<Self> {
        let mut pipe = place.pipe.clone().into_os_string();
        // In the folder of a socket, only known names can be cleaned up.
        pipe.push("-next");
        let pipe = PathBuf::from(pipe);
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let mut listener = runtime.block_on(Listener::bind(&pipe))?;
        let ongoing = Ongoing::default();
        let (end, ended) = oneshot::channel();
        let listen = {
            let ongoing = ongoing.clone();
            async move {
                loop {
                    match listener.accept().await {
                        Ok(taker) => {
                            tokio::spawn(take(taker, instance, ongoing.clone()));
                        }
                        Err(error) => {
                            tracing::warn!(%error, "couldn't listen to the last host");
                            sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        };
        let run = move || {
            runtime.block_on(async {
                tokio::select! {
                    () = listen => {}
                    _ = ended => {}
                }
            });
        };
        let thread = thread::Builder::new().name("heir".into()).spawn(run)?;
        Ok(Self {
            pipe,
            ongoing,
            end,
            thread,
        })
    }

    /// From now on, nobody can give this host anything. Returns what's here by now.
    pub fn end(self) -> Ongoing {
        let _ = self.end.send(());
        let _ = self.thread.join();
        self.ongoing
    }
}

async fn take(mut taker: Taker, instance: Uuid, ongoing: Ongoing) {
    let taking = async {
        let formats = vec![FORMAT];
        let greeting = Greeting { instance, formats };
        taker.say(&serde_json::to_vec(&greeting)?).await?;
        while let Some((package, things)) = taker.take().await? {
            let problem = ongoing.take(&package, things).err();
            match &problem {
                None => tracing::info!("a command goes on in this version"),
                Some(problem) => tracing::warn!(problem, "couldn't take over a command"),
            }
            taker.say(&serde_json::to_vec(&Answer { problem })?).await?;
        }
        Ok::<_, io::Error>(())
    };
    if let Err(error) = taking.await {
        tracing::warn!(%error, "the last host has gone in the middle of a sentence");
    }
}

/// Gives everything that can go on without this host to the next one. The agents don't start anything any
/// more, and calls that wait for a command return without it.
pub async fn give(host: &Arc<Host>, heir: &Heir) {
    let given = timeout(LONGEST, give_all(host, heir)).await;
    let problem = match given {
        Ok(Ok(count)) => {
            if count > 0 {
                tracing::info!(count, "these commands go on in the next version");
            }
            return;
        }
        Ok(Err(error)) => error,
        Err(_) => io::ErrorKind::TimedOut.into(),
    };
    tracing::warn!(error = %problem, "some commands can't go on in the next version");
}

async fn give_all(host: &Arc<Host>, heir: &Heir) -> io::Result<usize> {
    let calls = let_go(host).await;
    if calls.is_empty() {
        return Ok(0);
    }
    let mut giver = Giver::connect(&heir.pipe).await?;
    let greeting: Greeting = read(&giver.hear().await?)?;
    if greeting.instance != heir.instance {
        return Err(io::Error::other("another host is there"));
    }
    if !greeting.formats.contains(&FORMAT) {
        return Err(io::Error::other("it needs to know something else"));
    }
    let mut count = 0;
    for call in calls {
        // It may just have ended.
        let Some(held) = host.ongoing.hold(call).await else {
            continue;
        };
        let answer = match held.pack() {
            Ok((package, things)) => {
                giver.give(&package, &things).await?;
                read(&giver.hear().await?)?
            }
            Err(problem) => Answer {
                problem: Some(problem),
            },
        };
        match answer.problem {
            None => {
                held.has_moved();
                count += 1;
            }
            Some(problem) => tracing::warn!(%call, problem, "a command can't move"),
        }
    }
    Ok(count)
}

fn read<T: DeserializeOwned>(words: &[u8]) -> io::Result<T> {
    Ok(serde_json::from_slice(words)?)
}

/// The calls whose commands go on without them. Only those count of which it's saved. Otherwise, their
/// agents wouldn't know them in the next host, and it would stop them.
async fn let_go(host: &Arc<Host>) -> Vec<ExecutionId> {
    let (answers, mut heard) = unbounded_channel();
    host.sessions.tell_all(|| Job::LetGo(answers.clone()));
    drop(answers);
    let until = Instant::now() + LONGEST_LETTING_GO;
    let mut calls = Vec::new();
    // It ends when all sessions have answered.
    while let Ok(Some(more)) = timeout_at(until, heard.recv()).await {
        calls.extend::<Vec<ExecutionId>>(more);
    }
    calls
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn a_host_that_waits_says_who_it_is_and_what_it_understands() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::new(&folder.path().join("data")).unwrap();
        std::fs::create_dir_all(&place.folder).unwrap();
        let instance = Uuid::from_u128(7);
        let waiting = Waiting::start(&place, instance).unwrap();
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let connect = || runtime.block_on(Giver::connect(&waiting.pipe));
        let mut giver = connect().unwrap();
        let hear = |giver: &mut Giver| runtime.block_on(giver.hear());
        let greeting: Value = read(&hear(&mut giver).unwrap()).unwrap();
        assert_eq!(greeting, json!({ "instance": instance, "formats": [1] }));
        // Whatever it can't take, it says so, and the next one may be better.
        for odd in [&b"{}"[..], b"no JSON", b""] {
            runtime.block_on(giver.give(odd, &[])).unwrap();
            let answer: Answer = read(&hear(&mut giver).unwrap()).unwrap();
            assert!(answer.problem.is_some());
        }
        // Another one can come, too.
        assert!(hear(&mut connect().unwrap()).is_ok());
        let pipe = waiting.pipe.clone();
        assert!(waiting.end().sessions().is_empty());
        assert!(runtime.block_on(Giver::connect(&pipe)).is_err());
        assert!(hear(&mut giver).is_err());
    }

    /// Other versions may say more.
    #[test]
    fn a_later_version_is_understood() {
        let greeting = json!({ "instance": Uuid::nil(), "formats": [1, 2], "mood": "fine" });
        let greeting: Greeting = read(greeting.to_string().as_bytes()).unwrap();
        assert!(greeting.formats.contains(&FORMAT));
        for (answer, is_fine) in [(json!({}), true), (json!({ "problem": "x" }), false)] {
            let answer: Answer = read(answer.to_string().as_bytes()).unwrap();
            assert_eq!(answer.problem.is_none(), is_fine);
        }
    }
}
