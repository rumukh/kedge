//! What the agent of a session has been told about extensions, and what it should hear next.
//!
//! The list of tools that a model gets never changes, because that would throw away its cache. So an
//! agent hears about the tools of extensions in notes, which come after everything it already has:
//! all of them at the beginning, and later only what has changed.

use std::{
    collections::BTreeMap,
    fmt::Write,
    sync::{Arc, atomic::Ordering},
};

use sepulkit_core::id::SessionId;
use sepulkit_extension_messages::{Author, Manifest, ToolSpec};
use serde::{Deserialize, Serialize};

use crate::{
    input::signature,
    manager::{Extensions, Inner, read, read_manifest},
    runner::Version,
};

/// In a note, a tool has this many characters. `ext` has the rest.
const LONGEST: usize = 300;

/// What an agent knows. Saved with the session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Known {
    /// Where the model's memory begins. If it's another one, it has forgotten everything.
    pub beginning: String,
    /// The versions whose tools it has heard of.
    pub tools: BTreeMap<String, u32>,
    /// The newest versions that it has seen the source of.
    pub sources: BTreeMap<String, u32>,
    /// The versions that didn't work, as far as it knows about that.
    pub setbacks: BTreeMap<String, u32>,
    /// The versions with a panel that has become too large, as far as it knows about that.
    pub grown: BTreeMap<String, u32>,
}

/// Something for the agent, and what it knows once it has got that.
#[derive(Clone, Debug, PartialEq)]
pub struct News {
    pub text: String,
    known: Known,
}

impl Extensions {
    /// What the agent of a session should hear before it goes on. `beginning` names the place where
    /// the model's memory begins. Call [`Extensions::told`] once that's saved in the session.
    pub async fn news(&self, session: SessionId, beginning: &str) -> Option<News> {
        self.0.news(session, beginning).await
    }

    pub async fn told(&self, session: SessionId, news: News) {
        self.0.set_known(session, news.known).await;
    }
}

impl Inner {
    pub async fn known(self: &Arc<Self>, session: SessionId) -> Known {
        let inner = self.clone();
        let known = self.block(move || inner.store.known(session)).await;
        match known {
            Ok(known) => known.as_deref().map(read).unwrap_or_default(),
            Err(error) => {
                tracing::warn!(%session, %error, "what an agent knows can't be read");
                Known::default()
            }
        }
    }

    /// Changes what an agent knows.
    pub async fn learn(self: &Arc<Self>, session: SessionId, learn: impl FnOnce(&mut Known)) {
        let mut known = self.known(session).await;
        let before = known.clone();
        learn(&mut known);
        if known != before {
            self.set_known(session, known).await;
        }
    }

    async fn set_known(self: &Arc<Self>, session: SessionId, known: Known) {
        self.is_known.store(true, Ordering::Relaxed);
        let inner = self.clone();
        let saved = self.block(move || {
            let json = serde_json::to_string(&known).unwrap_or_default();
            inner.store.set_known(session, &json)
        });
        if let Err(error) = saved.await {
            tracing::warn!(%session, %error, "what an agent knows can't be saved");
        }
    }

    async fn news(self: &Arc<Self>, session: SessionId, beginning: &str) -> Option<News> {
        let live = self.live();
        let mut known = self.known(session).await;
        if known.beginning != beginning {
            known.beginning = beginning.to_owned();
            known.tools.clear();
        }
        let mut texts = Vec::new();
        for version in &live {
            let name = &*version.name;
            let before = known.tools.insert(name.to_owned(), version.number);
            if before == Some(version.number) {
                continue;
            }
            let old = match before {
                Some(before) => self.manifest(name, before).await,
                None => None,
            };
            texts.extend(tell_changes(old.as_ref(), version));
        }
        let is_live = |name: &String| live.iter().any(|version| *version.name == **name);
        let gone: Vec<_> = known
            .tools
            .keys()
            .filter(|name| !is_live(name))
            .cloned()
            .collect();
        for name in gone {
            let before = known.tools.remove(&name).unwrap_or_default();
            let manifest = self.manifest(&name, before).await;
            // It's been deleted if there's no manifest.
            if manifest.is_none_or(|manifest| !manifest.tools.is_empty()) {
                texts.push(format!(
                    "The extension {name} is off, so its tools are gone."
                ));
            }
        }
        for name in self.names() {
            texts.extend(self.tell_setback(&name, session, &mut known).await);
        }
        for version in &live {
            texts.extend(self.tell_growth(version, session, &mut known).await);
        }
        let text = texts.join("\n\n");
        if text.is_empty() {
            // Whoever asks next doesn't have to look again.
            self.learn(session, |old| *old = known).await;
            return None;
        }
        Some(News { text, known })
    }

