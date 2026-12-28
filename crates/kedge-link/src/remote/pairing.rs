//! How two devices get to know each other.
//!
//! The host shows a [`Code`] and waits. The user enters it on the other device, which connects with
//! the keys that come from the code. Then each tells the other its real key and proves that it's its
//! own. From then on, they only use those.

use std::{
    env, io,
    path::Path,
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    io::{AsyncWriteExt, split},
    task::{JoinSet, spawn_blocking},
    time::{Instant, sleep, timeout},
};

use super::{
    address::Address,
    code::{Code, PairingKeys},
    key::{DeviceKey, Proof, PublicKey, Side},
    known::{Device, Known},
    reach::{Miss, describe_all, knock_with_code},
    tls::Binding,
};
use crate::{
    devices::Rights,
    pipe::{Lines, Stream},
    text::clean_name,
};

/// In bytes. More than any name and all addresses need.
const LONGEST_MESSAGE: usize = 8 * 1024;

/// How long one side waits for the other one.
const LONGEST_ANSWER: Duration = Duration::from_secs(10);

/// How long it's worth trying to reach the host. Both sides are there, so something is wrong after
/// that.
const LONGEST_SEARCH: Duration = Duration::from_secs(10);

/// What the new device says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Introduction {
    pub name: String,
    pub key: PublicKey,
}

/// What the host answers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reply {
    Welcome {
        name: String,
        key: PublicKey,
        rights: Rights,
        addresses: Vec<Address>,
    },
    /// In words for the user.
    Refused(String),
}

/// One side of the conversation. Whoever is on the other side knows the code.
pub struct Conversation {
    stream: Stream,
    binding: Binding,
}

/// Something that names a key, and the proof that it's the key of whoever says it.
#[derive(Serialize, Deserialize)]
struct Signed<T> {
    says: T,
    proof: Proof,
}

impl Conversation {
    pub fn new(stream: Stream, binding: Binding) -> Self {
        Self { stream, binding }
    }

    /// For the host: listens to the new device, and answers. `me` is the real key of the host.
    pub async fn answer(
        self,
        me: &DeviceKey,
        reply: impl AsyncFnOnce(Introduction) -> Reply,
    ) -> io::Result<()> {
        let (read, mut write) = split(self.stream);
        let device: Signed<Introduction> = hear(&mut Lines::new(read, LONGEST_MESSAGE)).await?;
        check(device.says.key, &device.proof, Side::Device, &self.binding)?;
        let says = reply(device.says).await;
        let proof = me.prove(Side::Host, &self.binding)?;
        say(&mut write, &Signed { says, proof }).await?;
        write.shutdown().await
    }

    /// For the new device.
    async fn introduce(self, me: &DeviceKey, name: &str) -> io::Result<Reply> {
        let (read, mut write) = split(self.stream);
        let says = Introduction {
            name: name.to_owned(),
            key: me.public(),
        };
        let proof = me.prove(Side::Device, &self.binding)?;
        say(&mut write, &Signed { says, proof }).await?;
        let host: Signed<Reply> = hear(&mut Lines::new(read, LONGEST_MESSAGE)).await?;
        if let Reply::Welcome { key, .. } = &host.says {
            check(*key, &host.proof, Side::Host, &self.binding)?;
        }
        Ok(host.says)
    }
}

/// Otherwise, somebody could introduce another device than their own, and change what that one may do.
fn check(key: PublicKey, proof: &Proof, side: Side, binding: &Binding) -> io::Result<()> {
    match key.is_proved(proof, side, binding) {
        true => Ok(()),
        false => Err(io::Error::other("this is the key of somebody else")),
    }
}

async fn say(to: &mut (impl AsyncWriteExt + Unpin), message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line).await?;
    to.flush().await
}

async fn hear<T: DeserializeOwned>(
    lines: &mut Lines<impl tokio::io::AsyncRead + Unpin>,
) -> io::Result<T> {
    let line = timeout(LONGEST_ANSWER, lines.next()).await;
    let line = line.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
    let line = line.ok_or(io::ErrorKind::UnexpectedEof)?;
    Ok(serde_json::from_slice(line)?)
}

