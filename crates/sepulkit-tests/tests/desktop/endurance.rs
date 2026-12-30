//! Is Sepulkit still as good after hours as it was at the start?
//!
//! Other tests kill things and look for what's lost. Here, everything just goes on: agents on two
//! computers, somebody at the window, extensions that come and go, Copilot, the command line, and a
//! bad network between the two computers. The laptop is like the one of a user, so its host has a
//! supervisor. The host on the server is alone.
//!
//! It happens in rounds, and each of them has the same amount of the same work, in another order. At
//! the end of each round, nobody does anything for a minute and a half. Then this looks at what all
//! of it needs. Nothing may grow from round to round.
//!
//! ```text
//! cargo test --release -p sepulkit-tests --test desktop -- endurance
//! ```
//!
//! - `SEPULKIT_ENDURANCE` is how many minutes it takes. With less than twelve rounds, it doesn't judge
//!   what grows.
//! - `SEPULKIT_REPORT` is a folder for the numbers and the logs.
//! - `SEPULKIT_TEST_LEAK` makes the hosts lose something, see `sepulkit_tests::leaks`. Then this has to
//!   fail.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    env,
    ffi::OsStr,
    fmt::Write as _,
    fs::{self, File},
    future::ready,
    io::Write as _,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use futures_util::{FutureExt, StreamExt, stream};
