//! The host: sessions, the loop, commands and storage.
//!
//! One task owns everything and handles one message at a time, so "save, then act" is simply the order of the code.

use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use self_handover::ipc::{self, Incoming, Listener, Outgoing};
use self_handover::platform::{Job, Launch, Process, What, no_error_dialogs, raise_priority};
use self_handover::proto::{
    ClientToHost, HostToClient, HostToSupervisor, Phase, RunningCommand, SupervisorToHost,
};
use self_handover::pulse::{self, Work};
use self_handover::store::{Call, Index, Next, Reply, Store};
use self_handover::{BUILD, Flavour, Root, Settings, flavour, inspect, new_id, retry};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// How much of a command's output the model gets. The full text stays in a file.
const OUTPUT_LIMIT: usize = 8 * 1024;

#[derive(Clone)]
struct Args {
    root: Root,
    instance: String,
    version: String,
    supervisor: PathBuf,
    standby: bool,
}

impl Args {
    fn read() -> Result<Args> {
        let mut values = HashMap::new();
        let mut standby = false;
        let mut args = std::env::args().skip(1);
        while let Some(name) = args.next() {
            if name == "--standby" {
                standby = true;
            } else {
                let value = args.next().ok_or_else(|| format!("{name} needs a value"))?;
                values.insert(name, value);
            }
        }
        let mut take = |name: &str| {
            values
                .remove(name)
                .ok_or_else(|| format!("{name} is missing"))
        };
        Ok(Args {
            root: Root(take("--root")?.into()),
            instance: take("--instance")?,
            version: take("--version")?,
            supervisor: take("--supervisor")?.into(),
            standby,
        })
    }

    /// Kill points are named after the part a host plays, not after its version.
    fn kill_point(&self, name: &str) {
        self.root.kill_point(&format!(
            "{}-{name}",
            if self.standby { "new" } else { "old" }
        ));
    }
}

enum Input {
    Joined {
        client: u64,
        out: Outgoing,
    },
    Said {
        client: u64,
        message: ClientToHost,
    },
    Left {
        client: u64,
    },
    /// There's a new link to the supervisor. It may be a restarted one that knows nothing yet.
    Linked,
    Answered {
        session: String,
        prompt: String,
        request: u64,
        reply: Reply,
    },
    /// The command is running now and can be stopped.
    Started {
        session: String,
        call: String,
        job: Arc<Job>,
    },
    Ended {
        session: String,
        call: String,
        result: Value,
    },
}

/// The connection to the supervisor. Survives its restarts.
#[derive(Clone)]
struct Link {
    phase: Arc<watch::Sender<Phase>>,
    messages: mpsc::UnboundedSender<HostToSupervisor>,
}

impl Link {
    fn now(&self, phase: Phase) {
        self.phase.send_if_modified(|current| {
            let changed = *current != phase;
            *current = phase;
            changed
        });
    }

    fn send(&self, message: HostToSupervisor) {
        let _ = self.messages.send(message);
    }
}

fn main() -> Result<()> {
    let args = Args::read()?;
    no_error_dialogs();
    match flavour() {
        Flavour::CrashAtStart => panic!("broken on purpose: crash at start"),
        Flavour::HangAtStart => hang(),
        _ => {}
    }
    // The main loop runs on this thread. Everything that talks to others has its own, so it can still answer.
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(run(args))
}

fn hang() -> ! {
    loop {
        std::thread::park();
    }
}

async fn run(args: Args) -> Result<()> {
    let settings = Settings::load(&args.root)?;
    if settings.high_priority {
        raise_priority();
    }
    let (inbox, inputs) = mpsc::unbounded_channel();
    let (phase, phases) = watch::channel(Phase::Starting);
    let (messages, queue) = mpsc::unbounded_channel();
    let (orders, mut supervisor) = mpsc::unbounded_channel();
    let link = Link {
        phase: Arc::new(phase),
        messages,
    };
    tokio::spawn(stay_linked(
        args.clone(),
        settings.clone(),
        phases,
        queue,
        inbox.clone(),
        orders,
    ));

    if args.standby {
        // Whatever can be checked without touching a session belongs here, while the old version still serves.
        run_check_command(&args)?;
        args.kill_point("ready");
        link.now(Phase::Ready);
        loop {
            match supervisor.recv().await {
                Some(SupervisorToHost::TakeOver) => break,
                Some(_) => {}
                None => return Ok(()),
            }
        }
    }

    link.now(Phase::TakingOver);
    let ready = {
        let _work = Work::start();
        Core::take_over(&args, settings, link.clone(), inbox)
    };
    let (core, listener, lock) = match ready {
        Ok(ready) => ready,
        Err(error) => {
            // The supervisor decides what happens next. This only makes sure it hears the reason.
            link.now(Phase::Unhealthy(error.to_string()));
            tokio::time::sleep(Duration::from_secs(30)).await;
            return Err(error);
        }
    };
    let result = core.serve(inputs, supervisor, listener).await;
    args.kill_point("closed");
    drop(lock);
    result
}

