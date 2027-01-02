//! Tools that do nothing serious.
//!
//! Commands are real processes: each `run` starts `sepulkit-test-probe`, which writes into a ledger
//! that no part of Sepulkit ever touches. So the ledger says what has really happened.

use std::{
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use sepulkit_core::{
    message::Part,
    tool::{CallCheck, Tool, ToolContext, ToolOutcome, ToolSpec, Workplace},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{io::AsyncReadExt, process::Command};

use crate::BLOCKS;

/// What [`run`](Run) does.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunArguments {
    /// The name in the ledger. Every run of the whole test has its own.
    pub id: String,
    /// How long it takes, in milliseconds.
    pub ms: u64,
    /// How many lines it prints on the way.
    pub lines: u32,
    /// Changes nothing, so it can run side by side with others like it.
    pub read_only: bool,
    /// Needs the user's approval, also in trusted folders.
    pub ask: bool,
    /// The process is killed from outside after this many milliseconds.
    pub killed_after: Option<u64>,
    pub fail: bool,
    /// See [`look`].
    pub look: Option<PathBuf>,
    /// It goes through the real shell. So it can go on in the background when nobody has time to wait
    /// for it.
    pub shell: bool,
    /// The same, and it goes there by itself: a `task` or a `server`.
    pub background: Option<String>,
    /// Its limit in seconds, if it goes through the shell.
    pub timeout: Option<u32>,
}

/// Something can happen while a tool looks at a call. It takes as long as this file exists, and
/// says so in another one.
fn look(file: &Path) {
    std::fs::write(file.with_extension("seen"), "").expect("it's in a folder of the test");
    while file.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `shell` is the real one.
pub fn all(ledger: PathBuf, probe: PathBuf, shell: Arc<dyn Tool>) -> Vec<Arc<dyn Tool>> {
    let spec = |name: &str| ToolSpec {
        name: name.into(),
        description: "A tool for tests.".into(),
        parameters: json!({ "type": "object" }),
    };
    let begins = ledger.with_file_name(BLOCKS);
    vec![
        Arc::new(Run {
            spec: spec("run"),
            ledger,
            probe,
            shell,
        }),
        Arc::new(Files {
            spec: spec("read"),
            writes: false,
        }),
        Arc::new(Files {
            spec: spec("write"),
            writes: true,
        }),
        Arc::new(Print(spec("print"))),
        Arc::new(Crash(spec("crash"))),
        Arc::new(Block {
            spec: spec("block"),
            begins,
        }),
    ]
}

/// A real command.
struct Run {
    spec: ToolSpec,
    ledger: PathBuf,
    probe: PathBuf,
    shell: Arc<dyn Tool>,
}

impl Run {
    fn as_command(&self, arguments: &RunArguments) -> Value {
        let RunArguments {
            id,
            ms,
            lines,
            background,
            timeout,
            ..
        } = arguments;
        let call = if cfg!(windows) { "& " } else { "" };
        let (probe, ledger) = (self.probe.display(), self.ledger.display());
        json!({
            "command": format!("{call}'{probe}' '{id}' {ms} {lines} '{ledger}'"),
            "background": background,
            "timeout": timeout,
        })
    }
}

#[async_trait]
impl Tool for Run {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn check(&self, arguments: &Value, _: &Workplace) -> Result<CallCheck, String> {
        let arguments = RunArguments::deserialize(arguments).map_err(|error| error.to_string())?;
        arguments.look.iter().for_each(|file| look(file));
        let doing = if arguments.background.is_some() {
            "Start"
        } else {
            "Run"
        };
        Ok(CallCheck {
            title: format!("{doing} {}", arguments.id),
            read_only: arguments.read_only,
            needs_approval: arguments.ask.then(|| "The test wants it.".into()),
            details: Value::Null,
        })
    }

    async fn run(&self, arguments: Value, context: ToolContext) -> ToolOutcome {
        let arguments = match RunArguments::deserialize(&arguments) {
            Ok(arguments) => arguments,
            Err(error) => return failed(error.to_string()),
        };
        if arguments.shell || arguments.background.is_some() {
            return self.shell.run(self.as_command(&arguments), context).await;
        }
        let mut command = Command::new(&self.probe);
        command
            .arg(&arguments.id)
            .arg(arguments.ms.to_string())
            .arg(arguments.lines.to_string())
            .arg(&self.ledger)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut process = match command.spawn() {
            Ok(process) => process,
            Err(error) => return failed(format!("It didn't start: {error}")),
        };
        let mut output = String::new();
        let mut buffer = [0; 1024];
        let mut stdout = process.stdout.take().expect("it's piped");
        let life = arguments.killed_after.map(Duration::from_millis);
        let killer = async {
            match life {
                Some(life) => tokio::time::sleep(life).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(killer);
        loop {
            tokio::select! {
                read = stdout.read(&mut buffer) => match read {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        let text = String::from_utf8_lossy(&buffer[..count]);
                        (context.live_output)(&text);
                        output.push_str(&text);
                    }
                },
                () = context.cancel.cancelled() => {
                    let _ = process.start_kill();
                    break;
                }
                () = &mut killer => {
                    let _ = process.start_kill();
                    break;
                }
            }
        }
        let status = process.wait().await.ok();
        let is_success = status.is_some_and(|status| status.success());
        ToolOutcome {
            parts: vec![Part::Text(output)],
            is_error: arguments.fail || !is_success,
            details: json!({ "exitCode": status.and_then(|status| status.code()) }),
            ..ToolOutcome::default()
        }
    }
}

fn failed(problem: String) -> ToolOutcome {
    ToolOutcome {
        parts: vec![Part::Text(problem)],
        is_error: true,
        ..ToolOutcome::default()
    }
}

struct Files {
    spec: ToolSpec,
    writes: bool,
}

#[async_trait]
impl Tool for Files {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn check(&self, arguments: &Value, place: &Workplace) -> Result<CallCheck, String> {
        let path = arguments["path"].as_str().ok_or("There's no path.")?;
        arguments["look"].as_str().map(Path::new).map(look);
        let doing = if self.writes { "Write" } else { "Read" };
        let needs_approval = self.writes && !place.trusted;
        Ok(CallCheck {
            title: format!("{doing} {path}"),
            read_only: !self.writes,
            needs_approval: needs_approval.then(|| "You don't trust this folder yet.".into()),
            details: Value::Null,
        })
    }

    async fn run(&self, arguments: Value, context: ToolContext) -> ToolOutcome {
        let path = arguments["path"].as_str().unwrap_or_default();
        let path = context.place.folder.join(Path::new(path));
        let result = match self.writes {
            true => {
                let content = arguments["content"].as_str().unwrap_or_default();
                let written = tokio::fs::write(&path, content).await;
                written.map(|()| Part::Text("Written.".to_owned()))
            }
            false => tokio::fs::read(&path).await.and_then(|content| {
                if content.starts_with(b"\x89PNG") {
                    return Ok(Part::Image {
                        blob: context.blobs.write(&content)?,
                        media_type: "image/png".into(),
                    });
                }
                let text = String::from_utf8(content).map_err(io::Error::other)?;
                Ok(Part::Text(text))
            }),
        };
        match result {
            Ok(part) => ToolOutcome {
                parts: vec![part],
                ..ToolOutcome::default()
            },
            Err(error) => failed(error.to_string()),
        }
    }
}

/// Returns as much text as the test wants, without a process.
struct Print(ToolSpec);

#[async_trait]
impl Tool for Print {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }

    fn check(&self, _: &Value, _: &Workplace) -> Result<CallCheck, String> {
        Ok(CallCheck {
            title: "Print something".into(),
            read_only: true,
            needs_approval: None,
            details: Value::Null,
        })
    }

    async fn run(&self, arguments: Value, _: ToolContext) -> ToolOutcome {
        let bytes = arguments["bytes"].as_u64().unwrap_or(10) as usize;
        let text = "0123456789".repeat(bytes.div_ceil(10));
        ToolOutcome {
            parts: vec![Part::Text(text[..bytes].to_owned())],
            details: json!({ "lines": "x".repeat(bytes / 2) }),
            ..ToolOutcome::default()
        }
    }
}

struct Crash(ToolSpec);

#[async_trait]
impl Tool for Crash {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }

    fn check(&self, arguments: &Value, _: &Workplace) -> Result<CallCheck, String> {
        let when = arguments["when"].as_str().unwrap_or_default();
        assert_ne!(when, "check", "the test wants the check to crash");
        Ok(CallCheck {
            title: "Crash".into(),
            read_only: false,
            needs_approval: None,
            details: Value::Null,
        })
    }

    async fn run(&self, _: Value, _: ToolContext) -> ToolOutcome {
        panic!("the test wants the tool to crash");
    }
}

/// Keeps its thread busy, which no tool should do.
struct Block {
    spec: ToolSpec,
    /// See [`BLOCKS`].
    begins: PathBuf,
}

#[async_trait]
impl Tool for Block {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn check(&self, _: &Value, _: &Workplace) -> Result<CallCheck, String> {
        Ok(CallCheck {
            title: "Block a thread".into(),
            read_only: true,
            needs_approval: None,
            details: Value::Null,
        })
    }

    async fn run(&self, arguments: Value, _: ToolContext) -> ToolOutcome {
        let ms = arguments["ms"].as_u64().unwrap_or(1_000);
        std::fs::write(&self.begins, "").expect("it's in a folder of the test");
        match arguments["hold"].as_str() {
            // Until the test releases it, like a command.
            Some(id) => {
                let hold = self.begins.with_file_name(format!("{id}.hold"));
                while hold.exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            None => std::thread::sleep(Duration::from_millis(ms)),
        }
        ToolOutcome::default()
    }
}
