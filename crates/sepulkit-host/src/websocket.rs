//! The WebSocket for AHP clients that aren't from Sepulkit.
//!
//! Other local agent servers were taken over because they trusted everyone who could reach them:
//! web pages in the user's browser, and any other program (CVE-2026-22812, CVE-2026-25253). So
//! this one is off unless the user turns it on, it only listens on this machine, it wants a key,
//! and it turns away web pages. They can't leave out the `Origin` header, and they can't choose
//! what's in it.

use std::{
    fs, io,
    io::Write,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};

use sepulkit_link::{frugal::Frugal, pipe::LONGEST_REQUEST};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{
        handshake::server::{ErrorResponse, Request, Response},
        http::{StatusCode, header},
        protocol::WebSocketConfig,
    },
};
use uuid::Uuid;

use crate::{
    connection::{self, WebSocket, Who},
    host::Host,
};

/// VS Code's own window is a web page as well, but one that comes from its installation. No website
/// can have this origin, and what extensions show in a window has another one, too.
const VS_CODE: &str = "vscode-file://vscode-app";

const LONGEST_HANDSHAKE: Duration = Duration::from_secs(10);

/// How many may try to get in at the same time.
const MOST_STRANGERS: usize = 32;

/// What a client has to know. The user copies it from the file.
pub struct Key(String);

impl Key {
    /// Reads the key from the folder, or makes a new one.
    pub fn load(folder: &Path) -> io::Result<Self> {
        let path = folder.join("websocket-key");
        match fs::read_to_string(&path) {
            Ok(key) if key.trim().len() >= 32 => return Ok(Self(key.trim().to_owned())),
            // Somebody has emptied it, probably to get a new one.
            Ok(_) => fs::remove_file(&path)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        // Each has 122 random bits from the system.
        let key = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&path)?.write_all(key.as_bytes())?;
        Ok(Self(key))
    }

    /// Takes the same time for every wrong key of the same length.
    fn is(&self, other: &str) -> bool {
        let pairs = self.0.bytes().zip(other.bytes());
        self.0.len() == other.len() && pairs.fold(0, |sum, (a, b)| sum | (a ^ b)) == 0
    }
}

pub async fn bind(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await
}

pub async fn listen(host: Arc<Host>, listener: TcpListener, key: Key) {
    let key = Arc::new(key);
    let strangers = Arc::new(Semaphore::new(MOST_STRANGERS));
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            () = host.stop.cancelled() => return,
        };
        let stream = match accepted {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::warn!(%error, "couldn't accept a WebSocket client");
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Ok(stranger) = strangers.clone().try_acquire_owned() else {
            continue;
        };
        let (host, key) = (host.clone(), key.clone());
        tokio::spawn(async move {
            let stream = welcome(stream, &key).await;
            drop(stranger);
            if let Some(stream) = stream {
                let ends = connection::over_websocket(stream);
                connection::serve(host, ends, Who::Here).await;
            }
        });
    }
}

async fn welcome(stream: TcpStream, key: &Key) -> Option<WebSocket> {
    let _ = stream.set_nodelay(true);
    let config = WebSocketConfig::default()
        .max_message_size(Some(LONGEST_REQUEST))
        .max_frame_size(Some(LONGEST_REQUEST));
    #[allow(clippy::result_large_err, reason = "the library wants this type")]
    let check = |request: &Request, response: Response| match check(request, key) {
        Ok(()) => Ok(response),
        Err((status, reason)) => {
            tracing::warn!(reason, "turned away a WebSocket client");
            let mut refusal = ErrorResponse::new(Some(reason.to_owned()));
            *refusal.status_mut() = status;
            Err(refusal)
        }
    };
    let handshake = accept_hdr_async_with_config(Frugal::new(stream), check, Some(config));
    match timeout(LONGEST_HANDSHAKE, handshake).await {
        Ok(Ok(stream)) => Some(stream),
        Ok(Err(error)) => {
            tracing::debug!(%error, "a WebSocket client didn't get in");
            None
        }
        Err(_) => None,
    }
}

