//! The way to the host that runs the extensions.

use std::sync::Arc;

use ahp_types::common::Uri;
use futures_util::future::BoxFuture;
use sepulkit_link::client::Failure;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

/// Whoever is connected to a host. All of this waits until there's a connection.
pub trait Host: Send + Sync {
    /// Sends a request until it has an answer. Whatever the host has said before the answer has to
    /// arrive in the window before it, too.
    fn request(
        &self,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, Failure>>;

    /// Follows a channel until somebody [unsubscribes](Self::unsubscribe).
    fn subscribe(&self, channel: Uri) -> BoxFuture<'static, Result<(), Failure>>;

    fn unsubscribe(&self, channel: &str);
}

/// Cheap to clone.
#[derive(Clone)]
pub struct Door(Arc<dyn Host>);

impl Door {
    pub fn new(host: impl Host + 'static) -> Self {
        Self(Arc::new(host))
    }

    pub fn ask<R: DeserializeOwned + 'static>(
        &self,
        method: &'static str,
        params: &impl Serialize,
    ) -> BoxFuture<'static, Result<R, Failure>> {
        let strange = |error: serde_json::Error| Failure::Strange(error.to_string());
        let params = serde_json::to_value(params).map_err(strange);
        let answer = params.map(|params| self.0.request(method, params));
        Box::pin(async move { serde_json::from_value(answer?.await?).map_err(strange) })
    }

    pub fn subscribe(&self, channel: Uri) -> BoxFuture<'static, Result<(), Failure>> {
        self.0.subscribe(channel)
    }

    pub fn unsubscribe(&self, channel: &str) {
        self.0.unsubscribe(channel);
    }
}
