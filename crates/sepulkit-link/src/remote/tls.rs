//! The connection between two devices: TLS 1.3, and nobody else than the one with the right key.
//!
//! There are no certificates. Each side sends its public key (RFC 7250) and proves that it has the
//! private one, and the other side only accepts a key that it already knows. So there are no names,
//! no dates and no authorities that anyone could get wrong.
//!
//! Every connection starts from scratch. Resumed sessions and early data are off: a device that
//! isn't allowed any more must not come back with a ticket, and nobody can send anything twice.

use std::{fmt, io, sync::Arc, time::Duration};

use rustls::{
    AlertDescription, CertificateError, ClientConfig, ConnectionCommon, DigitallySignedStruct,
    DistinguishedName, Error, ServerConfig, SignatureScheme,
    client::{
        AlwaysResolvesClientRawPublicKeys, Resumption,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{CryptoProvider, aws_lc_rs, verify_tls13_signature_with_raw_key},
    pki_types::{CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime},
    server::{
        Acceptor, AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    version::TLS13,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};
use tokio_rustls::{LazyConfigAcceptor, TlsConnector, TlsStream};

use super::key::{DeviceKey, PublicKey};

/// What a connection is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// The two know each other.
    Talk,
    /// They only share a [code](super::code::Code).
    Pair,
}

impl Purpose {
    /// Another number means that the two versions of Sepulkit don't understand each other.
    fn protocol(self) -> &'static [u8] {
        match self {
            Self::Talk => b"sepulkit/1",
            Self::Pair => b"sepulkit-pair/1",
        }
    }
}

/// What a host thinks of somebody with a certain key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Welcome,
    /// They're locked out, but that isn't saved yet. If the host dies now, they're back in.
    Leaving,
    Unknown,
}

impl From<bool> for Standing {
    fn from(is_known: bool) -> Self {
        match is_known {
            true => Self::Welcome,
            false => Self::Unknown,
        }
    }
}

/// Why two devices don't get together, as far as it makes a difference to their user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The other side has another key than the one we know.
    OtherKey,
    /// The other side doesn't accept our key.
    Refused,
    /// The other side is about to do that, see [`Standing::Leaving`].
    Leaving,
    /// The other side doesn't do what we want, or it does that in another way.
    OtherProtocol,
    /// The other side doesn't even speak TLS.
    NotSepulkit,
}

/// `None` if it's only about the connection.
pub fn trouble(error: &io::Error) -> Option<Trouble> {
    match error.get_ref()?.downcast_ref::<Error>()? {
        Error::InvalidCertificate(_) => Some(Trouble::OtherKey),
        Error::AlertReceived(AlertDescription::AccessDenied) => Some(Trouble::Refused),
        Error::AlertReceived(AlertDescription::UnknownCA) => Some(Trouble::Leaving),
        Error::AlertReceived(
            AlertDescription::NoApplicationProtocol | AlertDescription::ProtocolVersion,
        )
        | Error::NoApplicationProtocol => Some(Trouble::OtherProtocol),
        Error::InvalidMessage(_)
        | Error::InappropriateMessage { .. }
        | Error::InappropriateHandshakeMessage { .. }
        | Error::PeerIncompatible(_) => Some(Trouble::NotSepulkit),
        _ => None,
    }
}

/// Connects to the one with this key. Give it a time limit.
///
/// The other side only looks at our key after this. If it doesn't accept it, the next read says so.
pub async fn connect<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    me: &DeviceKey,
    them: PublicKey,
    purpose: Purpose,
) -> io::Result<(TlsStream<S>, Binding)> {
    let config = client(me, them, purpose).map_err(io::Error::other)?;
    // The standard wants a name, but nobody gets to see it.
    let name = ServerName::try_from("sepulkit").map_err(io::Error::other)?;
    let stream = TlsConnector::from(config).connect(name, stream).await?;
    let binding = Binding::of(stream.get_ref().1)?;
    Ok((stream.into(), binding))
}

/// Something that only the two ends of a connection know. Every connection has another one. RFC 9266
/// calls it `tls-exporter`.
pub struct Binding(pub(super) [u8; 32]);

impl Binding {
    fn of<Data>(connection: &ConnectionCommon<Data>) -> io::Result<Self> {
        let label = b"EXPORTER-Channel-Binding";
        let exported = connection.export_keying_material([0; 32], label, None);
        exported.map(Self).map_err(io::Error::other)
    }
}

/// How a host answers those that want to connect.
#[derive(Clone)]
pub struct Door(Arc<ServerConfig>);

impl Door {
    /// `standing` is asked for each connection.
    pub fn new<A: Into<Standing> + 'static>(
        me: &DeviceKey,
        purpose: Purpose,
        standing: impl Fn(&PublicKey) -> A + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let config = server(me, purpose, standing).map_err(io::Error::other)?;
        Ok(Self(config))
    }
}

