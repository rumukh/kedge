//! A client as the UI would be one: it reconnects by itself, follows each session from where it left off and
//! repeats a prompt until it's acknowledged. It also remembers everything it was told, for the checks.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use self_handover::ipc::{self, Outgoing};
use self_handover::proto::{ClientToHost, Event, HostToClient, RunningCommand};
use self_handover::{Root, new_id};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Starts the supervisor, as the UI does when it finds nobody at home.
pub type Starter = Arc<dyn Fn() + Send + Sync>;

/// After this long without a host, the client starts the supervisor. If there is one, the new one just exits.
const ALONE: Duration = Duration::from_secs(3);

pub struct Client {
    seen: Arc<Mutex<Seen>>,
    orders: mpsc::UnboundedSender<Order>,
    task: JoinHandle<()>,
}

enum Order {
    Follow(String),
    Prompt(String),
    Decide { swap: String, interrupt: bool },
}

#[derive(Clone, Default)]
pub struct Seen {
    /// By session, in the order they came in.
    pub events: BTreeMap<String, Vec<Event>>,
    /// By ID.
    pub prompts: BTreeMap<String, Sent>,
    /// Those of them that have been run to the end.
    pub done: HashSet<String>,
    pub links: Vec<Connected>,
    pub questions: Vec<Question>,
    /// Times this client had to start the supervisor.
    pub rescues: u32,
    /// Anything a host said that it must not say.
    pub faults: Vec<String>,
}

#[derive(Clone)]
pub struct Sent {
    pub session: String,
    pub text: String,
    pub order: usize,
    pub at: Instant,
    pub accepted: Option<Accepted>,
    /// Times the host answered that it already had the prompt.
    pub duplicates: u32,
}

#[derive(Clone)]
pub struct Accepted {
    pub at: Instant,
    pub seq: i64,
}

#[derive(Clone)]
pub struct Connected {
    pub version: String,
    pub up: Instant,
    pub down: Option<Instant>,
}

#[derive(Clone)]
pub struct Question {
    pub at: Instant,
    pub swap: String,
    pub commands: Vec<RunningCommand>,
}

impl Client {
    pub fn start(root: &Root, starter: Starter) -> Client {
        let (orders, queue) = mpsc::unbounded_channel();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let task = tokio::spawn(run(root.pipe("host"), seen.clone(), queue, starter));
        Client { seen, orders, task }
    }

    pub fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().expect("no holder of this lock panics")
    }

    pub fn follow(&self, session: &str) {
        self.seen().events.entry(session.into()).or_default();
        let _ = self.orders.send(Order::Follow(session.into()));
    }

    /// Sends a prompt, now or as soon as there's a host. Returns its ID.
    pub fn prompt(&self, session: &str, text: &str) -> String {
        let id = new_id("p");
        let mut seen = self.seen();
        let sent = Sent {
            session: session.into(),
            text: text.into(),
            order: seen.prompts.len(),
            at: Instant::now(),
            accepted: None,
            duplicates: 0,
        };
        seen.prompts.insert(id.clone(), sent);
        drop(seen);
        let _ = self.orders.send(Order::Prompt(id.clone()));
        id
    }

    pub fn decide(&self, swap: &str, interrupt: bool) {
        let _ = self.orders.send(Order::Decide {
            swap: swap.into(),
            interrupt,
        });
    }

    /// Stops the client and returns what it has seen.
    pub fn stop(self) -> Seen {
        self.task.abort();
        self.seen().clone()
    }
}

impl Seen {
    pub fn has(&self, session: &str, wanted: impl Fn(&Event) -> bool) -> bool {
        self.events
            .get(session)
            .is_some_and(|events| events.iter().any(wanted))
    }

    /// How many of this client's prompts aren't done.
    pub fn open(&self) -> usize {
        self.prompts.len() - self.done.len()
    }

    pub fn open_in(&self, sessions: &[&str]) -> usize {
        self.prompts
            .iter()
            .filter(|(id, sent)| {
                sessions.contains(&sent.session.as_str()) && !self.done.contains(*id)
            })
            .count()
    }

    /// Prompts that had been sent, or were being typed, while there was no host to accept them.
    pub fn sent_while_away(&self) -> usize {
        let away: Vec<_> = self
            .links
            .windows(2)
            .filter_map(|pair| Some((pair[0].down?, pair[1].up)))
            .collect();
        let waited = |sent: &&Sent| {
            let accepted = sent.accepted.as_ref().map(|accepted| accepted.at);
            away.iter()
                .any(|(down, up)| sent.at < *up && accepted.is_none_or(|at| at > *down))
        };
        self.prompts.values().filter(waited).count()
    }

