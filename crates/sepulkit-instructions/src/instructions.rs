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
                let is_settled = match project.leaves_out(folder) {
                    None => search.look_at(path, Owner::Project),
                    Some(reason) => {
                        let is_there = files::is_there(folder.path, name);
                        if is_there {
                            search.leave_out(path, reason);
                        }
                        is_there
                    }
                };
                if is_settled {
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
    let project = Project::new(situation);
    // The system prompt has looked at these. If the project isn't the user's, it says nothing about them.
    let is_own = |folder: &Path| project.folders.iter().any(|it| it.path == folder);
    let is_in_prompt = |folder: &Path| project.is_users && is_own(folder);
    // In the folder of a chat, there's only what its agent has put there.
    let is_of_chat = |folder: &Path| situation.is_chat && folder == situation.folder;
    let is_elsewhere =
        |folder: &&Path| !is_in_prompt(folder) && !is_of_chat(folder) && is_trusted(folder);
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
    // What's above a repository isn't about what's in there.
    let is_about = |folder: &Path, place: &Path| {
        let is_in_same = |top: &Path| folder.starts_with(top);
        place.starts_with(folder) && sepulkit_paths::checkout(place).is_none_or(is_in_same)
    };
    there.retain(|(folder, _)| places.iter().any(|it| is_about(folder, plain(it))));
    // Nearly always, it ends here.
    if there.is_empty() || !is_trusted(situation.folder) {
        return Vec::new();
    }

    let files = Files::new(project.trusted(), is_trusted);
    let told = find(user, &project, &files, &mut Vec::new());
    let mut texts: Vec<_> = told.into_iter().map(|it| (it.text, true)).collect();
    let users_folder = project.users_folder(situation);
    let mut found = Vec::new();
    for (folder, path) in there {
        // If there's a clone in a folder that the user trusts, anybody can have written it.
        let is_in_project = |users: &Path| sepulkit_paths::is_in_project(folder, users);
        let is_users =
            users_folder.is_some_and(is_in_project) || is_trusted_itself(folder, situation);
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
        let top = sepulkit_paths::checkout(folder).unwrap_or(folder);
        if !is_users && !file.starts_with(top) {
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

/// Whether the user trusts exactly this folder, or the repository that it's in, and not only a folder above.
pub fn is_trusted_itself(folder: &Path, situation: &Situation) -> bool {
    let checkout = sepulkit_paths::checkout;
    let top = checkout(folder).unwrap_or(folder);
    situation.trusted_folders.iter().any(|it| {
        let is_around = folder.starts_with(it) && it.starts_with(top);
        // This one may be a worktree of the one that they trust.
        let is_same = || sepulkit_paths::is_in_project(folder, it) && checkout(it) == Some(it);
        is_around || is_same()
    })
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