/// How long a host waits until someone has understood that it's refused.
const LONGEST_GOODBYE: Duration = Duration::from_secs(1);

/// Somebody who has the right key.
pub struct Visitor<S> {
    pub stream: TlsStream<S>,
    pub binding: Binding,
    pub key: PublicKey,
    pub purpose: Purpose,
}

/// Lets somebody in who has the right key. Give it a time limit.
///
/// `door` chooses how to answer, once it's clear what the other one wants.
pub async fn accept<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    door: impl FnOnce(Purpose) -> Door,
) -> io::Result<Visitor<S>> {
    let start = LazyConfigAcceptor::new(Acceptor::default(), stream).await?;
    let wants = |purpose: Purpose| {
        let mut protocols = start.client_hello().alpn().into_iter().flatten();
        protocols.any(|protocol| protocol == purpose.protocol())
    };
    let purpose = match wants(Purpose::Pair) {
        true => Purpose::Pair,
        false => Purpose::Talk,
    };
    let Door(config) = door(purpose);
    match start.into_stream(config).into_fallible().await {
        Ok(stream) => {
            let (_, connection) = stream.get_ref();
            let key = connection.peer_certificates().and_then(<[_]>::first);
            let key = key.and_then(|key| PublicKey::from_der(key));
            let key = key.ok_or_else(|| io::Error::other("the device has sent no key"))?;
            // Whatever it wanted, this is what both have agreed on.
            let purpose = match connection.alpn_protocol() {
                Some(protocol) if protocol == Purpose::Pair.protocol() => Purpose::Pair,
                _ => Purpose::Talk,
            };
            let binding = Binding::of(connection)?;
            let stream = stream.into();
            Ok(Visitor {
                stream,
                binding,
                key,
                purpose,
            })
        }
        Err((error, stream)) => {
            let _ = timeout(LONGEST_GOODBYE, say_goodbye(stream)).await;
            Err(error)
        }
    }
}

/// The reason has already been sent. But if we closed the connection while something from the other
/// side is still on its way, Windows would throw the reason away before anyone has read it.
async fn say_goodbye(mut stream: impl AsyncRead + AsyncWrite + Unpin) {
    let _ = stream.shutdown().await;
    let mut rest = [0; 1024];
    // A device that's refused has sent its first message at most.
    for _ in 0..64 {
        if !matches!(stream.read(&mut rest).await, Ok(1..)) {
            return;
        }
    }
}

fn provider() -> Arc<CryptoProvider> {
    aws_lc_rs::default_provider().into()
}

fn client(me: &DeviceKey, them: PublicKey, purpose: Purpose) -> Result<Arc<ClientConfig>, Error> {
    let builder = ClientConfig::builder_with_provider(provider());
    let mut config = builder
        .with_protocol_versions(&[&TLS13])?
        // It's not dangerous, but stricter than usual: nobody but this one key will do.
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Known(move |key: &PublicKey| *key == them)))
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
            me.certified.clone(),
        )));
    config.alpn_protocols = vec![purpose.protocol().to_vec()];
    config.enable_sni = false;
    config.resumption = Resumption::disabled();
    config.enable_early_data = false;
    Ok(config.into())
}

fn server<A: Into<Standing> + 'static>(
    me: &DeviceKey,
    purpose: Purpose,
    standing: impl Fn(&PublicKey) -> A + Send + Sync + 'static,
) -> Result<Arc<ServerConfig>, Error> {
    let builder = ServerConfig::builder_with_provider(provider());
    let mut config = builder
        .with_protocol_versions(&[&TLS13])?
        .with_client_cert_verifier(Arc::new(Known(standing)))
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
            me.certified.clone(),
        )));
    config.alpn_protocols = vec![purpose.protocol().to_vec()];
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    config.max_early_data_size = 0;
    Ok(config.into())
}

/// Accepts the keys that are welcome according to this function.
struct Known<F>(F);

impl<A: Into<Standing>, F: Fn(&PublicKey) -> A> Known<F> {
    fn check(&self, key: &CertificateDer<'_>) -> Result<(), Error> {
        let key = PublicKey::from_der(key);
        let standing = key.map_or(Standing::Unknown, |key| (self.0)(&key).into());
        // Each of these has its own alert, so the other side gets to know that it's about the key,
        // and not about the line.
        Err(match standing {
            Standing::Welcome => return Ok(()),
            Standing::Leaving => CertificateError::UnknownRevocationStatus.into(),
            Standing::Unknown => CertificateError::ApplicationVerificationFailure.into(),
        })
    }
}

impl<F> fmt::Debug for Known<F> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Known")
    }
}

