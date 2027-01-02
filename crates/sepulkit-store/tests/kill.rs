//! A real process with real files gets killed at random moments.
//!
//! The test starts its own program again as a host with a few sessions, sends it prompts and kills
//! it without warning, again and again. In the end, the files are compared with what the clients
//! were told and with a ledger that only the tools write to.
//!
//! Some commands go on for a moment after their calls, and end with the process. Some prompts come while
//! the model is thinking, and then its reply has to make way for them.
//!
//! After each step, the host notes something without waiting for the disk, and says so. A kill doesn't undo that
//! either.
//!
//! `SEPULKIT_KILLS` sets the number of kills.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

use sepulkit_core::{
    agent::{
        Action, CallEnd, Decision, Delivery, Entry, Input, Limits, ModelChoice, Prompt, Record,
        Setup, Status, TurnEnd,
    },
    id::{ExecutionId, PromptId, RequestId, SessionId},
    message::{
        AssistantMessage, AssistantPart, Author, Message, NativeReply, Part, StopReason, ToolCall,
        UserMessage,
    },
    model::{ModelRequest, ReplyEvent},
    time::Timestamp,
    tool::{Background, CallCheck, ToolOutcome, ToolSpec},
};
use sepulkit_store::{Care, NewSession, Session, SessionInfo, Store};
use serde_json::{Value, json};
use uuid::Uuid;

const FOLDER: &str = "SEPULKIT_KILL_FOLDER";
const SESSIONS: usize = 3;
/// How many prompts a session may have left before it gets more, so that they don't pile up on a
/// slow disk.
const MOST_OPEN: usize = 4;
/// Where the host notes how many steps it has done in a session.
const STEPS: &str = "steps";

fn session_id(number: usize) -> SessionId {
    SessionId(Uuid::from_u128(0x5e55_0000 + number as u128))
}

fn now() -> Timestamp {
    SystemTime::now().into()
}

fn steps_of(info: &SessionInfo) -> u64 {
    info.extra.get(STEPS).map_or(0, |it| it.as_u64().unwrap())
}

fn setup() -> Setup {
    Setup {
        system: "You are Sepulkit.".into(),
        trust: Default::default(),
        tools: Arc::from([ToolSpec {
            name: "shell".into(),
            description: "Runs a command.".into(),
            parameters: json!({"type": "object"}),
        }]),
        earlier: Arc::default(),
        limits: Limits {
            // Small, so that fresh stretches and summaries are part of it.
            context: 4_000,
            gather: Duration::from_millis(20),
            ..Limits::default()
        },
    }
}

// The host.

/// Not a test. It's the host that the test below starts and kills.
#[test]
fn the_host() {
    let Some(folder) = std::env::var_os(FOLDER) else {
        return;
    };
    // The test harness has started a line that it only ends after the test.
    say(String::new());
    let folder = PathBuf::from(folder);
    let store = Store::open(&folder.join("store"), Duration::from_secs(10)).unwrap();
    let (senders, receivers): (Vec<_>, Vec<_>) = (0..SESSIONS).map(|_| mpsc::channel()).unzip();
    thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let line = line.unwrap();
            let (session, prompt) = line.split_once(' ').unwrap();
            let session: usize = session.parse().unwrap();
            senders[session].send(prompt.to_owned()).unwrap();
        }
    });
    thread::scope(|scope| {
        for (number, prompts) in receivers.into_iter().enumerate() {
            let (store, folder) = (store.clone(), &folder);
            scope.spawn(move || serve(&store, number, folder, &prompts));
        }
    });
}