/// Reports to the supervisor, and starts it again if it's gone.
async fn stay_linked(
    args: Args,
    settings: Settings,
    mut phases: watch::Receiver<Phase>,
    mut queue: mpsc::UnboundedReceiver<HostToSupervisor>,
    inbox: mpsc::UnboundedSender<Input>,
    orders: mpsc::UnboundedSender<SupervisorToHost>,
) {
    let mut lost = Instant::now();
    loop {
        let Ok((mut incoming, out)) = ipc::connect(&args.root.pipe("supervisor")).await else {
            if lost.elapsed() > Duration::from_millis(settings.supervisor_ms) {
                if let Err(error) = start_supervisor(&args) {
                    eprintln!("couldn't start the supervisor: {error}");
                }
                lost = Instant::now();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        };
        out.send(&HostToSupervisor::Hello {
            instance: args.instance.clone(),
            version: args.version.clone(),
            pid: std::process::id(),
            phase: phases.borrow_and_update().clone(),
        });
        let _ = inbox.send(Input::Linked);
        loop {
            tokio::select! {
                message = incoming.next() => match message {
                    Some(SupervisorToHost::Ping { sent_ms }) => {
                        let (busy_ms, on_disk) = pulse::now();
                        out.send(&HostToSupervisor::Pong { sent_ms, busy_ms, on_disk });
                    }
                    Some(message) => { let _ = orders.send(message); }
                    None => break,
                },
                changed = phases.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    out.send(&HostToSupervisor::Now { phase: phases.borrow_and_update().clone() });
                }
                Some(message) = queue.recv() => out.send(&message),
            }
        }
        lost = Instant::now();
    }
}

fn start_supervisor(args: &Args) -> Result<()> {
    let output = OpenOptions::new()
        .create(true)
        .append(true)
        .open(args.root.log("supervisor"))?;
    let arguments = ["--root".to_owned(), args.root.0.display().to_string()];
    let mut launch = Launch {
        what: What::Program(&args.supervisor, &arguments),
        folder: &args.root.0,
        variables: &[],
        output: &output,
        job: None,
        leave_job: true,
    };
    if launch.start().is_err() {
        // Something around us, such as the test, may forbid leaving its job. Staying in it is fine too.
        launch.leave_job = false;
        launch.start()?;
    }
    Ok(())
}

/// Starts a command the way the shell tool does and waits for it.
fn run_check_command(args: &Args) -> Result<()> {
    let name = format!("check-{}", args.instance);
    let (_job, process) = start_command(args, &name, "exit 7", &[])?;
    // On a busy computer this can take a while. It costs nothing, because the old version still serves.
    match process.wait(Some(Duration::from_secs(30))) {
        Some(7) => Ok(()),
        Some(code) => Err(format!("a test command ended with {code} instead of 7").into()),
        None => Err("a test command didn't end".into()),
    }
}

fn start_command(
    args: &Args,
    name: &str,
    command: &str,
    variables: &[(&str, String)],
) -> Result<(Job, Process)> {
    let output = retry("create output", || File::create(args.root.output(name)))?;
    let job = Job::deadly(&format!("command-{name}"))?;
    let launch = Launch {
        what: What::Shell(command),
        folder: &args.root.0,
        variables,
        output: &output,
        job: Some(&job),
        leave_job: false,
    };
    let process = retry("start command", || launch.start())?;
    Ok((job, process))
}

