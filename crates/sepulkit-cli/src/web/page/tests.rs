//! Each test has a site of its own.

use std::{
    collections::VecDeque,
    io::Read,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener},
    sync::Mutex,
    thread,
};

use super::{super::network::have_same_start, *};
use flate2::{Compression, write::GzEncoder};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

mod site;

use site::{Site, say};

const HTML: &str = "200 OK\r\nContent-Type: text/html";
fn always(head: &str, body: impl Into<Vec<u8>>) -> Site {
    let (head, body) = (head.to_owned(), body.into());
    Site::new(move |_, stream| say(stream, &head, &body))
}

impl Site {
    async fn open(&self, path: &str) -> Result<Page> {
        self.open_within(path, Limits::default()).await
    }

    async fn open_within(&self, path: &str, limits: Limits) -> Result<Page> {
        read_in(
            &Network::default(),
            &format!("{}{path}", self.address),
            false,
            limits,
        )
        .await
    }

    /// Why there's no page, with `SITE` instead of its address.
    async fn problem(&self, path: &str) -> String {
        let problem = self.open(path).await.unwrap_err();
        problem.replace(&self.address, "SITE")
    }
}

fn packed(text: &[u8]) -> Vec<u8> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
    packed.write_all(text).unwrap();
    packed.finish().unwrap()
}

#[tokio::test]
async fn a_page_is_text_and_its_site_hears_nothing_about_the_user() {
    let site = Site::new(|path, stream| match path {
        "/old?a=b" => say(
            stream,
            "302 Found\r\nLocation: new\r\nSet-Cookie: id=1",
            b"",
        ),
        _ => say(
            stream,
            HTML,
            b"<title>About</title><p>Hello <a href='/more'>there</a>",
        ),
    });
    let page = site.open("/old?a=b#part").await.unwrap();
    let expected = Page {
        address: format!("{}/new", site.address),
        title: "About".into(),
        text: format!("# About\n\nHello [there]({}/more)", site.address),
        missing: None,
    };
    assert_eq!(page, expected);
    let asked = site.asked();
    assert_eq!(asked.len(), 2);
    for request in asked {
        let headers = request
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'));
        let mut names: Vec<_> = headers.map(|(name, _)| name.to_lowercase()).collect();
        names.sort();
        let usual = [
            "accept",
            "accept-encoding",
            "accept-language",
            "host",
            "user-agent",
        ];
        assert_eq!(names, usual, "{request}");
    }
}

#[tokio::test]
async fn what_already_is_text_stays_as_it_is() {
    for kind in [
        "text/markdown; charset=utf-8",
        "text/plain",
        "application/json",
        "application/problem+json",
        "application/octet-stream",
    ] {
        let site = always(
            &format!("200 OK\r\nContent-Type: {kind}"),
            "# <b> &amp;\n\n\nä\n",
        );
        let page = site.open("/").await.unwrap();
        assert_eq!(
            (&*page.text, &*page.title),
            ("# <b> &amp;\n\n\nä\n", ""),
            "{kind}"
        );
    }
    // In this kind of HTML, every element can end at once.
    let page = "<html><script src='a.js'/><p/><p>Hello</p></html>";
    let site = always("200 OK\r\nContent-Type: application/xhtml+xml", page);
    assert_eq!(site.open("/").await.unwrap().text, "Hello");
    // Nobody says what this is.
    let site = always("200 OK", " \n<!DOCTYPE html><p>Hello");
    assert_eq!(site.open("/").await.unwrap().text, "Hello");
}

#[tokio::test]
async fn a_packed_page_is_there_to_its_end() {
    for count in [1, 100_000] {
        let text = "word ".repeat(count) + "end";
        let head = "200 OK\r\nContent-Type: text/plain\r\nContent-Encoding: gzip";
        let page = always(head, packed(text.as_bytes())).open("/").await;
        assert!(page.unwrap().text == text, "{count}");
    }
}

