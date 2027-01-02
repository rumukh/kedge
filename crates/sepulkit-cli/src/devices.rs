//! Other devices: how they get to know this one, and what they may do.

use std::{
    env,
    time::{Duration, SystemTime},
};

use sepulkit_link::{
    client::{Client, Event, Target},
    devices::{
        CHANGE_DEVICE, ChangeDevice, DEVICES, DevicesState, PAIR, PairedDevice, PairingCode,
        REMOVE_DEVICE, RemoveDevice, Rights, STOP_PAIRING, StartPairing, StopPairing, TakenBack,
        TakenBackIn,
    },
    extension::Welcome,
    place::Place,
    remote::{
        address::Address,
        code::Code,
        invitation::Invitation,
        key::DeviceKey,
        known::{Device, Known},
        pairing::{own_name, pair},
        reach::Way,
    },
    text::clean_name,
};
use serde_json::{Value, json};
use tokio::{
    task::{JoinSet, spawn_blocking},
    time::timeout,
};

use crate::{
    args::{DeviceRights, DevicesChange},
    editor,
    link::{self, Link, Result, Talk},
    once::{DONE, INTERRUPTED, line, print_json},
    screen::{has_user, note, print_squares},
    terminal::CtrlC,
    work::{ago, clock, only_for_users, short_id},
};

/// Whoever wants to know which devices are there doesn't want to wait for those that aren't.
pub const LONGEST_LOOK: Duration = Duration::from_secs(5);

/// This device hasn't said anything for that long.
pub const NO_ANSWER: &str = "It doesn't answer.";

const LOST_DEVICE: &str =
    "https://github.com/rumukh/sepulkit/blob/main/docs/server.md#a-lost-device";

// Pairing.

/// Shows a code, and waits until the other device has used it.
pub async fn show_code(link: &mut Link, view_only: bool, json: bool) -> Result<u8> {
    only_for_users()?;
    let rights = match view_only {
        true => Rights::ViewOnly,
        false => Rights::Full,
    };
    // From here on, the mirror knows when somebody uses the code.
    link.devices().await?;
    let params = StartPairing {
        channel: DEVICES.into(),
        rights,
    };
    let mut code: PairingCode = link.request(PAIR, params).await?;
    let works = match link.there() {
        None => env::var("SSH_CONNECTION").ok().and_then(ours_of_ssh),
        Some(name) => {
            let device = known()?.find(name).ok();
            device.and_then(|it| Some(it.addresses.first()?.host.clone()))
        }
    };
    if let Some(works) = works {
        put_first(&mut code.addresses, &works);
    }
    if json {
        print_json(&code);
        return Ok(DONE);
    }
    let mut ctrl_c = CtrlC::hear()?;
    explain(link, &code, rights)?;

    tokio::select! {
        biased;
        () = ctrl_c.is_pressed() => {
            let params = StopPairing {
                channel: DEVICES.into(),
                id: code.id,
            };
            link.request::<Value>(STOP_PAIRING, params).await?;
            note("The code isn't good any more.");
            Ok(INTERRUPTED)
        }
        device = user_of(link, &code.id) => {
            let device = device?;
            line(&format!("{} is paired now.", device.name));
            note(&format!("`{} devices` lists all devices.", link.program()));
            Ok(DONE)
        }
    }
}

/// SSH says their address and port, and then ours.
fn ours_of_ssh(connection: String) -> Option<String> {
    connection.split_whitespace().nth(2).map(str::to_owned)
}

/// Whoever works from another device has just found the address that works.
fn put_first(addresses: &mut [String], works: &str) {
    let is_it = |address: &String| {
        let address = address.parse::<Address>();
        address.is_ok_and(|address| address.host == works)
    };
    if let Some(at) = addresses.iter().position(is_it) {
        addresses[..=at].rotate_right(1);
    }
}

