//! Processes die at random moments. Nothing is lost, and nothing happens twice.
//!
//! Several scripts work with a few sessions at once. Each runs `sepulkit` as a program, and runs the
//! same command again if that was killed. Some of them are on another device, and the network
//! between the two breaks all the time. Hosts are killed all the time as well, commands now and
//! then, and three clients watch everything. At the end, three independent records have to agree:
//! what the sessions say, what the commands have written into their ledger, and what the clients saw.
//!
//! Nobody may wait in vain either. If somebody does, the test says for what.
//!
//! `SEPULKIT_KILLS` says how many hosts have to die.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env, fs,
    process::{Child, Output, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ahp_types::state::{MessageKind, ResponsePart, ToolCallState, Turn, TurnState};
use sepulkit_link::{
    client::{HostProgram, Options, Target},
    devices::Rights,
    extension::{self, CallEnding, CallExtra, NoteExtra, UsageExtra},
    remote::reach::Way,
};
use sepulkit_supervisor::{start::host_program, state::Version};
use sepulkit_tests::{
    Flavour,
    dice::Dice,
    script::{Failure, Step, calls, prompt},
};
use serde_json::{Value, json};

use crate::{
    cli,
    pair::{self, Line, Weather},
    rig::{Follower, HOST, PATIENCE, Proxy, Rig, Talk, options, output_within},
};

const SESSIONS: usize = 3;
const SCRIPTS: usize = 5;

/// What a script wants from an agent.
struct Task {
    prompt: String,
    session: String,
    steers: bool,
    text: String,
    /// The names of its commands in the ledger, in order.
    commands: Vec<String>,
    /// The model refuses one of its steps.
    may_fail: bool,
}

impl Task {
    fn random(dice: &mut Dice, number: u64) -> Self {
        let mut commands = Vec::new();
        let mut steps = Vec::new();
        let mut may_fail = false;
        for step in 0..1 + dice.below(4) {
            let read_only = dice.percent(40);
            let mut wanted = Vec::new();
            for call in 0..dice.below(4) {
                let id = format!("t{number}-s{step}-c{call}");
                let mut arguments = json!({
                    "id": id,
                    "ms": dice.below(120),
                    "lines": dice.below(4),
                    "read_only": read_only,
                    "ask": dice.percent(10),
                });
                if dice.percent(10) {
                    arguments["killed_after"] = dice.below(120).into();
                } else if dice.percent(20) {
                    arguments["background"] = "task".into();
                    arguments["ms"] = dice.below(4_000).into();
                } else if dice.percent(20) {
                    // It only goes there if somebody has something new to say in the meantime, or if
                    // Sepulkit changes to another version.
                    arguments["shell"] = true.into();
                    arguments["ms"] = dice.below(1_500).into();
                }
                wanted.push(("run", arguments));
                commands.push(id);
            }
            let mut step = Step {
                think: if dice.percent(30) { "Let me see." } else { "" }.into(),
                say: format!("This is step {step} of task {number}, in a few words."),
                pieces: 1 + dice.below(5) as usize,
                pause: dice.below(15),
                makes_way: dice.percent(80),
                ..calls(wanted)
            };
            if dice.percent(10) {
                step.fail = 1;
            } else if dice.percent(3) {
                step.fail = 1;
                step.error = Some(Failure::Rejected("The test wants it.".into()));
                may_fail = true;
            }
            // A reply without calls is the last one.
            let is_last = step.calls.is_empty();
            steps.push(step);
            if is_last {
                break;
            }
        }
        Self {
            prompt: format!("p{number}"),
            session: format!("kills-{}", dice.below(SESSIONS as u64)),
            steers: dice.percent(15),
            text: prompt(&format!("Task {number}"), &steps),
            commands,
            may_fail,
        }
    }
}

/// Everything that the threads of the test share.
struct World {
    rig: Rig,
    /// Another device, and the network between the two.
    laptop: Rig,
    line: Line,
    /// If Sepulkit changes to other versions in between.
    changes: Option<Changes>,
    seed: u64,
    is_over: AtomicBool,
    next: AtomicU64,
    tasks: Mutex<Vec<Task>>,
    killed_clients: AtomicU64,
    /// The processes of the commands that run at the moment.
    running: Mutex<HashSet<u32>>,
    /// How many commands of the other device came to an end.
    from_afar: AtomicU64,
    /// What somebody wanted to stop in the background, by its name in the ledger. Its agent doesn't have
    /// to hear how that has ended.
    stopped: Mutex<HashSet<String>>,
}

/// Ends everything when it's dropped, also because of a panic.
struct End(Arc<World>);

impl Drop for End {
    fn drop(&mut self) {
        self.0.is_over.store(true, Ordering::Relaxed);
    }
}

/// How a run of `sepulkit` ended.
struct Outcome {
    process: u32,
    /// `None` if it was killed.
    code: Option<i32>,
    text: String,
}

impl World {
    fn dice(&self, number: u64) -> Dice {
        Dice(self.seed ^ number.wrapping_mul(0xa076_1d64_78bd_642f))
    }

    fn device(&self, is_remote: bool) -> &Rig {
        if is_remote { &self.laptop } else { &self.rig }
    }

    /// Runs `sepulkit`, and sometimes kills it.
    fn sepulkit(&self, dice: &mut Dice, is_remote: bool, arguments: &[&str]) -> Outcome {
        let mut command = match is_remote {
            true => self
                .laptop
                .sepulkit(&[&["--on", "server"], arguments].concat()),
            false => self.rig.sepulkit(arguments),
        };
        let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let process = child.id();
        if dice.percent(30) {
            let life = Duration::from_millis(dice.below(600));
            if !ends_within(&mut child, life) {
                child.kill().unwrap();
                child.wait().unwrap();
                self.killed_clients.fetch_add(1, Ordering::Relaxed);
                return Outcome {
                    process,
                    code: None,
                    text: String::new(),
                };
            }
        }
        self.running.lock().unwrap().insert(process);
        let output = self.output_of(child, is_remote, arguments);
        self.running.lock().unwrap().remove(&process);
        if is_remote {
            self.from_afar.fetch_add(1, Ordering::Relaxed);
        }
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        Outcome {
            process,
            code: output.status.code(),
            text: format!("{}{}", text(&output.stdout), text(&output.stderr)),
        }
    }

    /// Waits until a command has ended. If that never happens, this fails and says what it was
    /// waiting for.
    fn output_of(&self, client: Child, is_remote: bool, arguments: &[&str]) -> Output {
        let process = client.id();
        output_within(PATIENCE, client).unwrap_or_else(|problem| {
            // Without the script for the model.
            let titles = arguments.iter().filter_map(|it| it.lines().next());
            let titles: Vec<&str> = titles.collect();
            let log = self.device(is_remote).log_of(process);
            let mut report = format!("{titles:?} takes too long, {problem}. Its log:\n{log}");
            // What others get to see at this moment.
            for talk in talks() {
                let mut show = self.rig.sepulkit(&["show", talk.name()]);
                let show = show.stdout(Stdio::piped()).stderr(Stdio::piped());
                let shown = output_within(Duration::from_secs(20), show.spawn().unwrap());
                let shown = match &shown {
                    Ok(shown) => String::from_utf8_lossy(&shown.stdout),
                    Err(problem) => (*problem).into(),
                };
                report += &format!("----- sepulkit show {} -----\n{shown}\n", talk.name());
            }
            panic!("{report}")
        })
    }

    /// Returns when all commands that run now have ended. Until then, no host should die, or that
    /// would help the ones that wait in vain.
    fn let_all_finish(&self) {
        let running = self.running.lock().unwrap().clone();
        while !self.is_over.load(Ordering::Relaxed)
            && !self.running.lock().unwrap().is_disjoint(&running)
        {
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// One user who works on one task after another, until the end.
    fn work(&self, script: usize) {
        let mut dice = self.dice(1_000 + script as u64);
        while !self.is_over.load(Ordering::Relaxed) {
            let number = self.next.fetch_add(1, Ordering::Relaxed);
            let task = Task::random(&mut dice, number);
            self.finish(&mut dice, script % 2 == 1, &task);
            self.tasks.lock().unwrap().push(task);
        }
    }

    /// One user who stops something in the background now and then. It may just be on its way to
    /// another host.
    fn stop_some(&self) {
        let mut dice = self.dice(3);
        while !self.is_over.load(Ordering::Relaxed) {
            self.wait_for_a_moment(&mut dice);
            let listed = self.sepulkit(&mut dice, false, &["running", "--json"]);
            let listed: Vec<Value> = serde_json::from_str(&listed.text).unwrap_or_default();
            let running: Vec<&Value> = listed.iter().filter(|it| it["ended"].is_null()).collect();
            if !running.is_empty() {
                let it = running[dice.below(running.len() as u64) as usize];
                let name = command_in(it["command"].as_str().unwrap()).unwrap();
                self.stopped.lock().unwrap().insert(name);
                let id = it["id"].as_str().unwrap();
                self.sepulkit(&mut dice, false, &["running", "--stop", id]);
            }
            thread::sleep(Duration::from_millis(dice.below(3_000)));
        }
    }

    /// Runs the same command until the agent is done with the task.
    fn finish(&self, dice: &mut Dice, is_remote: bool, task: &Task) {
        let session = &*task.session;
        let approves = dice.percent(70);
        let stop = dice.percent(5).then(|| dice.below(5));
        let start = Instant::now();
        for round in 0.. {
            assert!(
                start.elapsed().as_secs() < 300,
                "task {} doesn't come to an end",
                task.prompt
            );
            let mut arguments = vec!["prompt", session, "--id", &task.prompt];
            if approves {
                arguments.push("--yes");
            }
            if task.steers {
                arguments.push("--steer");
            }
            if stop == Some(round) {
                arguments.retain(|it| *it != "--yes");
                arguments.push("--no-wait");
            }
            arguments.push(&task.text);
            let outcome = self.sepulkit(dice, is_remote, &arguments);
            let asked = outcome.text.split_once("--call ");
            let asked = asked.and_then(|(_, call)| call.split_whitespace().next());
            let then: &[&str] = match outcome.code {
                None => continue,
                Some(0) if stop == Some(round) => &["stop", session],
                // Done, or stopped by somebody.
                Some(0 | 5) => return,
                Some(3) => &["approve", session, "--call", asked.unwrap()],
                Some(4) => {
                    // It works only if nobody has started something else.
                    let resumed = self.sepulkit(dice, is_remote, &["resume", session]);
                    match resumed.code {
                        Some(1) => return,
                        _ => continue,
                    }
                }
                Some(6) => &["queue", session, "start", &task.prompt],
                Some(1) if is_remote && is_unreachable(&outcome.text) => continue,
                code => panic!(
                    "{arguments:?} ended with {code:?} (remote: {is_remote}): {}\n{}\nIts log:\n{}",
                    outcome.text,
                    self.whereabouts(task),
                    self.device(is_remote).log_of(outcome.process)
                ),
            };
            // Somebody else may be faster, so it doesn't matter whether this works.
            self.sepulkit(dice, is_remote, then);
        }
    }

    /// Where the prompt of a task is, for whoever wonders why a client doesn't find it.
    fn whereabouts(&self, task: &Task) -> String {
        let look = async {
            let mut client = self.rig.client().await;
            let talk = Talk::named(&task.session);
            client.open(&talk, Some(100_000)).await;
            let chat = client.chat(&talk);
            let turn = chat.turns.iter().find(|turn| turn.id == task.prompt);
            let waiting = chat.queued_messages.iter().flatten();
            format!(
                "The host says about {}: {:?}, active: {:?}, waiting: {:?}",
                task.prompt,
                turn.map(|turn| (&turn.state, &turn.started_at, turn.duration)),
                chat.active_turn.as_ref().map(|turn| &turn.id),
                waiting.map(|waiting| &waiting.id).collect::<Vec<_>>()
            )
        };
        tokio::runtime::Handle::current().block_on(look)
    }

    /// Waits for a moment that's worth a kill.
    fn wait_for_a_moment(&self, dice: &mut Dice) {
        let folder = &self.rig.place.folder;
        let file = match dice.below(4) {
            0 => {
                thread::sleep(Duration::from_millis(dice.below(1_500)));
                return;
            }
            // Right after a command has started or ended.
            1 | 2 => folder.join("ledger.txt"),
            // Right after the model was asked.
            _ => folder.join("requests.jsonl"),
        };
        let size = || fs::metadata(&file).map_or(0, |file| file.len());
        let (before, start) = (size(), Instant::now());
        // A few of them, so that the work gets on.
        for _ in 0..dice.below(6) {
            let last = size();
            while size() == last && start.elapsed().as_secs() < 3 {
                thread::sleep(Duration::from_micros(500));
            }
        }
        if size() != before {
            thread::sleep(Duration::from_micros(dice.below(30_000)));
        }
    }
}

/// The network was bad for longer than anybody wants to wait for the first connection.
pub fn is_unreachable(text: &str) -> bool {
    let reasons = [
        "Can't reach server.",
        "The other device hasn't answered yet.",
        "The host doesn't answer.",
        "The host closed the connection.",
        "The connection to the host broke:",
    ];
    reasons.iter().any(|reason| text.contains(reason))
}

fn ends_within(child: &mut Child, time: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < time {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        thread::sleep(Duration::from_millis(1));
    }
    child.try_wait().unwrap().is_some()
}

/// What a client was shown as done. It must never change again.
#[derive(Default)]
struct Witness {
    turns: HashMap<String, Turn>,
    calls: HashMap<(String, String), ToolCallState>,
    prompts: HashSet<String>,
}

impl Witness {
    /// Follows all sessions until the end.
    async fn watch(options: Options, is_over: Arc<AtomicBool>) -> Self {
        let mut follower = Follower::connect(options).await;
        for talk in talks() {
            follower.open(&talk, Some(3)).await;
        }
        let mut witness = Self::default();
        while !is_over.load(Ordering::Relaxed) {
            let next = tokio::time::timeout(Duration::from_millis(200), follower.next()).await;
            if next.is_ok() {
                follower.events.clear();
                witness.look(&follower);
            }
        }
        // It has found its way back every time.
        let is_there = |it: &Follower| it.is_connected.then_some(());
        follower.until("a connection at the end", is_there).await;
        witness
    }

    fn look(&mut self, follower: &Follower) {
        for chat in follower.mirror.chats.values() {
            // The last ones are enough, because this happens after each change.
            for turn in chat.turns.iter().rev().take(4) {
                // A failed turn can go on.
                if turn.state != TurnState::Error && !self.turns.contains_key(&turn.id) {
                    self.turns.insert(turn.id.clone(), turn.clone());
                }
            }
            if let Some(turn) = &chat.active_turn {
                self.prompts.insert(turn.id.clone());
                for call in calls_of(&turn.response_parts) {
                    if is_over(call) {
                        let key = (turn.id.clone(), id_of(call).to_owned());
                        let seen = self.calls.entry(key).or_insert_with(|| call.clone());
                        assert_eq!(seen, call, "a call has changed after its end");
                    }
                }
            }
            let waiting = chat.queued_messages.iter().flatten();
            self.prompts.extend(waiting.map(|it| it.id.clone()));
        }
    }

    fn check(&self, turns: &HashMap<&str, &Turn>) {
        for (id, seen) in &self.turns {
            let now = turns.get(&**id).map(|turn| with_old_notes(turn, seen));
            assert_eq!(now.as_ref(), Some(seen), "turn {id} has changed");
        }
        for ((turn, id), seen) in &self.calls {
            let now = turns
                .get(&**turn)
                .map(|turn| calls_of(&turn.response_parts));
            let now = now.and_then(|mut calls| calls.find(|call| id_of(call) == id));
            assert_eq!(now, Some(seen), "call {id} of turn {turn} has changed");
        }
        for prompt in &self.prompts {
            assert!(turns.contains_key(&**prompt), "prompt {prompt} is lost");
        }
    }
}

fn talks() -> impl Iterator<Item = Talk> {
    (0..SESSIONS).map(|number| Talk::named(&format!("kills-{number}")))
}

/// When a turn ends, the host may still be looking at the files. What it finds out takes the place of the note about
/// that, but clients that were there only see it when they open the session again. So here, `turn` gets those notes back.
/// There can be several, because a turn can go on after a failure.
fn with_old_notes(turn: &Turn, seen: &Turn) -> Turn {
    let mut turn = turn.clone();
    for (now, seen) in turn.response_parts.iter_mut().zip(&seen.response_parts) {
        if is_looking(seen) == Some(true) && is_looking(now).is_some() {
            now.clone_from(seen);
        }
    }
    turn
}

/// `None` if this isn't about what has changed.
fn is_looking(part: &ResponsePart) -> Option<bool> {
    let ResponsePart::SystemNotification(note) = part else {
        return None;
    };
    match extension::from_meta(note.meta.as_ref())? {
        NoteExtra::Changes(summary) => Some(summary.is_looking),
        _ => None,
    }
}

fn calls_of(parts: &[ResponsePart]) -> impl Iterator<Item = &ToolCallState> {
    parts.iter().filter_map(|part| match part {
        ResponsePart::ToolCall(part) => Some(&part.tool_call),
        _ => None,
    })
}

fn is_over(call: &ToolCallState) -> bool {
    matches!(
        call,
        ToolCallState::Completed(_) | ToolCallState::Cancelled(_)
    )
}

fn id_of(call: &ToolCallState) -> &str {
    match call {
        ToolCallState::Completed(call) => &call.tool_call_id,
        ToolCallState::Cancelled(call) => &call.tool_call_id,
        _ => "",
    }
}

/// What an agent has heard about the end of a command in the background, by its name in the ledger.
fn ends_in(turn: &Turn) -> impl Iterator<Item = (String, String)> {
    let is_note = turn.message.origin.kind == MessageKind::SystemNotification;
    let first = is_note.then_some(&*turn.message.text);
    let others = turn.response_parts.iter().filter_map(|part| match part {
        ResponsePart::SystemNotification(note) => Some(note.content.as_text()),
        _ => None,
    });
    let texts = first.into_iter().chain(others);
    texts.filter_map(|text| Some((command_in(text)?, text.to_owned())))
}

fn command_in(text: &str) -> Option<String> {
    let mut words = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-');
    let is_command = |word: &&str| {
        let mut parts = word.split('-').zip(["t", "s", "c"]);
        let is_number = |text: &str| text.parse::<u64>().is_ok();
        let is_part = |(part, start): (&str, &str)| part.strip_prefix(start).is_some_and(is_number);
        word.split('-').count() == 3 && parts.all(is_part)
    };
    words.find(is_command).map(str::to_owned)
}

/// Which command it was, and how often it may have started and ended according to its result.
fn claims(call: &ToolCallState) -> (String, [(u32, u32); 3]) {
    let call: Value = serde_json::to_value(call).unwrap();
    let input: Value = serde_json::from_str(call["toolInput"].as_str().unwrap()).unwrap();
    let extra: CallExtra = extension::from_meta(call["_meta"].as_object()).unwrap_or_default();
    let never = (0, 0);
    let half = (1, 0);
    let once = (1, 1);
    // The next host could have run it.
    let didnt_start = call["content"].to_string().contains("It didn't start");
    if didnt_start || extra.end == Some(CallEnding::NotRun) {
        panic!("{input} couldn't run: {call}");
    }
    let possible = match (call["status"].as_str().unwrap(), extra.end) {
        // The rest is in what the agent hears at its end.
        ("completed", None) if goes_on(&call) => [never, half, once],
        ("completed", None) if call["success"] == true => [once; 3],
        ("completed", None) if input["killed_after"].is_null() => panic!("{call} has failed"),
        // Somebody has killed it, or it's not known what became of it.
        ("completed", _) => [never, half, once],
        ("cancelled", _) => [never; 3],
        (other, _) => panic!("a call is still {other}"),
    };
    (input["id"].as_str().unwrap().to_owned(), possible)
}

fn goes_on(call: &Value) -> bool {
    let content = call["content"].to_string();
    content.contains("It goes on in the background.")
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_lost_and_nothing_runs_twice() {
    let (rig, line) = pair::server().await;
    play(rig, line, None).await;
}

/// The same while Sepulkit changes to one version after the other. Some of them have a flaw, and
/// supervisors die, too.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_lost_while_sepulkit_changes_all_the_time() {
    let (rig, line) = pair::supervised_server().await;
    play(rig, line, Some(Changes::default())).await;
}

/// How often Sepulkit has changed.
#[derive(Default)]
struct Changes {
    wanted: AtomicU64,
    done: AtomicU64,
    /// How often the user has wanted to go back.
    back: AtomicU64,
    killed_supervisors: AtomicU64,
}

impl Changes {
    /// Brings in one version after the other, until the end.
    async fn make(&self, world: &World) {
        let mut dice = world.dice(2);
        let mut client = world.rig.client().await;
        client.until("the host", |it| it.mirror.host.clone()).await;
        while !world.is_over.load(Ordering::Relaxed) {
            let number = self.wanted.fetch_add(1, Ordering::Relaxed);
            let flavour = match dice.below(8) {
                0 => Flavour::FailsItsCheck,
                1 => Flavour::CrashesAtTheStart,
                2 => Flavour::CrashesLater,
                _ => Flavour::Good,
            };
            let name = format!("v{number}");
            world.rig.add_version(&name, flavour);
            let talk = dice.percent(50).then(|| {
                let number = dice.below(SESSIONS as u64);
                Talk::named(&format!("kills-{number}"))
            });
            let id = client.want(&name, talk.as_ref()).await;
            let goes_back = dice.percent(25);
            if goes_back {
                // The user doesn't want it after all, maybe while it's still on probation. It doesn't
                // matter whether there's a version to go back to.
                tokio::time::sleep(Duration::from_millis(dice.below(3_000))).await;
                let back = &["versions", "back"];
                tokio::task::block_in_place(|| world.sepulkit(&mut dice, false, back));
                self.back.fetch_add(1, Ordering::Relaxed);
            }
            // Going back is a change, too. If it's the last one that the host tells of, nobody hears any
            // more how this one has ended.
            let start = Instant::now();
            let end = client.end_or(id, || {
                let is_enough = goes_back && start.elapsed() > Duration::from_secs(5);
                is_enough || world.is_over.load(Ordering::Relaxed)
            });
            if end.await.is_some_and(|end| end.problem.is_none()) {
                self.done.fetch_add(1, Ordering::Relaxed);
            }
            tokio::time::sleep(Duration::from_millis(dice.below(1_500))).await;
        }
    }
}

async fn play(rig: Rig, line: Line, changes: Option<Changes>) {
    let kills = env::var("SEPULKIT_KILLS").map_or(20, |kills| kills.parse().unwrap());
    let seed = env::var("SEPULKIT_SEED").map_or_else(
        |_| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64
        },
        |seed| seed.parse().unwrap(),
    );
    println!("SEPULKIT_SEED={seed}");
    let world = Arc::new(World {
        rig,
        laptop: Rig::new(),
        line,
        changes,
        seed,
        is_over: AtomicBool::new(false),
        next: AtomicU64::new(0),
        tasks: Mutex::default(),
        killed_clients: AtomicU64::new(0),
        running: Mutex::default(),
        from_afar: AtomicU64::new(0),
        stopped: Mutex::default(),
    });
    for number in 0..SESSIONS {
        cli::fine(&world.rig, &["new", "--id", &format!("kills-{number}")]);
    }

    let device =
        pair::introduce(&world.rig, &world.line.address, &world.laptop, Rights::Full).await;
    let remote = options(Target::There(Way {
        folder: world.laptop.place.folder.clone(),
        device,
    }));

    // One client starts hosts like all others. Another one is behind a bad connection, and the last
    // one is on the other device.
    let host = match world.changes {
        Some(_) => {
            let first = world.rig.versions().folder(&Version::named("first"));
            host_program(&world.rig.place, &first)
        }
        None => HostProgram::Host(HOST.into()),
    };
    let direct = options(Target::Here {
        place: world.rig.place.clone(),
        host: Some(host),
    });
    let proxy = Arc::new(Proxy::new(&world.rig).await);
    let witnesses_are_done = Arc::new(AtomicBool::new(false));
    let witnesses = [direct, proxy.options(), remote]
        .map(|options| tokio::spawn(Witness::watch(options, witnesses_are_done.clone())));

    let mut work = Vec::new();
    for script in 0..SCRIPTS {
        let end = End(world.clone());
        // If one of them fails, all others stop, too.
        work.push(tokio::task::spawn_blocking(move || end.0.work(script)));
    }
    let end = End(world.clone());
    work.push(tokio::task::spawn_blocking(move || end.0.stop_some()));
    let (end, connection) = (End(world.clone()), proxy.clone());
    work.push(tokio::task::spawn_blocking(move || {
        let world = &end.0;
        let mut dice = world.dice(1);
        let mut killed = 0;
        while killed < kills && !world.is_over.load(Ordering::Relaxed) {
            world.wait_for_a_moment(&mut dice);
            if let Some(changes) = &world.changes {
                // Changes need some time to get on.
                thread::sleep(Duration::from_millis(dice.below(2_000)));
                if dice.percent(40) && world.rig.kill_supervisor() {
                    changes.killed_supervisors.fetch_add(1, Ordering::Relaxed);
                }
                if dice.percent(40) {
                    continue;
                }
            }
            killed += world.rig.kill_started_hosts();
            if dice.percent(50) {
                connection.cut();
            }
            if dice.percent(10) {
                world.line.set(Weather::Fine);
                world.let_all_finish();
            }
            let line = &world.line;
            match dice.below(9) {
                0 => line.cut(),
                1 => line.forget(),
                2 => line.garble(),
                3 => line.set(Weather::Gone),
                4 | 5 => {
                    let delay = Duration::from_millis(dice.below(80));
                    line.set(Weather::Slow(delay, 200_000));
                }
                _ => line.set(Weather::Fine),
            }
        }
        // Everybody has to come to an end.
        world.line.set(Weather::Fine);
    }));
    if world.changes.is_some() {
        let end = End(world.clone());
        work.push(tokio::spawn(async move {
            end.0.changes.as_ref().unwrap().make(&end.0).await;
        }));
    }
    let mut failed = Vec::new();
    for work in work {
        failed.extend(work.await.err());
    }
    if world.changes.is_some() {
        // Whatever has happened, Sepulkit can still change.
        cli::fine(&world.rig, &["list"]);
        world.rig.add_version("last", Flavour::Good);
        let mut client = world.rig.client().await;
        client.until("the host", |it| it.mirror.host.clone()).await;
        let id = client.want("last", None).await;
        assert_eq!(client.end(id).await.problem, None);
        assert_eq!(client.version(), "last");
    }
    witnesses_are_done.store(true, Ordering::Relaxed);
    let mut seen = Vec::new();
    for witness in witnesses {
        seen.push(witness.await.unwrap());
    }
    assert!(failed.is_empty(), "{failed:?}");

    let world = Arc::into_inner(world).unwrap();
    let check = tokio::task::spawn_blocking(move || check(world, &seen));
    check.await.unwrap();
}

fn check(world: World, seen: &[Witness]) {
    let mut sessions: Vec<Vec<Turn>> = Vec::new();
    for number in 0..SESSIONS {
        let session = format!("kills-{number}");
        let sepulkit = |arguments: &[&str]| {
            let mut command = world.rig.sepulkit(arguments);
            let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
            world.output_of(command.spawn().unwrap(), false, arguments)
        };
        // Prompts of others may still be there after somebody has stopped the agent.
        let waited = sepulkit(&["wait", &session, "--yes"]);
        assert!(
            matches!(waited.status.code(), Some(0 | 4 | 5)),
            "{waited:?}"
        );
        let shown = sepulkit(&["show", &session, "--all", "--json"]);
        let mut shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
        assert_eq!(shown["waiting"], json!([]), "prompts still wait");
        assert_eq!(shown["activeTurn"], Value::Null);
        sessions.push(serde_json::from_value(shown["turns"].take()).unwrap());
    }
    // After a turn that was stopped or has failed, the agent hears of an end with its next prompt.
    let running = world.rig.sepulkit(&["running", "--json"]).output().unwrap();
    let running: Vec<Value> = serde_json::from_slice(&running.stdout).unwrap();
    let mut unheard: HashSet<String> = HashSet::new();
    for it in &running {
        assert_ne!(it["ended"], Value::Null, "this still runs: {it}");
        unheard.insert(command_in(it["command"].as_str().unwrap()).unwrap());
    }
    let mut ends: HashMap<String, String> = HashMap::new();
    for (id, end) in sessions.iter().flatten().flat_map(ends_in) {
        let before = ends.insert(id.clone(), end);
        assert!(
            before.is_none(),
            "the end of {id} was said twice: {before:?}"
        );
    }
    let mut turns: HashMap<&str, &Turn> = HashMap::new();
    for turn in sessions.iter().flatten() {
        assert!(
            turns.insert(&turn.id, turn).is_none(),
            "{} ran twice",
            turn.id
        );
    }
    for witness in seen {
        witness.check(&turns);
    }

    let stopped = world.stopped.into_inner().unwrap();
    let tasks = world.tasks.into_inner().unwrap();
    let steering: HashSet<&str> = tasks
        .iter()
        .filter(|it| it.steers)
        .map(|it| &*it.prompt)
        .collect();
    let mut steered = HashSet::new();
    for pair in sessions.iter().flat_map(|turns| turns.windows(2)) {
        if steering.contains(&*pair[1].id) {
            steered.insert(&*pair[0].id);
        }
    }
    let mut ledger = world.rig.ledger();
    let mut endings: BTreeMap<String, u32> = BTreeMap::new();
    for task in &tasks {
        let turn = turns.get(&*task.prompt);
        let turn = turn.unwrap_or_else(|| panic!("prompt {} is lost", task.prompt));
        assert_eq!(turn.message.text, task.text);
        let has_failed = turn.state == TurnState::Error;
        assert!(task.may_fail || !has_failed, "{turn:?} has failed");
        for call in calls_of(&turn.response_parts) {
            let call = json!(call);
            if !goes_on(&call) {
                continue;
            }
            let id = command_in(call["toolInput"].as_str().unwrap()).unwrap();
            let count = ledger.get(&id).copied().unwrap_or_default();
            match (ends.remove(&id), unheard.remove(&id)) {
                (Some(end), false) if end.contains("with exit code 0") => assert_eq!(count, (1, 1)),
                (Some(_), false) | (None, true) => {}
                (None, false) if stopped.contains(&id) => {}
                (end, _) => panic!("nobody knows how {id} has ended ({count:?}): {end:?}"),
            }
            *endings.entry("in the background".into()).or_default() += 1;
        }
        let claims: Vec<_> = calls_of(&turn.response_parts).map(claims).collect();
        let commands: Vec<&String> = claims.iter().map(|(id, _)| id).collect();
        let is_whole = turn.state == TurnState::Complete && !steered.contains(&*turn.id);
        let expected = match is_whole {
            true => &task.commands[..],
            false => &task.commands[..commands.len().min(task.commands.len())],
        };
        assert_eq!(
            commands,
            expected.iter().collect::<Vec<_>>(),
            "of {}",
            task.prompt
        );
        for (id, possible) in claims {
            let count = ledger.remove(&id).unwrap_or_default();
            assert!(
                possible.contains(&count),
                "{id} is {count:?}, not {possible:?}"
            );
            *endings.entry(format!("{count:?}")).or_default() += 1;
        }
        *endings.entry(format!("{:?}", turn.state)).or_default() += 1;
        // Only then, nobody says what a reply has cost.
        let usage = turn.usage.as_ref();
        let usage = usage.and_then(|it| extension::from_meta::<UsageExtra>(it.meta.as_ref()));
        if usage.is_some_and(|it| it.cost.is_estimate) {
            assert!(!is_whole, "{} has made way for nothing", task.prompt);
            *endings.entry("made way".into()).or_default() += 1;
        }
    }
    assert!(ledger.is_empty(), "nobody has asked for these: {ledger:?}");
    assert!(ends.is_empty(), "these weren't in the background: {ends:?}");
    let log = world.rig.log();
    let crashes: Vec<&str> = log
        .lines()
        .filter(|line| line.contains(" ERROR "))
        .collect();
    match &world.changes {
        // Some versions have a flaw.
        Some(changes) => {
            let count = |count: &AtomicU64| count.load(Ordering::Relaxed);
            println!(
                "{} of {} versions counted in the end, the user went back {} times, and {} \
                 supervisors were killed",
                count(&changes.done),
                count(&changes.wanted),
                count(&changes.back),
                count(&changes.killed_supervisors)
            );
            let moved = log.lines().filter_map(|line| {
                let (_, count) =
                    line.split_once("these commands go on in the next version count=")?;
                count.trim().parse::<u32>().ok()
            });
            println!("{} commands have moved to another host", moved.sum::<u32>());
        }
        None => assert!(crashes.is_empty(), "{}", crashes.join("\n")),
    }
    let from_afar = world.from_afar.into_inner();
    assert!(from_afar > 0, "the other device hasn't done anything");
    let laptop = "a device has connected";
    println!(
        "{} tasks, {} stopped commands, {} killed clients, {from_afar} commands of the other device \
         over {} connections, {endings:?}",
        tasks.len(),
        stopped.len(),
        world.killed_clients.into_inner(),
        log.matches(laptop).count()
    );
}

/// After all other tests. Before we had this, 700 of them came together in three days.
#[cfg(windows)]
#[test]
#[ignore = "on a computer where somebody works, they can be from anything"]
fn nothing_sleeps_that_nobody_can_wake_up() {
    let orphans = sepulkit_contain::sleepers::orphans().unwrap();
    assert!(orphans.is_empty(), "{orphans:#?}");
}
