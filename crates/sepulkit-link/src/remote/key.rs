//! Who a device is.
//!
//! Each device has a key pair. The private key never leaves it, and whoever is paired with it knows
//! the public one. So it can prove who it is, and no secret ever goes over the line.

use std::{
    collections::BTreeMap,
    fmt, fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use aws_lc_rs::{
    digest,
    signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use rustls::{
    SignatureScheme,
    crypto::aws_lc_rs::sign::any_eddsa_type,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject},
    sign::CertifiedKey,
};
use serde::{Deserialize, Serialize};

use super::{letters, tls::Binding};
use crate::save;

/// Where the private key is, in Sepulkit's folder.
pub const KEY_FILE: &str = "device-key";

/// How RFC 8410 writes a public key: this, and then the key itself.
const BEFORE_KEY: [u8; 12] = *b"\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00";

/// What others know about a device.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct PublicKey([u8; 32]);

impl PublicKey {
    pub fn id(&self) -> DeviceId {
        let hash = digest::digest(&digest::SHA256, &self.0);
        DeviceId(letters::write(&hash.as_ref()[..16]))
    }

    /// The way it's sent in a handshake.
    pub(super) fn to_der(self) -> CertificateDer<'static> {
        [&BEFORE_KEY[..], &self.0].concat().into()
    }

    pub(super) fn from_der(der: &[u8]) -> Option<Self> {
        let key = der.strip_prefix(&BEFORE_KEY)?;
        key.try_into().ok().map(Self)
    }

    /// Whether this side of the connection really has this key.
    pub(super) fn is_proved(&self, proof: &Proof, side: Side, binding: &Binding) -> bool {
        let signature = letters::read(&proof.0).unwrap_or_default();
        let key = UnparsedPublicKey::new(&ED25519, &self.0);
        key.verify(&self.statement(side, binding), &signature)
            .is_ok()
    }

    /// What a [`Proof`] signs. In a handshake, TLS signs something that starts with 64 spaces, so
    /// neither can be taken for the other.
    fn statement(&self, side: Side, binding: &Binding) -> Vec<u8> {
        let side = match side {
            Side::Host => "sepulkit pairing 1, the key of the host: ",
            Side::Device => "sepulkit pairing 1, the key of the device: ",
        };
        [side.as_bytes(), &self.0, &binding.0].concat()
    }
}

/// Everybody can say that a public key is theirs. This shows that it's true: only the one with the
/// private key can sign what only the two ends of a connection know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Proof(String);

/// Who has signed a [`Proof`]. So nobody can send one back as their own.
#[derive(Clone, Copy, Debug)]
pub enum Side {
    Host,
    Device,
}

impl From<PublicKey> for String {
    fn from(key: PublicKey) -> Self {
        letters::write(&key.0)
    }
}

impl TryFrom<String> for PublicKey {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let bytes = letters::read(&text).and_then(|bytes| bytes.try_into().ok());
        bytes
            .map(Self)
            .ok_or("this isn't the public key of a device")
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "PublicKey({})", self.id())
    }
}

/// The name of a device that never changes, whatever its user calls it. It comes from the public
/// key, but only the whole key says who it is.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(String);

impl DeviceId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// The key pair of this device.
#[derive(Clone)]
pub struct DeviceKey {
    public: PublicKey,
    pub(super) certified: Arc<CertifiedKey>,
}

/// For each folder the key that this process was [given](DeviceKey::keep) for it.
static KEPT: Mutex<BTreeMap<PathBuf, DeviceKey>> = Mutex::new(BTreeMap::new());

impl DeviceKey {
    /// The first time, this makes one. Blocks.
    ///
    /// On Android, there's only the one that was [given](Self::keep) to this process. If something
    /// is faster than that, it mustn't leave another one in a file, because then nobody would know
    /// this phone any more.
    pub fn load(folder: &Path) -> io::Result<Self> {
        let kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = kept.get(folder) {
            return Ok(key.clone());
        }
        drop(kept);
        if cfg!(target_os = "android") {
            return Err(io::Error::other("the key of this phone isn't there yet"));
        }
        let path = folder.join(KEY_FILE);
        loop {
            match fs::read(&path) {
                Ok(pem) => {
                    return Self::from_pem(&pem).ok_or_else(|| {
                        let problem = format!(
                            "the key of this device is damaged. If there's no copy of {}, delete it \
                             and pair this device again",
                            path.display()
                        );
                        io::Error::new(io::ErrorKind::InvalidData, problem)
                    });
                }
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                Err(_) => {}
            }
            // If another program is faster, the next round reads that one's.
            save::create(&path, Self::generate()?.as_bytes())?;
        }
    }

    /// A new private key, the way in which [`KEY_FILE`] has it. It isn't saved anywhere.
    pub fn generate() -> io::Result<String> {
        let pair = Ed25519KeyPair::generate().map_err(|_| no_key())?;
        let der = pair.to_pkcs8().map_err(|_| no_key())?;
        let text = BASE64_STANDARD.encode(der);
        Ok(format!(
            "-----BEGIN PRIVATE KEY-----\n{text}\n-----END PRIVATE KEY-----\n"
        ))
    }

