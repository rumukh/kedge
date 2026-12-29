//! Signing in, as the host needs it.

use async_trait::async_trait;

/// The user's account with whoever serves the models. The errors are for the user, and never
/// contain a credential.
#[async_trait]
pub trait Account: Send + Sync {
    /// Who is signed in, without asking the user. `None` if nobody is.
    async fn find(&self) -> Result<Option<SignedIn>, String>;

    /// Signs in. The user can do it on any device.
    ///
    /// If the future is dropped, nothing has changed.
    async fn sign_in(&self, user: &mut dyn User) -> Result<SignedIn, String>;

    /// Forgets the sign-in that was made for Sepulkit. Returns whether there was one.
    async fn sign_out(&self) -> Result<bool, String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedIn {
    /// `None` if nobody knows it.
    pub account: Option<String>,
    /// The program whose sign-in this is. `None` if it was made for Sepulkit.
    pub through: Option<String>,
}

/// Whoever is signing in.
#[async_trait]
pub trait User: Send {
    /// Shows an address and the code to enter there.
    async fn show(&mut self, address: String, code: String);

    /// This computer has no keyring. Asks whether the token may be saved as plain text, in a file
    /// that only this user can read.
    async fn allow_plain_text(&mut self) -> bool;
}