/// Not every server says how much there is.
#[tokio::test]
async fn a_packed_page_without_its_end_has_a_note() {
    let text = (0..50_000)
        .map(|number| format!("{number} "))
        .collect::<String>();
    let page = packed(text.as_bytes());
    let site = Site::new(move |path, stream| {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Encoding: gzip\r\n\r\n";
        stream.write_all(head.as_bytes())?;
        let part = if path == "/whole" {
            page.len()
        } else {
            page.len() / 2
        };
        stream.write_all(&page[..part])
    });
    let whole = site.open("/whole").await.unwrap();
    assert!(whole.text == text && whole.missing.is_none());
    let half = site.open("/half").await.unwrap();
    assert!(text.starts_with(&half.text) && half.text.len() > 10_000);
    let missing = half.missing.as_deref();
    assert_eq!(missing, Some("the server has sent only a part of it"));
}

#[tokio::test]
async fn a_page_without_an_end_ends_anyway() {
    let limits = Limits {
        size: 1 << 20,
        ..Limits::default()
    };
    let head = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n";
    let endless = Site::new(|_, stream| {
        stream.write_all(head)?;
        loop {
            stream.write_all(b"<div>word</div> ")?;
        }
    });
    let page = endless.open_within("/", limits).await.unwrap();
    assert_eq!(page.missing.as_deref(), Some("it has more than 1 MB"));
    assert!(page.text.starts_with("word\nword\n"));

    // 16 MB are only 70 KB until somebody unpacks them.
    let head = "200 OK\r\nContent-Type: text/plain\r\nContent-Encoding: gzip";
    let bomb = always(head, packed(&vec![b'a'; 16 << 20]));
    let page = bomb.open_within("/", limits).await.unwrap();
    assert_eq!(page.missing.as_deref(), Some("it has more than 1 MB"));
    assert_eq!(page.text.len(), 1 << 20);
}

#[tokio::test]
async fn a_server_that_is_slow_or_silent_only_costs_some_time() {
    // Each of them only reaches one of the limits, also if the computer is busy.
    let little_time = Limits {
        all: Duration::from_secs(4),
        ..Limits::default()
    };
    let little_patience = Limits {
        silence: Duration::from_secs(1),
        ..Limits::default()
    };
    let start =
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 10000\r\n\r\n<p>Start";
    let slow = Site::new(move |_, stream| {
        stream.write_all(start.as_bytes())?;
        loop {
            thread::sleep(Duration::from_millis(50));
            stream.write_all(b" word")?;
        }
    });
    let silent = Site::new(move |_, stream| {
        stream.write_all(start.as_bytes())?;
        thread::sleep(Duration::from_secs(60));
        Ok(())
    });
    let broken = Site::new(move |_, stream| stream.write_all(start.as_bytes()));
    let mute = Site::new(|_, _| {
        thread::sleep(Duration::from_secs(60));
        Ok(())
    });
    let (slow, silent, broken, mute) = tokio::join!(
        slow.open_within("/", little_time),
        silent.open_within("/", little_patience),
        broken.open_within("/", little_patience),
        mute.open_within("/", little_time),
    );
    let slow = slow.unwrap();
    assert!(slow.text.starts_with("Start word word"), "{}", slow.text);
    let missing = slow.missing.unwrap();
    assert_eq!(missing, "after 4 seconds, there was still more to come");
    let silent = silent.unwrap();
    assert_eq!(silent.text, "Start");
    let missing = silent.missing.unwrap();
    assert_eq!(missing, "the server has said nothing more for 1 seconds");
    let broken = broken.unwrap();
    assert_eq!(broken.text, "Start");
    let missing = broken.missing.unwrap();
    assert!(missing.starts_with("the connection broke: "), "{missing}");
    assert_eq!(mute.unwrap_err(), "127.0.0.1 doesn't answer.");
}

