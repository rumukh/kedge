//! Finds the instructions of the user and of the project.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use crate::{
    LeftOut, OnTheWay, Project, Reason, Situation, UserFolders,
    files::{self, CLAUDE, Files, Owner},
};

/// How many bytes all of them may have together. That's about 18,000 tokens, or 9% of the context.
/// The longest instructions of 40 well-known projects have half of it.
const ROOM: usize = 64_000;

/// In a folder of the project, the first of them counts more. The names on one line are for the same
/// thing, so the second one only counts if there's nothing with the first one. Many projects have
/// both, and then `CLAUDE.md` mostly just leads to the other one.
const NAMES: [&[&str]; 2] = [&["AGENTS.md", CLAUDE], &[".github/copilot-instructions.md"]];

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
        for names in NAMES {
            for name in names {
                let path = files::inside(folder.path, name);
                if of_user.contains(&path) {
                    // The session is in Sepulkit's own folder.
                    break;
                }
                if folder.is_trusted {
                    if search.look_at(path, Owner::Project) {
                        break;
                    }
                } else if files::is_there(folder.path, name) {
                    search.leave_out(path, Reason::NotTrusted);
                    break;
                }
            }
        }
    }
    search.found[count..].reverse();
    search.found
}

/// See [`on_the_way_to`](crate::on_the_way_to).
pub fn on_the_way(
    user: &UserFolders,
    situation: &Situation,
    places: &[PathBuf],
    known: &BTreeSet<String>,
) -> Vec<OnTheWay> {
    let is_trusted = situation.is_trusted;
    // The system prompt has looked everywhere from the session's folder upwards.
    let is_elsewhere = |folder: &&Path| !situation.folder.starts_with(folder) && is_trusted(folder);
    // Each folder comes before those in it.
    let folders: BTreeSet<&Path> = places
        .iter()
        .flat_map(|place| plain(place).ancestors().take_while(is_elsewhere))
        .collect();
    let is_known = |file: &Path| known.contains(&*file.to_string_lossy());
    let mut there = Vec::new();
    for folder in folders {
        for names in NAMES.iter().rev() {
            let mut names = names.iter();
            let name = names.find(|name| files::is_there(folder, name));
            let path = name.map(|name| files::inside(folder, name));
            there.extend(path.filter(|it| !is_known(it)).map(|path| (folder, path)));
        }
    }
    // Nearly always, it ends here.
    if there.is_empty() || !is_trusted(situation.folder) {
        return Vec::new();
    }

    let project = Project::new(situation);
    let files = Files::new(project.trusted(), is_trusted);
    let told = find(user, &project, &files, &mut Vec::new());
    let mut texts: Vec<_> = told.into_iter().map(|it| (it.text, true)).collect();
    let mut found = Vec::new();
    for (folder, path) in there {
        let checkout = folder.ancestors().find(|it| files::is_there(it, ".git"));
        let is_users = is_users(folder, checkout, situation, &project);
        let settled = OnTheWay {
            file: path.clone(),
            is_new: false,
            is_users,
        };
        if sepulkit_paths::is_ignored(folder) {
            found.push(settled);
            continue;
        }
        // The system prompt goes without those that something is wrong with, and so does this.
        let Ok(Some((file, content))) = files.find(&path, ROOM + 1) else {
            continue;
        };
        // A stranger could send the agent to a file that's none of their business.
        if !is_users && !file.starts_with(checkout.unwrap_or(folder)) {
            found.push(settled);
            continue;
        }
        // The user may say the same as a stranger. Then it counts, so the agent has to hear of theirs.
        let is_told = |text: &String| {
            let mut told = texts.iter();
            told.any(|(told, by_user)| told == text && (*by_user || !is_users))
        };
        let is_new = match text(content) {
            Ok(text) if text.is_empty() => continue,
            Ok(text) if is_told(&text) => false,
            Ok(text) => {
                texts.push((text, is_users));
                !is_known(&file)
            }
            // It's too long for the system prompt or isn't UTF-8, but the agent can read it.
            Err(_) => !is_known(&file),
        };
        if file != path {
            found.push(settled);
        }
        found.push(OnTheWay {
            file,
            is_new,
            is_users,
        });
    }
    found
}

/// Whether what's in a folder is as good as the user's own words. `checkout` is the one that the folder is
/// in. If there's a clone in a folder that the user trusts, anybody can have written it.
fn is_users(
    folder: &Path,
    checkout: Option<&Path>,
    situation: &Situation,
    project: &Project,
) -> bool {
    let own = project.repository;
    let is_in_project = match checkout {
        Some(it) => own.is_some_and(|own| it == own || sepulkit_paths::belongs_to(it, own)),
        // Without a repository, nobody knows where the project ends, except below the session's folder.
        None => folder.starts_with(situation.folder),
    };
    // Or they've decided about exactly this one.
    let top = checkout.unwrap_or(folder);
    let mut inside = folder.ancestors().take_while(|it| it.starts_with(top));
    is_in_project || inside.any(situation.is_trusted_itself)
}

/// Windows writes very long paths with a prefix, but not the folders that they're compared with.
fn plain(path: &Path) -> &Path {
    let plain = path.to_str().and_then(|it| it.strip_prefix(r"\\?\"));
    let plain = plain.filter(|it| it.as_bytes().get(1) == Some(&b':'));
    plain.map_or(path, Path::new)
}

impl Search<'_> {
    /// Returns whether there's something at this place, also if nobody can use it.
    fn look_at(&mut self, path: PathBuf, owner: Owner) -> bool {
        let text = match self.files.read(&path, owner, self.room + 1) {
            Ok(None) => return false,
            Ok(Some(content)) if content.len() > self.room => Err(format!(
                "There's no room for it. All instructions together can have up to {} KB.",
                ROOM / 1_000
            )),
            Ok(Some(content)) => text(content),
            Err(problem) => Err(problem),
        };
        match text {
            Err(problem) => self.leave_out(path, Reason::Problem(problem)),
            Ok(text) if text.is_empty() => {}
            // Many projects have the same text twice, or a link, so that every agent finds it.
            Ok(text) => match self.found.iter().find(|other| other.text == text) {
                Some(same) => {
                    let same = same.path.clone();
                    self.leave_out(path, Reason::Replaced(same));
                }
                None => {
                    self.room -= text.len();
                    self.found.push(Instructions { path, text });
                }
            },
        }
        true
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
