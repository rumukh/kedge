//! The client's copy of what the host shows.

use std::collections::HashMap;

use ahp::reducers::{
    apply_action_to_automation, apply_action_to_chat, apply_action_to_root, apply_action_to_session,
};
use ahp_types::{
    actions::StateAction,
    common::{ROOT_RESOURCE_URI, Uri},
    state::{AutomationState, ChatState, RootState, SessionState, SnapshotState},
};

use crate::{
    automations::AUTOMATIONS,
    changes::Summary,
    client::Event,
    devices::{DEVICES, DevicesState},
    extension::{self, HostState},
    extensions::{self, EXTENSIONS, ExtensionsState, Panel, PanelState},
};

/// Brings somebody's copy of a chat up to date. AHP doesn't know all of these actions.
pub fn apply_to_chat(chat: &mut ChatState, action: &StateAction) {
    match Summary::from_action(action) {
        Some(summary) => _ = summary.put_into(chat),
        None => _ = apply_action_to_chat(chat, action),
    }
}

/// Every channel the client has subscribed to.
#[derive(Clone, Debug, Default)]
pub struct Mirror {
    pub root: Option<RootState>,
    pub host: Option<HostState>,
    pub devices: Option<DevicesState>,
    pub sessions: HashMap<Uri, SessionState>,
    pub chats: HashMap<Uri, ChatState>,
    pub extensions: Option<ExtensionsState>,
    pub panels: HashMap<Uri, PanelState>,
    pub automations: Option<AutomationState>,
}

impl Mirror {
    /// Pass every event in here, in the order in which they arrive.
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::State(snapshot) => {
                let channel = snapshot.resource.clone();
                match snapshot.state.clone() {
                    SnapshotState::Root(root) => self.root = Some(*root),
                    SnapshotState::Session(session) => {
                        self.sessions.insert(channel, *session);
                    }
                    SnapshotState::Chat(chat) => {
                        self.chats.insert(channel, *chat);
                    }
                    SnapshotState::Automations(state) => self.automations = Some(*state),
                    SnapshotState::Unknown(state) if channel == extension::HOST => {
                        self.host = serde_json::from_value(state).ok();
                    }
                    SnapshotState::Unknown(state) if channel == DEVICES => {
                        self.devices = serde_json::from_value(state).ok();
                    }
                    SnapshotState::Unknown(state) if channel == EXTENSIONS => {
                        let unreadable = |error| ExtensionsState {
                            problem: Some(format!("The host has sent something strange: {error}")),
                            ..ExtensionsState::default()
                        };
                        let state = serde_json::from_value(state);
                        self.extensions = Some(state.unwrap_or_else(unreadable));
                    }
                    SnapshotState::Unknown(state) if Panel::parse(&channel).is_some() => {
                        self.panels
                            .extend(extensions::read_panel(&state).map(|panel| (channel, panel)));
                    }
                    _ => {}
                }
            }
            Event::Changed(change) if change.rejection_reason.is_none() => {
                let (channel, action) = (&change.channel, &change.action);
                if let StateAction::SessionChatRemoved(gone) = action {
                    self.chats.remove(&gone.chat);
                }
                if let Some(chat) = self.chats.get_mut(channel) {
                    apply_to_chat(chat, action);
                } else if let Some(session) = self.sessions.get_mut(channel) {
                    apply_action_to_session(session, action);
                } else if channel == extension::HOST {
                    self.host = HostState::from_action(action).or(self.host.take());
                } else if channel == DEVICES {
                    self.devices = DevicesState::from_action(action).or(self.devices.take());
                } else if channel == EXTENSIONS {
                    let new = ExtensionsState::from_action(action);
                    self.extensions = new.or(self.extensions.take());
                } else if let Some(panel) = self.panels.get_mut(channel) {
                    if let Some(new) = extensions::panel_from_action(action) {
                        *panel = new;
                    }
                } else if channel == ROOT_RESOURCE_URI
                    && let Some(root) = &mut self.root
                {
                    apply_action_to_root(root, action);
                } else if channel == AUTOMATIONS
                    && let Some(automations) = &mut self.automations
                {
                    apply_action_to_automation(automations, action);
                }
            }
            Event::Gone(channel) => {
                self.sessions.remove(channel);
                self.chats.remove(channel);
                self.panels.remove(channel);
                if channel == DEVICES {
                    self.devices = None;
                }
            }
            Event::SessionRemoved(session) => {
                let is_there = |channel: &Uri| {
                    let panel = Panel::parse(channel);
                    panel.is_none_or(|panel| !session.ends_with(&format!(":/{}", panel.session)))
                };
                self.panels.retain(|channel, _| is_there(channel));
                let session = self.sessions.remove(session);
                for chat in session.into_iter().flat_map(|it| it.chats) {
                    self.chats.remove(&chat.resource);
                }
            }
            _ => {}
        }
    }
}
