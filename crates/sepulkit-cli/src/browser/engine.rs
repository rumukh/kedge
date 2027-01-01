//! What has to be there for a browser: Playwright, which controls it, Node, which runs Playwright, and the
//! browser itself. Only the first one is downloaded.

use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use tokio::{process::Command, time::sleep};

use crate::{
    download::{self, Archive},
    link::Result,
    screen::note,
};

/// The core of Playwright that its own command line has. Browsers change all the time, so each release of
/// Sepulkit should take the newest one.
///
/// `npm view @playwright/cli dependencies` says which one that is. Get the archive from the address below,
/// compare it with `npm view playwright-core@VERSION dist.integrity`, and then run the tests in
/// `sepulkit-tests/tests/all/browser.rs`.
const VERSION: &str = "1.67.0-alpha-2026-12-17";
const SIZE: u64 = 3_280_974;
const SHA256: &str = "4cd0cba24275f0d7fbda71e441642005e8f7f0fc937f09ed7bf3d53c5ed899f1";

/// Another address for the archive. Tests have their own.
const OTHER_PLACE: &str = "SEPULKIT_PLAYWRIGHT";

/// The path of another browser than the one that's found.
const OTHER_BROWSER: &str = "SEPULKIT_BROWSER";

/// Keeps a browser open, and does what others ask for.
pub const PROGRAM: &str = "lib/entry/cliDaemon.js";

/// The oldest Node that Playwright runs with.
const OLDEST_NODE: u32 = 20;

/// Starts the names of folders that aren't finished yet.
const SCRAP: &str = "scrap-";

/// How long a virus scanner may look at new files.
const PATIENCE: Duration = Duration::from_secs(20);

/// Returns the folder of Playwright. Downloads it first if it isn't there yet.
pub async fn playwright(sepulkit: &Path) -> Result<PathBuf> {
    let folder = sepulkit.join("playwright");
    let own = folder.join(VERSION);
    if own.join(PROGRAM).exists() {
        return Ok(own);
    }
    note("Downloading Playwright, which controls the browser (4 MB). That's only necessary once.");
    // If it's there, something has taken files out of it.
    let _ = fs::remove_dir_all(&own);
    let problem = |error| format!("Can't install Playwright in {}: {error}.", folder.display());
    fs::create_dir_all(&folder).map_err(problem)?;
    let scrap = tempfile::Builder::new().prefix(SCRAP).tempdir_in(&folder);
    let scrap = scrap.map_err(problem)?;
    let archive = Archive {
        name: format!("playwright-core-{VERSION}.tgz"),
        size: SIZE,
        sha256: SHA256.into(),
    };
    let url = env::var(OTHER_PLACE).unwrap_or_else(|_| {
        let name = &archive.name;
        format!("https://registry.npmjs.org/playwright-core/-/{name}")
    });
    let client = download::client()?;
    let unpacked = download::get(&client, "Playwright", &url, &archive, scrap.path()).await;
    let unpacked = unpacked.map_err(|problem| {
        format!("{problem} The browser needs it, so try it again when the network works.")
    })?;
    let start = Instant::now();
    while let Err(error) = fs::rename(&unpacked, &own) {
        if own.join(PROGRAM).exists() {
            // Somebody else was faster.
            break;
        }
        if start.elapsed() > PATIENCE {
            return Err(problem(error));
        }
        sleep(Duration::from_millis(100)).await;
    }
    remove_old(&folder);
    Ok(own)
}

