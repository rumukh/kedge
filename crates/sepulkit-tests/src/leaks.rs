//! A host that loses something all the time. For tests that have to notice that.

use std::{
    env,
    fs::{self, File},
    hint::black_box,
    mem,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// With this variable, the host loses a little of one of [`KINDS`] each time that an agent asks its
/// model.
pub const LEAK: &str = "SEPULKIT_TEST_LEAK";

/// With this number, it only happens every so many times. That's not for what gets a little more each
/// time: "rest", "speed" and "sessions".
pub const LEAK_EVERY: &str = "SEPULKIT_TEST_LEAK_EVERY";

pub const KINDS: &[&str] = &[
    "memory",
    "handles",
    "threads",
    "processes",
    "files",
    "rest",
    "speed",
    "sessions",
];

/// How much "memory" is each time. The memory of a process goes up and down by half a megabyte by
/// itself, so all of them together have to be a lot more than that.
pub const MEMORY: usize = 200_000;

pub struct Leak {
    kind: String,
    /// See `sepulkit-test-probe`.
    probe: PathBuf,
    every: u32,
    count: Arc<AtomicU32>,
}

impl Leak {
    /// `None` if the test doesn't want one.
    pub fn from_env(probe: &Path) -> Option<Self> {
        let kind = env::var(LEAK).ok().filter(|kind| !kind.is_empty())?;
        assert!(KINDS.contains(&&*kind), "there's no leak of {kind}");
        let every = env::var(LEAK_EVERY).map_or(1, |every| every.parse().expect("a number"));
        let count = Arc::<AtomicU32>::default();
        if kind == "rest" {
            let count = count.clone();
            thread::spawn(move || disturb(&count));
        }
        Some(Self {
            kind,
            probe: probe.to_owned(),
            every,
            count,
        })
    }

    pub fn lose(&self) {
        let count = self.count.fetch_add(1, Ordering::Relaxed) + 1;
        match &*self.kind {
            "speed" => thread::sleep(Duration::from_micros(10) * count),
            // See `disturb` and `ballast`.
            "rest" | "sessions" => {}
            _ if !count.is_multiple_of(self.every) => {}
            "memory" => mem::forget(black_box(vec![1_u8; MEMORY])),
            "handles" => mem::forget(File::open(&self.probe).expect("the program is there")),
            "threads" => {
                let thread = thread::Builder::new().stack_size(64 << 10);
                let forever = || {
                    loop {
                        thread::park();
                    }
                };
                thread.spawn(forever).expect("there's room for one more");
            }
            "processes" => {
                let mut process = Command::new(&self.probe);
                // It ends with this process, because nobody can write to it any more then.
                process.stdin(Stdio::piped()).stdout(Stdio::null());
                mem::forget(process.spawn().expect("there's room for one more"));
            }
            _ => {
                let file = env::temp_dir().join(format!("sepulkit-leak-{count}"));
                fs::write(file, [0; 1_000]).expect("there's room for one more");
            }
        }
    }

    /// For "sessions", this is in each reply, a byte more each time. So whatever a prompt adds to the
    /// file of a session gets larger and larger.
    pub fn ballast(&self) -> String {
        let length = match &*self.kind {
            "sessions" => self.count.load(Ordering::Relaxed),
            _ => 0,
        };
        "x".repeat(length as usize)
    }
}

/// Works a little longer each time.
fn disturb(count: &AtomicU32) {
    loop {
        thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        let long = Duration::from_micros(2) * count.load(Ordering::Relaxed);
        while start.elapsed() < long {
            black_box(());
        }
    }
}
