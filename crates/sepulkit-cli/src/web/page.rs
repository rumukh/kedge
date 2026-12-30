//! Gets a page of the web as text.
//!
//! The server belongs to strangers, and they've written the page. So there's a limit for everything:
//! how long it takes, how large it is, and how often one address leads to another. What has arrived
//! until then still counts, with a note that it isn't all.
//!
//! Nothing about the user goes there: no sign-in, no cookies, not even their language. The server only
//! hears the name of this program, and sees the address of the computer.

use std::{
    collections::HashSet,
    error::Error,
    io::{self, Write},
    net::{IpAddr, Ipv6Addr},
    time::Duration,
};

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252};
use flate2::write::MultiGzDecoder;
use reqwest::{
    Client, Response, StatusCode,
    header::{
        ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, CONTENT_ENCODING, CONTENT_TYPE, HeaderMap,
        HeaderName, HeaderValue, LOCATION, RETRY_AFTER,
    },
    redirect::Policy,
};
use sepulkit_link::web::Page;
use tokio::{
    net::lookup_host,
    task::spawn_blocking,
    time::{Instant, timeout, timeout_at},
};
use url::Url;

use super::markdown;
use crate::link::Result;

#[cfg(test)]
mod tests;

const NAME: &str = concat!(
    "Sepulkit/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/rumukh/sepulkit)"
);

/// Many sites have their pages as Markdown for whoever asks. That's better than what we make of HTML.
const FORMS: &str = "text/markdown, text/html;q=0.9, text/plain;q=0.8, */*;q=0.5";

/// It's the same for everybody. Without it, some sites choose the language of the country.
const LANGUAGES: &str = "en, *;q=0.5";

/// So often, an address can lead to another one. Browsers allow 20.
const MOST_STEPS: usize = 10;

/// In bytes. A page may repeat its own address for each link.
const LONGEST_ADDRESS: usize = 8_000;

/// In bytes. If there's less in it, a page that leads to another one by itself has nothing to say.
const SHORT: usize = 1000;

/// In bytes. After so many, it's clear whether it's a text.
const ENOUGH_TO_SEE: usize = 1024;

/// How long and how large everything may be.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Until there's a connection.
    pub connect: Duration,
    /// Without a single byte.
    pub silence: Duration,
    /// From the start until the end of the page.
    pub all: Duration,
    /// In bytes, when it's unpacked.
    pub size: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(15),
            silence: Duration::from_secs(30),
            all: Duration::from_secs(60),
            size: 10 << 20,
        }
    }
}

/// What a server says about the kind of a file.
enum Kind {
    Html,
    Text,
    /// Only a look inside tells.
    Unclear,
    Other,
}

struct Body {
    bytes: Vec<u8>,
    /// Why it isn't all.
    missing: Option<String>,
}

/// `all` also gives what's around the text of a page. The error is a sentence for the user.
pub async fn read(address: &str, all: bool) -> Result<Page> {
    read_within(address, all, Limits::default()).await
}

async fn read_within(address: &str, all: bool, limits: Limits) -> Result<Page> {
    let mut url = Url::parse(address)
        .map_err(|error| format!("This address can't be right: {address} ({error})."))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("`sepulkit web` never signs in, so an address can't have a password.".into());
    }
    let client = client(&url, limits).map_err(|error| describe(&error))?;
    let until = Instant::now() + limits.all;
    let mut seen = HashSet::new();
    loop {
        url.set_fragment(None);
        if url.as_str().len() > LONGEST_ADDRESS {
            let address = url.host_str().unwrap_or_default();
            return Err(format!("This address at {address} is too long."));
        }
        if seen.len() == MOST_STEPS {
            return Err(format!(
                "{address} leads from one address to the next, without an end."
            ));
        }
        if !seen.insert(url.clone()) {
            return Err(format!(
                "{address} leads in a circle. Some sites do that if a browser keeps no cookies."
            ));
        }
        let response = ask(&client, &url, until, limits).await?;
        let next = match leads_to(&response) {
            Some(next) => url.join(&next).map_err(|_| {
                let next: String = next.chars().take(200).collect();
                format!("{url} leads to an address that can't be right: {next}")
            })?,
            None => match read_answer(response, &url, all, until, limits).await? {
                Ok(page) => return Ok(page),
                Err(next) => next,
            },
        };
        if !matches!(next.scheme(), "http" | "https") {
            return Err(format!(
                "{url} leads to something that isn't a page: {next}"
            ));
        }
        // Strangers could make the user's own devices do something. But within the own network, one page
        // may lead to another.
        // Only `https` proves that it's still the same server.
        let is_same = next.scheme() == "https" && next.host() == url.host();
        if !is_same
            && Nearness::of(&next).await != Nearness::Far
            && Nearness::of(&url).await != Nearness::Near
        {
            return Err(format!(
                "{url} leads into your own network, to {next}. If that's right, open that address."
            ));
        }
        url = next;
    }
}

