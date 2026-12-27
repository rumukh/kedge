//! Requests of extensions.
//!
//! They only reach servers that the user has approved, also after a redirect. A secret is put in at
//! the last moment, and only for its own server. The extension never gets to see it, not even if a
//! server sends it back.

use std::{collections::BTreeMap, net::IpAddr, time::Duration};

use base64::{Engine, prelude::BASE64_STANDARD};
use kedge_extension_messages::Needs;
use reqwest::{
    Client, Method, Response, StatusCode, Url,
    header::{HeaderMap, HeaderName, HeaderValue, LOCATION},
    redirect::Policy,
};
use serde_json::{Map, Value, json};

const LONGEST: Duration = Duration::from_secs(30);
const LARGEST: usize = 10 << 20;
const MOST_REDIRECTS: usize = 5;

/// How an extension writes a secret.
const START: &str = "{{secret:";
const END: &str = "}}";

pub struct Request {
    pub url: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

/// Who asks, and what it may do.
pub struct Asker<'a> {
    pub extension: &'a str,
    pub needs: &'a Needs,
    /// The value of a secret by its name and its server.
    pub secret: &'a (dyn Fn(&str, &str) -> Result<String, String> + Sync),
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
    let name = shown(&request.url).to_owned();
    match tokio::time::timeout(LONGEST, follow(client, request, asker)).await {
        Ok(answer) => answer.map_err(|problem| format!("{name}: {problem}")),
        Err(_) => Err(format!(
            "{name}: the server didn't answer within {} s.",
            LONGEST.as_secs()
        )),
    }
}

/// An address without what comes after `?`, for messages.
fn shown(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

async fn follow(client: &Client, request: Request, asker: &Asker<'_>) -> Result<Value, String> {
    let mut method = Method::from_bytes(request.method.as_bytes())
        .map_err(|_| format!("there's no method {}", request.method))?;
    let mut body = request.body;
    let mut used = Secrets::default();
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
            let value = replace(value, &mut |name| used.find(name, &server, asker));
            let wrong = |_| format!("the header {name} has something in it that can't be sent");
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| format!("`{name}` can't be the name of a header"))?;
            let mut value = HeaderValue::from_str(&value).map_err(wrong)?;
            value.set_sensitive(has_secret);
            headers.insert(name, value);
        }
        headers.entry("user-agent").or_insert_with(|| {
            let agent = format!("Kedge/{} ({})", env!("CARGO_PKG_VERSION"), asker.extension);
            HeaderValue::from_str(&agent).unwrap_or(HeaderValue::from_static("Kedge"))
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
            return read(response, &used).await;
        };
        if redirects == MOST_REDIRECTS {
            break;
        }
        let next = url.join(next).map_err(|error| error.to_string())?;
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

/// The secrets that a request has used.
#[derive(Default)]
struct Secrets {
    used: Vec<(String, String)>,
    problem: Option<String>,
}

impl Secrets {
    fn find(&mut self, name: &str, server: &str, asker: &Asker) -> Option<String> {
        let need = asker.needs.secrets.iter().find(|need| need.name == name);
        let value = match need {
            None => Err(format!("`needs.secrets` doesn't have {name}")),
            Some(need) if !is_server(server, &need.server) => Err(format!(
                "the secret {name} is for {}, so {server} can't get it",
                need.server
            )),
            Some(need) => (asker.secret)(name, &need.server),
        };
        match value {
            Ok(value) => {
                self.used.push((name.to_owned(), value.clone()));
                Some(value)
            }
            Err(problem) => {
                self.problem.get_or_insert(problem);
                None
            }
        }
    }

    /// Takes them out of something that a server has sent.
    fn hide(&self, mut text: String) -> String {
        for (name, value) in &self.used {
            // Something this short isn't a secret, but could be anywhere.
            if value.len() >= 6 {
                text = text.replace(value.as_str(), &format!("{START}{name}{END}"));
            }
        }
        text
    }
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
            used.hide(values.join(", ")).into(),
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
    match String::from_utf8(body) {
        Ok(text) => answer["text"] = used.hide(text).into(),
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

    use kedge_extension_messages::{Need, SecretNeed};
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
        async fn start(answer: impl Into<String>) -> Self {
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
                    connection.write_all(answer.as_bytes()).await.unwrap();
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
            }],
            ..Needs::default()
        }
    }

    async fn ask(url: &str, headers: &[(&str, &str)], needs: &Needs) -> Result<Value, String> {
        let pair = |(name, value): &(&str, &str)| (name.to_string(), value.to_string());
        let request = Request {
            url: url.into(),
            method: "GET".into(),
            headers: headers.iter().map(pair).collect(),
            body: None,
        };
        let asker = Asker {
            extension: "example",
            needs,
            secret: &|name, _| Ok(format!("value/of {name}")),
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
        assert!(asked.contains("user-agent: kedge/"), "{asked}");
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
