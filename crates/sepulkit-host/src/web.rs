//! What agents and users look up on the web.
//!
//! The host asks the search, so that no command ever sees the sign-in. But it never reads a page:
//! strangers have written that, and nobody else should notice if something is wrong with it. If another
//! device wants one, a `sepulkit web` of its own gets it, and the host only passes on what that says.

use std::{future::pending, process::Stdio, time::Duration};

use async_trait::async_trait;
use sepulkit_contain::be_silent_if_ending;
use sepulkit_core::id::GrantId;
use sepulkit_link::web::{Found, OpenPage, Page};
use sepulkit_supervisor::{
    platform::hide_window, run::own_folder, update::problem_in, version::program,
};
use tokio::{process::Command, time::timeout};
use tokio_util::sync::CancellationToken;

use crate::{devices::not_any_more, host::Host, rpc::Fault};

/// So many pages can be on their way for other devices at the same time. The rest waits.
pub const MOST_PAGES: usize = 4;

/// `sepulkit web` gives up much earlier.
const LONGEST: Duration = Duration::from_secs(180);

const NOT_WITHOUT_GITHUB: &str = "The search of the web comes from GitHub, and you aren't signed in there. \
                                  Pages whose address you know can still be opened.";

/// Finds pages.
#[async_trait]
pub trait Search: Send + Sync {
    /// The error is for the user.
    async fn find(&self, question: &str) -> Result<Found, String>;
}

/// Who wants something.
pub struct Asker {
    /// If it's another device: its right, and what fires when that ends.
    pub device: Option<(GrantId, CancellationToken)>,
    /// Fires when nobody waits for the answer any more. After a lost connection, a client asks again.
    pub has_gone: CancellationToken,
}

impl Asker {
    pub async fn wait_for<T>(
        &self,
        host: &Host,
        work: impl Future<Output = Result<T, Fault>>,
    ) -> Result<T, Fault> {
        host.devices
            .check(self.device.as_ref().map(|(by, _)| *by))?;
        let is_over = async {
            match &self.device {
                Some((_, revoked)) => revoked.cancelled().await,
                None => pending().await,
            }
        };
        tokio::select! {
            biased;
            () = is_over => Err(not_any_more()),
            () = self.has_gone.cancelled() => Err(Fault::internal("Nobody waits for this.")),
            done = work => done,
        }
    }
}

pub async fn search(host: &Host, question: &str, asker: Asker) -> Result<Found, Fault> {
    let find = async {
        if !host.wants_copilot() {
            return Err(Fault::internal(NOT_WITHOUT_GITHUB));
        }
        host.search.find(question).await.map_err(Fault::internal)
    };
    asker.wait_for(host, find).await
}

pub async fn open(host: &Host, wanted: &OpenPage, asker: Asker) -> Result<Page, Fault> {
    asker.wait_for(host, read(host, wanted)).await
}

async fn read(host: &Host, wanted: &OpenPage) -> Result<Page, Fault> {
    let address = &wanted.address;
    let start = address.to_lowercase();
    let is_page = start.starts_with("https://") || start.starts_with("http://");
    if !is_page || address.contains(char::is_whitespace) {
        return Err(Fault::invalid("This isn't the address of a page."));
    }
    let _turn = host.pages.acquire().await;
    let own = own_folder().map_err(|error| Fault::internal(error.to_string()))?;
    let program = program::path(&own, program::CLI);
    let mut command = std::process::Command::new(&program);
    command.args(["web", "--json"]);
    command.args(wanted.all.then_some("--all")).arg(address);
    command.stdin(Stdio::null());
    hide_window(&mut command);
    // If nobody waits for it any more, or it takes too long, that ends as well.
    let output = Command::from(command).kill_on_drop(true).output();
    let output = timeout(LONGEST, output).await;
    let output = output.map_err(|_| Fault::internal("`sepulkit web` doesn't come to an end."))?;
    let output = output.map_err(|error| {
        be_silent_if_ending();
        let program = program.display();
        Fault::internal(format!("{program} doesn't start: {error}."))
    })?;
    match output.status.success() {
        true => serde_json::from_slice(&output.stdout)
            .map_err(|error| Fault::internal(error.to_string())),
        false => {
            be_silent_if_ending();
            let notes = String::from_utf8_lossy(&output.stderr);
            Err(Fault::internal(problem_in(&notes)))
        }
    }
}