/// Runs a command to its end and returns what the model gets to see. An error means that it never ran.
fn execute(
    args: &Args,
    session: &str,
    call: &Call,
    started: impl FnOnce(Arc<Job>),
) -> Result<Value> {
    // The command finds the `sepulkit` program of the version it runs under.
    let mut folders = vec![args.root.version(&args.version)];
    folders.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let variables = [
        (
            "PATH",
            std::env::join_paths(folders)?
                .to_string_lossy()
                .into_owned(),
        ),
        ("SEPULKIT_ROOT", args.root.0.display().to_string()),
        ("SEPULKIT_SESSION", session.to_owned()),
        ("SEPULKIT_CALL", call.id.clone()),
    ];
    let (job, process) = start_command(args, &call.id, &call.command, &variables)?;
    let job = Arc::new(job);
    started(job.clone());
    let code = process.wait(None).unwrap_or(u32::MAX);

    // From here on it has run. Nothing that goes wrong now may sound as if it hadn't, or the model runs it again.
    if let Err(error) = job.terminate() {
        eprintln!("couldn't end what {} left behind: {error}", call.id);
    }
    let output = match retry("read output", || fs::read(args.root.output(&call.id))) {
        Ok(output) => String::from_utf8_lossy(&output[output.len().saturating_sub(OUTPUT_LIMIT)..])
            .into_owned(),
        Err(error) => format!("(The command ran, but its output can't be read: {error})"),
    };
    Ok(json!({"code": code, "output": output}))
}
struct Core {
    args: Args,
    settings: Settings,
    link: Link,
    inbox: mpsc::UnboundedSender<Input>,
    index: Index,
    /// The sessions with unfinished work, and those that someone looked at since this host started.
    sessions: BTreeMap<String, Session>,
    clients: HashMap<u64, Client>,
    drain: Option<Drain>,
    requests: u64,
    since: Instant,
}

struct Session {
    store: Store,
    /// Whether the next host will find it in the index.
    indexed: bool,
    running: HashMap<String, Running>,
    /// The model request we're waiting for.
    asking: Option<u64>,
    /// The handovers it asked for that haven't arrived or failed yet, as ID and version. It does nothing new until
    /// then.
    handovers: Vec<(String, String)>,
}

struct Running {
    /// Missing while the command is being started.
    job: Option<Arc<Job>>,
    command: String,
    since: Instant,
    interrupted: bool,
}

impl Running {
    fn stop(&self) {
        if let Some(Err(error)) = self.job.as_ref().map(|job| job.terminate()) {
            eprintln!("couldn't stop a command: {error}");
        }
    }
}

struct Client {
    out: Outgoing,
    /// The last event sent, by session.
    follows: HashMap<String, i64>,
}

struct Drain {
    swap: String,
    until: Instant,
    /// The user was asked what to do about commands that outlast the grace period.
    asked: bool,
}

impl Core {
    /// Opens the sessions and checks that this version can work with them. Clients can't connect before that.
    fn take_over(
        args: &Args,
        settings: Settings,
        link: Link,
        inbox: mpsc::UnboundedSender<Input>,
    ) -> Result<(Core, Listener, File)> {
        let start = Instant::now();
        let lock = lock(&args.root.lock("host"))?;
        args.kill_point("locked");
        if flavour() == Flavour::HangInTakeover {
            hang();
        }

        let locked = start.elapsed();
        let everything = session_files(&args.root)?;
        let index = Index::open(&args.root.index(), || everything)?;
        let (mut sessions, mut done) = (BTreeMap::new(), Vec::new());
        for id in index.all()? {
            let session = match open_session(args, &id) {
                Ok(session) => session,
                // If the version before could open it, the fault is ours, and going back helps. If it couldn't
                // either, this one session is lost for now, but that mustn't stop all others or every update.
                Err(error) if args.standby && !index.is_damaged(&id)? => {
                    return Err(format!("can't open session {id}: {error}").into());
                }
                Err(error) => {
                    eprintln!("can't open session {id}, going on without it: {error}");
                    index.set_damaged(&id, &error.to_string())?;
                    continue;
                }
            };
            if session.handovers.is_empty() && session.store.is_done()? {
                done.push(id);
            } else {
                sessions.insert(
                    id,
                    Session {
                        indexed: true,
                        ..session
                    },
                );
            }
        }
        index.remove(&done)?;
        let opened = start.elapsed();
        args.kill_point("opened");
        if flavour() == Flavour::Unhealthy {
            return Err("broken on purpose: the health check fails".into());
        }

        // The last step, because from here on clients come in.
        let listener = retry("open host pipe", || Listener::bind(&args.root.pipe("host")))?;
        eprintln!(
            "TOOK OVER: {} ms for the lock, {} for {} unfinished sessions and {} finished ones, {} for the pipe",
            locked.as_millis(),
            (opened - locked).as_millis(),
            sessions.len(),
            done.len(),
            (start.elapsed() - opened).as_millis(),
        );
        let core = Core {
            args: args.clone(),
            settings,
            link,
            inbox,
            index,
            sessions,
            clients: HashMap::new(),
            drain: None,
            requests: 0,
            since: Instant::now(),
        };
        Ok((core, listener, lock))
    }

