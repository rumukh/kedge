//! The channels that belong to no session: AHP's root channel, and Sepulkit's own ones about the host,
//! about other devices, about extensions and about what needs the user.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ahp_types::{
    actions::{RootActiveSessionsChangedAction, RootAgentsChangedAction, StateAction},
    common::ROOT_RESOURCE_URI,
    state::{AgentInfo, RootState, Snapshot, SnapshotState},
};
use sepulkit_link::{
    attention::{ATTENTION, Attention},
    devices::{DEVICES, DevicesState, Rights},
    extension::{self, HostState, SignIn},
    extensions::{EXTENSIONS, ExtensionsState, Listed, Suggested},
};

use crate::hub::{ConnectionId, Hub, Place};

/// A state with its channel. Whoever holds its lock is the channel's owner.
struct Shared<T> {
    channel: &'static str,
    state: Mutex<T>,
}

impl<T: Clone + PartialEq> Shared<T> {
    fn new(channel: &'static str, state: T) -> Self {
        Self {
            channel,
            state: Mutex::new(state),
        }
    }

    fn lock(&self) -> MutexGuard<'_, T> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(
        &self,
        hub: &Hub,
        change: impl FnOnce(&mut T),
        action: impl FnOnce(&T) -> StateAction,
    ) {
        let mut state = self.lock();
        let before = state.clone();
        change(&mut state);
        if *state != before {
            hub.publish(self.channel, &action(&state), None);
        }
    }

    /// The same if those who only watch get to see something else.
    fn change_for(
        &self,
        hub: &Hub,
        change: impl FnOnce(&mut T),
        action: impl Fn(&T) -> StateAction,
        for_viewers: impl Fn(&T) -> T,
    ) {
        let mut state = self.lock();
        let before = state.clone();
        change(&mut state);
        if *state != before {
            let for_viewers = action(&for_viewers(&state));
            hub.publish_for(self.channel, &action(&state), &for_viewers);
        }
    }

    fn attach(
        &self,
        hub: &Arc<Hub>,
        connection: ConnectionId,
        show: impl FnOnce(T) -> SnapshotState,
    ) -> Option<(Snapshot, Place)> {
        let state = self.lock();
        let place = hub.attach(connection, self.channel)?;
        let snapshot = Snapshot {
            resource: self.channel.into(),
            state: show(state.clone()),
            from_seq: i64::try_from(place.number).unwrap_or(i64::MAX),
        };
        Some((snapshot, place))
    }
}

pub struct Root(Shared<RootState>);

impl Root {
    pub fn new(agent: AgentInfo, sessions: usize) -> Self {
        let state = RootState {
            agents: vec![agent],
            active_sessions: i64::try_from(sessions).ok(),
            terminals: None,
            config: None,
            meta: None,
        };
        Self(Shared::new(ROOT_RESOURCE_URI, state))
    }

    pub fn attach(&self, hub: &Arc<Hub>, connection: ConnectionId) -> Option<(Snapshot, Place)> {
        let show = |state| SnapshotState::Root(Box::new(state));
        self.0.attach(hub, connection, show)
    }

    /// Several things may change at once, so everyone looks at them only when nobody else is
    /// telling.
    pub fn set_agent(&self, hub: &Hub, agent: impl FnOnce() -> AgentInfo) {
        self.0.change(
            hub,
            |state| state.agents = vec![agent()],
            |state| {
                StateAction::RootAgentsChanged(RootAgentsChangedAction {
                    agents: state.agents.clone(),
                })
            },
        );
    }

    /// One session more or less.
    pub fn count_sessions(&self, hub: &Hub, more: i64) {
        self.0.change(
            hub,
            |state| *state.active_sessions.get_or_insert_default() += more,
            |state| {
                StateAction::RootActiveSessionsChanged(RootActiveSessionsChangedAction {
                    active_sessions: state.active_sessions.unwrap_or_default(),
                })
            },
        );
    }
}

pub struct About(Shared<HostState>);

