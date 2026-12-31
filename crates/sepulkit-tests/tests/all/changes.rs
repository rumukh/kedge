//! What a client says and hears when Sepulkit changes to another version.

use std::time::{Duration, Instant};

use sepulkit_link::{
    extension::{HOST, HostState},
    versions::{
        CHANGE_VERSION, ChangeEnd, ChangeVersion, DECIDE_CHANGE, DecideChange, Decision,
        RunningVersion, WINDOW_WORKS, Waiting, WindowWorks,
    },
};
use serde_json::Value;
use tokio::time::timeout;
use uuid::Uuid;

use crate::rig::{Follower, Talk, eventually};

/// With kills all the time.
const LONGEST_CHANGE: Duration = Duration::from_secs(180);
impl Follower {
    pub fn host(&self) -> &HostState {
        self.mirror.host.as_ref().unwrap()
    }

    /// The name of the version that runs.
    pub fn version(&self) -> String {
        self.host().running.as_ref().unwrap().name.clone()
    }

    /// Asks like `sepulkit handover` does in a command of an agent. Returns the ID of the change.
    pub async fn want(&self, version: &str, talk: Option<&Talk>) -> Uuid {
        self.want_it(version, talk, false).await
    }

    /// Like a user with `--now`.
    pub async fn want_at_once(&self, version: &str) -> Uuid {
        self.want_it(version, None, true).await
    }

    async fn want_it(&self, version: &str, talk: Option<&Talk>, at_once: bool) -> Uuid {
        let params = ChangeVersion {
            channel: HOST.into(),
            id: Uuid::now_v7(),
            version: version.into(),
            session: talk.map(|talk| talk.session.clone()),
            at_once,
            is_way_back: false,
            after: None,
            by: None,
        };
        // If the host is gone before it answers, asking again does no harm.
        eventually("the host knows the wish", || async {
            let asked = self.client.request::<Value>(CHANGE_VERSION, &params).await;
            asked.ok()
        })
        .await;
        params.id
    }

    /// Waits until a change has ended, or until nobody wants to know that any more.
    pub async fn end_or(&mut self, id: Uuid, is_over: impl Fn() -> bool) -> Option<ChangeEnd> {
        let start = Instant::now();
        while !is_over() {
            let host = self.mirror.host.as_ref();
            let last = host.and_then(|host| host.last_change.clone());
            if let Some(last) = last.filter(|last| last.id == id) {
                return Some(last);
            }
            assert!(start.elapsed() < LONGEST_CHANGE, "a change never ends");
            let _ = timeout(Duration::from_millis(100), self.next()).await;
        }
        None
    }

    /// Says what the window of this version says. From then on, any other version has to show one, too.
    pub async fn has_window(&self, version: &str) {
        let params = WindowWorks {
            channel: HOST.into(),
            version: version.into(),
        };
        let done = self.client.request::<Value>(WINDOW_WORKS, params).await;
        done.unwrap();
    }

    pub async fn decide(&self, id: Uuid, decision: Decision) {
        let params = DecideChange {
            channel: HOST.into(),
            id,
            decision,
        };
        let done = self.client.request::<Value>(DECIDE_CHANGE, params).await;
        done.unwrap();
    }

    /// Waits until a version runs that has this about it.
    pub async fn runs(&mut self, about: &str) -> RunningVersion {
        let what = format!("the version with \"{about}\"");
        self.until(&what, |it| {
            let running = it.mirror.host.as_ref()?.running.clone()?;
            (running.about.as_deref() == Some(about)).then_some(running)
        })
        .await
    }

    /// Waits until this version has passed its probation.
    pub async fn settles(&mut self, version: &str) {
        let what = format!("the version {version} to be trusted");
        self.until(&what, |it| {
            let running = it.mirror.host.as_ref()?.running.as_ref()?;
            (running.name == version && !running.is_on_probation).then_some(())
        })
        .await;
    }

    pub async fn end(&mut self, id: Uuid) -> ChangeEnd {
        self.until("the end of the change", |it| {
            let last = it.mirror.host.as_ref()?.last_change.clone()?;
            (last.id == id).then_some(last)
        })
        .await
    }

    /// Waits until the user is asked about running commands.
    pub async fn is_asked(&mut self) -> Waiting {
        self.until("the question about commands", |it| {
            let change = it.mirror.host.as_ref()?.change.as_ref()?;
            change.waiting.clone().filter(|waiting| waiting.asks)
        })
        .await
    }
}
