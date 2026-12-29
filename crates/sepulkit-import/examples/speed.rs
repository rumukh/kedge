//! Imports the sessions of a Copilot folder, and measures how long everything takes.
//!
//! ```sh
//! cargo run --release -p sepulkit-import --example speed -- <Copilot's folder> <folder for the copies>
//! ```
//!
//! It only prints numbers, never anything of what's in the sessions. The copies stay where they
//! are, and if there are some already, they get what's new. With a number as a third argument, only
//! every session with that number is imported. With a zero, none is, but those that are there
//! already are opened.

use std::{
    collections::BTreeMap,
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use sepulkit_core::id::SessionId;
use sepulkit_import::{Found, FoundState, Importer, News, Source, Totals, What};
use sepulkit_store::{Origin, Store};

/// How many turns a client shows at first.
const HEADS: usize = 20;
#[derive(Default)]
struct Times(Vec<(&'static str, Duration, u64)>);

impl Times {
    /// `size` is the size of the log.
    fn measure<T>(&mut self, name: &'static str, size: u64, work: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = work();
        self.0.push((name, start.elapsed(), size));
        result
    }

    fn print(&self) {
        let mut names: Vec<&str> = Vec::new();
        for (name, ..) in &self.0 {
            if !names.contains(name) {
                names.push(name);
            }
        }
        for name in names {
            let all = self.0.iter().filter(|(it, ..)| *it == name);
            let largest = all.clone().max_by_key(|(_, _, size)| *size);
            let largest = largest.map_or(Duration::ZERO, |(_, time, _)| *time);
            let mut all: Vec<Duration> = all.map(|(_, time, _)| *time).collect();
            all.sort();
            let at = |percent: usize| all[(all.len() - 1) * percent / 100];
            println!(
                "  {name:<34} {:>4}x  median {:>9.2?}  95% {:>9.2?}  longest {:>9.2?}  \
                 largest session {largest:>9.2?}",
                all.len(),
                at(50),
                at(95),
                at(100)
            );
        }
    }
}

fn sum(all: &mut Totals, more: &Totals) {
    all.events += more.events;
    all.turns += more.turns;
    all.replies += more.replies;
    all.calls += more.calls;
    all.notes += more.notes;
    all.summaries += more.summaries;
    all.images += more.images;
    all.agents += more.agents;
    all.unreadable += more.unreadable;
    all.surprises += more.surprises;
    all.empty_replies += more.empty_replies;
    all.calls_without_result += more.calls_without_result;
    all.late_results += more.late_results;
    all.images_missing += more.images_missing;
    for (kind, count) in &more.left_out {
        *all.left_out.entry(kind.clone()).or_default() += count;
    }
}

/// What a client does when the user opens a session.
fn open(store: &Store, session: SessionId) -> usize {
    let reader = store.read(session).unwrap();
    let heads = reader.heads(None, HEADS).unwrap();
    let newest = heads.last().expect("every session has a turn").id;
    let turn = reader.turn(newest).unwrap().unwrap();
    turn.items.len()
}

/// Imports everything in the background, as a host does it.
fn import_all(importer: &Importer, times: &mut Times) {
    let (sender, news) = mpsc::channel();
    let start = Instant::now();
    let send = move |news| sender.send((Instant::now(), news)).unwrap();
    let background = importer.start(true, send);
    let mut sizes = BTreeMap::new();
    let mut totals = Totals::default();
    let mut results: BTreeMap<String, usize> = BTreeMap::new();
    let mut bytes = 0;
    let mut last = start;
    for (at, news) in &news {
        let (session, result) = match news {
            News::Found { list, .. } => {
                sizes.extend(list.sessions.iter().map(|found| (found.id, found.size)));
                last = at;
                continue;
            }
            News::Progress { .. } | News::LongContext(_) => continue,
            News::Imported {
                session,
                imported: it,
            } => {
                sum(&mut totals, &it.totals);
                bytes += sizes[&session];
                (session, format!("{:?}", it.what))
            }
            News::Failed { session, problem } => (session.expect("the list was there"), problem),
            News::Skipped(session) => (session, "skipped".into()),
            News::Finished { .. } => break,
        };
        times
            .0
            .push(("import it in the background", at - last, sizes[&session]));
        last = at;
        *results.entry(result).or_default() += 1;
    }
    let time = start.elapsed();
    let speed = bytes as f64 / 1e6 / time.as_secs_f64();
    println!("Imported in {time:.1?}, {speed:.0} MB per second: {results:#?}\n{totals:#?}");
    drop(background);
}

fn size_of(folder: &Path) -> u64 {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let sizes = entries.map(|entry| match entry.metadata() {
        Ok(it) if it.is_dir() => size_of(&entry.path()),
        Ok(it) => it.len(),
        Err(_) => 0,
    });
    sizes.sum()
}

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    let home = PathBuf::from(arguments.next().expect("where is Copilot's folder?"));
    let folder = PathBuf::from(arguments.next().expect("where should the copies go?"));
    let every = arguments.next().map_or(1, |it| {
        let number = it.to_str().and_then(|it| it.parse().ok());
        number.expect("the third argument is a number")
    });

    let mut times = Times::default();
    let store = Store::open(&folder, Duration::from_secs(1)).unwrap();
    let importer = Importer::with_home(store.clone(), &folder.join("import"), &home).unwrap();
    let list = times.measure("list them", 0, || importer.list().unwrap());
    for _ in 0..4 {
        times.measure("list them", 0, || importer.list().unwrap());
    }
    let count = |is_it: fn(&&Found) -> bool| list.sessions.iter().filter(is_it).count();
    let bytes: u64 = list.sessions.iter().map(|found| found.size).sum();
    println!(
        "{} sessions with {} MB, {} archived, {} without a title, {} new, {} outdated. \
         Problems: {:?}",
        list.sessions.len(),
        bytes / 1_000_000,
        count(|found| found.is_archived),
        count(|found| found.title.is_empty()),
        count(|found| found.state == FoundState::New),
        count(|found| found.state == FoundState::Outdated),
        list.problems,
    );

    let is_chosen = |number: usize| number.checked_rem(every) == Some(0);
    let (mut turns, mut problems) = ([0; 4], 0);
    let mut recents = BTreeMap::new();
    for (number, found) in list.sessions.iter().enumerate() {
        importer.leave_out(found.id, !is_chosen(number)).unwrap();
        let recent = || importer.recent(found.id);
        match times.measure("show the recent part", found.size, recent) {
            Ok(recent) => {
                turns[recent.turns.len().min(3)] += 1;
                recents.insert(found.id, recent.turns);
            }
            Err(_) => problems += 1,
        }
    }
    println!("Recent parts with 0, 1, 2 and 3 turns: {turns:?}, and {problems} didn't work.");
    import_all(&importer, &mut times);

    for (number, found) in list.sessions.iter().enumerate() {
        if is_chosen(number) {
            let again = times.measure("import again without news", found.size, || {
                importer.import(found.id, |_| ControlFlow::Continue(()))
            });
            if again.is_ok_and(|again| again.what != What::Unchanged) {
                println!("One of them had changed.");
            }
        }
    }
    drop(importer);
    drop(store);

    let store = times.measure("open the store", 0, || {
        Store::open(&folder, Duration::from_secs(1)).unwrap()
    });
    let listed = times.measure("list what's in the store", 0, || store.list().unwrap());
    let sizes: BTreeMap<SessionId, u64> = list.sessions.iter().map(|it| (it.id, it.size)).collect();
    let imported: Vec<(SessionId, u64)> = listed
        .iter()
        .filter(|listed| Source::of(&listed.info).is_some())
        .map(|listed| {
            (
                listed.info.id,
                sizes.get(&listed.info.id).copied().unwrap_or(0),
            )
        })
        .collect();
    // The first time, the files may not be in the cache of the system.
    for name in ["open an imported session", "open it again"] {
        for (session, size) in &imported {
            times.measure(name, *size, || open(&store, *session));
        }
    }
    let (mut branches, mut items) = ([0; 2], 0);
    let mut same = [0; 3];
    for (session, size) in &imported {
        let reader = store.read(*session).unwrap();
        let recent = recents.remove(session).unwrap_or_default();
        let ids: Vec<_> = recent.iter().map(|turn| turn.head.id).collect();
        let heads = reader.heads(None, ids.len()).unwrap();
        let has_same_ids = heads.iter().map(|head| head.id).eq(ids);
        let now = heads.iter().filter_map(|it| reader.turn(it.id).unwrap());
        let is_same = now.eq(recent);
        same[usize::from(is_same) + usize::from(has_same_ids)] += 1;
        let known = times.measure("list its branches", *size, || reader.branches().unwrap());
        for branch in known {
            branches[usize::from(matches!(branch.origin, Origin::Left { .. }))] += 1;
            times.measure("open a branch", *size, || {
                let reader = store.branch(*session, branch.id).unwrap();
                assert!(!reader.heads(None, HEADS).unwrap().is_empty());
            });
        }
        // Everything has to be readable.
        for head in reader.heads(None, usize::MAX).unwrap() {
            items += reader.turn(head.id).unwrap().unwrap().items.len();
        }
    }
    println!(
        "The turns have {items} items. There are {} sub-agents and {} parts that were left.",
        branches[0], branches[1]
    );
    println!(
        "{} recent parts were just the same as what's imported, {} had the same IDs, and {} others.",
        same[2], same[1], same[0]
    );
    println!("The copies have {} MB.", size_of(&folder) / 1_000_000);
    times.print();
}
