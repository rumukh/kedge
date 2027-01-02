//! A session to try the tools in.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use bytes::Bytes;
use sepulkit_core::{
    blob::{BlobId, Blobs},
    id::{ExecutionId, PromptId, RequestId, SessionId},
    message::Part,
    tool::{FindInstructions, Instructions, Tool, ToolContext, ToolOutcome, Workplace},
};
use serde_json::Value;
use tempfile::TempDir;

pub struct Session {
    place: Workplace,
    states: HashMap<String, Value>,
    pub blobs: Arc<Memory>,
    pub live_output: Arc<dyn Fn(&str) + Send + Sync>,
    pub instructions: Arc<FindInstructions>,
    _temporary: TempDir,
}

impl Session {
    pub fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        // The shells report the real names of folders. On macOS and on GitHub's Windows machines
        // the temporary folder has another one.
        let root = crate::paths::real(temporary.path()).unwrap();
        let folder = root.join("project");
        let scratch = root.join("scratch");
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(&scratch).unwrap();
        Self {
            place: Workplace {
                session: SessionId::new(),
                request: RequestId::new(),
                folder,
                scratch,
                trusted: true,
                allows_all: false,
                locks: true,
                is_from_trusted: false,
                internet: false,
                time_zone: None,
                work: None,
                trusted_folder: None,
                state: None,
                shell_folder: None,
                temporary: std::env::temp_dir(),
            },
            states: HashMap::new(),
            blobs: Arc::default(),
            live_output: Arc::new(|_| {}),
            instructions: Arc::new(|_| Vec::new()),
            _temporary: temporary,
        }
    }

    pub fn folder(&self) -> &Path {
        &self.place.folder
    }

    pub fn set_folder(&mut self, folder: &Path) {
        self.place.folder = folder.into();
    }

    /// For what's locked in where the user doesn't. Only Windows has that.
    #[cfg(windows)]
    pub fn trust(&mut self, is_trusted: bool) {
        self.place.trusted = is_trusted;
    }

    pub fn set_state(&mut self, tool: &dyn Tool, state: Value) {
        self.states.insert(tool.spec().name.clone(), state);
    }

    pub fn set_time_zone(&mut self, zone: &str) {
        self.place.time_zone = Some(zone.into());
    }

    pub fn set_work(&mut self, work: Option<PromptId>) {
        self.place.work = work;
    }

    pub fn scratch(&self) -> &Path {
        &self.place.scratch
    }

    pub fn state(&self, tool: &dyn Tool) -> Option<&Value> {
        self.states.get(&tool.spec().name)
    }

    pub fn place(&self, tool: &dyn Tool) -> Workplace {
        Workplace {
            state: self.state(tool).cloned(),
            shell_folder: self.states.get("shell").and_then(crate::shell_folder),
            temporary: crate::temporary_folder(self.states.get("shell")),
            internet: self.states.get("shell").is_some_and(crate::had_internet),
            ..self.place.clone()
        }
    }

    pub fn context(&self, tool: &dyn Tool) -> ToolContext {
        ToolContext {
            execution: ExecutionId::new(),
            approved: None,
            place: self.place(tool),
            scratch: self.place.scratch.clone(),
            blobs: self.blobs.clone(),
            cancel: Default::default(),
            detach: Default::default(),
            live_output: Arc::clone(&self.live_output),
            instructions: Arc::clone(&self.instructions),
        }
    }

    /// Does what the loop does with the only call of a reply: check, run, remember.
    pub async fn call(&mut self, tool: &dyn Tool, arguments: Value) -> ToolOutcome {
        self.place.request = RequestId::new();
        self.call_too(tool, arguments).await
    }

    /// The same with another call of the last reply.
    pub async fn call_too(&mut self, tool: &dyn Tool, arguments: Value) -> ToolOutcome {
        if let Err(problem) = tool.check(&arguments, &self.place(tool)) {
            return crate::failure(problem);
        }
        self.run(tool, arguments, None).await
    }

    /// The same with a user who agrees to everything. Also returns what they were asked.
    #[cfg(windows)]
    pub async fn ask(
        &mut self,
        tool: &dyn Tool,
        arguments: Value,
    ) -> (Option<String>, ToolOutcome) {
        self.place.request = RequestId::new();
        let check = tool.check(&arguments, &self.place(tool)).unwrap();
        let asked = check.needs_approval;
        (asked.clone(), self.run(tool, arguments, asked).await)
    }

    async fn run(
        &mut self,
        tool: &dyn Tool,
        arguments: Value,
        approved: Option<String>,
    ) -> ToolOutcome {
        let context = ToolContext {
            approved,
            ..self.context(tool)
        };
        let outcome = tool.run(arguments, context).await;
        if let Some(state) = &outcome.state {
            self.set_state(tool, state.clone());
        }
        outcome
    }
}