    /// For as long as this process runs, this is the key for `folder`, and nobody looks for a file
    /// there. That's for systems that have a better place for a secret.
    pub fn keep(folder: &Path, pem: &[u8]) -> io::Result<Self> {
        let key = Self::from_pem(pem).ok_or_else(|| {
            let problem = "the key of this device is damaged";
            io::Error::new(io::ErrorKind::InvalidData, problem)
        })?;
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        kept.insert(folder.to_owned(), key.clone());
        Ok(key)
    }

    fn from_pem(pem: &[u8]) -> Option<Self> {
        let der = PrivatePkcs8KeyDer::from_pem_slice(pem).ok()?;
        let pair = Ed25519KeyPair::from_pkcs8(der.secret_pkcs8_der()).ok()?;
        Self::new(&pair).ok()
    }

    /// From 32 bytes that nobody else knows.
    pub(super) fn from_seed(seed: &[u8; 32]) -> io::Result<Self> {
        let pair = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| no_key())?;
        Self::new(&pair)
    }

    fn new(pair: &Ed25519KeyPair) -> io::Result<Self> {
        let public = pair.public_key().as_ref();
        let public = PublicKey(public.try_into().map_err(|_| no_key())?);
        let der = pair.to_pkcs8().map_err(|_| no_key())?;
        let signs = any_eddsa_type(&PrivatePkcs8KeyDer::from(der.as_ref()));
        let certified = CertifiedKey::new(vec![public.to_der()], signs.map_err(|_| no_key())?);
        Ok(Self {
            public,
            certified: certified.into(),
        })
    }

    pub fn public(&self) -> PublicKey {
        self.public
    }

    pub(super) fn prove(&self, side: Side, binding: &Binding) -> io::Result<Proof> {
        let signer = self
            .certified
            .key
            .choose_scheme(&[SignatureScheme::ED25519]);
        let signer = signer.ok_or_else(|| io::Error::other("this key can't sign anything"))?;
        let signature = signer.sign(&self.public.statement(side, binding));
        let signature = signature.map_err(io::Error::other)?;
        Ok(Proof(letters::write(&signature)))
    }
}

/// Without the private key.
impl fmt::Debug for DeviceKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "DeviceKey({})", self.public.id())
    }
}

fn no_key() -> io::Error {
    io::Error::other("couldn't make a key for this device")
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn a_device_keeps_its_key() {
        let folder = tempfile::tempdir().unwrap();
        let load = || DeviceKey::load(folder.path()).unwrap().public();
        // Even if two programs want it for the first time at the same moment.
        let all = thread::scope(|scope| {
            let all = [(); 8].map(|()| scope.spawn(load));
            all.map(|it| it.join().unwrap())
        });
        assert_eq!(all, [load(); 8]);

        let text = String::from(load());
        assert_eq!(text.parse_key(), Some(load()));
        assert_eq!(load().id().as_str().len(), 26);
        let other = tempfile::tempdir().unwrap();
        assert_ne!(DeviceKey::load(other.path()).unwrap().public(), load());
    }

    #[test]
    fn nobody_gets_a_new_key_because_the_old_one_is_damaged() {
        let folder = tempfile::tempdir().unwrap();
        DeviceKey::load(folder.path()).unwrap();
        let path = folder.path().join(KEY_FILE);
        let whole = fs::read_to_string(&path).unwrap();
        // One letter of the key itself.
        let at = whole.len() / 2;
        let other = if &whole[at..=at] == "A" { "B" } else { "A" };
        for damaged in [
            "",
            &whole[..60],
            &format!("{}{other}{}", &whole[..at], &whole[at + 1..]),
        ] {
            fs::write(&path, damaged).unwrap();
            assert!(DeviceKey::load(folder.path()).is_err(), "{damaged}");
            assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
        }
    }

    #[test]
    fn a_key_doesnt_have_to_be_in_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let pem = DeviceKey::generate().unwrap();
        assert!(DeviceKey::keep(folder.path(), &pem.as_bytes()[..60]).is_err());
        let kept = DeviceKey::keep(folder.path(), pem.as_bytes()).unwrap();
        let loaded = DeviceKey::load(folder.path()).unwrap();
        assert_eq!(loaded.public(), kept.public());
        assert!(!folder.path().join(KEY_FILE).exists());
        let other = tempfile::tempdir().unwrap();
        assert_ne!(
            DeviceKey::load(other.path()).unwrap().public(),
            kept.public()
        );
    }

    #[test]
    fn a_private_key_is_never_shown() {
        let folder = tempfile::tempdir().unwrap();
        let key = DeviceKey::load(folder.path()).unwrap();
        let id = key.public().id();
        assert_eq!(format!("{key:?}"), format!("DeviceKey({id})"));
    }

    trait ParseKey {
        fn parse_key(&self) -> Option<PublicKey>;
    }

    impl ParseKey for String {
        fn parse_key(&self) -> Option<PublicKey> {
            serde_json::from_value(self.as_str().into()).ok()
        }
    }
}