impl About {
    pub fn new(state: HostState) -> Self {
        Self(Shared::new(extension::HOST, state))
    }

    pub fn get(&self) -> HostState {
        self.0.lock().clone()
    }

    pub fn attach(
        &self,
        hub: &Arc<Hub>,
        connection: ConnectionId,
        rights: Rights,
    ) -> Option<(Snapshot, Place)> {
        let show = |state: HostState| {
            let state = match rights {
                Rights::Full => state,
                Rights::ViewOnly => state.for_viewers(),
            };
            let state = serde_json::to_value(state).unwrap_or_default();
            SnapshotState::Unknown(state)
        };
        self.0.attach(hub, connection, show)
    }

    pub fn set_sign_in(&self, hub: &Hub, sign_in: SignIn) {
        self.change(hub, |state| state.sign_in = sign_in);
    }

    pub fn set_preparing(&self, hub: &Hub, preparing: Option<String>) {
        self.change(hub, |state| state.preparing = preparing);
    }

    pub fn change(&self, hub: &Hub, change: impl FnOnce(&mut HostState)) {
        let action = HostState::changed;
        self.0
            .change_for(hub, change, action, HostState::for_viewers);
    }
}

pub struct AboutDevices(Shared<DevicesState>);

impl AboutDevices {
    pub fn new(state: DevicesState) -> Self {
        Self(Shared::new(DEVICES, state))
    }

    pub fn get(&self) -> DevicesState {
        self.0.lock().clone()
    }

    pub fn attach(&self, hub: &Arc<Hub>, connection: ConnectionId) -> Option<(Snapshot, Place)> {
        let show = |state: DevicesState| {
            let state = serde_json::to_value(state).unwrap_or_default();
            SnapshotState::Unknown(state)
        };
        self.0.attach(hub, connection, show)
    }

    pub fn change(&self, hub: &Hub, change: impl FnOnce(&mut DevicesState)) {
        self.0.change(hub, change, DevicesState::changed);
    }
}

/// What clients know about extensions.
pub struct Shown(Shared<ExtensionsState>);

impl Shown {
    pub fn new(state: ExtensionsState) -> Self {
        Self(Shared::new(EXTENSIONS, state))
    }

    pub fn attach(&self, hub: &Arc<Hub>, connection: ConnectionId) -> Option<(Snapshot, Place)> {
        let show = |state: ExtensionsState| {
            let state = serde_json::to_value(state).unwrap_or_default();
            SnapshotState::Unknown(state)
        };
        self.0.attach(hub, connection, show)
    }

    /// Several things may change at once, so everyone looks at the list only when nobody else is
    /// telling.
    pub fn update(&self, hub: &Hub, list: impl FnOnce() -> Vec<Listed>) {
        let change = |state: &mut ExtensionsState| state.extensions = list();
        self.0.change(hub, change, ExtensionsState::changed);
    }

    pub fn suggest(&self, hub: &Hub, suggested: &Suggested) {
        let _owner = self.0.lock();
        hub.publish(EXTENSIONS, &suggested.action(), None);
    }
}

/// What needs the user. Only the newest state counts, so nobody gets an older one, also not after a
/// break.
pub struct Needs(Shared<Attention>);

impl Needs {
    pub fn new(state: Attention) -> Self {
        Self(Shared::new(ATTENTION, state))
    }

    pub fn attach(&self, hub: &Arc<Hub>, connection: ConnectionId) -> Option<(Snapshot, Place)> {
        let show = |state: Attention| {
            let state = serde_json::to_value(state).unwrap_or_default();
            SnapshotState::Unknown(state)
        };
        self.0.attach(hub, connection, show)
    }

    pub fn catch_up(&self, hub: &Hub, connection: ConnectionId) {
        let state = self.0.lock();
        hub.catch_up(connection, ATTENTION, &state.changed());
    }

    pub fn set(&self, hub: &Hub, new: Attention) {
        let mut state = self.0.lock();
        if *state != new {
            *state = new;
            hub.publish_state(ATTENTION, &state.changed());
        }
    }
}