    /// For each time the host went away: until the client was connected again, and until a prompt was accepted.
    pub fn outages(&self) -> Vec<Outage> {
        let mut accepted: Vec<Instant> = self
            .prompts
            .values()
            .filter_map(|sent| sent.accepted.as_ref())
            .map(|accepted| accepted.at)
            .collect();
        accepted.sort();
        self.links
            .windows(2)
            .filter_map(|pair| {
                let down = pair[0].down?;
                Some(Outage {
                    to: pair[1].version.clone(),
                    connected: pair[1].up - down,
                    accepted: accepted
                        .iter()
                        .find(|at| **at >= pair[1].up)
                        .map(|at| *at - down),
                })
            })
            .collect()
    }
}

pub struct Outage {
    pub to: String,
    pub connected: Duration,
    pub accepted: Option<Duration>,
}

async fn run(
    pipe: String,
    seen: Arc<Mutex<Seen>>,
    mut orders: mpsc::UnboundedReceiver<Order>,
    starter: Starter,
) {
    let seen = || seen.lock().expect("no holder of this lock panics");
    let mut alone = Instant::now();
    loop {
        let Ok((mut incoming, out)) = ipc::connect(&pipe).await else {
            if alone.elapsed() > ALONE {
                seen().rescues += 1;
                starter();
                alone = Instant::now();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            continue;
        };
        let Some(HostToClient::Welcome { version, .. }) = incoming.next().await else {
            tokio::time::sleep(Duration::from_millis(5)).await;
            continue;
        };
        {
            let mut seen = seen();
            seen.links.push(Connected {
                version,
                up: Instant::now(),
                down: None,
            });
            for (session, events) in &seen.events {
                let after = events.last().map_or(0, |event| event.seq);
                out.send(&ClientToHost::Follow {
                    session: session.clone(),
                    after,
                });
            }
            let mut open: Vec<_> = seen
                .prompts
                .iter()
                .filter(|(_, sent)| sent.accepted.is_none())
                .collect();
            open.sort_by_key(|(_, sent)| sent.order);
            for (id, sent) in open {
                send(&out, id, sent);
            }
        }
        loop {
            tokio::select! {
                message = incoming.next() => match message {
                    Some(message) => hear(&mut seen(), message),
                    None => break,
                },
                order = orders.recv() => match order {
                    None => return,
                    Some(Order::Follow(session)) => out.send(&ClientToHost::Follow { session, after: 0 }),
                    // Already sent if it was waiting when the connection came up. Twice does no harm.
                    Some(Order::Prompt(id)) => send(&out, &id, &seen().prompts[&id]),
                    Some(Order::Decide { swap, interrupt }) => out.send(&ClientToHost::Decide { swap, interrupt }),
                },
            }
        }
        alone = Instant::now();
        if let Some(link) = seen().links.last_mut() {
            link.down = Some(alone);
        }
    }
}

fn send(out: &Outgoing, id: &str, sent: &Sent) {
    if sent.accepted.is_none() {
        out.send(&ClientToHost::Prompt {
            session: sent.session.clone(),
            id: id.into(),
            text: sent.text.clone(),
        });
    }
}

fn hear(seen: &mut Seen, message: HostToClient) {
    match message {
        HostToClient::Event { session, event } => {
            let events = seen.events.entry(session.clone()).or_default();
            let last = events.last().map_or(0, |event| event.seq);
            if event.seq == last + 1 {
                if event.kind == "prompt_done"
                    && let Some(id) = event.body["id"].as_str()
                    && seen.prompts.contains_key(id)
                {
                    seen.done.insert(id.into());
                }
                events.push(event);
            } else if events.contains(&event) {
                // Following a session twice repeats events. They must be the same ones.
            } else {
                seen.faults
                    .push(format!("{session}: event {} came after {last}", event.seq));
            }
        }
        HostToClient::Accepted { id, seq, duplicate } => {
            let Some(sent) = seen.prompts.get_mut(&id) else {
                seen.faults
                    .push(format!("accepted a prompt that was never sent: {id}"));
                return;
            };
            sent.duplicates += u32::from(duplicate);
            match &sent.accepted {
                Some(accepted) if accepted.seq != seq => {
                    seen.faults.push(format!(
                        "{id} was accepted as {} and as {seq}",
                        accepted.seq
                    ));
                }
                Some(_) => {}
                None => {
                    sent.accepted = Some(Accepted {
                        at: Instant::now(),
                        seq,
                    })
                }
            }
        }
        HostToClient::Undecided { swap, commands } => {
            seen.questions.push(Question {
                at: Instant::now(),
                swap,
                commands,
            });
        }
        HostToClient::Refused { reason } => seen.faults.push(format!("refused: {reason}")),
        HostToClient::Welcome { .. }
        | HostToClient::HandoverSaved { .. }
        | HostToClient::Leaving => {}
    }
}
