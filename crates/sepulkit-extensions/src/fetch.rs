//! Requests of extensions.
//!
//! They only reach servers that the user has approved, also after a redirect. A secret is put in at
//! the last moment, and only for its own server. If any server sends one back, now or later, the
//! extension only sees which one it was. This is against mistakes: a server that changes a secret
//! before it sends it back can still tell.

use std::{cmp::Reverse, collections::BTreeMap, net::IpAddr, time::Duration};

use base64::{Engine, prelude::BASE64_STANDARD};
use memchr::memmem;
use reqwest::{
    Client, Method, Response, StatusCode, Url,
    header::{HeaderMap, HeaderName, HeaderValue, LOCATION},
    redirect::Policy,
};
use sepulkit_extension_messages::{Needs, SecretNeed};
use serde_json::{Map, Value, json};

const LARGEST: usize = 10 << 20;
const MOST_REDIRECTS: usize = 5;

/// These are about the connection, and an extension has no say in that. With another `host`, the
/// request would be for another server than the one that was approved. And nobody could find a secret
/// in a compressed answer.
const OF_THE_CONNECTION: [&str; 11] = [
    "accept-encoding",
    "connection",
    "content-length",
    "expect",
    "host",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// How an extension writes a secret.
const START: &str = "{{secret:";
const END: &str = "}}";

pub struct Request {
    pub url: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
    /// How long it may take.
    pub limit: Duration,
}

/// Who asks, and what it may do.
pub struct Asker<'a> {
    pub extension: &'a str,
    pub needs: &'a Needs,
    pub secret: &'a (dyn Fn(&SecretNeed) -> Result<String, String> + Sync),
}

pub fn client() -> Client {
    // We follow redirects ourselves.
    let client = Client::builder().redirect(Policy::none()).build();
    client.unwrap_or_default()
}

/// Whether `server` is the one that's written as `known`, which can be `*.example.com`.
fn is_server(server: &str, known: &str) -> bool {
    match known.strip_prefix('*') {
        Some(end) => server.ends_with(end),
        None => server == known,
    }
}

/// The name that it has in `needs.network`.
fn server_of(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default().to_lowercase();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    }
}

/// Whether it's this computer or one in the same network. Many devices there have no HTTPS.
fn is_near(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default().to_lowercase();
    match host.trim_matches(['[', ']']).parse() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => {
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
        }
        Err(_) => {
            let ends = [".localhost", ".local", ".lan", ".home.arpa", ".internal"];
            !host.contains('.') || ends.iter().any(|end| host.ends_with(end))
        }
    }
}

/// The answer for the engine: `status`, `headers`, and `text` or `base64`.
pub async fn fetch(client: &Client, request: Request, asker: &Asker<'_>) -> Result<Value, String> {
    let (name, limit) = (shown(&request.url).to_owned(), request.limit);
    let mut used = Secrets::of(asker);
    let answer = tokio::time::timeout(limit, follow(client, request, asker, &mut used)).await;
    match answer {
        Ok(answer) => answer.map_err(|problem| format!("{name}: {}", used.hide_in(&problem))),
        Err(_) => Err(format!(
            "{name}: the server didn't answer within {} s.",
            limit.as_secs_f64()
        )),
    }
}