fn serve(store: &Store, number: usize, folder: &Path, prompts: &Receiver<String>) {
    let id = session_id(number);
    let exists = store.list().unwrap().iter().any(|it| it.info.id == id);
    let mut session = if exists {
        store.session(id, setup(), now()).unwrap().0
    } else {
        let new = NewSession {
            id,
            title: "Kill me".into(),
            folder: "somewhere".into(),
            model: ModelChoice::unknown("m"),
        };
        store.create(new, setup(), now()).unwrap()
    };
    let mut inputs = VecDeque::from([Input::Release]);
    for call in session.agent().questions() {
        let (call, decision) = (call.id, Decision::Approve);
        inputs.push_back(Input::Decide { call, decision });
    }
    session.consults(true);
    let mut later = Later::default();
    let mut steps = steps_of(session.info());
    loop {
        while let Ok(prompt) = prompts.try_recv() {
            inputs.push_back(prompt_input(&prompt));
        }
        inputs.extend(later.wake.take_if(|at| *at <= now()).map(|_| Input::Wake));
        let is_done = |reply: &mut Writing| reply.until <= Instant::now();
        inputs.extend(later.reply.take_if(is_done).map(Writing::finish));
        let input = match inputs.pop_front() {
            Some(input) => input,
            None => {
                if !session.agent().is_unfinished() {
                    say(format!("idle {number}"));
                }
                let longest = Duration::from_millis(20);
                let reply = later.reply.as_ref();
                let left = reply.map(|it| it.until.saturating_duration_since(Instant::now()));
                match prompts.recv_timeout(left.map_or(longest, |left| left.min(longest))) {
                    Ok(prompt) => prompt_input(&prompt),
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        };
        step(&mut session, number, folder, input, &mut inputs, &mut later);
        steps += 1;
        let noted = session.set_extra(STEPS, Some(steps.into()), Care::Quick);
        noted.unwrap();
        say(format!("noted {number} {steps}"));
        if steps.is_multiple_of(5) {
            session.settle().unwrap();
        }
    }
}

/// What comes by itself.
#[derive(Default)]
struct Later {
    wake: Option<Timestamp>,
    reply: Option<Writing>,
}

/// A reply on its way.
struct Writing {
    request: RequestId,
    reply: AssistantMessage,
    until: Instant,
    makes_way: bool,
}

impl Writing {
    fn finish(self) -> Input {
        let mut reply = self.reply;
        if self.makes_way {
            // The model was still thinking, or it had made the first call.
            let length = reply
                .parts
                .len()
                .min(1 + self.request.0.as_u128() as usize % 3);
            reply.parts.truncate(length);
            let body = serde_json::value::to_raw_value(&reply.parts).unwrap();
            reply.native = Some(NativeReply {
                api: "fake".into(),
                body: body.into(),
            });
            reply.stop = StopReason::made_way();
        }
        Input::Reply {
            request: self.request,
            event: ReplyEvent::Finished(Box::new(reply)),
        }
    }
}

fn say(line: String) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").unwrap();
    out.flush().unwrap();
}

fn step(
    session: &mut Session,
    number: usize,
    folder: &Path,
    input: Input,
    inputs: &mut VecDeque<Input>,
    later: &mut Later,
) {
    let prompt = match &input {
        Input::Prompt(prompt) => Some(prompt.id),
        _ => None,
    };
    let output = session.handle(now(), input).unwrap();
    if let Some(prompt) = prompt {
        output.answer.unwrap();
        say(format!("saved {number} {}", prompt.0));
    }
    for action in output.actions {
        match action {
            Action::Ask { id, request } => {
                append(
                    folder,
                    &format!("requests-{number}"),
                    &fingerprint(&request),
                );
                let time = Duration::from_millis(id.0.as_u128() as u64 % 20);
                later.reply = Some(Writing {
                    request: id,
                    reply: reply(&request),
                    until: Instant::now() + time,
                    makes_way: false,
                });
            }
            Action::MakeWay { is_wanted, .. } => {
                if let Some(reply) = &mut later.reply {
                    reply.makes_way = is_wanted;
                }
            }
            Action::Check(work) => {
                let n = work.arguments["n"].as_u64().unwrap();
                let check = CallCheck {
                    title: "Run it".into(),
                    read_only: n.is_multiple_of(3),
                    needs_approval: n.is_multiple_of(5).then(|| "Because.".into()),
                    details: Default::default(),
                };
                let (call, check) = (work.call, Ok(check));
                inputs.push_back(Input::Checked { call, check });
                if n.is_multiple_of(5) {
                    let decision = Decision::Approve;
                    inputs.push_back(Input::Decide { call, decision });
                }
            }
            Action::Run(work) => {
                append(folder, "ledger", &format!("start {}", work.call.0));
                let n = work.arguments["n"].as_u64().unwrap();
                thread::sleep(Duration::from_millis(n % 4));
                append(folder, "ledger", &format!("end {}", work.call.0));
                // Some of them leave something behind that ends a little later.
                let kinds = [Some(Background::Task), Some(Background::Server), None];
                let background = kinds[(n as usize % 9).min(2)];
                let outcome = ToolOutcome {
                    parts: vec![Part::Text("x".repeat(n as usize % 7 * 300 + 1))],
                    background,
                    ..ToolOutcome::default()
                };
                let call = work.call;
                inputs.push_back(Input::Ran { call, outcome });
                if background.is_some() {
                    let outcome = ToolOutcome::default();
                    inputs.push_back(Input::BackgroundEnded { call, outcome });
                }
            }
            Action::Consult { id: request, .. } => {
                let notes = Vec::new();
                inputs.push_back(Input::Advised { request, notes });
            }
            Action::Wake { at } => later.wake = at,
            Action::Abort { .. }
            | Action::Cancel { .. }
            | Action::Detach { .. }
            | Action::EndBackground { .. }
            | Action::Refresh { .. } => {}
        }
    }
}

/// One line in one write, so that a kill can't leave half of it. The system keeps it even if the
/// process dies.
fn append(folder: &Path, name: &str, line: &str) {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join(name));
    let line = format!("{line}\n");
    file.unwrap().write_all(line.as_bytes()).unwrap();
}

