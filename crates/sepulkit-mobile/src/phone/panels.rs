//! What extensions draw: panels, and what's in conversations.

use std::{
    mem,
    sync::Arc,
    time::{Duration, Instant},
};

use sepulkit_desktop::{
    host::Host,
    key::{HostId, SessionKey},
    link::Link,
};
use sepulkit_link::extensions::{
    EXTENSIONS, ListedStatus, PANEL_EVENT, PanelEvent, RENDER, Render, Rendered, SHOW_ROWS,
    Suggested,
};
use sepulkit_panels::{door::Door, reader::Update};
use sepulkit_transcript::{
    contents,
    drawings::{self, Order, Painter, Painters, Subject},
    parts::{Picture, Sheet},
    safe,
};
use serde::de::IgnoredAny;
use tokio::time::sleep;

use super::{Core, blocking};
use crate::{
    message::{CommandName, Did, PanelKey, PanelName, Show},
    panel::Panel,
};

/// What the user does looks as if it takes a while after this time, and what they do then doesn't
/// wait for it any longer.
const PATIENCE: Duration = Duration::from_millis(300);

/// The same for a panel that has nothing to show yet.
const LATE: Duration = Duration::from_secs(1);

/// So many panels stay as they are, so that going back to one takes no time.
const KEPT: usize = 3;

/// So many texts that the user hasn't sent are kept. After that, the oldest ones go.
const MOST_TEXTS: usize = 50;

/// What the extensions of a device have for the user.
#[derive(Default)]
pub(super) struct Offers {
    pub painters: Painters,
    panels: Vec<PanelName>,
    pub commands: Vec<CommandName>,
}

impl Core {
    /// Whoever looks at a conversation also sees what extensions draw there, and which panels they
    /// have for it.
    pub(super) fn follow_extensions(&mut self, id: &HostId) {
        let Some(host) = self.hosts.iter().find(|host| host.id == *id) else {
            return;
        };
        // Their code would have to run for somebody who may only watch.
        if !host.can_change() || !self.with_extensions.insert(id.clone()) {
            return;
        }
        let door = Door::new(host.link.clone());
        let id = id.clone();
        let work = async move { door.subscribe(EXTENSIONS.into()).await };
        self.spawn(work, move |core, done| {
            if let Err(problem) = done {
                tracing::warn!("can't follow the extensions of a device: {problem}");
                core.with_extensions.remove(&id);
            }
        });
    }

    /// The phone may do more or less there than before.
    pub(super) fn look_at_extensions(&mut self, id: &HostId) {
        let can_change = self.host(id).is_some_and(Host::can_change);
        if !can_change {
            return self.forget_extensions(id);
        }
        let mut talks = self.talks.iter();
        if talks.any(|talk| talk.is_open && talk.key.host == *id) {
            self.follow_extensions(id);
        }
    }

    /// Nothing of its extensions is shown here any more.
    pub(super) fn forget_extensions(&mut self, id: &HostId) {
        if !self.with_extensions.remove(id) {
            return;
        }
        let mut reason = None;
        if let Some(host) = self.host(id) {
            reason = host.only_watched();
            Door::new(host.link.clone()).unsubscribe(EXTENSIONS);
        }
        let reason = reason.unwrap_or_else(|| "This device isn't paired any more.".into());
        let panels = self.panels.iter_mut();
        for panel in panels.filter(|panel| panel.key.session.host == *id) {
            panel.is_followed = false;
            panel.set_trouble(Some(reason.clone()));
        }
        self.set_extensions(id, Offers::default());
    }

    fn set_extensions(&mut self, id: &HostId, offers: Offers) {
        for talk in self.talks.iter_mut().filter(|talk| talk.key.host == *id) {
            talk.set_painters(offers.painters.clone());
        }
        self.tell(Show::Extensions {
            host: id.clone(),
            panels: offers.panels.clone(),
            commands: offers.commands.clone(),
        });
        self.offers.insert(id.clone(), offers);
    }

    pub(super) fn hear_extensions(&mut self, id: &HostId, update: Update) {
        // It can still have been on its way.
        if !self.with_extensions.contains(id) {
            return;
        }
        match update {
            Update::Extensions(state) => {
                let live = state.extensions.iter();
                let live = live.filter(|it| it.status == ListedStatus::On);
                let mut offers = Offers::default();
                for listed in live {
                    let name = &listed.manifest.name;
                    let commands = listed.manifest.commands.iter();
                    offers.commands.extend(commands.map(|command| CommandName {
                        name: format!("{name}.{}", command.name),
                        title: safe::line(&command.title),
                    }));
                    let panels = listed.manifest.panels.iter();
                    offers.panels.extend(panels.map(|panel| PanelName {
                        extension: name.clone(),
                        panel: panel.name.clone(),
                        title: safe::line(&panel.title),
                        can_refresh: panel.refresh.is_some(),
                    }));
                    for language in &listed.manifest.renderers {
                        // If there are several, the host takes the first one, too.
                        let painter = offers.painters.entry(language.to_lowercase());
                        painter.or_insert_with(|| Painter {
                            extension: name.clone(),
                            version: listed.version,
                        });
                    }
                }
                self.set_extensions(id, offers);
            }
            Update::Suggested(suggested) => self.suggest(id, suggested),
            Update::Panel {
                channel,
                shown,
                is_start,
            } => {
                let mut panels = self.panels.iter_mut();
                let is_it = |it: &&mut Panel| it.key.session.host == *id && it.channel == channel;
                let Some(panel) = panels.find(is_it) else {
                    return;
                };
                panel.show(shown, is_start);
                let key = panel.key.clone();
                self.serve_panel(&key);
            }
            Update::Trouble { channel, problem } => {
                let mut panels = self.panels.iter_mut();
                let is_it = |it: &&mut Panel| it.key.session.host == *id && it.channel == channel;
                if let Some(panel) = panels.find(is_it) {
                    panel.set_trouble(Some(problem));
                }
            }
        }
    }