/// Instructions that say for which places they are.
pub fn at(places: &[PathBuf]) -> Vec<Instructions> {
    let at = |place: &PathBuf| Instructions {
        file: place.display().to_string(),
        is_news: true,
        is_users: true,
    };
    places.iter().map(at).collect()
}

#[cfg(windows)]
impl Drop for Session {
    fn drop(&mut self) {
        // Otherwise its folder can't be deleted.
        crate::process::settle();
    }
}

pub fn text(outcome: &ToolOutcome) -> String {
    let mut text = String::new();
    for part in &outcome.parts {
        if let Part::Text(part) = part {
            text.push_str(part);
        }
    }
    text
}

/// Makes a program that does what this line of `cmd` or `sh` says.
pub fn write_program(folder: &Path, name: &str, line: &str) {
    std::fs::create_dir_all(folder).unwrap();
    #[cfg(windows)]
    std::fs::write(folder.join(format!("{name}.cmd")), format!("@{line}\r\n")).unwrap();
    #[cfg(unix)]
    {
        // If we wrote it ourselves, a process that another test starts at this moment would have it
        // open for writing, too, and until that ends, nobody could run it.
        let script = r#"printf '#!/bin/sh\n%s\n' "$1" > "$0" && chmod +x "$0""#;
        let made = std::process::Command::new("sh")
            .args(["-c", script])
            .arg(folder.join(name))
            .arg(line)
            .status();
        assert!(made.unwrap().success());
    }
}

/// Makes `link` lead to a folder.
pub fn link_folder(folder: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(folder, link).unwrap();
    #[cfg(windows)]
    {
        // Unlike other links, this kind needs no special rights.
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/j"])
            .args([link, folder])
            .output();
        assert!(made.unwrap().status.success());
    }
}

/// Makes a repository without Git.
#[cfg(windows)]
pub fn make_repository(top: &Path) {
    let git = top.join(".git");
    std::fs::create_dir_all(git.join("refs")).unwrap();
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(git.join("config"), "[core]\n\tbare = false\n").unwrap();
}

/// Whether nobody can change the settings of this repository while our Git is at work there.
#[cfg(windows)]
pub fn are_settings_held(top: &Path) -> bool {
    let git = std::process::Command::new("git");
    let (_git, _held) = crate::paths::git::reading(git, top).unwrap();
    let mut settings = std::fs::OpenOptions::new();
    settings.append(true).open(top.join(".git/config")).is_err()
}

#[derive(Default)]
pub struct Memory(Mutex<HashMap<BlobId, Bytes>>);

impl Blobs for Memory {
    fn read(&self, id: &BlobId) -> io::Result<Bytes> {
        let blobs = self.0.lock().unwrap();
        blobs.get(id).cloned().ok_or(io::ErrorKind::NotFound.into())
    }

    fn write(&self, content: &[u8]) -> io::Result<BlobId> {
        let mut blobs = self.0.lock().unwrap();
        let id = BlobId(format!("blob {}", blobs.len()));
        blobs.insert(id.clone(), Bytes::copy_from_slice(content));
        Ok(id)
    }
}
