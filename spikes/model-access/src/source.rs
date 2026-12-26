//! Gets endpoints from the Copilot runtime and starts it whenever it's needed and not running.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use copilot_sdk::SessionId;
use tokio::sync::Mutex;

use crate::agent::{Endpoint, EndpointSource};
use crate::call::usable;
use crate::runtime::{Options, Runtime};
use crate::secret::Scrubber;

pub struct RuntimeSource {
    options: Options,
    scrubber: Scrubber,
    runtime: Mutex<Option<Runtime>>,
    /// Stop the runtime after each answer instead of keeping it running.
    stop_when_idle: bool,
    /// Helper sessions of killed runtimes, for the next one to delete.
    left_behind: Mutex<Vec<SessionId>>,
    pub starts: AtomicU32,
    pub fetches: AtomicU32,
}

impl RuntimeSource {
    pub fn new(options: Options, scrubber: Scrubber, stop_when_idle: bool) -> Self {
        Self {
            options,
            scrubber,
            runtime: Mutex::default(),
            stop_when_idle,
            left_behind: Mutex::default(),
            starts: AtomicU32::new(0),
            fetches: AtomicU32::new(0),
        }
    }

    /// Ends the runtime the way a crash would. Returns whether there was one.
    pub async fn kill(&self) -> bool {
        let Some(runtime) = self.runtime.lock().await.take() else {
            return false;
        };
        self.left_behind.lock().await.push(runtime.session());
        runtime.kill().await.is_ok()
    }

    pub async fn is_running(&self) -> bool {
        self.runtime
            .lock()
            .await
            .as_mut()
            .is_some_and(Runtime::is_alive)
    }

    pub async fn stop(&self) {
        if let Some(runtime) = self.runtime.lock().await.take()
            && let Err(error) = runtime.stop().await
        {
            eprintln!("runtime didn't stop cleanly: {error}");
        }
    }

    pub fn summary(&self) -> String {
        format!(
            "{} endpoint requests, runtime started {} times",
            self.fetches.load(Ordering::Relaxed),
            self.starts.load(Ordering::Relaxed)
        )
    }
}

impl EndpointSource for &RuntimeSource {
    async fn fetch(&self, model: &str) -> Result<Endpoint, String> {
        let begin = Instant::now();
        self.fetches.fetch_add(1, Ordering::Relaxed);
        let mut held = self.runtime.lock().await;
        if !held.as_mut().is_some_and(Runtime::is_alive) {
            self.starts.fetch_add(1, Ordering::Relaxed);
            let runtime = Runtime::start(&self.options).await?;
            for session in self.left_behind.lock().await.drain(..) {
                runtime.forget(&session).await?;
            }
            *held = Some(runtime);
        }
        let runtime = held.as_ref().ok_or("no runtime")?;
        let answer = runtime
            .endpoint(model)
            .await
            .map_err(|error| self.scrubber.scrub(&error.to_string()))?;
        let endpoint = usable(answer, &self.scrubber)?;
        println!(
            "  [access] endpoint for {model} in {} ms",
            begin.elapsed().as_millis()
        );
        if self.stop_when_idle
            && let Some(runtime) = held.take()
        {
            runtime.stop().await?;
        }
        Ok(endpoint)
    }
}
