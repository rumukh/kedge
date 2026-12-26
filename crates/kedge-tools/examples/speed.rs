//! Measures what the tools cost. Run it with `cargo run --release -p kedge-tools --example speed`.

use std::{
    error::Error,
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use bytes::Bytes;
use kedge_core::{
    blob::{BlobId, Blobs},
    id::{ExecutionId, SessionId},
    tool::{Tool, ToolContext, ToolOutcome, Workplace},
};
use kedge_tools::Shell;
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

#[tokio::main]
async fn main() -> Result<()> {
    let folder = tempfile::tempdir()?;
    shell(folder.path()).await?;
    Ok(())
}

async fn shell(folder: &Path) -> Result<()> {
    let empty = json!({ "command": "" });
    let mut cold = Vec::new();
    for _ in 0..10 {
        let shell = Shell::new()?;
        cold.push(time(&shell, &empty, folder).await?);
    }
    report("shell, empty command, nothing prepared", cold);

    let shell = Shell::new()?;
    shell.warm_up();
    for (name, command) in [
        ("shell, empty command", ""),
        ("shell, git --version", "git --version"),
        ("shell, list a folder", "ls"),
    ] {
        let arguments = json!({ "command": command });
        let mut warm = Vec::new();
        for _ in 0..20 {
            // About as long as a model takes to answer.
            thread::sleep(Duration::from_secs(3));
            warm.push(time(&shell, &arguments, folder).await?);
        }
        report(name, warm);
    }

    let mut burst = Vec::new();
    for _ in 0..5 {
        thread::sleep(Duration::from_secs(3));
        let begun = Instant::now();
        for _ in 0..4 {
            time(&shell, &empty, folder).await?;
        }
        burst.push(begun.elapsed());
    }
    report("shell, four empty commands in a row", burst);
    Ok(())
}

async fn time(tool: &dyn Tool, arguments: &Value, folder: &Path) -> Result<Duration> {
    let context = ToolContext {
        session: SessionId::new(),
        execution: ExecutionId::new(),
        place: Workplace {
            folder: folder.into(),
            trusted: true,
            state: None,
        },
        scratch: folder.join("scratch"),
        blobs: Arc::new(NoBlobs),
        cancel: Default::default(),
        live_output: Arc::new(|_| {}),
    };
    let begun = Instant::now();
    tool.check(arguments, &context.place)?;
    let outcome: ToolOutcome = tool.run(arguments.clone(), context).await;
    let took = begun.elapsed();
    if outcome.is_error {
        return Err(format!("{arguments} failed: {:?}", outcome.parts).into());
    }
    Ok(took)
}

fn report(name: &str, mut times: Vec<Duration>) {
    times.sort();
    let at = |share: usize| times[(times.len() - 1) * share / 100].as_secs_f64() * 1000.0;
    println!(
        "{name:<45} {:>7.1} ms median {:>7.1} ms 90% {:>7.1} ms longest",
        at(50),
        at(90),
        at(100)
    );
}
