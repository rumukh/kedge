//! Shows who's signed in to GitHub Copilot, signs in or signs out. Works without a desktop, for
//! example over SSH.
//!
//! ```sh
//! cargo run -p sepulkit-models --example account
//! cargo run -p sepulkit-models --example account -- sign-in
//! cargo run -p sepulkit-models --example account -- sign-out
//! ```

mod folder;

use std::{env, error::Error, io};

use async_trait::async_trait;
use sepulkit_models::copilot::{Account, Copilot, DeviceCode, SignIn};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let copilot = Copilot::new(folder::folder()?);
    match env::args().nth(1).as_deref() {
        None => {}
        Some("sign-in") => {
            copilot.sign_in(&mut Terminal).await?;
        }
        Some("sign-out") => {
            if !copilot.sign_out().await? {
                println!("Sepulkit has no sign-in of its own.");
            }
        }
        Some(other) => return Err(format!("unknown command: {other}").into()),
    }
    match copilot.account().await {
        Ok(Account {
            login,
            host,
            source,
        }) => println!("Sepulkit uses the account {login} on {host}, signed in by {source:?}."),
        Err(reason) => println!("{reason}"),
    }
    Ok(())
}
struct Terminal;

#[async_trait]
impl SignIn for Terminal {
    async fn show(&mut self, code: DeviceCode) {
        let minutes = code.expires_in.as_secs() / 60;
        println!("Open {} on any device and enter", code.url);
        println!("\n    {}\n\nwithin {minutes} minutes.", code.code);
    }

    async fn allow_plain_text(&mut self) -> bool {
        println!(
            "This computer has no keyring. May Sepulkit save the token as plain text, in a file"
        );
        println!("that only you can read? (yes/no)");
        let mut answer = String::new();
        io::stdin().read_line(&mut answer).is_ok() && answer.trim() == "yes"
    }
}
