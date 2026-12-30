//! What agents and users look up on the web. What can be wrong with a page is among the tests of the
//! command line, because nobody else reads one.

use std::{
    io::{self, Read, Write},
    sync::{Mutex, mpsc::channel},
    time::Duration,
};

use sepulkit_link::devices::Rights;
use serde_json::json;

use crate::{
    cli::{end, json, sepulkit, start},
    pair::{self, Pair},
    remote::{as_json, fine, run},
    rig::{Rig, wait_until},
    site::{Site, say},
};

const HTML: &str = "200 OK\r\nContent-Type: text/html";

#[test]
fn a_search_lists_what_it_finds() {
    let rig = Rig::with_host();
    let found = "First (2026-12-30)\nhttps://example.com/First\nAbout: What's new?\n\n\
                 Second (seen 2026-12-29)\nhttps://example.com/Second\nAbout: What's new?\n";
    let done = sepulkit(&rig, &["web", "What's", "new?"]);
    assert_eq!((done.code, &*done.out, &*done.err), (0, found, ""));
    let page = |name: &str| {
        json!({
            "title": name,
            "address": format!("https://example.com/{name}"),
            "seen": "2026-12-29",
            "text": "About: clocks",
        })
    };
    let mut first = page("First");
    first["changed"] = json!("2026-12-30");
    let expected = json!({ "pages": [first, page("Second")] });
    assert_eq!(json(&rig, &["web", "clocks"]), expected);

    let nothing = sepulkit(&rig, &["web", "nothing"]);
    assert_eq!((nothing.code, &*nothing.out), (0, ""));
    assert_eq!(nothing.err, "Nothing found.\n");
    let failed = sepulkit(&rig, &["web", "not allowed"]);
    assert_eq!(failed.code, 1);
    let why = "sepulkit: This account has no search. Pages still work: `sepulkit web ADDRESS` prints \
               one.\n";
    assert_eq!(failed.err, why);
    // Whoever wanted the page gets a hint.
    let hint = "That was a search. `sepulkit web https://docs.rs/tokio` prints the page.\n";
    assert_eq!(sepulkit(&rig, &["web", "docs.rs/tokio"]).err, hint);
    let other = sepulkit(&rig, &["web", "ftp://example.com"]);
    assert!(other.err.contains("https:// or http://"), "{other:?}");
}

/// So whatever is wrong with one, nobody else notices.
#[test]
fn a_page_needs_no_host() {
    let rig = Rig::new();
    let site = Site::new(|path, stream| match path {
        "/old" => say(stream, "301 Moved\r\nLocation: /new", b""),
        "/new" => {
            let text = "<title>Clocks</title><nav>Menu</nav><p>What time is it?";
            say(stream, HTML, text.as_bytes())
        }
        "/endless" => {
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n")?;
            loop {
                stream.write_all("word\n".repeat(1000).as_bytes())?;
            }
        }
        _ => say(stream, &format!("404 Not Found\r\n{}", &HTML[8..]), b""),
    });
    let address = &site.address;
    let open = |path: &str, more: &[&str]| {
        let address = format!("{address}{path}");
        sepulkit(&rig, &[&["web", &address], more].concat())
    };
    let done = open("/old", &[]);
    assert_eq!(done.out, "# Clocks\n\nWhat time is it?\n");
    assert_eq!(
        (done.code, done.err),
        (0, format!("This is {address}/new\n"))
    );
    let all = open("/new", &["--all"]);
    assert_eq!(all.out, "# Clocks\n\nMenu\n\nWhat time is it?\n");
    assert_eq!(all.err, "");
    let expected = json!({
        "address": format!("{address}/new"),
        "title": "Clocks",
        "text": "# Clocks\n\nWhat time is it?",
    });
    let page = json(&rig, &["web", &format!("{address}/old")]);
    assert_eq!(page, expected);

    let endless = open("/endless", &[]);
    assert_eq!(endless.code, 0);
    assert!(endless.out.starts_with("word\nword\n") && endless.out.len() > 10_000_000);
    assert_eq!(endless.err, "That's not all: it has more than 10 MB.\n");
    let missing = open("/missing", &[]);
    assert_eq!((missing.code, &*missing.out), (1, ""));
    let why = format!("sepulkit: There's nothing at {address}/missing (404).\n");
    assert_eq!(missing.err, why);
    assert!(!rig.is_running());
}

