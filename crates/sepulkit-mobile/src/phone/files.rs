//! Files of the user that aren't pictures, such as recordings.
//!
//! They go to the computer before their prompt, and the agent gets the path that they have there, as from the
//! desktop app. So all of its tools can work with them, and even a large one gets there over a bad connection.

use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use sepulkit_desktop::{key::SessionKey, store};
use sepulkit_editor::{Draft, File, Part};
use uuid::Uuid;

use super::{Core, blocking};
use crate::message::Show;

/// They're in here until they've arrived, each in a folder of its own. So two can have the same name.
const FILES: &str = "files";

/// In characters. The system of the phone takes 255 bytes.
const LONGEST_NAME: usize = 60;

impl Core {
    fn files_folder(&self) -> PathBuf {
        self.store.folder().join(FILES)
    }

    /// The user adds a file to what they're writing.
    pub(super) fn attach_file(&mut self, session: SessionKey, file: PathBuf, name: String) {
        let folder = self
            .files_folder()
            .join(Uuid::now_v7().simple().to_string());
        // The computer only gets the last part of the path.
        let place = folder.join(file_name(&name));
        let (from, to) = (file.clone(), place.clone());
        let work = blocking(move || {
            fs::create_dir_all(&folder)?;
            fs::rename(&from, &to)
        });
        self.spawn(work, move |core, done| {
            match done {
                Some(Ok(())) => {
                    core.desk(&session).files.push(File {
                        path: place.to_string_lossy().into_owned(),
                        label: name,
                        is_here: true,
                    });
                    core.draft_changed(&session);
                }
                problem => {
                    let why = problem.and_then(Result::err);
                    let why = why.map(|error| format!(" {error}."));
                    let text = format!("This file can't be sent.{}", why.unwrap_or_default());
                    core.tell(Show::Problem { text });
                }
            }
            core.tell_attached(&session, Some(file));
        });
    }

    /// The folder of the app may be somewhere else than when this was saved.
    pub(super) fn find_files(&self, draft: &mut Draft) {
        for part in draft.prompts_mut().flat_map(|prompt| &mut prompt.parts) {
            let Part::File(file) = part else { continue };
            let path = Path::new(&file.path);
            let own = path.parent().and_then(Path::file_name);
            if let (true, Some(own), Some(name)) = (file.is_here, own, path.file_name()) {
                let place = self.files_folder().join(own).join(name);
                file.path = place.to_string_lossy().into_owned();
            }
        }
    }

    /// Nobody needs these any more, and the store knows that. They only go once it's on the disk. Otherwise, a
    /// prompt that the computer has already could go out again after a restart, and its files would be missing.
    pub(super) fn forget_files(&self, files: &[File]) {
        let folder = self.files_folder();
        let own = files.iter().filter_map(|file| {
            let own = Path::new(&file.path).parent()?;
            (own.parent() == Some(&folder)).then(|| own.to_owned())
        });
        let gone: Vec<PathBuf> = own.collect();
        if gone.is_empty() {
            return;
        }
        let written = self.store.written();
        let work = async move {
            if written.await.is_ok() {
                blocking(move || gone.iter().for_each(|folder| remove(folder))).await;
            }
        };
        self.spawn(work, |_, ()| {});
    }
}

/// Deletes what was left behind by an app that was ended in the middle of something. Blocks.
pub(super) fn tidy_up(folder: &Path) {
    match store::find_unused(folder, FILES, SystemTime::now()) {
        Ok(old) => old
            .iter()
            .for_each(|name| remove(&folder.join(FILES).join(name))),
        Err(error) => tracing::warn!("can't delete old files: {error}"),
    }
}

fn remove(folder: &Path) {
    if let Err(error) = fs::remove_dir_all(folder) {
        tracing::warn!("can't delete a file that nobody needs: {error}");
    }
}

/// The end of it says what kind of file this is.
fn file_name(name: &str) -> String {
    let count = name.chars().count();
    let end = name.chars().skip(count.saturating_sub(LONGEST_NAME));
    let name: String = end
        .map(|letter| {
            if letter == '/' || letter.is_control() {
                '_'
            } else {
                letter
            }
        })
        .collect();
    match name.trim_matches('.').trim() {
        "" => "file".into(),
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_is_one_for_a_file() {
        let long = format!("{}.ogg", "é".repeat(300));
        for (name, expected) in [
            ("Voice 001.m4a", "Voice 001.m4a"),
            ("../../a\nb.ogg", ".._.._a_b.ogg"),
            ("..", "file"),
            ("", "file"),
            (&long, &format!("{}.ogg", "é".repeat(56))),
        ] {
            assert_eq!(file_name(name), expected);
        }
    }
}
