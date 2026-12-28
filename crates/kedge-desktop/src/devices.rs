//! The devices whose sessions the user can work with from here.
//!
//! The list is in Kedge's folder, and `kedge` changes it, too. So the app looks at it now and then.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use kedge_link::remote::{
    address::Address,
    known::{Device, Known},
};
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
/// that `kedge pair` shows. The error is for the user.
pub fn addresses(text: &str) -> Result<Vec<Address>, String> {
    let text = text.trim();
    let text = text.strip_prefix("kedge pair").unwrap_or(text);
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

    use kedge_link::{devices::Rights, remote::key::DeviceKey};
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;

    #[test]
    fn an_address_can_come_with_its_command() {
        let found = |text: &str| {
            let found = addresses(text)?;
            Ok::<_, String>(found.iter().map(Address::to_string).collect::<Vec<_>>())
        };
        assert_eq!(found(" 192.168.1.20 ").unwrap(), ["192.168.1.20"]);
        assert_eq!(found("kedge pair 192.168.1.20").unwrap(), ["192.168.1.20"]);
        assert_eq!(
            found("192.168.1.20, 100.64.0.9:7400 server").unwrap(),
            ["192.168.1.20", "100.64.0.9:7400", "server"]
        );
        // That's a good name for a server.
        assert_eq!(found("kedge").unwrap(), ["kedge"]);
        assert!(found("kedge pair").is_err());
        assert!(plain(&found("http://server").unwrap_err()).contains("isn't an address"));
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
