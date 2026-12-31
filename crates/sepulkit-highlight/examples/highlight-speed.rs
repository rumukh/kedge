//! How long highlighting takes for files:
//! `cargo run --release -p sepulkit-highlight --example highlight-speed -- src/main.rs script.ps1`

use std::{env, error::Error, fs, time::Instant};

use sepulkit_highlight::{Language, State};

fn main() -> Result<(), Box<dyn Error>> {
    for path in env::args().skip(1) {
        let Some(language) = Language::of_file(&path) else {
            println!("{path}: unknown language");
            continue;
        };
        let text = fs::read_to_string(&path)?;
        let (mut spans, mut count, mut slowest) = (Vec::new(), 0, 0.0_f64);
        let mut state = State::default();
        let start = Instant::now();
        for line in text.lines() {
            let start = Instant::now();
            spans.clear();
            state = language.line(line, state, &mut spans);
            count += spans.len();
            slowest = slowest.max(start.elapsed().as_secs_f64() * 1e6);
        }
        let all = start.elapsed().as_secs_f64() * 1e6;
        let lines = text.lines().count();
        println!(
            "{path}: {lines} lines, {} KB, {count} spans in {:.2} ms, {:.2} µs per line, slowest {slowest:.0} µs",
            text.len() / 1000,
            all / 1e3,
            all / lines.max(1) as f64,
        );
    }
    Ok(())
}
