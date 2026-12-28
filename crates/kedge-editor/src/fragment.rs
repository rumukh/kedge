//! Pieces of the text with the chips in them.

use std::sync::{Arc, OnceLock};

use crate::{
    clean::clean,
    content::{File, Image, Part, Prompt, Session},
    text::CHIP,
};

/// What a chip stands for.
#[derive(Clone, Debug)]
pub enum Chip {
    Image(Arc<Picture>),
    File(Arc<File>),
    Session(Arc<Session>),
    Pasted(Arc<Pasted>),
}

/// An image that may still be on its way. All copies of the chip get it at the same moment, also
/// those that undo would bring back.
#[derive(Debug, Default)]
pub struct Picture {
    /// Where it comes from. If it can't be read, the chip stands for this file.
    file: Option<File>,
    /// `None` if it can't be read. Copies that only differ in their file share it.
    image: Arc<OnceLock<Option<Image>>>,
}

impl Picture {
    pub fn loading(file: Option<File>) -> Self {
        Self {
            file,
            image: Arc::default(),
        }
    }

    pub fn arrived(&self, image: Option<Image>) {
        // It only arrives once.
        let _ = self.image.set(image);
    }

    pub fn is_loading(&self) -> bool {
        self.image.get().is_none()
    }

    pub fn image(&self) -> Option<&Image> {
        self.image.get()?.as_ref()
    }

    /// The file, if there's no image yet or never will be.
    pub fn file(&self) -> Option<&File> {
        self.file.as_ref().filter(|_| self.image().is_none())
    }

    /// Whether nothing at all came of it.
    pub fn is_lost(&self) -> bool {
        !self.is_loading() && self.image().is_none() && self.file.is_none()
    }

    pub fn name(&self) -> Option<&str> {
        let image = self.image().and_then(|image| image.name.as_deref());
        image.or(self.file.as_ref().map(|file| file.label.as_str()))
    }
}

impl From<Image> for Picture {
    fn from(image: Image) -> Self {
        Self {
            file: None,
            image: Arc::new(OnceLock::from(Some(image))),
        }
    }
}

/// A long text.
#[derive(Debug)]
pub struct Pasted {
    pub text: Arc<str>,
    /// How long it is.
    label: String,
}

impl From<Arc<str>> for Pasted {
    fn from(text: Arc<str>) -> Self {
        let label = match text.lines().count() {
            0 | 1 => format!("Pasted text, {} characters", text.chars().count()),
            lines => format!("Pasted text, {lines} lines"),
        };
        Self { text, label }
    }
}

impl Chip {
    fn from_part(part: &Part) -> Option<Self> {
        Some(match part {
            Part::Text(_) => return None,
            Part::Image(image) => Self::Image(Arc::new(image.clone().into())),
            Part::File(file) => Self::File(Arc::new(file.clone())),
            Part::Session(session) => Self::Session(Arc::new(session.clone())),
            Part::Pasted(text) => Self::Pasted(Arc::new(text.clone().into())),
        })
    }

