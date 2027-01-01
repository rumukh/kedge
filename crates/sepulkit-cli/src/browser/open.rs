//! `sepulkit browser open`: starts a browser, and stays for as long as it's there.

use std::{
    env,
    fs::{self, File},
    io,
    net::IpAddr,
    path::{Path, PathBuf},
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

use sepulkit_link::SERVER_MARK;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpStream,
    process::{Child, ChildStdin, Command},
    time::{sleep, timeout},
};
use url::{Host, Url};
use uuid::Uuid;

use super::{
    Owner, Report, call_to_open, engine, go,
    talk::{Browser, CLOSED, FILES, LOCK, LONGEST_START, State, USED, folders},
};
use crate::{
    link::{Result, program},
    once::{DONE, line},
    screen::note,
};

/// After so long without a command, the browser closes itself. Nobody should pay with memory for what an agent
/// has forgotten.
const LONGEST_BREAK: Duration = Duration::from_secs(60 * 60);

/// A server that was started together with the browser may need so long until it answers.
const SERVER_PATIENCE: Duration = Duration::from_secs(30);

/// How long everything may take to end.
const LONGEST_END: Duration = Duration::from_secs(15);

/// Node loads this before Playwright. Without it, Playwright wouldn't notice that this program is gone: it looks for
/// the end of its input, but never reads it.
#[cfg(not(target_os = "linux"))]
const FIRST: &str = "data:text/javascript,process.stdin.resume()";

/// On Linux, Chrome makes a socket in its temporary folder, and the path of that can only have about 100 characters.
/// So for the programs that Playwright starts, it's relative.
#[cfg(target_os = "linux")]
const FIRST: &str = "data:text/javascript,import os from 'node:os'; const folder = os.tmpdir(); \
                     os.tmpdir = () => folder; process.env.TMPDIR = 'tmp'; process.stdin.resume()";

/// The call of an agent waits for as long as this is in the folder of its command. The same in `sepulkit-tools`.
const STARTING: &str = "starting";

pub async fn run(sepulkit: &Path, owner: &Owner, words: &[String]) -> Result<u8> {
    let [what] = words else {
        let program = program();
        return Err(format!(
            "`open` takes one address and nothing else: `{program} browser open http://localhost:3000/`"
        ));
    };
    let address = address(what)?;
    if let Some(browser) = Browser::of(sepulkit, &owner.session, Duration::ZERO).await? {
        note("A browser is open already, so it's this one that goes there.");
        return go(&browser, &["goto".into(), address.into()]).await;
    }
    let folder = match env::var_os(SERVER_MARK) {
        Some(folder) => PathBuf::from(folder),
        None if owner.is_agent => {
            return Err(format!(
                "Without the background, the browser would end with this command. So this has to be the call: {}",
                call_to_open(address.as_str())
            ));
        }
        None => folders(sepulkit).join(Uuid::now_v7().to_string()),
    };
    let mut state = State {
        session: owner.session.clone(),
        socket: None,
        playwright: PathBuf::new(),
    };
    let room = Room::new(folder, &state);
    let room = room.map_err(|error| format!("Can't make a folder for the browser: {error}."))?;

    // Both take their time, so they start at once.
    let server = tokio::spawn({
        let address = address.clone();
        async move { is_there(&address, SERVER_PATIENCE).await }
    });
    state.playwright = engine::playwright(sepulkit).await?;
    let mut playwright = start(&room.folder, &state.playwright).await?;
    state.socket = Some(playwright.socket.clone());
    let browser = Browser {
        folder: room.folder.clone(),
        state,
    };

    if server.await.unwrap_or(true) {
        go(&browser, &["goto".into(), address.into()]).await?;
    } else {
        let mut report = Report::default();
        report.say(&format!(
            "The browser is open, but after {} s, there's still nobody at {address}. Start the server, as a \
             call of its own with `background: \"server\"`. Then: {} browser goto {address}",
            SERVER_PATIENCE.as_secs(),
            program()
        ));
        report.print();
    }
    // Only now, the others can go on.
    let saved = browser.state.save(&room.folder);
    saved.map_err(|error| format!("Can't write into the folder of the browser: {error}."))?;
    line(&format!(
        "\nIt stays open until `{} browser close`.",
        program()
    ));
    // Then the call returns with all of this.
    let _ = fs::remove_file(room.folder.join(STARTING));

    let ended = tokio::select! {
        ended = playwright.process.wait() => ended.is_ok(),
        _ = tokio::signal::ctrl_c() => {
            let _ = browser.stop().await;
            timeout(LONGEST_END, playwright.process.wait()).await.is_ok()
        }
    };
    let is_closed = room.folder.join(CLOSED).exists();
    let last_use = fs::metadata(room.folder.join(USED)).and_then(|used| used.modified());
    let is_forgotten = last_use.is_ok_and(|at| {
        let nearly = LONGEST_BREAK - Duration::from_secs(60);
        at.elapsed().is_ok_and(|age| age > nearly)
    });
    if is_forgotten && !is_closed {
        // That ends this program as well.
        let _ = owner.stop_command(&room.folder).await;
    }
    drop(room);
    match () {
        () if is_closed || !ended => {}
        () if is_forgotten => {
            line("Nobody has used the browser for an hour, so it has closed itself.");
        }
        () => {
            return Err(
                "The browser has ended by itself. Maybe it has crashed, or somebody has ended it."
                    .into(),
            );
        }
    }
    Ok(DONE)
}