/// Otherwise, strangers could make the user's router do something.
#[test]
fn no_page_leads_into_the_own_network() {
    let rig = Rig::new();
    // It plays the proxy between this computer and everything else.
    let site = Site::new(|path, stream| match path {
        "http://news.example/" => {
            let head = "302 Found\r\nLocation: http://192.168.0.1/restart";
            say(stream, head, b"")
        }
        "http://192.168.0.1/out" => say(stream, "302 Found\r\nLocation: http://news.example/", b""),
        "http://news.example/old" => {
            say(stream, "302 Found\r\nLocation: http://other.example/", b"")
        }
        "http://other.example/" => say(stream, HTML, b"Somewhere else."),
        "http://news.example/later" => {
            let page = b"<meta http-equiv=refresh content='0; url=http://localhost:1/'>";
            say(stream, HTML, page)
        }
        _ => say(stream, HTML, b"The router starts again."),
    });
    // It's in the own network, but that says nothing about the pages. It can also have a name.
    let with_name = site.address.replace("127.0.0.1", "localhost");
    for proxy in [&site.address, &with_name] {
        let open = |address: &str| {
            let mut command = rig.sepulkit(&["web", address]);
            for name in ["NO_PROXY", "no_proxy", "HTTP_PROXY"] {
                command.env_remove(name);
            }
            end(start(command.env("http_proxy", proxy)))
        };
        let [news, later] = ["http://news.example/", "http://news.example/later"];
        for (address, last, next) in [
            (news, news, "http://192.168.0.1/restart"),
            (later, later, "http://localhost:1/"),
            // It doesn't matter where the way began.
            ("http://192.168.0.1/out", news, "http://192.168.0.1/restart"),
        ] {
            let done = open(address);
            let why = format!(
                "sepulkit: {last} leads into your own network, to {next}. If that's right, open that \
                 address.\n"
            );
            assert_eq!((done.code, done.err), (1, why), "{proxy}");
        }
        assert_eq!(open("http://news.example/old").out, "Somewhere else.\n");
    }
    let asked = site.asked().join("\n");
    assert!(
        !asked.contains("/restart") && !asked.contains("localhost"),
        "{asked}"
    );
    // The user or an agent may want just that.
    let mut command = rig.sepulkit(&["web", "http://192.168.0.1/restart"]);
    let done = end(start(command.env("http_proxy", &site.address)));
    assert_eq!(done.out, "The router starts again.\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn another_device_looks_something_up_from_here() {
    let (server, line) = pair::supervised_server().await;
    fine(&mut server.sepulkit(&["list"]));
    let pair = Pair::between(server, line, Rights::Full).await;
    let site = Site::new(|path, stream| match path {
        "/" => say(stream, HTML, b"<nav>Menu</nav><p>It works."),
        _ => say(stream, "404 Not Found", b""),
    });
    let (page, missing) = (&*site.address, format!("{}/missing", site.address));
    let found = as_json(&mut pair.sepulkit(&["web", "clocks"]));
    assert_eq!(found["pages"][0]["text"], "About: clocks");
    assert_eq!(fine(&mut pair.sepulkit(&["web", page])), "It works.\n");
    let all = fine(&mut pair.sepulkit(&["web", "--all", &page.to_uppercase()]));
    assert_eq!(all, "Menu\n\nIt works.\n");
    let gone = run(&mut pair.sepulkit(&["web", &missing]));
    let why = format!("sepulkit: There's nothing at {missing} (404).\n");
    assert_eq!((gone.code, gone.err), (1, why));

    // It's really the other device that opens the page, because it can say no.
    let before = site.asked().len();
    let laptop = pair.laptop_id();
    let limit = ["devices", "rights", laptop.as_str(), "view-only"];
    fine(&mut pair.server.sepulkit(&limit));
    for what in ["clocks", page] {
        let refused = run(&mut pair.sepulkit(&["web", what]));
        assert_eq!(refused.code, 1);
        assert!(refused.err.contains("may only watch"), "{refused:?}");
    }
    assert_eq!(site.asked().len(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_goes_on_for_somebody_who_has_gone() {
    let (server, line) = pair::supervised_server().await;
    fine(&mut server.sepulkit(&["list"]));
    let pair = Pair::between(server, line, Rights::Full).await;
    let (tell, has_gone) = channel();
    let tell = Mutex::new(tell);
    // It says nothing, and notices when nobody waits any more.
    let site = Site::new(move |_, stream| {
        let _ = stream.read(&mut [0]);
        tell.lock().unwrap().send(()).map_err(io::Error::other)
    });
    let waiting = pair.server.place.folder.join("searching");
    let begin = || {
        let before = site.asked().len();
        let search = start(&mut pair.sepulkit(&["web", "forever"]));
        let page = start(&mut pair.sepulkit(&["web", &site.address]));
        wait_until("both", || waiting.exists() && site.asked().len() > before);
        [search, page]
    };
    let until_over = || {
        wait_until("the end of the search", || !waiting.exists());
        // By itself, the command here would wait for 45 seconds.
        has_gone.recv_timeout(Duration::from_secs(30)).unwrap();
    };

    for mut client in begin() {
        client.kill().unwrap();
        client.wait().unwrap();
    }
    until_over();
    let clients = begin();
    let laptop = pair.laptop_id();
    fine(
        &mut pair
            .server
            .sepulkit(&["devices", "revoke", laptop.as_str()]),
    );
    until_over();
    // Nobody lets them in again, so they don't wait for that. Each says why, once: either the answer comes
    // first, or the end of the connection.
    let reasons = [
        "This device may not do that any more.",
        "The other device doesn't let this one in any more.",
    ];
    for done in clients.map(end) {
        assert_eq!(done.code, 1, "{done:?}");
        let said = reasons.map(|reason| done.err.matches(reason).count());
        assert_eq!(said.iter().sum::<usize>(), 1, "{done:?}");
    }
}