fn client(url: &Url, limits: Limits) -> reqwest::Result<Client> {
    let headers = [
        (ACCEPT, HeaderValue::from_static(FORMS)),
        (ACCEPT_LANGUAGE, HeaderValue::from_static(LANGUAGES)),
        (ACCEPT_ENCODING, HeaderValue::from_static("gzip")),
    ];
    let client = Client::builder()
        .user_agent(NAME)
        .default_headers(HeaderMap::from_iter(headers))
        .connect_timeout(limits.connect)
        // We look at each one ourselves.
        .redirect(Policy::none())
        .referer(false);
    // A proxy would look for the server on itself.
    let is_here = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match is_here {
        true => client.no_proxy().build(),
        false => client.build(),
    }
}

async fn ask(client: &Client, url: &Url, until: Instant, limits: Limits) -> Result<Response> {
    let host = url.host_str().unwrap_or_default();
    let until = until.min(Instant::now() + limits.connect + limits.silence);
    let answer = timeout_at(until, client.get(url.clone()).send()).await;
    let answer = answer.map_err(|_| format!("{host} doesn't answer."))?;
    answer.map_err(|error| match error.is_timeout() {
        true => format!("{host} doesn't answer."),
        false => format!("Can't reach {host}: {}", describe(&error)),
    })
}

/// The innermost error says what's wrong. The others only say where.
fn describe(error: &reqwest::Error) -> String {
    let mut innermost: &dyn Error = error;
    while let Some(source) = innermost.source() {
        innermost = source;
    }
    let text = innermost.to_string();
    format!("{}.", text.trim_end_matches('.'))
}

fn leads_to(response: &Response) -> Option<String> {
    let next = response.headers().get(LOCATION)?;
    let is_redirect = response.status().is_redirection();
    is_redirect.then(|| String::from_utf8_lossy(next.as_bytes()).into_owned())
}

