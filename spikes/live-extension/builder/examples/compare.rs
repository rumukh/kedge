//! Damages good extensions at random and compares this type checker with the official one.
//!
//!   cargo run --release --manifest-path builder/Cargo.toml --example compare -- <tsc.exe> [files] [seed]
//!
//! The official compiler checks everything in one go, so this can compare thousands of files. Files
//! it can't parse are compared separately: one of them would hide the type errors of all others.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Line, column and error number of each.
type Problems = BTreeSet<(usize, usize, i32)>;
/// By file number.
type Findings = BTreeMap<usize, Problems>;

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

/// Words, numbers, strings, and every other character by itself. Together they are the source.
fn tokens(source: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut rest = source;
    while let Some(first) = rest.chars().next() {
        let length = match first {
            '"' | '\'' => rest[1..].find(first).map_or(rest.len(), |end| end + 2),
            _ if first.is_alphanumeric() || first == '_' => rest
                .find(|next: char| !next.is_alphanumeric() && next != '_')
                .unwrap_or(rest.len()),
            _ if first.is_whitespace() => rest
                .find(|next: char| !next.is_whitespace())
                .unwrap_or(rest.len()),
            _ => first.len_utf8(),
        };
        tokens.push(&rest[..length]);
        rest = &rest[length..];
    }
    tokens
}

const KEYWORDS: &str = " abstract as async await break case class const continue default do else \
enum export extends finally for from function get if implements import in infer instanceof \
interface keyof let namespace new of override private protected public readonly return satisfies \
set static super switch throw try type typeof using var while yield ";

