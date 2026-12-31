//! The devices whose sessions the user can work with from here.
//!
//! The list is in Sepulkit's folder, and `sepulkit` changes it, too. So the app looks at it now and then.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use ahp_types::common::Uri;
use sepulkit_link::{
    devices::{TakenBack, TakenBackIn},
    remote::{
        address::Address,
        known::{Device, Known},
    },
};
use sepulkit_transcript::safe;
use tokio::{sync::mpsc::UnboundedSender, task::spawn_blocking, time::sleep};

use crate::key::HostId;

/// Somebody who has just paired a device wants to see it. A look only asks when the file was
/// changed.
const LOOK: Duration = Duration::from_secs(1);

/// Tells which devices there are, whenever that's another list than before. Also takes care that the
/// app forgets the sessions of all others.
pub async fn watch(
    known: Known,
    mut last: Option<Vec<Device>>,
    memories: PathBuf,
    news: UnboundedSender<Vec<Device>>,
) {
    if let Some(devices) = last.clone() {
        let _ = spawn_blocking(move || clean_up(&memories, &devices)).await;
    }
    let mut stamp = None;
    while !news.is_closed() {
        let look = {
            let known = known.clone();
            move || {
                // In this order, nothing gets lost that happens in between.
                let now = Some(known.stamp());
                (now != stamp).then(|| (now, known.list()))
            }
        };
        if let Ok(Some((now, list))) = spawn_blocking(look).await {
            stamp = now;
            match list {
                Ok(list) if last.as_ref() != Some(&list) => {
                    last = Some(list.clone());
                    let _ = news.send(list);
                }
                Ok(_) => {}
                Err(error) => tracing::warn!("can't read the list of devices: {error}"),
            }
        }
        sleep(LOOK).await;
    }
}

/// What the user has entered to find another device: one address or several, or all of the command
/// that `sepulkit pair` shows. The error is for the user.
pub fn addresses(text: &str) -> Result<Vec<Address>, String> {
    let text = text.trim();
    let text = text.strip_prefix("sepulkit pair").unwrap_or(text);
    let words = text.split(|it: char| it.is_whitespace() || it == ',');
    let words = words.filter(|word| !word.is_empty());
    let found = words
        .map(str::parse)
        .collect::<Result<Vec<Address>, String>>()?;
    match found.is_empty() {
        true => Err("Enter the address that the other device shows.".into()),
        false => Ok(found),
    }
}

/// Texts that are also for the command line have marks around commands.
pub fn plain(text: &str) -> String {
    text.replace('`', "")
}

/// What had to end because a device may do less than before.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ended {
    pub sessions: Vec<EndedIn>,
    /// What else there's to say about it.
    pub others: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EndedIn {
    pub session: Uri,
    pub title: String,
    pub what: String,
}

impl From<&TakenBack> for Ended {
    fn from(taken: &TakenBack) -> Self {
        let sessions = taken.sessions.iter().map(|it| EndedIn {
            session: it.session.clone(),
            // The device may have chosen it.
            title: safe::line(&it.title),
            what: what_has_ended(it),
        });
        let sessions: Vec<_> = sessions.collect();
        let has_change = taken.change.is_some() || taken.update;
        let has_others = taken.sign_in || has_change || taken.busy > 0;
        let nothing = sessions.is_empty() && taken.automations.is_empty() && !has_others;
        let sign_in = "Its attempt to sign in to GitHub is over.";
        let update = "Sepulkit doesn't get its latest release any more.";
        let change = taken.change.as_deref().map(|version| {
            let version = safe::line(version);
            format!("Sepulkit doesn't change to the version {version} any more.")
        });
        let late = match taken.busy {
            0 => None,
            1 => Some(
                "One session is busy at the moment. If the device has started something in there, \
                 that ends as soon as the session gets to it."
                    .to_owned(),
            ),
            busy => Some(format!(
                "{busy} sessions are busy at the moment. If the device has started something in \
                 there, that ends as soon as they get to it."
            )),
        };
        let others = [
            nothing.then(|| "Nothing of it was running or waiting.".to_owned()),
            taken.sign_in.then(|| sign_in.to_owned()),
            change,
            taken.update.then(|| update.to_owned()),
        ];
        let automations = taken.automations.iter().map(|title| {
            let title = safe::line(title);
            format!("The automation \"{title}\" doesn't run by itself any more.")
        });
        let others = others.into_iter().flatten().chain(automations).chain(late);
        Self {
            sessions,
            others: others.collect(),
        }
    }
}

fn what_has_ended(it: &TakenBackIn) -> String {
    let count = |count: u32, one: &str, more: &str| match count {
        0 => None,
        1 => Some(one.to_owned()),
        count => Some(format!("{count} {more}")),
    };
    let what = [
        it.turn.then(|| "the agent was stopped".to_owned()),
        count(
            it.prompts,
            "a waiting prompt was removed",
            "waiting prompts were removed",
        ),
        count(
            it.approvals,
            "a command that it had approved was stopped",
            "commands that it had approved were stopped",
        ),
        count(
            it.background,
            "a command in the background was stopped",
            "commands in the background were stopped",
        ),
        it.change.as_deref().map(|version| {
            let version = safe::line(version);
            format!("Sepulkit doesn't change to its version {version}")
        }),
    ];
    let what: Vec<String> = what.into_iter().flatten().collect();
    what.join(", ")
}