/// Pairs this device with the one that shows the code. From then on, it's in the list of
/// [known](Known) devices. Doing it again with the same code is fine, for example if the connection
/// broke off. The error is for the user.
pub async fn pair(
    folder: &Path,
    addresses: &[Address],
    code: &Code,
    name: &str,
) -> Result<Device, String> {
    let keys = code.keys().map_err(|error| error.to_string())?;
    let me = {
        let folder = folder.to_owned();
        let load = spawn_blocking(move || DeviceKey::load(&folder)).await;
        let load = load.map_err(|error| error.to_string())?;
        load.map_err(|error| format!("Can't read the key of this device: {error}."))?
    };
    let (address, reply) = find(addresses, &keys, &me, name).await?;
    let device = match reply {
        Reply::Refused(problem) => return Err(problem),
        Reply::Welcome { key, .. } if key == me.public() => {
            return Err("This code is from this device. Enter it on the other one.".into());
        }
        Reply::Welcome {
            name,
            key,
            rights,
            addresses: others,
        } => {
            // This one works, and the user knows it.
            let others = others.into_iter().filter(|other| *other != address);
            let all = [address.clone()].into_iter().chain(others).collect();
            Device {
                name: clean_name(&name),
                key,
                rights,
                addresses: all,
                last_seen: Some(SystemTime::now()),
            }
        }
    };
    let known = Known::new(folder);
    let added = spawn_blocking(move || known.add(device)).await;
    let added = added.map_err(|error| error.to_string())?;
    added.map_err(|error| format!("Can't save the list of devices: {error}."))
}

/// Tries all addresses side by side, until one leads to somebody with this code.
async fn find(
    addresses: &[Address],
    code: &PairingKeys,
    me: &DeviceKey,
    name: &str,
) -> Result<(Address, Reply), String> {
    let end = Instant::now() + LONGEST_SEARCH;
    let mut tries = JoinSet::new();
    for address in addresses.iter().cloned() {
        let (for_now, them) = (code.device.clone(), code.host.public());
        let (me, name) = (me.clone(), name.to_owned());
        tries.spawn(async move {
            loop {
                let miss = match knock_with_code(&address, &for_now, them).await {
                    Ok(conversation) => match conversation.introduce(&me, &name).await {
                        Ok(reply) => return (address, Ok(reply)),
                        Err(_) => Miss::Broken,
                    },
                    Err(miss) => miss,
                };
                // If it answers something else, that won't change.
                let is_clear = matches!(miss, Miss::Wrong(_) | Miss::NoSuchName | Miss::Closed);
                if is_clear || Instant::now() > end {
                    return (address, Err(miss));
                }
                sleep(Duration::from_millis(300)).await;
            }
        });
    }
    let mut misses = Vec::new();
    while let Some(done) = tries.join_next().await {
        match done {
            Ok((address, Ok(reply))) => return Ok((address, reply)),
            Ok((address, Err(miss))) => misses.push((address, miss)),
            Err(_) => {}
        }
    }
    Err(match misses.is_empty() {
        true => "There's no address to try.".into(),
        false => describe_all(&misses),
    })
}

