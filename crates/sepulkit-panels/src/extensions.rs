//! What the window knows about the extensions of a host.

use ahp_types::common::Uri;
use futures_util::{FutureExt, future::BoxFuture};
use gpui_kit::*;
use sepulkit_link::{
    client::Failure,
    extensions::{
        CommandSpec, EXTENSIONS, ExtensionsState, Listed, ListedStatus, RENDER, Render, Rendered,
        Suggested, Theme,
    },
};
use sepulkit_transcript::drawings::{Painter, Painters};
use serde::{Deserialize, Serialize};

use crate::{door::Door, keys::Keyed, reader::Update};

pub struct Extensions {
    pub door: Door,
    state: ExtensionsState,
    has_arrived: bool,
    /// The user wants a window without anything of extensions.
    is_safe: bool,
    _following: Task<()>,
}

pub enum News {
    /// Something about at least one of them.
    Changed,
    /// An agent has something for the user to look at.
    Suggested(Suggested),
    /// These panels weren't there before.
    Panels(Vec<PanelName>),
    /// Sepulkit just went back from a version of this one, because it didn't work.
    WentBack(String),
    /// This one is new, or it's a new version, and it needs a secret.
    NeedsSecret(String),
}

/// A panel, by the name of its extension and its own.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PanelName {
    pub extension: String,
    pub panel: String,
}

impl EventEmitter<News> for Extensions {}

impl Extensions {
    pub fn new(door: Door, is_safe: bool, cx: &mut Context<Self>) -> Self {
        let following = door.subscribe(EXTENSIONS.into());
        let following = cx.background_spawn(async move {
            if let Err(problem) = following.await {
                tracing::warn!("can't follow the extensions: {problem}");
            }
        });
        Self {
            door,
            state: ExtensionsState::default(),
            has_arrived: false,
            is_safe,
            _following: following,
        }
    }

    pub fn take(&mut self, update: &Update, cx: &mut Context<Self>) {
        match update {
            Update::Extensions(state) => {
                let old = self.panels();
                let before = std::mem::replace(&mut self.state, state.clone());
                let is_first = !std::mem::replace(&mut self.has_arrived, true);
                cx.emit(News::Changed);
                // Otherwise, all of it was there before the app has asked.
                if !is_first {
                    let mut new = self.panels();
                    new.retain(|panel| !old.contains(panel));
                    if !new.is_empty() {
                        cx.emit(News::Panels(new));
                    }
                    self.tell_troubles(&before, cx);
                }
                cx.notify();
            }
            Update::Suggested(suggested) if !self.is_safe => {
                cx.emit(News::Suggested(suggested.clone()));
            }
            Update::Suggested(_) | Update::Panel { .. } | Update::Trouble { .. } => {}
        }
    }

    /// What has just happened, and what the user should know. What was there before isn't news.
    fn tell_troubles(&self, before: &ExtensionsState, cx: &mut Context<Self>) {
        for listed in &self.state.extensions {
            let name = &listed.manifest.name;
            let old = before.get(name);
            let setback = listed.setback.as_ref();
            if setback.is_some() && setback != old.and_then(|old| old.setback.as_ref()) {
                cx.emit(News::WentBack(name.clone()));
            }
            let needed_one = old.is_some_and(|old| !old.missing_secrets.is_empty());
            let needs_one = !listed.missing_secrets.is_empty();
            if needs_one && !needed_one && listed.status == ListedStatus::On {
                cx.emit(News::NeedsSecret(name.clone()));
            }
        }
    }

    pub fn is_safe(&self) -> bool {
        self.is_safe
    }

    pub fn set_safe(&mut self, is_safe: bool, cx: &mut Context<Self>) {
        if self.is_safe != is_safe {
            self.is_safe = is_safe;
            cx.emit(News::Changed);
            cx.notify();
        }
    }

    /// All of them, by name, whether they work or not.
    pub fn all(&self) -> &[Listed] {
        &self.state.extensions
    }

    pub fn get(&self, name: &str) -> Option<&Listed> {
        self.state.get(name)
    }

    /// Whether the host has said anything about them yet.
    pub fn has_arrived(&self) -> bool {
        self.has_arrived
    }

    /// Whether an extension that isn't in here is really gone.
    pub fn is_known(&self) -> bool {
        self.has_arrived && self.state.problem.is_none()
    }

    /// Why there are none, although there were some.
    pub fn problem(&self) -> Option<&str> {
        self.state.problem.as_deref()
    }

    /// The ones whose panels, commands and themes count.
    fn live(&self) -> impl Iterator<Item = &Listed> {
        let all = self.state.extensions.iter();
        all.filter(|it| !self.is_safe && it.status == ListedStatus::On)
    }

    pub fn is_live(&self, extension: &str) -> bool {
        self.live().any(|it| it.manifest.name == extension)
    }

