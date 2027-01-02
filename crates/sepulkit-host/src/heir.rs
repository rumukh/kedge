//! While Sepulkit changes to another version, the commands of agents go on. The old host gives them to the
//! next one, and nobody has to wait for them.
//!
//! The next host listens at a place of its own from its start until it takes over. The supervisor tells
//! the old one where that is, and both are there at the same time. For each command, the old host lets go
//! of it and sends everything that belongs to it. The next one answers whether it can look after it. Then
//! the old one has the last word, because somebody may have stopped the command in the meantime. So one
//! host has it at any time, and if that one is gone, the command ends. What hasn't moved by the time that
//! the old host has to end is stopped, and its agent hears that.
//!
//! Nobody asks the user about commands that can move. So the old host [tries it out](can_take) before it
//! relies on that.
//!
//! The servers of build tools that have stayed after their commands move, too. A command that goes on may be
//! using one of them, and the next build doesn't have to start without them. They come last, because then the next
//! host knows all commands for which they're at work. If that doesn't work, they end with the old host.
//!
//! The next host can be of an earlier or a later version. So it says first what it understands.

#[cfg(unix)]
use std::os::fd::AsFd;
#[cfg(windows)]
use std::os::windows::io::AsHandle;
use std::{
    collections::HashSet,
    fs::File,
    future::ready,
    io,
    path::PathBuf,
    pin::pin,
    sync::Arc,
    thread::{self, JoinHandle},
    time::Duration,
};

use futures_util::{StreamExt, stream};
use sepulkit_core::agent::Input;
use sepulkit_link::{
    pass::{Giver, Listener, Taker},
    place::Place,
};
use sepulkit_supervisor::{
    message::Heir,
    version::{self, Versions},
};
use sepulkit_tools::{Held, Hidden, Ongoing};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    runtime::Builder,
    sync::{mpsc::unbounded_channel, oneshot},
    task::{JoinSet, spawn_blocking},
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::{host::Host, keys, session::Job};

/// How a command is packed, see [`Ongoing::take`]. If that changes so much that others can't read it any
/// more, it gets another number.
const FORMAT: u32 = 1;

/// The same for the servers of build tools, see [`Ongoing::take_servers`]. Hosts before 0.9 don't know them.
const SERVERS: u32 = 2;

/// Comes before them. A command never begins like this.
const SERVERS_COME: &[u8] = b"servers ";

/// How long the old host gives its commands away. Usually, that's a matter of milliseconds. But if the
/// computer is busy, for example because agents build something, a session can take seconds to save
/// anything.
const LONGEST: Duration = Duration::from_secs(10);

/// How long its sessions have to let go of what they still wait for. It includes the last second that a
/// command gets to end by itself.
const LONGEST_LETTING_GO: Duration = Duration::from_secs(9);

/// How long it may take to find out whether it works at all.
const LONGEST_TRY: Duration = Duration::from_secs(3);

/// How long the next host may take to hear the last words of the old one.
const LONGEST_GOODBYE: Duration = Duration::from_secs(1);

/// So many commands let go at the same time.
const AT_ONCE: usize = 100;

/// Stands for a command in a try. Something that does nothing comes with it.
const TRY: &[u8] = b"";
const NOTHING: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// How often to say that somebody still needs a version.
const KEEP_AGAIN: Duration = version::YOUNG.checked_div(3).unwrap();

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
    /// `None` if it can look after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

