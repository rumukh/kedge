//! What the app gets from the editor and gives to it: prompts and drafts.
//!
//! These types are saved, so they may only grow. An older version of Sepulkit must be able to read
//! what a newer one has saved, because a failed update brings the older one back. It skips what it
//! doesn't know, but never loses the rest.

use std::{fmt, sync::Arc};

use bytes::Bytes;
use sepulkit_core::{blob::BlobId, id::PromptId};
use serde::{Deserialize, Deserializer, Serialize, de::IgnoredAny};

/// Stands for a chip in the text of the editor. Nothing else in there has it.
pub const CHIP: char = '\u{fffc}';

/// What the user has written, from beginning to end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Prompt {
    #[serde(deserialize_with = "known_parts")]
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// Markdown.
    Text(String),
    Image(Image),
    File(File),
    Session(Session),
    /// A long text that the user has pasted. The editor shows it as a chip, so that it doesn't bury
    /// the rest. For a model it's text like any other.
    Pasted(Arc<str>),
}

/// An image that every model can read: PNG, JPEG, GIF or WebP.
#[derive(Clone, Serialize, Deserialize)]
pub struct Image {
    /// The same content always has the same ID.
    pub blob: BlobId,
    pub media_type: String,
    /// In pixels.
    pub width: u32,
    pub height: u32,
    /// The name of its file, if it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Isn't part of what's saved, because a draft is saved again and again. Keep it under its ID
    /// instead, once. If it's missing here, the editor can't show a preview.
    #[serde(skip)]
    pub content: Option<Bytes>,
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.blob == other.blob && self.name == other.name
    }
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { blob, name, .. } = self;
        write!(f, "Image({blob}, {name:?})")
    }
}

/// A file or a folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    /// As the agent needs it, unless it [is here](Self::is_here). That may be on another machine with
    /// another system.
    pub path: String,
    /// What the chip says, usually the file's name.
    pub label: String,
    /// It's on the user's device, but the agent is on another one, where this path means nothing. So
    /// the app has to bring the file there before it sends the prompt, see
    /// `Editor::set_is_elsewhere`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_here: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// Another session with an agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub title: String,
}

impl Prompt {
    /// Whether there's nothing to send.
    pub fn is_empty(&self) -> bool {
        self.parts.iter().all(|part| match part {
            Part::Text(text) => text.trim().is_empty(),
            _ => false,
        })
    }

    /// Everything as text, for titles and lists. Chips become what they are called.
    pub fn plain_text(&self) -> String {
        let parts = self.parts.iter().map(|part| match part {
            Part::Text(text) => text.as_str(),
            Part::Image(image) => image.name.as_deref().unwrap_or("image"),
            Part::File(file) => &file.label,
            Part::Session(session) => &session.title,
            Part::Pasted(text) => text,
        });
        parts.collect()
    }

    pub fn images(&self) -> impl Iterator<Item = &Image> {
        self.parts.iter().filter_map(|part| match part {
            Part::Image(image) => Some(image),
            _ => None,
        })
    }

    pub fn images_mut(&mut self) -> impl Iterator<Item = &mut Image> {
        self.parts.iter_mut().filter_map(|part| match part {
            Part::Image(image) => Some(image),
            _ => None,
        })
    }
}

impl From<&str> for Prompt {
    fn from(text: &str) -> Self {
        Self {
            parts: vec![Part::Text(text.into())],
        }
    }
}

/// A prompt that the user has sent.
///
/// It stays in the [`Draft`] until the app says what became of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outgoing {
    /// For the host. It never accepts the same ID twice, so after a crash or a lost connection, it's
    /// safe to send it again.
    pub id: PromptId,
    /// The waiting prompt that this one takes the place of. It can be empty then, which means that
    /// the user doesn't want to send it any more.
    ///
    /// Let the host decide, also if that one isn't waiting any more: after a crash, the agent may
    /// already have this text. Only if the agent has started with another one, this is a new prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    pub prompt: Prompt,
}