fn explain(link: &Link, shown: &PairingCode, rights: Rights) -> Result<()> {
    // It can come from another device, and the user is going to copy it into a shell. So it has to be
    // what it should be.
    let code: Code = shown.code.parse()?;
    let addresses = shown.addresses.iter().map(|it| it.parse());
    let addresses = addresses.collect::<Result<Vec<Address>>>()?;
    let invitation = Invitation::new(code.clone(), addresses.clone());
    let addresses: Vec<String> = addresses.iter().map(Address::to_string).collect();
    let (here, everything) = match link.there() {
        Some(name) => (format!("on {name}"), "everything"),
        None => ("here".into(), "everything that you can do"),
    };
    let (best, others) = match &addresses[..] {
        [best, others @ ..] => (best.as_str(), others),
        [] => ("ADDRESS", &[][..]),
    };
    // Without a network, there's nothing to scan.
    let squares = invitation.squares().filter(|_| !addresses.is_empty());
    let is_shown = squares.is_some_and(|squares| print_squares(&squares));
    line(match is_shown {
        true => "\nOn a phone, open Sepulkit and scan this. On a computer, run:\n",
        false => "Run this on the other device:\n",
    });
    line(&format!("  sepulkit pair {best}\n"));
    line("It asks for this code:\n");
    line(&format!("  {code}\n"));
    note(&match rights {
        Rights::Full => format!("After that, it can do {everything} {here}."),
        Rights::ViewOnly => format!("After that, it sees everything {here}, but can't change it."),
    });
    if !others.is_empty() {
        let others = others.join(", ");
        note(&format!("If it can't reach {best}, try {others}."));
    }
    note(&format!(
        "The code is for one device, and it's good until {}. Ctrl+C takes it back.",
        at(&shown.expires_at)
    ));
    Ok(())
}

/// The time of the host, the way the clock here shows it.
fn at(time: &str) -> String {
    let time = time.parse::<jiff::Timestamp>();
    time.map(|time| clock(time.into())).unwrap_or_default()
}

/// Waits for the device that uses this code.
async fn user_of(link: &mut Link, code: &str) -> Result<PairedDevice> {
    let used = link.until(|mirror| {
        let state = mirror.devices.as_ref()?;
        let Some(pairing) = state.pairing.as_ref().filter(|it| it.id == code) else {
            return Some(None);
        };
        let id = pairing.used_by.as_ref()?;
        let device = state.devices.iter().find(|it| it.id == *id);
        device.cloned().map(Some)
    });
    let used = used.await?;
    used.ok_or_else(|| "The code isn't good any more. Run this again for a new one.".into())
}

/// Uses a code that another device shows.
pub async fn use_code(address: &str, code: Option<&str>, json: bool) -> Result<u8> {
    only_for_users()?;
    let address: Address = address.parse()?;
    let code: Code = match code {
        Some(code) => code.parse()?,
        None => ask_for_code().await?,
    };
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let device = pair(&place.folder, &[address], &code, &own_name()).await?;
    let link = Link::connect(Some(device.id().as_str())).await;
    let link = link.map_err(|problem| {
        let name = &device.name;
        format!("The two know each other now, but the first connection to {name} broke. {problem}")
    })?;
    if json {
        print_json(&json!({
            "device": device.id(),
            "name": device.name,
            "rights": link.welcome().rights,
        }));
        return Ok(DONE);
    }
    let (name, program) = (&device.name, link.program());
    line(&match link.welcome().rights {
        Rights::Full => format!("Paired with {name}. From here, you can do everything there."),
        Rights::ViewOnly => format!("Paired with {name}. From here, you can only watch."),
    });
    note(&format!(
        "`{program} list` shows its sessions, and `{program}` opens the latest one."
    ));
    Ok(DONE)
}

/// A script writes the code to the standard input.
async fn ask_for_code() -> Result<Code> {
    let is_person = has_user();
    loop {
        let line = spawn_blocking(|| editor::ask("The code on the other device: ")).await;
        let line = line.map_err(|error| error.to_string())?;
        let line = line.map_err(|error| format!("Can't read the code: {error}."))?;
        match line.ok_or("There's no code.")?.parse::<Code>() {
            Err(problem) if is_person => note(&problem),
            code => return code,
        }
    }
}

// The lists.

/// A device that can be controlled from here.
struct There {
    device: Device,
    /// Why there's no connection, if there's none.
    welcome: Result<Box<Welcome>>,
}

