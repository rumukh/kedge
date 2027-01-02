//! `sepulkit browser open` and `sign-in`: both start a browser, and stay for as long as it's there.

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
    Owner, WAITS_FOR_USER, call_to, engine, go,
    sign_in::{self, Kept},
    talk::{Browser, CLOSED, FILES, LOCK, LONGEST_START, State, USED, folders},
};
use crate::{
    link::{Result, program},
    once::{DONE, INTERRUPTED, line},
    screen::note,
    terminal::CtrlC,
};

/// After so long without a command, the browser closes itself. Nobody should pay with memory for what an agent
/// has forgotten.
const LONGEST_BREAK: Duration = Duration::from_secs(60 * 60);

/// A server that was started together with the browser may need so long until it answers.
const SERVER_PATIENCE: Duration = Duration::from_secs(30);

/// A step waits for so long if something is there, but covered or switched off. What isn't there fails at once.
/// Playwright's own limit is 5 s, and on a busy computer with Windows, a single click can take that long.
const STEP_PATIENCE: Duration = Duration::from_secs(15);

/// The call of an agent waits for so long until the user has signed in. They can still do that later.
const USER_PATIENCE: Duration = Duration::from_secs(10 * 60);

/// How long everything may take to end.
pub const LONGEST_END: Duration = Duration::from_secs(15);

/// How far apart several programs may hear of the same Ctrl+C.
const CTRL_C: Duration = Duration::from_millis(300);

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

/// What somebody wants to open.
struct Wish {
    address: Url,
    /// Whether the user has to sign in there first.
    signs_in: bool,
    /// The name of a sign-in that's kept, or that should be.
    kept: Option<String>,
}

impl Wish {
    /// Reads `open ADDRESS` or `sign-in ADDRESS`. Both can have a name for the sign-in.
    fn read(words: &[String]) -> Result<Self> {
        let signs_in = words.first().is_some_and(|it| it == "sign-in");
        let (command, option) = match signs_in {
            true => ("sign-in", "--keep"),
            false => ("open", "--as"),
        };
        let words: Vec<_> = words.iter().skip(1).map(String::as_str).collect();
        let (what, kept) = match words[..] {
            [what] if !what.starts_with("--") => (what, None),
            [what, mark, name] | [mark, name, what] if mark == option => {
                (what, Some(Kept::name(name)?))
            }
            _ => {
                let call = format!("{} browser {command} ADDRESS", program());
                return Err(format!(
                    "It's `{call}`, or `{call} {option} NAME` with a sign-in that's kept."
                ));
            }
        };
        let address = address(what)?;
        if signs_in && !["http", "https"].contains(&address.scheme()) {
            return Err(format!("Nobody can sign in at `{address}`."));
        }
        Ok(Self {
            address,
            signs_in,
            kept,
        })
    }
}

/// Whether there's somewhere to show a window.
fn has_screen() -> bool {
    let has = |name| env::var_os(name).is_some_and(|it| !it.is_empty());
    let needs_none = !cfg!(target_os = "linux") || sign_in::FOR_TESTS.get().is_some();
    needs_none || has("DISPLAY") || has("WAYLAND_DISPLAY")
}

pub async fn run(sepulkit: &Path, owner: &Owner, words: &[String]) -> Result<u8> {
    let wish = Wish::read(words)?;
    let address = &wish.address;
    let program = program();
    if wish.signs_in && wish.kept.is_none() && !owner.is_agent {
        return Err(format!(
            "With a name, your agents can use the sign-in later: `{program} browser sign-in {address} --keep NAME`"
        ));
    }
    if wish.signs_in && !has_screen() {
        return Err(format!(
            "There's no screen here, so the user can't sign in. An agent on a device with one can do this part: \
             `{program} new --on DEVICE 'TEXT'` starts it."
        ));
    }
    let own_folder = env::var_os(SERVER_MARK).map(PathBuf::from);
    if let Some(folder) = &own_folder {
        // The call of the agent only waits for a few seconds until this is there, and it can take longer to close
        // another browser.
        let _ = fs::create_dir_all(folder).and_then(|()| fs::write(folder.join(STARTING), ""));
    }
    if let Some(browser) = Browser::of(sepulkit, &owner.session, Duration::ZERO).await? {
        if wish.signs_in || wish.kept.is_some() {
            // It can't change its profile.
            owner.close(sepulkit).await?;
        } else if browser.state.waits_for_user {
            return Err(WAITS_FOR_USER.into());
        } else {
            note("A browser is open already, so it's this one that goes there.");
            return go(&browser, &["goto".into(), address.to_string()]).await;
        }
    }
    let folder = match own_folder {
        Some(folder) => folder,
        None if owner.is_agent => {
            return Err(format!(
                "Without the background, the browser would end with this command. So this has to be the call: {}",
                call_to(words)
            ));
        }
        None => folders(sepulkit).join(Uuid::now_v7().to_string()),
    };
    let mut ctrl_c = CtrlC::hear()?;
    let open = tokio::select! {
        open = Open::new(sepulkit, owner, &wish, folder) => open?,
        // Nothing stays of what has begun.
        () = ctrl_c.is_pressed() => return Ok(INTERRUPTED),
    };
    match open {
        Some(open) => open.stay(owner, ctrl_c).await,
        None => Ok(DONE),
    }
}

