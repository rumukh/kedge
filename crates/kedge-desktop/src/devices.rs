//! The devices whose sessions the user can work with from here.
//!
//! The list is in Kedge's folder, and `kedge` changes it, too. So the app looks at it now and then.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use kedge_link::remote::known::{Device, Known};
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
