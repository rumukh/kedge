//! What the tests of the whole of Kedge are made of. The tests themselves are in `tests/all`.
//!
//! They start real hosts and clients as separate processes, each in a temporary folder of its
//! own. Only the model, the account and the tools are fake.

pub mod hosts;
pub mod ledger;
pub mod script;
pub mod tools;

use async_trait::async_trait;
use kedge_host::{Account, ShowCode};
use std::{sync::Mutex, time::Duration};

/// An account that signs in after a moment, like a user who's quick.
#[derive(Default)]
pub struct FakeAccount(Mutex<bool>);

#[async_trait]
impl Account for FakeAccount {
    async fn find(&self) -> Result<Option<Option<String>>, String> {
        let is_signed_in = *self.0.lock().unwrap();
        Ok(is_signed_in.then(|| Some("octocat".into())))
    }

    async fn sign_in(&self, show: ShowCode) -> Result<Option<String>, String> {
        show("https://example.com/device".into(), "ABCD-1234".into());
        tokio::time::sleep(Duration::from_millis(300)).await;
        *self.0.lock().unwrap() = true;
        Ok(Some("octocat".into()))
    }

    async fn sign_out(&self) -> Result<(), String> {
        *self.0.lock().unwrap() = false;
        Ok(())
    }
}
