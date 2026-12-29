//! The next step to the latest release, as a button. It's in the settings for this computer, and on
//! the page about other devices for each of them.

use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, EventEmitter,
    component::{
        Disableable as _,
        button::{Button, ButtonVariants as _},
    },
};

use super::{
    hosts::{Changed, Hosts},
    next::Here,
};
use crate::{
    devices::plain,
    host::News,
    key::HostId,
    update::{Progress, Step, Updater},
};

/// Another device has changed to the latest release, or there was a problem. That takes a while, so
/// the user may be somewhere else by now.
pub struct Updated {
    pub host: HostId,
    pub problem: Option<String>,
}

impl EventEmitter<Updated> for Hosts {}

impl Hosts {
    fn updater(&self, id: &HostId, cx: &App) -> Option<Updater> {
        let host = self.get(id);
        match host.place() {
            Some(name) => Some(Updater::There(host.link.clone(), name.to_owned())),
            None => {
                let here = cx.try_global::<Here>()?;
                Some(Updater::Here(here.versioned.updater()))
            }
        }
    }

    /// What a page has found out some time ago may not be true any more.
    pub fn forget_latest(&mut self) {
        let ids: Vec<HostId> = self.iter().map(|host| host.id.clone()).collect();
        for id in ids {
            let update = &mut self.get_mut(&id).update;
            if !update.is_under_way() {
                *update = Progress::default();
            }
        }
    }

    /// Looks for the latest release for a host, or gets it, whichever comes next.
    pub fn go_on_updating(&mut self, id: &HostId, cx: &mut Context<Self>) {
        let before = self.get(id).update.clone();
        let updater = self.updater(id, cx).filter(|_| !before.is_under_way());
        let Some(updater) = updater else { return };
        let wanted = before.next().cloned();
        let is_change = wanted.is_some();
        let step = wanted.clone().map_or(Step::Looking, Step::Getting);
        self.set_progress(
            id,
            Progress {
                step,
                problem: None,
            },
            cx,
        );

        let link = self.here().link.clone();
        let work = async move { link.with_tokio(updater.go_on(wanted)).await };
        let work = cx.background_spawn(work);
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            let (step, problem) = match work.await {
                Ok(step) => (step, None),
                Err(problem) => (before.step, Some(plain(&problem))),
            };
            let _ = this.update(cx, |this, cx| {
                let progress = Progress {
                    step,
                    problem: problem.clone(),
                };
                this.set_progress(&id, progress, cx);
                // This computer gets another window, and that says it.
                if is_change && !id.is_here() {
                    cx.emit(Updated { host: id, problem });
                }
            });
        })
        .detach();
    }

    fn set_progress(&mut self, id: &HostId, progress: Progress, cx: &mut Context<Self>) {
        self.get_mut(id).update = progress;
        let (host, news) = (id.clone(), News::About);
        cx.emit(Changed { host, news });
    }
}

/// `None` if there's nothing left to do.
pub fn button(
    hosts: &Entity<Hosts>,
    id: &HostId,
    name: impl Into<ElementId>,
    cx: &App,
) -> Option<Button> {
    let progress = &hosts.read(cx).get(id).update;
    let button = Button::new(name).label(progress.label()?).outline();
    let button = match progress.next() {
        Some(_) => button.primary(),
        None => button.disabled(progress.is_under_way()),
    };
    let (hosts, id) = (hosts.clone(), id.clone());
    Some(button.on_click(move |_, _, cx| {
        hosts.update(cx, |hosts, cx| hosts.go_on_updating(&id, cx));
    }))
}