pub async fn list(link: &mut Link, json: bool) -> Result<()> {
    let there = match link.there() {
        // Only the devices themselves know that.
        Some(_) => Vec::new(),
        None => look_for_all().await?,
    };
    let state = link.devices().await?;
    if json {
        let there = there.iter().map(|it| {
            let welcome = it.welcome.as_ref();
            json!({
                "id": it.device.id(),
                "name": it.device.name,
                "rights": welcome.map_or(it.device.rights, |it| it.rights),
                "addresses": it.device.addresses,
                "isThere": it.welcome.is_ok(),
                "problem": welcome.err(),
            })
        });
        let there: Vec<Value> = there.collect();
        print_json(&json!({ "canBeControlled": there, "canConnect": state }));
        return Ok(());
    }
    if there.is_empty() && state.devices.is_empty() {
        line(&format!(
            "No device is paired with {}. `{} pair` pairs one.",
            link.there().unwrap_or("this one"),
            link.program()
        ));
    }
    let names = there.iter().map(|it| &it.device.name);
    let width = widest(names.chain(state.devices.iter().map(|it| &it.name)));
    if !there.is_empty() {
        line("From here, `sepulkit --on DEVICE` works with the sessions on:");
        there.iter().for_each(|it| line(&describe_there(it, width)));
    }
    if !state.devices.is_empty() {
        let here = link
            .there()
            .map_or("here".into(), |name| format!("on {name}"));
        line(&format!("These can work with the sessions {here}:"));
        state
            .devices
            .iter()
            .for_each(|it| line(&describe(it, width)));
    }
    if let Some(pairing) = state.pairing.filter(|it| it.used_by.is_none()) {
        let rights = match pairing.rights {
            Rights::Full => "full control",
            Rights::ViewOnly => "a view only",
        };
        note(&format!(
            "Until {}, whoever has a certain code gets {rights}. `{} pair` makes another one, and \
             Ctrl+C takes that back.",
            at(&pairing.expires_at),
            link.program()
        ));
    }
    if let Some(problem) = &state.network.problem {
        note(&format!("! {problem}"));
    }
    Ok(())
}

/// All devices that can be controlled from here, whether they're there or not.
pub fn all_known() -> Result<(Place, Vec<Device>)> {
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let devices = Known::new(&place.folder).list();
    let devices = devices.map_err(|error| format!("Can't read the list of devices: {error}."))?;
    Ok((place, devices))
}

/// Asks all of them at the same time.
async fn look_for_all() -> Result<Vec<There>> {
    let (place, devices) = all_known()?;
    let mut looking = JoinSet::new();
    for (index, device) in devices.into_iter().enumerate() {
        let way = Way {
            folder: place.folder.clone(),
            device: device.id(),
        };
        looking.spawn(async move {
            let look = timeout(LONGEST_LOOK, look_for(way)).await;
            let welcome = look.unwrap_or_else(|_| Err(NO_ANSWER.into()));
            (index, There { device, welcome })
        });
    }
    let mut found = looking.join_all().await;
    found.sort_by_key(|(index, _)| *index);
    Ok(found.into_iter().map(|(_, there)| there).collect())
}

async fn look_for(way: Way) -> Result<Box<Welcome>> {
    let (_client, mut events) = Client::connect(link::options(Target::There(way))).await?;
    match events.recv().await {
        Some(Event::Connected { host, .. }) => Ok(host),
        _ => Err("It has closed the connection.".into()),
    }
}

fn describe_there(there: &There, width: usize) -> String {
    let device = &there.device;
    let (rights, state) = match &there.welcome {
        Ok(welcome) => {
            let at = device.addresses.first().map(|it| format!(" ({it})"));
            let state = format!("is there{}", at.unwrap_or_default());
            (welcome.rights, state)
        }
        Err(problem) => {
            let seen = device.last_seen.unwrap_or(SystemTime::UNIX_EPOCH);
            let seen = jiff::Timestamp::try_from(seen).unwrap_or_default();
            let seen = match device.last_seen {
                Some(_) => format!("last seen {}. ", ago(&seen.to_string())),
                None => String::new(),
            };
            (device.rights, format!("{seen}{problem}"))
        }
    };
    row(&device.name, width, rights, &state)
}