    async fn serve(
        mut self,
        mut inputs: mpsc::UnboundedReceiver<Input>,
        mut supervisor: mpsc::UnboundedReceiver<SupervisorToHost>,
        mut listener: Listener,
    ) -> Result<()> {
        self.link.now(Phase::Serving);
        self.ask_for_handovers();
        self.advance_all()?;
        self.args.kill_point("serving");

        let mut tick = tokio::time::interval(Duration::from_millis(50));
        let mut joined = 0;
        loop {
            // In this order. With a long queue of other work, a host would otherwise look dead to the supervisor.
            tokio::select! {
                biased;
                Some(message) = supervisor.recv() => {
                    let _work = Work::start();
                    if !self.supervisor_said(message)? {
                        break;
                    }
                }
                _ = tick.tick() => {
                    let _work = Work::start();
                    self.tick()?;
                }
                accepted = listener.accept() => {
                    let (incoming, out) = accepted?;
                    joined += 1;
                    tokio::spawn(listen(joined, incoming, out, self.inbox.clone()));
                }
                Some(input) = inputs.recv() => {
                    let _work = Work::start();
                    self.handle(input)?;
                }
            }
        }

        // Prompts that arrive from here on aren't saved and aren't acknowledged, so their clients send them again.
        self.args.kill_point("releasing");
        for client in self.clients.values() {
            client.out.send(&HostToClient::Leaving);
        }
        self.sessions.clear();
        tokio::time::sleep(Duration::from_millis(10)).await;
        Ok(())
    }

    fn handle(&mut self, input: Input) -> Result<()> {
        match input {
            Input::Joined { client, out } => {
                out.send(&HostToClient::Welcome {
                    version: self.args.version.clone(),
                    build: BUILD.into(),
                    instance: self.args.instance.clone(),
                });
                self.clients.insert(
                    client,
                    Client {
                        out,
                        follows: HashMap::new(),
                    },
                );
                self.ask_user(Some(client));
            }
            Input::Left { client } => drop(self.clients.remove(&client)),
            Input::Said { client, message } => self.client_said(client, message)?,
            Input::Linked => self.ask_for_handovers(),
            Input::Answered {
                session: id,
                prompt,
                request,
                reply,
            } => {
                let Some(session) = self.sessions.get_mut(&id) else {
                    return Ok(());
                };
                // An answer we stopped waiting for is dropped. Asking again does no harm.
                if session.asking != Some(request) {
                    return Ok(());
                }
                session.asking = None;
                session.store.save_reply(&prompt, &reply)?;
                self.step_ended(&id)?;
            }
            Input::Started { session, call, job } => {
                let Some(session) = self.sessions.get_mut(&session) else {
                    return Ok(());
                };
                let Some(running) = session.running.get_mut(&call) else {
                    return Ok(());
                };
                running.job = Some(job);
                if running.interrupted {
                    running.stop();
                }
            }
            Input::Ended {
                session: id,
                call,
                result,
            } => {
                let Some(session) = self.sessions.get_mut(&id) else {
                    return Ok(());
                };
                let Some(running) = session.running.remove(&call) else {
                    return Ok(());
                };
                let state = if running.interrupted {
                    "interrupted"
                } else {
                    "finished"
                };
                session.store.finish(&call, state, &result)?;
                self.args.root.kill_point("host-result-saved");
                self.step_ended(&id)?;
            }
        }
        Ok(())
    }

