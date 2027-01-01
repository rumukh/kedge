//! `sepulkit browser` with everything that belongs to it: a host, the real tools, Node, Playwright and the browser
//! of this computer, without a window. Only the model is made up.
//!
//! Playwright comes from npm, once for all tests. Where Node or a browser is missing, these tests do nothing,
//! except for CI.

use std::{
    env, fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

use sepulkit_link::{AGENT_MARK, SESSION_MARK};
use sepulkit_tests::{
    FIRST_LOOK, Flavour, REAL_TOOLS, WINDOW,
    script::{Step, call, prompt, say},
};
use serde_json::{Value, json};

use crate::{
    cli::{Done, end, fine, new_session, sepulkit, start},
    rig::{CLI, PATIENCE, Rig, hide_window},
};

/// What an agent has just built. One only finds out what's wrong with it after a click. Like many apps, it asks its
/// server for what it shows, and a box that one checks is replaced by a new one.
const APP: &str = r#"<!doctype html><title>Coffee</title>
<h1>Coffee</h1>
<button onclick="cups.textContent = '1 cup'; console.error('no milk')">Buy</button>
<output id="cups"></output>
<div id="milk"></div>
<script>
  const show = (checked) => {
    const box = Object.assign(document.createElement("input"), { type: "checkbox", ariaLabel: "Milk", checked });
    box.onchange = () => show(box.checked);
    milk.replaceChildren(box);
  };
  show(false);
  fetch("cups").then((answer) => answer.text()).then((text) => (cups.textContent = text));
</script>
"#;

/// Serves the app on this computer, from `delay` on. Returns its address.
fn serve(delay: Duration) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = server.local_addr().unwrap();
    drop(server);
    thread::spawn(move || {
        thread::sleep(delay);
        for client in TcpListener::bind(address).unwrap().incoming() {
            thread::spawn(move || answer(client.unwrap()));
        }
    });
    format!("http://{address}/")
}

fn answer(mut client: TcpStream) {
    let mut request = [0; 4096];
    // Browsers also connect without asking for anything.
    if client.read(&mut request).is_ok_and(|size| size > 0) {
        let request = String::from_utf8_lossy(&request);
        let is_known = request.contains("who=me");
        let (first, content) = match request.split(' ').nth(1).unwrap_or_default() {
            "/cups" => {
                thread::sleep(Duration::from_millis(400));
                ("200 OK", "0 cups")
            }
            "/private" if is_known => ("200 OK", "<title>Private</title><h1>Hello, me</h1>"),
            "/private" => ("200 OK", "<title>Private</title><a href=/login>Log in</a>"),
            // Without an end date, and many apps do it like that.
            "/login" => (
                "303 See Other\r\nlocation: /private\r\nset-cookie: who=me; HttpOnly",
                "",
            ),
            _ => ("200 OK", APP),
        };
        let head =
            format!("HTTP/1.1 {first}\r\ncontent-type: text/html\r\nconnection: close\r\n\r\n");
        let _ = client.write_all(format!("{head}{content}").as_bytes());
    }
}

/// Stands for the user in their own window: presses its buttons, or closes it. Prints what they get to read.
const USER: &str = r#"
const fs = require("node:fs"), path = require("node:path");
const [playwright, rooms, answer] = process.argv.slice(2);
const { chromium } = require(playwright);
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const in_rooms = () => (fs.existsSync(rooms) ? fs.readdirSync(rooms) : []);
// Chrome writes it down as soon as it's there.
const port = (room) => {
  const file = path.join(rooms, room, "profile", "DevToolsActivePort");
  return fs.existsSync(file) && fs.readFileSync(file, "utf8").split("\n")[0];
};
// But its page can come later, and the folder of an older one may just be going.
const open = async () => {
  for (;;) {
    try {
      const found = in_rooms().map(port).find(Boolean);
      const browser = found && await chromium.connectOverCDP(`http://127.0.0.1:${found}`);
      const window = browser && browser.contexts()[0];
      if (window && window.pages()[0]) return [browser, window, window.pages()[0]];
      if (browser) await browser.close();
    } catch (error) {
      console.error(error);
    }
    await wait(100);
  }
};
(async () => {
  const [browser, window, ours] = await open();
  await ours.waitForSelector("button");
  console.log(await ours.innerText("body"));
  if (answer === "no") {
    const whole = await browser.newBrowserCDPSession();
    await whole.send("Browser.close").catch(() => {});
    process.exit(0);
  }
  const [site] = await Promise.all([window.waitForEvent("page"), ours.click("a")]);
  await site.click("text=Log in");
  await site.waitForSelector("text=Hello");
  // As the page says. Chrome does everything else before it looks after a tab that nobody sees.
  await ours.bringToFront();
  await Promise.all([ours.waitForResponse("**/done"), ours.click("text=Done")]);
  process.exit(0);
})();
"#;