    pub fn panels(&self) -> Vec<PanelName> {
        let panels = self.live().flat_map(|it| {
            it.manifest.panels.iter().map(|panel| PanelName {
                extension: it.manifest.name.clone(),
                panel: panel.name.clone(),
            })
        });
        panels.collect()
    }

    /// What this panel is called, if there is one.
    pub fn title(&self, name: &PanelName) -> Option<SharedString> {
        let mut live = self.live();
        let extension = live.find(|it| it.manifest.name == name.extension)?;
        let mut panels = extension.manifest.panels.iter();
        let panel = panels.find(|it| it.name == name.panel)?;
        Some(sepulkit_transcript::safe::line(&panel.title).into())
    }

    pub fn commands(&self) -> impl Iterator<Item = (&str, &CommandSpec)> {
        self.live().flat_map(|it| {
            let name = it.manifest.name.as_str();
            let commands = it.manifest.commands.iter();
            commands.map(move |command| (name, command))
        })
    }

    /// Everything that wants a key, and which one.
    pub fn keys(&self) -> impl Iterator<Item = (Keyed<'_>, &str)> {
        self.live().flat_map(|it| {
            let name = it.manifest.name.as_str();
            let commands = it.manifest.commands.iter();
            let commands = commands.map(move |it| (Keyed::Command(name, &it.name), &it.key));
            let panels = it.manifest.panels.iter();
            let panels = panels.map(move |it| (Keyed::Panel(name, &it.name), &it.key));
            let all = commands.chain(panels);
            all.filter_map(|(keyed, key)| Some((keyed, key.as_deref()?)))
        })
    }

    pub fn themes(&self) -> impl Iterator<Item = (&str, &Theme)> {
        self.live().flat_map(|it| {
            let name = it.manifest.name.as_str();
            it.manifest.themes.iter().map(move |theme| (name, theme))
        })
    }

    pub fn theme(&self, extension: &str, name: &str) -> Option<&Theme> {
        let mut themes = self.themes();
        let is_it = |(from, theme): &(&str, &Theme)| *from == extension && theme.name == name;
        Some(themes.find(is_it)?.1)
    }

    /// Which extensions draw blocks of code. `None` if nothing may come from extensions.
    pub fn painters(&self) -> Option<Painters> {
        if self.is_safe {
            return None;
        }
        let mut painters = Painters::new();
        for listed in self.live() {
            for language in &listed.manifest.renderers {
                // If there are several, the host takes the first one, too.
                let painter = painters.entry(language.to_lowercase());
                painter.or_insert_with(|| Painter {
                    extension: listed.manifest.name.clone(),
                    version: listed.version,
                });
            }
        }
        Some(painters)
    }

    /// Lets an extension draw a block of code of this session. The result is a tree of parts as
    /// JSON, or nothing if the code should stay as it is.
    pub fn draw(
        &self,
        session: Uri,
        language: &str,
        code: &str,
    ) -> BoxFuture<'static, Result<Option<String>, Failure>> {
        let render = Render {
            channel: session,
            language: language.to_owned(),
            code: code.to_owned(),
        };
        let drawn = self.door.ask::<Rendered>(RENDER, &render);
        let drawn = drawn.map(|drawn| Ok(drawn?.tree.map(|tree| tree.get().to_owned())));
        drawn.boxed()
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui_kit::{AppContext as _, TestAppContext};
    use serde_json::json;

    use super::{Extensions, News};
    use crate::{door::Door, fake::Fake, reader::Update};

    /// Otherwise, a panel that the user has closed would open again whenever the app starts.
    #[gpui_kit::test]
    fn what_was_there_before_isnt_new(cx: &mut TestAppContext) {
        let extensions = cx.new(|cx| Extensions::new(Door::new(Fake::default()), false, cx));
        let new = Rc::new(RefCell::new(Vec::new()));
        let heard = new.clone();
        cx.update(|cx| {
            let hear = move |_, news: &News, _: &mut _| {
                if let News::Panels(panels) = news {
                    heard
                        .borrow_mut()
                        .extend(panels.iter().map(|it| it.extension.clone()));
                }
            };
            cx.subscribe(&extensions, hear).detach();
        });
        let mut are_there = |names: &[&str]| {
            let all = names.iter().map(|name| {
                json!({
                    "manifest": { "name": name, "panels": [{ "name": "main", "title": "Main" }] },
                    "version": 1,
                    "newest": 1,
                    "status": "on",
                })
            });
            let state = json!({ "extensions": all.collect::<Vec<_>>() });
            let update = Update::Extensions(serde_json::from_value(state).unwrap());
            extensions.update(cx, |extensions, cx| extensions.take(&update, cx));
            new.take()
        };
        assert_eq!(are_there(&["old"]), [] as [&str; 0]);
        assert_eq!(are_there(&["new", "old"]), ["new"]);
        assert_eq!(are_there(&["old"]), [] as [&str; 0]);
    }
}
