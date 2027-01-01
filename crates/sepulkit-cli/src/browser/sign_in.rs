//! The user signs in themselves, in a plain window that no agent is connected to. The browser of the agent then goes
//! on with the same profile.
//!
//! In the first tab, there's a page of ours. It says what the user agrees to, leads to the site, and has a button for
//! the end. That one matters, because many sites only have cookies without an end date:
//!
//! - Chrome deletes those when somebody closes its last window. So we end it instead, and hard. The next start takes
//!   that for a crash, and gives them back.
//! - Before that, Chrome has to write them to the disk. The page makes it do that at once, but on a busy computer, that
//!   can take a while. So we [look](Profile) whether it's there.

use std::{
    env,
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, OnceLock},
    thread,
    time::{Duration, SystemTime},
};

use sepulkit_text::safe;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::mpsc::{UnboundedSender, unbounded_channel},
    time::{sleep, timeout},
};
use url::Url;

use super::open::{LONGEST_END, remove};
use crate::{
    link::{Result, program},
    web::one_line,
};

/// More arguments for the window, with which nobody sees it and a program can press its buttons. Only the `sepulkit` of
/// our tests has some. If this were a variable, an agent could be connected after all.
pub static FOR_TESTS: OnceLock<Vec<String>> = OnceLock::new();

/// So long after the last change, what a site has stored besides its cookies is on the disk, too.
const WRITING: Duration = Duration::from_secs(5);

/// By then, it's something else than a busy computer. The user may have to sign in again.
const LONGEST_WRITING: Duration = Duration::from_secs(60);

/// How long to wait before looking again.
const PAUSE: Duration = Duration::from_millis(200);

/// Whoever loads our page again isn't gone.
const LOADING: Duration = Duration::from_secs(3);

/// Browsers take all such names for this computer. Cookies don't belong to a port, and there's only room for 180 of a
/// host. So at `127.0.0.1`, those of our page would push out those of the user's own app.
const HOST: &str = "sepulkit.localhost";

const PAGE: &str = include_str!("sign_in.html");

/// What the user should sign in for.
pub struct Wish<'a> {
    pub address: &'a Url,
    /// Whether an agent wants that now. Otherwise, the user does it for later.
    pub is_for_agent: bool,
    /// What the agent is at work on.
    pub task: Option<String>,
    /// The name, if it's kept.
    pub keep: Option<&'a str>,
}

/// What happens on our page.
enum News {
    IsThere,
    /// Nobody can read it any more.
    IsGone,
    GoesToSite,
    /// Everything that the site has stored is from before this. What Chrome writes from now on has it, and its cookies
    /// looked like this until now.
    HasSignedIn(Cookies),
    IsDone,
}

/// The folder in which Chrome keeps everything about the user.
#[derive(Clone)]
struct Profile(PathBuf);

/// What the files with the cookies look like from outside. Nobody else can read them while Chrome runs.
#[derive(Clone, Debug, Default, PartialEq)]
struct Cookies(Vec<Option<(SystemTime, u64)>>);

impl Profile {
    /// It has been in both places.
    const COOKIES: [&str; 2] = ["Network/Cookies", "Cookies"];

    fn cookies(&self) -> Cookies {
        let look = |name: String| {
            let file = fs::metadata(self.0.join(name)).ok()?;
            Some((file.modified().ok()?, file.len()))
        };
        let names = Self::COOKIES.iter().flat_map(|name| {
            // The second one is where they'd come first if Chrome used that.
            [(*name).to_owned(), format!("{name}-wal")]
        });
        Cookies(names.map(look).collect())
    }

    /// If it ended now, the next start would undo that.
    fn is_writing_cookies(&self) -> bool {
        let mut journals = Self::COOKIES.iter().map(|name| format!("{name}-journal"));
        journals.any(|name| fs::metadata(self.0.join(name)).is_ok_and(|file| file.len() > 0))
    }

    /// Whether Chrome has noted that it's running, which takes it about ten seconds. Otherwise, the next start wouldn't
    /// take its end for a crash.
    fn says_that_it_runs(&self) -> bool {
        let settings = fs::read(self.0.join("Preferences")).unwrap_or_default();
        let settings: Value = serde_json::from_slice(&settings).unwrap_or_default();
        settings["profile"]["exit_type"] == "Crashed"
    }

    /// Waits until everything is there that the next start needs.
    async fn until_written(&self, before: Cookies) {
        let mut last = before.clone();
        sleep(WRITING).await;
        loop {
            let now = self.cookies();
            let is_still = now == last && !self.is_writing_cookies();
            if now != before && is_still && self.says_that_it_runs() {
                return;
            }
            last = now;
            sleep(PAUSE).await;
        }
    }
}

