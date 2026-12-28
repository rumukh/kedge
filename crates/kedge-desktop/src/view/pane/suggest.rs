//! The lists that open after `@` and `/` in a prompt.

use std::path::PathBuf;

use gpui_kit::{App, Context, Global};
use kedge_editor::{Choice, File, Query, Session, Suggestion, Trigger};
use tokio::sync::mpsc::unbounded_channel;

use super::Pane;
use crate::{
    finder::{Finder, Found},
    host::{self, Skill},
    sessions::Entry,
};

const MOST_FILES: usize = 20;
const MOST_SESSIONS: usize = 5;

/// All prompts share it.
impl Global for Finder {}

impl Pane {
    pub(super) fn look_for(&mut self, query: &Query, cx: &mut Context<Self>) {
        match query.trigger {
            Trigger::Command => {
                let found = self.find_skills(&query.text, cx);
                self.answer_query(query.id, found, true, cx);
            }
            Trigger::Mention => self.look_for_files(query, cx),
        }
    }

    fn answer_query(
        &self,
        query: u64,
        found: Vec<Suggestion>,
        is_last: bool,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            editor.answer(query, found, is_last, cx);
        });
    }

    fn look_for_files(&mut self, query: &Query, cx: &mut Context<Self>) {
        let id = query.id;
        let sessions = self.find_sessions(&query.text, cx);
        let Some(folder) = self.folder(cx) else {
            return self.answer_query(id, sessions, true, cx);
        };
        let finder = cx.default_global::<Finder>().clone();
        let (answers, mut answered) = unbounded_channel();
        let text = query.text.clone();
        let root = folder.clone();
        // It can be waiting for a slow disk for a while, so it shouldn't hold up other work.
        let search = move || {
            finder.find(&folder, &text, MOST_FILES, |found, is_last| {
                answers.send((found, is_last)).is_ok()
            });
        };
        if std::thread::Builder::new()
            .name("finder".into())
            .spawn(search)
            .is_err()
        {
            return self.answer_query(id, sessions, true, cx);
        }
        // The next query takes its place. Then nobody listens to this one any more, so it ends.
        self.looking = cx.spawn(async move |this, cx| {
            while let Some((found, is_last)) = answered.recv().await {
                let files = found.iter().map(|found| suggest_file(&root, found));
                let found: Vec<_> = files.chain(sessions.iter().cloned()).collect();
                let _ = this.update(cx, |this, cx| this.answer_query(id, found, is_last, cx));
            }
        });
    }

    fn find_sessions(&self, text: &str, cx: &App) -> Vec<Suggestion> {
        let text = text.to_lowercase();
        let hosts = self.hosts.read(cx);
        let fits = |entry: &&Entry| {
            entry.key != self.key
                && !entry.is_archived
                && entry.title.to_lowercase().contains(&text)
        };
        let mut found: Vec<&Entry> = hosts
            .get(&self.key.host)
            .sessions
            .iter()
            .filter(fits)
            .collect();
        found.sort_by_key(|entry| std::cmp::Reverse(entry.changed));
        let found = found.into_iter().take(MOST_SESSIONS);
        found
            .map(|entry| Suggestion {
                label: entry.title.clone(),
                detail: format!("Session in {}", entry.project.name),
                choice: Choice::Session(Session {
                    id: entry.key.id().to_owned(),
                    title: entry.title.clone(),
                }),
            })
            .collect()
    }

    /// Everything that can come after `/`. For a session that doesn't exist yet, the skills are what
    /// the last one in this folder had.
    fn skills(&self, cx: &App) -> Vec<Skill> {
        let mut skills = match self.host(cx).session(&self.key.session) {
            Some(session) => host::skills(session),
            None => self.known_skills.clone(),
        };
        skills.extend(self.commands_of_extensions(cx));
        skills
    }

    fn find_skills(&self, text: &str, cx: &App) -> Vec<Suggestion> {
        let text = text.to_lowercase();
        let mut found = self.skills(cx);
        found.retain(|skill| {
            skill.name.to_lowercase().contains(&text)
                || skill.description.to_lowercase().contains(&text)
        });
        // Those that start with it are more likely than those that only mention it.
        found.sort_by_key(|skill| {
            let name = skill.name.to_lowercase();
            (!name.starts_with(&text), !name.contains(&text))
        });
        let found = found.into_iter().map(|skill| Suggestion {
            label: format!("/{}", skill.name),
            detail: skill.description,
            choice: Choice::Text(format!("/{}", skill.name)),
        });
        found.collect()
    }

    /// The editor marks them, so it has to know them.
    pub(super) fn tell_skills(&mut self, cx: &mut Context<Self>) {
        let skills = self.skills(cx).into_iter();
        let commands: Vec<String> = skills.map(|skill| format!("/{}", skill.name)).collect();
        if self.commands != commands {
            self.commands.clone_from(&commands);
            self.editor
                .update(cx, |editor, cx| editor.set_commands(commands, cx));
        }
    }

    /// The skills that the last session in the same folder had.
    pub fn set_known_skills(&mut self, skills: Vec<Skill>, cx: &mut Context<Self>) {
        self.known_skills = skills;
        self.tell_skills(cx);
    }
}

fn suggest_file(root: &std::path::Path, found: &Found) -> Suggestion {
    let mut path: PathBuf = root.to_owned();
    path.extend(found.path.split('/'));
    let label = match found.is_folder {
        true => format!("{}/", found.name()),
        false => found.name().to_owned(),
    };
    Suggestion {
        label: label.clone(),
        detail: found.parent().to_owned(),
        choice: Choice::File(File {
            path: path.to_string_lossy().into_owned(),
            label,
        }),
    }
}