/// The folder of a browser. It goes with this.
struct Room {
    folder: PathBuf,
    lock: Option<File>,
}

impl Room {
    fn new(folder: PathBuf, state: &State) -> io::Result<Self> {
        fs::create_dir_all(folder.join(FILES))?;
        let mut room = Self { folder, lock: None };
        fs::write(room.folder.join(STARTING), "")?;
        let lock = File::create(room.folder.join(LOCK))?;
        lock.lock()?;
        room.lock = Some(lock);
        state.save(&room.folder)?;
        Ok(room)
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        self.lock = None;
        #[cfg(unix)]
        sepulkit_contain::end_users_of(&self.folder);
        let start = Instant::now();
        while let Err(error) = fs::remove_dir_all(&self.folder) {
            // The browser of an agent has a host that does the rest.
            let has_time = start.elapsed() < LONGEST_END && env::var_os(SERVER_MARK).is_none();
            if error.kind() == io::ErrorKind::NotFound || !has_time {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Controls a browser, and ends with it.
struct Playwright {
    process: Child,
    /// It also ends when nobody holds this any more, so it can't survive this program.
    _input: Option<ChildStdin>,
    socket: String,
}

async fn start(folder: &Path, playwright: &Path) -> Result<Playwright> {
    let program = engine::find_browser()?;
    let mut has_sandbox = true;
    loop {
        let settings = settings(folder, &program, has_sandbox);
        let problem = match try_to_start(folder, playwright, &settings).await? {
            Ok(started) => return Ok(started),
            Err(problem) => problem,
        };
        let problem = without_noise(&problem);
        if has_sandbox && problem.to_lowercase().contains("sandbox") {
            // That's so for root, and in many containers.
            note(
                "The sandbox of the browser doesn't work here, so it runs without one. Better only open \
                 pages that you know.",
            );
            has_sandbox = false;
            continue;
        }
        if let Some(problem) = engine::is_node_too_old().await {
            return Err(problem);
        }
        let problem = sepulkit_text::safe::ends(&problem, 2_000);
        return Err(format!(
            "The browser doesn't start ({}). This is what Playwright says:\n{problem}",
            program.display()
        ));
    }
}

/// Playwright says everything up to three times, and begins with all the options of the browser.
fn without_noise(problem: &str) -> String {
    let once = problem.split("\nCall log:\n").next().unwrap_or_default();
    let is_news = |line: &&str| !line.trim().is_empty() && !line.starts_with("<launching> ");
    let lines: Vec<_> = once.lines().filter(is_news).collect();
    lines.join("\n")
}

fn settings(folder: &Path, browser: &Path, has_sandbox: bool) -> Value {
    json!({
        "browser": {
            "browserName": "chromium",
            "launchOptions": {
                "executablePath": browser,
                "headless": true,
                "chromiumSandbox": has_sandbox,
            },
        },
        "outputDir": folder.join(FILES),
        "filePaths": "absolute",
        // Agents have a shell, so this would only keep them from looking at a page that they've just written.
        "allowUnrestrictedFileAccess": true,
        // All of this would be in every answer.
        "codegen": "none",
        "imageResponses": "omit",
        "snapshot": { "mode": "none" },
        "console": { "level": "warning" },
        "timeouts": { "idle": LONGEST_BREAK.as_millis() as u64 },
    })
}

/// The inner error is what Playwright says.
async fn try_to_start(
    folder: &Path,
    playwright: &Path,
    settings: &Value,
) -> Result<Result<Playwright>> {
    let problem = |error: io::Error| format!("The browser can't be started: {error}.");
    let config = folder.join("settings.json");
    fs::write(&config, settings.to_string()).map_err(problem)?;
    let log = folder.join("playwright.log");
    let errors = File::create(&log).map_err(problem)?;
    let mut node = Command::new("node");
    node.args(["--import", FIRST])
        .arg(playwright.join(engine::PROGRAM))
        .arg("b")
        .arg(format!("--config={}", config.display()))
        // Playwright also reads settings from the folder where it runs, and those of a project could start
        // another program.
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(errors)
        .kill_on_drop(true);
    // The same goes for variables.
    for (name, _) in env::vars_os() {
        let upper = name.to_string_lossy().to_uppercase();
        if upper.starts_with("PLAYWRIGHT") || upper.starts_with("PW") || upper == "NODE_OPTIONS" {
            node.env_remove(name);
        }
    }
    let temp = folder.join("tmp");
    fs::create_dir_all(&temp).map_err(problem)?;
    for name in ["TEMP", "TMP", "TMPDIR"] {
        node.env(name, &temp);
    }
    node.env("PWTEST_DAEMON_SESSION_DIR", folder)
        .env("PWTEST_CLI_GLOBAL_CONFIG", folder)
        // The name of a socket can't be long.
        .env(
            "PWTEST_SOCKETS_DIR",
            if cfg!(windows) {
                folder
            } else {
                Path::new(".")
            },
        );
    let mut process = match node.spawn() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(engine::no_node()),
        process => process.map_err(problem)?,
    };
    let output = process.stdout.take().ok_or("Playwright has no output.")?;
    let mut lines = BufReader::new(output).lines();
    let mut said = String::new();
    let socket = timeout(LONGEST_START, async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(socket) = line.strip_prefix("Daemon listening on ") {
                return Some(socket.trim().to_owned());
            }
            said.push_str(&line);
            said.push('\n');
        }
        None
    });
    let Ok(Some(socket)) = socket.await else {
        let _ = process.kill().await;
        let errors = fs::read_to_string(&log).unwrap_or_default();
        return Ok(Err(said + &errors));
    };
    // If nobody read what else it says, it would have to wait.
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    Ok(Ok(Playwright {
        _input: process.stdin.take(),
        process,
        socket,
    }))
}

/// What somebody means: a whole address, a file, or a site without `https://`.
pub fn address(what: &str) -> Result<Url> {
    let what = what.trim();
    let here = env::current_dir().unwrap_or_default();
    let path = here.join(what);
    if path.is_file() {
        let path = path.canonicalize().unwrap_or(path);
        let path = sepulkit_link::place::without_prefix(path);
        return Url::from_file_path(path).map_err(|()| format!("`{what}` has no address."));
    }
    let has_start = what.contains("://") || what.starts_with("about:") || what.starts_with("data:");
    let is_path = Path::new(what).is_absolute() || what.starts_with('.');
    if !has_start && is_path {
        return Err(format!("There's no file `{what}`."));
    }
    let whole = match has_start {
        true => what.to_owned(),
        false => format!("http://{what}"),
    };
    let problem = |error| format!("`{what}` is no address: {error}.");
    let mut address = Url::parse(&whole).map_err(problem)?;
    if !has_start && !is_near(&address) {
        let _ = address.set_scheme("https");
    }
    Ok(address)
}

/// Whether it's on this computer or in this network, where nobody has certificates.
fn is_near(address: &Url) -> bool {
    match address.host() {
        Some(Host::Domain(name)) => !name.contains('.') || is_local(address),
        Some(Host::Ipv4(ip)) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
        }
        Some(Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unique_local() || ip.is_unspecified(),
        None => false,
    }
}

fn is_local(address: &Url) -> bool {
    match address.host() {
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unspecified(),
        None => false,
    }
}

/// Waits until somebody answers there, if it's on this computer. Everywhere else, the browser finds out.
pub async fn is_there(address: &Url, patience: Duration) -> bool {
    let Some(port) = address
        .port_or_known_default()
        .filter(|_| is_local(address))
    else {
        return true;
    };
    let start = Instant::now();
    loop {
        // A server only listens to one of them.
        let [four, six] = ["127.0.0.1", "::1"].map(|ip| async move {
            let ip: IpAddr = ip.parse().ok()?;
            // Windows takes seconds to say that nobody is there.
            let stream = timeout(Duration::from_millis(500), TcpStream::connect((ip, port)));
            stream.await.ok()?.ok()
        });
        let (four, six) = tokio::join!(four, six);
        if four.or(six).is_some() {
            return true;
        }
        if start.elapsed() > patience {
            return false;
        }
        sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_can_be_short() {
        for (what, expected) in [
            ("localhost:3000", "http://localhost:3000/"),
            ("localhost:3000/a?b#c", "http://localhost:3000/a?b#c"),
            ("app.localhost", "http://app.localhost/"),
            ("127.0.0.1:80", "http://127.0.0.1/"),
            ("192.168.1.7", "http://192.168.1.7/"),
            ("[::1]:5173/x", "http://[::1]:5173/x"),
            ("nas/photos", "http://nas/photos"),
            ("example.com/a", "https://example.com/a"),
            (" https://example.com ", "https://example.com/"),
            ("http://example.com:8080", "http://example.com:8080/"),
            ("about:blank", "about:blank"),
            ("data:text/html,<p>a", "data:text/html,<p>a"),
        ] {
            assert_eq!(
                address(what).map(String::from),
                Ok(expected.into()),
                "{what}"
            );
        }
        for what in ["", "a b", "./missing.html", "https://"] {
            assert!(address(what).is_err(), "{what}");
        }
    }

    #[test]
    fn a_browser_that_does_not_start_says_why() {
        let said = "[TargetClosedError2: Target page, context or browser has been closed\nBrowser logs:\n\n\
                    <launching> /opt/google/chrome/chrome --no-sandbox --headless\n<launched> pid=7\n\
                    [pid=7][err] FATAL: Socket path too long\nCall log:\n  - <launched> pid=7\n\
                    \x20 - [pid=7][err] FATAL: Socket path too long\n] {\n  log: [\n";
        let expected = "[TargetClosedError2: Target page, context or browser has been closed\n\
                        Browser logs:\n<launched> pid=7\n[pid=7][err] FATAL: Socket path too long";
        assert_eq!(without_noise(said), expected);
    }

    #[test]
    fn a_file_has_an_address() {
        let file = tempfile::Builder::new().suffix(".html").tempfile().unwrap();
        let path = file.path().to_str().unwrap();
        let address = address(path).unwrap();
        assert_eq!(address.scheme(), "file");
        let found = address.to_file_path().unwrap().canonicalize().unwrap();
        assert_eq!(found, file.path().canonicalize().unwrap());
    }

    #[tokio::test]
    async fn a_server_that_was_just_started_is_waited_for() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let address = Url::parse(&format!("http://localhost:{port}/")).unwrap();
        assert!(is_there(&address, Duration::ZERO).await);
        drop(server);
        assert!(!is_there(&address, Duration::ZERO).await);
        let later = async {
            sleep(Duration::from_millis(700)).await;
            tokio::net::TcpListener::bind(("127.0.0.1", port)).await
        };
        let (is_there, _server) = tokio::join!(is_there(&address, Duration::from_secs(20)), later);
        assert!(is_there);
        // The browser finds that out by itself.
        let elsewhere = Url::parse("https://example.com:1/").unwrap();
        assert!(super::is_there(&elsewhere, Duration::ZERO).await);
    }
}