    fn client_said(&mut self, client: u64, message: ClientToHost) -> Result<()> {
        let Some(out) = self.clients.get(&client).map(|client| client.out.clone()) else {
            return Ok(());
        };
        // A session that can't be opened is a problem of whoever asks for it, not of this host.
        if let ClientToHost::Follow { session, .. } | ClientToHost::Prompt { session, .. } =
            &message
            && let Err(error) = self.session(session)
        {
            out.send(&HostToClient::Refused {
                reason: format!("can't open session {session}: {error}"),
            });
            return Ok(());
        }
        match message {
            ClientToHost::Follow { session, after } => {
                if let Some(client) = self.clients.get_mut(&client) {
                    client.follows.insert(session.clone(), after);
                }
                self.publish(&session)?;
            }
            ClientToHost::Prompt {
                session: id,
                id: prompt,
                text,
            } => {
                if !is_name(&prompt) {
                    out.send(&HostToClient::Refused {
                        reason: "that isn't a prompt ID".into(),
                    });
                    return Ok(());
                }
                let Some(session) = self.sessions.get_mut(&id) else {
                    return Ok(());
                };
                if !session.indexed {
                    self.index.add(std::slice::from_ref(&id))?;
                    self.args.root.kill_point("host-indexed");
                    session.indexed = true;
                }
                let (seq, duplicate) = session.store.accept(&prompt, &text)?;
                self.args.root.kill_point("host-prompt-saved");
                out.send(&HostToClient::Accepted {
                    id: prompt,
                    seq,
                    duplicate,
                });
                self.publish(&id)?;
                self.advance(&id)?;
            }
            ClientToHost::Decide { swap, interrupt } => {
                if interrupt
                    && self
                        .drain
                        .as_ref()
                        .is_some_and(|drain| drain.asked && drain.swap == swap)
                {
                    for running in self
                        .sessions
                        .values_mut()
                        .flat_map(|session| session.running.values_mut())
                    {
                        running.interrupted = true;
                        running.stop();
                    }
                }
            }
            ClientToHost::Handover {
                session: id,
                call,
                version,
            } => {
                let sound = inspect(&self.args.root, &version);
                let Some(session) = self.sessions.get_mut(&id) else {
                    out.send(&HostToClient::Refused {
                        reason: "no such session".into(),
                    });
                    return Ok(());
                };
                let refusal = match (session.handovers.first(), sound) {
                    (Some((swap, _)), _) => {
                        Some(format!("this session already asked for a handover: {swap}"))
                    }
                    (None, Err(reason)) => Some(reason),
                    (None, Ok(())) => None,
                };
                if let Some(reason) = refusal {
                    out.send(&HostToClient::Refused { reason });
                    return Ok(());
                }
                let swap = new_id("swap");
                self.index.add_handover(&swap, &id)?;
                session.store.save_handover(&swap, &call, &version)?;
                self.args.root.kill_point("host-handover-saved");
                // Set before the answer goes out, so the session can't start another step on this version.
                session.handovers.push((swap.clone(), version.clone()));
                out.send(&HostToClient::HandoverSaved { swap: swap.clone() });
                self.link.send(HostToSupervisor::Handover { swap, version });
                self.publish(&id)?;
            }
        }
        Ok(())
    }

    fn supervisor_said(&mut self, message: SupervisorToHost) -> Result<bool> {
        match message {
            // Answered before it gets here, see `stay_linked`.
            SupervisorToHost::Ping { .. } => {}
            SupervisorToHost::TakeOver => {}
            SupervisorToHost::Drain { swap } => {
                if self.drain.is_none() {
                    let until = Instant::now() + Duration::from_millis(self.settings.grace_ms);
                    self.drain = Some(Drain {
                        swap,
                        until,
                        asked: false,
                    });
                    self.link.now(Phase::Draining);
                    self.args.kill_point("draining");
                    self.report_drained();
                }
            }
            SupervisorToHost::Resume => {
                if self.drain.take().is_some() {
                    self.link.now(Phase::Serving);
                    self.advance_all()?;
                }
            }
            SupervisorToHost::Release => {
                if self.drain.is_some() && self.is_idle() {
                    return Ok(false);
                }
                eprintln!("told to leave while something is running, so it stays");
            }
            SupervisorToHost::Outcome {
                swap, ok, detail, ..
            } => {
                let Some(id) = self.index.who_asked(&swap)? else {
                    return Ok(true);
                };
                if let Err(error) = self.session(&id) {
                    eprintln!("can't tell session {id} how its handover ended: {error}");
                    return Ok(true);
                }
                let Some(session) = self.sessions.get_mut(&id) else {
                    return Ok(true);
                };
                if session.store.conclude(&swap, ok, &detail)? {
                    session.handovers.retain(|(open, _)| *open != swap);
                    self.publish(&id)?;
                    self.advance(&id)?;
                }
            }
        }
        Ok(true)
    }

