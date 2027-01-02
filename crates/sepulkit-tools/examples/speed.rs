//! Measures what the tools cost. Run it with `cargo run --release -p sepulkit-tools --example speed`.
//! It works in the usual folder for temporary files, or in one that you name. After that, `files` or
//! `shell` only measures that part.

use std::{
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use bytes::Bytes;
use sepulkit_core::{
    blob::{BlobId, Blobs},
    id::{ExecutionId, RequestId, SessionId},
    tool::{ToolContext, Workplace},
};
use sepulkit_tools::Tools;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct NoBlobs;

impl Blobs for NoBlobs {
    fn read(&self, _: &BlobId) -> std::io::Result<Bytes> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    fn write(&self, _: &[u8]) -> std::io::Result<BlobId> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

struct Lab {
    tools: Tools,
    folder: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    let folder = env::args().nth(1).map_or_else(env::temp_dir, PathBuf::from);
    let folder = tempfile::tempdir_in(folder)?;
    let part = env::args().nth(2);
    if part.as_deref() != Some("shell") {
        files(folder.path()).await?;
    }
    if part.as_deref() != Some("files") {
        shell(folder.path()).await?;
    }
    Ok(())
}

async fn files(folder: &Path) -> Result<()> {
    let lab = Lab::new(folder)?;
    for (name, lines) in [("50 KB", 1_000), ("10 MB", 200_000), ("100 MB", 2_000_000)] {
        // Each line has 50 characters, and all of them are different.
        let text: String = (0..lines)
            .map(|line| format!("line {line:<44}\n"))
            .collect();
        fs::write(folder.join("file"), text)?;
        let middle = lines / 2;
        let read = json!({ "path": "file" });
        lab.report(&format!("read, start of {name}"), "read", |_| read.clone())
            .await?;
        let read = json!({ "path": "file", "offset": middle });
        lab.report(&format!("read, middle of {name}"), "read", |_| read.clone())
            .await?;
        // There and back again.
        let old = format!("line {middle} ");
        let new = format!("Line {middle} ");
        lab.report(&format!("edit, a line of {name}"), "edit", |round| {
            let (old, new) = if round % 2 == 0 {
                (&old, &new)
            } else {
                (&new, &old)
            };
            json!({ "path": "file", "old_text": old, "new_text": new })
        })
        .await?;
    }
    // Before the first one is replaced, all of them have to be on the disk.
    for file in 0..10 {
        fs::write(folder.join(file.to_string()), "a name\n".repeat(100))?;
    }
    lab.report("edit, a name in 10 files", "edit", |round| {
        let (old, new) = if round % 2 == 0 {
            ("name", "word")
        } else {
            ("word", "name")
        };
        let change = |file: i32| json!({ "path": file.to_string(), "old_text": old, "new_text": new, "all": true });
        json!({ "changes": (0..10).map(change).collect::<Vec<_>>() })
    })
    .await?;
    lab.report(
        "write, 10 KB",
        "write",
        |round| json!({ "path": "small", "content": format!("{round}\n").repeat(5_000) }),
    )
    .await
}

async fn shell(folder: &Path) -> Result<()> {
    let empty = json!({ "command": "" });
    let mut times = Vec::new();
    for _ in 0..10 {
        times.push(Lab::new(folder)?.time("shell", &empty).await?);
    }
    print("shell, empty, nothing prepared", times);

    let lab = Lab::new(folder)?;
    lab.tools.warm_up();
    for (name, command) in [
        ("shell, empty", ""),
        ("shell, git --version", "git --version"),
        ("shell, list a folder", "ls"),
    ] {
        lab.report(name, "shell", |_| {
            // About as long as a model takes to answer.
            thread::sleep(Duration::from_secs(3));
            json!({ "command": command })
        })
        .await?;
    }

    let mut times = Vec::new();
    for _ in 0..5 {
        thread::sleep(Duration::from_secs(3));
        let begun = Instant::now();
        for _ in 0..4 {
            lab.time("shell", &empty).await?;
        }
        times.push(begun.elapsed());
    }
    print("shell, four empty ones in a row", times);

    let command = if cfg!(windows) {
        "1..3000 | ForEach-Object { \"line $_\" }"
    } else {
        "for i in $(seq 3000); do echo \"line $i\"; done"
    };
    lab.report("shell, 3,000 lines", "shell", |_| {
        thread::sleep(Duration::from_secs(3));
        json!({ "command": command })
    })
    .await
}

impl Lab {
    fn new(folder: &Path) -> Result<Self> {
        let tools = Tools::new(Vec::new())?;
        tools.finish_changes(folder.join("changes"));
        Ok(Self {
            tools,
            folder: folder.into(),
        })
    }

    async fn report(
        &self,
        name: &str,
        tool: &str,
        arguments: impl Fn(usize) -> Value,
    ) -> Result<()> {
        let mut times = Vec::new();
        for round in 0..20 {
            let arguments = arguments(round);
            times.push(self.time(tool, &arguments).await?);
        }
        print(name, times);
        Ok(())
    }

    /// How long a call takes, together with the check before it.
    async fn time(&self, tool: &str, arguments: &Value) -> Result<Duration> {
        let mut tools = self.tools.all().iter();
        let tool = tools
            .find(|candidate| candidate.spec().name == tool)
            .ok_or("no such tool")?;
        let context = ToolContext {
            execution: ExecutionId::new(),
            approved: None,
            place: Workplace {
                session: SessionId::new(),
                request: RequestId::new(),
                folder: self.folder.clone(),
                scratch: self.folder.join("scratch"),
                trusted: true,
                allows_all: false,
                locks: false,
                is_from_trusted: false,
                internet: false,
                time_zone: None,
                work: None,
                trusted_folder: None,
                state: None,
                shell_folder: None,
                temporary: env::temp_dir(),
            },
            scratch: self.folder.join("scratch"),
            blobs: Arc::new(NoBlobs),
            cancel: Default::default(),
            detach: Default::default(),
            live_output: Arc::new(|_| {}),
            instructions: Arc::new(|_| Vec::new()),
        };
        let begun = Instant::now();
        tool.check(arguments, &context.place)?;
        let outcome = tool.run(arguments.clone(), context).await;
        let took = begun.elapsed();
        if outcome.is_error {
            return Err(format!("{arguments} failed: {:?}", outcome.parts).into());
        }
        Ok(took)
    }
}

fn print(name: &str, mut times: Vec<Duration>) {
    times.sort();
    let at = |share: usize| times[(times.len() - 1) * share / 100].as_secs_f64() * 1000.0;
    println!(
        "{name:<35} {:>7.1} ms median {:>7.1} ms 90% {:>7.1} ms longest",
        at(50),
        at(90),
        at(100)
    );
}
