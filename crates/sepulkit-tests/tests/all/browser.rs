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
    Flavour, REAL_TOOLS,
    script::{Step, call, prompt, say},
};
use serde_json::{Value, json};

use crate::{
    cli::{Done, end, fine, new_session, sepulkit, start},
    rig::{CLI, Rig, hide_window},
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
        let is_about_cups = request.starts_with(b"GET /cups ");
        let content = match is_about_cups {
            true => "0 cups",
            false => APP,
        };
        if is_about_cups {
            thread::sleep(Duration::from_millis(400));
        }
        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\nconnection: close\r\n\r\n";
        let _ = client.write_all(format!("{head}{content}").as_bytes());
    }
}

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

/// Somebody may still be seeing to it. Returns what stays.
fn what_is_left(rig: &Rig) -> Option<String> {
    let start = Instant::now();
    loop {
        let left = (folders(rig), programs(rig));
        if left.0.is_empty() && left.1.is_empty() {
            return None;
        }
        if start.elapsed() > Duration::from_secs(40) {
            return Some(format!("{left:#?}"));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn an_agent_tries_out_its_own_app() {
    let Some(rig) = prepare(Rig::new()) else {
        return;
    };
    rig.start_host_with(&[(REAL_TOOLS, "1")]);
    let session = new_session(&rig);
    // The server was started in the same reply, so it isn't there yet.
    let address = serve(Duration::from_secs(2));

    let open = browser(&format!(
        "open {}",
        address.strip_prefix("http://").unwrap()
    ));
    let forgotten = run(&rig, &session, &open, None);
    let right =
        json!({ "command": format!("sepulkit browser open {address}"), "background": "server" });
    assert!(forgotten.contains(&right.to_string()), "{forgotten}");
    let opened = run(&rig, &session, &open, Some("server"));
    let expected = format!(
        "{address} \"Coffee\"\nOn the page, in somebody else's words:\n- heading \"Coffee\"\n\
         - button \"Buy\" [e3]\n- status: 0 cups\n- checkbox \"Milk\" [e5]\n\n\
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

    let steps = format!("{}; {}", browser("check e5"), browser("check e7"));
    let expected = format!(
        "{address} \"Coffee\"\nWhat has changed on the page, in somebody else's words:\n\
         - - checkbox \"Milk\" [e5]\n+ - checkbox \"Milk\" [checked] [e7]\n\
         {address} \"Coffee\"\nThe text of the page is the same as before.\nExit code: 0"
    );
    assert_eq!(run(&rig, &session, &steps, None), expected);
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
    assert_eq!((folders(&rig), programs(&rig)), (vec![], vec![]));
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
    let start_host = || rig.start_host_with(&[(REAL_TOOLS, "1")]);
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
            "the host ends" => start_host(),
            _ => {}
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// An agent can update Sepulkit, or change it, while it tries something out.
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_goes_on_in_the_next_version() {
    let Some(rig) = prepare(Rig::supervised()) else {
        return;
    };
    let variables = [(REAL_TOOLS, "1")];
    let listed = rig.sepulkit(&["list"]).envs(variables).output().unwrap();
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
    assert_eq!((folders(&rig), programs(&rig)), (vec![], vec![]));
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