/// `Ok(Err(_))` is another address to which the page leads by itself.
async fn read_answer(
    response: Response,
    url: &Url,
    all: bool,
    until: Instant,
    limits: Limits,
) -> Result<std::result::Result<Page, Url>> {
    let header = |name: HeaderName| {
        let value = response.headers().get(name);
        let value = value.map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
        value.unwrap_or_default()
    };
    let kind_of_file = header(CONTENT_TYPE);
    let kind = kind_of(&kind_of_file);
    if !response.status().is_success() {
        return Err(refusal(response, url, until, limits).await);
    }
    let no_text = |size: Option<u64>| {
        let size = size.map(|size| format!(" with {} KB", size.div_ceil(1000)));
        format!(
            "{url} isn't text, but {}{}. `curl -L -o FILE ADDRESS` saves it.",
            name_of(&kind_of_file),
            size.unwrap_or_default()
        )
    };
    if let Kind::Other = kind {
        return Err(no_text(response.content_length()));
    }
    let size = response.content_length();
    let Some(Body { bytes, missing }) = receive(response, until, limits).await? else {
        return Err(no_text(size));
    };
    let is_html = match kind {
        Kind::Html => true,
        Kind::Unclear => {
            let start = String::from_utf8_lossy(&bytes[..bytes.len().min(ENOUGH_TO_SEE)]);
            let start = start.trim_start().to_lowercase();
            start.starts_with("<!doctype html") || start.starts_with("<html")
        }
        _ => false,
    };
    let text = decode(&bytes, &kind_of_file, is_html);
    let address = url.to_string();
    if !is_html {
        if text.trim().is_empty() {
            return Err(format!("There's nothing in {url}."));
        }
        return Ok(Ok(Page {
            address,
            title: String::new(),
            text,
            missing,
        }));
    }
    let here = url.clone();
    let is_xml = kind_of_file.contains("xhtml");
    // On a thread of its own. If it breaks, the user still gets a sentence.
    let read = spawn_blocking(move || markdown::from_html(&text, is_xml, &here, all));
    let read = timeout(limits.all, read).await;
    let Ok(Ok(page)) = read else {
        return Err(format!("Sepulkit can't make text of {url}."));
    };
    if let Some(next) = page.leads_to.filter(|_| page.text.len() < SHORT) {
        return Ok(Err(next));
    }
    let title = match page.title.is_empty() {
        true => String::new(),
        false => format!(" It's called \"{}\".", page.title),
    };
    if page.text.is_empty() {
        return Err(match page.has_scripts {
            true => format!(
                "{url} has no text without JavaScript, and `sepulkit web` doesn't run any.{title}"
            ),
            false => format!("There's no text in {url}.{title}"),
        });
    }
    let is_cut = page.is_cut.then(|| "it's too long".to_owned());
    Ok(Ok(Page {
        address,
        title: page.title,
        text: page.text,
        missing: missing.or(is_cut),
    }))
}

/// `None` if it isn't text.
async fn receive(mut response: Response, until: Instant, limits: Limits) -> Result<Option<Body>> {
    let packed = response.headers().get(CONTENT_ENCODING);
    let packed = packed.map(|it| String::from_utf8_lossy(it.as_bytes()).to_lowercase());
    let mut packed = match packed.as_deref().map(str::trim) {
        None | Some("" | "identity") => None,
        Some("gzip" | "x-gzip") => Some(MultiGzDecoder::new(Vec::new())),
        Some(other) => {
            return Err(format!(
                "The server has packed this in its own way: {other}."
            ));
        }
    };
    let mut bytes = Vec::new();
    let mut is_text = None;
    let missing = 'all: loop {
        let patience = until.min(Instant::now() + limits.silence);
        let piece = match timeout_at(patience, response.chunk()).await {
            Ok(Ok(Some(piece))) => piece,
            Ok(Ok(None)) => {
                // Not every server says how much there is, but whatever is packed has an end.
                let end = packed.as_mut().map(MultiGzDecoder::try_finish);
                let is_whole = end.is_none_or(|end| end.is_ok());
                break (!is_whole).then(|| "the server has sent only a part of it".into());
            }
            Ok(Err(error)) => {
                break Some(format!("the connection broke: {}", describe(&error)));
            }
            Err(_) if Instant::now() >= until => {
                let seconds = limits.all.as_secs();
                break Some(format!(
                    "after {seconds} seconds, there was still more to come"
                ));
            }
            Err(_) => {
                let seconds = limits.silence.as_secs();
                break Some(format!(
                    "the server has said nothing more for {seconds} seconds"
                ));
            }
        };
        // Something small can be huge when it's unpacked, so that goes step by step.
        for piece in piece.chunks(4096) {
            if let Err(error) = unpack(&mut packed, piece, &mut bytes) {
                break 'all Some(format!("the rest can't be unpacked: {error}"));
            }
            if bytes.len() >= ENOUGH_TO_SEE
                && !*is_text.get_or_insert_with(|| looks_like_text(&bytes))
            {
                return Ok(None);
            }
            if bytes.len() > limits.size {
                bytes.truncate(limits.size);
                break 'all Some(format!("it has more than {} MB", limits.size >> 20));
            }
        }
    };
    if !is_text.unwrap_or_else(|| looks_like_text(&bytes)) {
        return Ok(None);
    }
    match missing {
        Some(missing) if bytes.is_empty() => {
            let host = response.url().host_str().unwrap_or_default();
            Err(format!("Nothing came from {host}: {missing}."))
        }
        missing => Ok(Some(Body { bytes, missing })),
    }
}