    fn tick(&mut self) -> Result<()> {
        if self.args.standby && self.args.root.is_armed("disk-stalls") {
            pulse::stall_disk(8_000);
        }
        if self.since.elapsed() > Duration::from_millis(700) {
            match flavour() {
                Flavour::CrashSoon => panic!("broken on purpose: crash soon after taking over"),
                Flavour::HangSoon => hang(),
                _ => {}
            }
        }
        if flavour() == Flavour::CrashLater && self.since.elapsed() > Duration::from_millis(2_500) {
            panic!("broken on purpose: crash after probation");
        }
        if let Some(drain) = &mut self.drain
            && !drain.asked
            && Instant::now() > drain.until
        {
            drain.asked = true;
            for session in self.sessions.values_mut() {
                // The next version asks the model again. Nothing has been acted on yet.
                session.asking = None;
            }
            self.ask_user(None);
            self.report_drained();
        }
        Ok(())
    }

    /// Asks all clients, or one that just joined, what to do about commands that outlast the grace period.
    fn ask_user(&self, only: Option<u64>) {
        let Some(drain) = self.drain.as_ref().filter(|drain| drain.asked) else {
            return;
        };
        let commands: Vec<RunningCommand> = self
            .sessions
            .iter()
            .flat_map(|(id, session)| {
                session
                    .running
                    .iter()
                    .map(|(call, running)| RunningCommand {
                        session: id.clone(),
                        call: call.clone(),
                        command: running.command.clone(),
                        running_ms: running.since.elapsed().as_millis() as u64,
                    })
            })
            .collect();
        if commands.is_empty() {
            return;
        }
        let question = HostToClient::Undecided {
            swap: drain.swap.clone(),
            commands,
        };
        for (_, client) in self
            .clients
            .iter()
            .filter(|(id, _)| only.is_none_or(|only| only == **id))
        {
            client.out.send(&question);
        }
    }

    fn ask_for_handovers(&self) {
        for (swap, version) in self
            .sessions
            .values()
            .flat_map(|session| session.handovers.clone())
        {
            self.link.send(HostToSupervisor::Handover { swap, version });
        }
    }

    fn is_idle(&self) -> bool {
        self.sessions
            .values()
            .all(|session| session.running.is_empty() && session.asking.is_none())
    }

    fn report_drained(&self) {
        if self.drain.is_some() && self.is_idle() {
            self.link.now(Phase::Drained);
        }
    }

    fn step_ended(&mut self, id: &str) -> Result<()> {
        self.publish(id)?;
        self.advance(id)?;
        self.report_drained();
        Ok(())
    }

    fn advance_all(&mut self) -> Result<()> {
        let ids: Vec<String> = self.sessions.keys().cloned().collect();
        ids.iter().try_for_each(|id| self.advance(id))
    }

