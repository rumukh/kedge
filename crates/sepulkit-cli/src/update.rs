//! `sepulkit update`: from what's published to a running version.
//!
//! This only downloads. `sepulkit install` of the new version does all the rest, because that knows
//! best what it needs. If it's about another device, the host there starts this program.

use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
    pin::pin,
};

use reqwest::Client;
use sepulkit_link::{
    client::Event,
    extension::HOST,
    place::Place,
    versions::{LOOK_FOR_UPDATE, LatestRelease, UPDATE, UpdateSepulkit, Updated, no_update},
};
use sepulkit_supervisor::{
    by_hand,
    version::{Manifest, program},
};
use serde::Deserialize;
use serde_json::json;
use tokio::{process::Command, task::spawn_blocking};
use uuid::Uuid;

use crate::{
    args::Update,
    download::{self, Archive},
    install::{allow, is_later},
    link::{Link, Result, program},
    once::{line, print_json},
    screen::note,
    takeover::say,
    work::only_for_users,
};

/// Where all releases are.
const RELEASES: &str = "https://github.com/rumukh/sepulkit/releases";

/// Another place for the files of the latest one. Tests have their own.
const OTHER_PLACE: &str = "SEPULKIT_RELEASES";

/// What's in the latest release. Each one has a file with this name.
const LIST: &str = "latest.json";

/// What somebody has published. Earlier versions of Sepulkit read this, so it may only grow.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    number: String,
    about: Option<String>,
    /// For each system, such as `linux-x86_64`.
    archives: BTreeMap<String, Archive>,
}

pub async fn run(on: Option<&str>, wish: Update, json: bool) -> Result<()> {
    if wish.now {
        // It stops what others are doing.
        only_for_users()?;
    }
    if let Some(device) = on {
        return ask_for(device, wish, json).await;
    }
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let source = Source::new()?;
    let release = source.latest().await?;
    let number = &release.number;
    let current = current(place.clone()).await?;
    let has_it = |current: &Manifest| current.is_release && !is_later(number, &current.number);
    let is_new = !current.as_ref().is_some_and(has_it);
    if wish.check {
        let latest = LatestRelease {
            current: current.map(|current| current.name),
            number: number.clone(),
            about: release.about,
            is_new,
        };
        tell(&latest, "You have", json);
        return Ok(());
    }
    if !wish.anyway {
        if !is_new {
            let words = format!("You have the latest version already, Sepulkit {number}.");
            return say(number, "works", json, &words);
        }
        // Nobody should wait for a download that's of no use then.
        allow(number, &current.unwrap_or_default())
            .map_err(|reason| format!("{reason} `--anyway` installs it all the same."))?;
    }
    place.check()?;

    let system = format!("{}-{}", env::consts::OS, env::consts::ARCH);
    let archive = release.archives.get(&system);
    let archive = archive
        .ok_or_else(|| format!("There's no Sepulkit {number} for this computer ({system})."))?;
    let folder = tempfile::Builder::new().prefix("sepulkit-").tempdir();
    let folder = folder.map_err(|error| format!("Can't make a folder: {error}."))?;
    note(&format!(
        "Downloading Sepulkit {number} ({} MB).",
        archive.size.div_ceil(1_000_000)
    ));
    let unpacked = source.get(number, archive, folder.path()).await?;

    let mut install = Command::new(program::path(&unpacked, program::CLI));
    // It isn't in Sepulkit's folder, so it doesn't know which one that is.
    install.env("SEPULKIT_FOLDER", &place.folder);
    install.env("SEPULKIT_PIPE", &place.pipe).arg("install");
    for (is_wanted, argument) in [
        (wish.anyway, "--anyway"),
        (wish.now, "--now"),
        (wish.no_wait, "--no-wait"),
        (json, "--json"),
    ] {
        install.args(is_wanted.then_some(argument));
    }
    let status = install.status().await;
    let status = status.map_err(|error| format!("Sepulkit {number} doesn't start: {error}."))?;
    match status.code() {
        Some(0) => Ok(()),
        // It has said why.
        Some(1) => Err(String::new()),
        _ => Err(format!(
            "Sepulkit {number} isn't installed. It has ended with {status}."
        )),
    }
}

fn tell(latest: &LatestRelease, who_has: &str, json: bool) {
    let number = &latest.number;
    if json {
        print_json(latest);
    } else if latest.is_new {
        let about = latest.about.iter().map(|about| format!(" {about}"));
        let about: String = about.collect();
        line(&format!("Sepulkit {number} is there.{about}"));
        line(&format!("`{} update` changes to it.", program()));
    } else {
        line(&format!("{who_has} the latest version, Sepulkit {number}."));
    }
}