    /// An agent has made something that somebody has asked for.
    fn suggest(&self, id: &HostId, suggested: Suggested) {
        let Some(panel) = suggested.panel else { return };
        let offers = self.offers.get(id);
        let names = offers.into_iter().flat_map(|offers| &offers.panels);
        let mut names = names.filter(|it| it.extension == suggested.extension && it.panel == panel);
        self.tell(Show::Suggested {
            title: names
                .next()
                .map_or_else(|| panel.clone(), |it| it.title.clone()),
            panel: PanelKey {
                session: SessionKey::new(id, &suggested.session),
                extension: suggested.extension,
                panel,
            },
        });
    }

    fn panel(&mut self, key: &PanelKey) -> Option<&mut Panel> {
        self.panels.iter_mut().find(|panel| panel.key == *key)
    }

    pub(super) fn open_panel(&mut self, key: PanelKey) {
        self.follow_extensions(&key.session.host);
        let index = self.panels.iter().position(|panel| panel.key == key);
        let panel = match index {
            Some(index) => self.panels.remove(index),
            None => {
                let mut panel = Panel::new(key.clone());
                let texts = self.state.panels.texts.iter();
                let texts = texts.filter(|written| written.channel == panel.channel);
                let texts = texts.map(|it| (it.field.clone(), it.text.clone()));
                panel.texts = texts.collect();
                panel
            }
        };
        self.panels.insert(0, panel);
        self.panels[0].open();
        self.follow_panel(&key);
        self.leave_panels();
    }

    /// As long as somebody looks at it, the extension keeps it up to date.
    fn follow_panel(&mut self, key: &PanelKey) {
        let link = self.host(&key.session.host).map(|host| host.link.clone());
        let Some((panel, link)) = self.panel(key).zip(link) else {
            return;
        };
        if panel.is_followed {
            return;
        }
        panel.is_followed = true;
        panel.is_opened = false;
        let door = Door::new(link);
        let work = door.subscribe(panel.channel.clone());
        let late = key.clone();
        let key = key.clone();
        self.begin(work, move |core, answer| {
            let Some(panel) = core.panel(&key) else {
                return;
            };
            panel.is_opened = true;
            panel.set_trouble(answer.err().map(|problem| problem.to_string()));
            for (number, event) in mem::take(&mut panel.early) {
                core.tell_extension(&key, &door, number, event);
            }
        });
        self.spawn(sleep(LATE), move |core, ()| {
            if let Some(panel) = core.panel(&late) {
                panel.is_late = true;
                panel.news.note();
            }
        });
    }

    pub(super) fn close_panel(&mut self, key: &PanelKey) {
        if let Some(panel) = self.panel(key) {
            panel.is_open = false;
        }
        self.leave_panels();
    }

    /// Nobody looks at these any more. They stay as they are for a while, but the extension only
    /// works for them until it has everything that the user has done there.
    fn leave_panels(&mut self) {
        let hosts = &self.hosts;
        for panel in &mut self.panels {
            if panel.is_open || panel.is_waiting() || !panel.is_followed {
                continue;
            }
            panel.is_followed = false;
            let host = hosts.iter().find(|host| host.id == panel.key.session.host);
            if let Some(host) = host {
                Door::new(host.link.clone()).unsubscribe(&panel.channel);
            }
        }
        while self.panels.len() > KEPT {
            let last = self.panels.iter().rposition(|panel| !panel.is_followed);
            let Some(last) = last else { return };
            self.panels.remove(last);
        }
    }

    pub(super) fn in_panel(&mut self, key: &PanelKey, what: Did) {
        if let Some(panel) = self.panel(key) {
            panel.did(what);
            self.serve_panel(key);
        }
    }

