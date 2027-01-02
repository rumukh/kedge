//! Companies that let people use models with a key of their own.

use std::sync::Arc;

/// The user has a contract with it, and pays for what's used.
#[derive(Debug)]
pub struct Company {
    /// What the IDs of its models start with. It's also how people name it in a command.
    pub id: &'static str,
    pub name: &'static str,
    /// The page where somebody gets a key.
    pub keys: &'static str,
    /// What matters there, for the user.
    pub advice: &'static str,
    /// The page that says how much credit is left.
    pub credit: &'static str,
    /// The server that gets the key.
    pub address: &'static str,
    /// What its keys start with.
    key: &'static str,
    /// What starts in the same way, but isn't for models, and what that is.
    not_keys: &'static [(&'static str, &'static str)],
    /// It has no models itself, but sends each request on to somebody who has the model.
    pub(crate) sends_on: bool,
}

/// Has Claude.
pub static ANTHROPIC: Company = Company {
    id: "anthropic",
    name: "Anthropic",
    keys: "https://platform.claude.com/keys/api-keys",
    // There's no limit for a single key.
    advice: "Under \"Scope\", choose one workspace and not the organization, because Sepulkit can't use a key for \
             all of it. If you give that workspace a limit of its own, a lost key can't cost more than that.",
    credit: "https://platform.claude.com/spending/billing",
    address: "https://api.anthropic.com",
    key: "sk-ant-",
    not_keys: &[
        (
            "sk-ant-admin",
            "This is an Admin API key. It manages a whole organization, and no model works with it.",
        ),
        ("sk-ant-oat", OF_SUBSCRIPTION),
        ("sk-ant-ort", OF_SUBSCRIPTION),
        ("sk-ant-sid", OF_SUBSCRIPTION),
    ],
    sends_on: false,
};

/// See https://code.claude.com/docs/en/legal-and-compliance. Nobody else may even keep these.
const OF_SUBSCRIPTION: &str =
    "This is the sign-in of a Claude subscription. Anthropic only allows that in its own apps.";

/// Has nearly all models, from more than a hundred others.
pub static OPENROUTER: Company = Company {
    id: "openrouter",
    name: "OpenRouter",
    keys: "https://openrouter.ai/keys",
    advice: "Also say there how much it may cost at most. Then a lost key can't cost more than that.",
    credit: "https://openrouter.ai/credits",
    address: "https://openrouter.ai",
    key: "sk-or-",
    not_keys: &[],
    sends_on: true,
};

impl Company {
    pub const ALL: [&'static Self; 2] = [&ANTHROPIC, &OPENROUTER];

    /// By its ID or its name.
    pub fn find(name: &str) -> Option<&'static Self> {
        let is_it = |it: &&Self| it.id.eq_ignore_ascii_case(name.trim());
        Self::ALL.into_iter().find(is_it)
    }
}

/// What the user hears if a company, by its ID and its name, has accepted the key until now.
pub fn refused_key(id: &str, name: &str) -> String {
    format!(
        "{name} doesn't accept the key any more. Maybe it has expired. `sepulkit source add {id}` takes a new one."
    )
}

/// What a company knows the user by. Printing it shows nothing.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(Arc<str>);

impl Key {
    /// Somebody has typed or pasted this. The error says what's wrong with it, and nothing of what's in it.
    pub fn new(text: &str, company: &Company) -> Result<Self, String> {
        let key = text.trim();
        let is_usual = |byte: u8| byte.is_ascii_graphic() && !matches!(byte, b'"' | b'\'' | b'\\');
        if key.is_empty() {
            return Err("There's no key.".into());
        }
        if key.len() > 1000 || !key.bytes().all(is_usual) {
            return Err("This isn't a key. There's something in it that no key has.".into());
        }
        // A key shouldn't even go to the wrong company once.
        let mut others = Company::ALL.into_iter().filter(|it| it.id != company.id);
        if let Some(other) = others.find(|it| key.starts_with(it.key)) {
            let (right, wrong) = (other.name, company.name);
            return Err(format!("This is a key for {right}, not for {wrong}."));
        }
        let mut not_keys = company.not_keys.iter();
        if let Some((_, what)) = not_keys.find(|(start, _)| key.starts_with(start)) {
            let page = company.keys;
            return Err(format!("{what} Sepulkit needs an API key from {page}."));
        }
        Ok(Self(key.into()))
    }

    /// Whoever asks for this has to take care that nobody else sees it.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<hidden>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_only_goes_to_its_own_company() {
        let key = |text, company| Key::new(text, company).map(|key| key.reveal().to_owned());

        assert_eq!(
            key(" sk-ant-madeup\r\n", &ANTHROPIC).unwrap(),
            "sk-ant-madeup"
        );
        // Nobody promises that they'll always look like this.
        assert_eq!(key("madeup", &OPENROUTER).unwrap(), "madeup");
        for (text, company) in [
            ("sk-ant-madeup", &OPENROUTER),
            ("sk-or-v1-madeup", &ANTHROPIC),
            (" \n", &ANTHROPIC),
            ("made up", &ANTHROPIC),
            ("\"sk-ant-madeup\"", &ANTHROPIC),
            ("sk-ant-mad\u{200b}eup", &ANTHROPIC),
            ("sk-ant-admin01-madeup", &ANTHROPIC),
            ("sk-ant-oat01-madeup", &ANTHROPIC),
        ] {
            let problem = key(text, company).unwrap_err();
            assert!(
                !problem.contains("made") && !problem.contains("sk-"),
                "{problem}"
            );
        }
        let key = Key::new("sk-ant-madeup", &ANTHROPIC).unwrap();
        assert_eq!(format!("{key:?}"), "<hidden>");
    }
}