fn prompt_input(id: &str) -> Input {
    let id: Uuid = id.parse().unwrap();
    Input::Prompt(Prompt {
        id: PromptId(id),
        message: UserMessage {
            author: Author::User,
            parts: vec![Part::Text(format!("Prompt {id}"))],
        },
        delivery: match id.as_u128().is_multiple_of(2) {
            true => Delivery::Steer,
            false => Delivery::Queue,
        },
        model: None,
        extra: Value::Null,
        work: None,
        from_agent: false,
        by: None,
        ended: None,
        silent: None,
        missing: None,
    })
}

/// Answers from nothing but the request. Every prompt leads to a few steps.
fn reply(request: &ModelRequest) -> AssistantMessage {
    let is_prompt = |message: &Arc<Message>| match &**message {
        Message::User(message) => message.author == Author::User,
        _ => false,
    };
    let start = request.history.iter().rposition(is_prompt).unwrap_or(0);
    let steps = request.history[start..]
        .iter()
        .filter(|message| matches!(***message, Message::Assistant(_)))
        .count();
    let hash = fnv(&serde_json::to_string(&request.history).unwrap());
    let mut parts = vec![
        AssistantPart::Thinking(format!("Is it {hash:x}?")),
        AssistantPart::Text(format!("Step {steps}, {hash:x}.")),
    ];
    if steps < 1 + hash as usize % 4 {
        for index in 0..=hash % 3 {
            parts.push(AssistantPart::ToolCall(ToolCall {
                id: format!("call_{index}"),
                name: "shell".into(),
                arguments: json!({ "n": hash % 1_000 + index }).to_string(),
            }));
        }
    }
    AssistantMessage {
        model: "m".into(),
        parts,
        native: None,
        stop: StopReason::EndTurn,
        usage: None,
    }
}

/// A number for each thing that was sent, in order.
fn fingerprint(request: &ModelRequest) -> String {
    let history = request.history.iter();
    let hashes = history.map(|it| format!("{:x}", fnv(&serde_json::to_string(it).unwrap())));
    let fixed = format!("{:x}", fnv(&request.system));
    std::iter::once(fixed)
        .chain(hashes)
        .collect::<Vec<_>>()
        .join(" ")
}

fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

// The test.

struct Host {
    process: Child,
    listener: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Heard {
    saved: HashSet<(usize, String)>,
    /// Sessions that had nothing to do when they last said something.
    idle: HashSet<usize>,
    /// How many prompts each session got since then.
    open: [usize; SESSIONS],
    /// How many steps of each session the host has noted.
    steps: [u64; SESSIONS],
}

impl Host {
    fn start(folder: &Path, heard: Arc<Mutex<Heard>>) -> Self {
        heard.lock().unwrap().idle.clear();
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "the_host", "--nocapture", "--test-threads=1"])
            .env(FOLDER, folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let listener = thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                let mut heard = heard.lock().unwrap();
                let words: Vec<&str> = line.split(' ').collect();
                match words[..] {
                    ["saved", session, prompt] => {
                        let session = session.parse().unwrap();
                        heard.saved.insert((session, prompt.to_owned()));
                        heard.idle.remove(&session);
                    }
                    ["idle", session] => {
                        let session = session.parse().unwrap();
                        heard.idle.insert(session);
                        heard.open[session] = 0;
                    }
                    ["noted", session, steps] => {
                        let session: usize = session.parse().unwrap();
                        heard.steps[session] = steps.parse().unwrap();
                    }
                    _ => {}
                }
            }
        });
        Self {
            process,
            listener: Some(listener),
        }
    }

    /// May fail, because the host can be gone at any time.
    fn send(&mut self, session: usize, prompt: &str) {
        if let Some(input) = &mut self.process.stdin {
            let _ = writeln!(input, "{session} {prompt}");
        }
    }
}

/// Kills it, and listens to its last words.
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

#[test]
fn killing_the_process_loses_nothing_and_repeats_nothing() {
    let kills: u64 = match std::env::var("SEPULKIT_KILLS") {
        Ok(kills) => kills.parse().unwrap(),
        Err(_) => 12,
    };
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let heard = Arc::new(Mutex::new(Heard::default()));
    let mut sent: Vec<(usize, String)> = Vec::new();
    let mut chance = 7_u64;
    let mut random = |end: u64| {
        chance = chance
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (chance >> 33) % end
    };

    for kill in 0..kills {
        let mut host = Host::start(folder.path(), heard.clone());
        resend(&mut host, &sent, &heard);
        let end = Instant::now() + Duration::from_millis(30 + random(400));
        let mut left = 5;
        while Instant::now() < end {
            let session = random(SESSIONS as u64) as usize;
            let open = heard.lock().unwrap().open[session];
            if left > 0 && open < MOST_OPEN {
                left -= 1;
                let prompt = PromptId::new().0.to_string();
                heard.lock().unwrap().open[session] += 1;
                host.send(session, &prompt);
                sent.push((session, prompt));
            }
            thread::sleep(Duration::from_millis(random(12)));
        }
        drop(host);
        // The other half is for the next host, so that it's the first one that looks at what's left.
        if kill.is_multiple_of(2) {
            check_notes(folder.path(), &heard);
        }
    }

    // Now in peace.
    let mut host = Host::start(folder.path(), heard.clone());
    resend(&mut host, &sent, &heard);
    let mut progress = (0, Instant::now());
    loop {
        thread::sleep(Duration::from_millis(50));
        let heard = heard.lock().unwrap();
        let (saved, idle) = (heard.saved.len(), &heard.idle);
        if saved == sent.len() && idle.len() == SESSIONS {
            break;
        }
        let end = host.process.try_wait().unwrap();
        assert!(end.is_none(), "the host died by itself: {end:?}");
        // On a slow disk, this can take long. But something has to happen.
        let written = written(folder.path());
        if written != progress.0 {
            progress = (written, Instant::now());
        }
        assert!(
            progress.1.elapsed() < Duration::from_secs(60),
            "it's stuck with {saved} of {} prompts saved, only {idle:?} have nothing to do",
            sent.len()
        );
    }
    drop(host);

    let counts = check(folder.path(), &sent);
    println!("{kills} kills, {} prompts, {counts}", sent.len());
}