/// Everything in the editor that would be lost if the app ended now.
///
/// Before saving it, save the content of its [images](Self::images) that isn't saved yet.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub(crate) prompt: Prompt,
    #[serde(default)]
    pub(crate) selection: Selection,
    /// The waiting prompt that the user is changing while the rest waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) waiting: Option<Waiting>,
    /// Other waiting prompts that the user has changed without sending that.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) left: Vec<Waiting>,
    /// Nobody has said yet what became of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) sent: Vec<Outgoing>,
    /// The user has sent them, but some of their images weren't ready. Those are missing here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) unfinished: Vec<Prompt>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Waiting {
    /// How the app calls it. `None` if it isn't waiting any more, so what the user makes of it is a
    /// new prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// What it said before the user has changed it.
    #[serde(default)]
    pub original: Prompt,
    pub prompt: Prompt,
    #[serde(default)]
    pub selection: Selection,
}

/// From where to where, in bytes of the text with one character for each chip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    /// Where it was started.
    pub anchor: usize,
    /// Where the cursor is.
    pub head: usize,
}

impl Draft {
    /// What the user is writing, for example to show it in a list of sessions.
    pub fn prompt(&self) -> &Prompt {
        &self.prompt
    }

    /// Prompts that were on their way to the host when the draft was saved. An editor sends them
    /// again when it gets the draft.
    pub fn sent(&self) -> &[Outgoing] {
        &self.sent
    }

    /// For an app that has no editor and keeps these itself.
    pub fn with_sent(self, sent: Vec<Outgoing>) -> Self {
        Self { sent, ..self }
    }

    /// Whether nothing would be lost without it.
    pub fn is_empty(&self) -> bool {
        self.prompt.parts.is_empty()
            && self.waiting.is_none()
            && self.left.is_empty()
            && self.sent.is_empty()
            && self.unfinished.is_empty()
    }

    pub fn images(&self) -> impl Iterator<Item = &Image> {
        let waiting = self.waiting.iter().chain(&self.left);
        let waiting = waiting.flat_map(|waiting| [&waiting.original, &waiting.prompt]);
        let sent = self.sent.iter().map(|sent| &sent.prompt);
        let prompts = std::iter::once(&self.prompt).chain(waiting).chain(sent);
        prompts.chain(&self.unfinished).flat_map(Prompt::images)
    }

    /// For the app to add their content after loading a draft.
    pub fn images_mut(&mut self) -> impl Iterator<Item = &mut Image> {
        self.prompts_mut().flat_map(Prompt::images_mut)
    }

    /// Everything in here that the user has written.
    pub fn prompts_mut(&mut self) -> impl Iterator<Item = &mut Prompt> {
        let waiting = self.waiting.iter_mut().chain(&mut self.left);
        let waiting = waiting.flat_map(|waiting| [&mut waiting.original, &mut waiting.prompt]);
        let sent = self.sent.iter_mut().map(|sent| &mut sent.prompt);
        let prompts = std::iter::once(&mut self.prompt).chain(waiting).chain(sent);
        prompts.chain(&mut self.unfinished)
    }
}

/// With the cursor at the end.
impl From<Prompt> for Draft {
    fn from(prompt: Prompt) -> Self {
        let lengths = prompt.parts.iter().map(|part| match part {
            Part::Text(text) => text.len(),
            _ => CHIP.len_utf8(),
        });
        let end = lengths.sum();
        Self {
            prompt,
            selection: Selection {
                anchor: end,
                head: end,
            },
            ..Self::default()
        }
    }
}

