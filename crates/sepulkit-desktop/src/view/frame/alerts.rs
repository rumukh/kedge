//! Notifications of Windows. They only come when the user isn't looking, and they lead to the
//! session.

use std::time::Duration;

use gpui_kit::{Context, SystemNotification, Window, component::WindowExt as _};

use super::Frame;
use crate::{
    automations,
    key::SessionKey,
    message,
    sessions::{Moment, State},
    view::{IsTest, come_to_front},
};

/// Only what's still so after this time is worth a notification. The next prompt may have been
/// waiting, so the agent goes on, or the user may just have left or come back.
const PATIENCE: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub key: SessionKey,
    pub title: String,
    pub text: String,
    moment: Moment,
}

impl Alert {
    fn tag(&self) -> String {
        format!("{} {}", self.key.host.name(), self.key.session)
    }
}

impl Frame {
    /// The notifications that Windows is showing.
    pub fn alerts(&self) -> &[Alert] {
        &self.alerts
    }

    /// Goes to the session when the user clicks on a notification.
    pub(super) fn listen_to_alerts(window: &Window, cx: &mut Context<Self>) {
        if cx.global::<IsTest>().0 {
            return;
        }
        let (this, window) = (cx.weak_entity(), window.window_handle());
        cx.on_system_notification_response(move |response, cx| {
            let _ = window.update(cx, |_, window, cx| {
                come_to_front(window, cx);
                let _ = this.update(cx, |this, cx| {
                    let mut alerts = this.alerts.iter();
                    let alert = alerts.find(|alert| alert.tag() == *response.tag);
                    if let Some(key) = alert.map(|alert| alert.key.clone()) {
                        window.close_all_dialogs(cx);
                        this.open(key, window, cx);
                    }
                });
            });
        });
    }

    pub(super) fn heard_of(
        &mut self,
        key: SessionKey,
        moment: Moment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.moments.push_back((key, moment));
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // An agent can fail as soon as it works. Timers that start together end in any order, so
                // each of them stands for whatever has happened first.
                let Some((key, moment)) = this.moments.pop_front() else {
                    return;
                };
                if moment == Moment::Over {
                    // The user still hasn't seen what was there before an automation has begun.
                    let has_result = !this.is_only_an_automation(&key, cx);
                    let is_over = |alert: &Alert| has_result || alert.moment == Moment::Asks;
                    this.take_back(|alert| alert.key == key && is_over(alert), cx);
                } else if !window.is_window_active() && !this.is_coming {
                    // As long as nobody sees this window, another one says it.
                    this.alert(key, moment, window, cx);
                }
            });
        })
        .detach();
    }

    /// Whether an automation works there, or has found nothing to report.
    fn is_only_an_automation(&self, key: &SessionKey, cx: &Context<Self>) -> bool {
        let hosts = self.hosts.read(cx);
        let host = hosts.get(&key.host);
        match hosts.entry(key).map(|entry| entry.state) {
            Some(State::Works) => automations::works_in(host, &key.session),
            Some(State::New) => {
                automations::last_run(host, &key.session).is_some_and(|run| run.is_quiet)
            }
            _ => false,
        }
    }

    fn alert(
        &mut self,
        key: SessionKey,
        moment: Moment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hosts = self.hosts.read(cx);
        let Some(entry) = hosts.entry(&key) else {
            return;
        };
        let host = hosts.get(&key.host);
        let text = match (moment, entry.state) {
            (Moment::Asks, State::Asks) if host.can_change() => {
                "The agent needs your answer.".to_owned()
            }
            (Moment::Asks, State::Asks) => "The agent needs an answer.".to_owned(),
            (Moment::Failed, State::Failed) if !entry.is_read => {
                "The agent couldn't go on.".to_owned()
            }
            (Moment::Done, State::New) => {
                let run = automations::last_run(host, &key.session);
                if run.as_ref().is_some_and(|run| run.is_quiet) {
                    return;
                }
                // Only those that somebody has looked at are here.
                let chat = host.chat(&key.chat());
                let words = chat.and_then(message::last_words);
                let words = words.or_else(|| Some(run?.said));
                let words = words.filter(|words| !words.is_empty());
                words.unwrap_or_else(|| "The agent is done.".into())
            }
            // It isn't like that any more, or somebody has seen it.
            _ => return self.take_back(|alert| alert.key == key, cx),
        };
        // Windows cuts off the end of a long title.
        let title = match host.place() {
            Some(place) => format!("{place}: {}", entry.title),
            None => entry.title.clone(),
        };
        self.take_back(|alert| alert.key == key, cx);
        let alert = Alert {
            key,
            title,
            text,
            moment,
        };
        if !cx.global::<IsTest>().0 {
            cx.show_system_notification(SystemNotification {
                tag: alert.tag().into(),
                title: alert.title.clone().into(),
                body: alert.text.clone().into(),
                actions: Vec::new(),
            });
            if moment == Moment::Asks {
                window.request_attention();
            }
        }
        self.alerts.push(alert);
    }

    /// The user has seen these, or they aren't true any more.
    pub(super) fn take_back(&mut self, is_over: impl Fn(&Alert) -> bool, cx: &mut Context<Self>) {
        let over: Vec<Alert> = self.alerts.extract_if(.., |alert| is_over(alert)).collect();
        if cx.global::<IsTest>().0 {
            return;
        }
        for alert in over {
            cx.dismiss_system_notification(&alert.tag()).detach();
        }
    }
}
