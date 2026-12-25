//! How long a process takes from starting it to its first reply, one after another.
//!   first_start <program> <times>

use std::time::{Duration, Instant};

use spike_host::{Patience, Process};
use spike_protocol::{Build, Built, Reply, Request};

fn main() {
    let mut arguments = std::env::args().skip(1);
    let program: std::path::PathBuf = arguments.next().expect("a program").into();
    let times: usize = arguments
        .next()
        .expect("how often")
        .parse()
        .expect("a number");
    let is_builder = program.file_stem().is_some_and(|name| name == "builder");
    let patience = Patience {
        busy: Duration::from_secs(60),
        total: Duration::from_secs(120),
    };
    for _ in 0..times {
        let start = Instant::now();
        let (created, answered, cpu) = if is_builder {
            let mut process = Process::<Built>::start(&program, 1 << 30, |_| ()).expect("start it");
            let created = start.elapsed();
            process
                .call(
                    &Build {
                        source: "export {};".into(),
                    },
                    patience,
                )
                .expect("a reply");
            (created, start.elapsed(), process.usage().cpu)
        } else {
            let mut process =
                Process::<Reply>::start(&program, 160 << 20, |_| ()).expect("start it");
            let created = start.elapsed();
            process.call(&Request::Memory, patience).expect("a reply");
            (created, start.elapsed(), process.usage().cpu)
        };
        println!(
            "created after {created:>9.1?}, first reply after {answered:>9.1?}, cpu {cpu:.1?}"
        );
    }
}
