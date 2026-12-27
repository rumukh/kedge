//! Opening files, folders and pages outside of Kedge.

use std::path::{Path, PathBuf};

use gpui_kit::{App, AppContext as _};
use kedge_transcript::link::Target;

/// Follows a link that the user has clicked. `folder` is where the agent works.
///
/// A file is never run. The user sees it in the editor or in its folder. `missing` gets the path of
/// one that isn't there.
pub fn open(
    target: Target,
    folder: Option<PathBuf>,
    missing: impl FnOnce(&Path, &mut App) + 'static,
    cx: &mut App,
) {
    match target {
        Target::Address(address) => cx.open_url(&address),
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
                    (true, true) => cx.open_url(&editor_link(&path, line)),
                    (true, false) => cx.reveal_path(&path),
                })
            })
            .detach();
        }
    }
}

/// Whether links to Visual Studio Code work here.
fn has_editor() -> bool {
    #[cfg(windows)]
    {
        super::system::is_registered("vscode")
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn editor_link(path: &Path, line: Option<u32>) -> String {
    let uri = kedge_link::files::uri(path);
    let path = uri.strip_prefix("file://").unwrap_or(&uri);
    let line = line.map(|line| format!(":{line}")).unwrap_or_default();
    format!("vscode://file{path}{line}")
}

#[cfg(test)]
mod tests {
    use super::*;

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
