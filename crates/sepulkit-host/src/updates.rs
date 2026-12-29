//! Gets the latest release of Sepulkit if another device wants that.
//!
//! `sepulkit update` does all the work, as in a terminal on this computer. The device could have an
//! agent run it, so this doesn't let it do anything new. After that, it's a change like any other,
//! see [`handover`](crate::handover).

use std::{
    future::pending,
    sync::{Mutex, MutexGuard, PoisonError},
};

use sepulkit_core::id::GrantId;
use sepulkit_link::{
    place::Place,
    versions::{Asked, LatestRelease, UpdateSepulkit, Updated},
};
use sepulkit_supervisor::{
    run::own_folder,
    update::{How, Updater},
    version::program,
};
use tokio_util::sync::CancellationToken;

use crate::{devices::not_any_more, host::Host, rpc::Fault};

/// The rights of the devices that wait for a release which isn't here yet.
#[derive(Default)]
pub struct Updates(Mutex<Vec<GrantId>>);

impl Updates {
    fn lock(&self) -> MutexGuard<'_, Vec<GrantId>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self, by: Option<GrantId>) {
        let mut waiting = self.lock();
        if let Some(at) = waiting.iter().position(|it| Some(*it) == by) {
            waiting.swap_remove(at);
        }
    }

    /// Whether one of them was for this right, which is gone. Then nothing comes of it.
    pub fn take_back(&self, grant: GrantId) -> bool {
        let mut waiting = self.lock();
        let before = waiting.len();
        waiting.retain(|it| *it != grant);
        waiting.len() < before
    }
}

fn updater() -> Result<Updater, Fault> {
    let found = own_folder().and_then(|own| Ok((own, Place::from_env()?)));
    let (own, place) = found.map_err(|error| Fault::internal(error.to_string()))?;
    let sepulkit = program::path(&own, program::CLI);
    Ok(Updater { sepulkit, place })
}

pub async fn look(host: &Host, by: Option<GrantId>) -> Result<LatestRelease, Fault> {
    host.devices.check(by)?;
    updater()?.look().await.map_err(Fault::internal)
}

/// `device` is the one that wants it, if it's another one: its right, and what fires when that ends.
///
/// Returns when the change is over. If it works, that's after the end of this host. Then the client
/// asks the next one, which knows the change by its ID.
pub async fn update(
    host: &Host,
    wanted: &UpdateSepulkit,
    device: Option<(GrantId, CancellationToken)>,
) -> Result<Updated, Fault> {
    let by = device.as_ref().map(|(by, _)| *by);
    if !host.handover.knows(host, wanted.id) {
        let how = How {
            anyway: wanted.anyway,
            at_once: wanted.at_once,
            asked: Some(Asked {
                id: wanted.id,
                by: by.map(|by| by.0),
            }),
        };
        let updater = updater()?;
        let is_over = async {
            match &device {
                Some((_, revoked)) => revoked.cancelled().await,
                None => pending().await,
            }
        };
        tracing::info!(id = %wanted.id, "a client wants the latest release");
        // From now on, whoever takes the right away finds it.
        host.updates.lock().extend(by);
        let got = tokio::select! {
            biased;
            // It stays in the list until somebody asks what has ended with this right.
            () = is_over => return Err(not_any_more()),
            got = updater.change(&how) => got,
        };
        host.updates.end(by);
        let got = got.map_err(Fault::internal)?;
        if !got.is_coming() {
            return Ok(Updated {
                version: got.version,
            });
        }
    }
    let end = host.handover.end_of(host, wanted.id).await;
    end.map(|version| Updated { version })
        .map_err(Fault::internal)
}
