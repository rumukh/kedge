//! The rules against stories and against random worlds. Most of them need neither Git nor a disk.

mod around;
mod back;
mod fake;
mod real;
mod stories;
mod undone;
mod world;
mod worlds;

use std::{
    env,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use fake::Fake;
use real::Real;
use world::World;
use worlds::{Random, Tally};

/// In a third of all worlds, a copy has a time of its own.
fn fake(seed: u64) -> Fake {
    let world = Fake::new(false);
    match seed.is_multiple_of(3) {
        true => world.with_own_times(),
        false => world,
    }
}

fn number(name: &str) -> Option<u64> {
    let number = env::var(name).ok()?;
    Some(number.parse().unwrap())
}

#[test]
fn each_story_has_the_right_line() {
    let count = stories::tell(&Fake::new, false);
    assert!(count >= 61, "{count}");
    stories::tell(&|on_windows| Fake::new(on_windows).with_own_times(), false);
}

#[test]
fn a_restart_makes_no_difference() {
    stories::tell(&Fake::new, true);
}

#[test]
fn nobody_trusts_a_clock_that_was_set_back() {
    stories::tell_of_the_clock(false);
    stories::tell_of_the_clock(true);
}

/// The same with the real Git and on a real disk, so this takes a while.
#[test]
fn it_has_the_same_line_with_the_real_git() {
    stories::tell(&Real::new, false);
}

/// `SEPULKIT_RUNS` can be the number of worlds, and `SEPULKIT_SEED` a single one.
#[test]
fn what_is_claimed_has_happened() {
    let runs = number("SEPULKIT_RUNS").unwrap_or(2_000);
    let tally = play(runs, 1, false, &fake);
    let sum = |start: &str| -> usize {
        let all = tally.iter().filter(|(what, _)| what.starts_with(start));
        all.map(|(_, count)| count).sum()
    };
    // These are known, and they have to stay rare. Here, somebody meddles at every eighth step.
    let (pieces, checks) = (sum("pieces"), sum("checks"));
    for (what, most) in [
        ("pieces: two at the same file", pieces / 40),
        ("pieces: a command, but", pieces / 150),
        ("pieces: somebody has taken back", pieces / 5_000 + 1),
        ("pieces: a copy looks older", pieces / 20_000 + 1),
        ("checks: one is missing", checks / 400 + 1),
        ("checks: nothing since, and", checks / 6_000 + 1),
        // Whoever says that they don't know it is never wrong, but it also says nothing.
        ("checks: not known", 0),
        ("pieces: unknown", pieces / 300),
        // The same goes for what nobody can take back.
        ("undo: stops: nobody", sum("undo: done") / 50),
        ("undo: stops: touched", sum("undo: done") / 3),
    ] {
        let count = sum(what);
        assert!(count <= most, "{what}: {count}, and not {most}");
    }
    assert!(sum("undo: done, and nobody else was there") > runs as usize / 5);
    assert!(sum("put back: done") > runs as usize / 5);
}

/// Sepulkit ends now and then, and not always in an orderly way. Sometimes, the last things that it has written down are
/// lost. So it knows less after that, but what it says is still true.
#[test]
fn what_is_claimed_after_a_crash_has_happened() {
    let runs = number("SEPULKIT_RUNS").unwrap_or(400);
    play(runs, 2, true, &fake);
}

/// A few of them with the real Git and on a real disk. `SEPULKIT_REAL_RUNS` can be another number.
#[test]
fn what_is_claimed_has_happened_with_the_real_git() {
    let runs = number("SEPULKIT_REAL_RUNS").unwrap_or(8);
    play(runs, 4, false, &|_| Real::new(false));
}

/// Plays so many worlds side by side. Returns how often something has come out in some way.
fn play<W: World>(
    runs: u64,
    threads: usize,
    crashes: bool,
    new: &(dyn Fn(u64) -> W + Sync),
) -> Tally {
    let seed = number("SEPULKIT_SEED");
    let (next, last) = match seed {
        Some(seed) => (AtomicU64::new(seed), seed),
        None => (AtomicU64::new(1), runs),
    };
    let all = Mutex::new((Tally::new(), Vec::<String>::new()));
    let work = || {
        loop {
            let seed = next.fetch_add(1, Ordering::Relaxed);
            if seed > last {
                return;
            }
            let mut tally = Tally::new();
            let wrong = Random::new(seed, new(seed), crashes).play(&mut tally);
            let mut all = all.lock().unwrap();
            for (what, count) in tally {
                *all.0.entry(what).or_default() += count;
            }
            all.1
                .extend(wrong.into_iter().map(|wrong| format!("{seed}: {wrong}")));
        }
    };
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(work);
        }
    });
    let (tally, wrong) = all.into_inner().unwrap();
    println!("{tally:#?}");
    let shown = wrong[..wrong.len().min(5)].join("\n");
    assert!(wrong.is_empty(), "{} are wrong\n{shown}", wrong.len());
    tally
}