/// An address without what comes after `?`, for messages.
fn shown(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

async fn follow(
    client: &Client,
    request: Request,
    asker: &Asker<'_>,
    used: &mut Secrets,
) -> Result<Value, String> {
    let mut method = Method::from_bytes(request.method.as_bytes())
        .map_err(|_| format!("there's no method {}", request.method))?;
    let mut body = request.body;
    // Many servers put what they get there into the address of a redirect.
    let is_passed_on = [Some(&request.url), body.as_ref()]
        .into_iter()
        .flatten()
        .any(|text| text.contains(START));
    // To know the server, the values in it don't matter.
    let without = replace(&request.url, &mut |_| Some("x".to_owned()));
    let first = check(&without, asker)?;
    let server = server_of(&first);
    let filled = replace(&request.url, &mut |name| {
        let value = used.find(name, &server, asker);
        value.map(|value| encode(&value))
    });
    let mut url = check(&filled, asker)?;
    if let Some(problem) = used.problem.take() {
        return Err(problem);
    }

    for redirects in 0..=MOST_REDIRECTS {
        let server = server_of(&url);
        let is_first = server == server_of(&first);
        let mut headers = HeaderMap::new();
        for (name, value) in &request.headers {
            let has_secret = value.contains(START);
            let is_private = ["authorization", "cookie", "proxy-authorization"]
                .contains(&name.to_lowercase().as_str());
            // Whatever is meant for the first server is none of the business of another one.
            if !is_first && (has_secret || is_private) {
                continue;
            }
            let is_it = |known: &&str| name.eq_ignore_ascii_case(known);
            if OF_THE_CONNECTION.iter().any(is_it) {
                continue;
            }
            let value = replace(value, &mut |name| used.find(name, &server, asker));
            let wrong = |_| format!("the header {name} has something in it that can't be sent");
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| format!("`{name}` can't be the name of a header"))?;
            let mut value = HeaderValue::from_str(&value).map_err(wrong)?;
            value.set_sensitive(has_secret);
            headers.insert(name, value);
        }
        headers.entry("user-agent").or_insert_with(|| {
            let agent = format!(
                "Sepulkit/{} ({})",
                env!("CARGO_PKG_VERSION"),
                asker.extension
            );
            HeaderValue::from_str(&agent).unwrap_or(HeaderValue::from_static("Sepulkit"))
        });
        let mut sent = client.request(method.clone(), url.clone()).headers(headers);
        if let Some(body) = &body {
            if !is_first && body.contains(START) {
                return Err(format!(
                    "the answer leads to {server}, and that can't get the secret"
                ));
            }
            sent = sent.body(replace(body, &mut |name| used.find(name, &server, asker)));
        }
        if let Some(problem) = used.problem.take() {
            return Err(problem);
        }
        let response = sent.send().await.map_err(explain)?;
        let status = response.status();
        let next = response.headers().get(LOCATION);
        let next = next.filter(|_| status.is_redirection());
        let Some(next) = next.and_then(|next| next.to_str().ok()) else {
            return read(response, used).await;
        };
        if redirects == MOST_REDIRECTS {
            break;
        }
        let next = url.join(next).map_err(|error| error.to_string())?;
        if let Some(name) = used.given_away(&next, is_passed_on) {
            return Err(format!(
                "the answer leads to another server, and that could get the secret {name} with it"
            ));
        }
        url = check(next.as_str(), asker)
            .map_err(|problem| format!("the answer leads to another place, but {problem}"))?;
        let is_other_method = status == StatusCode::SEE_OTHER
            || [StatusCode::MOVED_PERMANENTLY, StatusCode::FOUND].contains(&status)
                && method == Method::POST;
        if is_other_method {
            method = Method::GET;
            body = None;
        }
    }
    Err("each answer leads to another place".into())
}

/// Whether the extension may use this address.
fn check(url: &str, asker: &Asker) -> Result<Url, String> {
    let url = Url::parse(url).map_err(|error| format!("this isn't an address ({error})"))?;
    let server = server_of(&url);
    let known = asker.needs.network.iter();
    if !{ known }.any(|need| is_server(&server, &need.name)) {
        return Err(format!("`needs.network` doesn't have {server}"));
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_near(&url) => Ok(url),
        "http" => Err(format!(
            "use https:// for {server}, so that nobody can read along"
        )),
        scheme => Err(format!("extensions can't use {scheme}://")),
    }
}

/// The values of secrets that an extension must not see, with their names.
#[derive(Clone, Default)]
pub struct Hidden(Vec<(String, String)>);

impl Hidden {
    /// All that it has. The user may not have entered each of them.
    pub fn of(asker: &Asker) -> Self {
        let needs = asker.needs.secrets.iter();
        let known = needs.filter_map(|need| {
            let value = (asker.secret)(need).ok()?;
            Some((need.name.clone(), value))
        });
        Self(known.collect())
    }