fn check(request: &Request, key: &Key) -> Result<(), (StatusCode, &'static str)> {
    let header = |name| request.headers().get(name).map(|value| value.to_str());
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    if !origins.all(|origin| origin == VS_CODE) {
        return Err((StatusCode::FORBIDDEN, "Web pages can't use this."));
    }
    // A page could give this machine a name of its own, but not this one.
    let is_ours = |name: &str| {
        let name = name.rsplit_once(':').map_or(name, |(name, _)| name);
        matches!(name, "127.0.0.1" | "localhost")
    };
    if !header(header::HOST).is_some_and(|host| host.is_ok_and(is_ours)) {
        return Err((StatusCode::FORBIDDEN, "The host has to be localhost."));
    }
    let bearer = header(header::AUTHORIZATION).and_then(Result::ok);
    let bearer = bearer.and_then(|value| value.strip_prefix("Bearer "));
    // Some clients can only be given an address. VS Code says `tkn`.
    let pairs = request.uri().query().unwrap_or_default().split('&');
    let pairs = pairs.filter_map(|pair| pair.split_once('='));
    let in_address = pairs.filter_map(|(name, key)| matches!(name, "key" | "tkn").then_some(key));
    match bearer.into_iter().chain(in_address).any(|it| key.is(it)) {
        true => Ok(()),
        false => Err((StatusCode::UNAUTHORIZED, "The key is missing or wrong.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(address: &str, headers: &[(&str, &str)]) -> Option<StatusCode> {
        let mut request = Request::builder().uri(address);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let key = Key("k".repeat(64));
        let request = request.body(()).unwrap();
        check(&request, &key).err().map(|(status, _)| status)
    }

    #[test]
    fn only_programs_on_this_machine_that_know_the_key_get_in() {
        let key = "k".repeat(64);
        let bearer = format!("Bearer {key}");
        let host = ("Host", "127.0.0.1:4242");
        let right = ("Authorization", bearer.as_str());

        assert_eq!(answer("/", &[host, right]), None);
        assert_eq!(answer("/", &[("Host", "localhost:4242"), right]), None);
        assert_eq!(answer(&format!("/?a=b&key={key}"), &[host]), None);
        let vs_code = ("Origin", "vscode-file://vscode-app");
        assert_eq!(answer(&format!("/?tkn={key}"), &[host, vs_code]), None);

        let wrong = Some(StatusCode::UNAUTHORIZED);
        assert_eq!(answer("/", &[host]), wrong);
        assert_eq!(answer("/?key=", &[host]), wrong);
        assert_eq!(answer("/", &[host, ("Authorization", "Bearer kkk")]), wrong);
        assert_eq!(answer("/?tkn=k", &[host, vs_code]), wrong);

        let forbidden = Some(StatusCode::FORBIDDEN);
        let page = ("Origin", "https://example.com");
        assert_eq!(answer("/", &[host, right, page]), forbidden);
        assert_eq!(answer("/", &[host, right, ("Origin", "null")]), forbidden);
        assert_eq!(answer("/", &[host, right, vs_code, page]), forbidden);
        for other in [
            "vscode-webview://0cc4d6e1-8b1c-4f0e-9d0c-1f7b1c9f0a5e",
            "vscode-file://vscode-app.example.com",
            "vscode-file://evil.example",
            "https://vscode-app",
        ] {
            let other = answer("/", &[host, right, ("Origin", other)]);
            assert_eq!(other, forbidden);
        }
        assert_eq!(
            answer("/", &[("Host", "evil.example:4242"), right]),
            forbidden
        );
        assert_eq!(answer("/", &[right]), forbidden);
    }

    #[test]
    fn the_key_stays_the_same_until_the_user_removes_it() {
        let folder = tempfile::tempdir().unwrap();
        let key = Key::load(folder.path()).unwrap().0;
        assert_eq!(key.len(), 64);
        assert_eq!(Key::load(folder.path()).unwrap().0, key);

        fs::write(folder.path().join("websocket-key"), "").unwrap();
        assert_ne!(Key::load(folder.path()).unwrap().0, key);
    }
}