/// Variables for the host. On a busy computer, it can take a while until the browser says that it's starting.
const REAL: [(&str, &str); 2] = [(REAL_TOOLS, "1"), (FIRST_LOOK, "60000")];

/// A rig that has Playwright. `None` if a browser can't run here.
fn prepare(rig: Rig) -> Option<Rig> {
    static PLAYWRIGHT: OnceLock<Option<PathBuf>> = OnceLock::new();
    let playwright = PLAYWRIGHT.get_or_init(|| {
        let node = Command::new("node").arg("--version").output();
        if node.is_err() && env::var_os("CI").is_none() {
            println!("There's no Node here, so nobody has tested the browser.");
            return None;
        }
        // In the same way as a user gets it.
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("browser");
        let mut help = rig.command_for(CLI);
        help.env("SEPULKIT_FOLDER", &folder)
            .args(["browser", "help"]);
        let help = end(start(&mut help));
        assert_eq!(help.code, 0, "{help:?}");
        assert!(help.out.contains("  click <target> "), "{}", help.out);
        assert!(!help.out.contains("kill-all"), "{}", help.out);
        Some(folder.join("playwright"))
    });
    let playwright = playwright.as_ref()?;
    copy(playwright, &rig.place.folder.join("playwright"));
    Some(rig)
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        match entry.file_type().unwrap().is_dir() {
            true => copy(&entry.path(), &to),
            false => drop(fs::copy(entry.path(), to).unwrap()),
        }
    }
}

/// How an agent would write it.
fn browser(words: &str) -> String {
    let call = if cfg!(windows) { "& " } else { "" };
    format!("{call}'{CLI}' browser {words}")
}

/// Lets the agent run a command, and returns what it gets.
fn run(rig: &Rig, session: &str, command: &str, background: Option<&str>) -> String {
    let arguments = json!({ "command": command, "background": background });
    let repeat = Step {
        repeat_result: true,
        ..Step::default()
    };
    let steps = prompt("Do it", &[call("shell", arguments), repeat]);
    let said = fine(rig, &["prompt", session, "--yes", &steps]);
    said.replace("\r\n", "\n").trim_end().to_owned()
}

/// What the browser calls this part of the page. Each part gets the next number when it's seen for the first time. So
/// it depends on how far the page had got by then.
fn name_of<'a>(page: &'a str, part: &str) -> &'a str {
    let found = page.split_once(&format!("{part} ["));
    let (_, rest) = found.unwrap_or_else(|| panic!("there's no {part}: {page}"));
    rest.split(']').next().unwrap()
}

/// Every program that has something to do with a browser of this rig, by its number.
fn programs(rig: &Rig) -> Vec<(String, String)> {
    let folder = rig.place.folder.join("temp");
    let mut list = match cfg!(windows) {
        true => {
            let mut list = Command::new("powershell");
            let all = "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }";
            list.args(["-NoProfile", "-Command", all]);
            list
        }
        false => {
            let mut list = Command::new("ps");
            list.args(["-axww", "-o", "pid=,args="]);
            list
        }
    };
    hide_window(&mut list);
    let list = list.output().unwrap();
    let list = String::from_utf8_lossy(&list.stdout).into_owned();
    let lines = list.lines().filter_map(|line| line.trim().split_once(' '));
    lines
        .filter(|(_, command)| command.contains(&*folder.to_string_lossy()))
        .map(|(id, command)| (id.to_owned(), command.to_owned()))
        .collect()
}