/// Removes old versions, except for the newest one of them. If the last version of Sepulkit comes back, it
/// needs that.
fn remove_old(folder: &Path) {
    const HOUR: Duration = Duration::from_secs(60 * 60);
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut old = Vec::new();
    for entry in entries.filter(|entry| entry.file_name() != VERSION) {
        let changed = entry.metadata().and_then(|about| about.modified());
        let changed = changed.unwrap_or(SystemTime::UNIX_EPOCH);
        if !entry.file_name().to_string_lossy().starts_with(SCRAP) {
            old.push((changed, entry.path()));
        } else if changed.elapsed().is_ok_and(|age| age > HOUR) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    old.sort();
    old.pop();
    for (_, version) in old {
        let _ = fs::remove_dir_all(version);
    }
}

pub fn no_node() -> String {
    let more = match cfg!(windows) {
        true => " `winget install OpenJS.NodeJS.LTS` gets it, or https://nodejs.org.",
        false => " It's at https://nodejs.org.",
    };
    format!(
        "The browser needs Node.js {OLDEST_NODE} or later, and there's no `node` in the PATH of this \
         command.{more}"
    )
}

/// Says if it's the fault of Node that Playwright doesn't start.
pub async fn is_node_too_old() -> Option<String> {
    let output = Command::new("node").arg("--version").output().await.ok()?;
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let number = version.trim_start_matches('v').split('.').next()?;
    let is_old = number.parse::<u32>().is_ok_and(|it| it < OLDEST_NODE);
    is_old.then(|| {
        format!("The browser needs Node.js {OLDEST_NODE} or later, and `node` is {version} here.")
    })
}

/// Chrome comes first. On a computer of a company, Edge may sign in by itself, and then it wouldn't start
/// empty.
pub fn find_browser() -> Result<PathBuf> {
    if let Some(other) = env::var_os(OTHER_BROWSER).filter(|other| !other.is_empty()) {
        return Ok(other.into());
    }
    let mut places = places().into_iter();
    let found = places.find(|path| path.is_file() && !is_from_snap(path));
    found.ok_or_else(|| {
        let how = match cfg!(any(windows, target_os = "macos")) {
            true => "Chrome is at https://www.google.com/chrome.",
            // Also without a screen.
            false => "`npx -y playwright install --with-deps chromium` gets one.",
        };
        format!(
            "There's no Chrome, Edge or Chromium in the usual places. {how} If it's somewhere else, \
             set {OTHER_BROWSER} to its path."
        )
    })
}

fn places() -> Vec<PathBuf> {
    let folder = |name: &str| env::var_os(name).map(PathBuf::from);
    let home = env::home_dir();
    if cfg!(windows) {
        let folders = ["LOCALAPPDATA", "PROGRAMFILES", "PROGRAMFILES(X86)"].map(folder);
        let programs = [
            r"Google\Chrome\Application\chrome.exe",
            r"Microsoft\Edge\Application\msedge.exe",
        ];
        let places = programs.iter().flat_map(|program| {
            let folders = folders.iter().flatten();
            folders.map(move |folder| folder.join(program))
        });
        places.collect()
    } else if cfg!(target_os = "macos") {
        let folders = [
            Some(PathBuf::from("/Applications")),
            home.map(|home| home.join("Applications")),
        ];
        let names = ["Google Chrome", "Microsoft Edge", "Chromium"];
        let places = names.iter().flat_map(|name| {
            let folders = folders.iter().flatten();
            folders.map(move |folder| folder.join(format!("{name}.app/Contents/MacOS/{name}")))
        });
        places.collect()
    } else {
        let programs = [
            "/opt/google/chrome/chrome",
            "/opt/microsoft/msedge/msedge",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
        ];
        let own = home.map(|home| of_playwright(&home.join(".cache/ms-playwright")));
        let programs = programs.map(PathBuf::from).into_iter();
        programs.chain(own.unwrap_or_default()).collect()
    }
}

/// What `npx playwright install` has got, the newest first. Each is in a folder of its own, such as
/// `chromium-1200/chrome-linux64`.
fn of_playwright(folder: &Path) -> Vec<PathBuf> {
    const PROGRAMS: [&str; 3] = ["chrome", "chrome-headless-shell", "headless_shell"];
    let inside = |folder: &Path| {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        entries.map(|entry| entry.path()).collect::<Vec<_>>()
    };
    let number = |path: &PathBuf| {
        let name = path.file_name()?.to_str()?;
        let (kind, number) = name.rsplit_once('-')?;
        let number: u32 = number.parse().ok()?;
        kind.starts_with("chromium").then_some(number)
    };
    let mut versions = inside(folder);
    versions.retain(|version| number(version).is_some());
    versions.sort_by_key(|version| std::cmp::Reverse(number(version)));
    let folders = versions.iter().flat_map(|version| inside(version));
    folders
        .flat_map(|folder| PROGRAMS.map(|name| folder.join(name)))
        .collect()
}

/// Such a browser can't use Sepulkit's folder. On Ubuntu, a script with the usual name leads to it.
fn is_from_snap(program: &Path) -> bool {
    let real = fs::canonicalize(program).unwrap_or_else(|_| program.into());
    let is_script = fs::metadata(&real).is_ok_and(|about| about.len() < 10_000);
    let leads_there = || fs::read_to_string(&real).is_ok_and(|script| script.contains("/snap/"));
    real.starts_with("/snap") || real.ends_with("bin/snap") || is_script && leads_there()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_browser_of_playwright_is_found() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        assert!(of_playwright(folder).is_empty());
        for path in [
            "chromium-999/chrome-linux",
            "chromium_headless_shell-1201/chrome-headless-shell-linux64",
            "firefox-1500/firefox",
            "ffmpeg-1011",
        ] {
            fs::create_dir_all(folder.join(path)).unwrap();
        }
        let shell = "chromium_headless_shell-1201/chrome-headless-shell-linux64";
        let shell = folder.join(shell).join("chrome-headless-shell");
        let old = folder.join("chromium-999/chrome-linux/chrome");
        for program in [&shell, &old] {
            fs::write(program, "").unwrap();
        }
        let mut found = of_playwright(folder);
        found.retain(|path| path.exists());
        assert_eq!(found, [shell, old]);
    }

    #[test]
    fn the_last_version_stays_and_what_is_older_goes() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        for name in ["1.60.0", "1.65.0", VERSION, "scrap-new"] {
            fs::create_dir(folder.join(name)).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        remove_old(folder);
        let names = fs::read_dir(folder).unwrap().map(|it| it.unwrap());
        let mut names: Vec<_> = names
            .map(|it| it.file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["1.65.0", VERSION, "scrap-new"]);
    }
}