/// What a dead host has noted is in the list and in the session. And if the list doesn't know the last of it, somebody
/// will look into that.
fn check_notes(folder: &Path, heard: &Mutex<Heard>) {
    let store = Store::open(&folder.join("store"), Duration::from_secs(10)).unwrap();
    let unfinished = store.unfinished().unwrap();
    let listed = store.list().unwrap();
    for (number, heard) in heard.lock().unwrap().steps.into_iter().enumerate() {
        let id = session_id(number);
        let Some(listed) = listed.iter().find(|it| it.info.id == id) else {
            assert_eq!(heard, 0, "session {number} is gone");
            continue;
        };
        let (listed, saved) = (&listed.info, store.read(id).unwrap().info().unwrap());
        let (in_list, in_session) = (steps_of(listed), steps_of(&saved));
        let all = format!("heard of {heard}, {in_list} in the list, {in_session} in the session");
        assert!(in_list >= heard && in_session >= heard, "{all}");
        assert!(
            in_list == in_session || unfinished.contains(&id),
            "nobody will find out: {all}"
        );
    }
}

/// The size of everything that requests and commands leave behind.
fn written(folder: &Path) -> u64 {
    let files = fs::read_dir(folder).unwrap();
    let sizes = files.map(|file| file.unwrap().metadata().map_or(0, |file| file.len()));
    sizes.sum()
}

/// What wasn't acknowledged, plus some that were, as if the answer had got lost.
fn resend(host: &mut Host, sent: &[(usize, String)], heard: &Mutex<Heard>) {
    for (index, (session, prompt)) in sent.iter().enumerate() {
        let key = (*session, prompt.clone());
        let is_saved = heard.lock().unwrap().saved.contains(&key);
        if !is_saved || index % 10 == 0 {
            host.send(*session, prompt);
        }
    }
}

fn check(folder: &Path, sent: &[(usize, String)]) -> String {
    let ledger = fs::read_to_string(folder.join("ledger")).unwrap();
    let mut started: HashMap<&str, usize> = HashMap::new();
    let mut ended: HashSet<&str> = HashSet::new();
    for line in ledger.lines() {
        match line.split_once(' ') {
            Some(("start", call)) => *started.entry(call).or_default() += 1,
            Some(("end", call)) => assert!(ended.insert(call)),
            _ => panic!("{line}"),
        }
    }
    assert!(
        started.values().all(|count| *count == 1),
        "a command ran twice"
    );

    let store = Store::open(&folder.join("store"), Duration::from_secs(10)).unwrap();
    assert!(store.unfinished().unwrap().is_empty());
    let (mut lost, mut stretches, mut records) = (0, 0, 0);
    let (mut background, mut gone, mut made_way) = (0, 0, 0);
    let mut in_log: HashSet<ExecutionId> = HashSet::new();
    for number in 0..SESSIONS {
        let id = session_id(number);
        let database = folder.join(format!("store/sessions/{id}.db"));
        let database = rusqlite::Connection::open(database).unwrap();
        let healthy: String = database
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(healthy, "ok");

        let reader = store.read(id).unwrap();
        assert_eq!(reader.info().unwrap().status, Status::Idle);
        let log = reader.log(1).unwrap();
        records += log.len();
        let prompts = sent.iter().filter(|(session, _)| *session == number);
        check_prompts(&log, prompts.map(|(_, prompt)| prompt.as_str()));
        let mut goes_on: HashSet<ExecutionId> = HashSet::new();
        for entry in &log {
            match &entry.record {
                Record::CallStarted { call, .. } => assert!(in_log.insert(*call)),
                Record::CallEnded(call) => {
                    let name = call.call.0.to_string();
                    let has_ended = ended.contains(name.as_str());
                    if call.background.is_some() {
                        background += 1;
                        goes_on.insert(call.call);
                    }
                    match call.end {
                        CallEnd::Finished => assert!(has_ended, "a result out of nowhere"),
                        CallEnd::Unknown => lost += 1,
                        // A new prompt came first.
                        CallEnd::Skipped => assert!(!in_log.contains(&call.call), "it has run"),
                        end => panic!("{end:?}"),
                    }
                }
                Record::BackgroundEnded { call, end, .. } => {
                    assert!(goes_on.remove(call), "it has ended before");
                    gone += usize::from(*end == CallEnd::Unknown);
                }
                Record::StretchStarted(_) => stretches += 1,
                _ => {}
            }
        }
        assert!(goes_on.is_empty(), "nobody knows how it ended");
        made_way += check_requests(folder, number, &log);
    }
    for call in started.keys() {
        let call = ExecutionId(call.parse().unwrap());
        assert!(in_log.contains(&call), "it ran before that was saved");
    }
    format!(
        "{records} records, {} commands, {lost} of them with an unknown outcome, {background} that \
         went on, {gone} of them until a kill, {stretches} stretches, {made_way} replies that have \
         made way",
        started.len()
    )
}

