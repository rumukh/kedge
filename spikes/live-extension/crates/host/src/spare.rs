//! Keeps one process started and waiting. Starting one is slow on Windows, above all while the
//! computer is busy compiling something, so it happens before anyone needs it.

use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, sync_channel};

use serde::de::DeserializeOwned;

use crate::process::Process;

#[derive(Debug)]
pub struct Spare<R> {
    ready: Mutex<Receiver<io::Result<Process<R>>>>,
}

impl<R: DeserializeOwned + Send + 'static> Spare<R> {
    /// `ended` is told the number of every process that ends.
    pub fn new(
        program: PathBuf,
        memory: u64,
        ended: impl Fn(u32) + Clone + Send + 'static,
    ) -> io::Result<Self> {
        // Room for none: the thread starts the next one only after this one was taken, and then
        // holds on to it.
        let (sender, ready) = sync_channel(0);
        std::thread::Builder::new()
            .name("spare process".into())
            .spawn(move || {
                while sender
                    .send(Process::start(&program, memory, ended.clone()))
                    .is_ok()
                {}
            })?;
        Ok(Self {
            ready: Mutex::new(ready),
        })
    }

    /// The waiting one. The next is already being started when this returns.
    pub fn take(&self) -> io::Result<Process<R>> {
        let ready = self.ready.lock().expect("nothing panics while holding it");
        loop {
            let mut process = ready.recv().map_err(|_| io::ErrorKind::BrokenPipe)??;
            // Someone may have ended it while it was waiting.
            if process.is_running() {
                return Ok(process);
            }
        }
    }
}