/// Mostly swaps one name or value for another. That keeps the syntax and breaks the types.
fn damage(source: &str, random: &mut Random) -> String {
    let original = tokens(source);
    let is_name = |token: &str| {
        token.starts_with(|c: char| c.is_alphanumeric() || c == '"' || c == '_')
            && !KEYWORDS.contains(&format!(" {token} "))
    };
    let names: Vec<usize> = (0..original.len())
        .filter(|&at| is_name(original[at]))
        .collect();
    let mut tokens = original.clone();
    for _ in 0..=random.below(2) {
        let at = names[random.below(names.len())];
        tokens[at] = match random.below(10) {
            0 => "",
            1 | 2 => {
                let values = [
                    "null",
                    "undefined",
                    "0",
                    "\"text\"",
                    "[]",
                    "any",
                    "string",
                    "Date",
                ];
                values[random.below(values.len())]
            }
            _ => original[names[random.below(names.len())]],
        };
    }
    tokens.concat()
}
/// With `parse_only`, it reports what it can't parse and nothing else.
fn official(
    compiler: &Path,
    api: &Path,
    folder: &Path,
    numbers: &[usize],
    parse_only: bool,
) -> Findings {
    let list: String = numbers
        .iter()
        .map(|number| format!("{}\n", folder.join(format!("{number}.ts")).display()))
        .collect();
    let arguments = folder.join("arguments.txt");
    std::fs::write(&arguments, format!("{}\n{list}", api.display())).expect("write the arguments");
    let output = Command::new(compiler)
        .args(
            "--noEmit --strict --target esnext --module esnext --moduleResolution bundler \
             --lib es2026,esnext.disposable --isolatedModules --skipLibCheck --pretty false \
             --ignoreConfig --types"
                .split_whitespace(),
        )
        .arg("")
        .args(parse_only.then_some("--noCheck"))
        .arg(format!("@{}", arguments.display()))
        .output()
        .expect("run the official compiler");
    let text = String::from_utf8_lossy(&output.stdout);
    let mut findings = Findings::new();
    for line in text.lines() {
        let Some((place, rest)) = line.split_once("): error TS") else {
            continue;
        };
        let (file, position) = place.rsplit_once('(').expect("a position");
        let number = Path::new(file).file_stem().expect("a name");
        let (row, column) = position.split_once(',').expect("line and column");
        let code = rest.split(':').next().expect("an error number");
        findings
            .entry(number.to_string_lossy().parse().expect("a number"))
            .or_default()
            .insert((
                row.parse().expect("a line"),
                column.parse().expect("a column"),
                code.parse().expect("an error number"),
            ));
    }
    findings
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let compiler = PathBuf::from(arguments.next().expect("the official compiler"));
    let count: usize = arguments
        .next()
        .map_or(1000, |text| text.parse().expect("a number"));
    let seed: u64 = arguments
        .next()
        .map_or(1, |text| text.parse().expect("a number"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let sources: Vec<String> = ["todo", "backlog", "modern"]
        .iter()
        .map(|name| root.join(format!("extensions/good/{name}.ts")))
        .map(|path| std::fs::read_to_string(path).expect("read a good extension"))
        .collect();
    let folder = std::env::temp_dir().join(format!("sepulkit-compare-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("make a folder");
    let api = root.join("api/sepulkit.d.ts");

    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let files: Vec<String> = (0..count)
        .map(|number| damage(&sources[number % sources.len()], &mut random))
        .collect();
    for (number, source) in files.iter().enumerate() {
        std::fs::write(folder.join(format!("{number}.ts")), source).expect("write a file");
    }

    let all: Vec<usize> = (0..count).collect();
    let mut expected = official(&compiler, &api, &folder, &all, true);
    let broken = expected.len();
    let rest: Vec<usize> = all
        .into_iter()
        .filter(|number| !expected.contains_key(number))
        .collect();
    expected.extend(official(&compiler, &api, &folder, &rest, false));
    let (next, slowest) = (AtomicUsize::new(0), Mutex::new((Duration::ZERO, 0)));
    let found: Mutex<BTreeMap<usize, Option<Problems>>> = Mutex::default();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let number = next.fetch_add(1, Ordering::Relaxed);
                    let Some(source) = files.get(number) else {
                        break;
                    };
                    let start = Instant::now();
                    let result = std::panic::catch_unwind(|| spike_builder::check(source, false));
                    let took = start.elapsed();
                    let mut slowest = slowest.lock().expect("no panics in here");
                    *slowest = (*slowest).max((took, number));
                    drop(slowest);
                    let problems = result.ok().map(|checked| {
                        let problems = checked.problems.into_iter();
                        problems
                            .map(|problem| (problem.line, problem.column, problem.code))
                            .collect()
                    });
                    found
                        .lock()
                        .expect("no panics in here")
                        .insert(number, problems);
                }
            });
        }
    });

    let (mut same, mut verdicts, mut crashes, mut wrong) = (0, 0, 0, 0);
    let (mut rejected, nothing) = (0, BTreeSet::new());
    for (number, found) in found.into_inner().expect("no panics in here") {
        let expected = expected.get(&number).unwrap_or(&nothing);
        rejected += usize::from(!expected.is_empty());
        match found {
            None => {
                crashes += 1;
                println!("{number}.ts: the type checker crashed");
            }
            Some(found) if &found == expected => same += 1,
            // The same yes or no, only with other details.
            Some(found) if found.is_empty() == expected.is_empty() => {
                verdicts += 1;
                println!("{number}.ts: official {expected:?}, here {found:?}");
            }
            Some(found) => {
                wrong += 1;
                println!("{number}.ts: WRONG VERDICT, official {expected:?}, here {found:?}");
            }
        }
    }
    let (slowest, slowest_file) = slowest.into_inner().expect("no panics in here");
    println!(
        "{count} files, seed {seed}: the official compiler rejects {rejected}, {broken} of them for \
         their syntax\n{same} exactly the same, {verdicts} the same verdict with other details, \
         {wrong} another verdict, {crashes} crashes\nslowest check {slowest:.0?} ({slowest_file}.ts)"
    );
    if wrong + crashes + verdicts == 0 {
        std::fs::remove_dir_all(&folder).expect("tidy up");
    } else {
        println!("the files are in {}", folder.display());
    }
}