use sepulkit_link::{
    client::Target,
    devices::Rights,
    extension::{HOST, TRUST_FOLDER},
    remote::reach::Way,
};
use sepulkit_tests::{
    KEEP_CONTENT, LINGER, REAL_TOOLS,
    allocated::ALLOCATED,
    dice::Dice,
    growth::{Limit, Table, Unit, median},
    leaks::{LEAK, LEAK_EVERY},
    measure::{Process, Used, adopt_orphans, files, processes, started_by, used, window_parts},
    script::{COUNTS, call, micros_now, prompt, say},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::sleep;
use uuid::Uuid;

#[path = "endurance/agents.rs"]
mod agents;
#[path = "endurance/life.rs"]
mod life;
#[path = "endurance/person.rs"]
pub mod person;

use agents::{Agent, Kind, Record, Site, picture};
use life::{
    CopilotSession, Viewer, bad_network, fill_answers, fill_states, install, sepulkit,
    work_with_copilot, work_with_extensions,
};
use person::{FAMILIAR, REPORT, Report, SEED, STAGE, familiar, prefix};

use crate::{
    copilot::Copilot,
    devices::in_the_background,
    driver::{Part, number},
    pair::{self, Pair, Weather, introduce},
    rig::{Rig, Talk, eventually, options},
};

const MINUTES: &str = "SEPULKIT_ENDURANCE";
const FOLDER: &str = "SEPULKIT_REPORT";

/// Groups in the table.
const SERVER: &str = "The host on the server";
const SUPERVISOR: &str = "The supervisor on the laptop";
const EXTENSION: &str = "The extension that stays";
const TOGETHER: &str = "Everything together";

/// Files in the folder of a host, see [`ALLOCATED`].
const HOST_MEMORY: &str = "host-memory.txt";
const APP_MEMORY: &str = "app-memory.txt";

/// Sessions are kept for so many rounds. After that, there's as much of everything as in the round
/// before.
const KEEP: usize = 2;

/// Before the measuring starts, whatever nobody needs has to be gone: open sessions, processes of
/// extensions, images of deleted sessions, and connections that the network has forgotten.
const SETTLE: Duration = Duration::from_secs(45);
/// How long to look at what everything does at rest.
const REST: Duration = Duration::from_secs(45);

/// How much more there may be at the end of a run than after the warm-up. This is what the system says
/// about a process. Allocators keep what's free again for later, and that goes up for hours: by up to
/// 5 MB of 60 in complete runs without any leak, and by up to 7 MB of 105.
const MEMORY: Limit = Limit::Growth {
    least: 8e6,
    share: 0.12,
};
/// This is what the program itself has allocated, and SQLite. It finds a leak long before the other one.
const OWN_MEMORY: Limit = Limit::Growth {
    least: 3e6,
    share: 0.05,
};
/// Supervisors and the processes of extensions have only a few megabytes.
const SMALL_MEMORY: Limit = Limit::Growth {
    least: 5e5,
    share: 0.05,
};
/// For the app, its host and an extension together, see the speed budgets in `docs/design.md`. Here,
/// the supervisor counts as well.
const ALL_MEMORY: Limit = Limit::Most(250e6);
/// Handles, threads, processes and files.
const COUNT: Limit = Limit::Growth {
    least: 4.0,
    share: 0.03,
};
/// In percent of a core.
const REST_TIME: Limit = Limit::Growth {
    least: 0.5,
    share: 0.5,
};
const SIZE: Limit = Limit::Growth {
    least: 3e6,
    share: 0.08,
};
/// What a prompt adds to the longest session. That's the same work in each round, so it only changes by
/// 3%, once the conversation is as full as it gets.
const EACH: Limit = Limit::Growth {
    least: 2e3,
    share: 0.15,
};
/// In milliseconds. The computers of GitHub have others beside them, so their speed changes.
const SPEED: Limit = Limit::Growth {
    least: 2.0,
    share: 0.5,
};

/// What agents do on the laptop in each round, and how often.
const WORK_HERE: &[(Kind, usize)] = &[
    (Kind::Talk, 6),
    (Kind::Work, 14),
    (Kind::Ask, 4),
    (Kind::StopTalk, 3),
    (Kind::StopWork, 3),
    (Kind::Retry, 3),
    (Kind::Refuse, 2),
    (Kind::Look, 4),
    (Kind::Queue, 3),
    (Kind::Change, 4),
    (Kind::Long, 2),
    (Kind::Big, 2),
    (Kind::Background, 4),
];
/// The same on the server.
const WORK_THERE: &[(Kind, usize)] = &[
    (Kind::Talk, 1),
    (Kind::Work, 6),
    (Kind::Ask, 2),
    (Kind::StopTalk, 1),
    (Kind::StopWork, 1),
    (Kind::Look, 2),
    (Kind::Queue, 1),
    (Kind::Long, 1),
    (Kind::Big, 1),
    (Kind::Background, 2),
];
/// What's added to the longest session on each computer. A fresh stretch saves everything again that
/// the agent still needs, and that's a lot. So each round has exactly one, or luck would decide how
/// much a round adds.
const MARATHON: &[Kind] = &[Kind::Work, Kind::Fill, Kind::Look, Kind::Work, Kind::Talk];

pub fn endurance() {
    let minutes = number(MINUTES).unwrap_or(15);
    let end = Instant::now() + Duration::from_secs(minutes * 60);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let seed = number(SEED).unwrap_or(now.as_secs());
    println!("{SEED}={seed}, for {minutes} minutes");
    adopt_orphans();
    in_the_background(async || {
        let mut world = World::new(seed).await;
        let lived = AssertUnwindSafe(world.live(end)).catch_unwind().await;
        let trouble = lived.err().map(|problem| {
            let text = problem.downcast_ref::<String>().cloned();
            let text = text.or_else(|| problem.downcast_ref::<&str>().map(ToString::to_string));
            text.unwrap_or_default()
        });
        world.keep(trouble.is_some());
        let problems = world.table.problems();
        world.write_report(Some(trouble.as_deref()));
        if let Some(trouble) = trouble {
            panic!("round {} has gone wrong: {trouble}", world.round);
        }
        assert!(problems.is_empty(), "{problems:#?}");
    });
}

/// What agents have done so far.
#[derive(Default)]
struct Done {
    sessions: usize,
    prompts: usize,
    commands: usize,
}

struct World {
    seed: u64,
    start: Instant,
    pair: Pair,
    copilot: Copilot,
    app: Part,
    /// Has the panel of the extension open that stays.
    viewer: Option<Viewer>,
    /// Where all programs leave their temporary files.
    temp: PathBuf,
    /// The processes that were there before.
    strangers: Vec<Process>,
    /// The processes that have to be there the whole time, once the first round is over.
    residents: Vec<(&'static str, u32)>,
    round: usize,
    /// The longest sessions, here and there.
    marathons: [Option<Record>; 2],
    /// How large their files were after the last round.
    lengths: [Option<f64>; 2],
    /// These sessions stay as they are. They're on the laptop.
    familiar: Vec<Record>,
    /// In which round a session was there for the first time.
    seen: HashMap<String, usize>,
    old_copilot: VecDeque<Vec<CopilotSession>>,
    done: Done,
    table: Table,
}

/// Where all programs should leave their temporary files.
fn places(temp: &Path) -> Vec<(&'static str, PathBuf)> {
    let names = ["TMPDIR", "TEMP", "TMP"];
    names.map(|name| (name, temp.to_owned())).into()
}

fn start_host(rig: &Rig, temp: &Path) {
    let places = places(temp);
    let places = places
        .iter()
        .map(|(name, at)| (*name, at.to_str().unwrap()));
    let (log, allocated) = (env::var("SEPULKIT_LOG"), rig.place.folder.join(HOST_MEMORY));
    // If there's a leak at all, it's a slow one, so that everything else still works for hours.
    let every = match env::var(LEAK).is_ok_and(|kind| kind == "memory") {
        true => "100",
        false => "10",
    };
    let mut variables = vec![
        (ALLOCATED, allocated.to_str().unwrap()),
        // As much as for a user.
        ("SEPULKIT_LOG", log.as_deref().unwrap_or("info")),
        (LINGER, "3000"),
        (KEEP_CONTENT, "120000"),
        (REAL_TOOLS, "1"),
        (LEAK_EVERY, every),
    ];
    variables.extend(places);
    rig.start_with(&variables);
}

impl World {
    async fn new(seed: u64) -> Self {
        let strangers = processes().unwrap();
        let copilot = Copilot::new();
        let laptop = Rig::with_everything(copilot.home());
        let temp = laptop.project().with_file_name("temp");
        fs::create_dir(&temp).unwrap();
        let (server, line) = pair::server().await;
        let mut dice = Dice(seed);
        for rig in [&laptop, &server] {
            fs::create_dir_all(&rig.place.folder).unwrap();
            fs::write(rig.place.folder.join(COUNTS), "").unwrap();
            start_host(rig, &temp);
            let client = rig.client().await;
            let trust = json!({ "channel": HOST, "folder": rig.project(), "trusted": true });
            let trusted = client.client.request::<Value>(TRUST_FOLDER, trust);
            trusted.await.unwrap();
            rig.file("guide.md", &agents::words(&mut dice, 100));
            let picture = picture(&mut dice, 640, 480);
            fs::write(rig.project().join("picture.png"), picture).unwrap();
        }
        let device = introduce(&server, &line.address, &laptop, Rights::Full).await;
        let way = Way {
            folder: laptop.place.folder.clone(),
            device,
        };
        let viewer = Some(install(&laptop).await);
        let (seed_of_person, places) = (seed.to_string(), places(&temp));
        let allocated = laptop.place.folder.join(APP_MEMORY);
        let mut variables: Vec<(&str, &OsStr)> = vec![
            (SEED, seed_of_person.as_ref()),
            (ALLOCATED, allocated.as_ref()),
            ("SEPULKIT_LOG", "warn,sepulkit_desktop=info".as_ref()),
        ];
        variables.extend(places.iter().map(|(name, at)| (*name, at.as_os_str())));
        let app = Part::start_with(&laptop, "endurance", &variables);
        Self {
            seed,
            start: Instant::now(),
            pair: Pair {
                server,
                laptop,
                line,
                way,
            },
            copilot,
            app,
            viewer,
            temp,
            strangers,
            residents: Vec::new(),
            round: 0,
            marathons: [None, None],
            lengths: [None, None],
            familiar: Vec::new(),
            seen: HashMap::new(),
            old_copilot: VecDeque::new(),
            done: Done::default(),
            table: Table::default(),
        }
    }

    /// Others for each use in each round, but the same ones with the same seed.
    fn dice(&self, purpose: u64) -> Dice {
        let number = self.round as u64 * 1_000 + purpose;
        Dice(self.seed ^ number.wrapping_mul(0xa076_1d64_78bd_642f))
    }

    async fn live(&mut self, end: Instant) {
        self.prepare().await;
        let mut longest = Duration::ZERO;
        loop {
            let start = Instant::now();
            self.round += 1;
            self.work().await;
            let worked = start.elapsed();
            self.tidy_up().await;
            self.measure_speed().await;
            self.measure_rest().await;
            self.read_logs();
            longest = longest.max(start.elapsed());
            println!(
                "round {} took {:.0?}, {worked:.0?} of it for the work. That makes {} prompts",
                self.round,
                start.elapsed(),
                self.done.prompts
            );
            self.write_report(None);
            if Instant::now() + longest > end {
                break;
            }
        }
        self.end().await;
    }

    /// Makes the sessions that stay, and fills what usually takes days to get full.
    async fn prepare(&mut self) {
        fill_answers(&self.pair.laptop).await;
        fill_answers(&self.pair.server).await;
        fill_states(&self.pair.laptop).await;
        let [here, there] = sites(&self.pair);
        let familiar = stream::iter(1..=FAMILIAR).map(async |number| {
            let dice = self.dice(number as u64);
            let mut agent = Agent::new(&here, familiar(number), dice).await;
            for kind in [Kind::Talk, Kind::Work, Kind::Look, Kind::Work] {
                agent.does(kind).await;
            }
            agent.leave()
        });
        let familiar: Vec<Record> = familiar.buffered(4).collect().await;
        let mut marathons = [None, None];
        for (number, site) in [&here, &there].into_iter().enumerate() {
            let title = format!("Marathon {}", ["here", "there"][number]);
            let dice = self.dice(100 + number as u64);
            let mut agent = Agent::new(site, title, dice).await;
            agent.does(Kind::Talk).await;
            marathons[number] = Some(agent.leave());
        }
        let mut ledger = self.pair.laptop.ledger();
        for record in familiar.iter().chain(marathons.iter().flatten()) {
            record.compare(&mut ledger);
        }
        (self.familiar, self.marathons) = (familiar, marathons);
        self.empty_ledgers();
        println!("everything is there after {:.0?}", self.start.elapsed());
    }

    /// Only the test needs what's in these, and they'd grow.
    fn empty_ledgers(&self) {
        for rig in [&self.pair.laptop, &self.pair.server] {
            for file in ["ledger.txt", "requests.jsonl"] {
                File::create(rig.place.folder.join(file)).unwrap();
            }
        }
    }

    /// Everybody does something at once.
    async fn work(&mut self) {
        let round = self.round;
        let stage = format!("work {round:03}");
        self.tell(&stage);
        let [here, there] = sites(&self.pair);
        let [first, second] = std::mem::take(&mut self.marathons);
        let laptop = &self.pair.laptop;
        let (places, network) = (places(&self.temp), self.dice(6));
        let viewer = self.viewer.take().unwrap();
        let (records, records_there, first, second, copilots, viewer, person, (), ()) = tokio::join!(
            work_in_sessions(&here, round, WORK_HERE, 9, 4, self.dice(1)),
            work_in_sessions(&there, round, WORK_THERE, 6, 2, self.dice(2)),
            go_on(&here, first, self.dice(3)),
            go_on(&there, second, self.dice(4)),
            work_with_copilot(&here, &self.copilot, round, self.dice(5)),
            work_with_extensions(laptop, viewer),
            report_of(laptop, &mut self.app, &stage),
            use_command_line(laptop, &places, round),
            bad_network(&self.pair.line, network),
        );
        self.old_copilot.push_back(copilots);
        self.viewer = Some(viewer);

        // Whatever somebody has asked for is there once, and has run once.
        let mut marathons = [first, second];
        for ((site, records), marathon) in [(&here, &records), (&there, &records_there)]
            .into_iter()
            .zip(&mut marathons)
        {
            let mut ledger = site.rig.ledger();
            self.done.commands += ledger.len();
            for record in records {
                record.check(site, 1_000).await;
                record.compare(&mut ledger);
                self.done.sessions += 1;
                self.done.prompts += record.prompts();
            }
            marathon.check(site, MARATHON.len()).await;
            marathon.compare(&mut ledger);
            marathon.forget_commands();
            self.done.prompts += MARATHON.len();
            for (command, times) in ledger {
                let is_known = command.contains("person") || command.contains("sepulkit");
                assert!(is_known && times == (1, 1), "{command} ran {times:?} times");
            }
        }
        self.marathons = marathons.map(Some);
        self.done.prompts += person.prompts.len();
        look_for_prompts([&here, &there], round, person.prompts).await;
        // The others are still as they were.
        let familiar = &self.familiar[round % self.familiar.len()];
        familiar.check(&here, 1_000).await;
    }

    /// Deletes what's old, so that every round ends with the same amount.
    async fn tidy_up(&mut self) {
        let round = self.round;
        let kept = self.familiar.iter().chain(self.marathons.iter().flatten());
        let kept: HashSet<&str> = kept.map(|it| &*it.talk.session).collect();
        for site in sites(&self.pair) {
            let client = site.client().await;
            for session in client.list().await {
                let session = session.resource;
                if kept.contains(&*session) {
                    continue;
                }
                if round >= *self.seen.entry(session.clone()).or_insert(round) + KEEP {
                    let params = json!({ "channel": session });
                    let deleted = client.client.request::<Value>("disposeSession", params);
                    deleted.await.unwrap();
                    self.seen.remove(&session);
                }
            }
        }
        if self.old_copilot.len() > KEEP {
            let old = self.old_copilot.pop_front().unwrap();
            old.into_iter().for_each(CopilotSession::delete);
        }
    }

    /// Without a limit, it's only there to compare.
    fn note(
        &mut self,
        group: &str,
        name: &str,
        unit: Unit,
        limit: impl Into<Option<Limit>>,
        value: f64,
    ) {
        self.table.add(group, name, unit, limit.into(), value);
        if let Some(folder) = env::var_os(FOLDER) {
            let line = format!("{},{group},{name},{value}\n", self.round);
            let mut options = File::options();
            let file = options.create(true).append(true);
            let file = file.open(Path::new(&folder).join("numbers.csv"));
            file.unwrap().write_all(line.as_bytes()).unwrap();
        }
    }

    /// How long people and programs wait, with nothing else in the way.
    async fn measure_speed(&mut self) {
        self.pair.line.set(Weather::Fine);
        sleep(Duration::from_secs(5)).await;
        let group = "How long it takes";
        for (name, waits) in [
            ("The processor alone, to compare", compute()),
            ("The disk alone, to compare", save(&self.temp)),
        ] {
            self.note(group, name, Unit::Milliseconds, None, middle(&waits));
        }
        for (name, waits) in self.measure_hosts().await {
            self.note(group, name, Unit::Milliseconds, SPEED, middle(&waits));
        }
        let stage = format!("measure {:03}", self.round);
        self.tell(&stage);
        let report = report_of(&self.pair.laptop, &mut self.app, &stage).await;
        for (name, time) in report.times {
            let group = "How long it takes in the window";
            self.note(group, &name, Unit::Milliseconds, SPEED, time);
        }
    }

    async fn measure_hosts(&self) -> Vec<(&'static str, Vec<Duration>)> {
        let mut all = Vec::new();
        let [here, there] = sites(&self.pair);
        for (name, site) in [("List the sessions", &here), ("List those there", &there)] {
            let client = site.client().await;
            let mut waits = Vec::new();
            for _ in 0..20 {
                let start = Instant::now();
                client.list().await;
                waits.push(start.elapsed());
            }
            all.push((name, waits));
        }
        let marathon = &self.marathons[0].as_ref().unwrap().talk;
        let familiar = self.familiar.iter().map(|it| &it.talk).take(10);
        for (name, talks) in [
            ("Read a session", familiar.collect()),
            ("Read the longest one", vec![marathon; 5]),
        ] {
            let mut waits = Vec::new();
            for talk in talks {
                let mut client = here.client().await;
                let start = Instant::now();
                client.open(talk, Some(3)).await;
                waits.push(start.elapsed());
            }
            all.push((name, waits));
        }
        // From the prompt to the request to the model.
        let mut client = here.client().await;
        let talk = client.new_session(here.rig).await;
        let mut sent = HashMap::new();
        for count in 1..=30 {
            let title = format!("Round {:03}, wait {count}", self.round);
            sent.insert(title.clone(), micros_now());
            client.ask(&talk, &prompt(&title, &[say("Yes.")])).await;
        }
        let requests = here.rig.requests();
        let waits = requests.iter().filter_map(|request| {
            let sent = sent.get(&request.title)?;
            Some(Duration::from_micros(request.at.saturating_sub(*sent)))
        });
        all.push(("Send a prompt", waits.collect()));
        let mut waits = Vec::new();
        for _ in 0..5 {
            waits.push(sepulkit(here.rig, &places(&self.temp), &["list"]).await);
        }
        all.push(("Run `sepulkit list`", waits));
        all
    }

    /// Looks for the processes that have to be there the whole time.
    fn find_residents(&self) -> Vec<(&'static str, u32)> {
        let laptop = self.pair.laptop.host_id();
        let all = processes().unwrap();
        let children = started_by(laptop, &all);
        let engine = children.iter().find(|it| it.name == "sepulkit-engine");
        let engine = engine.expect("the process of the extension that stays");
        vec![
            ("The host on the laptop", laptop),
            (SERVER, self.pair.server.host_id()),
            ("The app", self.app.id()),
            (SUPERVISOR, self.pair.laptop.supervisor_id()),
            (EXTENSION, engine.id),
        ]
    }

    /// Nobody does anything for a while, and then this looks at everything.
    async fn measure_rest(&mut self) {
        self.empty_ledgers();
        sleep(SETTLE).await;
        let residents = self.find_residents();
        if self.residents.is_empty() {
            self.residents.clone_from(&residents);
        }
        // If one of them crashes, Sepulkit starts the next one, and nobody else would notice.
        assert_eq!(self.residents, residents, "one of them was replaced");
        let look = || -> Vec<Used> {
            let look = |(name, id): &(&str, u32)| {
                used(*id).unwrap_or_else(|problem| panic!("{name}: {problem}"))
            };
            residents.iter().map(look).collect()
        };
        let (start, before) = (Instant::now(), look());
        sleep(REST).await;
        let (time, now) = (start.elapsed().as_secs_f64(), look());
        assert_eq!(residents, self.find_residents(), "one of them has ended");
        let mut together = 0.0;
        for ((group, id), (before, now)) in residents.iter().zip(before.iter().zip(&now)) {
            let memory = now.memory as f64;
            let is_small = [EXTENSION, SUPERVISOR].contains(group);
            let limit = if is_small { SMALL_MEMORY } else { MEMORY };
            self.note(group, "Memory", Unit::Bytes, limit, memory);
            if *group != SERVER {
                together += memory;
            }
            if let Some((own, sqlite)) = self.allocated_by(*id).await {
                let name = "What it has allocated of that";
                self.note(group, name, Unit::Bytes, OWN_MEMORY, own);
                if sqlite > 0.0 {
                    let name = "What SQLite has allocated of that";
                    self.note(group, name, Unit::Bytes, OWN_MEMORY, sqlite);
                }
            }
            for (name, count) in [
                ("Open files and handles", now.handles),
                ("Threads", Some(now.threads)),
                ("Parts of windows", window_parts(*id).filter(|it| *it > 0)),
            ] {
                if let Some(count) = count {
                    self.note(group, name, Unit::Count, COUNT, count as f64);
                }
            }
            let busy = (now.cpu - before.cpu).as_secs_f64() / time * 100.0;
            self.note(group, "Busy at rest", Unit::Percent, REST_TIME, busy);
            if let (Some(before), Some(now)) = (before.written, now.written) {
                let written = (now - before) as f64 / time * 60.0;
                let name = "Written in a minute at rest";
                self.note(group, name, Unit::Bytes, SIZE, written);
            }
        }
        let name = "Memory of all these on the laptop";
        self.note(TOGETHER, name, Unit::Bytes, ALL_MEMORY, together);
        self.count_processes();
        self.count_files().await;
    }

    /// The program itself and SQLite. `None` if it doesn't count that.
    async fn allocated_by(&self, process: u32) -> Option<(f64, f64)> {
        let Pair { laptop, server, .. } = &self.pair;
        let file = match process {
            it if it == laptop.host_id() => laptop.place.folder.join(HOST_MEMORY),
            it if it == server.host_id() => server.place.folder.join(HOST_MEMORY),
            it if it == self.app.id() => laptop.place.folder.join(APP_MEMORY),
            _ => return None,
        };
        eventually("the end of the last count", || {
            ready(fs::remove_file(&file).ok())
        })
        .await;
        let read = || {
            let text = fs::read_to_string(&file).unwrap_or_default();
            let mut numbers = text.split(' ').map_while(|it| it.parse::<f64>().ok());
            ready(numbers.next().zip(numbers.next()))
        };
        Some(eventually("a new count", read).await)
    }

    /// Everything that belongs to this test at the moment.
    fn family(&self) -> Vec<Process> {
        let (all, own) = (processes().unwrap(), std::process::id());
        // Whoever has started a supervisor is gone, so most systems don't know whose it is.
        let roots = self.residents.iter().map(|(_, id)| *id).chain([own]);
        let known = roots.flat_map(|root| started_by(root, &all));
        let is_lost = |it: &&Process| {
            let is_sepulkit = it.name.starts_with("sepulkit-") && it.id != own;
            is_sepulkit && !it.is_in(&self.strangers)
        };
        let family = known.chain(all.iter().filter(is_lost));
        let mut family: Vec<Process> = family.filter(|it| !is_ours_to_bury(it)).cloned().collect();
        family.sort_by_key(|it| it.id);
        family.dedup_by_key(|it| it.id);
        family
    }

    fn count_processes(&mut self) {
        let mut others = self.family();
        others.retain(|it| self.residents.iter().all(|(_, id)| *id != it.id));
        let names: Vec<&str> = others.iter().map(|it| &*it.name).collect();
        println!("besides those that stay, there's {names:?}");
        let (name, count) = ("Other processes at rest", names.len() as f64);
        self.note(TOGETHER, name, Unit::Count, COUNT, count);
    }

    async fn count_files(&mut self) {
        for (at, group) in ["The disk of the laptop", "The disk of the server"]
            .into_iter()
            .enumerate()
        {
            let rig = [&self.pair.laptop, &self.pair.server][at];
            let folder = rig.place.folder.clone();
            let size = |name: &str| files(&folder.join(name)).bytes as f64;
            // Somebody goes on with this session in each round, so it's the only one that grows.
            let marathon = self.marathons[at].as_ref().unwrap();
            let id = marathon.talk.name();
            // Until the host has closed it, what's new is in a file beside it.
            let journal = folder.join(format!("sessions/{id}.db-wal"));
            let is_closed = || ready((!journal.exists()).then_some(()));
            eventually("the host to close the longest session", is_closed).await;
            let long = size(&format!("sessions/{id}.db"));
            let printed = files(&folder.join("scratch").join(id));
            let pictures = marathon.pictures;
            let all = files(&folder);
            let mut rest = all.bytes as f64;
            for (name, at, of_marathon) in [
                ("Sessions", "sessions", long),
                ("Pictures", "blobs", pictures.bytes as f64),
                (
                    "What commands have printed",
                    "scratch",
                    printed.bytes as f64,
                ),
                ("What the app has saved", "desktop", 0.0),
                ("Logs", "logs", 0.0),
                ("The programs of Sepulkit", "versions", 0.0),
            ] {
                // There's no app on the server, and no supervisor with its versions.
                if folder.join(at).exists() {
                    let size = size(at);
                    rest -= size;
                    self.note(group, name, Unit::Bytes, SIZE, size - of_marathon);
                }
            }
            self.note(group, "Everything else", Unit::Bytes, SIZE, rest);
            // Not for all prompts so far: such a number remembers all rounds, and settles for hours.
            if let Some(before) = self.lengths[at].replace(long) {
                let name = "What a prompt adds to the longest session";
                let each = (long - before) / MARATHON.len() as f64;
                self.note(group, name, Unit::Bytes, EACH, each);
            }
            let count = (all.count - pictures.count - printed.count) as f64;
            self.note(group, "Number of files", Unit::Count, COUNT, count);
        }
        let temp = files(&self.temp);
        for (name, unit, limit, value) in [
            ("Temporary files", Unit::Count, COUNT, temp.count),
            ("Their size", Unit::Bytes, SIZE, temp.bytes),
        ] {
            self.note(TOGETHER, name, unit, limit, value as f64);
        }
    }

    /// Sepulkit gets over a crash by itself. Without a look into the logs, nobody would hear of it.
    fn read_logs(&self) {
        for rig in [&self.pair.laptop, &self.pair.server] {
            for name in ["host", "supervisor", "desktop"] {
                let log = rig.place.logs().join(format!("{name}.log"));
                let log = fs::read_to_string(log).unwrap_or_default();
                // There are also parts of others in the app.
                let is_app = name == "desktop";
                let sign = if is_app { " ERROR sepulkit" } else { " ERROR " };
                let problem = log.lines().find(|line| line.contains(sign));
                assert_eq!(problem, None, "it's in {name}.log");
            }
        }
    }

    /// Everything ends as it should, and starts again with all that was there.
    async fn end(&mut self) {
        self.tell("end");
        let end = eventually("the end of the app", || ready(self.app.end()));
        assert!(end.await, "the app has gone wrong");
        let family = self.family();
        let rigs = [&self.pair.laptop, &self.pair.server];
        for rig in rigs {
            sepulkit(rig, &places(&self.temp), &["stop-host"]).await;
        }
        assert_eq!(self.pair.server.wait_for_end(), Some(0));
        assert!(!self.pair.laptop.is_running(), "it didn't stop");
        for rig in rigs {
            check_databases(&rig.place.folder);
        }
        eventually("the end of all processes", async || {
            let all = processes().unwrap();
            let own = started_by(std::process::id(), &all);
            let is_over = own.iter().all(|it| is_ours_to_bury(it));
            (is_over && family.iter().all(|it| !it.is_in(&all))).then_some(())
        })
        .await;
        for rig in rigs {
            start_host(rig, &self.temp);
        }
        let sites = sites(&self.pair);
        for (site, record) in sites.iter().zip(self.marathons.iter().flatten()) {
            record.check(site, 100_000).await;
        }
        for record in &self.familiar {
            record.check(&sites[0], 1_000).await;
        }
    }

    /// Tells the person at the window what comes next.
    fn tell(&self, stage: &str) {
        let file = self.pair.laptop.place.folder.join(STAGE);
        fs::write(file.with_extension("new"), stage).unwrap();
        fs::rename(file.with_extension("new"), file).unwrap();
    }

    /// For whoever wants to know what has gone wrong. The logs are always worth a look, and `all`
    /// adds everything else that says what has happened.
    fn keep(&self, all: bool) {
        let Some(to) = env::var_os(FOLDER).map(PathBuf::from) else {
            return;
        };
        for (name, rig) in [("laptop", &self.pair.laptop), ("server", &self.pair.server)] {
            let (from, to) = (&rig.place.folder, to.join(name));
            let folders: &[&str] = if all {
                &["logs", "sessions"]
            } else {
                &["logs"]
            };
            for folder in folders {
                fs::create_dir_all(to.join(folder)).unwrap();
                for file in fs::read_dir(from.join(folder))
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    let _ = fs::copy(file.path(), to.join(folder).join(file.file_name()));
                }
            }
            for file in ["ledger.txt", "requests.jsonl", REPORT]
                .iter()
                .filter(|_| all)
            {
                let _ = fs::copy(from.join(file), to.join(file));
            }
        }
    }

    /// Writes what's known so far. Once it's over, `end` says whether something has gone wrong.
    fn write_report(&self, end: Option<Option<&str>>) {
        let problems = self.table.problems();
        let result = match end {
            None => "❌ It hasn't come to its end.".to_owned(),
            Some(Some(trouble)) => {
                let line = trouble.lines().next().unwrap_or_default();
                format!("❌ Round {} has gone wrong: `{line}`", self.round)
            }
            Some(None) if !self.table.is_long_enough() => {
                "✅ All went well. It was too short to say what grows.".to_owned()
            }
            Some(None) if problems.is_empty() => "✅ Nothing grows.".to_owned(),
            Some(None) => format!("❌ {}.", problems.join(".<br>❌ ")),
        };
        let (minutes, done) = (self.start.elapsed().as_secs() / 60, &self.done);
        let mut text = String::new();
        let _ = writeln!(
            text,
            "{result}\n\n{} rounds in {} h {:02} min, with {} sessions, {} prompts and {} commands. \
             The seed was {}.\n\n{}",
            self.round,
            minutes / 60,
            minutes % 60,
            done.sessions,
            done.prompts,
            done.commands,
            self.seed,
            self.table.write()
        );
        match env::var_os(FOLDER) {
            Some(folder) => fs::write(Path::new(&folder).join("report.md"), text).unwrap(),
            None if end.is_some() => println!("{text}"),
            None => {}
        }
    }
}

/// It has ended, but nobody has told the system that it can go. On Linux, that would be up to this
/// test, because its own parent is gone.
fn is_ours_to_bury(process: &Process) -> bool {
    process.is_dead && process.parent == std::process::id()
}

/// The laptop and the server, for somebody at the laptop.
fn sites(pair: &Pair) -> [Site<'_>; 2] {
    [
        Site {
            rig: &pair.laptop,
            way: pair.laptop.options(),
        },
        Site {
            rig: &pair.server,
            way: options(Target::There(pair.way.clone())),
        },
    ]
}

/// Does all of this work in several sessions, each with `size` prompts, and a few of them at once.
async fn work_in_sessions(
    site: &Site<'_>,
    round: usize,
    work: &[(Kind, usize)],
    size: usize,
    at_once: usize,
    mut dice: Dice,
) -> Vec<Record> {
    let kinds = work.iter();
    let kinds = kinds.flat_map(|(kind, count)| std::iter::repeat_n(*kind, *count));
    let mut kinds: Vec<Kind> = kinds.collect();
    dice.shuffle(&mut kinds);
    let sessions = kinds.chunks(size).zip(1..).map(|(kinds, number)| {
        let title = format!("Round {round:03}, agent {number}");
        (title, kinds, Dice(dice.number()))
    });
    let sessions = stream::iter(sessions).map(async |(title, kinds, dice)| {
        let mut agent = Agent::new(site, title, dice).await;
        for kind in kinds {
            agent.does(*kind).await;
        }
        agent.leave()
    });
    sessions.buffer_unordered(at_once).collect().await
}

/// Goes on with the longest session. Each round adds as much as the one before.
async fn go_on(site: &Site<'_>, marathon: Option<Record>, dice: Dice) -> Record {
    let mut agent = Agent::go_on(site, marathon.unwrap(), dice, Dice(1)).await;
    let before = agent.record.fresh_stretches;
    for kind in MARATHON {
        agent.does(*kind).await;
    }
    let fresh = agent.record.fresh_stretches - before;
    assert_eq!(fresh, 1, "the rounds of the longest session aren't alike");
    agent.leave()
}

/// Waits until the person at the window is done with this.
async fn report_of(laptop: &Rig, app: &mut Part, stage: &str) -> Report {
    let file = laptop.place.folder.join(REPORT);
    loop {
        let report = fs::read(&file).ok();
        let report = report.and_then(|it| serde_json::from_slice::<Report>(&it).ok());
        if let Some(report) = report.filter(|report| report.stage == stage) {
            return report;
        }
        assert_eq!(app.end(), None, "the app has ended");
        sleep(Duration::from_millis(200)).await;
    }
}

/// Looks for everything that the person at the window has asked.
async fn look_for_prompts(sites: [&Site<'_>; 2], round: usize, mut expected: Vec<String>) {
    let start = prefix(&format!("{round:03}"));
    let mut found = Vec::new();
    for site in sites {
        let mut client = site.client().await;
        for session in client.list().await {
            if !session.title.starts_with(&start) {
                continue;
            }
            let talk = Talk::named(session.resource.strip_prefix("ahp-session:/").unwrap());
            client.open(&talk, Some(1_000)).await;
            let turns = client.chat(&talk).turns.iter();
            found.extend(turns.filter_map(|turn| {
                let mut lines = turn.message.text.lines();
                let title = lines.find(|line| line.starts_with(&start));
                title.map(str::to_owned)
            }));
        }
    }
    found.sort();
    expected.sort();
    assert_eq!(found, expected);
}

/// What people and scripts do with `sepulkit`. Each time, it's a new client for the host.
async fn use_command_line(rig: &Rig, places: &[(&'static str, PathBuf)], round: usize) {
    let id = Uuid::now_v7().to_string();
    let run = json!({ "id": format!("sepulkit-{round:03}"), "ms": 100, "lines": 5 });
    let script = [call("run", run), say("Done.")];
    let first = prompt(&format!("Round {round:03}, sepulkit"), &script);
    let more = prompt(&format!("Round {round:03}, sepulkit again"), &[say("Yes.")]);
    let commands: [&[&str]; 10] = [
        &["status"],
        &["new", "--id", &id, &first],
        &["list"],
        &["show", &id],
        &["prompt", &id, &more],
        &["list", "--json"],
        &["show", &id, "--all", "--json"],
        &["extension"],
        &["--on", "server", "list"],
        &["devices"],
    ];
    for command in commands {
        sepulkit(rig, places, command).await;
        sleep(Duration::from_secs(4)).await;
    }
}

/// The median, in milliseconds.
fn middle(times: &[Duration]) -> f64 {
    median(times.iter().map(|time| time.as_secs_f64() * 1e3))
}

/// Always the same work. If this takes longer, it's because of the computer.
fn compute() -> Vec<Duration> {
    let content = vec![7_u8; 4_000_000];
    let times = (0..10).map(|_| {
        let start = Instant::now();
        std::hint::black_box(Sha256::digest(&content));
        start.elapsed()
    });
    times.collect()
}

fn save(folder: &Path) -> Vec<Duration> {
    let path = folder.join("disk");
    let times = (0..20).map(|_| {
        let start = Instant::now();
        let mut file = File::create(&path).unwrap();
        file.write_all(&[7; 20_000]).unwrap();
        file.sync_all().unwrap();
        start.elapsed()
    });
    let times = times.collect();
    fs::remove_file(path).unwrap();
    times
}

/// SQLite looks at every page of them. After the end of the host, there's nothing else beside them.
fn check_databases(folder: &Path) {
    let sessions = fs::read_dir(folder.join("sessions")).unwrap();
    let sessions = sessions.map(|file| file.unwrap().path());
    let others = ["index.db", "extensions.db"].map(|name| folder.join(name));
    for path in sessions.chain(others).filter(|path| path.exists()) {
        let is_database = path.extension().is_some_and(|it| it == "db");
        assert!(is_database, "{} was left behind", path.display());
        let file = rusqlite::Connection::open(&path).unwrap();
        let sql = "PRAGMA integrity_check";
        let result: String = file.query_row(sql, [], |row| row.get(0)).unwrap();
        assert_eq!(result, "ok", "{}", path.display());
    }
}