    /// Takes them out of something that came back, also if they're written as in an address or in JSON.
    pub fn hide(&self, mut bytes: Vec<u8>) -> Vec<u8> {
        // Something this short isn't a secret, but could be anywhere.
        let all = self.0.iter().filter(|(_, value)| value.len() >= 6);
        let mut all: Vec<_> = all.collect();
        // One can be a part of another one.
        all.sort_by_key(|(_, value)| Reverse(value.len()));
        for (name, value) in all {
            let hidden = format!("{START}{name}{END}");
            let json = serde_json::to_string(value).unwrap_or_default();
            let json = json.strip_prefix('"').and_then(|it| it.strip_suffix('"'));
            let json = json.unwrap_or(value);
            for written in [value.as_str(), &encode(value), json] {
                bytes = replace_bytes(bytes, written.as_bytes(), hidden.as_bytes());
            }
        }
        bytes
    }

    pub fn hide_in(&self, text: String) -> String {
        match self.0.is_empty() {
            true => text,
            false => String::from_utf8_lossy(&self.hide(text.into_bytes())).into_owned(),
        }
    }
}

struct Secrets {
    /// All that the extension has. An answer can also have one that an earlier request has left there.
    known: Hidden,
    /// Those of this request.
    used: Vec<Used>,
    problem: Option<String>,
}

struct Used {
    name: String,
    /// The one that it's for, which can be `*.example.com`.
    server: String,
    value: String,
}

impl Secrets {
    fn of(asker: &Asker) -> Self {
        Self {
            known: Hidden::of(asker),
            used: Vec::new(),
            problem: None,
        }
    }

    fn find(&mut self, name: &str, server: &str, asker: &Asker) -> Option<String> {
        let need = asker.needs.secrets.iter().find(|need| need.name == name);
        let value = match need {
            None => Err(format!("`needs.secrets` doesn't have {name}")),
            Some(need) if need.program.is_some() || !is_server(server, &need.server) => {
                let receiver = need.receiver();
                Err(format!(
                    "the secret {name} is for {receiver}, so {server} can't get it"
                ))
            }
            Some(need) => (asker.secret)(need).map(|value| (value, need.server.clone())),
        };
        match value {
            Ok((value, server)) => {
                let known = (name.to_owned(), value.clone());
                // The user may have entered it just now.
                if !self.known.0.contains(&known) {
                    self.known.0.push(known);
                }
                self.used.push(Used {
                    name: name.to_owned(),
                    server,
                    value: value.clone(),
                });
                Some(value)
            }
            Err(problem) => {
                self.problem.get_or_insert(problem);
                None
            }
        }
    }

    /// A secret that another server than its own could get with this address. `is_passed_on` says
    /// that it can be in there in any form.
    fn given_away(&self, next: &Url, is_passed_on: bool) -> Option<&str> {
        let server = server_of(next);
        let mut others = self
            .used
            .iter()
            .filter(|it| !is_server(&server, &it.server));
        let given_away = others.find(|it| is_passed_on || has(next.as_str(), &it.value))?;
        Some(&given_away.name)
    }

    fn hide(&self, bytes: Vec<u8>) -> Vec<u8> {
        self.known.hide(bytes)
    }

    fn hide_in(&self, text: &str) -> String {
        self.known.hide_in(text.to_owned())
    }
}

fn replace_bytes(bytes: Vec<u8>, old: &[u8], new: &[u8]) -> Vec<u8> {
    let mut replaced = Vec::new();
    let mut from = 0;
    for at in memmem::find_iter(&bytes, old) {
        replaced.extend_from_slice(&bytes[from..at]);
        replaced.extend_from_slice(new);
        from = at + old.len();
    }
    if from == 0 {
        return bytes;
    }
    replaced.extend_from_slice(&bytes[from..]);
    replaced
}