/// Opens the window and waits for its end, however long that takes. Returns whether the user has said that they're
/// done. If they've only closed the window, nobody knows that. Fails if they haven't even gone to the site.
pub async fn wait_for_user(
    room: &Path,
    profile: &Path,
    browser: &Path,
    wish: &Wish<'_>,
) -> Result<bool> {
    let problem = |error: io::Error| format!("Can't open a window for the user: {error}.");
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(problem)?;
    let port = listener.local_addr().map_err(problem)?.port();
    let own = Profile(profile.join("Default"));
    fs::create_dir_all(&own.0).map_err(problem)?;
    fs::write(own.0.join("Preferences"), saves_nothing().to_string()).map_err(problem)?;
    let (sender, mut news) = unbounded_channel();
    let site = wish.address.clone();
    let serving = tokio::spawn(serve(listener, page(wish), site, own.clone(), sender));

    let mut window = Command::new(browser);
    window
        .arg(format!("--user-data-dir={}", profile.display()))
        .args(["--no-first-run", "--no-default-browser-check"])
        .arg("--disable-search-engine-choice-screen")
        // Next to the address, Chrome asks for a sign-in of its own. Whoever took that for the right one would bring
        // all of their passwords here.
        .args(["--allow-browser-signin=false", "--disable-sync"])
        // Playwright doesn't use the keys of the system either, and both have to read the same cookies.
        .args(match env::consts::OS {
            "macos" => Some("--use-mock-keychain"),
            "linux" => Some("--password-store=basic"),
            _ => None,
        })
        .args(FOR_TESTS.get().into_iter().flatten())
        .arg(format!("http://{HOST}:{port}/"))
        .current_dir(room)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // See `FIRST` in `open`.
    let temp = match cfg!(target_os = "linux") {
        true => PathBuf::from("tmp"),
        false => room.join("tmp"),
    };
    fs::create_dir_all(room.join("tmp")).map_err(problem)?;
    for name in ["TEMP", "TMP", "TMPDIR"] {
        window.env(name, &temp);
    }
    let mut window = window.spawn().map_err(problem)?;

    let (mut is_seen, mut has_gone_there) = (false, false);
    let mut before = Cookies::default();
    let is_done = loop {
        tokio::select! {
            // What the user has done last counts, also if that was closing the window.
            biased;
            Some(it) = news.recv() => match it {
                News::IsThere => is_seen = true,
                News::GoesToSite => has_gone_there = true,
                News::HasSignedIn(cookies) => before = cookies,
                News::IsDone => break true,
                // There, Chrome goes on without a window, and nobody else notices that.
                News::IsGone if cfg!(target_os = "macos") => {
                    sleep(LOADING).await;
                    if news.is_empty() {
                        break false;
                    }
                }
                News::IsGone => {}
            },
            _ = window.wait() => break false,
        }
    };
    if is_done {
        tokio::select! {
            _ = timeout(LONGEST_WRITING, own.until_written(before)) => {}
            _ = window.wait() => {}
        }
    }
    let _ = window.kill().await;
    serving.abort();
    if is_done || has_gone_there {
        return Ok(is_done);
    }
    Err(match is_seen {
        true => "The user has closed the window without signing in. Ask them how to go on.".into(),
        false => format!(
            "The window has ended before anybody could see it. Does {} start on this computer?",
            browser.display()
        ),
    })
}

/// Waits until nobody uses the profile any more, and returns where it is then. Blocks.
///
/// Chrome consists of many programs, and one of them keeps the cookies. They end without the first one, but that takes a
/// moment. Until then, they get in the way of the next browser, and of whoever wants to move the profile.
pub fn take_over(room: &Path, profile: PathBuf) -> PathBuf {
    #[cfg(unix)]
    sepulkit_contain::end_users_of(room);
    #[cfg(windows)]
    {
        // A folder can only get another name once nobody has anything open in it.
        let free = room.join("signed-in");
        // If a virus scanner holds on to it, for example, it may work all the same.
        if rename(&profile, &free).is_ok() {
            return free;
        }
    }
    profile
}

