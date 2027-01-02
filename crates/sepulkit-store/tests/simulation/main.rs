//! Random runs of a session with everything around it going wrong: hosts that die before and after
//! each save, failed and slow replies, lost acknowledgements, prompts that are sent twice, clocks
//! that jump, breaks of hours, handovers in the middle of a step, commands that go on without their
//! calls, a device that gets lost, and a user who changes their mind about the folder.
//!
//! Each run follows from its number alone. To see what happens in one of them:
//!
//! ```sh
//! SEPULKIT_RUN=123 cargo test -p sepulkit-store --test simulation -- --nocapture
//! ```
//!
//! `SEPULKIT_RUNS` sets how many runs there are. 10,000 of them take a while on the real store:
//!
//! ```sh
//! SEPULKIT_RUNS=10000 cargo test --release -p sepulkit-store --test simulation
//! ```

mod checks;
mod disk;
mod fakes;
mod works;
mod world;

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use checks::Counts;
use disk::{Disk, Files, Memory, Sabotage};
use world::World;

/// The owner of the computer wants to use it, too.
const THREADS: usize = 6;

fn run<D: Disk>(seed: u64, disk: D, looks_inside: bool) -> Result<Counts, String> {
    let traces = number("SEPULKIT_RUN").is_some();
    let mut world = World::new(seed, disk);
    world.trace = traces.then(Vec::new);
    world.looks_inside = looks_inside;
    let result = catch_unwind(AssertUnwindSafe(|| world.run()));
    if traces {
        for line in world.trace.take().unwrap_or_default() {
            println!("{line}");
        }
    }
    match result {
        Ok(()) => Ok(world.checks.counts.clone()),
        Err(problem) => {
            let text = problem.downcast_ref::<String>().cloned();
            let text = text.or_else(|| problem.downcast_ref::<&str>().map(|it| (*it).to_owned()));
            Err(text.unwrap_or_default())
        }
    }
}

/// Runs them all and stops at the first problem.
fn run_many<D: Disk>(
    runs: u64,
    looks_inside: bool,
    disk: impl Fn() -> D + Sync,
) -> Result<Counts, (u64, String)> {
    let next = AtomicU64::new(1);
    let problem: Mutex<Option<(u64, String)>> = Mutex::new(None);
    let total = Mutex::new(Counts::default());
    thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if seed > runs || problem.lock().unwrap().is_some() {
                        return;
                    }
                    match run(seed, disk(), looks_inside) {
                        Ok(counts) => total.lock().unwrap().add(&counts),
                        Err(text) => {
                            problem.lock().unwrap().get_or_insert((seed, text));
                        }
                    }
                }
            });
        }
    });
    match problem.into_inner().unwrap() {
        Some(problem) => Err(problem),
        None => Ok(total.into_inner().unwrap()),
    }
}

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

fn check_many<D: Disk>(runs: u64, disk: impl Fn() -> D + Sync) -> Counts {
    if let Some(seed) = number("SEPULKIT_RUN") {
        return run(seed, disk(), true).unwrap_or_else(|problem| panic!("run {seed}: {problem}"));
    }
    let runs = number("SEPULKIT_RUNS").unwrap_or(runs);
    match run_many(runs, true, disk) {
        Ok(counts) => {
            println!("{runs} runs: {counts:#?}");
            counts
        }
        Err((seed, problem)) => panic!("run {seed}: {problem}"),
    }
}

#[test]
fn nothing_is_lost_and_nothing_runs_twice() {
    let counts = check_many(1_000, || Memory::new(Sabotage::None));
    // If one of these never happens, the runs prove less than they seem to.
    if number("SEPULKIT_RUN").is_none() {
        let Counts {
            crashes,
            handovers,
            prompts,
            executed,
            lost_calls,
            summaries,
            told,
            stretches,
            found_again,
            images_found_again,
            prompts_cut,
            prompts_missing,
            lighter,
            too_large,
            breaks,
            kept,
            came_back,
            kept_while_writing,
            kept_at_work,
            kept_while_waiting,
            changed,
            failed_requests,
            stopped,
            halted,
            failed_turns,
            repairs,
            steered,
            overtaken,
            unanswered,
            refused,
            refused_again,
            made_way,
            for_nothing,
            without_thought,
            in_a_row,
            thoughts_told,
            without_files,
            of_another,
            spent,
            spent_later,
            spent_beside,
            too_early,
            approvals,
            consulted,
            advised,
            reminded,
            taken_back,
            new_trust,
            background,
            let_go,
            moved,
            gone,
            silent,
            woken,
            apart,
            beside,
            late,
        } = counts;
        let least = [
            crashes,
            handovers,
            prompts,
            executed,
            lost_calls,
            summaries,
            told,
            stretches,
            found_again,
            images_found_again,
            prompts_cut,
            prompts_missing,
            lighter,
            breaks,
            kept,
            changed,
            failed_requests,
            stopped,
            halted,
            failed_turns,
            repairs,
            steered,
            overtaken,
            unanswered,
            refused,
            refused_again,
            made_way,
            for_nothing,
            without_thought,
            in_a_row,
            thoughts_told,
            spent,
            spent_later,
            too_early,
            approvals,
            consulted,
            advised,
            reminded,
            taken_back,
            new_trust,
            background,
            let_go,
            moved,
            gone,
            silent,
            woken,
            apart,
            beside,
            late,
        ];
        assert!(least.iter().all(|count| *count > 100), "{least:?}");
        // The first one comes at most once in each run, because the host remembers it. The others are rare, too.
        let rare = [
            too_large,
            without_files,
            of_another,
            spent_beside,
            came_back,
            kept_while_writing,
            kept_at_work,
            kept_while_waiting,
        ];
        assert!(rare.iter().all(|count| *count > 10), "{rare:?}");
    }
}

#[test]
fn the_same_holds_for_the_real_store() {
    check_many(30, Files::new);
}

/// Hosts that are broken on purpose, to test the checks.
#[test]
fn the_checks_notice_broken_hosts() {
    if number("SEPULKIT_RUN").is_some() {
        return;
    }
    for sabotage in [
        Sabotage::ForgetsPrompts,
        Sabotage::AcceptsTwice,
        Sabotage::RunsAgain,
        Sabotage::LosesResults,
        Sabotage::RewritesHistory,
        Sabotage::ActsFirst,
        Sabotage::TrustsForever,
        Sabotage::KeepsOldRules,
        Sabotage::ForgetsEnds,
        Sabotage::SeesGhosts,
        Sabotage::ForgetsThoughts,
        Sabotage::WritesOn,
    ] {
        let result = run_many(500, false, || Memory::new(sabotage));
        let (seed, problem) = result.expect_err("nobody noticed");
        println!("{sabotage:?}: noticed in run {seed}: {problem}");
    }
}
