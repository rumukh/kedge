//! Companies that let people use models with a key of their own.

use std::sync::Arc;

/// The user has a contract with it, and pays for what's used.
#[derive(Debug)]
pub struct Company {
    /// What the IDs of its models start with. It's also how people name it in a command.
    pub id: &'static str,
    pub name: &'static str,
    /// The page where somebody gets a key, and can say how much it may cost at most.
    pub keys: &'static str,
    /// The page that says how much credit is left.
    pub credit: &'static str,
    /// The server that gets the key.
    pub address: &'static str,
    /// What its keys start with.
    key: &'static str,
    /// It has no models itself, but sends each request on to somebody who has the model.
    pub(crate) sends_on: bool,
}

/// Has Claude.
pub static ANTHROPIC: Company = Company {
    id: "anthropic",
    name: "Anthropic",
    keys: "https://platform.claude.com/keys/api-keys",
    credit: "https://platform.claude.com/spending/billing",
    address: "https://api.anthropic.com",
    key: "sk-ant-",
    sends_on: false,
};

/// Has nearly all models, from more than a hundred others.
pub static OPENROUTER: Company = Company {
    id: "openrouter",
    name: "OpenRouter",
    keys: "https://openrouter.ai/keys",
    credit: "https://openrouter.ai/credits",
    address: "https://openrouter.ai",
    key: "sk-or-",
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
