//! Files, folders and pages in other programs. In [tests](IsTest), nothing in here does anything.

use std::{
    cell::Cell,
    net::IpAddr,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui_kit::{App, AppContext as _, Global, PathPromptOptions, Task};
use sepulkit_transcript::link::Target;

use super::IsTest;

/// In the browser, or in another program for this kind of address.
pub fn open_address(address: &str, cx: &App) {
    if !cx.global::<IsTest>().0 {
        cx.open_url(address);
    }
}

/// In the Explorer, or what's in its place elsewhere.
pub fn show_in_folder(path: &Path, cx: &App) {
    if !cx.global::<IsTest>().0 {
        cx.reveal_path(path);
    }
}

/// How many dialogs of the system are open. They'd be gone with the window of the app.
#[derive(Default)]
struct Choosing(Rc<Cell<usize>>);

impl Global for Choosing {}

/// One of them.
struct Choice(Rc<Cell<usize>>);

impl Drop for Choice {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

pub fn is_choosing(cx: &App) -> bool {
    let choosing = cx.try_global::<Choosing>();
    choosing.is_some_and(|choosing| choosing.0.get() > 0)
}

impl Choice {
    fn begin(cx: &mut App) -> Self {
        let count = cx.default_global::<Choosing>().0.clone();
        count.set(count.get() + 1);
        Self(count)
    }
}

/// Asks with the dialog of the system where to save a file that has this name for now. Without an
/// answer, it's nowhere.
pub fn choose_new(name: &str, cx: &mut App) -> Task<Option<PathBuf>> {
    if cx.global::<IsTest>().0 {
        return Task::ready(None);
    }
    let choice = Choice::begin(cx);
    // Without a folder, the system takes the one from the last time.
    let path = cx.prompt_for_new_path(Path::new(""), Some(name));
    cx.spawn(async move |_| {
        let path = path.await.ok().and_then(Result::ok);
        drop(choice);
        path.flatten()
    })
}

/// In the program that the user has for this kind of file. Only for files that Sepulkit has made itself,
/// because some kinds are programs.
pub fn open_file(path: &Path, cx: &App) {
    if !cx.global::<IsTest>().0 {
        cx.open_with_system(path);
    }
}

/// Asks with the dialog of the system. Without an answer, it's none.
pub fn choose(options: PathPromptOptions, cx: &mut App) -> Task<Vec<PathBuf>> {
    if cx.global::<IsTest>().0 {
        return Task::ready(Vec::new());
    }
    let choice = Choice::begin(cx);
    let paths = cx.prompt_for_paths(options);
    cx.spawn(async move |_| {
        let paths = paths.await.ok().and_then(Result::ok);
        drop(choice);
        paths.flatten().unwrap_or_default()
    })
}

/// Follows a link that the user has clicked. `folder` is where the agent works, on this computer.
///
/// A file is never run. The user sees it in the editor or in its folder. If that's not possible,
/// `explain` gets a sentence that says why.
pub fn open(
    target: Target,
    folder: Option<&Path>,
    explain: impl FnOnce(String, &mut App) + 'static,
    cx: &mut App,
) {
    match target {
        Target::Address(address) => open_address(&address, cx),
        Target::File { path, line } => {
            let path = PathBuf::from(path);
            let path = match folder {
                Some(folder) if path.is_relative() => folder.join(path),
                _ => path,
            };
            let folder = folder.map(Path::to_owned);
            let find = cx.background_spawn(async move {
                let is_file = look_at(&path, folder.as_deref())?;
                Ok::<_, String>((is_file && has_editor(), path))
            });
            cx.spawn(async move |cx| {
                let found = find.await;
                cx.update(|cx| match found {
                    Err(problem) => explain(problem, cx),
                    Ok((true, path)) => open_address(&editor_link(&path, line), cx),
                    Ok((false, path)) => show_in_folder(&path, cx),
                })
            })
            .detach();
        }
    }
}

/// Whether it's a file and not a folder. The error says why nobody can see it. Blocks.
fn look_at(path: &Path, folder: Option<&Path>) -> Result<bool, String> {
    let shown = path.display();
    // The folder of the agent may have a link in it that leads there.
    let away = match folder {
        Some(folder) => sepulkit_paths::away_from(folder, path),
        None => sepulkit_paths::other_computer(path, &[]),
    };
    if away.is_some() {
        return Err(format!(
            "{shown} is on another computer, and that would learn who you are. So a link doesn't open \
             it."
        ));
    }
    match path.exists() {
        true => Ok(path.is_file()),
        false => Err(format!("{shown} isn't there.")),
    }
}

/// Why something that another device shows can't be opened here. Its files are only there, and an
/// address such as `localhost` would lead to this computer.
pub fn refusal(target: &Target, place: &str) -> Option<String> {
    match target {
        Target::Address(address) if is_only_there(address) => Some(format!(
            "{address} only works on {place} itself, so it can't be opened here."
        )),
        Target::Address(_) => None,
        Target::File { path, .. } => Some(format!(
            "{path} is on {place}, so it can't be opened here. The agent can show you what's in it."
        )),
    }
}

/// Whether an address means the computer that somebody uses it on.
fn is_only_there(address: &str) -> bool {
    let Some((_, rest)) = address.split_once("://") else {
        return false;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest[..end].rsplit('@').next().unwrap_or_default();
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next(),
        None => host.split(':').next(),
    };
    let host = host.unwrap_or_default().trim_end_matches('.');
    let host = host.to_ascii_lowercase();
    match host.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => host == "localhost" || host.ends_with(".localhost"),
    }
}

/// Whether links to Visual Studio Code work here.
fn has_editor() -> bool {
    super::system::is_registered("vscode")
}

fn editor_link(path: &Path, line: Option<u32>) -> String {
    let uri = sepulkit_link::files::uri(path);
    let path = uri.strip_prefix("file://").unwrap_or(&uri);
    let line = line.map(|line| format!(":{line}")).unwrap_or_default();
    format!("vscode://file{path}{line}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_on_another_device_isnt_opened_here() {
        for address in [
            "http://localhost:3000/a",
            "https://LOCALHOST",
            "http://127.0.0.1:8080?a",
            "http://me@app.localhost/",
            "http://[::1]:80/",
            "http://0.0.0.0:5173",
        ] {
            assert!(is_only_there(address), "{address}");
        }
        for address in [
            "https://example.com/?to=localhost",
            "https://localhost.example.com",
            "http://192.168.1.7:3000",
            "mailto:me@localhost",
        ] {
            assert!(!is_only_there(address), "{address}");
        }
        let file = Target::File {
            path: "/etc/hosts".into(),
            line: None,
        };
        let refusal = refusal(&file, "server").unwrap();
        assert!(refusal.starts_with("/etc/hosts is on server"), "{refusal}");
    }

    #[test]
    fn a_link_only_leads_to_what_is_here() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        std::fs::write(folder.join("a.rs"), "").unwrap();
        assert_eq!(look_at(&folder.join("a.rs"), Some(folder)), Ok(true));
        assert_eq!(look_at(folder, None), Ok(false));
        let problem = look_at(&folder.join("b.rs"), Some(folder)).unwrap_err();
        assert!(problem.ends_with("b.rs isn't there."), "{problem}");
        #[cfg(windows)]
        for folder in [None, Some(folder)] {
            let problem = look_at(Path::new(r"\\server\share\a.rs"), folder).unwrap_err();
            assert!(problem.contains("is on another computer"), "{problem}");
        }
    }

    // The paths are those of Windows.
    #[cfg(windows)]
    #[test]
    fn the_editor_gets_the_line_too() {
        let link = editor_link(Path::new(r"C:\my work\a.rs"), Some(7));
        assert_eq!(link, "vscode://file/C:/my%20work/a.rs:7");
        assert_eq!(
            editor_link(Path::new(r"C:\a.rs"), None),
            "vscode://file/C:/a.rs"
        );
    }
}
