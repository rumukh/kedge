//! Type-checks and transpiles one file. A process of its own, because the type checker keeps its
//! memory until the end, and a crash or an endless loop in it must not touch the host.

use std::io::{self, stdin, stdout};
use std::time::Instant;

use spike_contain::inside::{Allocator, settle_in};
use spike_protocol::{Build, Built, read, write};

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn main() -> io::Result<()> {
    settle_in();
    let Some(Build { source }) = read(&mut stdin().lock())? else {
        return Ok(());
    };
    let micros = |start: Instant| u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);

    let start = Instant::now();
    let transpiled = spike_compiler::transpile(&source);
    let transpile_micros = micros(start);
    let start = Instant::now();
    // The type checker reports syntax errors as well, in the words authors know.
    let problems = spike_compiler::check(&source, false).problems;
    let check_micros = micros(start);

    let built = match transpiled {
        Ok(javascript) if problems.is_empty() => Built {
            javascript: Some(javascript),
            problems,
            transpile_micros,
            check_micros,
        },
        Ok(_) => Built {
            javascript: None,
            problems,
            transpile_micros,
            check_micros,
        },
        Err(syntax) => {
            let problems = if problems.is_empty() {
                syntax
            } else {
                problems
            };
            Built {
                javascript: None,
                problems,
                transpile_micros,
                check_micros,
            }
        }
    };
    write(&mut stdout().lock(), &built)
}