/// A browser, and all that goes with it. It goes in this order.
struct Open {
    playwright: Playwright,
    browser: Browser,
    room: Room,
    /// Nobody else can use it meanwhile.
    _kept: Option<Kept>,
}

impl Open {
    /// Opens it. `None` if the user has only signed in for later.
    async fn new(
        sepulkit: &Path,
        owner: &Owner,
        wish: &Wish,
        folder: PathBuf,
    ) -> Result<Option<Self>> {
        let Wish { address, .. } = wish;
        let kept = wish.kept.as_ref();
        let kept = kept.map(|name| Kept::take(sepulkit, name, wish.signs_in));
        let kept = kept.transpose()?;
        let mut state = State {
            session: owner.session.clone(),
            socket: None,
            playwright: PathBuf::new(),
            kept: wish.kept.clone(),
            waits_for_user: false,
        };
        let problem = |error| format!("Can't write into the folder of the browser: {error}.");
        let room = Room::new(folder, &state).map_err(problem)?;

        // Both take their time, so they start at once.
        let server = tokio::spawn({
            let address = address.clone();
            async move { is_there(&address, SERVER_PATIENCE).await }
        });
        state.playwright = engine::playwright(sepulkit).await?;
        let browser = engine::find_browser()?;
        let mut profile = kept.as_ref().map(Kept::profile);
        if wish.signs_in {
            state.waits_for_user = true;
            let signed_in = room.sign_in(owner, wish, &state, &browser).await?;
            match &kept {
                Some(kept) => kept.fill(&signed_in, address).map_err(problem)?,
                None => profile = Some(signed_in),
            }
            if !owner.is_agent {
                let name = wish.kept.as_deref().unwrap_or_default();
                line(&format!(
                    "Your agents can use this sign-in from now on. `{} browser forget {name}` deletes it.",
                    program()
                ));
                return Ok(None);
            }
            state.waits_for_user = false;
            state.save(&room.folder).map_err(problem)?;
        }
        // After a crash, only the path in its arguments says whose browser it is.
        #[cfg(unix)]
        if let Some(kept) = &kept {
            let link = room.folder.join("profile");
            std::os::unix::fs::symlink(kept.profile(), &link).map_err(problem)?;
            profile = Some(link);
        }
        let profile = profile.as_deref();
        let playwright = start(&room.folder, &state.playwright, &browser, profile).await?;
        state.socket = Some(playwright.socket.clone());
        let browser = Browser {
            folder: room.folder.clone(),
            state,
        };

        if server.await.unwrap_or(true) {
            go(&browser, &["goto".into(), address.to_string()]).await?;
        } else {
            line(&format!(
                "The browser is open, but after {} s, there's still nobody at {address}. Start the server, \
                 as a call of its own with `background: \"server\"`. Then: {} browser goto {address}",
                SERVER_PATIENCE.as_secs(),
                program()
            ));
        }
        // Only now, the others can go on.
        browser.state.save(&room.folder).map_err(problem)?;
        line(&format!(
            "\nIt stays open until `{} browser close`.",
            program()
        ));
        // Then the call returns with all of this.
        let _ = fs::remove_file(room.folder.join(STARTING));
        Ok(Some(Self {
            playwright,
            browser,
            room,
            _kept: kept,
        }))
    }