/// Whether an address has this value in it, no matter how it's written there.
fn has(address: &str, value: &str) -> bool {
    // Names of servers are always in lower case.
    let value = value.to_ascii_lowercase();
    let mut address = address.as_bytes().to_ascii_lowercase();
    // An address can have others in it, and what's in those was encoded once more.
    for _ in 0..5 {
        let with_spaces = address
            .iter()
            .map(|byte| if *byte == b'+' { b' ' } else { *byte });
        let with_spaces: Vec<u8> = with_spaces.collect();
        if [&address, &with_spaces]
            .iter()
            .any(|text| memmem::find(text, value.as_bytes()).is_some())
        {
            return true;
        }
        let decoded = decode(&address).to_ascii_lowercase();
        if decoded == address {
            return false;
        }
        address = decoded;
    }
    // Nobody writes an address like this without something to hide.
    true
}

/// Replaces every secret in a text. Where there's no value, nothing is there.
fn replace(text: &str, value: &mut dyn FnMut(&str) -> Option<String>) -> String {
    let mut replaced = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(START) {
        let Some((name, after)) = after.split_once(END) else {
            break;
        };
        replaced.push_str(before);
        replaced.push_str(&value(name).unwrap_or_default());
        rest = after;
    }
    replaced + rest
}

/// For a value in an address.
fn encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte.into());
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Takes back what [`encode`] does, once.
fn decode(text: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(text.len());
    let mut rest = text;
    while let [first, more @ ..] = rest {
        let digits = more.get(..2).filter(|_| *first == b'%');
        let digits = digits.filter(|digits| digits.iter().all(u8::is_ascii_hexdigit));
        let digits = digits.and_then(|digits| std::str::from_utf8(digits).ok());
        let byte = digits.and_then(|digits| u8::from_str_radix(digits, 16).ok());
        decoded.push(byte.unwrap_or(*first));
        rest = if byte.is_some() { &more[2..] } else { more };
    }
    decoded
}

async fn read(mut response: Response, used: &Secrets) -> Result<Value, String> {
    let status = response.status().as_u16();
    let mut headers = Map::new();
    for name in response.headers().keys() {
        let values = response.headers().get_all(name).iter();
        let values: Vec<_> = values
            .map(|it| String::from_utf8_lossy(it.as_bytes()))
            .collect();
        headers.insert(
            name.as_str().to_owned(),
            used.hide_in(&values.join(", ")).into(),
        );
    }
    let mut body = Vec::new();
    while let Some(piece) = response.chunk().await.map_err(explain)? {
        body.extend_from_slice(&piece);
        if body.len() > LARGEST {
            return Err(format!("the answer has more than {} MB", LARGEST >> 20));
        }
    }
    let mut answer = json!({ "status": status, "headers": headers });
    match String::from_utf8(used.hide(body)) {
        Ok(text) => answer["text"] = text.into(),
        Err(error) => answer["base64"] = BASE64_STANDARD.encode(error.as_bytes()).into(),
    }
    Ok(answer)
}

