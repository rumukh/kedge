//! The lists that open after `@` and `/` in a prompt.

use gpui_kit::{App, AppContext as _, Context, Global};
use sepulkit_editor::{Choice, File, Query, Session, Suggestion, Trigger};
use sepulkit_link::extension::FoundFiles;
use tokio::sync::mpsc::unbounded_channel;

use super::Pane;
use crate::{
    finder::{Finder, Found},
    folder::Folder,
    host::{self, Skill},
    sessions::{CHAT, Entry},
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
        let Some(path) = folder.here(&self.key.host).map(ToOwned::to_owned) else {
            return self.look_for_files_there(query, folder, sessions, cx);
        };
        let finder = cx.default_global::<Finder>().clone();
        let (answers, mut answered) = unbounded_channel();
        let text = query.text.clone();
        // It can be waiting for a slow disk for a while, so it shouldn't hold up other work.
        let search = move || {
            finder.find(&path, &text, MOST_FILES, |found, is_last| {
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
                let files = found.iter().map(|found| suggest_file(&folder, found));
                let found: Vec<_> = files.chain(sessions.iter().cloned()).collect();
                let _ = this.update(cx, |this, cx| this.answer_query(id, found, is_last, cx));
            }
        });
    }

    /// The host looks for them. After a moment, it says what it has found so far, and then it wants
    /// to be asked again.
    fn look_for_files_there(
        &mut self,
        query: &Query,
        folder: Folder,
        sessions: Vec<Suggestion>,
        cx: &mut Context<Self>,
    ) {
        let (id, text) = (query.id, query.text.clone());
        let Some(uri) = folder.uri() else {
            return self.answer_query(id, sessions, true, cx);
        };
        let link = self.host(cx).link.clone();
        // These are known already, however far away the device is.
        self.answer_query(id, sessions.clone(), false, cx);
        self.looking = cx.spawn(async move |this, cx| {
            loop {
                let ask = {
                    let (link, uri, text) = (link.clone(), uri.clone(), text.clone());
                    async move { link.find_files(&uri, &text, MOST_FILES as u32).await }
                };
                let answer = cx.background_spawn(ask).await;
                let answer = answer.unwrap_or_else(|problem| {
                    tracing::warn!("can't look for files on another device: {problem}");
                    FoundFiles {
                        files: Vec::new(),
                        is_complete: true,
                    }
                });
                let is_last = answer.is_complete;
                let files = answer.files.into_iter().map(|file| {
                    let found = Found {
                        path: file.path.into(),
                        is_folder: file.is_folder,
                    };
                    suggest_file(&folder, &found)
                });
                let found: Vec<_> = files.chain(sessions.iter().cloned()).collect();
                let told = this.update(cx, |this, cx| {
                    this.answer_query(id, found, is_last, cx);
                });
                if is_last || told.is_err() {
                    return;
                }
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
                detail: match entry.is_chat() {
                    true => CHAT.to_owned(),
                    false => format!("Session in {}", entry.project.name),
                },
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

fn suggest_file(root: &Folder, found: &Found) -> Suggestion {
    let label = match found.is_folder {
        true => format!("{}/", found.name()),
        false => found.name().to_owned(),
    };
    Suggestion {
        label: label.clone(),
        detail: found.parent().to_owned(),
        choice: Choice::File(File {
            path: root.join(&found.path),
            label,
            is_here: false,
        }),
    }
}
