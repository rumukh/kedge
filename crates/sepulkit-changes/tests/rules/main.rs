//! The rules against stories and against random worlds. Most of them need neither Git nor a disk.

mod fake;
mod stories;
mod world;
mod worlds;

use std::env;

use fake::Fake;
use worlds::{Random, Tally};

fn number(name: &str) -> Option<u64> {
    let number = env::var(name).ok()?;
    Some(number.parse().unwrap())
}

#[test]
fn each_story_has_the_right_line() {
    let count = stories::tell(&Fake::new);
    assert!(count >= 61, "{count}");
}

/// `SEPULKIT_RUNS` can be the number of worlds, and `SEPULKIT_SEED` a single one.
#[test]
fn what_is_claimed_has_happened() {
    let seeds = match number("SEPULKIT_SEED") {
        Some(seed) => seed..=seed,
        None => 1..=number("SEPULKIT_RUNS").unwrap_or(2_000),
    };
    let (mut tally, mut all) = (Tally::new(), Vec::<String>::new());
    for seed in seeds {
        let wrong = Random::new(seed, Fake::new(false)).play(&mut tally);
        all.extend(wrong.into_iter().map(|wrong| format!("{seed}: {wrong}")));
    }
    println!("{tally:#?}");
    let shown = &all[..all.len().min(5)];
    let (wrong, shown) = (all.len(), shown.join("\n"));
    assert!(all.is_empty(), "{wrong} are wrong\n{shown}");
    let sum = |start: &str| -> usize {
        let all = tally.iter().filter(|(what, _)| what.starts_with(start));
        all.map(|(_, count)| count).sum()
    };
    // These are known, and they have to stay rare. Here, somebody meddles at every eighth step.
    let (pieces, checks) = (sum("pieces"), tally["checks"]);
    for (what, most) in [
        ("pieces: two at the same file", pieces / 40),
        ("pieces: somebody has taken back", pieces / 50_000 + 1),
        ("checks: one is missing", checks / 200 + 1),
        ("checks: nothing since, and", checks / 3_000 + 1),
    ] {
        let count = sum(what);
        assert!(count <= most, "{what}: {count}, and not {most}");
    }
}