    /// The agent that has written a version has to know why it didn't work.
    async fn tell_setback(
        self: &Arc<Self>,
        name: &str,
        session: SessionId,
        known: &mut Known,
    ) -> Option<String> {
        let setback = self.setback(name)?;
        if known.setbacks.get(name) == Some(&setback.version) {
            return None;
        }
        if !self.is_author(session, name, setback.version).await {
            return None;
        }
        known.setbacks.insert(name.to_owned(), setback.version);
        let version = setback.version;
        let now = match setback.now {
            Some(now) => format!("Sepulkit went back to version {now}"),
            None => "The extension is off now".into(),
        };
        let mut text = format!(
            "Version {version} of {name}, which you've published, didn't work: {}\n{now}. You can \
             repair your file and publish it again.",
            setback.why
        );
        if let Some(lost) = setback.lost {
            let _ = write!(
                text,
                " What the state was at the end is in {lost}, because it was undone, too."
            );
        }
        Some(text)
    }

    /// The same if a panel has got more in it than can be drawn. The version goes on.
    async fn tell_growth(
        self: &Arc<Self>,
        version: &Version,
        session: SessionId,
        known: &mut Known,
    ) -> Option<String> {
        let (name, number) = (&*version.name, version.number);
        let growth = self.growth(version)?;
        if known.grown.get(name) == Some(&number) || !self.is_author(session, name, number).await {
            return None;
        }
        known.grown.insert(name.to_owned(), number);
        Some(format!(
            "In version {number} of {name}, which you've published, the panel `{}` can't be drawn \
             at the moment. {}\nThe user sees a note in its place. The version is still on, and its \
             state is as it was. Repair it with a new version, and let a test get as far as the user \
             has got.",
            growth.panel, growth.why
        ))
    }

    async fn is_author(self: &Arc<Self>, session: SessionId, name: &str, version: u32) -> bool {
        let versions = self.versions(name).await.unwrap_or_default();
        let version = versions.iter().find(|it| it.number == version);
        let author = version.map(|it| read::<Author>(&it.author));
        author.is_some_and(|author| author.session == Some(session.to_string()))
    }

    pub async fn manifest(self: &Arc<Self>, name: &str, version: u32) -> Option<Manifest> {
        let versions = self.versions(name).await.ok()?;
        let version = versions.iter().find(|it| it.number == version)?;
        Some(read_manifest(&version.manifest))
    }
}

/// What an agent has to know about a version whose tools it hasn't heard of.
fn tell_changes(old: Option<&Manifest>, version: &Version) -> Option<String> {
    let new = &version.manifest;
    let find = |tools: &[ToolSpec], name: &str| tools.iter().find(|it| it.name == name).cloned();
    let old_tools = old.map(|old| old.tools.as_slice()).unwrap_or_default();
    let changed = |tool: &&ToolSpec| find(old_tools, &tool.name).as_ref() != Some(tool);
    let changed: Vec<_> = new.tools.iter().filter(changed).collect();
    let gone = old_tools.iter();
    let gone: Vec<_> = gone
        .filter(|old| find(&new.tools, &old.name).is_none())
        .collect();
    if changed.is_empty() && gone.is_empty() {
        return None;
    }
    let name = &version.name;
    let mut text = match old {
        None => format!("The extension {name} has tools for you. Call them through `ext`:"),
        Some(_) => format!("The extension {name} has a new version. What's new in its tools:"),
    };
    for tool in changed {
        let _ = write!(text, "\n- {}", in_short(name, tool));
    }
    for tool in gone {
        let _ = write!(text, "\n- {name}.{} is gone.", tool.name);
    }
    Some(text)
}

/// `todo.add(title: string): Adds a todo.`
pub fn in_short(extension: &str, tool: &ToolSpec) -> String {
    let mut text = format!(
        "{extension}.{}({}): {}",
        tool.name,
        signature(&tool.parameters),
        tool.description.replace('\n', " ")
    );
    if let Some((end, _)) = text.char_indices().nth(LONGEST) {
        text.truncate(end);
        text.push_str("...");
    }
    text
}