fn describe(device: &PairedDevice, width: usize) -> String {
    let state = match (&device.connected_since, &device.last_seen) {
        (Some(since), _) => format!("connected since {}", at(since)),
        (None, Some(seen)) => format!("last seen {}", ago(seen)),
        (None, None) => "hasn't connected yet".into(),
    };
    let from = device.address.as_ref().map(|it| format!(" ({it})"));
    let by = device.paired_by.as_ref();
    let by = by.map(|name| format!(" by {name}"));
    let state = format!(
        "{state}{}, let in {}{}",
        from.unwrap_or_default(),
        ago(&device.paired_at),
        by.unwrap_or_default()
    );
    row(&device.name, width, device.rights, &state)
}

/// How much space the names in a list need.
fn widest<'a>(names: impl Iterator<Item = &'a String>) -> usize {
    let longest = names.map(|name| name.chars().count()).max();
    longest.unwrap_or_default().clamp(16, 40)
}

fn row(name: &str, width: usize, rights: Rights, state: &str) -> String {
    let rights = match rights {
        Rights::Full => "full control",
        Rights::ViewOnly => "only watches",
    };
    format!("  {name:<width$}  {rights}  {state}")
}

// Changes.

pub async fn change(link: &mut Link, change: DevicesChange, json: bool) -> Result<()> {
    only_for_users()?;
    let is_lockout = matches!(change, DevicesChange::Revoke { .. });
    let (text, device, taken) = match change {
        DevicesChange::Revoke { device } => {
            let device = find(&link.devices().await?, &device);
            let device = device.map_err(|problem| match link.there() {
                Some(_) => problem,
                None => format!(
                    "{problem} If you mean one that you can work with from here, `sepulkit devices \
                     forget` forgets it."
                ),
            })?;
            let taken = revoke(link, &device).await?;
            (format!("{} is locked out now.", device.name), device, taken)
        }
        DevicesChange::Rights { device, rights } => {
            let mut device = find(&link.devices().await?, &device)?;
            device.rights = match rights {
                DeviceRights::Full => Rights::Full,
                DeviceRights::ViewOnly => Rights::ViewOnly,
            };
            let rights = Some(device.rights);
            let taken = change_device(link, &device, None, rights).await?;
            let text = match device.rights {
                Rights::Full => format!("{} can do everything now.", device.name),
                Rights::ViewOnly => format!("{} can only watch now.", device.name),
            };
            (text, device, taken)
        }
        DevicesChange::Rename { device, name } => return rename(link, &device, &name, json).await,
        DevicesChange::Forget { device } => {
            if link.there().is_some() {
                return Err(format!(
                    "Only this device can be made to forget others. `{} devices revoke` locks a \
                     device out there.",
                    link.program()
                ));
            }
            let known = known()?;
            let device = known.find(&device)?;
            let forgotten = known.forget(&device.id());
            forgotten.map_err(|error| format!("Can't change the list of devices: {error}."))?;
            let name = &device.name;
            if json {
                print_json(&json!({ "device": device.id(), "name": name }));
            } else {
                line(&format!("Forgotten: {name}."));
                note(&format!(
                    "{name} still knows this one. `sepulkit devices revoke` there ends that."
                ));
            }
            return Ok(());
        }
    };
    match json {
        true => print_json(&json!({
            "device": device.id,
            "name": device.name,
            "rights": device.rights,
            "ended": taken,
        })),
        false => {
            line(&text);
            describe_losses(&device.name, taken.as_ref())
                .iter()
                .for_each(|it| line(it));
        }
    }
    if is_lockout && !json {
        explain_loss(link, &device).await;
    }
    Ok(())
}

fn known() -> Result<Known> {
    let place = Place::from_env().map_err(|error| error.to_string())?;
    Ok(Known::new(&place.folder))
}

