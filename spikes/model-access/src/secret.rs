use std::fmt;
use std::sync::{Arc, Mutex};

/// A credential. Nothing that prints it shows any part of the value.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Arc<str>);

impl Secret {
    pub fn new(value: impl Into<Arc<str>>) -> Self {
        Self(value.into())
    }

    /// The raw value. Only for building request headers.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<hidden>)")
    }
}

/// Remembers every credential seen and removes it from text before that text is printed or saved.
#[derive(Clone, Default)]
pub struct Scrubber(Arc<Mutex<Vec<Secret>>>);

impl Scrubber {
    pub fn remember(&self, secret: &Secret) {
        let mut known = self.0.lock().expect("scrubber lock");
        if !secret.expose().is_empty() && !known.contains(secret) {
            known.push(secret.clone());
        }
    }

    pub fn scrub(&self, text: &str) -> String {
        let known = self.0.lock().expect("scrubber lock");
        known.iter().fold(text.to_owned(), |text, secret| {
            text.replace(secret.expose(), "<hidden>")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_never_shows_up_in_output() {
        let secret = Secret::new("tid=synthetic;exp=1");
        let scrubber = Scrubber::default();
        scrubber.remember(&secret);

        assert!(!format!("{secret:?}").contains("synthetic"));
        assert_eq!(
            scrubber.scrub("server said: tid=synthetic;exp=1 is bad"),
            "server said: <hidden> is bad"
        );
    }
}
