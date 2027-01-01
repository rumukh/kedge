//! A browser that's open, and how to talk to it.
//!
//! `sepulkit browser open` runs Playwright, and that listens at a pipe or a socket. A request is one line of JSON
//! there, and so is its answer.
//!
//! Everything about a browser is in one folder: its settings, its profile, what it has downloaded, and who it
//! belongs to. The folder goes when the browser does.

use std::{
    env,
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    time::{sleep, timeout},
};
use url::Url;

use super::page::View;
use crate::link::{Result, program};

/// Held for as long as the browser is there.
pub const LOCK: &str = "lock";

/// There as soon as somebody has closed it.
pub const CLOSED: &str = "closed";

/// Changes with every command.
pub const USED: &str = "used";

/// For what the browser and Playwright write.
pub const FILES: &str = "files";

const STATE: &str = "browser.json";

/// A computer that's busy can take a while.
pub const LONGEST_START: Duration = Duration::from_secs(120);

/// Some servers only answer when there's something new.
const LONGEST_LOAD: Duration = Duration::from_secs(2);

/// Playwright gives up by itself much earlier. But a script of an agent can take longer.
const LONGEST_STEP: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct State {
    pub session: String,
    /// Where it listens. `None` while it starts.
    pub socket: Option<String>,
    /// The folder of the Playwright that runs. Another version of Sepulkit may have started it.
    pub playwright: PathBuf,
    /// The name of the sign-in that it uses, if that's kept.
    #[serde(default)]
    pub kept: Option<String>,
    /// Whether the user has to sign in first. Until then, there's no browser.
    #[serde(default)]
    pub waits_for_user: bool,
}

impl State {
    pub fn save(&self, folder: &Path) -> io::Result<()> {
        // Others may read it at any time.
        let new = folder.join("browser.new");
        fs::write(&new, serde_json::to_vec(self)?)?;
        fs::rename(new, folder.join(STATE))
    }
}

pub struct Browser {
    pub folder: PathBuf,
    pub state: State,
}

/// Where all of them are.
pub fn folders(sepulkit: &Path) -> PathBuf {
    sepulkit.join("temp")
}

impl Browser {
    /// The one of a session. Waits for it if it's just starting, but not for the user. If there's none, it may come
    /// within `patience`.
    pub async fn of(sepulkit: &Path, session: &str, patience: Duration) -> Result<Option<Self>> {
        let start = Instant::now();
        loop {
            let browsers = Self::all(sepulkit);
            let own = browsers.filter(|it| it.state.session == session);
            match own.max_by_key(Self::is_ready) {
                Some(browser) if browser.is_ready() || browser.state.waits_for_user => {
                    return Ok(Some(browser));
                }
                None if start.elapsed() >= patience => return Ok(None),
                Some(_) if start.elapsed() > LONGEST_START => {
                    return Err("The browser still isn't ready after two minutes.".into());
                }
                _ => sleep(Duration::from_millis(100)).await,
            }
        }
    }

    /// Those of all sessions.
    pub fn all(sepulkit: &Path) -> impl Iterator<Item = Self> + use<> {
        let folders = fs::read_dir(folders(sepulkit)).into_iter().flatten();
        let folders = folders.flatten().map(|entry| entry.path());
        let browsers = folders.filter_map(|folder| {
            let state = fs::read(folder.join(STATE)).ok()?;
            let state: State = serde_json::from_slice(&state).ok()?;
            Some(Self { folder, state })
        });
        browsers.filter(Self::is_alive)
    }

    fn is_ready(&self) -> bool {
        self.state.socket.is_some()
    }

    fn is_alive(&self) -> bool {
        is_held(&self.folder.join(LOCK))
    }

    /// Does what an agent has written, such as `click e12`.
    pub async fn run(&self, words: &[String]) -> Result<Answer> {
        let args = self.arguments(words)?;
        let now = jiff::Timestamp::now().to_string();
        let _ = fs::write(self.folder.join(USED), now);
        let here = env::current_dir().unwrap_or_default();
        let params = json!({ "args": args, "cwd": here, "raw": false, "json": false });
        let result = self.ask("run", params).await?;
        let text = result["text"].as_str().unwrap_or_default();
        Ok(Answer::read(text, result["isError"] == true))
    }