    /// `None` for an image that isn't there yet, or can't be read.
    fn to_part(&self) -> Option<Part> {
        Some(match self {
            Self::Image(picture) => match picture.file() {
                Some(file) => Part::File(file.clone()),
                None => Part::Image(picture.image()?.clone()),
            },
            Self::File(file) => Part::File(file.as_ref().clone()),
            Self::Session(session) => Part::Session(session.as_ref().clone()),
            Self::Pasted(pasted) => Part::Pasted(pasted.text.clone()),
        })
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Image(picture) if picture.is_loading())
    }

    pub fn is_lost(&self) -> bool {
        matches!(self, Self::Image(picture) if picture.is_lost())
    }

    /// Whether there's nothing yet that could be saved or sent.
    pub fn is_missing(&self) -> bool {
        self.to_part().is_none()
    }

    /// Whether it stands for this image. All copies of it share the same one.
    pub fn is(&self, picture: &Picture) -> bool {
        matches!(self, Self::Image(own) if Arc::ptr_eq(&own.image, &picture.image))
    }

    /// The file that it stands for. An image that isn't there yet, or can't be read, has one as well.
    fn as_file(&self) -> Option<&File> {
        match self {
            Self::Image(picture) => picture.file(),
            Self::File(file) => Some(file),
            Self::Session(_) | Self::Pasted(_) => None,
        }
    }

    /// The same for another file, if it stands for one. `None` if `change` gives none.
    pub fn with_file(&self, change: impl FnOnce(&File) -> Option<File>) -> Option<Self> {
        let Some(file) = self.as_file() else {
            return Some(self.clone());
        };
        let file = change(file)?;
        Some(match self {
            Self::Image(picture) => Self::Image(Arc::new(Picture {
                file: Some(file),
                image: picture.image.clone(),
            })),
            _ => Self::File(Arc::new(file)),
        })
    }

    /// A chip that looks the same, but only stands for the text.
    pub fn as_pasted(&self) -> Self {
        Self::Pasted(Arc::new(Pasted {
            text: self.as_text().into(),
            label: self.label().into(),
        }))
    }

    /// What the chip says.
    pub fn label(&self) -> &str {
        match self {
            Self::Image(picture) => picture.name().unwrap_or("Image"),
            Self::File(file) => &file.label,
            Self::Session(session) => &session.title,
            Self::Pasted(pasted) => &pasted.label,
        }
    }

    /// What other programs get when it's copied.
    pub fn as_text(&self) -> &str {
        match self {
            Self::Image(picture) => match picture.file() {
                Some(file) => &file.path,
                None => picture.name().unwrap_or("image"),
            },
            Self::File(file) => &file.path,
            Self::Session(session) => &session.title,
            Self::Pasted(pasted) => &pasted.text,
        }
    }

    #[cfg(test)]
    pub fn file(path: &str) -> Self {
        Self::File(Arc::new(File {
            path: path.into(),
            label: path.rsplit('/').next().unwrap_or(path).into(),
            is_here: false,
        }))
    }
}

/// The text has a [`CHIP`] for each chip, in the same order.
#[derive(Clone, Debug, Default)]
pub struct Fragment {
    text: String,
    chips: Vec<Chip>,
}

impl Fragment {
    /// What the user types or pastes. `text` can come from anywhere.
    pub fn from_text(text: &str) -> Self {
        Self {
            text: clean(text).into_owned(),
            chips: Vec::new(),
        }
    }

    pub fn from_chip(chip: Chip) -> Self {
        Self {
            text: CHIP.into(),
            chips: vec![chip],
        }
    }

    /// A part of the editor's text, where both already fit together.
    pub(crate) fn from_parts(text: &str, chips: Vec<Chip>) -> Self {
        debug_assert_eq!(text.matches(CHIP).count(), chips.len());
        Self {
            text: text.into(),
            chips,
        }
    }

    pub fn from_prompt(prompt: &Prompt) -> Self {
        let mut fragment = Self::default();
        for part in &prompt.parts {
            match (part, Chip::from_part(part)) {
                (Part::Text(text), _) => fragment.text += &clean(text),
                (_, Some(chip)) => fragment.push(Self::from_chip(chip)),
                (_, None) => {}
            }
        }
        fragment
    }

    pub fn to_prompt(&self) -> Prompt {
        let mut chips = self.chips.iter();
        let mut parts: Vec<Part> = Vec::new();
        let mut text = String::new();
        let take_text = |text: &mut String, parts: &mut Vec<Part>| {
            if !text.is_empty() {
                parts.push(Part::Text(std::mem::take(text)));
            }
        };
        for piece in self.text.split_inclusive(CHIP) {
            text += piece.trim_end_matches(CHIP);
            if piece.ends_with(CHIP)
                && let Some(part) = chips.next().and_then(Chip::to_part)
            {
                take_text(&mut text, &mut parts);
                parts.push(part);
            }
        }
        take_text(&mut text, &mut parts);
        Prompt { parts }
    }

