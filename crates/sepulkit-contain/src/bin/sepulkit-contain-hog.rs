//! Misbehaves on request, to test the limits. It gives up by itself long before it could hurt the
//! computer, in case the limits don't work.

use std::{
    hint::{black_box, spin_loop},
    io::{BufRead, Write, stdin, stdout},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use sepulkit_contain::{Contained, Limits, be_silent_if_ending, inside};

const GIVE_UP_BYTES: usize = 2 << 30;
const GIVE_UP_AFTER: Duration = Duration::from_secs(10);

#[global_allocator]
static ALLOCATOR: inside::Allocator = inside::Allocator;

fn main() {
    inside::settle_in();
    say("ready");
    let mut line = String::new();
    let _ = stdin().lock().read_line(&mut line);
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
                spin_loop();
            }
            say("looped to the end");
        }
        "spawn" => {
            inside::start_nothing_more();
            let program = std::env::current_exe().expect("it knows itself");
            let started = Command::new(program).spawn();
            say(match started {
                Ok(_) => "started a process",
                Err(_) => "refused",
            });
        }
        "threads" => {
            for _ in 0..8 {
                thread::spawn(move || {
                    while start.elapsed() < GIVE_UP_AFTER {
                        if let Err(error) = thread::Builder::new().spawn(|| {}) {
                            be_silent_if_ending();
                            say(&error.to_string());
                        }
                    }
                });
            }
            say("busy");
            thread::sleep(GIVE_UP_AFTER);
        }
        "panic" => panic!("asked to"),
        "overflow" => println!("{}", overflow()),
        "segfault" => segfault(),
        "abort" => c_abort(),
        // Plays a host that crashes while something that it contained is still busy.
        "abandon" => {
            let program = std::env::current_exe().expect("it knows itself");
            let limits = Limits { memory: 64 << 20 };
            let mut orphan = Contained::spawn(&program, limits).expect("it starts");
            let (mut stdin, _stdout) = orphan.pipes().expect("they're new");
            writeln!(stdin, "loop").expect("it listens");
            say(&orphan.id().to_string());
            inside_exit();
        }
        other => say(&format!("unknown order {other:?}")),
    }
}

fn say(text: &str) {
    println!("{text}");
    let _ = stdout().flush();
}

/// A crash that nobody can prepare for, so nothing is dropped.
fn inside_exit() -> ! {
    std::process::exit(9)
}

#[allow(unsafe_code)]
fn segfault() {
    // SAFETY: This isn't sound, on purpose. The process is meant to die here.
    unsafe { std::ptr::null_mut::<u8>().add(8).write_volatile(1) }
}

#[allow(unsafe_code)]
fn c_abort() {
    unsafe extern "C" {
        fn abort() -> !;
    }
    // SAFETY: It takes nothing and never returns. A failed assertion in QuickJS ends this way.
    unsafe { abort() }
}

#[expect(unconditional_recursion, reason = "the point is to run out of stack")]
fn overflow() -> u64 {
    black_box(overflow()) + 1
}
