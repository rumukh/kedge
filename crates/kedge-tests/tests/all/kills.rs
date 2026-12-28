//! Processes die at random moments. Nothing is lost, and nothing happens twice.
//!
//! Several scripts work with a few sessions at once. Each runs `kedge` as a program, and runs the
//! same command again if that was killed. Some of them are on another device, and the network
//! between the two breaks all the time. Hosts are killed all the time as well, commands now and
//! then, and three clients watch everything. At the end, three independent records have to agree:
//! what the sessions say, what the commands have written into their ledger, and what the clients saw.
//!
//! `KEDGE_KILLS` says how many hosts have to die.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env, fs,
    process::{Child, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ahp_types::state::{ResponsePart, ToolCallState, Turn, TurnState};
use kedge_link::{
    client::{HostProgram, Options, Target},
    devices::Rights,
    extension::{self, CallEnding, CallExtra},
    remote::reach::Way,
};
use kedge_supervisor::{start::host_program, state::Version};
use kedge_tests::{
    Flavour,
    script::{Failure, Step, calls, prompt},
};
use serde_json::{Value, json};

use crate::{
    pair::{self, Line, Weather},
    rig::{Follower, HOST, Proxy, Rig, Talk, options},
};

const SESSIONS: usize = 3;
const SCRIPTS: usize = 5;

/// SplitMix64, so that a run can be repeated as far as that's possible with real processes.
pub struct Dice(pub u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    pub fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    pub fn percent(&mut self, chance: u64) -> bool {
        self.below(100) < chance
    }
}

/// What a script wants from an agent.
struct Task {
    prompt: String,
    session: String,
    steers: bool,
    text: String,
    /// The names of its commands in the ledger, in order.
    commands: Vec<String>,
}

impl Task {
    fn random(dice: &mut Dice, number: u64) -> Self {
        let mut commands = Vec::new();
        let mut steps = Vec::new();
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
                }
                wanted.push(("run", arguments));
                commands.push(id);
            }
            let mut step = Step {
                think: if dice.percent(30) { "Let me see." } else { "" }.into(),
                say: format!("This is step {step} of task {number}, in a few words."),
                pieces: 1 + dice.below(5) as usize,
                pause: dice.below(15),
                ..calls(wanted)
            };
            if dice.percent(10) {
                step.fail = 1;
            } else if dice.percent(3) {
                step.fail = 1;
                step.error = Some(Failure::Rejected("The test wants it.".into()));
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
        }
    }
}

/// Everything that the threads of the test share.
struct World {
    rig: Rig,
    /// Another device, and the network between the two.
    laptop: Rig,
    line: Line,
    /// If Kedge changes to other versions in between.
    changes: Option<Changes>,
    seed: u64,
    is_over: AtomicBool,
    next: AtomicU64,
    tasks: Mutex<Vec<Task>>,
    killed_clients: AtomicU64,
    /// How many commands of the other device came to an end.
    from_afar: AtomicU64,
}

/// Ends everything when it's dropped, also because of a panic.
struct End(Arc<World>);

impl Drop for End {
    fn drop(&mut self) {
        self.0.is_over.store(true, Ordering::Relaxed);
    }
}

/// How a run of `kedge` ended. `None` if it was killed.
struct Outcome {
    code: Option<i32>,
    text: String,
}

impl World {
    fn dice(&self, number: u64) -> Dice {
        Dice(self.seed ^ number.wrapping_mul(0xa076_1d64_78bd_642f))
    }

