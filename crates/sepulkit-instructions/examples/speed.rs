//! Measures how long it takes to put a system prompt together, and to find what's on the way to a file.
//!
//! ```sh
//! cargo run --release -p sepulkit-instructions --example speed
//! ```
//!
//! It works in the usual folder for temporary files, or in one that you name.

use std::{
    collections::BTreeSet,
    env, fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use sepulkit_instructions::{Situation, SystemPrompt, UserFolders, on_the_way_to};

const ROUNDS: usize = 100;

fn main() -> io::Result<()> {
    let folder = env::args().nth(1).map_or_else(env::temp_dir, PathBuf::from);
    let folder = tempfile::tempdir_in(folder)?;
    let project = folder.path().join("project");
    let part = project.join("crates").join("part");
    fs::create_dir_all(&part)?;
    fs::create_dir(project.join(".git"))?;
    let rule = "- Money is always in whole cents.\n";
    fs::write(project.join("AGENTS.md"), rule.repeat(500))?;
    fs::write(part.join("AGENTS.md"), rule.repeat(100))?;

    for skills in [10, 30, 100, 300] {
        let user = folder.path().join(format!("user with {skills} skills"));
        write_skills(&user.join("skills"), skills)?;
        let mut size = 0;
        let time = measure(&user, &part, |user, situation| {
            size = SystemPrompt::new(user, situation).text.len();
        });
        println!("{skills:>4} skills, {:>3} KB of text: {time}", size / 1_000);
    }
    let user = folder.path().join("user with 10 skills");
    let known = [part.join("AGENTS.md").to_string_lossy().into_owned()];
    for (what, place, known) in [
        ("nothing", "docs/a/b/c", BTreeSet::new()),
        ("something new", "crates/part/src/a", BTreeSet::new()),
        ("something known", "crates/part/src/a", known.into()),
    ] {
        let places = [place
            .split('/')
            .fold(project.clone(), |path, name| path.join(name))];
        fs::create_dir_all(&places[0])?;
        let time = measure(&user, &project, |user, situation| {
            on_the_way_to(user, situation, &places, &known);
        });
        println!("{what:>15} on the way of 4 folders: {time}");
    }
    Ok(())
}

fn write_skills(folder: &Path, count: usize) -> io::Result<()> {
    for number in 0..count {
        let skill = folder.join(format!("skill-{number}"));
        fs::create_dir_all(&skill)?;
        // As long as an ordinary one.
        let description = "Does one thing well. Use it when that's needed. ".repeat(6);
        let front = format!("---\nname: skill-{number}\ndescription: {description}\n---\n");
        let text = "One of many lines that say how to do it.\n".repeat(200);
        fs::write(skill.join("SKILL.md"), front + &text)?;
    }
    Ok(())
}

fn measure(user: &Path, folder: &Path, mut work: impl FnMut(&UserFolders, &Situation)) -> String {
    let user = UserFolders {
        sepulkit: user.into(),
        copilot: Some(user.join("copilot")),
        shared: Some(user.join("shared")),
    };
    let situation = Situation {
        folder,
        is_chat: false,
        users_folder: Some(folder),
        is_trusted: &|_| true,
        trusted_folders: &[],
        is_locked: false,
        shell: "bash",
        date: "2026-12-26",
        scratch: folder,
    };
    let mut times: Vec<Duration> = (0..ROUNDS)
        .map(|_| {
            let start = Instant::now();
            work(&user, &situation);
            start.elapsed()
        })
        .collect();
    times.sort();
    let at = |percent: usize| times[(times.len() - 1) * percent / 100];
    format!(
        "best {:>8.2?}  median {:>8.2?}  95% {:>8.2?}",
        at(0),
        at(50),
        at(95)
    )
}
