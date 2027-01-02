//! What an agent knows before the first prompt: how to work, where it is, what the user and the
//! project want from it, and which skills it has.
//!
//! [`SystemPrompt::new`] puts that together. It only reads files, and it always succeeds. If
//! something is wrong with a file, it goes without it, and [`SystemPrompt::left_out`] says so. The
//! same files always give the same text.
//!
//! # Instructions
//!
//! The text has them in this order. If two contradict each other, the later one counts.
//!
//! 1. `copilot-instructions.md` in the user's Copilot folder.
//! 2. `AGENTS.md` in Sepulkit's folder.
//! 3. `.github/copilot-instructions.md` and `AGENTS.md` in every folder from the root of the Git
//!    repository down to the session's folder. Without a repository, only the session's folder
//!    counts. In a folder without an `AGENTS.md`, `CLAUDE.md` takes its place.
//!
//! Those in other folders aren't in the text, because nobody knows yet whether the agent will work
//! there. When it does, [`on_the_way_to`] finds them.
//!
//! # Skills
//!
//! The text only lists them. If two have the same name, the one from the first of these places
//! counts:
//!
//! 1. `.agents/skills`, `.github/skills` and `.claude/skills` in the session's folder, and then in
//!    those above it, up to the root of the repository.
//! 2. `skills` in Sepulkit's folder.
//! 3. `skills` in `~/.agents`, and then in the Copilot folder.
//!
//! # Trust
//!
//! Nothing from a folder gets into the text before the user trusts it, because it could be from
//! anyone. Trust covers everything in a folder, but not what's above it. So if the user only trusts
//! a part of a repository, the instructions of the folders above it stay out.
//!
//! # Chats
//!
//! A session doesn't have to be about a project. Then the folder is only for what its agent makes, so nothing in there
//! gets into the text, and the text says what that means.
//!
//! # Links
//!
//! What a project's file leads to has to be in a folder that the user trusts, too. Only the user's
//! own files may lead anywhere.
//!
//! Git on Windows usually can't make links, so it writes files that contain the path. They count as
//! links if they lead to another file, but not if they lead to a folder. The same goes for a
//! `CLAUDE.md` with nothing in it but `@` and a path. If there's more in it, it stays as it is, and
//! the agent can read what it names.
//!
//! # For the host
//!
//! An agent may only change [`UserFolders::files`] with the user's approval. Otherwise a web page
//! that misleads one agent could give orders to all later ones. The list knows the links that are
//! there at that moment. One that's added later is only in a new list.
//!
//! Call [`SystemPrompt::new`] whenever a fresh stretch may start: when a session opens, before each
//! turn, and when the user trusts other folders. It takes a few milliseconds, on a thread that may
//! block. The agent takes the text from its setup when a stretch starts, and a change in a file
//! doesn't affect the current one. A change of [trust](SystemPrompt::trust) does: before its next
//! request, the agent starts a fresh stretch.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    env, fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

mod files;
mod front_matter;
mod instructions;
mod skills;
mod words;

use files::{Files, Reader};

/// Where the user keeps what counts in all their projects. None of them has to exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserFolders {
    /// Sepulkit's own folder.
    pub sepulkit: PathBuf,
    /// The one of the Copilot CLI, usually `~/.copilot`.
    pub copilot: Option<PathBuf>,
    /// The one that agents share, usually `~/.agents`.
    pub shared: Option<PathBuf>,
}

impl UserFolders {
    /// Those of the current user. Like the Copilot CLI, it looks at `COPILOT_HOME`.
    pub fn of_current_user(sepulkit: PathBuf) -> Self {
        let home = env::home_dir();
        let moved = env::var_os("COPILOT_HOME").filter(|folder| !folder.is_empty());
        Self {
            sepulkit,
            copilot: moved
                .map(PathBuf::from)
                .or_else(|| Some(home.as_ref()?.join(".copilot"))),
            shared: home.map(|home| home.join(".agents")),
        }
    }

    /// The files and folders in there that count, and all the places that links lead to from there.
    /// Whoever changes them decides what every agent does from then on, so an agent should only do
    /// that with the user's approval.
    ///
    /// It follows the links, so it blocks for some milliseconds.
    pub fn files(&self) -> Vec<PathBuf> {
        let (mut files, places) = (self.instructions(), self.skills());
        let reader = Reader::new();
        let trail = |path: &PathBuf| reader.trail(Path::new(""), path);
        let mut paths: Vec<_> = files.iter().flat_map(trail).collect();
        for trail in places.iter().map(trail) {
            let skills = trail.last().map(|place| skills::trails(place, reader));
            paths.extend(trail);
            paths.extend(skills.unwrap_or_default());
        }
        files.extend(places);
        // Most of them are in a folder that's already there.
        for path in paths {
            if !files.iter().any(|known| path.starts_with(known)) {
                files.push(path);
            }
        }
        files
    }