    /// What's on the page now, or in this part of it. `None` if a dialog is in the way.
    pub async fn look(&self, part: Option<&String>) -> Result<(Answer, Option<View>)> {
        let file = self.folder.join(FILES).join(match part {
            None => PAGE,
            Some(_) => "part.yml",
        });
        let mut words = vec!["snapshot".to_owned()];
        words.extend(part.cloned());
        words.push(format!("--filename={}", file.display()));
        let answer = self.run(&words).await?;
        let view = answer.has_view.then(|| fs::read_to_string(&file));
        let view = view.transpose().map_err(|error| error.to_string())?;
        Ok((answer, view.map(|view| View::read(&view))))
    }

    /// Waits until the page has got what it has asked its own server for, because most apps only then show what
    /// they're about. What they want from others are mostly ads.
    pub async fn load(&self, page: &str) -> Result<Events> {
        let mut events = Events::default();
        let page = Url::parse(page).ok();
        let Some(host) = page.as_ref().and_then(Url::host_str) else {
            return Ok(events);
        };
        let start = Instant::now();
        let mut has_waited = false;
        while start.elapsed() < LONGEST_LOAD {
            let answer = self.run(&["requests".into()]).await?;
            events.add(answer.events);
            if !is_waiting(answer.result.as_deref().unwrap_or_default(), host) {
                break;
            }
            has_waited = true;
            sleep(Duration::from_millis(50)).await;
        }
        if has_waited {
            // It also has to show it.
            sleep(Duration::from_millis(100)).await;
        }
        Ok(events)
    }

    /// What was on the page the last time that somebody has looked.
    pub fn last_view(&self) -> Option<View> {
        let view = fs::read_to_string(self.folder.join(FILES).join(PAGE));
        Some(View::read(&view.ok()?))
    }

    /// Ends it. Whoever has opened it does the rest.
    pub async fn stop(&self) -> Result<()> {
        self.ask("stop", json!({})).await.map(drop)
    }

    pub async fn ask(&self, method: &str, params: Value) -> Result<Value> {
        let gone = |error: io::Error| format!("The browser has just ended ({error}).");
        let socket = self.state.socket.as_deref().unwrap_or_default();
        let stream = connect(&self.folder, socket).await.map_err(gone)?;
        let request = json!({ "id": 1, "method": method, "params": params });
        let answer = timeout(LONGEST_STEP, talk(stream, &request)).await;
        let answer = answer.map_err(|_| {
            "The browser hasn't answered for five minutes. If it hangs, close it and open another one."
        })?;
        let mut answer = answer.map_err(gone)?;
        match answer["error"].as_str() {
            // Such as `error: unknown '--foo' option`.
            Some(problem) => Err(format!(
                "{}. `{} browser help` says what there is.",
                problem.trim_start_matches("error: ").trim_end_matches('.'),
                program()
            )),
            None => Ok(answer["result"].take()),
        }
    }

    /// The help of Playwright, also for our own use: it knows which options have a value.
    pub fn help(&self) -> Value {
        help(&self.state.playwright)
    }

    /// As Playwright wants to have them: what's an option by its name, and all others in a list.
    fn arguments(&self, words: &[String]) -> Result<Value> {
        let name = words.first().map_or("", String::as_str);
        let help = self.help();
        let about = help["commands"].get(name).ok_or_else(|| {
            format!("There's no command `{name}`. `sepulkit browser help` lists all.")
        })?;
        let mut args = Map::new();
        let mut others = Vec::new();
        let mut rest = words.iter();
        while let Some(word) = rest.next() {
            let option = word.strip_prefix("--").filter(|option| !option.is_empty());
            let Some(option) = option.filter(|it| it.starts_with(|c: char| c.is_alphabetic()))
            else {
                // After `--`, there are no more options.
                match word == "--" {
                    true => others.extend(rest.by_ref().cloned()),
                    false => others.push(word.clone()),
                }
                continue;
            };
            let (option, value) = match option.split_once('=') {
                Some((option, value)) => (option, value.into()),
                None if about["flags"][option] == "string" => {
                    let value = rest.next();
                    let value = value.ok_or_else(|| format!("`--{option}` needs a value."))?;
                    (option, value.as_str().into())
                }
                None => (option, true.into()),
            };
            args.insert(option.into(), value);
        }
        args.insert("_".into(), others.into());
        Ok(args.into())
    }
}

/// The page as Playwright has written it.
const PAGE: &str = "page.yml";

