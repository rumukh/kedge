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
        let outcome = tool.run(arguments, self.context(tool)).await;
        if let Some(state) = &outcome.state {
            self.states.insert(tool.spec().name.clone(), state.clone());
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
