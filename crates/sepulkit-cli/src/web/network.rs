//! Keeps strangers out of the user's own network.
//!
//! A page in the web can lead to any address, also to the user's router, and a single request can make such
//! a device do something. So if a page comes from far away, the next one has to, as well. The connection
//! itself sees to that when it looks up where the server is. If somebody had looked before that, the
//! stranger could have given another answer in the meantime.

use std::{
    env,
    error::Error,
    fmt,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use if_addrs::IfAddr;
use reqwest::{
    Response,
    dns::{Addrs, Name, Resolve, Resolving},
};
use sepulkit_link::FAR_MARK;
use tokio::net::lookup_host;
use url::Url;

/// How to find out where servers are. Tests have a world of their own.
pub struct Network {
    pub names: Arc<dyn Resolve>,
    pub is_near: fn(IpAddr) -> bool,
    /// Whether not even the first address may be in the user's own network.
    pub only_far: bool,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            names: Arc::new(Names),
            is_near: is_near_address,
            only_far: env::var_os(FAR_MARK).is_some(),
        }
    }
}

impl Network {
    pub fn guard(&self, url: &Url) -> Arc<Guard> {
        Arc::new(Guard {
            names: self.names.clone(),
            is_near: self.is_near,
            server: url.host_str().unwrap_or_default().to_owned(),
            refusal: Mutex::default(),
            given: Arc::default(),
        })
    }
}

/// Asks the system.
struct Names;

impl Resolve for Names {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            // The connection knows the port.
            let found = lookup_host((name.as_str(), 0)).await?;
            Ok(Box::new(found.collect::<Vec<_>>().into_iter()) as Addrs)
        })
    }
}

/// Decides where the connections to a server may lead.
pub struct Guard {
    names: Arc<dyn Resolve>,
    is_near: fn(IpAddr) -> bool,
    /// If there's a proxy, its name comes here instead, and that one may be anywhere.
    server: String,
    /// What to say if the server is in the own network. Without this, it may be there.
    refusal: Mutex<Option<String>>,
    /// The addresses from which the connection could choose.
    given: Arc<Mutex<Vec<IpAddr>>>,
}

fn lock<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Guard {
    /// Counts from the next look-up on.
    pub fn refuse_near(&self, refusal: Option<String>) {
        *lock(&self.refusal) = refusal;
    }

    /// Whether this answer has come from the own network. If a proxy has passed it on, nobody knows, and
    /// the address is that of the proxy.
    pub fn is_from_near(&self, answer: &Response) -> bool {
        let from = answer.remote_addr().map(|from| from.ip());
        from.is_some_and(|from| (self.is_near)(from) && lock(&self.given).contains(&from))
    }
}

impl Resolve for Guard {
    fn resolve(&self, name: Name) -> Resolving {
        if name.as_str() != self.server {
            return self.names.resolve(name);
        }
        let found = self.names.resolve(name);
        let refusal = lock(&self.refusal).clone();
        let (is_near, given) = (self.is_near, self.given.clone());
        Box::pin(async move {
            let mut found: Vec<SocketAddr> = found.await?.collect();
            if let Some(refusal) = refusal {
                found.retain(|address| !is_near(address.ip()));
                if found.is_empty() {
                    return Err(OwnNetwork(refusal).into());
                }
            }
            *lock(&given) = found.iter().map(SocketAddr::ip).collect();
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// The server is only there, and it mustn't be. This says it to the user.
#[derive(Debug)]
pub struct OwnNetwork(String);

impl fmt::Display for OwnNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for OwnNetwork {}

/// Whether an address already says that it's this computer or one in the same network. The connection
/// doesn't look these up.
pub fn is_near(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default().to_lowercase();
    match host.trim_matches(['[', ']']).parse() {
        Ok(address) => is_near_address(address),
        Err(_) => {
            let host = host.trim_end_matches('.');
            let ends = [".localhost", ".local", ".lan", ".home.arpa", ".internal"];
            !host.contains('.') || ends.iter().any(|end| host.ends_with(end))
        }
    }
}

fn is_near_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            // Tailscale and others use this one.
            let is_shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64;
            let is_nowhere = ip.is_unspecified() || ip.is_broadcast();
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || is_shared || is_nowhere
        }
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(ip) => is_near_address(ip.into()),
            None => {
                let is_nowhere = ip == Ipv6Addr::UNSPECIFIED;
                ip.is_loopback()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local()
                    || is_nowhere
                    || is_neighbour(ip)
            }
        },
    }
}

/// Everybody at home has such an address in the internet, too. Only its beginning says that it's the same network.
fn is_neighbour(address: Ipv6Addr) -> bool {
    let own = if_addrs::get_if_addrs().unwrap_or_default();
    own.iter().any(|own| match &own.addr {
        IfAddr::V6(own) => have_same_start(own.ip, address, own.prefixlen),
        IfAddr::V4(_) => false,
    })
}

pub fn have_same_start(one: Ipv6Addr, other: Ipv6Addr, bits: u8) -> bool {
    let same = (one.to_bits() ^ other.to_bits()).leading_zeros();
    // With a few bits, it's no network but the way to all others.
    bits >= 8 && same >= bits.into()
}