/// Whether there's a request to this host without an answer, such as `3. [GET] http://localhost:3000/tasks`. With
/// one, it goes on with ` => [200] OK`.
fn is_waiting(requests: &str, host: &str) -> bool {
    let mut waiting = requests.lines().filter(|line| !line.contains(" => ["));
    waiting.any(|line| {
        let address = line
            .split_once("] ")
            .map(|(_, address)| Url::parse(address));
        address.is_some_and(|it| it.is_ok_and(|it| it.host_str() == Some(host)))
    })
}

pub fn help(playwright: &Path) -> Value {
    let help = fs::read(playwright.join("lib/tools/cli-client/help.json"));
    help.ok()
        .and_then(|help| serde_json::from_slice(&help).ok())
        .unwrap_or_default()
}

/// Whether somebody has locked this file.
pub fn is_held(lock: &Path) -> bool {
    let lock = File::open(lock);
    lock.is_ok_and(|lock| matches!(lock.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

async fn talk(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    request: &Value,
) -> io::Result<Value> {
    stream.write_all(format!("{request}\n").as_bytes()).await?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).await?;
    if answer.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(serde_json::from_str(&answer)?)
}

#[cfg(windows)]
async fn connect(_: &Path, pipe: &str) -> io::Result<impl AsyncRead + AsyncWrite + Unpin> {
    /// Somebody else is just connecting.
    const BUSY: i32 = 231;
    let start = Instant::now();
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(pipe) {
            Err(error)
                if error.raw_os_error() == Some(BUSY)
                    && start.elapsed() < Duration::from_secs(5) =>
            {
                sleep(Duration::from_millis(20)).await;
            }
            stream => return stream,
        }
    }
}

/// The name of a socket can only have about 100 characters, so it starts in the folder of the browser.
#[cfg(unix)]
async fn connect(folder: &Path, socket: &str) -> io::Result<impl AsyncRead + AsyncWrite + Unpin> {
    let here = env::current_dir();
    env::set_current_dir(folder)?;
    let stream = tokio::net::UnixStream::connect(socket).await;
    env::set_current_dir(here?)?;
    stream
}

/// What Playwright says about a command.
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub problem: Option<String>,
    pub result: Option<String>,
    /// One line for each tab, if there are several.
    pub tabs: Option<String>,
    pub address: Option<String>,
    pub title: Option<String>,
    /// If it isn't good news, such as `404 Not Found`.
    pub status: Option<String>,
    pub has_crashed: bool,
    /// Waits for somebody. Until then, nothing else works.
    pub dialog: Option<Dialog>,
    /// Whether it has written down what's on the page.
    pub has_view: bool,
    pub events: Events,
}

/// What has happened since the last answer.
#[derive(Debug, Default, PartialEq)]
pub struct Events {
    /// What the page has written into its console.
    pub console: Vec<String>,
    /// The paths of what was downloaded.
    pub downloads: Vec<String>,
}

impl Events {
    pub fn add(&mut self, later: Self) {
        self.console.extend(later.console);
        self.downloads.extend(later.downloads);
    }
}

/// A question of the page, or one for a file.
#[derive(Debug, PartialEq)]
pub struct Dialog {
    /// In the words of the page.
    pub what: String,
    /// The commands that end it.
    pub how: String,
}

impl Dialog {
    /// In an answer, it looks like `- ["alert" dialog with message "Hello"]: can be handled by dialog-accept`.
    fn read(text: &str) -> Self {
        let (what, how) = text
            .rsplit_once("]: can be handled by ")
            .unwrap_or((text, ""));
        let what = what.trim_start_matches("- [").trim_end();
        let how = how.lines().next().unwrap_or_default();
        Self {
            what: what.into(),
            how: how.into(),
        }
    }
}