    /// The later ones count more.
    fn instructions(&self) -> Vec<PathBuf> {
        let copilot = self.copilot.iter();
        let copilot = copilot.map(|folder| folder.join("copilot-instructions.md"));
        copilot.chain([self.sepulkit.join("AGENTS.md")]).collect()
    }

    /// The first ones count more.
    fn skills(&self) -> Vec<PathBuf> {
        let folders = [
            Some(&self.sepulkit),
            self.shared.as_ref(),
            self.copilot.as_ref(),
        ];
        let folders = folders.into_iter().flatten();
        folders.map(|folder| folder.join("skills")).collect()
    }
}

/// What's special about a session.
#[derive(Clone, Copy)]
pub struct Situation<'a> {
    /// The session's folder. It has to be absolute and without links, so that the folders above it
    /// are the ones that it's really in.
    pub folder: &'a Path,
    /// The session isn't about a project, and nobody has chosen the folder. A program has made it for this.
    pub is_chat: bool,
    /// The folder that the user has chosen, in the same form. What's written in its project is as good as
    /// their own words. It's `folder`, unless an agent has chosen that one and has left the project with it.
    /// `None` if nobody knows it any more, or in a chat.
    ///
    /// Of all other projects, nothing gets into the [`SystemPrompt`], only that this is so. When it was in
    /// there, below a heading that said whose words these are, GPT-6 Luna still ran the script that they wanted,
    /// each time.
    pub users_folder: Option<&'a Path>,
    /// Whether the user trusts a folder or one above it. This gets the session's folder, those
    /// above it up to the root of the repository, those [on the way](on_the_way_to) to a place, and
    /// those that links from there lead to. The latter are as
    /// [`canonicalize`](std::fs::canonicalize) returns them, but without `\\?\` if they are on a
    /// drive and shorter than 260 bytes.
    pub is_trusted: &'a dyn Fn(&Path) -> bool,
    /// Those about which they've said that.
    pub trusted_folders: &'a [PathBuf],
    /// Whether commands are locked in, because they don't trust the session's folder.
    pub is_locked: bool,
    /// What runs the agent's commands, such as `PowerShell 7`.
    pub shell: &'a str,
    /// Today, such as `2026-12-26`. Without the time, because then every text would be different.
    pub date: &'a str,
    /// The folder for files that nobody needs after this session. Only this one has it, so it comes behind
    /// [`THIS_SESSION`](sepulkit_core::model::THIS_SESSION). It doesn't have to exist yet.
    pub scratch: &'a Path,
}

impl<'a> Situation<'a> {
    /// The [`users_folder`](Self::users_folder) for those that the agent of this session starts.
    pub fn users_folder_for_others(&self) -> Option<&'a Path> {
        Project::new(self).users_folder(self)
    }
}

/// What an agent is told first, and what's in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemPrompt {
    pub text: Arc<str>,
    /// Every folder that this has asked about, and whether the user trusts it. If it also matters whether they
    /// trust the one of the session itself, that's in here with `itself: ` in front of it. With another answer,
    /// the text could be another one, too.
    pub trust: BTreeMap<String, bool>,
    /// The files whose content is in the text, in the same order.
    pub instructions: Vec<PathBuf>,
    /// Sorted by name.
    pub skills: Vec<Skill>,
    /// What isn't in the text, although one might expect it.
    pub left_out: Vec<LeftOut>,
    /// See [`Situation::is_locked`].
    pub is_locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    /// On one line. It's cut if it's very long, or if there are very many skills.
    pub description: String,
    /// Its `SKILL.md`.
    pub file: PathBuf,
    /// It isn't in the text, because it says that only the user may start it
    /// (`disable-model-invocation`).
    pub is_hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOut {
    /// A file, or a folder with skills.
    pub path: PathBuf,
    pub reason: Reason,
}

/// Why something was left out. As text, it's a sentence for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// It belongs to the project, and the user doesn't trust the folder that it's in.
    NotTrusted,
    /// They do, but it was an agent that has chosen it, see [`Situation::users_folder`].
    NotChosen,
    /// Instructions with the same text or a skill with the same name are used instead.
    Replaced(PathBuf),
    /// Something is wrong with it, so the user should know. For example, it's a link to a folder
    /// that they don't trust.
    Problem(String),
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotTrusted => f.write_str("You don't trust the folder that it's in."),
            Self::NotChosen => {
                f.write_str("An agent has chosen this folder, so it doesn't count as your words.")
            }
            Self::Replaced(other) => write!(f, "{} is used instead.", other.display()),
            Self::Problem(problem) => f.write_str(problem),
        }
    }
}