    /// Runs `kedge`, and sometimes kills it.
    fn kedge(&self, dice: &mut Dice, is_remote: bool, arguments: &[&str]) -> Outcome {
        let mut command = match is_remote {
            true => self
                .laptop
                .kedge(&[&["--on", "server"], arguments].concat()),
            false => self.rig.kedge(arguments),
        };
        let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        if dice.percent(30) {
            let life = Duration::from_millis(dice.below(600));
            if !ends_within(&mut child, life) {
                child.kill().unwrap();
                child.wait().unwrap();
                self.killed_clients.fetch_add(1, Ordering::Relaxed);
                return Outcome {
                    code: None,
                    text: String::new(),
                };
            }
        }
        let output = child.wait_with_output().unwrap();
        if is_remote {
            self.from_afar.fetch_add(1, Ordering::Relaxed);
        }
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        Outcome {
            code: output.status.code(),
            text: format!("{}{}", text(&output.stdout), text(&output.stderr)),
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
            let outcome = self.kedge(dice, is_remote, &arguments);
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
                    let resumed = self.kedge(dice, is_remote, &["resume", session]);
                    match resumed.code {
                        Some(1) => return,
                        _ => continue,
                    }
                }
                Some(6) => &["queue", session, "start", &task.prompt],
                Some(1) if is_remote && is_unreachable(&outcome.text) => continue,
                code => panic!(
                    "{arguments:?} ended with {code:?} (remote: {is_remote}): {}\n{}",
                    outcome.text,
                    self.whereabouts(task)
                ),
            };
            // Somebody else may be faster, so it doesn't matter whether this works.
            self.kedge(dice, is_remote, then);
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
fn is_unreachable(text: &str) -> bool {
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
            assert_eq!(turns.get(&**id), Some(&seen), "turn {id} has changed");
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

/// Which command it was, and how often it may have started and ended according to its result.
fn claims(call: &ToolCallState) -> (String, [(u32, u32); 3]) {
    let call: Value = serde_json::to_value(call).unwrap();
    let input: Value = serde_json::from_str(call["toolInput"].as_str().unwrap()).unwrap();
    let extra: CallExtra = extension::from_meta(call["_meta"].as_object()).unwrap_or_default();
    let never = (0, 0);
    let half = (1, 0);
    let once = (1, 1);
    let possible = match (call["status"].as_str().unwrap(), extra.end) {
        ("completed", None) if call["success"] == true => [once; 3],
        // Somebody has killed it, or it's not known what became of it.
        ("completed", _) => [never, half, once],
        ("cancelled", _) => [never; 3],
        (other, _) => panic!("a call is still {other}"),
    };
    if extra.end == Some(CallEnding::NotRun) {
        panic!("{input} couldn't run: {call}");
    }
    (input["id"].as_str().unwrap().to_owned(), possible)
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_lost_and_nothing_runs_twice() {
    let (rig, line) = pair::server().await;
    play(rig, line, None).await;
}

/// The same while Kedge changes to one version after the other. Some of them have a flaw, and
/// supervisors die, too.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_lost_while_kedge_changes_all_the_time() {
    let (rig, line) = pair::supervised_server().await;
    play(rig, line, Some(Changes::default())).await;
}

/// How often Kedge has changed.
#[derive(Default)]
struct Changes {
    wanted: AtomicU64,
    done: AtomicU64,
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
            let end = client.end_or(id, || world.is_over.load(Ordering::Relaxed));
            if end.await.is_some_and(|end| end.problem.is_none()) {
                self.done.fetch_add(1, Ordering::Relaxed);
            }
            tokio::time::sleep(Duration::from_millis(dice.below(1_500))).await;
        }
    }
}

async fn play(rig: Rig, line: Line, changes: Option<Changes>) {
    let kills = env::var("KEDGE_KILLS").map_or(20, |kills| kills.parse().unwrap());
    let seed = env::var("KEDGE_SEED").map_or_else(
        |_| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64
        },
        |seed| seed.parse().unwrap(),
    );
    println!("KEDGE_SEED={seed}");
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
        from_afar: AtomicU64::new(0),
    });
    for number in 0..SESSIONS {
        let created = world
            .rig
            .kedge(&["new", "--id", &format!("kills-{number}")])
            .output();
        assert!(created.unwrap().status.success());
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
    let proxy = Proxy::new(&world.rig).await;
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
                proxy.cut();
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
        // Prompts of others may still be there after somebody has stopped the agent.
        let waited = world
            .rig
            .kedge(&["wait", &session, "--yes"])
            .output()
            .unwrap();
        assert!(
            matches!(waited.status.code(), Some(0 | 4 | 5)),
            "{waited:?}"
        );
        let shown = world
            .rig
            .kedge(&["show", &session, "--all", "--json"])
            .output()
            .unwrap();
        let mut shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
        assert_eq!(shown["waiting"], json!([]), "prompts still wait");
        assert_eq!(shown["activeTurn"], Value::Null);
        sessions.push(serde_json::from_value(shown["turns"].take()).unwrap());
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
    }
    assert!(ledger.is_empty(), "nobody has asked for these: {ledger:?}");
    let log = world.rig.log();
    let crashes: Vec<&str> = log
        .lines()
        .filter(|line| line.contains(" ERROR "))
        .collect();
    match &world.changes {
        // Some versions have a flaw.
        Some(changes) => {
            let count = |count: &AtomicU64| count.load(Ordering::Relaxed);
            let done = count(&changes.done);
            println!(
                "{done} of {} versions counted in the end, and {} supervisors were killed",
                count(&changes.wanted),
                count(&changes.killed_supervisors)
            );
            assert!(done > 0, "Kedge has never changed");
        }
        None => assert!(crashes.is_empty(), "{}", crashes.join("\n")),
    }
    let from_afar = world.from_afar.into_inner();
    assert!(from_afar > 0, "the other device hasn't done anything");
    let laptop = "a device has connected";
    println!(
        "{} tasks, {} killed clients, {from_afar} commands of the other device over {} \
         connections, {endings:?}",
        tasks.len(),
        world.killed_clients.into_inner(),
        log.matches(laptop).count()
    );
}