    /// Brings to the host what the user has done, and asks for what they want to see.
    fn serve_panel(&mut self, key: &PanelKey) {
        let link = self.host(&key.session.host).map(|host| host.link.clone());
        let Some(link) = link else { return };
        // Somebody can say yes to something after they have left.
        if self.panel(key).is_some_and(|panel| panel.has_waiting()) {
            self.follow_panel(key);
        }
        let door = Door::new(link);
        while let Some((number, event)) = self.panel(key).and_then(Panel::next_event) {
            self.tell_extension(key, &door, number, event);
            let key = key.clone();
            self.spawn(sleep(PATIENCE), move |core, ()| {
                if core.panel(&key).is_some_and(|panel| panel.is_slow(number)) {
                    core.serve_panel(&key);
                }
            });
        }
        if let Some((pause, rows)) = self.panel(key).and_then(Panel::take_rows) {
            let key = key.clone();
            let work = async move {
                sleep(pause).await;
                door.ask::<IgnoredAny>(SHOW_ROWS, &rows).await
            };
            self.spawn(work, move |core, answer| {
                if let Err(problem) = &answer {
                    tracing::warn!("no rows for a panel: {problem}");
                }
                if let Some(panel) = core.panel(&key) {
                    panel.has_asked(answer.is_ok());
                    // The user may have gone on.
                    if answer.is_ok() {
                        core.serve_panel(&key);
                    }
                }
            });
        }
        self.save_panel(key);
    }

    /// Everything arrives in the order in which the user has done it. That also goes for what waits until the
    /// panel is open there.
    fn tell_extension(&mut self, key: &PanelKey, door: &Door, number: u64, event: PanelEvent) {
        let Some(panel) = self.panel(key) else { return };
        if !panel.is_opened {
            return panel.early.push((number, event));
        }
        let key = key.clone();
        let work = door.ask::<IgnoredAny>(PANEL_EVENT, &event);
        self.begin(work, move |core, answer| {
            if let Some(panel) = core.panel(&key) {
                panel.answered(number, answer.map(drop));
                core.serve_panel(&key);
                core.leave_panels();
            }
        });
    }

    /// What the user has written into its fields, as long as nobody else has it.
    fn save_panel(&mut self, key: &PanelKey) {
        let Some(panel) = self.panels.iter().find(|panel| panel.key == *key) else {
            return;
        };
        let texts = &mut self.state.panels.texts;
        let written = panel.written();
        let known: Vec<_> = texts
            .extract_if(.., |it| it.channel == panel.channel)
            .collect();
        let is_new = known != written;
        texts.extend(written);
        texts.drain(..texts.len().saturating_sub(MOST_TEXTS));
        if is_new {
            self.state_news.note();
        }
    }

    /// Shows what's new in the panels that are open. Returns when something is due the next time.
    pub(super) fn show_panels(&mut self, now: Instant) -> Option<Instant> {
        let mut shown = Vec::new();
        for panel in self.panels.iter_mut().filter(|panel| panel.is_open) {
            if panel.news.take(now)
                && let Some(state) = panel.take_news()
            {
                shown.push(Show::Panel {
                    panel: panel.key.clone(),
                    state: Box::new(state),
                });
            }
        }
        shown.into_iter().for_each(|show| self.tell(show));
        self.panels.iter().filter_map(|panel| panel.due(now)).min()
    }

    // Pictures and drawings.

    /// One that an extension has drawn, in a conversation or in a panel.
    pub(super) fn picture(&self, session: &SessionKey, id: &str) -> Option<Arc<Picture>> {
        let mut talks = self.talks.iter().filter(|talk| talk.key == *session);
        let mut panels = self.panels.iter().filter(|it| it.key.session == *session);
        let in_talk = talks.find_map(|talk| talk.picture(id));
        in_talk.or_else(|| panels.find_map(|panel| panel.picture(id)))
    }

    /// Lets an extension draw something of a conversation, or takes what a tool has for the user.
    pub(super) fn draw(&mut self, session: &SessionKey, order: Order) {
        let Some(host) = self.hosts.iter().find(|host| host.id == session.host) else {
            return;
        };
        let work = make(host.link.clone(), session.clone(), order.subject.clone());
        let session = session.clone();
        self.spawn(work, move |core, sheet| {
            if let Some(talk) = core.talk(&session) {
                talk.drawn(&order, sheet);
            }
        });
    }
}

/// The error is for the user.
async fn make(link: Link, session: SessionKey, subject: Arc<Subject>) -> Result<Sheet, String> {
    let json = match &*subject {
        Subject::Code { language, code } => {
            let render = Render {
                channel: session.session.clone(),
                language: language.clone(),
                code: code.clone(),
            };
            let drawn = Door::new(link).ask::<Rendered>(RENDER, &render).await;
            let drawn = drawn.map_err(|problem| problem.to_string())?;
            match drawn.tree {
                Some(tree) => tree.get().to_owned(),
                // It doesn't want to draw this.
                None => return Ok(Sheet::default()),
            }
        }
        Subject::Details(json) => json.clone(),
        Subject::Far(read) => {
            let answer = link.read(read.params(session.chat())).await;
            contents::whole_text(&answer.map_err(|problem| problem.to_string())?)?
        }
    };
    // Its texts are checked, its code gets its colours, and its pictures are decoded.
    let made = blocking(move || drawings::make(&subject, &json)).await;
    made.unwrap_or_else(|| Err("This can't be drawn.".into()))
}