    /// Returns when the browser has ended, and nothing is left of it.
    async fn stay(mut self, owner: &Owner, mut ctrl_c: CtrlC) -> Result<u8> {
        let playwright = &mut self.playwright.process;
        let is_interrupted = tokio::select! {
            () = ctrl_c.is_pressed() => true,
            // In a terminal, Ctrl+C reaches Playwright as well, and that may be faster.
            _ = playwright.wait() => timeout(CTRL_C, ctrl_c.is_pressed()).await.is_ok(),
        };
        if is_interrupted {
            let _ = self.browser.stop().await;
            let _ = timeout(LONGEST_END, playwright.wait()).await;
            return Ok(INTERRUPTED);
        }
        let folder = &self.room.folder;
        let is_closed = folder.join(CLOSED).exists();
        let last_use = fs::metadata(folder.join(USED)).and_then(|used| used.modified());
        let is_forgotten = last_use.is_ok_and(|at| {
            let nearly = LONGEST_BREAK - Duration::from_secs(60);
            at.elapsed().is_ok_and(|age| age > nearly)
        });
        if is_forgotten && !is_closed {
            // That ends this program as well.
            let _ = owner.stop_command(folder).await;
        }
        drop(self);
        if is_forgotten && !is_closed {
            line("Nobody has used the browser for an hour, so it has closed itself.");
        } else if !is_closed {
            return Err(
                "The browser has ended by itself. Maybe it has crashed, or somebody has ended it."
                    .into(),
            );
        }
        Ok(DONE)
    }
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

    /// Lets the user sign in. Returns the profile that has it then.
    async fn sign_in(
        &self,
        owner: &Owner,
        wish: &Wish,
        state: &State,
        browser: &Path,
    ) -> Result<PathBuf> {
        let address = &wish.address;
        if !is_there(address, SERVER_PATIENCE).await {
            return Err(format!(
                "There's nobody at {address}. Start the server first, as a call of its own with \
                 `background: \"server\"`."
            ));
        }
        let problem = |error| format!("Can't write into the folder of the browser: {error}.");
        state.save(&self.folder).map_err(problem)?;
        let patience = USER_PATIENCE.as_secs().to_string();
        fs::write(self.folder.join(STARTING), patience).map_err(problem)?;
        let ours = sign_in::Wish {
            address,
            is_for_agent: owner.is_agent,
            task: owner.task().await,
            keep: wish.kept.as_deref(),
        };
        line(&format!(
            "A window is open in which the user can sign in at {}. This waits until they're done.",
            sign_in::site(address)
        ));
        let profile = self.folder.join("profile");
        let is_done = sign_in::wait_for_user(&self.folder, &profile, browser, &ours).await?;
        let profile = sign_in::take_over(&self.folder, profile);
        line(match is_done {
            true => "The user says that they're signed in.",
            false => {
                "The user has closed the window. If the page still wants a sign-in, ask them how to go on."
            }
        });
        Ok(profile)
    }
}

/// Deletes a folder. What was open in there may still be closing. Blocks.
pub fn remove(folder: &Path, patience: Duration) {
    let start = Instant::now();
    while let Err(error) = fs::remove_dir_all(folder)
        && error.kind() != io::ErrorKind::NotFound
        && start.elapsed() < patience
    {
        thread::sleep(Duration::from_millis(100));
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        self.lock = None;
        if env::var_os(SERVER_MARK).is_some() {
            // For an agent, the host does that after the end of this program. Without the file `starting`, it would
            // believe that the browser is ready.
            return;
        }
        #[cfg(unix)]
        sepulkit_contain::end_users_of(&self.folder);
        remove(&self.folder, LONGEST_END);
    }
}

/// Controls a browser, and ends with it.
struct Playwright {
    process: Child,
    /// It also ends when nobody holds this any more, so it can't survive this program.
    _input: Option<ChildStdin>,
    socket: String,
}

async fn start(
    folder: &Path,
    playwright: &Path,
    program: &Path,
    profile: Option<&Path>,
) -> Result<Playwright> {
    let mut has_sandbox = true;
    loop {
        let settings = settings(folder, program, profile, has_sandbox);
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

fn settings(folder: &Path, browser: &Path, profile: Option<&Path>, has_sandbox: bool) -> Value {
    json!({
        "browser": {
            "browserName": "chromium",
            // Without one, it's a new one.
            "userDataDir": profile,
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
        "timeouts": {
            "idle": LONGEST_BREAK.as_millis() as u64,
            "action": STEP_PATIENCE.as_millis() as u64,
        },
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
