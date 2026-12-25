//! Misbehaves on request, to test the limits. Gives up by itself long before it could hurt the
//! machine, in case the limits don't work.

use std::io::{BufRead, Write, stdin, stdout};
use std::time::{Duration, Instant};

const GIVE_UP_BYTES: usize = 2 << 30;
const GIVE_UP_AFTER: Duration = Duration::from_secs(10);

#[global_allocator]
static ALLOCATOR: spike_contain::inside::Allocator = spike_contain::inside::Allocator;

fn main() {
    spike_contain::inside::settle_in();
    say("ready");
    let mut line = String::new();
    stdin()
        .lock()
        .read_line(&mut line)
        .expect("wait for the order");
    let start = Instant::now();
    match line.trim() {
        "memory" => {
            let mut kept: Vec<Vec<u8>> = Vec::new();
            let mut total = 0;
            while total < GIVE_UP_BYTES && start.elapsed() < GIVE_UP_AFTER {
                kept.push(vec![1; 1 << 20]);
                total += 1 << 20;
                say(&total.to_string());
            }
            say("nothing stopped it");
        }
        "loop" => {
            while start.elapsed() < GIVE_UP_AFTER {
                std::hint::spin_loop();
            }
            say("looped to the end");
        }
        "spawn" => {
            spike_contain::inside::start_nothing_more();
            let program = std::env::current_exe().expect("know this program");
            let started = std::process::Command::new(program).spawn();
            say(if started.is_ok() {
                "started a process"
            } else {
                "refused"
            });
        }
        "panic" => panic!("asked to"),
        "overflow" => println!("{}", overflow()),
        // Nothing can speed this one up. The host has to cope.
        "abort" => std::process::abort(),
        "segfault" => segfault(),
        "c-abort" => c_abort(),
        // Plays a host that crashes while something it contained is still busy.
        "abandon" => {
            let program = std::env::current_exe().expect("know this program");
            let limits = spike_contain::Limits { memory: 64 << 20 };
            let mut orphan = spike_contain::Contained::spawn(&program, &[], limits)
                .expect("start something contained");
            let (mut stdin, _stdout) = orphan.pipes();
            writeln!(stdin, "loop").expect("keep it busy");
            say(&orphan.id().to_string());
            std::process::abort();
        }
        other => say(&format!("unknown order {other:?}")),
    }
}

fn say(text: &str) {
    println!("{text}");
    stdout().flush().expect("say something");
}
#[allow(unsafe_code)]
fn segfault() {
    // SAFETY: this isn't sound, on purpose. The process is meant to die here.
    unsafe { std::ptr::null_mut::<u8>().add(8).write_volatile(1) }
}

#[allow(unsafe_code)]
fn c_abort() {
    unsafe extern "C" {
        fn abort() -> !;
    }
    // SAFETY: it takes nothing and never returns. A failed assertion in QuickJS ends this way.
    unsafe { abort() }
}
#[expect(unconditional_recursion, reason = "the point is to run out of stack")]
fn overflow() -> u64 {
    std::hint::black_box(overflow()) + 1
}
