//! What the tests of the whole of Kedge are made of. The tests themselves are in `tests/all`.
//!
//! They start real hosts and clients as separate processes, each in a temporary folder of its
//! own. Only the model, the account and the tools are fake.

pub mod hosts;
pub mod ledger;
pub mod script;
pub mod tools;

use std::{
    env,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use async_trait::async_trait;
use kedge_host::{Account, SignedIn, User};

/// With this variable, the fake account behaves like on a computer without a keyring.
pub const NO_KEYRING: &str = "KEDGE_TEST_NO_KEYRING";

/// With this variable, another program has already signed in.
pub const OTHER_SIGN_IN: &str = "KEDGE_TEST_OTHER_SIGN_IN";

/// The folder of GitHub Copilot's own programs. Without this variable, there's none.
pub const COPILOT: &str = "KEDGE_TEST_COPILOT";

/// After how many milliseconds the host closes a session that nobody needs.
pub const LINGER: &str = "KEDGE_TEST_LINGER";

/// How many milliseconds images stay on the disk after the last session that had them.
pub const KEEP_CONTENT: &str = "KEDGE_TEST_KEEP_CONTENT";

/// A folder in which every client writes down what it does, for tests that wait for it in vain.
pub const CLIENT_LOGS: &str = "KEDGE_TEST_CLIENT_LOGS";

/// With this variable, there are no models before somebody has signed in.
pub const SIGN_IN_FIRST: &str = "KEDGE_TEST_SIGN_IN_FIRST";

/// Nobody enters the code that signs the host in as long as the file with this name exists.
pub const CODE_WAITS: &str = "KEDGE_TEST_CODE_WAITS";

static IS_SIGNED_IN: AtomicBool = AtomicBool::new(false);

/// Whether the server would answer.
pub fn is_signed_in() -> bool {
    IS_SIGNED_IN.load(Ordering::Relaxed) || env::var_os(OTHER_SIGN_IN).is_some()
}

/// An account that signs in after a moment, like a user who's quick.
#[derive(Default)]
pub struct FakeAccount {
    is_busy: AtomicBool,
}

/// Like the real one, it can only do one thing at a time.
struct Busy<'a>(&'a AtomicBool);

impl<'a> Busy<'a> {
    fn start(is_busy: &'a AtomicBool) -> Result<Self, String> {
        match is_busy.swap(true, Ordering::Relaxed) {
            true => Err("Somebody is signing in or out at the moment.".into()),
            false => Ok(Self(is_busy)),
        }
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl FakeAccount {
    fn own() -> SignedIn {
        SignedIn {
            account: Some("octocat".into()),
            through: None,
        }
    }
}

#[async_trait]
impl Account for FakeAccount {
    async fn find(&self) -> Result<Option<SignedIn>, String> {
        if IS_SIGNED_IN.load(Ordering::Relaxed) {
            return Ok(Some(Self::own()));
        }
        Ok(env::var_os(OTHER_SIGN_IN).map(|_| SignedIn {
            account: Some("hubot".into()),
            through: Some("the GitHub CLI".into()),
        }))
    }

    async fn sign_in(&self, user: &mut dyn User) -> Result<SignedIn, String> {
        let _busy = Busy::start(&self.is_busy)?;
        let address = "https://example.com/device".into();
        user.show(address, "ABCD-1234".into()).await;
        while env::var_os(CODE_WAITS).is_some_and(|file| Path::new(&file).exists()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        if env::var_os(NO_KEYRING).is_some() && !user.allow_plain_text().await {
            return Err("There's no safe place for the token.".into());
        }
        IS_SIGNED_IN.store(true, Ordering::Relaxed);
        Ok(Self::own())
    }

    async fn sign_out(&self) -> Result<bool, String> {
        let _busy = Busy::start(&self.is_busy)?;
        Ok(IS_SIGNED_IN.swap(false, Ordering::Relaxed))
    }
}
