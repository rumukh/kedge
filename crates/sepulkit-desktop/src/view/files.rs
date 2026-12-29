//! Files, folders and pages in other programs. In [tests](IsTest), nothing in here does anything.

use std::{
    cell::Cell,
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
/// A file is never run. The user sees it in the editor or in its folder. `missing` gets the path of
/// one that isn't there.
pub fn open(
    target: Target,
    folder: Option<&Path>,
    missing: impl FnOnce(&Path, &mut App) + 'static,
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
            let find = cx.background_spawn(async move {
                let is_for_editor = path.is_file() && has_editor();
                (path.exists(), is_for_editor, path)
            });
            cx.spawn(async move |cx| {
                let (exists, is_for_editor, path) = find.await;
                cx.update(|cx| match (exists, is_for_editor) {
                    (false, _) => missing(&path, cx),
                    (true, true) => open_address(&editor_link(&path, line), cx),
                    (true, false) => show_in_folder(&path, cx),
                })
            })
            .detach();
        }
    }
}

/// Why something that another device shows can't be opened here. Its files are only there, and an
/// address such as `localhost` would lead to this computer.
pub fn refusal(target: &Target, place: &str) -> Option<String> {
    match target {
        Target::Address(address) if target.is_only_there() => Some(format!(
            "{address} only works on {place} itself, so it can't be opened here."
        )),
        Target::Address(_) => None,
        Target::File { path, .. } => Some(format!(
            "{path} is on {place}, so it can't be opened here. The agent can show you what's in it."
        )),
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
    use sepulkit_transcript::link::target;

    use super::*;

    #[test]
    fn what_is_on_another_device_isnt_opened_here() {
        let refusal = |link| refusal(&target(link).unwrap(), "server");
        let file = refusal("/etc/hosts").unwrap();
        assert!(file.starts_with("/etc/hosts is on server"), "{file}");
        let address = refusal("http://localhost:3000/a").unwrap();
        assert!(address.contains("only works on server"), "{address}");
        assert_eq!(refusal("https://example.com/a"), None);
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
