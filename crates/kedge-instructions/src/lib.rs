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
//! 2. `AGENTS.md` in Kedge's folder.
//! 3. `.github/copilot-instructions.md` and `AGENTS.md` in every folder from the root of the Git
//!    repository down to the session's folder. Without a repository, only the session's folder
//!    counts.
//!
//! # Skills
//!
//! The text only lists them. If two have the same name, the one from the first of these places
//! counts:
//!
//! 1. `.agents/skills`, `.github/skills` and `.claude/skills` in the session's folder, and then in
//!    those above it, up to the root of the repository.
//! 2. `skills` in Kedge's folder.
//! 3. `skills` in `~/.agents`, and then in the Copilot folder.
//!
//! # Trust
//!
//! Nothing from a folder gets into the text before the user trusts it, because it could be from
//! anyone. Each folder counts for itself. So if the user only trusts a part of a repository, the
//! instructions of the folders above it stay out.
//!
//! # For the host
//!
//! An agent may only change [`UserFolders::files`] with the user's approval. Otherwise a web page
//! that misleads one agent could give orders to all later ones.
//!
//! Call [`SystemPrompt::new`] whenever a fresh stretch may start: when a session opens, before each
//! turn, and when the user trusts a folder. It takes a few milliseconds, on a thread that may
//! block. The agent takes the text from its setup when a stretch starts, and changes don't affect
//! the current one. So if the user trusts a folder in the middle of a stretch, the agent only gets
//! its instructions with the next one. It's better to ask before the first prompt.

use std::{
    env, fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

mod files;
mod front_matter;
mod instructions;
mod skills;
mod words;

use files::Files;

/// Where the user keeps what counts in all their projects. None of them has to exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserFolders {
    /// Kedge's own folder.
    pub kedge: PathBuf,
    /// The one of the Copilot CLI, usually `~/.copilot`.
    pub copilot: Option<PathBuf>,
    /// The one that agents share, usually `~/.agents`.
    pub shared: Option<PathBuf>,
}

impl UserFolders {
    /// Those of the current user. Like the Copilot CLI, it looks at `COPILOT_HOME`.
    pub fn of_current_user(kedge: PathBuf) -> Self {
        let home = env::home_dir();
        let moved = env::var_os("COPILOT_HOME").filter(|folder| !folder.is_empty());
        Self {
            kedge,
            copilot: moved
                .map(PathBuf::from)
                .or_else(|| Some(home.as_ref()?.join(".copilot"))),
            shared: home.map(|home| home.join(".agents")),
        }
    }

    /// The files and folders in there that count. Whoever changes them decides what every agent
    /// does from then on, so an agent should only do that with the user's approval.
    pub fn files(&self) -> Vec<PathBuf> {
        [self.instructions(), self.skills()].concat()
    }

    /// The later ones count more.
    fn instructions(&self) -> Vec<PathBuf> {
        let copilot = self.copilot.iter();
        let copilot = copilot.map(|folder| folder.join("copilot-instructions.md"));
        copilot.chain([self.kedge.join("AGENTS.md")]).collect()
    }

    /// The first ones count more.
    fn skills(&self) -> Vec<PathBuf> {
        let folders = [
            Some(&self.kedge),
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
    /// Whether the user trusts a folder. This gets the session's folder, and those above it up to
    /// the root of the repository.
    pub is_trusted: &'a dyn Fn(&Path) -> bool,
    /// What runs the agent's commands, such as `PowerShell 7`.
    pub shell: &'a str,
    /// Today, such as `2026-12-26`. Without the time, because then every text would be different.
    pub date: &'a str,
}

/// What an agent is told first, and what's in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemPrompt {
    pub text: Arc<str>,
    /// The files whose content is in the text, in the same order.
    pub instructions: Vec<PathBuf>,
    /// Sorted by name.
    pub skills: Vec<Skill>,
    /// What isn't in the text, although one might expect it.
    pub left_out: Vec<LeftOut>,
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
    /// Instructions with the same text or a skill with the same name are used instead.
    Replaced(PathBuf),
    /// Something is wrong with it, so the user should know.
    Problem(String),
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotTrusted => f.write_str("You don't trust the folder that it's in."),
            Self::Replaced(other) => write!(f, "{} is used instead.", other.display()),
            Self::Problem(problem) => f.write_str(problem),
        }
    }
}

impl SystemPrompt {
    /// Blocks until all files are read.
    pub fn new(user: &UserFolders, situation: &Situation) -> Self {
        let project = Project::new(situation);
        let files = Files::new();
        let mut left_out = Vec::new();
        let instructions = instructions::find(user, &project, &files, &mut left_out);
        let skills = skills::find(user, &project, &files, &mut left_out);
        let text = words::system_prompt(situation, &project, &instructions, &skills);
        Self {
            text: text.into(),
            instructions: instructions.into_iter().map(|it| it.path).collect(),
            skills,
            left_out,
        }
    }
}

/// The folders that can have something for this session.
struct Project<'a> {
    /// The root of the Git repository that the session's folder is in.
    repository: Option<&'a Path>,
    /// The session's folder, then those above it up to the root of the repository.
    folders: Vec<Folder<'a>>,
}

struct Folder<'a> {
    path: &'a Path,
    is_trusted: bool,
}

impl<'a> Project<'a> {
    fn new(situation: &Situation<'a>) -> Self {
        let mut above = situation.folder.ancestors();
        // It's a file in worktrees and submodules.
        let repository = above.find(|folder| files::is_there(folder, ".git"));
        let root = repository.unwrap_or(situation.folder);
        let above = situation.folder.ancestors();
        let folders = above.take_while(|path| path.starts_with(root));
        Self {
            repository,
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
}
