//! Opening files, folders and pages outside of Kedge.

use std::{
    net::IpAddr,
    path::{Path, PathBuf},
};

use gpui_kit::{App, AppContext as _};
use kedge_transcript::link::Target;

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
    let uri = kedge_link::files::uri(path);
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