/// Whether the other side has the private key as well.
fn has_private_key(
    message: &[u8],
    key: &CertificateDer<'_>,
    signature: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, Error> {
    let key = SubjectPublicKeyInfoDer::from(key.as_ref());
    let algorithms = aws_lc_rs::default_provider().signature_verification_algorithms;
    verify_tls13_signature_with_raw_key(message, &key, signature, &algorithms)
}

fn only_tls_13() -> Error {
    Error::General("only TLS 1.3 is possible".into())
}

impl<A: Into<Standing>, F: Fn(&PublicKey) -> A + Send + Sync> ServerCertVerifier for Known<F> {
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(key).map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(only_tls_13())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        has_private_key(message, key, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl<A: Into<Standing>, F: Fn(&PublicKey) -> A + Send + Sync> ClientCertVerifier for Known<F> {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        key: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(key).map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(only_tls_13())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        has_private_key(message, key, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use rustls::HandshakeKind;
    use tokio::net::{TcpListener, TcpStream};

    use super::*;
    use crate::remote::{code::Code, key::Side};

    fn new_device() -> DeviceKey {
        DeviceKey::load(tempfile::tempdir().unwrap().path()).unwrap()
    }

    /// What a host does with the next one who knocks.
    async fn host(
        listener: &TcpListener,
        door: impl FnOnce(Purpose) -> Door,
    ) -> io::Result<PublicKey> {
        let (stream, _) = listener.accept().await?;
        let Visitor {
            mut stream, key, ..
        } = accept(stream, door).await?;
        let mut hello = [0; 5];
        stream.read_exact(&mut hello).await?;
        stream.write_all(&hello).await?;
        stream.shutdown().await?;
        Ok(key)
    }

    /// Sends something at once, like a real device, and returns what comes back.
    async fn device(
        listener: &TcpListener,
        me: &DeviceKey,
        them: PublicKey,
        purpose: Purpose,
    ) -> io::Result<Vec<u8>> {
        let stream = TcpStream::connect(listener.local_addr()?).await?;
        let (mut stream, _) = connect(stream, me, them, purpose).await?;
        stream.write_all(b"hello").await?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await?;
        Ok(answer)
    }

    fn only(me: &DeviceKey, purpose: Purpose, known: PublicKey) -> Door {
        Door::new(me, purpose, move |key| *key == known).unwrap()
    }

    #[tokio::test]
    async fn two_devices_that_know_each_other_get_together() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (server, laptop) = (new_device(), new_device());
        let (server_key, laptop_key) = (server.public(), laptop.public());

        let door = |purpose| {
            assert_eq!(purpose, Purpose::Talk);
            only(&server, purpose, laptop_key)
        };
        let (seen, answer) = tokio::join!(
            host(&listener, door),
            device(&listener, &laptop, server_key, Purpose::Talk)
        );

        assert_eq!(seen.unwrap(), laptop_key);
        assert_eq!(answer.unwrap(), b"hello");
    }

    #[tokio::test]
    async fn nobody_else_gets_in_and_everyone_learns_why() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (server, laptop, other) = (new_device(), new_device(), new_device());
        let (server_key, laptop_key) = (server.public(), laptop.public());
        let talk = Purpose::Talk;

        // Several times, because it's a question of time whether the reason arrives.
        for round in 0..20 {
            let (standing, expected) = match round % 2 {
                0 => (Standing::Unknown, Trouble::Refused),
                _ => (Standing::Leaving, Trouble::Leaving),
            };
            let door = |purpose| Door::new(&server, purpose, move |_| standing).unwrap();
            let (seen, answer) = tokio::join!(
                host(&listener, door),
                device(&listener, &laptop, server_key, talk)
            );
            assert_eq!(trouble(&seen.unwrap_err()), Some(Trouble::OtherKey));
            assert_eq!(trouble(&answer.unwrap_err()), Some(expected));
        }

        // Another computer has got the address of the server.
        let door = |purpose| only(&other, purpose, laptop_key);
        let (seen, answer) = tokio::join!(
            host(&listener, door),
            device(&listener, &laptop, server_key, talk)
        );
        assert_eq!(trouble(&seen.unwrap_err()), Some(Trouble::Refused));
        assert_eq!(trouble(&answer.unwrap_err()), Some(Trouble::OtherKey));

        // It knows this device, but it doesn't wait for a code.
        let door = |_| only(&server, talk, laptop_key);
        let (seen, answer) = tokio::join!(
            host(&listener, door),
            device(&listener, &laptop, server_key, Purpose::Pair)
        );
        assert!(seen.is_err());
        assert_eq!(trouble(&answer.unwrap_err()), Some(Trouble::OtherProtocol));
    }

    #[tokio::test]
    async fn a_code_only_works_with_itself() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let code = Code::random().unwrap();
        for (typed, is_right) in [(code.clone(), true), (Code::random().unwrap(), false)] {
            let door = |purpose| {
                assert_eq!(purpose, Purpose::Pair);
                let keys = code.keys().unwrap();
                only(&keys.host, purpose, keys.device.public())
            };
            let keys = typed.keys().unwrap();
            let (seen, answer) = tokio::join!(
                host(&listener, door),
                device(&listener, &keys.device, keys.host.public(), Purpose::Pair)
            );
            assert_eq!(seen.is_ok(), is_right);
            match answer {
                Ok(answer) => assert!(is_right && answer == b"hello"),
                // So the device has said nothing that depends on its code.
                Err(error) => assert_eq!(trouble(&error), Some(Trouble::OtherKey)),
            }
        }
    }

    /// Otherwise, a device could come back after it was locked out.
    #[tokio::test]
    async fn nobody_comes_back_without_a_whole_handshake() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (server, laptop) = (new_device(), new_device());
        let laptop_key = laptop.public();
        let mut wants_more = client(&laptop, server.public(), Purpose::Talk).unwrap();
        let config = Arc::get_mut(&mut wants_more).unwrap();
        config.resumption = Resumption::in_memory_sessions(8);
        config.enable_early_data = true;

        for _ in 0..3 {
            let door = |purpose| only(&server, purpose, laptop_key);
            let visit = async {
                let stream = TcpStream::connect(listener.local_addr()?).await?;
                let name = ServerName::try_from("sepulkit").unwrap();
                let connector = TlsConnector::from(wants_more.clone());
                let mut stream = connector.connect(name, stream).await?;
                stream.write_all(b"hello").await?;
                let mut answer = Vec::new();
                stream.read_to_end(&mut answer).await?;
                let (_, connection) = stream.get_ref();
                assert_eq!(connection.handshake_kind(), Some(HandshakeKind::Full));
                assert_eq!(connection.tls13_tickets_received(), 0);
                assert!(!connection.is_early_data_accepted());
                Ok::<_, io::Error>(answer)
            };
            let (seen, answer) = tokio::join!(host(&listener, door), visit);
            assert_eq!(seen.unwrap(), laptop_key);
            assert_eq!(answer.unwrap(), b"hello");
        }
    }

    /// Otherwise, whoever has a code could introduce themselves with the key of somebody else.
    #[tokio::test]
    async fn a_proof_only_counts_for_one_side_of_one_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (server, laptop) = (new_device(), new_device());
        let (server_key, laptop_key) = (server.public(), laptop.public());
        let meet = async || {
            let visit = async {
                let stream = TcpStream::connect(listener.local_addr()?).await?;
                connect(stream, &laptop, server_key, Purpose::Talk).await
            };
            let answer = async {
                let (stream, _) = listener.accept().await?;
                accept(stream, |purpose| only(&server, purpose, laptop_key)).await
            };
            let (there, here) = tokio::join!(visit, answer);
            (there.unwrap().1, here.unwrap().binding)
        };
        let (at_laptop, at_server) = meet().await;
        let (of_another, _) = meet().await;

        let proof = laptop.prove(Side::Device, &at_laptop).unwrap();
        let is_good = |key: PublicKey, side, binding| key.is_proved(&proof, side, binding);
        assert!(is_good(laptop_key, Side::Device, &at_server));
        assert!(!is_good(laptop_key, Side::Host, &at_server));
        assert!(!is_good(laptop_key, Side::Device, &of_another));
        assert!(!is_good(server_key, Side::Device, &at_server));
    }

    #[tokio::test]
    async fn other_programs_get_nothing() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (server, laptop) = (new_device(), new_device());
        for greeting in [
            &b"GET / HTTP/1.1\r\nHost: 192.168.1.20\r\n\r\n"[..],
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n",
            b"SSH-2.0-OpenSSH_10.2\r\n",
            &[0; 2_000],
        ] {
            let knock = async {
                let mut stream = TcpStream::connect(listener.local_addr()?).await?;
                stream.write_all(greeting).await?;
                stream.shutdown().await?;
                let mut answer = Vec::new();
                let _ = stream.read_to_end(&mut answer).await;
                Ok::<_, io::Error>(answer)
            };
            let door = |purpose| only(&server, purpose, laptop.public());
            let (seen, answer) = tokio::join!(host(&listener, door), knock);
            assert!(seen.is_err());
            // At most what TLS says about it.
            assert!(answer.unwrap().len() < 10);
        }

        // And the other way round: something else has the port of the server.
        let web = async {
            let (mut stream, _) = listener.accept().await?;
            stream
                .write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
                .await?;
            stream.shutdown().await
        };
        let (_, answer) = tokio::join!(
            web,
            device(&listener, &laptop, server.public(), Purpose::Talk)
        );
        assert_eq!(trouble(&answer.unwrap_err()), Some(Trouble::NotSepulkit));
    }
}