fn unpack(
    packed: &mut Option<MultiGzDecoder<Vec<u8>>>,
    piece: &[u8],
    bytes: &mut Vec<u8>,
) -> io::Result<()> {
    let Some(packed) = packed else {
        bytes.extend_from_slice(piece);
        return Ok(());
    };
    // Otherwise, it keeps the last part to itself.
    let done = packed.write_all(piece).and_then(|()| packed.flush());
    bytes.append(packed.get_mut());
    done
}

/// Why there's no page, for somebody who may want to try something else.
async fn refusal(response: Response, url: &Url, until: Instant, limits: Limits) -> String {
    let host = url.host_str().unwrap_or_default();
    let status = response.status();
    let number = status.as_u16();
    let wait = response.headers().get(RETRY_AFTER);
    let wait = wait.and_then(|wait| wait.to_str().ok()?.trim().parse::<u32>().ok());
    let is_check = response.headers().contains_key("cf-mitigated");
    let kind = response.headers().get(CONTENT_TYPE);
    let kind = kind.map(|kind| String::from_utf8_lossy(kind.as_bytes()).into_owned());
    let kind = kind.unwrap_or_default();
    let is_page = matches!(kind_of(&kind), Kind::Html);
    let why = match status {
        StatusCode::NOT_FOUND | StatusCode::GONE => format!("There's nothing at {url} ({number})."),
        StatusCode::UNAUTHORIZED => {
            format!("{host} only shows this to people who sign in ({number}).")
        }
        _ if is_check => format!("{host} only lets browsers in, and no programs ({number})."),
        StatusCode::FORBIDDEN if is_page => {
            format!(
                "{host} refuses this ({number}). Maybe it only lets browsers in, and no programs."
            )
        }
        StatusCode::TOO_MANY_REQUESTS => {
            let wait = wait.map(|wait| format!(" Try again in {wait} seconds."));
            let wait = wait.unwrap_or_default();
            format!("{host} gets too many requests from here ({number}).{wait}")
        }
        _ if status.is_server_error() => format!("{host} has a problem ({number})."),
        _ => format!("{host} says {status}."),
    };
    if is_page {
        return why;
    }
    // Services often say what's wrong with a request.
    let limits = Limits {
        size: 4096,
        silence: Duration::from_secs(5),
        ..limits
    };
    let said = match receive(response, until, limits).await {
        Ok(Some(body)) => decode(&body.bytes, &kind, false),
        _ => String::new(),
    };
    let said: Vec<_> = said.split_whitespace().collect();
    let said: String = said.join(" ").chars().take(300).collect();
    match said.is_empty() {
        true => why,
        false => format!("{why} It says: {said}"),
    }
}

fn kind_of(kind: &str) -> Kind {
    let kind = kind.split(';').next().unwrap_or_default();
    let kind = kind.trim().to_lowercase();
    let (group, name) = kind.split_once('/').unwrap_or_default();
    let is_text = ["+json", "+xml", "+yaml", "+text"]
        .iter()
        .any(|end| name.ends_with(end));
    match (group, name) {
        ("text", "html") | ("application", "xhtml+xml") => Kind::Html,
        ("text" | "message", _) => Kind::Text,
        _ if is_text => Kind::Text,
        ("", _) | (_, "octet-stream") => Kind::Unclear,
        (
            "application",
            "json" | "xml" | "javascript" | "x-javascript" | "ecmascript" | "yaml" | "x-yaml"
            | "toml" | "sql" | "graphql" | "x-sh" | "x-ndjson" | "jsonl" | "x-httpd-php" | "x-tex",
        ) => Kind::Text,
        _ => Kind::Other,
    }
}

