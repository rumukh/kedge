use std::{
    cmp::Ordering,
    collections::BTreeMap,
    ffi::{OsStr, OsString},
};

/// A set of environment variables. Their names ignore case on Windows.
#[derive(Clone, Debug, Default)]
pub struct Variables(BTreeMap<Name, OsString>);

#[derive(Clone, Debug)]
struct Name(OsString);

impl Variables {
    /// Those of this process.
    pub fn own() -> Self {
        std::env::vars_os().collect()
    }

    pub fn get(&self, name: impl AsRef<OsStr>) -> Option<&OsStr> {
        let name = Name(name.as_ref().into());
        self.0.get(&name).map(OsString::as_os_str)
    }

    pub fn set(&mut self, name: impl Into<OsString>, value: impl Into<OsString>) {
        self.0.insert(Name(name.into()), value.into());
    }

    pub fn remove(&mut self, name: &str) {
        self.0.remove(&Name(name.into()));
    }

    /// Sets those that have a value, and removes the others.
    pub fn change(&mut self, changes: &BTreeMap<String, Option<String>>) {
        for (name, value) in changes {
            match value {
                Some(value) => self.set(name, value),
                None => self.remove(name),
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.0
            .iter()
            .map(|(name, value)| (name.0.as_os_str(), value.as_os_str()))
    }
}

impl<N: Into<OsString>, V: Into<OsString>> FromIterator<(N, V)> for Variables {
    fn from_iter<T: IntoIterator<Item = (N, V)>>(pairs: T) -> Self {
        let mut variables = Self::default();
        for (name, value) in pairs {
            variables.set(name, value);
        }
        variables
    }
}

impl Ord for Name {
    fn cmp(&self, other: &Self) -> Ordering {
        if cfg!(windows) {
            let upper = self.0.to_ascii_uppercase();
            upper.cmp(&other.0.to_ascii_uppercase())
        } else {
            self.0.cmp(&other.0)
        }
    }
}

impl PartialOrd for Name {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Name {}