#[tokio::test]
async fn one_address_can_lead_to_another_but_not_forever() {
    let site = Site::new(|path, stream| {
        let next = match path {
            "/circle" => "/back".into(),
            "/back" => "/circle#again".into(),
            "/file" => "file:///etc/passwd".into(),
            "/wrong" => "http://[".into(),
            "/long" => format!("/{}", "x".repeat(10_000)),
            "/soon" => {
                let page = b"<meta http-equiv=refresh content='0; url=/9'>One moment";
                return say(stream, HTML, page);
            }
            "/9" => return say(stream, HTML, b"Hello"),
            // The next number.
            _ => format!("/{}", path[1..].parse::<u32>().unwrap() + 1),
        };
        say(stream, &format!("301 Moved\r\nLocation: {next}"), b"")
    });
    for start in ["/1", "/soon"] {
        assert_eq!(site.open(start).await.unwrap().text, "Hello", "{start}");
    }
    for (start, problem) in [
        (
            "/10",
            "SITE/10 leads from one address to the next, without an end.",
        ),
        (
            "/circle",
            "SITE/circle leads in a circle. Some sites do that if a browser keeps no cookies.",
        ),
        (
            "/file",
            "SITE/file leads to something that isn't a page: file:///etc/passwd",
        ),
        (
            "/wrong",
            "SITE/wrong leads to an address that can't be right: http://[",
        ),
        ("/long", "This address at 127.0.0.1 is too long."),
    ] {
        assert_eq!(site.problem(start).await, problem);
    }
}

#[tokio::test]
async fn a_file_that_is_no_text_has_a_name() {
    let curl = "`curl -L -o FILE ADDRESS` saves it.";
    for (kind, body, name) in [
        ("application/pdf", &b"%PDF-1.7"[..], "a PDF with 1 KB"),
        ("image/png", b"\x89PNG", "an image with 1 KB"),
        (
            "application/zip",
            b"PK",
            "a file of the kind application/zip with 1 KB",
        ),
        (
            "application/octet-stream",
            b"MZ\x90\0\x03",
            "another file with 1 KB",
        ),
        (
            "text/plain",
            b"%PDF-1.7",
            "a file of the kind text/plain with 1 KB",
        ),
        (
            "text/html",
            b"a\0b",
            "a file of the kind text/html with 1 KB",
        ),
    ] {
        let site = always(&format!("200 OK\r\nContent-Type: {kind}"), body);
        let expected = format!("SITE/ isn't text, but {name}. {curl}");
        assert_eq!(site.problem("/").await, expected);
    }
}

#[tokio::test]
async fn a_page_without_text_says_why() {
    for (page, problem) in [
        (
            "<title>Shop</title><div id=app></div><script src=app.js></script>",
            "SITE/ has no text without JavaScript, and `sepulkit web` doesn't run any. It's called \
             \"Shop\".",
        ),
        ("<img src=a.png>", "There's no text in SITE/."),
        ("", "There's no text in SITE/."),
    ] {
        assert_eq!(always(HTML, page).problem("/").await, problem);
    }
    let empty = always("200 OK\r\nContent-Type: text/plain", " \n");
    assert_eq!(empty.problem("/").await, "There's nothing in SITE/.");
}

#[tokio::test]
async fn a_site_that_refuses_says_why() {
    let page = "Content-Type: text/html";
    for (head, body, problem) in [
        (
            format!("404 Not Found\r\n{page}"),
            "<h1>Oh no</h1>",
            "There's nothing at SITE/ (404).",
        ),
        (
            "404 Not Found\r\nContent-Type: application/json".into(),
            "{ \"message\":\n \"No such repository\" }",
            "There's nothing at SITE/ (404). It says: { \"message\": \"No such repository\" }",
        ),
        (
            "401 Unauthorized".into(),
            "",
            "127.0.0.1 only shows this to people who sign in (401).",
        ),
        (
            format!("403 Forbidden\r\n{page}\r\nCf-Mitigated: challenge"),
            "Just a moment...",
            "127.0.0.1 only lets browsers in, and no programs (403).",
        ),
        (
            format!("403 Forbidden\r\n{page}"),
            "",
            "127.0.0.1 refuses this (403). Maybe it only lets browsers in, and no programs.",
        ),
        (
            format!("429 Too Many Requests\r\n{page}\r\nRetry-After: 30"),
            "",
            "127.0.0.1 gets too many requests from here (429). Try again in 30 seconds.",
        ),
        (
            format!("503 Service Unavailable\r\n{page}"),
            "",
            "127.0.0.1 has a problem (503).",
        ),
        (
            "418 I'm a teapot\r\nContent-Type: text/plain".into(),
            "Tea?",
            "127.0.0.1 says 418 I'm a teapot. It says: Tea?",
        ),
    ] {
        assert_eq!(always(&head, body).problem("/").await, problem);
    }
}