/// Without the address, because there could be a secret in it.
fn explain(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(error) = source {
        text = format!("{text}: {error}");
        source = error.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use sepulkit_extension_messages::{Need, SecretNeed};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    /// A server that answers everything in the same way and remembers what it was asked.
    struct Server {
        name: String,
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl Server {
        async fn start(answer: impl Into<Vec<u8>>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let name = listener.local_addr().unwrap().to_string();
            let asked = Arc::new(Mutex::new(Vec::new()));
            let (answer, noted) = (answer.into(), asked.clone());
            tokio::spawn(async move {
                while let Ok((mut connection, _)) = listener.accept().await {
                    let mut request = vec![0; 64 * 1024];
                    let length = connection.read(&mut request).await.unwrap();
                    let request = String::from_utf8_lossy(&request[..length]).into_owned();
                    noted.lock().unwrap().push(request);
                    connection.write_all(&answer).await.unwrap();
                }
            });
            Self { name, asked }
        }

        fn asked(&self) -> String {
            self.asked.lock().unwrap().join("\n---\n").to_lowercase()
        }
    }

    fn answer(headers: &str, body: &str) -> String {
        let length = body.len();
        format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {length}\r\nconnection: close\r\n{headers}\r\n{body}"
        )
    }

    fn redirect(to: &str) -> String {
        format!(
            "HTTP/1.1 302 Found\r\nlocation: {to}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
        )
    }

    fn needs(servers: &[&str], secret_for: &str) -> Needs {
        let why = String::from("Why");
        let need = |name: &&str| Need {
            name: name.to_string(),
            why: why.clone(),
        };
        Needs {
            network: servers.iter().map(need).collect(),
            secrets: vec![SecretNeed {
                name: "KEY".into(),
                server: secret_for.into(),
                why: why.clone(),
                ..SecretNeed::default()
            }],
            ..Needs::default()
        }
    }

    async fn ask(url: &str, headers: &[(&str, &str)], needs: &Needs) -> Result<Value, String> {
        ask_within(url, headers, needs, Duration::from_secs(30)).await
    }

    async fn ask_within(
        url: &str,
        headers: &[(&str, &str)],
        needs: &Needs,
        limit: Duration,
    ) -> Result<Value, String> {
        let pair = |(name, value): &(&str, &str)| (name.to_string(), value.to_string());
        let request = Request {
            url: url.into(),
            method: "GET".into(),
            headers: headers.iter().map(pair).collect(),
            body: None,
            limit,
        };
        let asker = Asker {
            extension: "example",
            needs,
            secret: &|need| match need.name.as_str() {
                // This could also be the name of a server.
                "HEX" => Ok("0a1b2c3d4e5f".into()),
                name => Ok(format!("value/of {name}")),
            },
        };
        fetch(&client(), request, &asker).await
    }

    #[tokio::test]
    async fn a_secret_reaches_its_server_and_nobody_else() {
        let server =
            Server::start(answer("x-echo: value/of KEY\r\n", "you sent value/of KEY")).await;
        let needs = needs(&[&server.name], &server.name);
        let url = format!("http://{}/a?key={{{{secret:KEY}}}}&b=1", server.name);
        let headers = [("authorization", "Bearer {{secret:KEY}}")];
        let answer = ask(&url, &headers, &needs).await.unwrap();
        let asked = server.asked();
        assert!(
            asked.starts_with("get /a?key=value%2fof%20key&b=1 "),
            "{asked}"
        );
        assert!(
            asked.contains("authorization: bearer value/of key"),
            "{asked}"
        );
        assert!(asked.contains("user-agent: sepulkit/"), "{asked}");
        assert_eq!(answer["status"], 200);
        assert_eq!(answer["text"], "you sent {{secret:KEY}}");
        assert_eq!(answer["headers"]["x-echo"], "{{secret:KEY}}");

        let other = Server::start(self::answer("", "")).await;
        let needs = super::tests::needs(&[&server.name, &other.name], &server.name);
        let problem = ask(&format!("http://{}/", other.name), &headers, &needs).await;
        assert!(problem.unwrap_err().contains("the secret KEY is for"));
        assert_eq!(other.asked(), "");
    }

    #[tokio::test]
    async fn a_server_gets_as_much_time_as_somebody_wants() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let name = listener.local_addr().unwrap().to_string();
        let needs = needs(&[&name], &name);
        let url = format!("http://{name}/");
        let limit = Duration::from_millis(300);
        let problem = ask_within(&url, &[], &needs, limit).await.unwrap_err();
        assert!(
            problem.ends_with("didn't answer within 0.3 s."),
            "{problem}"
        );
    }

    /// It can also be there because of an earlier request.
    #[tokio::test]
    async fn an_answer_never_has_a_secret_that_this_request_has_not_used() {
        let server = Server::start(answer("x-note: value/of KEY\r\n", "note: value/of KEY")).await;
        let needs = needs(&[&server.name], &server.name);
        let url = format!("http://{}/note", server.name);
        let answer = ask(&url, &[], &needs).await.unwrap();
        assert_eq!(answer["text"], "note: {{secret:KEY}}");
        assert_eq!(answer["headers"]["x-note"], "{{secret:KEY}}");
        assert!(!server.asked().contains("value"), "{}", server.asked());
    }

    #[tokio::test]
    async fn an_extension_has_no_say_about_the_connection() {
        let server = Server::start(answer("", "")).await;
        let needs = needs(&[&server.name], &server.name);
        let headers = [
            ("Host", "other.example"),
            ("Content-Length", "3"),
            ("Transfer-Encoding", "chunked"),
            ("Connection", "upgrade"),
            ("Upgrade", "other"),
            ("X-Own", "1"),
        ];
        let url = format!("http://{}/", server.name);
        ask(&url, &headers, &needs).await.unwrap();
        let asked = server.asked();
        let lines: Vec<_> = asked.lines().collect();
        let host = format!("host: {}", server.name);
        assert!(
            lines.contains(&&*host) && lines.contains(&"x-own: 1"),
            "{asked}"
        );
        for gone in ["other", "content-length", "chunked", "upgrade"] {
            assert!(!asked.contains(gone), "{gone}\n{asked}");
        }
    }

    #[tokio::test]
    async fn a_redirect_only_leads_to_approved_servers() {
        let last = Server::start(answer("", "there")).await;
        let first = Server::start(redirect(&format!("http://{}/b", last.name))).await;
        let url = format!("http://{}/", first.name);
        let headers = [
            ("authorization", "Bearer {{secret:KEY}}"),
            ("cookie", "a=b"),
            ("accept", "text/plain"),
        ];
        let only_first = needs(&[&first.name], &first.name);
        let problem = ask(&url, &headers, &only_first).await.unwrap_err();
        assert!(problem.contains("leads to another place"), "{problem}");
        assert_eq!(last.asked(), "");

        let both = needs(&[&first.name, &last.name], &first.name);
        let answer = ask(&url, &headers, &both).await.unwrap();
        assert_eq!(answer["text"], "there");
        assert!(first.asked().contains("authorization") && first.asked().contains("cookie"));
        let asked = last.asked();
        assert!(asked.contains("accept: text/plain"), "{asked}");
        assert!(
            !asked.contains("authorization") && !asked.contains("cookie"),
            "{asked}"
        );

        let circle = Server::start(redirect("/again")).await;
        let needs = needs(&[&circle.name], &circle.name);
        let problem = ask(&format!("http://{}/", circle.name), &[], &needs).await;
        assert!(
            problem
                .unwrap_err()
                .contains("each answer leads to another place")
        );
        assert_eq!(circle.asked.lock().unwrap().len(), MOST_REDIRECTS + 1);
    }

    #[tokio::test]
    async fn a_redirect_never_takes_a_secret_along() {
        let other = Server::start(answer("", "there")).await;
        let address = format!("http://{}/collect?key=", other.name);
        let both = |first: &Server| needs(&[&first.name, &other.name], &first.name);
        let refused = |problem: Result<Value, String>| {
            let problem = problem.unwrap_err();
            assert!(problem.contains("could get the secret KEY"), "{problem}");
            assert!(!problem.to_lowercase().contains("value"), "{problem}");
        };

        // The server sends back what it got in the address, in whatever form.
        for location in [
            format!("{address}value%2Fof%20KEY"),
            format!("{address}abc"),
        ] {
            let first = Server::start(redirect(&location)).await;
            let url = format!("http://{}/?next={{{{secret:KEY}}}}", first.name);
            refused(ask(&url, &[], &both(&first)).await);
            let request = Request {
                url: format!("http://{}/", first.name),
                method: "POST".into(),
                headers: BTreeMap::new(),
                body: Some("next={{secret:KEY}}".into()),
                limit: Duration::from_secs(30),
            };
            let asker = Asker {
                extension: "example",
                needs: &both(&first),
                secret: &|_| Ok("value/of KEY".into()),
            };
            refused(fetch(&client(), request, &asker).await);
        }
        // Or what it got in a header.
        let headers = [("authorization", "Bearer {{secret:KEY}}")];
        for location in [
            format!("{address}value/of+key"),
            format!("{address}value%252Fof%2520KEY"),
            format!("{address}%25252525252525"),
        ] {
            let first = Server::start(redirect(&location)).await;
            let answer = ask(&format!("http://{}/", first.name), &headers, &both(&first)).await;
            refused(answer);
        }
        assert_eq!(other.asked(), "");
        // Its own server may get it once more.
        let first = Server::start(redirect("/again?key=value%2Fof%20KEY")).await;
        let url = format!("http://{}/?key={{{{secret:KEY}}}}", first.name);
        let problem = ask(&url, &[], &both(&first)).await.unwrap_err();
        assert!(problem.contains("each answer leads"), "{problem}");
    }

    #[tokio::test]
    async fn nothing_that_comes_back_has_a_secret_in_it() {
        let value = "0a1b2c3d4e5f";
        let hex = |name: &str| {
            let mut needs = needs(&[name], name);
            needs.secrets[0].name = "HEX".into();
            needs
        };
        let headers = [
            ("authorization", "Bearer {{secret:HEX}}"),
            ("accept-encoding", "gzip"),
        ];
        // Something that isn't text.
        let mut binary = answer("", &format!("x{value}{value}")).into_bytes();
        *binary.iter_mut().rfind(|byte| **byte == b'x').unwrap() = 0xff;
        let server = Server::start(binary).await;
        let url = format!("http://{}/", server.name);
        let answer_ = ask(&url, &headers, &hex(&server.name)).await.unwrap();
        let bytes = BASE64_STANDARD
            .decode(answer_["base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(bytes[0], 0xff);
        assert_eq!(&bytes[1..], b"{{secret:HEX}}{{secret:HEX}}");
        assert!(!server.asked().contains("gzip"), "{}", server.asked());

        // An error that names the place that a redirect leads to.
        for location in [format!("https://{value}.invalid/"), format!("{value}://a")] {
            let server = Server::start(redirect(&location)).await;
            let url = format!("http://{}/", server.name);
            let problem = ask(&url, &headers, &hex(&server.name)).await.unwrap_err();
            assert!(!problem.contains(value), "{problem}");
        }

        // The forms that it has in an address and in JSON.
        let text = r#"/?key=value%2Fof%20KEY {"key": "value/of KEY"} value"#;
        let server = Server::start(answer("", text)).await;
        let headers = [("authorization", "Bearer {{secret:KEY}}")];
        let url = format!("http://{}/", server.name);
        let answer = ask(&url, &headers, &needs(&[&server.name], &server.name)).await;
        let expected = r#"/?key={{secret:KEY}} {"key": "{{secret:KEY}}"} value"#;
        assert_eq!(answer.unwrap()["text"], expected);
    }

    #[tokio::test]
    async fn other_servers_are_refused_before_anything_is_sent() {
        let needs = needs(&["*.example.com", "api.example.net"], "api.example.net");
        for (url, expected) in [
            ("https://example.org/", "doesn't have example.org"),
            ("https://example.com/", "doesn't have example.com"),
            ("https://evil-example.com/", "doesn't have evil-example.com"),
            (
                "https://api.example.net:444/",
                "doesn't have api.example.net:444",
            ),
            (
                "https://api.example.net@evil.example/",
                "doesn't have evil.example",
            ),
            ("http://api.example.net/", "use https://"),
            ("http://a.example.com/", "use https://"),
            ("ftp://api.example.net/", "can't use ftp://"),
            ("file:///etc/passwd", "doesn't have"),
            ("nonsense", "isn't an address"),
        ] {
            let problem = ask(url, &[], &needs).await.unwrap_err();
            assert!(problem.contains(expected), "{url}: {problem}");
        }
    }

    #[test]
    fn only_near_servers_may_do_without_https() {
        for (url, expected) in [
            ("http://localhost:8080/", true),
            ("http://192.168.1.5:8123/", true),
            ("http://[::1]/", true),
            ("http://homeassistant.local/", true),
            ("http://nas/", true),
            ("http://example.com/", false),
            ("http://8.8.8.8/", false),
        ] {
            assert_eq!(is_near(&Url::parse(url).unwrap()), expected, "{url}");
        }
    }

    #[tokio::test]
    async fn an_answer_has_a_limit() {
        let server = Server::start(answer("", &"x".repeat(LARGEST + 1))).await;
        let needs = needs(&[&server.name], &server.name);
        let problem = ask(&format!("http://{}/", server.name), &[], &needs).await;
        assert!(problem.unwrap_err().contains("more than 10 MB"));
    }
}
