//! Finds skills. <https://agentskills.io/specification> describes what they look like.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use crate::{
    LeftOut, Project, Reason, Skill, UserFolders,
    files::{self, Files, Owner, Reader},
    front_matter::FrontMatter,
    words,
};

/// What makes a folder a skill.
const FILE: &str = "SKILL.md";

/// Where a project keeps them. If two have the same name, the one from the first place counts.
const PLACES: [&str; 3] = [".agents/skills", ".github/skills", ".claude/skills"];

/// How many bytes the list for the agent may have. That's about 9,000 tokens, or 80 skills with
/// descriptions of the usual length.
const ROOM: usize = 32_000;

/// If there are more, descriptions are cut, but not to fewer bytes than this.
const SHORTEST: usize = 100;

/// The most characters that a name and a description can have by the specification.
const LONGEST_NAME: usize = 64;
const LONGEST_DESCRIPTION: usize = 1_024;

/// How many skills one place can have. More are a mistake, and they'd take too long.
const MOST: usize = 1_000;

/// The front matter has to end within this many bytes. The rest of the file doesn't matter here.
const HEAD: usize = 16 * 1024;

/// Sorted by name.
pub fn find(
    user: &UserFolders,
    project: &Project,
    files: &Files,
    left_out: &mut Vec<LeftOut>,
) -> Vec<Skill> {
    let mut leave_out = |path, reason| left_out.push(LeftOut { path, reason });

    let of_user = user.skills();
    let mut places = Vec::new();
    for folder in &project.folders {
        for name in PLACES {
            let place = files::inside(folder.path, name);
            if of_user.contains(&place) {
                // The session is in the user's home folder.
                continue;
            }
            match project.leaves_out(folder) {
                None => places.push((place, Owner::Project)),
                Some(reason) if files::is_there(folder.path, name) => leave_out(place, reason),
                Some(_) => {}
            }
        }
    }
    places.extend(of_user.into_iter().map(|place| (place, Owner::User)));

    let mut candidates = Vec::new();
    for (place, owner) in places {
        match files.folders(&place, owner) {
            Ok(folders) => {
                let paths = folders.iter().take(MOST).map(|it| it.join(FILE));
                candidates.extend(paths.map(|path| (path, owner)));
                if folders.len() > MOST {
                    let problem = format!("Only the first {MOST} folders in it count.");
                    leave_out(place, Reason::Problem(problem));
                }
            }
            Err(problem) => leave_out(place, Reason::Problem(problem)),
        }
    }

    let mut found: Vec<Skill> = Vec::new();
    let mut heads: HashMap<String, (usize, Vec<u8>)> = HashMap::new();
    for (path, head) in files.read_all(candidates, HEAD) {
        let read = match head {
            Ok(None) => continue,
            Ok(Some(head)) => skill(&path, &head).map(|skill| (skill, head)),
            Err(problem) => Err(problem),
        };
        let (skill, head) = match read {
            Ok(read) => read,
            Err(problem) => {
                leave_out(path, Reason::Problem(problem));
                continue;
            }
        };
        match heads.get(&skill.name) {
            None => {
                heads.insert(skill.name.clone(), (found.len(), head));
                found.push(skill);
            }
            // Many projects have links from one place to another, so that every agent finds them.
            Some((_, same)) if *same == head => {}
            Some((index, _)) => leave_out(path, Reason::Replaced(found[*index].file.clone())),
        }
    }

    for file in make_room(&mut found) {
        let problem = format!(
            "There are too many skills. The list of them can have up to {} KB.",
            ROOM / 1_000
        );
        leave_out(file, Reason::Problem(problem));
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// All the paths that the skills in a place have on their way through links. `place` has to be real.
pub fn trails(place: &Path, reader: Reader) -> Vec<PathBuf> {
    let mut folders = files::folders(place).unwrap_or_default();
    folders.truncate(MOST);
    let place = place.to_owned();
    let trails = files::each(folders, move |folder| {
        let name = Path::new(folder.file_name().unwrap_or_default());
        let mut trail = reader.trail(&place, name);
        let file = trail.last().map(|real| reader.trail(real, Path::new(FILE)));
        // In a skill, everything counts, for example its scripts. But without this file it isn't
        // one, and a link can lead to any folder.
        if !folder.join(FILE).exists() {
            trail.iter_mut().for_each(|folder| folder.push(FILE));
        }
        trail.extend(file.unwrap_or_default());
        trail
    });
    trails.concat()
}

fn skill(file: &Path, head: &[u8]) -> Result<Skill, String> {
    if file.to_str().is_none() {
        return Err("Its path has characters that aren't Unicode.".into());
    }
    // The last character may be cut in two, and what follows the front matter can be anything.
    let text = head.utf8_chunks().next().map_or("", |chunk| chunk.valid());
    let text = text.split('\0').next().unwrap_or_default();
    let front = FrontMatter::of(text).ok_or("It doesn't start with front matter in UTF-8.")?;
    let mut description = front
        .get("description")
        .ok_or("Its front matter has no description.")?;
    let folder = file.parent().and_then(Path::file_name).unwrap_or_default();
    let mut name = front
        .get("name")
        .unwrap_or_else(|| words::shown(Path::new(folder)));
    for (text, longest) in [
        (&mut name, LONGEST_NAME),
        (&mut description, LONGEST_DESCRIPTION),
    ] {
        if let Some((end, _)) = text.char_indices().nth(longest) {
            shorten(text, end);
        }
    }
    let is_hidden = front.get("disable-model-invocation");
    Ok(Skill {
        name,
        description,
        file: file.to_owned(),
        is_hidden: is_hidden.is_some_and(|it| it.eq_ignore_ascii_case("true")),
    })
}

/// Cuts descriptions so that the list isn't too long. If even that isn't enough, it takes out the
/// least important skills and returns their files.
fn make_room(skills: &mut Vec<Skill>) -> Vec<PathBuf> {
    let mut room = ROOM;
    let mut taken_out = Vec::new();
    skills.retain(|skill| {
        if skill.is_hidden {
            return true;
        }
        let description = skill.description.len();
        let least = words::skill(skill).len() - description + description.min(SHORTEST);
        let fits = least <= room;
        if fits {
            room -= least;
        } else {
            taken_out.push(skill.file.clone());
        }
        fits
    });

    // Everyone gets the same share of what's left, except those who need less.
    let listed = skills.iter_mut().filter(|skill| !skill.is_hidden);
    let mut texts: Vec<&mut String> = listed.map(|skill| &mut skill.description).collect();
    texts.sort_by_key(|text| text.len());
    let mut count = texts.len();
    for text in texts {
        let share = room / count;
        shorten(text, SHORTEST + share);
        room -= text.len().saturating_sub(SHORTEST);
        count -= 1;
    }
    taken_out
}

/// Cuts a text to this many bytes, between two words if possible.
fn shorten(text: &mut String, longest: usize) {
    if text.len() <= longest {
        return;
    }
    let end = text.floor_char_boundary(longest.saturating_sub('…'.len_utf8()));
    let space = text[..end].rfind(' ').filter(|space| *space > end / 2);
    text.truncate(space.unwrap_or(end));
    text.push('…');
}