impl SystemPrompt {
    /// Blocks until all files are read.
    pub fn new(user: &UserFolders, situation: &Situation) -> Self {
        let trust = RefCell::new(BTreeMap::new());
        let is_trusted = |folder: &Path| {
            let is_trusted = (situation.is_trusted)(folder);
            let folder = folder.to_string_lossy().into_owned();
            trust.borrow_mut().insert(folder, is_trusted);
            is_trusted
        };
        let situation = &Situation {
            is_trusted: &is_trusted,
            ..*situation
        };
        let project = Project::new(situation);
        if situation.users_folder != Some(situation.folder) {
            let itself = format!("itself: {}", situation.folder.display());
            trust.borrow_mut().insert(itself, project.is_users);
        }
        let files = Files::new(project.trusted(), situation.is_trusted);
        let mut left_out = Vec::new();
        let instructions = instructions::find(user, &project, &files, &mut left_out);
        let skills = skills::find(user, &project, &files, &mut left_out);
        let text = words::system_prompt(situation, &project, &instructions, &skills);
        Self {
            text: text.into(),
            trust: trust.take(),
            instructions: instructions.into_iter().map(|it| it.path).collect(),
            skills,
            left_out,
            is_locked: situation.is_locked,
        }
    }
}

/// A file with instructions that isn't in the [`SystemPrompt`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnTheWay {
    pub file: PathBuf,
    /// Whether the agent should hear of it. If not, there's nothing new in it, it's only a link to another
    /// one, or Git ignores its folder: the packages in `node_modules` have such files, too, but they're
    /// about something else.
    pub is_new: bool,
    /// Whether it's as good as the user's own words. That's so in the project of the
    /// [`users_folder`](Situation::users_folder), and in a repository that they trust itself, and not only a
    /// folder above it. In all others, a stranger can have written it.
    pub is_users: bool,
}

/// The files with instructions that count at some places, but aren't in the [`SystemPrompt`] of this
/// session: those in the subfolders of its folder, and in other folders that the user trusts. From general
/// to specific.
///
/// The places are files and folders. Like the session's folder, they have to be absolute and without links.
///
/// The first time takes some milliseconds. So whoever asks again says what's `known` from before, and gets
/// only the others. That takes less than one.
pub fn on_the_way_to(
    user: &UserFolders,
    situation: &Situation,
    places: &[PathBuf],
    known: &BTreeSet<String>,
) -> Vec<OnTheWay> {
    instructions::on_the_way(user, situation, places, known)
}

/// The folders that can have something for this session. In a chat, there are none.
#[derive(Default)]
struct Project<'a> {
    /// The root of the Git repository that the session's folder is in.
    repository: Option<&'a Path>,
    /// Whether what's in there is as good as the user's own words.
    is_users: bool,
    /// The session's folder, then those above it up to the root of the repository.
    folders: Vec<Folder<'a>>,
}

struct Folder<'a> {
    path: &'a Path,
    is_trusted: bool,
}

impl<'a> Project<'a> {
    fn new(situation: &Situation<'a>) -> Self {
        if situation.is_chat {
            return Self::default();
        }
        let repository = sepulkit_paths::checkout(situation.folder);
        let root = repository.unwrap_or(situation.folder);
        let above = situation.folder.ancestors();
        let folders = above.take_while(|path| path.starts_with(root));
        let is_chosen = situation.users_folder == Some(situation.folder);
        Self {
            repository,
            is_users: is_chosen || instructions::is_trusted_itself(situation.folder, situation),
            folders: folders
                .map(|path| Folder {
                    path,
                    is_trusted: (situation.is_trusted)(path),
                })
                .collect(),
        }
    }

    /// Whether the user trusts the session's folder.
    fn is_trusted(&self) -> bool {
        self.folders.first().is_some_and(|folder| folder.is_trusted)
    }

    /// Why nothing from this folder counts, if that's so.
    fn leaves_out(&self, folder: &Folder) -> Option<Reason> {
        match folder.is_trusted {
            false => Some(Reason::NotTrusted),
            true => (!self.is_users).then_some(Reason::NotChosen),
        }
    }

    /// Whoever chooses the folder of a session vouches for its project. If that was an agent, it's still
    /// the one from before.
    fn users_folder(&self, situation: &Situation<'a>) -> Option<&'a Path> {
        match self.is_users {
            true => Some(situation.folder),
            false => situation.users_folder,
        }
    }

    /// The topmost folder that the user trusts. They trust everything in it, too.
    fn trusted(&self) -> Option<&'a Path> {
        let mut from_the_top = self.folders.iter().rev();
        from_the_top
            .find(|folder| folder.is_trusted)
            .map(|folder| folder.path)
    }
}