/// The same on another device.
async fn ask_for(device: &str, wish: Update, json: bool) -> Result<()> {
    let mut link = Link::connect(Some(device)).await?;
    let device = link.there().unwrap_or(device).to_owned();
    let look = link.try_to::<LatestRelease>(LOOK_FOR_UPDATE, json!({ "channel": HOST }));
    let latest = look
        .await?
        .map_err(|failure| no_update(&failure, &device))?;
    if wish.check {
        tell(&latest, &format!("{device} has"), json);
        return Ok(());
    }
    let number = &latest.number;
    if !latest.is_new && !wish.anyway {
        let words = format!("{device} has the latest version already, Sepulkit {number}.");
        return say(number, "works", json, &words);
    }

    note(&format!(
        "{device} gets Sepulkit {number} now, and changes to it. That goes on whatever happens here."
    ));
    let id = Uuid::now_v7();
    let params = UpdateSepulkit {
        channel: HOST.into(),
        id,
        anyway: wish.anyway,
        at_once: wish.now,
    };
    let client = link.client();
    let mut updated = pin!(client.request::<Updated>(UPDATE, params));
    let mut step = None;
    let updated = loop {
        let change = link.host().change.as_ref().filter(|change| change.id == id);
        if let Some(change) = change {
            if wish.no_wait {
                let words = format!("{device} changes to it now.");
                return say(&change.to, "requested", json, &words);
            }
            let is_waiting = change.waiting.is_some();
            if step.replace(is_waiting) != Some(is_waiting) {
                note(&match is_waiting {
                    false => "Looking whether it works there...".into(),
                    true => format!(
                        "The agents there finish what they're doing. If that takes too long, `{} \
                         versions interrupt` ends it.",
                        program()
                    ),
                });
            }
        }
        tokio::select! {
            // What happened before the answer comes first, so it's known which version answers.
            biased;
            event = link.next() => {
                let Some(event) = event? else { continue };
                let about = link.describe_connection(&event);
                match (event, step) {
                    // That's what a change looks like from here.
                    (Event::Lost { .. }, Some(_)) => note("Changing..."),
                    (Event::Connected { .. }, Some(_)) => {}
                    _ => about.iter().for_each(|about| note(about)),
                }
            }
            updated = &mut updated => {
                break updated.map_err(|failure| no_update(&failure, &device))?;
            }
        }
    };
    let running = link.host().running.as_ref();
    let probation = match running.is_some_and(|running| running.is_on_probation) {
        true => " It's on probation for a moment: if it fails, the last one comes back.",
        false => "",
    };
    let version = &updated.version;
    let words = format!("Sepulkit on {device} is the version {version} now.{probation}");
    say(version, "works", json, &words)
}

/// What counts at the moment, whether it runs or not. `None` if there's nothing yet.
async fn current(place: Place) -> Result<Option<Manifest>> {
    let listed = spawn_blocking(move || by_hand::list(&place)).await;
    let listed = listed.map_err(|error| error.to_string())?;
    let (_, listed) = listed.map_err(|error| format!("Can't read the versions: {error}."))?;
    let mut listed = listed.into_iter();
    let current = listed.find(|it| it.is_current);
    Ok(current.map(|current| Manifest {
        name: current.version.name,
        ..current.about
    }))
}

/// Where releases come from.
struct Source {
    client: Client,
    other: Option<String>,
}

impl Source {
    fn new() -> Result<Self> {
        Ok(Self {
            client: download::client()?,
            other: env::var(OTHER_PLACE).ok().filter(|it| !it.is_empty()),
        })
    }

    async fn latest(&self) -> Result<Release> {
        let url = match &self.other {
            Some(other) => format!("{other}/{LIST}"),
            None => format!("{RELEASES}/latest/download/{LIST}"),
        };
        let problem = |problem: String| format!("Can't look for a new version: {problem}");
        let list = async {
            let list = download::ask(&self.client, &url).await?;
            list.bytes().await.map_err(download::describe)
        };
        let list = list.await.map_err(problem)?;
        serde_json::from_slice(&list).map_err(|error| problem(format!("{url}: {error}.")))
    }

    /// Returns the folder with everything that's in the archive.
    async fn get(&self, number: &str, archive: &Archive, to: &Path) -> Result<PathBuf> {
        let name = &archive.name;
        let url = match &self.other {
            Some(other) => format!("{other}/{name}"),
            None => format!("{RELEASES}/download/v{number}/{name}"),
        };
        let what = format!("Sepulkit {number}");
        download::get(&self.client, &what, &url, archive, to).await
    }
}