/// Forgets the sessions of devices that aren't in the list any more. Blocks.
fn clean_up(memories: &Path, devices: &[Device]) {
    let known: Vec<String> = devices
        .iter()
        .map(|device| HostId::of(&device.id()).file_name())
        .collect();
    for entry in fs::read_dir(memories).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        if !known.iter().any(|known| *known == *name) {
            let _ = fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::slice;

    use sepulkit_link::{devices::Rights, remote::key::DeviceKey};
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;

    #[test]
    fn an_address_can_come_with_its_command() {
        let found = |text: &str| {
            let found = addresses(text)?;
            Ok::<_, String>(found.iter().map(Address::to_string).collect::<Vec<_>>())
        };
        assert_eq!(found(" 192.168.1.20 ").unwrap(), ["192.168.1.20"]);
        assert_eq!(
            found("sepulkit pair 192.168.1.20").unwrap(),
            ["192.168.1.20"]
        );
        assert_eq!(
            found("192.168.1.20, 100.64.0.9:7400 server").unwrap(),
            ["192.168.1.20", "100.64.0.9:7400", "server"]
        );
        // That's a good name for a server.
        assert_eq!(found("sepulkit").unwrap(), ["sepulkit"]);
        assert!(found("sepulkit pair").is_err());
        assert!(plain(&found("http://server").unwrap_err()).contains("isn't an address"));
    }

    #[test]
    fn whoever_locks_a_device_out_sees_what_has_ended() {
        let mut taken = TakenBack::default();
        let others = |taken: &TakenBack| Ended::from(taken).others.join(" ");
        assert_eq!(others(&taken), "Nothing of it was running or waiting.");
        taken.busy = 2;
        assert!(others(&taken).starts_with("2 sessions are busy at the moment. If the device"));
        taken.busy = 0;
        taken.change = Some("0.2.0".into());
        assert_eq!(
            others(&taken),
            "Sepulkit doesn't change to the version 0.2.0 any more."
        );
        taken.change = None;
        taken.update = true;
        assert_eq!(
            others(&taken),
            "Sepulkit doesn't get its latest release any more."
        );
        taken.update = false;
        taken.automations = vec!["New issues".into()];
        assert_eq!(
            others(&taken),
            "The automation \"New issues\" doesn't run by itself any more."
        );
        taken.automations.clear();
        let session = |title: &str, turn, prompts, approvals| TakenBackIn {
            session: "ahp-session:/a".into(),
            title: title.into(),
            turn,
            prompts,
            approvals,
            background: prompts,
            change: turn.then(|| "0.2.0".into()),
        };
        taken.sessions = vec![
            session("Fix it", true, 2, 0),
            session("Two\nlines", false, 1, 1),
        ];
        let ended = Ended::from(&taken);
        let lines = ended.sessions.iter();
        let lines: Vec<_> = lines.map(|it| (&*it.title, &*it.what)).collect();
        let second = "a waiting prompt was removed, a command that it had approved was stopped, \
                      a command in the background was stopped";
        assert_eq!(
            lines,
            [
                (
                    "Fix it",
                    "the agent was stopped, 2 waiting prompts were removed, \
                     2 commands in the background were stopped, \
                     Sepulkit doesn't change to its version 0.2.0"
                ),
                ("Two ⏎ lines", second),
            ]
        );
        assert!(ended.others.is_empty());
    }

    #[tokio::test]
    async fn whoever_pairs_a_device_sees_it_soon() {
        let folder = tempfile::tempdir().unwrap();
        let known = Known::new(folder.path());
        let key = DeviceKey::load(folder.path()).unwrap().public();
        let device = Device {
            name: "server".into(),
            key,
            rights: Rights::Full,
            addresses: Vec::new(),
            last_seen: None,
        };
        let (news, mut heard) = unbounded_channel();
        let memories = folder.path().join("devices");
        let nothing = Some(Vec::new());
        tokio::spawn(watch(known.clone(), nothing, memories.clone(), news));
        known.add(device.clone()).unwrap();
        assert_eq!(
            heard.recv().await.as_deref(),
            Some(slice::from_ref(&device))
        );
        known.rename(&device.id(), "attic").unwrap();
        let renamed = heard.recv().await.unwrap();
        assert_eq!(renamed[0].name, "attic");

        fs::create_dir(&memories).unwrap();
        let kept = memories.join(format!("{}.json", HostId::of(&device.id()).file_name()));
        let old = memories.join("old.json");
        for path in [&kept, &old] {
            fs::write(path, "{}").unwrap();
        }
        clean_up(&memories, &renamed);
        assert!(kept.exists() && !old.exists());
    }
}