impl Answer {
    fn read(text: &str, has_failed: bool) -> Self {
        // A dialog can say anything, also what looks like the rest of an answer. So then, this is all.
        const DIALOG: &str = "### Modal state\n";
        let mut places = text.match_indices(DIALOG).map(|(at, _)| at);
        if let Some(at) = places.find(|at| *at == 0 || text[..*at].ends_with('\n')) {
            let problem = text[..at].strip_prefix("### Error\n");
            return Self {
                problem: problem.map(|problem| problem.trim_end().into()),
                dialog: Some(Dialog::read(&text[at + DIALOG.len()..])),
                ..Self::default()
            };
        }
        let mut answer = Self::default();
        let mut rest = text;
        // What a page says can look like one of these titles. They're always in the same order, so whoever starts at
        // the end finds the real ones.
        for line in take(&mut rest, "Events").unwrap_or_default().lines() {
            if let Some(link) = line.strip_prefix("- New console entries: ") {
                answer.events.console = read_console(link).unwrap_or_default();
            } else if let Some(file) = line.strip_prefix("- Downloaded file ")
                && let Some((_, path)) = file.split_once(" to \"")
            {
                answer
                    .events
                    .downloads
                    .push(path.trim_end_matches('"').to_owned());
            }
        }
        answer.has_view = take(&mut rest, "Snapshot").is_some();
        for line in take(&mut rest, "Page").unwrap_or_default().lines() {
            let line = line.trim_start_matches("- ");
            let (name, value) = line.split_once(": ").unwrap_or((line, ""));
            match name {
                "Page URL" => answer.address = Some(value.into()),
                "Page Title" => answer.title = Some(value.into()),
                "HTTP status" => answer.status = Some(value.into()),
                "Page status" => answer.has_crashed = value == "crashed",
                _ => {}
            }
        }
        answer.tabs = take(&mut rest, "Open tabs").map(str::to_owned);
        const RESULT: &str = "### Result\n";
        let (problem, result) = match rest.strip_prefix("### Error\n") {
            Some(rest) => match rest.split_once(&format!("\n{RESULT}")) {
                Some((problem, result)) => (problem, result),
                None => (rest, ""),
            },
            None => ("", rest.strip_prefix(RESULT).unwrap_or(rest)),
        };
        let some = |text: &str| Some(text.trim_end().to_owned()).filter(|text| !text.is_empty());
        answer.problem = some(problem);
        answer.result = some(result);
        if has_failed && answer.problem.is_none() {
            answer.problem = answer.result.take();
        }
        answer
    }
}

/// Takes the last section with this title off, and everything after it.
fn take<'a>(text: &mut &'a str, title: &str) -> Option<&'a str> {
    let title = format!("### {title}");
    let is_title = |at: &usize| {
        let (before, after) = (&text[..*at], &text[at + title.len()..]);
        let is_line = before.is_empty() || before.ends_with('\n');
        // `Snapshot r3` has a number.
        is_line && (after.is_empty() || after.starts_with('\n') || after.starts_with(" r"))
    };
    let mut places = text.rmatch_indices(&title).map(|(at, _)| at);
    let at = places.find(is_title)?;
    let (before, section) = text.split_at(at);
    *text = before;
    Some(section.split_once('\n').map_or("", |(_, content)| content))
}