/// Skips the parts that only a newer version knows.
fn known_parts<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Part>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Maybe {
        Known(Part),
        Unknown(IgnoredAny),
    }
    let parts = Vec::<Maybe>::deserialize(deserializer)?;
    let known = parts.into_iter().filter_map(|part| match part {
        Maybe::Known(part) => Some(part),
        Maybe::Unknown(_) => None,
    });
    Ok(known.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> Image {
        Image {
            blob: BlobId("ab12".into()),
            media_type: "image/png".into(),
            width: 640,
            height: 480,
            name: Some("shot.png".into()),
            content: Some(Bytes::from_static(b"not really")),
        }
    }

    /// If this fails, older versions of Sepulkit can't read new drafts, or the other way round.
    #[test]
    fn the_saved_form_stays_the_same() {
        let draft = Draft {
            prompt: Prompt {
                parts: vec![
                    Part::Text("See ".into()),
                    Part::File(File {
                        path: "src/main.rs".into(),
                        label: "main.rs".into(),
                        is_here: false,
                    }),
                    Part::File(File {
                        path: "/a/b.txt".into(),
                        label: "b.txt".into(),
                        is_here: true,
                    }),
                    Part::Image(image()),
                    Part::Session(Session {
                        id: "7".into(),
                        title: "Fix it".into(),
                    }),
                    Part::Pasted("log".into()),
                ],
            },
            selection: Selection { anchor: 0, head: 4 },
            waiting: Some(Waiting {
                key: Some("w".into()),
                original: "waiting".into(),
                prompt: "changed".into(),
                selection: Selection { anchor: 1, head: 1 },
            }),
            left: vec![Waiting {
                key: Some("x".into()),
                original: "x".into(),
                prompt: "y".into(),
                selection: Selection::default(),
            }],
            sent: vec![Outgoing {
                id: PromptId(uuid::Uuid::nil()),
                replaces: Some("v".into()),
                prompt: "sent".into(),
            }],
            unfinished: vec!["see".into()],
        };
        let saved = serde_json::to_string(&draft).unwrap();
        let expected = concat!(
            r#"{"prompt":[{"text":"See "},{"file":{"path":"src/main.rs","label":"main.rs"}},"#,
            r#"{"file":{"path":"/a/b.txt","label":"b.txt","is_here":true}},"#,
            r#"{"image":{"blob":"ab12","media_type":"image/png","width":640,"height":480,"name":"shot.png"}},"#,
            r#"{"session":{"id":"7","title":"Fix it"}},{"pasted":"log"}],"#,
            r#""selection":{"anchor":0,"head":4},"#,
            r#""waiting":{"key":"w","original":[{"text":"waiting"}],"prompt":[{"text":"changed"}],"#,
            r#""selection":{"anchor":1,"head":1}},"#,
            r#""left":[{"key":"x","original":[{"text":"x"}],"prompt":[{"text":"y"}],"#,
            r#""selection":{"anchor":0,"head":0}}],"#,
            r#""sent":[{"id":"00000000-0000-0000-0000-000000000000","replaces":"v","#,
            r#""prompt":[{"text":"sent"}]}],"unfinished":[[{"text":"see"}]]}"#
        );
        assert_eq!(saved, expected);
        assert_eq!(serde_json::from_str::<Draft>(&saved).unwrap(), draft);
    }

    #[test]
    fn what_only_a_newer_version_knows_is_skipped() {
        let saved =
            r#"{"prompt":[{"text":"a"},{"hologram":{"depth":3}},"new",{"text":"b"}],"new":1}"#;
        let draft: Draft = serde_json::from_str(saved).unwrap();
        let expected = vec![Part::Text("a".into()), Part::Text("b".into())];
        assert_eq!(draft.prompt.parts, expected);
    }

    #[test]
    fn all_images_of_a_draft_are_found() {
        let prompt = Prompt {
            parts: vec![Part::Image(image()), "x".into()],
        };
        let waiting = Waiting {
            key: None,
            original: prompt.clone(),
            prompt: prompt.clone(),
            selection: Selection::default(),
        };
        let mut draft = Draft {
            prompt: prompt.clone(),
            waiting: Some(waiting.clone()),
            left: vec![waiting],
            sent: vec![Outgoing {
                id: PromptId::new(),
                replaces: None,
                prompt: prompt.clone(),
            }],
            unfinished: vec![prompt],
            ..Draft::default()
        };
        assert_eq!(draft.images().count(), 7);
        for image in draft.images_mut() {
            image.content = None;
        }
        assert!(draft.images().all(|image| image.content.is_none()));
    }

    impl From<&str> for Part {
        fn from(text: &str) -> Self {
            Self::Text(text.into())
        }
    }
}