    /// Does the next thing in a session, unless it's in the middle of a step or has to wait for a handover.
    fn advance(&mut self, id: &str) -> Result<()> {
        if self.drain.is_some() {
            return Ok(());
        }
        let Some(session) = self.sessions.get_mut(id) else {
            return Ok(());
        };
        if !session.handovers.is_empty() || session.asking.is_some() || !session.running.is_empty()
        {
            return Ok(());
        }
        match session.store.next_step()? {
            Next::Nothing => {}
            Next::Run(calls) => {
                for call in calls {
                    self.run(id, call)?;
                }
            }
            Next::Ask { prompt, items } => {
                self.requests += 1;
                let request = self.requests;
                session.asking = Some(request);
                let reply = fake_model(&items);
                let (inbox, session) = (self.inbox.clone(), id.to_owned());
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(reply.think_ms)).await;
                    let _ = inbox.send(Input::Answered {
                        session,
                        prompt,
                        request,
                        reply,
                    });
                });
            }
        }
        self.publish(id)
    }

    fn run(&mut self, id: &str, call: Call) -> Result<()> {
        let Some(session) = self.sessions.get_mut(id) else {
            return Ok(());
        };
        session.store.start(&call)?;
        self.args.root.kill_point("host-command-saved");
        let running = Running {
            job: None,
            command: call.command.clone(),
            since: Instant::now(),
            interrupted: false,
        };
        session.running.insert(call.id.clone(), running);

        // On a busy computer it can take seconds to start a program. The sessions mustn't wait for that.
        let (args, inbox, session) = (self.args.clone(), self.inbox.clone(), id.to_owned());
        std::thread::spawn(move || {
            let result = execute(&args, &session, &call, |job| {
                let _ = inbox.send(Input::Started {
                    session: session.clone(),
                    call: call.id.clone(),
                    job,
                });
            });
            let result = result
                .unwrap_or_else(|error| json!({"error": format!("couldn't be run: {error}")}));
            let _ = inbox.send(Input::Ended {
                session,
                call: call.id,
                result,
            });
        });
        Ok(())
    }
    /// Sends what's saved to everyone who follows the session. Nothing is shown that isn't saved.
    fn publish(&mut self, id: &str) -> Result<()> {
        let Some(session) = self.sessions.get(id) else {
            return Ok(());
        };
        for client in self.clients.values_mut() {
            let Some(last) = client.follows.get_mut(id) else {
                continue;
            };
            for event in session.store.events_after(*last)? {
                *last = event.seq;
                client.out.send(&HostToClient::Event {
                    session: id.into(),
                    event,
                });
            }
        }
        Ok(())
    }

    /// Makes sure that a session is open, and creates it if it's new.
    fn session(&mut self, id: &str) -> Result<()> {
        if !is_name(id) {
            return Err("that isn't a session name".into());
        }
        if !self.sessions.contains_key(id) {
            let session = open_session(&self.args, id)?;
            // It waits for a handover that may have ended long ago. Nobody will tell it unless we ask.
            for (swap, version) in session.handovers.clone() {
                self.index.add_handover(&swap, id)?;
                self.link.send(HostToSupervisor::Handover { swap, version });
            }
            self.sessions.insert(id.into(), session);
        }
        Ok(())
    }
}
fn session_files(root: &Root) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for file in fs::read_dir(root.sessions())? {
        let path = file?.path();
        if path.extension().is_some_and(|extension| extension == "db") {
            ids.push(
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    Ok(ids)
}
fn open_session(args: &Args, id: &str) -> Result<Session> {
    let mut store = Store::open(&args.root.sessions().join(format!("{id}.db")))?;
    store.check()?;
    store.recover()?;
    let (arrived, handovers): (Vec<_>, Vec<_>) = store
        .open_handovers()?
        .into_iter()
        .partition(|(_, version)| *version == args.version);
    for (swap, _) in arrived {
        store.arrive(&swap)?;
    }
    Ok(Session {
        store,
        indexed: false,
        running: HashMap::new(),
        asking: None,
        handovers,
    })
}

async fn listen(
    client: u64,
    mut incoming: Incoming,
    out: Outgoing,
    inbox: mpsc::UnboundedSender<Input>,
) {
    let _ = inbox.send(Input::Joined { client, out });
    while let Some(message) = incoming.next().await {
        let _ = inbox.send(Input::Said { client, message });
    }
    let _ = inbox.send(Input::Left { client });
}

/// Only the owner of this lock may touch the sessions. The previous owner has ended, but Windows may need a
/// moment to let go of its files.
fn lock(path: &Path) -> Result<File> {
    let file = retry("open lock file", || {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
    })?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(TryLockError::WouldBlock) => {
                return Err("another host still owns the sessions".into());
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    if start.elapsed() > Duration::from_millis(1) {
        eprintln!("RETRIED lock: {} ms", start.elapsed().as_millis());
    }
    Ok(file)
}

/// IDs become file names.
fn is_name(id: &str) -> bool {
    !id.is_empty() && id.len() < 100 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Answers like a model would, from nothing but the request. The prompt contains the script.
fn fake_model(items: &[String]) -> Reply {
    #[derive(Deserialize)]
    struct Script {
        steps: Vec<Reply>,
    }
    let Some(start) = items.iter().rposition(|item| item.starts_with("user: ")) else {
        return Reply::default();
    };
    let prompt = &items[start]["user: ".len()..];
    let answered = items[start..]
        .iter()
        .filter(|item| item.starts_with("assistant: "))
        .count();
    match serde_json::from_str::<Script>(prompt) {
        Ok(mut script) if answered < script.steps.len() => script.steps.swap_remove(answered),
        Ok(_) => Reply {
            say: "done".into(),
            ..Reply::default()
        },
        Err(_) => Reply {
            say: format!("ok: {prompt}"),
            ..Reply::default()
        },
    }
}