/// What the device had set going until then. `None` if nobody knows, for example because it has
/// locked itself out, or because the host is an older one.
fn describe_losses(name: &str, taken: Option<&TakenBack>) -> Vec<String> {
    let Some(taken) = taken else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if taken.sign_in {
        lines.push("  Its attempt to sign in to GitHub is over.".into());
    }
    if let Some(version) = &taken.change {
        lines.push(format!(
            "  Sepulkit doesn't change to the version {version} any more."
        ));
    }
    if taken.update {
        lines.push("  Sepulkit doesn't get its latest release any more.".into());
    }
    for title in &taken.automations {
        // The device may have chosen it.
        let title = clean_name(title);
        lines.push(format!(
            "  The automation \"{title}\" doesn't run by itself any more."
        ));
    }
    for session in &taken.sessions {
        let TakenBackIn {
            session,
            title,
            turn,
            prompts,
            approvals,
            background,
            change,
        } = session;
        let count = |count: u32, one: &str, more: &str| match count {
            0 => None,
            1 => Some(one.to_owned()),
            count => Some(format!("{count} {more}")),
        };
        let what = [
            turn.then(|| "the agent was stopped".into()),
            count(
                *prompts,
                "1 waiting prompt was removed",
                "waiting prompts were removed",
            ),
            count(
                *approvals,
                "1 command that it had approved was stopped",
                "commands that it had approved were stopped",
            ),
            count(
                *background,
                "1 command in the background was stopped",
                "commands in the background were stopped",
            ),
            (change.as_ref())
                .map(|version| format!("Sepulkit doesn't change to its version {version}")),
        ];
        let what: Vec<String> = what.into_iter().flatten().collect();
        let talk = Talk::new(session);
        // The device may have chosen it.
        let title = clean_name(title);
        let short = short_id(talk.id());
        lines.push(format!("  {title} ({short}): {}", what.join(", ")));
    }
    if !lines.is_empty() {
        lines.insert(0, format!("What {name} had started has ended:"));
    }
    match taken.busy {
        0 if lines.is_empty() => lines.push("Nothing of it was running or waiting.".into()),
        0 => {}
        1 => lines.push(format!(
            "One session is busy at the moment. If {name} has started something there, it ends as \
             soon as the session gets to it."
        )),
        busy => lines.push(format!(
            "{busy} sessions are busy at the moment. If {name} has started something there, it \
             ends as soon as they get to it."
        )),
    }
    lines
}

async fn revoke(link: &mut Link, device: &PairedDevice) -> Result<Option<TakenBack>> {
    let params = RemoveDevice {
        channel: DEVICES.into(),
        device: device.id.clone(),
    };
    let place = Place::from_env().map_err(|error| error.to_string())?;
    let this = DeviceKey::load(&place.folder).map(|key| key.public().id());
    if link.there().is_some() && this.is_ok_and(|id| id == device.id) {
        let removed = link.request_last(REMOVE_DEVICE, params);
        return removed.await.map(|()| None);
    }
    link.request(REMOVE_DEVICE, params).await
}

/// If somebody else has had the device, there may be more to do.
///
/// They may have let in another device, and that one can have paired itself again since, so that it
/// doesn't say any more who has let it in. So this shows all of them, and not only its guests.
async fn explain_loss(link: &mut Link, lost: &PairedDevice) {
    // Whoever has locked themselves out doesn't get to see this any more.
    let Ok(state) = link.devices().await else {
        return;
    };
    if !state.devices.is_empty() {
        note("These still get in. Lock out those that aren't yours:");
        let width = widest(state.devices.iter().map(|it| &it.name));
        state
            .devices
            .iter()
            .for_each(|it| note(&describe(it, width)));
    }
    note(&format!(
        "If somebody else has used {}, there's more to do: {LOST_DEVICE}",
        lost.name
    ));
}

async fn change_device(
    link: &mut Link,
    device: &PairedDevice,
    name: Option<&str>,
    rights: Option<Rights>,
) -> Result<Option<TakenBack>> {
    let params = ChangeDevice {
        channel: DEVICES.into(),
        device: device.id.clone(),
        name: name.map(str::to_owned),
        rights,
    };
    match rights {
        // Like "Allow all", it only counts now.
        Some(Rights::Full) => link.request_now(CHANGE_DEVICE, params).await,
        Some(Rights::ViewOnly) | None => link.request(CHANGE_DEVICE, params).await,
    }
}

/// The two lists can have the same device, and then it gets the new name in both.
async fn rename(link: &mut Link, device: &str, name: &str, json: bool) -> Result<()> {
    if name.trim().is_empty() {
        return Err("The new name can't be empty.".into());
    }
    let paired = find(&link.devices().await?, device);
    let known = known()?;
    let controlled = match link.there() {
        Some(_) => Err(String::new()),
        None => known.find(device),
    };
    if let (Err(problem), Err(_)) = (&paired, &controlled) {
        return Err(problem.clone());
    }
    if let Ok(paired) = &paired {
        change_device(link, paired, Some(name), None).await?;
    }
    if let Ok(controlled) = &controlled {
        known.rename(&controlled.id(), name)?;
    }
    match json {
        true => print_json(&json!({ "name": name })),
        false => line(&format!("Its name is {name} now.")),
    }
    Ok(())
}

