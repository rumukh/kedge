//! Where a device can be reached.

use std::{
    fmt,
    net::{IpAddr, Ipv6Addr},
    str::FromStr,
};

use serde::{Deserialize, Serialize};

/// Nobody else has registered this one.
pub const PORT: u16 = 7373;

/// The longest name in DNS.
const LONGEST_HOST: usize = 253;

/// An IP address or a name, and a port.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Address {
    pub host: String,
    pub port: u16,
}

impl Address {
    pub fn new(host: impl fmt::Display, port: u16) -> Self {
        let host = host.to_string();
        Self { host, port }
    }

    /// `None` if it's a name.
    pub fn ip(&self) -> Option<IpAddr> {
        self.host.parse().ok()
    }
}

/// Without the port if it's the usual one.
impl fmt::Display for Address {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.port {
            PORT => formatter.write_str(&self.host),
            port if self.host.contains(':') => write!(formatter, "[{}]:{port}", self.host),
            port => write!(formatter, "{}:{port}", self.host),
        }
    }
}

/// The error is for the user.
impl FromStr for Address {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let wrong = || {
            let text = text.escape_debug();
            format!("\"{text}\" isn't an address. It has to look like `192.168.1.20` or `server`.")
        };
        let whole_host = text
            .strip_prefix('[')
            .and_then(|text| text.strip_suffix(']'));
        let (host, port) = if text.parse::<Ipv6Addr>().is_ok() {
            (text, None)
        } else if let Some(host) = whole_host {
            (host, None)
        } else {
            match text.rsplit_once(':') {
                Some((host, port)) => {
                    let host = host
                        .strip_prefix('[')
                        .map_or(Some(host), |it| it.strip_suffix(']'));
                    (host.ok_or_else(wrong)?, Some(port))
                }
                None => (text, None),
            }
        };
        let port = match port.map(str::parse) {
            None => PORT,
            Some(Ok(port)) if port > 0 => port,
            Some(_) => return Err(wrong()),
        };
        // It goes to the system's resolver, and it may come from another device.
        let is_name = |host: &str| {
            let is_fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_');
            !host.is_empty() && host.len() <= LONGEST_HOST && host.chars().all(is_fine)
        };
        match host.parse::<IpAddr>().is_ok() || is_name(host) && !host.starts_with('-') {
            true => Ok(Self::new(host, port)),
            false => Err(wrong()),
        }
    }
}

impl From<Address> for String {
    fn from(address: Address) -> Self {
        address.to_string()
    }
}

impl TryFrom<String> for Address {
    type Error = String;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

/// Whether an address belongs to a private network, such as a LAN or Tailscale. Nobody on the
/// internet can have one.
pub fn is_private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            // The last one is for networks behind the one of a provider. Tailscale uses it, too.
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || (a == 100 && b & 192 == 64)
        }
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_write_addresses_in_many_ways() {
        for (typed, host, port) in [
            ("192.168.1.20", "192.168.1.20", PORT),
            (" server ", "server", PORT),
            (
                "server.tail1234.ts.net:7400",
                "server.tail1234.ts.net",
                7400,
            ),
            ("fd7a:115c:a1e0::1", "fd7a:115c:a1e0::1", PORT),
            ("[fd7a:115c:a1e0::1]", "fd7a:115c:a1e0::1", PORT),
            ("[fd7a:115c:a1e0::1]:7400", "fd7a:115c:a1e0::1", 7400),
        ] {
            let address: Address = typed.parse().unwrap();
            assert_eq!(address, Address::new(host, port), "{typed}");
            assert_eq!(address.to_string().parse(), Ok(address));
        }
        for wrong in [
            "",
            "http://192.168.1.20",
            "server:",
            "server:0",
            "server:99999",
            "[server",
            "a b",
            "-oProxyCommand=x",
            "a\u{202e}b",
            &"x".repeat(300),
        ] {
            assert!(wrong.parse::<Address>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn only_private_networks_are_private() {
        let is_private = |ip: &str| is_private(ip.parse().unwrap());
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.20",
            "169.254.7.7",
            "100.64.0.1",
            "100.127.255.255",
            "::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "::ffff:192.168.1.20",
        ] {
            assert!(is_private(ip), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            "172.32.0.1",
            "100.63.255.255",
            "100.128.0.1",
            "192.169.1.1",
            "0.0.0.0",
            "2001:db8::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_private(ip), "{ip}");
        }
    }
}
