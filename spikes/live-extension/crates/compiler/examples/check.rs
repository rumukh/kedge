//! `cargo run --release --example check -- <file.ts>...` shows problems and timings.

use std::time::Instant;

fn main() {
    for path in std::env::args().skip(1) {
        let source = std::fs::read_to_string(&path).expect("read the file");
        let start = Instant::now();
        let transpiled = spike_compiler::transpile(&source);
        let transpile = start.elapsed();
        let start = Instant::now();
        let checked = spike_compiler::check(&source, true);
        let check = start.elapsed();
        println!("{path}: transpile {transpile:.1?}, check and emit {check:.1?}");
        for problem in transpiled.as_ref().err().into_iter().flatten() {
            println!("  oxc  {problem}");
        }
        for problem in &checked.problems {
            println!("  tsrs {problem}");
        }
        if std::env::var_os("SHOW").is_some() {
            println!("--- oxc\n{}", transpiled.unwrap_or_default());
            println!("--- tsrs\n{}", checked.javascript.unwrap_or_default());
        }
    }
}
