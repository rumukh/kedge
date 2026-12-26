//! Signing in, as the host needs it.

use async_trait::async_trait;

/// Shows the user an address and the code to enter there.
pub type ShowCode = Box<dyn FnOnce(String, String) + Send>;

/// The user's account with whoever serves the models. The errors are for the user, and never
/// contain a credential.
#[async_trait]
pub trait Account: Send + Sync {
    /// Who is signed in, without asking the user. `None` if nobody is. The name is `None` if
    /// nobody knows it.
    async fn find(&self) -> Result<Option<Option<String>>, String>;

    /// Signs in and returns who it was. The user can do it on any device.
    ///
    /// If the future is dropped, nothing has changed.
    async fn sign_in(&self, show: ShowCode) -> Result<Option<String>, String>;

    /// Forgets the account on this machine.
    async fn sign_out(&self) -> Result<(), String>;
}