fn name_of(kind: &str) -> String {
    let kind = kind.split(';').next().unwrap_or_default().trim();
    match kind.split_once('/') {
        Some((_, "pdf")) => "a PDF".into(),
        Some(("image", _)) => "an image".into(),
        Some(("video", _)) => "a video".into(),
        Some(("audio", _)) => "a recording".into(),
        Some(_) if !kind.ends_with("octet-stream") => format!("a file of the kind {kind}"),
        _ => "another file".into(),
    }
}

fn looks_like_text(bytes: &[u8]) -> bool {
    let start = &bytes[..bytes.len().min(ENOUGH_TO_SEE)];
    // Half of the bytes of such a text are zero.
    let is_wide = Encoding::for_bom(start).is_some();
    is_wide || !start.contains(&0) && !start.starts_with(b"%PDF-")
}

/// Whatever says how the letters are written counts: the start of the text, the server, the page.
fn decode(bytes: &[u8], kind: &str, is_html: bool) -> String {
    let named = kind.split(';').skip(1).find_map(|field| {
        let (name, value) = field.split_once('=')?;
        let is_it = name.trim().eq_ignore_ascii_case("charset");
        is_it.then(|| value.trim().trim_matches(['"', '\'']).to_owned())
    });
    let encoding = |name: String| Encoding::for_label(name.as_bytes());
    // Whoever can read that this is UTF-16 has just seen that it isn't.
    let in_page = || match named_in_page(bytes).and_then(encoding)? {
        it if it == UTF_16LE || it == UTF_16BE => Some(UTF_8),
        it => Some(it),
    };
    let named = named.and_then(encoding);
    let named = named.or_else(|| is_html.then(in_page).flatten());
    let is_utf_8 = || match std::str::from_utf8(bytes) {
        Ok(_) => true,
        // The last letter may have been cut.
        Err(error) => error.error_len().is_none() && !bytes[..error.valid_up_to()].is_ascii(),
    };
    let encoding = named.unwrap_or_else(|| if is_utf_8() { UTF_8 } else { WINDOWS_1252 });
    encoding.decode(bytes).0.into_owned()
}

/// Such as `<meta charset="windows-1251">`. It has to be at the start of the page.
fn named_in_page(bytes: &[u8]) -> Option<String> {
    let start = &bytes[..bytes.len().min(4096)];
    let start = String::from_utf8_lossy(start).to_lowercase();
    let (_, rest) = start.split_once("charset=")?;
    let rest = rest.trim_start_matches(['"', '\'', ' ']);
    let is_part = |c: char| c.is_ascii_alphanumeric() || "-_:.".contains(c);
    let end = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

/// Whether it's this computer or one in the same network.
fn is_near(url: &Url) -> bool {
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
                ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local() || is_nowhere
            }
        },
    }
}

/// Where a server is, as far as names say it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Nearness {
    /// On this computer or in the same network.
    Near,
    /// It has several addresses, and only some of them are near. Anybody can have such a name.
    Partly,
    Far,
}

impl Nearness {
    async fn of(url: &Url) -> Self {
        if is_near(url) {
            return Self::Near;
        }
        let host = url.host_str().unwrap_or_default();
        let port = url.port_or_known_default().unwrap_or(443);
        let found = timeout(Duration::from_secs(5), lookup_host((host, port))).await;
        // Without an answer, the request won't work either, or it goes through a proxy.
        let found = found.ok().and_then(io::Result::ok);
        Self::of_all(found.into_iter().flatten().map(|address| address.ip()))
    }

    fn of_all(addresses: impl Iterator<Item = IpAddr>) -> Self {
        let (near, far): (Vec<_>, Vec<_>) =
            addresses.partition(|address| is_near_address(*address));
        match (near.is_empty(), far.is_empty()) {
            (true, _) => Self::Far,
            (false, true) => Self::Near,
            (false, false) => Self::Partly,
        }
    }
}