    /// For other programs.
    pub fn to_plain_text(&self) -> String {
        let mut chips = self.chips.iter();
        let mut plain = String::with_capacity(self.text.len());
        for piece in self.text.split_inclusive(CHIP) {
            plain += piece.trim_end_matches(CHIP);
            if piece.ends_with(CHIP) {
                plain += chips.next().map_or("", Chip::as_text);
            }
        }
        plain
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn chips(&self) -> &[Chip] {
        &self.chips
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Whether an image is still missing.
    pub fn is_loading(&self) -> bool {
        self.chips.iter().any(Chip::is_loading)
    }

    /// Whether all images were read, so that it can be sent as it is.
    pub fn is_complete(&self) -> bool {
        !self
            .chips
            .iter()
            .any(|chip| chip.is_loading() || chip.is_lost())
    }

    /// Whether there's nothing but spaces and empty lines.
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// Takes out images that can't be read. Returns whether there were any.
    pub fn drop_unreadable(&mut self) -> bool {
        if !self.chips.iter().any(Chip::is_lost) {
            return false;
        }
        let mut chips = std::mem::take(&mut self.chips).into_iter();
        let text = std::mem::take(&mut self.text);
        for piece in text.split_inclusive(CHIP) {
            self.text += piece.trim_end_matches(CHIP);
            if piece.ends_with(CHIP)
                && let Some(chip) = chips.next().filter(|chip| !chip.is_lost())
            {
                self.push(Self::from_chip(chip));
            }
        }
        true
    }

    /// The same with other chips. Where `change` gives none, only the text of the chip is left.
    pub fn with_chips(&self, change: impl Fn(&Chip) -> Option<Chip>) -> Self {
        let mut changed = Self::default();
        let mut chips = self.chips.iter();
        for piece in self.text.split_inclusive(CHIP) {
            changed.text += piece.trim_end_matches(CHIP);
            if piece.ends_with(CHIP)
                && let Some(chip) = chips.next()
            {
                changed.push(match change(chip) {
                    Some(chip) => Self::from_chip(chip),
                    None => Self::from_text(chip.as_text()),
                });
            }
        }
        changed
    }

    pub fn change_chips(&mut self, change: impl Fn(&Chip) -> Chip) {
        for chip in &mut self.chips {
            *chip = change(chip);
        }
    }

    pub fn push(&mut self, mut more: Self) {
        self.text += &more.text;
        self.chips.append(&mut more.chips);
    }

    pub fn push_front(&mut self, mut more: Self) {
        more.push(std::mem::take(self));
        *self = more;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_survives_the_way_through_the_editor() {
        let prompt = Prompt {
            parts: vec![
                Part::Pasted("long".into()),
                Part::File(File {
                    path: "a/b".into(),
                    label: "b".into(),
                    is_here: true,
                }),
                Part::Text(" and\n".into()),
                Part::Session(Session {
                    id: "1".into(),
                    title: "t".into(),
                }),
            ],
        };
        let fragment = Fragment::from_prompt(&prompt);
        assert_eq!(fragment.text(), "\u{fffc}\u{fffc} and\n\u{fffc}");
        assert_eq!(fragment.to_prompt(), prompt);
        assert_eq!(fragment.to_plain_text(), "longa/b and\nt");
    }

    #[test]
    fn text_cant_pretend_to_be_a_chip() {
        let prompt = Prompt::from("a\u{fffc}b");
        assert_eq!(Fragment::from_prompt(&prompt).text(), "ab");
        assert_eq!(Fragment::from_text("\u{fffc}").text(), "");
    }

    #[test]
    fn an_image_that_cant_be_read_leaves_no_gap() {
        let picture = Arc::new(Picture::loading(None));
        let mut fragment = Fragment::from_text("a");
        fragment.push(Fragment::from_chip(Chip::Image(picture.clone())));
        fragment.push(Fragment::from_text("b"));
        assert!(fragment.is_loading());

        picture.arrived(None);
        assert!(!fragment.is_loading());
        assert!(picture.is_lost());
        assert_eq!(fragment.to_prompt(), Prompt::from("ab"));
    }

    #[test]
    fn a_picture_from_a_file_is_a_file_until_it_can_be_seen() {
        let file = File {
            path: "a/b.png".into(),
            label: "b.png".into(),
            is_here: false,
        };
        let picture = Arc::new(Picture::loading(Some(file.clone())));
        let fragment = Fragment::from_chip(Chip::Image(picture.clone()));
        let expected = Prompt {
            parts: vec![Part::File(file)],
        };
        assert_eq!(fragment.to_prompt(), expected);
        assert_eq!(fragment.to_plain_text(), "a/b.png");
        picture.arrived(None);
        assert!(!picture.is_lost());
        assert_eq!(fragment.to_prompt(), expected);
    }

    #[test]
    fn a_long_text_says_how_long_it_is() {
        for (text, expected) in [
            ("one\ntwo\n", "Pasted text, 2 lines"),
            ("söme", "Pasted text, 4 characters"),
        ] {
            let chip = Chip::Pasted(Arc::new(Arc::<str>::from(text).into()));
            assert_eq!(chip.label(), expected);
        }
    }
}