fn check_prompts<'a>(log: &[Entry], sent: impl Iterator<Item = &'a str>) {
    let count = |pick: &dyn Fn(&Record) -> Option<PromptId>| {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for id in log.iter().filter_map(|entry| pick(&entry.record)) {
            *counts.entry(id.0.to_string()).or_default() += 1;
        }
        counts
    };
    let accepted = count(&|record| match record {
        Record::PromptAccepted(prompt) => Some(prompt.id),
        _ => None,
    });
    let started = count(&|record| match record {
        Record::TurnStarted { turn, .. } => Some(*turn),
        _ => None,
    });
    let completed = count(&|record| match record {
        Record::TurnEnded {
            turn,
            end: TurnEnd::Completed | TurnEnd::Steered,
        } => Some(*turn),
        _ => None,
    });
    for prompt in sent {
        for counts in [&accepted, &started, &completed] {
            assert_eq!(counts.get(prompt), Some(&1), "{prompt}");
        }
    }
}

/// Within a stretch, requests only grow, also across all the hosts that died. Returns how many replies
/// have made way. Whatever was finished of them went back to the model.
fn check_requests(folder: &Path, number: usize, log: &[Entry]) -> usize {
    let requests = fs::read_to_string(folder.join(format!("requests-{number}"))).unwrap();
    let requests: Vec<Vec<&str>> = requests.lines().map(|it| it.split(' ').collect()).collect();
    let mut breaks = 0;
    for (before, after) in requests.iter().zip(&requests[1..]) {
        breaks += usize::from(!after.starts_with(before));
    }
    let stretches = log
        .iter()
        .filter(|entry| matches!(entry.record, Record::StretchStarted(_)))
        .count();
    let summaries = log
        .iter()
        .filter(|entry| match &entry.record {
            Record::StretchStarted(stretch) => stretch.summary.is_some(),
            _ => false,
        })
        .count();
    // A request for a summary ends differently, so it breaks the row once more. If the host dies
    // before the summary arrives, it asks again with the same words.
    assert!(
        breaks <= stretches + summaries,
        "{breaks} breaks, {stretches} stretches"
    );
    let sent: HashSet<&str> = requests.concat().into_iter().collect();
    let mut made_way = 0;
    for (place, entry) in log.iter().enumerate() {
        let Record::Replied { reply, .. } = &entry.record else {
            continue;
        };
        if !reply.stop.is_made_way() {
            continue;
        }
        made_way += 1;
        // A fresh stretch may leave out its thoughts right after that.
        let mut next = log[place + 1..].iter().map(|entry| &entry.record);
        let next = next.find(|it| matches!(it, Record::Replied { .. } | Record::StretchStarted(_)));
        let message = Message::Assistant(reply.clone());
        let message = format!("{:x}", fnv(&serde_json::to_string(&message).unwrap()));
        assert!(
            sent.contains(message.as_str()) || matches!(next, Some(Record::StretchStarted(_))),
            "something finished is lost"
        );
    }
    made_way
}