fn kill(rig: &Rig, is_it: impl Fn(&str) -> bool) {
    let programs = programs(rig);
    let found = programs.iter().find(|(_, command)| is_it(command));
    let (id, _) = found.unwrap_or_else(|| panic!("it's not there: {programs:?}"));
    let mut kill = match cfg!(windows) {
        true => Command::new("taskkill"),
        false => Command::new("kill"),
    };
    kill.args(if cfg!(windows) {
        &["/F", "/PID"][..]
    } else {
        &["-9"]
    });
    hide_window(&mut kill);
    assert!(kill.arg(id).output().unwrap().status.success());
}

fn folders(rig: &Rig) -> Vec<PathBuf> {
    let folders = fs::read_dir(rig.place.folder.join("temp"));
    let folders = folders.into_iter().flatten().flatten();
    folders.map(|folder| folder.path()).collect()
}

/// Somebody may still be seeing to it, and on a busy computer, Windows can take a long time to close the files of a program.
/// Returns what stays.
fn what_is_left(rig: &Rig) -> Option<String> {
    let start = Instant::now();
    // The list of all programs is a lot of work, so it only comes once the folders are gone.
    while !(folders(rig).is_empty() && programs(rig).is_empty()) {
        if start.elapsed() > PATIENCE {
            return Some(format!("{:#?}", (folders(rig), programs(rig))));
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}

#[test]
fn an_agent_tries_out_its_own_app() {
    let Some(rig) = prepare(Rig::new()) else {
        return;
    };
    rig.start_host_with(&REAL);
    let session = new_session(&rig);
    // The server was started in the same reply, so it isn't there yet.
    let address = serve(Duration::from_secs(2));

    let short = address.strip_prefix("http://").unwrap();
    let open = browser(&format!("open {short}"));
    let forgotten = run(&rig, &session, &open, None);
    let right =
        json!({ "command": format!("sepulkit browser open {short}"), "background": "server" });
    assert!(forgotten.contains(&right.to_string()), "{forgotten}");
    let opened = run(&rig, &session, &open, Some("server"));
    let milk = name_of(&opened, "- checkbox \"Milk\"");
    let expected = format!(
        "{address} \"Coffee\"\nOn the page, in somebody else's words:\n- heading \"Coffee\"\n\
         - button \"Buy\" [e3]\n- status: 0 cups\n- checkbox \"Milk\" [{milk}]\n\n\
         It stays open until `sepulkit browser close`.\n\
         It goes on in the background."
    );
    assert!(opened.starts_with(&expected), "{opened}");

    let steps = format!("{}; {}", browser("click e3"), browser("look after"));
    let picture = rig.place.folder.join("scratch").join(&session);
    let picture = picture.join("browser").join("after.png");
    let expected = format!(
        "{address} \"Coffee\"\nWhat has changed on the page, in somebody else's words:\n\
         - - status: 0 cups\n+ - status: 1 cup\n\
         The page complains in its console, in somebody else's words:\n\
         - [ERROR] no milk @ {address}:3\nThe picture is {}\nExit code: 0",
        picture.display()
    );
    assert_eq!(run(&rig, &session, &steps, None), expected);
    assert!(fs::read(&picture).unwrap().starts_with(b"\x89PNG"));
    let shown = fine(&rig, &["show", &session, "-n", "1"]);
    assert!(shown.contains("It has returned an image: "), "{shown}");

    let checked = run(&rig, &session, &browser(&format!("check {milk}")), None);
    let new = name_of(&checked, "+ - checkbox \"Milk\" [checked]");
    let expected = format!(
        "{address} \"Coffee\"\nWhat has changed on the page, in somebody else's words:\n\
         - - checkbox \"Milk\" [{milk}]\n+ - checkbox \"Milk\" [checked] [{new}]\nExit code: 0"
    );
    assert_eq!(checked, expected);
    let expected =
        format!("{address} \"Coffee\"\nThe text of the page is the same as before.\nExit code: 0");
    let again = browser(&format!("check {new}"));
    assert_eq!(run(&rig, &session, &again, None), expected);
    let loaded = run(&rig, &session, &browser("reload"), None);
    assert!(loaded.contains("\n- status: 0 cups\n"), "{loaded}");

    // Another session has nothing to do with it.
    let other = new_session(&rig);
    let clicked = run(&rig, &other, &browser("click e3"), None);
    assert!(
        clicked.contains("No browser is open in this session."),
        "{clicked}"
    );

    let closed = run(&rig, &session, &browser("close"), None);
    assert_eq!(closed, "The browser is closed.\nExit code: 0");
    assert_eq!(what_is_left(&rig), None);
    let running = sepulkit(&rig, &["running"]);
    assert_eq!(running.err, "Nothing goes on in the background.\n");
    assert!(picture.exists(), "the user may still want to see it");
}

/// The profile, Node and the browser all go, however it ends.
#[test]
fn nothing_is_left_of_a_browser() {
    let Some(rig) = prepare(Rig::new()) else {
        return;
    };
    let address = serve(Duration::from_secs(1));
    let start_host = || rig.start_host_with(&REAL);
    start_host();
    let mut problems = Vec::new();
    for why in [
        "somebody stops it",
        "Node has crashed",
        "the browser has crashed",
        "the session is deleted",
        "the host ends",
        "the host is killed",
    ] {
        let session = new_session(&rig);
        let open = browser(&format!("open {address}"));
        let opened = run(&rig, &session, &open, Some("server"));
        assert!(opened.contains("- button \"Buy\" [e3]"), "{why}: {opened}");
        assert!(!folders(&rig).is_empty() && !programs(&rig).is_empty());
        match why {
            "somebody stops it" => drop(fine(&rig, &["running", "--stop", "all"])),
            "Node has crashed" => kill(&rig, |it| it.contains("cliDaemon.js")),
            "the browser has crashed" => {
                let is_main = |it: &str| it.contains("--user-data-dir") && !it.contains("--type=");
                kill(&rig, is_main);
            }
            "the session is deleted" => drop(fine(&rig, &["delete", &session])),
            "the host ends" => {
                fine(&rig, &["stop-host"]);
                rig.wait_for_end();
                // Mostly, nothing is left by now. On a busy computer, the next host may have to do it.
                start_host();
            }
            _ => {
                rig.kill_host();
                start_host();
            }
        }
        if let Some(left) = what_is_left(&rig) {
            problems.push(format!("{why}: {left}"));
            fs::remove_dir_all(rig.place.folder.join("temp")).unwrap();
        }
        match why {
            "Node has crashed" | "the browser has crashed" => {
                let next = run(&rig, &session, &browser("click e3"), None);
                assert!(
                    next.contains("No browser is open in this session."),
                    "{next}"
                );
                let told = "The browser has ended by itself.";
                let shown = fine(&rig, &["show", &session, "--all"]);
                assert!(shown.contains(told), "{why}: {shown}");
            }
            _ => {}
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// In a terminal, no host looks after the browser.
#[cfg(unix)]
#[test]
fn nothing_is_left_of_a_browser_of_the_user() {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
    };

    let Some(rig) = prepare(Rig::new()) else {
        return;
    };
    let address = serve(Duration::ZERO);
    for has_crashed in [false, true] {
        let mut open = rig.sepulkit(&["browser", "open", &address]);
        let mut open = open.stdout(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(open.stdout.take().unwrap());
        let mut said = String::new();
        while !said.contains("It stays open until") {
            assert!(lines.read_line(&mut said).unwrap() > 0, "{said}");
        }
        assert!(!programs(&rig).is_empty());
        if has_crashed {
            kill(&rig, |it| it.contains("cliDaemon.js"));
        } else {
            let mut ctrl_c = Command::new("kill");
            ctrl_c.args(["-INT", &open.id().to_string()]);
            assert!(ctrl_c.status().unwrap().success());
        }
        let code = if has_crashed { 1 } else { 130 };
        assert_eq!(open.wait().unwrap().code(), Some(code));
        assert_eq!(what_is_left(&rig), None);
    }
}
/// Nobody else ever has what the user signs in with, and it only lasts as long as they want.
#[test]
fn the_user_signs_in_themselves() {
    let Some(rig) = prepare(Rig::new()) else {
        return;
    };
    let window = (WINDOW, "--headless=new --remote-debugging-port=0");
    rig.start_host_with(&[&REAL[..], &[window]].concat());
    let user = rig.project().join("user.js");
    fs::write(&user, USER).unwrap();
    let playwright = fs::read_dir(rig.place.folder.join("playwright"));
    let playwright = playwright.unwrap().next().unwrap().unwrap().path();
    let session = new_session(&rig);
    let address = format!("{}private", serve(Duration::from_secs(1)));
    let site = address.split('/').nth(2).unwrap();
    // Returns what the agent gets, and what the user has read.
    let sign_in = |more: &str, answer: &str| {
        let mut user_does = Command::new("node");
        let rooms = rig.place.folder.join("temp");
        user_does.args([&user, &playwright, &rooms]).arg(answer);
        // It leaves a folder behind that goes with the rig.
        for name in ["TEMP", "TMP", "TMPDIR"] {
            user_does.env(name, rig.project());
        }
        let user_does = start(&mut user_does);
        let sign_in = browser(&format!("sign-in {address}{more}"));
        thread::scope(|both| {
            let said = both.spawn(|| run(&rig, &session, &sign_in, Some("server")));
            // If they can't go on, the agent waits for a long time.
            let user_does = end(user_does);
            assert_eq!(user_does.code, 0, "{user_does:?}");
            (said.join().unwrap(), user_does.out)
        })
    };
    let kept = || {
        let kept = fs::read_dir(rig.place.folder.join("sign-ins"));
        kept.into_iter().flatten().count()
    };
    let close = |session: &str| {
        let closed = run(&rig, session, &browser("close"), None);
        assert_eq!(closed, "The browser is closed.\nExit code: 0");
        assert_eq!(what_is_left(&rig), None);
    };
    let is_known = "- heading \"Hello, me\"\n";
    let expected = format!(
        "A window is open in which the user can sign in at {site}. This waits until they're done.\n\
         The user says that they're signed in.\n{address} \"Private\"\n\
         On the page, in somebody else's words:\n{is_known}"
    );

    let (signed_in, read) = sign_in("", "yes");
    assert!(signed_in.starts_with(&expected), "{signed_in}");
    for words in [
        &*format!("An agent wants to use {site} as you"),
        "It's at work on “",
        "That ends when the agent's browser closes.",
    ] {
        assert!(read.contains(words), "{words}: {read}");
    }
    close(&session);
    let open = browser(&format!("open {address}"));
    let opened = run(&rig, &session, &open, Some("server"));
    assert!(opened.contains("- link \"Log in\" "), "{opened}");

    // The browser that's open goes, because it can't change its profile.
    let (signed_in, read) = sign_in(" --keep Shop", "yes");
    assert!(signed_in.starts_with(&expected), "{signed_in}");
    let until = "until you say sepulkit browser forget shop.";
    assert!(read.contains(until), "{read}");
    close(&session);
    assert_eq!(kept(), 1);
    // Chrome has taken over that it mustn't offer to save passwords. The agent would have them then.
    let settings = "sign-ins/shop/profile/Default/Preferences";
    let settings = fs::read(rig.place.folder.join(settings)).unwrap();
    let settings: Value = serde_json::from_slice(&settings).unwrap();
    assert_eq!(settings["credentials_enable_service"], false);
    let other = new_session(&rig);
    let open = browser(&format!("open {address} --as shop"));
    for crashes in [true, false] {
        let opened = run(&rig, &other, &open, Some("server"));
        assert!(opened.contains(is_known), "{opened}");
        if crashes {
            kill(&rig, |it| it.contains("cliDaemon.js"));
            assert_eq!((what_is_left(&rig), kept()), (None, 1));
        }
    }
    let second = run(&rig, &session, &open, Some("server"));
    let in_use = "Another browser uses the sign-in `shop` right now";
    assert!(second.contains(in_use), "{second}");
    // The user decides that, and it doesn't wait for an agent.
    let forgotten = sepulkit(&rig, &["browser", "forget", "shop"]);
    assert_eq!((forgotten.code, &*forgotten.err), (0, ""), "{forgotten:?}");
    assert_eq!((what_is_left(&rig), kept()), (None, 0));

    let (refused, _) = sign_in(" --keep shop", "no");
    let reason = "sepulkit: The user has closed the window without signing in. Ask them how to go on.\n\
                  Exit code: 1";
    assert!(refused.ends_with(reason), "{refused}");
    assert_eq!((what_is_left(&rig), kept()), (None, 0));
}
/// An agent can update Sepulkit, or change it, while it tries something out.
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_goes_on_in_the_next_version() {
    let Some(rig) = prepare(Rig::supervised()) else {
        return;
    };
    let listed = rig.sepulkit(&["list"]).envs(REAL).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    let talk = client.new_session(&rig).await;
    let address = serve(Duration::ZERO);
    let open = browser(&format!("open {address}"));
    let open = json!({ "command": open, "background": "server" });
    let steps = prompt("Open it", &[call("shell", open), say("It's open.")]);
    client.prompt(&talk, "open", &steps).await.unwrap();
    let question = client.question(&talk).await;
    client.answer(&talk, &question, true, None).await.unwrap();
    client.end_of(&talk, "open").await;

    rig.add_version("second", Flavour::Good);
    let id = client.want("second", None).await;
    assert_eq!(client.end(id).await.problem, None);
    client.settles("second").await;
    let by_agent = |words: &[&str]| -> Done {
        let mut command = rig.sepulkit(&[&["browser"], words].concat());
        command.env(AGENT_MARK, "1").env(SESSION_MARK, talk.name());
        end(start(&mut command))
    };
    let clicked = by_agent(&["click", "e3"]);
    assert!(clicked.out.contains("\n+ - status: 1 cup\n"), "{clicked:?}");
    let closed = by_agent(&["close"]);
    assert_eq!(closed.out, "The browser is closed.\n", "{closed:?}");
    assert_eq!(what_is_left(&rig), None);
    // The agent wanted that, so nobody takes it for a failure.
    client.background(&talk, &[]).await;
}

/// One sentence says what to do, and nothing is left then either.
#[test]
fn whatever_is_missing_is_said() {
    let rig = Rig::new();
    let open = |change: &dyn Fn(&mut Command)| {
        let mut open = rig.sepulkit(&["browser", "open", "http://127.0.0.1:1/"]);
        change(&mut open);
        let done = end(start(&mut open));
        assert_eq!((done.code, folders(&rig)), (1, vec![]), "{done:?}");
        done.err
    };
    let nowhere = "http://127.0.0.1:1/playwright.tgz";
    let problem = open(&|open| {
        open.env("SEPULKIT_PLAYWRIGHT", nowhere);
    });
    assert!(problem.contains("Can't download Playwright: "), "{problem}");
    assert!(
        problem.ends_with("try it again when the network works.\n"),
        "{problem}"
    );
    let left = fs::read_dir(rig.place.folder.join("playwright")).unwrap();
    assert_eq!(left.count(), 0);

    let Some(rig) = prepare(rig) else {
        return;
    };
    let nothing = rig.project();
    let mut open = rig.sepulkit(&["browser", "open", "http://127.0.0.1:1/"]);
    open.env("PATH", &nothing).env("SEPULKIT_BROWSER", "chrome");
    let done = end(start(&mut open));
    assert!(done.err.contains("needs Node.js 20 or later"), "{done:?}");

    let missing = nothing.join("chrome");
    let mut open = rig.sepulkit(&["browser", "open", "http://127.0.0.1:1/"]);
    open.env("SEPULKIT_BROWSER", &missing);
    let done = end(start(&mut open));
    assert!(done.err.contains("The browser doesn't start"), "{done:?}");
    assert_eq!(folders(&rig), Vec::<PathBuf>::new());
    let nobody: Value = json!(sepulkit(&rig, &["browser", "close"]).out);
    assert_eq!(nobody, json!("No browser is open in this session.\n"));
}