/// What this computer is called.
pub fn own_name() -> String {
    #[cfg(windows)]
    let name = env::var("COMPUTERNAME")
        .ok()
        .map(|name| name.to_lowercase());
    #[cfg(unix)]
    let name = {
        let system = rustix::system::uname();
        let name = system.nodename().to_string_lossy().into_owned();
        // The rest is where it is, and that changes.
        let short = name.split('.').next().unwrap_or_default().to_owned();
        Some(short)
    };
    let name = name.filter(|name| !name.trim().is_empty());
    clean_name(&name.or_else(|| env::var("USER").ok()).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;
    use crate::remote::tls::{self, Door};

    /// Shows this code, and answers everyone who has it.
    async fn show(code: &Code, me: &DeviceKey, reply: Reply) -> Address {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = Address::new("127.0.0.1", listener.local_addr().unwrap().port());
        let (keys, me) = (code.keys().unwrap(), me.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let device = keys.device.public();
                let door = |purpose| Door::new(&keys.host, purpose, move |key| *key == device);
                let stream = tls::accept(stream, |purpose| door(purpose).unwrap()).await;
                let Ok(visitor) = stream else { continue };
                let reply = reply.clone();
                let stream = Stream::new(visitor.stream);
                let conversation = Conversation::new(stream, visitor.binding);
                let _ = conversation.answer(&me, async |_| reply).await;
            }
        });
        address
    }

    fn folders() -> (tempfile::TempDir, tempfile::TempDir) {
        (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
    }

    #[tokio::test]
    async fn a_device_remembers_what_it_was_told() {
        let (server, laptop) = folders();
        let code = Code::random().unwrap();
        let me = DeviceKey::load(server.path()).unwrap();
        let key = me.public();
        let other: Address = "100.64.0.7".parse().unwrap();
        let reply = Reply::Welcome {
            name: "server\u{202e}".into(),
            key,
            rights: Rights::ViewOnly,
            addresses: vec![other.clone()],
        };
        let address = show(&code, &me, reply).await;

        let addresses = [address.clone()];
        let paired = pair(laptop.path(), &addresses, &code, "laptop")
            .await
            .unwrap();
        assert_eq!((&*paired.name, paired.key), ("server\\u{202e}", key));
        assert_eq!(paired.rights, Rights::ViewOnly);
        assert_eq!(paired.addresses, [address, other]);
        let known = Known::new(laptop.path());
        assert_eq!(known.list().unwrap(), std::slice::from_ref(&paired));
        // The connection may break off right at the end.
        let again = pair(laptop.path(), &addresses, &code, "laptop").await;
        let mut again = again.unwrap();
        again.last_seen = paired.last_seen;
        assert_eq!(again, paired);
    }

    #[tokio::test]
    async fn everyone_learns_what_went_wrong() {
        let (server, laptop) = folders();
        let code = Code::random().unwrap();
        let try_it = async |address: Address, code: &Code| {
            let folder = laptop.path();
            pair(folder, &[address], code, "laptop").await.unwrap_err()
        };
        let me = DeviceKey::load(server.path()).unwrap();
        let refused = Reply::Refused("Another device was faster.".into());
        let address = show(&code, &me, refused).await;
        assert_eq!(
            try_it(address.clone(), &code).await,
            "Another device was faster."
        );
        let problem = try_it(address, &Code::random().unwrap()).await;
        assert!(problem.contains("shows another code"), "{problem}");

        let me = DeviceKey::load(laptop.path()).unwrap();
        let own = Reply::Welcome {
            name: "laptop".into(),
            key: me.public(),
            rights: Rights::Full,
            addresses: Vec::new(),
        };
        let address = show(&code, &me, own).await;
        let problem = try_it(address, &code).await;
        assert!(problem.contains("Enter it on the other one"), "{problem}");

        let problem = try_it("no-such-name.invalid".parse().unwrap(), &code).await;
        assert!(problem.contains("isn't a name"), "{problem}");
        assert_eq!(Known::new(laptop.path()).list().unwrap(), []);
    }

    /// Whoever has a code could take rights away from another device that way.
    #[tokio::test]
    async fn nobody_can_introduce_somebody_else() {
        let (server, laptop) = folders();
        let [me, other] = [&server, &laptop].map(|it| DeviceKey::load(it.path()).unwrap());
        for (signer, is_fine) in [(&other, true), (&me, false)] {
            let (here, mut there) = tokio::io::duplex(10_000);
            let binding = || Binding([7; 32]);
            let signed = Signed {
                says: Introduction {
                    name: "laptop".into(),
                    key: other.public(),
                },
                proof: signer.prove(Side::Device, &binding()).unwrap(),
            };
            say(&mut there, &signed).await.unwrap();
            let mut is_heard = false;
            let reply = async |_| {
                is_heard = true;
                Reply::Refused("It's only a test.".into())
            };
            let conversation = Conversation::new(Stream::new(here), binding());
            let answered = conversation.answer(&me, reply).await;
            assert_eq!((answered.is_ok(), is_heard), (is_fine, is_fine));
        }
    }

    #[test]
    fn this_computer_has_a_name() {
        let name = own_name();
        assert!(!name.contains(['.', '\n']) && !name.is_empty(), "{name}");
    }
}