#[tokio::test]
async fn every_page_has_its_letters() {
    let russian: &[u8] = b"\xcf\xf0\xe8\xe2\xe5\xf2";
    let wide: Vec<u8> = "\u{feff}Hello"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let named = [b"<meta charset='windows-1251'>", russian].concat();
    let old = [
        b"<meta http-equiv=Content-Type content='text/html; charset=windows-1251'>",
        russian,
    ];
    let wrong = "<meta charset=utf-16>Привет";
    for (kind, body, expected) in [
        ("text/html", wrong.into(), "Привет"),
        (
            "text/plain; charset=windows-1251",
            russian.to_vec(),
            "Привет",
        ),
        (
            "text/plain; charset=\"Windows-1251\"",
            russian.to_vec(),
            "Привет",
        ),
        ("text/html", named, "Привет"),
        ("text/html", old.concat(), "Привет"),
        ("text/plain", "Привет".into(), "Привет"),
        ("text/plain", b"caf\xe9".to_vec(), "café"),
        ("text/plain; charset=nonsense", "Привет".into(), "Привет"),
        ("text/plain", wide, "Hello"),
    ] {
        let site = always(&format!("200 OK\r\nContent-Type: {kind}"), body);
        assert_eq!(site.open("/").await.unwrap().text, expected, "{kind}");
    }
}

#[tokio::test]
async fn an_address_has_to_be_right() {
    for (address, expected) in [
        (
            "https://octocat:hunter2@example.com/",
            "`sepulkit web` never signs in, so an address can't have a password.",
        ),
        (
            "https://exa mple.com/",
            "This address can't be right: https://exa mple.com/ (invalid international domain name).",
        ),
    ] {
        assert_eq!(read(address, false).await.unwrap_err(), expected);
    }
    // Nobody is there any more.
    let gone = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let problem = read(&format!("http://{gone}"), false).await.unwrap_err();
    assert!(problem.starts_with("Can't reach 127.0.0.1: "), "{problem}");
}

#[test]
fn the_own_network_is_known() {
    for (host, expected) in [
        ("localhost", true),
        ("printer", true),
        ("printer.local.", true),
        ("nas.fritz.box.internal", true),
        ("127.0.0.1", true),
        ("0x7f.1", true),
        ("2130706433", true),
        ("0.0.0.0", true),
        ("10.1.2.3", true),
        ("172.16.0.1", true),
        ("192.168.0.1", true),
        ("169.254.169.254", true),
        ("100.100.100.100", true),
        ("[::1]", true),
        ("[::]", true),
        ("[fd00::1]", true),
        ("[fe80::1]", true),
        ("[::ffff:192.168.0.1]", true),
        ("example.com", false),
        ("local.example.com", false),
        ("1.1.1.1", false),
        ("100.1.1.1", false),
        ("172.32.0.1", false),
        ("[2606:4700::1111]", false),
        ("[::ffff:1.1.1.1]", false),
    ] {
        let url = Url::parse(&format!("http://{host}/")).unwrap();
        assert_eq!(is_near(&url), expected, "{host}");
    }
    for (other, bits, expected) in [
        ("2001:db8:7:8::1", 64, true),
        ("2001:db8:7:9::1", 64, false),
        ("2001:db8:7:9::1", 63, true),
        ("2001:db8:7:8:9::1", 128, true),
        ("2001:db8:7:8:9::2", 128, false),
        ("2606:4700::1111", 0, false),
    ] {
        let own = "2001:db8:7:8:9::1".parse().unwrap();
        let found = have_same_start(own, other.parse().unwrap(), bits);
        assert_eq!(found, expected, "{other}/{bits}");
    }
}

