//! Finds the instructions of the user and of the project.

use std::path::PathBuf;

use crate::{
    LeftOut, Project, Reason, UserFolders,
    files::{self, Files, Owner},
};

/// How many bytes all of them may have together. That's about 18,000 tokens, or 9% of the context.
/// The longest instructions of 40 well-known projects have half of it.
const ROOM: usize = 64_000;

/// In a folder of the project, the first of them counts more.
const NAMES: [&str; 2] = ["AGENTS.md", ".github/copilot-instructions.md"];

pub struct Instructions {
    pub path: PathBuf,
    pub text: String,
}

struct Search<'a> {
    files: &'a Files<'a>,
    room: usize,
    found: Vec<Instructions>,
    left_out: &'a mut Vec<LeftOut>,
}

/// From general to specific.
pub fn find(
    user: &UserFolders,
    project: &Project,
    files: &Files,
    left_out: &mut Vec<LeftOut>,
) -> Vec<Instructions> {
    let mut search = Search {
        files,
        room: ROOM,
        found: Vec::new(),
        left_out,
    };
    // The most important ones come first, in case there isn't room for all of them.
    let of_user = user.instructions();
    for path in &of_user {
        search.look_at(path.clone(), Owner::User);
    }
    let count = search.found.len();
    for folder in &project.folders {
        for name in NAMES {
            let path = files::inside(folder.path, name);
            if of_user.contains(&path) {
                // The session is in Sepulkit's own folder.
                continue;
            }
            if folder.is_trusted {
                search.look_at(path, Owner::Project);
            } else if files::is_there(folder.path, name) {
                search.leave_out(path, Reason::NotTrusted);
            }
        }
    }
    search.found[count..].reverse();
    search.found
}

impl Search<'_> {
    fn look_at(&mut self, path: PathBuf, owner: Owner) {
        let text = match self.files.read(&path, owner, self.room + 1) {
            Ok(None) => return,
            Ok(Some(content)) if content.len() > self.room => Err(format!(
                "There's no room for it. All instructions together can have up to {} KB.",
                ROOM / 1_000
            )),
            Ok(Some(content)) => text(content),
            Err(problem) => Err(problem),
        };
        let text = match text {
            Ok(text) => text,
            Err(problem) => return self.leave_out(path, Reason::Problem(problem)),
        };
        if text.is_empty() {
            return;
        }
        // Many projects have the same text twice, or a link, so that every agent finds it.
        if let Some(same) = self.found.iter().find(|other| other.text == text) {
            let same = same.path.clone();
            return self.leave_out(path, Reason::Replaced(same));
        }
        self.room -= text.len();
        self.found.push(Instructions { path, text });
    }

    fn leave_out(&mut self, path: PathBuf, reason: Reason) {
        self.left_out.push(LeftOut { path, reason });
    }
}

/// The line ends are the same on every computer.
fn text(content: Vec<u8>) -> Result<String, String> {
    let text = String::from_utf8(content).ok();
    let text = text.filter(|text| !text.contains('\0'));
    let text = text.ok_or("It isn't text in UTF-8.")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    Ok(text.replace("\r\n", "\n").trim().to_owned())
}
