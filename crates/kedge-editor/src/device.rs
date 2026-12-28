//! What becomes of a chip when its agent is on another device than before.
//!
//! A path and the ID of a session only mean something on one device. So a chip has to change when
//! it's copied into the prompt of another session, or when its prompt moves to another device.
//! Sometimes, only its text is left.

use crate::{document::next_number, fragment::Chip};

/// The device that the agent of an editor is on.
#[derive(Clone, Copy, Debug)]
pub struct Device {
    /// Different for every editor.
    editor: u64,
    /// How often the prompt in the editor has moved to another device.
    moves: u32,
    /// Whether it's another one than the user's.
    pub is_elsewhere: bool,
}

impl Device {
    /// That of the user.
    pub fn new() -> Self {
        Self {
            editor: next_number(),
            moves: 0,
            is_elsewhere: false,
        }
    }

    /// Another one, for the same editor.
    pub fn next(self, is_elsewhere: bool) -> Self {
        Self {
            moves: self.moves + 1,
            is_elsewhere,
            ..self
        }
    }

    /// `None` if nobody knows, because the app only says whether an agent is elsewhere.
    fn is_same(self, other: Self) -> Option<bool> {
        if self.is_elsewhere != other.is_elsewhere {
            return Some(false);
        }
        if !self.is_elsewhere {
            return Some(true);
        }
        (self.editor == other.editor).then_some(self.moves == other.moves)
    }

    /// What a chip from a prompt for this device is in one for another device. `None` if only its
    /// text still means something there.
    pub fn bring(self, chip: &Chip, to: Self) -> Option<Chip> {
        let is_same = self.is_same(to);
        if let Chip::Session(_) = chip {
            // The text loses the ID, so that's only right if the ID surely means nothing there.
            return (is_same != Some(false)).then(|| chip.clone());
        }
        chip.with_file(|file| {
            let is_on_users_device = file.is_here || !self.is_elsewhere;
            if is_on_users_device {
                let mut file = file.clone();
                file.is_here = to.is_elsewhere;
                return Some(file);
            }
            // Its text has the whole path, so nothing is lost if nobody knows.
            (is_same == Some(true)).then(|| file.clone())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        content::{File, Part, Prompt, Session},
        fragment::Fragment,
    };

    /// What's left of a file of the user's device, a file of the agent's device, and a session.
    fn bring(from: Device, to: Device) -> [String; 3] {
        let file = |is_here| {
            Part::File(File {
                path: "/a/b".into(),
                label: "b".into(),
                is_here,
            })
        };
        let session = Part::Session(Session {
            id: "7".into(),
            title: "Fix it".into(),
        });
        [file(from.is_elsewhere), file(false), session].map(|part| {
            let content = Fragment::from_prompt(&Prompt { parts: vec![part] });
            let content = content.with_chips(|chip| from.bring(chip, to));
            match &content.to_prompt().parts[..] {
                [Part::File(file)] if file.is_here => "marked file".into(),
                [Part::File(_)] => "file".into(),
                [Part::Session(_)] => "session".into(),
                [Part::Text(text)] => text.clone(),
                other => panic!("{other:?}"),
            }
        })
    }

    #[test]
    fn a_chip_never_stands_for_something_that_isnt_there() {
        let here = Device::new();
        let server = Device::new().next(true);
        let (path, title) = ("/a/b", "Fix it");
        for (from, to, expected) in [
            // Copied to another session.
            (here, Device::new(), ["file", "file", "session"]),
            (here, server, ["marked file", "marked file", title]),
            (server, here, ["file", path, title]),
            // That may be the same device or not.
            (
                server,
                Device::new().next(true),
                ["marked file", path, "session"],
            ),
            // Copied and pasted in the same one.
            (server, server, ["marked file", "file", "session"]),
            // Moved with the whole prompt.
            (here, here.next(true), ["marked file", "marked file", title]),
            (server, server.next(false), ["file", path, title]),
            (server, server.next(true), ["marked file", path, title]),
        ] {
            assert_eq!(bring(from, to), expected, "{from:?} to {to:?}");
        }
    }
}