/// Gives these answers, one after the other.
struct Stranger(Mutex<VecDeque<Vec<&'static str>>>);

impl Resolve for Stranger {
    fn resolve(&self, _: Name) -> Resolving {
        let answer = self.0.lock().unwrap().pop_front();
        let answer = answer.expect("nobody should look it up again");
        let answer = answer
            .into_iter()
            .map(|it| SocketAddr::new(it.parse().unwrap(), 0));
        let answer: Addrs = Box::new(answer.collect::<Vec<_>>().into_iter());
        Box::pin(async { Ok(answer) })
    }
}

/// The connection itself looks the name up. So nobody can give another answer between a check and that.
#[tokio::test]
async fn a_name_cant_lead_into_the_own_network_later() {
    let site = Site::new(|path, stream| {
        let port = stream.local_addr()?.port();
        match path {
            "/start" => say(stream, "302 Found\r\nLocation: /next", b""),
            "/open" => {
                let next = format!("http://other.example:{port}/back");
                let head =
                    format!("HTTP/1.1 302 Found\r\nLocation: {next}\r\nContent-Length: 0\r\n\r\n");
                stream.write_all(head.as_bytes())?;
                // This connection would still take another request.
                let _ = stream.read(&mut [0; 1000])?;
                say(stream, HTML, b"From before")
            }
            "/back" => {
                let next = format!("http://stranger.example:{port}/next");
                say(stream, &format!("302 Found\r\nLocation: {next}"), b"")
            }
            _ => say(stream, HTML, b"Hello"),
        }
    });
    let stranger = site.address.replace("127.0.0.1", "stranger.example");
    let other = site.address.replace("127.0.0.1", "other.example");
    let refusal = |from: &str| {
        Err(format!(
            "{from} leads into your own network, to {stranger}/next. If that's right, open that \
             address."
        ))
    };
    let hello = || Ok("Hello".to_owned());
    // Only this site is far away.
    let is_near = |address| address != IpAddr::V4(Ipv4Addr::LOCALHOST);
    let (far, near) = ("127.0.0.1", "127.0.0.2");
    let from_start = refusal(&format!("{stranger}/start"));
    for (is_near, start, answers, expected) in [
        (
            is_near as fn(IpAddr) -> bool,
            "/start",
            vec![vec![far], vec![near]],
            from_start.clone(),
        ),
        (
            is_near,
            "/start",
            vec![vec![far, near], vec![near]],
            from_start,
        ),
        // If there are others, those count.
        (is_near, "/start", vec![vec![far], vec![near, far]], hello()),
        // Here, all of it is near. Within the own network, one page may lead to another.
        (|_| true, "/start", vec![vec![far], vec![far]], hello()),
        (
            is_near,
            "/open",
            vec![vec![far], vec![far], vec![near]],
            refusal(&format!("{other}/back")),
        ),
    ] {
        let names = Arc::new(Stranger(Mutex::new(answers.clone().into())));
        let network = Network {
            names: names.clone(),
            is_near,
            only_far: false,
        };
        let page = read_in(
            &network,
            &format!("{stranger}{start}"),
            false,
            Limits::default(),
        )
        .await;
        assert_eq!(page.map(|page| page.text), expected, "{answers:?}");
        assert!(names.0.lock().unwrap().is_empty(), "{answers:?}");
    }
}

/// An agent that's locked in can't get there on its own.
#[tokio::test]
async fn an_agent_of_a_stranger_stays_out_of_the_own_network() {
    let site = Site::new(|_, stream| say(stream, HTML, b"Hello"));
    let named = site.address.replace("127.0.0.1", "router.example");
    for (address, answers, is_near, is_fine) in [
        (&site.address, vec![], true, false),
        (&named, vec![vec!["127.0.0.1"]], true, false),
        (&named, vec![vec!["127.0.0.1"]], false, true),
    ] {
        let network = Network {
            names: Arc::new(Stranger(Mutex::new(answers.into()))),
            is_near: if is_near { |_| true } else { |_| false },
            only_far: true,
        };
        let page = read_in(&network, address, false, Limits::default()).await;
        let refusal = format!("{address}/ is in the user's own network. That needs `outside`.");
        let expected = if is_fine {
            Ok("Hello".into())
        } else {
            Err(refusal)
        };
        assert_eq!(page.map(|page| page.text), expected, "{address}");
    }
}
