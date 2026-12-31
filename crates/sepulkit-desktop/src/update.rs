//! The way to the latest release of Sepulkit, for this computer and for other devices.

use sepulkit_link::versions::{LatestRelease, no_update};
#[cfg(feature = "view")]
use sepulkit_supervisor::update::{self as own, How};
use sepulkit_transcript::safe;

use crate::{host::Host, link::Link, words};

/// Who looks for the release and gets it.
#[derive(Clone)]
pub enum Updater {
    /// `sepulkit` on this computer. It works without a host.
    #[cfg(feature = "view")]
    Here(own::Updater),
    /// The host of the device with this name. It does the same over there.
    There(Link, String),
}

/// How far a host is. The window only looks for a release if the user wants that, because it's on
/// the internet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Step {
    #[default]
    Unknown,
    Looking,
    Known(LatestRelease),
    /// It's on its way to the device.
    Getting(LatestRelease),
    /// It takes over as soon as the agents have come to rest.
    Coming(LatestRelease),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub step: Step,
    /// Why the last step didn't work, for the user.
    pub problem: Option<String>,
}

impl Updater {
    /// Looks for the latest release. If somebody knows it already, this gets it and lets it take
    /// over. Returns how far that is then. The error is for the user.
    ///
    /// Here, it doesn't wait for the end, because this app changes as well.
    pub async fn go_on(&self, latest: Option<LatestRelease>) -> Result<Step, String> {
        match (self, latest) {
            #[cfg(feature = "view")]
            (Self::Here(sepulkit), None) => sepulkit.look().await.map(Step::Known),
            #[cfg(feature = "view")]
            (Self::Here(sepulkit), Some(latest)) => {
                sepulkit.change(&How::default()).await?;
                Ok(Step::Coming(latest))
            }
            (Self::There(link, name), None) => {
                let latest = link.look_for_update().await;
                let latest = latest.map_err(|failure| no_update(&failure, name))?;
                Ok(Step::Known(LatestRelease {
                    // Another device has written this.
                    number: safe::line(&latest.number),
                    about: latest.about.as_deref().map(safe::line),
                    ..latest
                }))
            }
            (Self::There(link, name), Some(latest)) => {
                let updated = link.update_sepulkit().await;
                let updated = updated.map_err(|failure| no_update(&failure, name))?;
                Ok(Step::Known(LatestRelease {
                    number: safe::line(&updated.version),
                    is_new: false,
                    ..latest
                }))
            }
        }
    }
}

impl Progress {
    /// The release that the user can change to now.
    pub fn next(&self) -> Option<&LatestRelease> {
        match &self.step {
            Step::Known(latest) if latest.is_new => Some(latest),
            _ => None,
        }
    }

    /// Whether the host is still busy with that.
    pub fn is_under_way(&self) -> bool {
        matches!(
            self.step,
            Step::Looking | Step::Getting(_) | Step::Coming(_)
        )
    }

    /// What the button for the next step says. `None` if there's nothing left to do.
    pub fn label(&self) -> Option<String> {
        Some(match &self.step {
            Step::Unknown => "Look for a new version".into(),
            Step::Looking => "Looking…".into(),
            Step::Known(latest) if latest.is_new => format!("Change to {}", latest.number),
            Step::Known(_) => "Look again".into(),
            Step::Getting(_) => "One moment…".into(),
            Step::Coming(_) => return None,
        })
    }

    /// What there's to say about the release.
    pub fn text(&self, host: &Host) -> Option<String> {
        let about = host.about.as_ref();
        let change = about.and_then(|about| about.change.as_ref());
        let waits = |number: &String| {
            change.is_some_and(|change| change.to == *number && change.waiting.is_some())
        };
        let whose = match host.device {
            Some(_) => "its",
            None => "your",
        };
        Some(match &self.step {
            Step::Unknown | Step::Looking => return None,
            Step::Known(latest) if !latest.is_new => {
                format!("Version {} is the latest one.", latest.number)
            }
            Step::Known(latest) => {
                let about = latest.about.as_deref().map(words::sentence);
                let about = about.map(|about| format!(" {about}"));
                let about = about.unwrap_or_default();
                format!("Version {} is there.{about}", latest.number)
            }
            Step::Getting(latest) if !waits(&latest.number) => {
                format!("Getting version {}.", latest.number)
            }
            Step::Getting(latest) | Step::Coming(latest) => format!(
                "Version {} comes as soon as {whose} agents have finished what they're doing.",
                latest.number
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        host::Device,
        key::HostId,
        link::{Link, Update},
    };

    #[test]
    fn a_device_says_how_far_it_is() {
        let device = Device::unknown();
        let mut host = Host::there(HostId::nobody(), Link::to_nowhere(), device);
        let mut tell = |step: Step, change: Value| {
            let about = json!({
                "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
                "signIn": { "state": "unknown" }, "trustedFolders": [], "change": change,
            });
            host.take(Update::About(serde_json::from_value(about).unwrap()));
            host.update.step = step;
            host.update.text(&host).unwrap_or_default()
        };
        let latest = |is_new| LatestRelease {
            current: Some("0.1.0".into()),
            number: "0.2.0".into(),
            about: Some("A clock".into()),
            is_new,
        };
        assert_eq!(tell(Step::Looking, Value::Null), "");
        let old = tell(Step::Known(latest(false)), Value::Null);
        assert_eq!(old, "Version 0.2.0 is the latest one.");
        let new = tell(Step::Known(latest(true)), Value::Null);
        assert_eq!(new, "Version 0.2.0 is there. A clock.");
        let getting = Step::Getting(latest(true));
        assert_eq!(tell(getting.clone(), Value::Null), "Getting version 0.2.0.");
        let mut change = json!({ "id": "018f0000-0000-7000-8000-000000000001", "to": "0.2.0" });
        assert_eq!(
            tell(getting.clone(), change.clone()),
            "Getting version 0.2.0."
        );
        change["waiting"] = json!({ "commands": [] });
        let waits = "Version 0.2.0 comes as soon as its agents have finished what they're doing.";
        assert_eq!(tell(getting.clone(), change.clone()), waits);
        // Somebody there wants another one before that.
        change["to"] = json!("own");
        assert_eq!(tell(getting, change), "Getting version 0.2.0.");
    }

    #[test]
    fn a_version_that_doesnt_come_after_all_isnt_waited_for() {
        let mut host = Host::new(HostId::here(), Link::to_nowhere());
        let about = |change: Value| {
            let about = json!({
                "instance": "018f0000-0000-7000-8000-000000000000", "version": "1", "process": 1,
                "signIn": { "state": "unknown" }, "trustedFolders": [], "change": change,
            });
            Update::About(serde_json::from_value(about).unwrap())
        };
        let latest = LatestRelease {
            current: None,
            number: "0.2.0".into(),
            about: None,
            is_new: true,
        };
        host.update.step = Step::Coming(latest);
        let change = json!({ "id": "018f0000-0000-7000-8000-000000000001", "to": "0.2.0" });
        host.take(about(change));
        assert!(host.update.is_under_way());
        host.take(about(Value::Null));
        assert_eq!(host.update, Progress::default());
    }
}