/// What the old host says to that, if there's no problem.
#[derive(Debug, Serialize, Deserialize)]
struct Decision {
    /// From now on, the next host has it.
    is_yours: bool,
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
    pub fn start(place: &Place, instance: Uuid, hidden: &Hidden) -> io::Result<Self> {
        let mut pipe = place.pipe.clone().into_os_string();
        // In the folder of a socket, only known names can be cleaned up.
        pipe.push("-next");
        let pipe = PathBuf::from(pipe);
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let mut listener = runtime.block_on(Listener::bind(&pipe))?;
        let ongoing = Ongoing::new(hidden.clone());
        let taken = ongoing.clone();
        let (folder, hidden) = (place.folder.clone(), hidden.clone());
        let (end, ended) = oneshot::channel();
        let run = move || {
            runtime.block_on(async {
                let mut visitors = JoinSet::new();
                let listen = async {
                    loop {
                        match listener.accept().await {
                            Ok(taker) => {
                                // The user may have added one since this host is waiting.
                                keys::hide_all(&folder, &hidden);
                                visitors.spawn(take(taker, instance, taken.clone()));
                            }
                            Err(error) => {
                                tracing::warn!(%error, "couldn't listen to the last host");
                                sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                };
                tokio::select! {
                    () = listen => {}
                    _ = ended => {}
                }
                // By now, the last host is gone. But on a busy computer, its last words may still wait.
                let gone = async { while visitors.join_next().await.is_some() {} };
                let _ = timeout(LONGEST_GOODBYE, gone).await;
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
        let formats = vec![FORMAT, SERVERS];
        let greeting = Greeting { instance, formats };
        taker.say(&serde_json::to_vec(&greeting)?).await?;
        while let Some((package, things)) = taker.take().await? {
            if package == TRY {
                let problem = (things.len() != 1).then(|| "something is missing".to_owned());
                taker.say(&serde_json::to_vec(&Answer { problem })?).await?;
                continue;
            }
            if let Some(servers) = package.strip_prefix(SERVERS_COME) {
                let problem = ongoing.take_servers(servers, things).err();
                taker.say(&serde_json::to_vec(&Answer { problem })?).await?;
                continue;
            }
            let (offered, problem) = match ongoing.take(&package, things) {
                Ok(offered) => (Some(offered), None),
                Err(problem) => (None, Some(problem)),
            };
            if let Some(problem) = &problem {
                tracing::warn!(problem, "couldn't take over a command");
            }
            taker.say(&serde_json::to_vec(&Answer { problem })?).await?;
            let Some(offered) = offered else { continue };
            let Some((decision, _)) = taker.take().await? else {
                return Err(io::ErrorKind::UnexpectedEof.into());
            };
            if read::<Decision>(&decision)?.is_yours {
                offered.accept();
                tracing::info!("a command goes on in this version");
            }
        }
        Ok::<_, io::Error>(())
    };
    if let Err(error) = taking.await {
        tracing::warn!(%error, "the last host has gone in the middle of a sentence");
    }
}

/// Whether commands can really go on in this host. A virus scanner may not like it if one process takes
/// something out of another one, for example. Then somebody has to decide about them after all.
pub async fn can_take(heir: &Heir) -> bool {
    let tried = async {
        let mut giver = greet(heir, FORMAT).await?;
        let nothing = File::open(NOTHING)?;
        #[cfg(windows)]
        let nothing = nothing.as_handle();
        #[cfg(unix)]
        let nothing = nothing.as_fd();
        giver.give(TRY, &[nothing]).await?;
        match read::<Answer>(&giver.hear().await?)?.problem {
            None => Ok(()),
            Some(problem) => Err(io::Error::other(problem)),
        }
    };
    let tried = timeout(LONGEST_TRY, tried).await;
    let problem = tried.map_or_else(|_| Some(io::ErrorKind::TimedOut.into()), Result::err);
    if let Some(error) = &problem {
        tracing::warn!(%error, "commands can't go on in the next version");
    }
    problem.is_none()
}

/// Gives everything that can go on without this host to the next one. The agents don't start anything any
/// more, and calls that wait for a command return without it.
pub async fn give(host: &Arc<Host>, heir: &Heir) {
    match within(LONGEST, give_all(host, heir)).await {
        Ok(0) => {}
        Ok(count) => tracing::info!(count, "these commands go on in the next version"),
        Err(error) => tracing::warn!(%error, "some commands can't go on in the next version"),
    }
    if let Err(error) = within(LONGEST_TRY, give_servers(host, heir)).await {
        tracing::warn!(%error, "build servers can't go on in the next version");
    }
}

async fn within<T>(limit: Duration, work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    let done = timeout(limit, work).await;
    done.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}

async fn give_all(host: &Arc<Host>, heir: &Heir) -> io::Result<usize> {
    let (calls, heard) = unbounded_channel();
    // Some of these have run for hours, so they don't wait for any session. If one couldn't save that
    // its command goes on, its agent doesn't know it in the next host, and it ends there.
    let _ = calls.send(host.ongoing.on_their_own());
    host.sessions.tell_all(|| Job::LetGo(calls.clone()));
    // When all sessions have answered, nothing more comes.
    drop(calls);
    let calls = stream::unfold(heard, async |mut heard| Some((heard.recv().await?, heard)));
    let calls = calls.take_until(sleep(LONGEST_LETTING_GO));
    let mut known = HashSet::new();
    let calls = calls.flat_map(stream::iter);
    let calls = calls.filter(|call| ready(known.insert(*call)));
    // One that takes longer doesn't hold up the others.
    let held = calls.map(|call| host.ongoing.hold(call));
    let mut held = pin!(held.buffer_unordered(AT_ONCE).filter_map(ready));
    let (mut giver, mut count) = (None, 0);
    while let Some(held) = held.next().await {
        let giver = match &mut giver {
            Some(giver) => giver,
            None => giver.insert(greet(heir, FORMAT).await?),
        };
        count += usize::from(give_one(host, giver, held).await?);
    }
    Ok(count)
}

/// Gives away all servers of build tools.
async fn give_servers(host: &Arc<Host>, heir: &Heir) -> io::Result<()> {
    let all = host.ongoing.servers_for_next();
    if all.is_empty() {
        return Ok(());
    }
    let mut giver = greet(heir, SERVERS).await?;
    for (package, things) in &all {
        let package = [SERVERS_COME, package].concat();
        #[cfg(windows)]
        let things: Vec<_> = things.iter().map(AsHandle::as_handle).collect();
        #[cfg(unix)]
        let things: Vec<_> = things.iter().map(AsFd::as_fd).collect();
        giver.give(&package, &things).await?;
        if let Some(problem) = read::<Answer>(&giver.hear().await?)?.problem {
            return Err(io::Error::other(problem));
        }
    }
    host.ongoing.let_servers_go();
    Ok(())
}

/// Finds the next host, if it understands this one.
async fn greet(heir: &Heir, format: u32) -> io::Result<Giver> {
    let mut giver = Giver::connect(&heir.pipe).await?;
    let greeting: Greeting = read(&giver.hear().await?)?;
    if greeting.instance != heir.instance {
        return Err(io::Error::other("another host is there"));
    }
    if !greeting.formats.contains(&format) {
        return Err(io::Error::other("it needs to know something else"));
    }
    Ok(giver)
}

/// Returns whether the next host has it now.
async fn give_one(host: &Arc<Host>, giver: &mut Giver, held: Held) -> io::Result<bool> {
    let call = held.call();
    let problem = match held.pack() {
        Ok((package, things)) => {
            giver.give(&package, &things).await?;
            read::<Answer>(&giver.hear().await?)?.problem
        }
        Err(problem) => Some(problem),
    };
    if let Some(problem) = problem {
        tracing::warn!(%call, problem, "a command can't move");
        return Ok(false);
    }
    let is_yours = held.goes();
    let decision = serde_json::to_vec(&Decision { is_yours })?;
    giver.give(&decision, &[]).await?;
    if is_yours {
        let session = held.session();
        held.has_moved();
        let moved = Job::Report(Input::BackgroundMoved { call });
        host.sessions.tell(session, moved);
    }
    Ok(is_yours)
}

/// Commands of an earlier version may still look for its programs, so that version has to stay as long as
/// they run.
pub async fn keep_versions(ongoing: Ongoing, versions: Versions) {
    loop {
        let (programs, versions) = (ongoing.programs(), versions.clone());
        let keep = move || {
            for folder in programs {
                if let Err(error) = versions.keep(&folder) {
                    tracing::warn!(%error, "couldn't keep a version: {}", folder.display());
                }
            }
        };
        let _ = spawn_blocking(keep).await;
        sleep(KEEP_AGAIN).await;
    }
}

fn read<T: DeserializeOwned>(words: &[u8]) -> io::Result<T> {
    Ok(serde_json::from_slice(words)?)
}

#[cfg(test)]
mod tests {
    use sepulkit_supervisor::state::Process;
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn a_host_that_waits_says_who_it_is_and_what_it_understands() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::new(&folder.path().join("data")).unwrap();
        std::fs::create_dir_all(&place.folder).unwrap();
        let instance = Uuid::from_u128(7);
        let waiting = Waiting::start(&place, instance, &Hidden::default()).unwrap();
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let connect = || runtime.block_on(Giver::connect(&waiting.pipe));
        let mut giver = connect().unwrap();
        let hear = |giver: &mut Giver| runtime.block_on(giver.hear());
        let greeting: Value = read(&hear(&mut giver).unwrap()).unwrap();
        assert_eq!(greeting, json!({ "instance": instance, "formats": [1, 2] }));
        // Whatever it can't take, it says so, and the next one may be better.
        for odd in [&b"{}"[..], b"no JSON", b"servers {}", TRY] {
            runtime.block_on(giver.give(odd, &[])).unwrap();
            let answer: Answer = read(&hear(&mut giver).unwrap()).unwrap();
            assert!(answer.problem.is_some());
        }
        // Another one can come, too.
        let heir = |instance| Heir {
            instance,
            process: Process {
                number: 1,
                started: 0,
            },
            pipe: waiting.pipe.clone(),
        };
        let (right, wrong) = (heir(instance), heir(Uuid::from_u128(8)));
        assert!(runtime.block_on(can_take(&right)));
        assert!(!runtime.block_on(can_take(&wrong)));
        assert!(waiting.end().sessions().is_empty());
        assert!(!runtime.block_on(can_take(&right)), "nobody is there");
        assert!(hear(&mut giver).is_err());
    }

    /// Other versions may say more.
    #[test]
    fn a_later_version_is_understood() {
        let greeting = json!({ "instance": Uuid::nil(), "formats": [1, 2], "mood": "fine" });
        let greeting: Greeting = read(greeting.to_string().as_bytes()).unwrap();
        assert!(greeting.formats.contains(&FORMAT));
        let decision = json!({ "is_yours": true, "mood": "fine" });
        let decision: Decision = read(decision.to_string().as_bytes()).unwrap();
        assert!(decision.is_yours);
        for (answer, is_fine) in [(json!({}), true), (json!({ "problem": "x" }), false)] {
            let answer: Answer = read(answer.to_string().as_bytes()).unwrap();
            assert_eq!(answer.problem.is_none(), is_fine);
        }
    }
}
