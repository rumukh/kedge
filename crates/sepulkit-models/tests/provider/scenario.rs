use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a fake runtime does.
#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Scenario {
    pub protocol: u64,
    pub models: Value,
    /// Where all models are.
    pub url: String,
    /// The user's token at each start. The last one stays.
    pub tokens: Vec<String>,
    /// The login that the Copilot CLI has saved, in the usual place.
    pub copilot_cli: Option<String>,
    pub github_cli: Option<String>,
    /// GitHub can't be asked whether the sign-in still works.
    pub offline: bool,
    /// GitHub says that it doesn't.
    pub revoked: bool,
    /// The connection breaks after the sign-in was checked.
    pub network_fails: bool,
    pub keyring: Keyring,
    /// The steps of a sign-in.
    pub sign_in: Vec<Value>,
    /// Ends or stops answering when it gets this call, or a call about this model.
    pub dies_at: Option<String>,
    pub hangs_at: Option<String>,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Serialize)]
pub enum Keyring {
    #[default]
    Works,
    Locked,
    /// Tokens are saved as plain text.
    Missing,
}

pub const SCENARIO: &str = "scenario.json";
/// As soon as there's a file with this name, a runtime that hangs ends.
pub const RELEASE: &str = "release";
pub const LOG: &str = "log.jsonl";
/// The logins that have a token in the keyring, one per line.
pub const KEYRING: &str = "keyring";
/// The login that is saved in a Copilot folder.
pub const ACCOUNT: &str = "account";