/// Finds a device by its name, the start of its name or its ID.
fn find(state: &DevicesState, name: &str) -> Result<PairedDevice> {
    let wanted = name.trim().to_lowercase();
    let devices = &state.devices;
    let is_it = |it: &&PairedDevice| it.name.to_lowercase() == wanted || it.id.as_str() == wanted;
    if let Some(device) = devices.iter().find(is_it) {
        return Ok(device.clone());
    }
    let starts = |it: &&PairedDevice| it.name.to_lowercase().starts_with(&wanted);
    let fitting = devices.iter().filter(starts).collect::<Vec<_>>();
    match fitting[..] {
        [device] if !wanted.is_empty() => Ok(device.clone()),
        [_, _, ..] if !wanted.is_empty() => Err(format!("Several devices start with {name}.")),
        _ if devices.is_empty() => Err(format!("There's no device {name}, or any other.")),
        _ => {
            let names = devices.iter().map(|it| it.name.as_str());
            let names = names.collect::<Vec<_>>().join(", ");
            Err(format!("There's no device {name}. There's {names}."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lockout_says_what_has_ended() {
        let told = |taken: &TakenBack| describe_losses("laptop", Some(taken)).join("\n");
        let mut taken = TakenBack::default();
        assert_eq!(told(&taken), "Nothing of it was running or waiting.");
        taken.busy = 1;
        assert!(told(&taken).starts_with("One session is busy at the moment. If laptop has"));
        taken.busy = 0;
        taken.update = true;
        assert_eq!(
            told(&taken),
            "What laptop had started has ended:\n  Sepulkit doesn't get its latest release any more."
        );
        taken.update = false;
        taken.automations = vec!["New\nissues".into()];
        assert_eq!(
            told(&taken),
            "What laptop had started has ended:\n  \
             The automation \"New issues\" doesn't run by itself any more."
        );
        taken.automations.clear();
        taken.sign_in = true;
        taken.change = Some("0.2.0".into());
        let session = |title: &str, turn, prompts, approvals| TakenBackIn {
            session: "ahp-session:/0198c2de-0000-7000-8000-00001a2b3c4d".into(),
            title: title.into(),
            turn,
            prompts,
            approvals,
            background: 0,
            change: None,
        };
        taken.sessions = vec![
            session("Fix it", true, 2, 0),
            session("Fine.\nNothing of it was running", false, 1, 1),
            TakenBackIn {
                background: 2,
                change: Some("20261228-ab12cd3".into()),
                ..session("Better", true, 0, 0)
            },
        ];
        assert_eq!(
            told(&taken),
            "What laptop had started has ended:\n  \
             Its attempt to sign in to GitHub is over.\n  \
             Sepulkit doesn't change to the version 0.2.0 any more.\n  \
             Fix it (1a2b3c4d): the agent was stopped, 2 waiting prompts were removed\n  \
             Fine. Nothing of it was running (1a2b3c4d): 1 waiting prompt was removed, 1 command \
             that it had approved was stopped\n  \
             Better (1a2b3c4d): the agent was stopped, 2 commands in the background were stopped, \
             Sepulkit doesn't change to its version 20261228-ab12cd3"
        );
        assert!(describe_losses("laptop", None).is_empty());
    }

    #[test]
    fn the_address_that_works_comes_first() {
        let sorted = |works: &str| {
            let mut addresses = ["10.0.0.5:7400", "100.64.0.9:7400", "server:7400"].map(Into::into);
            put_first(&mut addresses, works);
            addresses.map(|it| it.split(':').next().unwrap_or_default().to_owned())
        };
        assert_eq!(sorted("203.0.113.1"), ["10.0.0.5", "100.64.0.9", "server"]);
        assert_eq!(sorted("server"), ["server", "10.0.0.5", "100.64.0.9"]);
        let ours = ours_of_ssh("100.64.0.2 50000 100.64.0.9 22".into()).unwrap();
        assert_eq!(sorted(&ours), ["100.64.0.9", "10.0.0.5", "server"]);
        assert_eq!(ours_of_ssh(String::new()), None);
    }
}