/// What's in there may still be closing. Blocks.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let start = std::time::Instant::now();
    while let Err(error) = fs::rename(from, to) {
        if start.elapsed() > LONGEST_END {
            return Err(error);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Settings of Chrome. It would offer to save passwords, addresses and cards, and then they would be in the profile that
/// the agent gets.
fn saves_nothing() -> Value {
    json!({
        "credentials_enable_service": false,
        "credentials_enable_autosignin": false,
        "profile": { "password_manager_enabled": false, "password_manager_leak_detection": false },
        "autofill": { "profile_enabled": false, "credit_card_enabled": false },
    })
}

/// The site, as people know it.
pub fn site(address: &Url) -> String {
    let host = address.host_str().unwrap_or_default();
    let host = host.trim_start_matches("www.");
    match address.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.into(),
    }
}

fn page(wish: &Wish) -> String {
    let in_html = |text: &str| {
        let text = text.replace('&', "&amp;").replace('<', "&lt;");
        text.replace('"', "&quot;")
    };
    let (title, who, check) = match wish.is_for_agent {
        // No password manager warns them here.
        true => (
            "An agent wants to use {site} as you",
            "the agent",
            "The agent has chosen the address, so look at it before you type your password.",
        ),
        false => ("Let your agents use {site} as you", "they", ""),
    };
    let task = wish.task.as_deref().map(|task| {
        let task = one_line(task);
        format!(
            "<p>It's at work on “{}”.",
            in_html(&safe::short(&task, 100))
        )
    });
    let end = match wish.keep {
        Some(name) => format!(
            "All agents on this computer can use it from now on, until you say \
             <code>{} browser forget {name}</code>.",
            program()
        ),
        None => "That ends when the agent's browser closes.".into(),
    };
    PAGE.replace("{title}", title)
        .replace("{who}", who)
        .replace("{check}", check)
        .replace("{site}", &in_html(&site(wish.address)))
        .replace("{end}", &end)
        // It's the last one, because it can have any words.
        .replace("{task}", &task.unwrap_or_default())
}

async fn serve(
    listener: TcpListener,
    page: String,
    site: Url,
    profile: Profile,
    news: UnboundedSender<News>,
) {
    let (page, site): (Arc<str>, Arc<str>) = (page.into(), site.as_str().into());
    while let Ok((client, _)) = listener.accept().await {
        let (page, site, news) = (page.clone(), site.clone(), news.clone());
        let profile = profile.clone();
        tokio::spawn(async move { answer(client, &page, &site, &profile, &news).await });
    }
}

async fn answer(
    client: TcpStream,
    page: &str,
    site: &str,
    profile: &Profile,
    news: &UnboundedSender<News>,
) -> io::Result<()> {
    let mut client = BufReader::new(client);
    let mut request = String::new();
    client.read_line(&mut request).await?;
    let mut line = String::new();
    while client.read_line(&mut line).await? > "\r\n".len() {
        line.clear();
    }
    let path = request.split(' ').nth(1).unwrap_or_default();
    let to_site = format!("location: {site}");
    let (status, field, content) = match path {
        "/" => ("200 OK", "content-type: text/html", page),
        "/here" => ("200 OK", "content-type: text/plain", ""),
        "/go" => ("303 See Other", &*to_site, ""),
        "/signed-in" | "/done" => ("204 No Content", "cache-control: no-store", ""),
        _ => ("404 Not Found", "cache-control: no-store", ""),
    };
    if path == "/signed-in" {
        // The page waits for the answer before it makes its changes.
        let _ = news.send(News::HasSignedIn(profile.cookies()));
    }
    let head = format!(
        "HTTP/1.1 {status}\r\n{field}\r\nreferrer-policy: no-referrer\r\nconnection: close\r\n\r\n"
    );
    client
        .write_all(format!("{head}{content}").as_bytes())
        .await?;
    match path {
        "/" => drop(news.send(News::IsThere)),
        "/go" => drop(news.send(News::GoesToSite)),
        "/done" => drop(news.send(News::IsDone)),
        "/here" => {
            let _ = news.send(News::IsThere);
            let _ = client.read(&mut [0]).await;
            let _ = news.send(News::IsGone);
        }
        _ => {}
    }
    client.shutdown().await
}

/// Where sign-ins are that the user wants to keep.
const FOLDER: &str = "sign-ins";

/// Says what a sign-in is for. Without this file, it doesn't count.
const SITE: &str = "site";

/// A sign-in that stays, with a name. Only one browser at a time can use it.
pub struct Kept {
    folder: PathBuf,
    lock: Option<File>,
}

impl Kept {
    /// As it's written everywhere.
    pub fn name(name: &str) -> Result<String> {
        let is_fine = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
        let has_length = (1..=40).contains(&name.len());
        if !has_length || name.starts_with('-') || !name.chars().all(is_fine) {
            return Err(format!(
                "\"{name}\" can't be the name of a sign-in. Take letters and digits, such as `github`."
            ));
        }
        Ok(name.to_ascii_lowercase())
    }

    /// Takes the one with this name. If there's none, it `can_be_new`, and that's gone again unless somebody
    /// [fills](Self::fill) it.
    pub fn take(sepulkit: &Path, name: &str, can_be_new: bool) -> Result<Self> {
        let folder = sepulkit.join(FOLDER).join(name);
        if !can_be_new && !folder.join(SITE).exists() {
            let all = Self::describe_all(sepulkit);
            let all = all.unwrap_or_else(|| "None is kept.".into());
            return Err(format!("There's no sign-in with the name `{name}`. {all}"));
        }
        let problem = |error: io::Error| format!("Can't use {}: {error}.", folder.display());
        fs::create_dir_all(&folder).map_err(problem)?;
        let lock = File::create(folder.join("lock")).map_err(problem)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "Another browser uses the sign-in `{name}` right now, and only one at a time can."
                ));
            }
            Err(TryLockError::Error(error)) => return Err(problem(error)),
        }
        Ok(Self {
            folder,
            lock: Some(lock),
        })
    }

    pub fn profile(&self) -> PathBuf {
        self.folder.join("profile")
    }

    /// Keeps the profile in which the user has signed in, instead of the last one. Blocks.
    pub fn fill(&self, profile: &Path, address: &Url) -> io::Result<()> {
        let own = self.profile();
        remove(&own, LONGEST_END);
        rename(profile, &own)?;
        fs::write(self.folder.join(SITE), site(address))
    }

    pub fn delete(self) -> io::Result<()> {
        fs::remove_file(self.folder.join(SITE))
    }

    /// All of them, in one sentence. `None` if there are none.
    pub fn describe_all(sepulkit: &Path) -> Option<String> {
        let folders = fs::read_dir(sepulkit.join(FOLDER)).ok()?.flatten();
        let all = folders.filter_map(|folder| {
            let site = fs::read_to_string(folder.path().join(SITE)).ok()?;
            Some(format!("{} ({site})", folder.file_name().to_string_lossy()))
        });
        let mut all: Vec<_> = all.collect();
        all.sort();
        (!all.is_empty()).then(|| format!("These are kept: {}.", all.join(", ")))
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        // On Windows, nobody can delete what's open.
        self.lock = None;
        if !self.folder.join(SITE).exists() {
            remove(&self.folder, LONGEST_END);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_sign_in_has_one_user_at_a_time() {
        for name in ["", "../a", "a b", "-a", "ä"] {
            assert!(Kept::name(name).is_err(), "{name}");
        }
        assert_eq!(Kept::name("Git-Hub_2").as_deref(), Ok("git-hub_2"));

        let all = tempfile::tempdir().unwrap();
        let take = |name: &str, can_be_new| Kept::take(all.path(), name, can_be_new);
        let problem = |taken: Result<Kept>| taken.err().unwrap_or_default();
        let sign_in = |mark: &str| {
            let profile = all.path().join("new");
            fs::create_dir(&profile).unwrap();
            fs::write(profile.join(mark), "").unwrap();
            profile
        };
        assert!(problem(take("github", false)).ends_with("None is kept."));
        // The user has closed the window.
        drop(take("github", true).unwrap());
        assert!(!all.path().join("sign-ins/github").exists());

        let github = take("github", true).unwrap();
        let address = Url::parse("https://www.github.com/login").unwrap();
        github.fill(&sign_in("first"), &address).unwrap();
        assert!(problem(take("github", false)).contains("right now"));
        drop(github);
        let kept = "These are kept: github (github.com).";
        assert_eq!(Kept::describe_all(all.path()).as_deref(), Some(kept));
        assert!(problem(take("other", false)).ends_with(kept));

        // Somebody signs in once more, but then they don't want to, and later they do.
        drop(take("github", true).unwrap());
        let github = take("github", true).unwrap();
        assert!(github.profile().join("first").exists());
        github.fill(&sign_in("second"), &address).unwrap();
        assert!(github.profile().join("second").exists());
        assert!(!github.profile().join("first").exists());
        github.delete().unwrap();
        assert!(!all.path().join("sign-ins/github").exists());
        assert_eq!(Kept::describe_all(all.path()), None);
    }

    #[test]
    fn the_page_says_what_the_user_agrees_to() {
        let address = Url::parse("http://localhost:3000/a?b").unwrap();
        let once = Wish {
            address: &address,
            is_for_agent: true,
            task: Some("<script>{end}".into()),
            keep: None,
        };
        let once = page(&once);
        for text in [
            "<h1>An agent wants to use localhost:3000 as you</h1>\n<p>It's at work on “&lt;script>{end}”.",
            "This opens a new tab. The agent has chosen the address, so look at it before",
            "Afterwards, the agent can do everything there",
            "<li>That ends when the agent's browser closes.",
        ] {
            assert!(once.contains(text), "{text}: {once}");
        }
        let kept = Wish {
            address: &address,
            is_for_agent: false,
            task: None,
            keep: Some("app"),
        };
        let kept = page(&kept);
        assert!(!kept.contains("has chosen"), "{kept}");
        for text in [
            "<h1>Let your agents use localhost:3000 as you</h1>\n\n<ol>",
            "Afterwards, they can do everything there",
            "until you say <code>sepulkit browser forget app</code>.",
        ] {
            assert!(kept.contains(text), "{text}: {kept}");
        }
    }
}