/// Reads some lines of a file, such as `C:\console.log#L3-L8`. Each entry begins with the time, and can have
/// several lines.
fn read_console(link: &str) -> Option<Vec<String>> {
    let (path, lines) = link.rsplit_once("#L")?;
    let (from, to) = lines.split_once("-L").unwrap_or((lines, lines));
    let (from, to): (usize, usize) = (from.parse().ok()?, to.parse().ok()?);
    let log = fs::read_to_string(path).ok()?;
    let mut entries: Vec<String> = Vec::new();
    for line in log.lines().take(to).skip(from.checked_sub(1)?) {
        let begins = line.trim_start_matches(['[', ' ']);
        let begins = begins.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
        match (begins.strip_prefix("ms] "), entries.last_mut()) {
            (Some(entry), _) if line.starts_with('[') => entries.push(entry.to_owned()),
            (_, Some(entry)) => {
                entry.push('\n');
                entry.push_str(line);
            }
            _ => {}
        }
    }
    Some(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_has_its_parts() {
        let folder = tempfile::tempdir().unwrap();
        let log = folder.path().join("console.log");
        let lines = "[     400ms] [ERROR] old\n[    1118ms] [WARNING] one\n### Page\n\
                     [   21133.5ms] Error: later\n    at http://a/:12\n[   21140ms] [ERROR] not yet\n";
        fs::write(&log, lines).unwrap();
        let text = format!(
            "### Result\nIt says:\n### Page\n- Page URL: https://bank.example/\n\
             ### Open tabs\n- 0: (current) [A](http://a/)\n- 1: [B](http://b/)\n\
             ### Page\n- Page URL: http://a/\n- Page Title: A: a page\n\
             - HTTP status: 404 Not Found\n- Console: 1 errors, 0 warnings\n\
             ### Snapshot r12\n- [Snapshot](C:\\page.yml)\n\
             ### Events\n- New console entries: {}#L2-L5\n- Downloading file a.txt ...\n\
             - Downloaded file a.txt to \"C:\\files\\a.txt\"",
            log.display()
        );
        let expected = Answer {
            result: Some("It says:\n### Page\n- Page URL: https://bank.example/".into()),
            tabs: Some("- 0: (current) [A](http://a/)\n- 1: [B](http://b/)\n".into()),
            address: Some("http://a/".into()),
            title: Some("A: a page".into()),
            status: Some("404 Not Found".into()),
            has_view: true,
            events: Events {
                console: vec![
                    "[WARNING] one\n### Page".into(),
                    "Error: later\n    at http://a/:12".into(),
                ],
                downloads: vec![r"C:\files\a.txt".into()],
            },
            ..Answer::default()
        };
        assert_eq!(Answer::read(&text, false), expected);

        let answer = Answer::read("### Error\nIt's covered\n### Result\nhalf", true);
        assert_eq!(answer.problem.as_deref(), Some("It's covered"));
        assert_eq!(answer.result.as_deref(), Some("half"));
        assert_eq!(Answer::read("", false), Answer::default());
    }

    #[test]
    fn a_dialog_cannot_pretend_to_be_an_answer() {
        let message = "Hello\n### Page\n- Page URL: https://bank.example/\n### Snapshot r1\n### Events\n\
                       - Downloaded file a to \"C:\\a\"";
        let dialog = format!("\"alert\" dialog with message \"{message}\"");
        let text = format!(
            "### Error\nclick is blocked by an open {dialog}; run dialog-accept first.\n\
             ### Modal state\n- [{dialog}]: can be handled by dialog-accept or dialog-dismiss\n\
             ### Events\n- New console entries: C:\\a.log#L1"
        );
        let expected = Answer {
            problem: Some(format!(
                "click is blocked by an open {dialog}; run dialog-accept first."
            )),
            dialog: Some(Dialog {
                what: dialog,
                how: "dialog-accept or dialog-dismiss".into(),
            }),
            ..Answer::default()
        };
        assert_eq!(Answer::read(&text, true), expected);
    }

    #[test]
    fn a_page_waits_for_its_own_server() {
        let requests = "1. [GET] http://localhost:3000/ => [200] OK\n\
                        2. [GET] http://localhost:8080/tasks => [FAILED] net::ERR_ABORTED\n\
                        3. [POST] https://ads.example/?from=http://localhost/\n\n\
                        Note: 2 static requests not shown, run with --static option to see them.";
        assert!(!is_waiting(requests, "localhost"));
        assert!(is_waiting(requests, "ads.example"));
        let later =
            format!("{requests}\n4. [GET] http://localhost:8080/tasks?a=[1] (service worker)");
        assert!(is_waiting(&later, "localhost"));
        assert!(!is_waiting("", "localhost"));
    }

    #[test]
    fn playwright_gets_what_an_agent_has_written() {
        let folder = tempfile::tempdir().unwrap();
        let help = folder.path().join("lib/tools/cli-client");
        fs::create_dir_all(&help).unwrap();
        let flags = json!({ "submit": "boolean", "filename": "string" });
        let commands = json!({ "commands": { "fill": { "flags": flags } } });
        fs::write(help.join("help.json"), commands.to_string()).unwrap();
        let browser = Browser {
            folder: folder.path().into(),
            state: State {
                session: "1".into(),
                socket: None,
                playwright: folder.path().into(),
                kept: None,
                waits_for_user: false,
            },
        };
        let read = |line: &[&str]| {
            let words: Vec<String> = line.iter().map(|word| (*word).into()).collect();
            browser.arguments(&words)
        };
        for (line, expected) in [
            (
                &["fill", "e5", "a b", "--submit"][..],
                json!({ "_": ["fill", "e5", "a b"], "submit": true }),
            ),
            (
                &["fill", "--filename", "a.txt", "e5", "-3"],
                json!({ "_": ["fill", "e5", "-3"], "filename": "a.txt" }),
            ),
            (
                &["fill", "--filename=a=b", "e5", "--- hello"],
                json!({ "_": ["fill", "e5", "--- hello"], "filename": "a=b" }),
            ),
            (
                &["fill", "e5", "--", "--submit"],
                json!({ "_": ["fill", "e5", "--submit"] }),
            ),
        ] {
            assert_eq!(read(line), Ok(expected), "{line:?}");
        }
        assert!(read(&["fill", "--filename"]).is_err());
        assert!(read(&["nonsense"]).unwrap_err().contains("`nonsense`"));
    }
}
