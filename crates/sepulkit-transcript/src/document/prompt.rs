//! What started a turn, as rows. Its images are where somebody has put them: below the line with what
//! stands for them in the text.

use std::{ops::Range, sync::Arc};

use ahp_types::state::{Message, MessageAttachment, MessageKind};
use jiff::Timestamp;
use sepulkit_link::extension::{self, MessageExtra};
use serde::Deserialize;
use serde_json::Value;

use super::row::{Content, Frame, Gap, Key, Place, Prompt, Row};
use crate::{gallery::Image, markdown::prompt, recording::Recording, safe, words};

/// A prompt with more lines than this is folded, and then so many are left.
const LONG_PROMPT: usize = 24;
const START_OF_PROMPT: usize = 16;

/// The same for what Sepulkit itself says to the agent, such as how something in the background has
/// ended. The first line says it, and the rest is an output.
const LONG_NOTE: usize = 2;
const START_OF_NOTE: usize = 1;

/// How much is shown of the name of who has written a prompt, in characters. The prompt itself
/// needs the space.
const LONGEST_NAME: usize = 40;

/// The key of a row of a prompt. The first one stands for all of it.
pub fn key(turn: u32, number: u32) -> Key {
    Key {
        turn,
        part: 0,
        place: Place::Prompt(number),
    }
}

/// `turn` is the number of the turn, and `is_open` says whether all of a long prompt is shown.
pub fn rows(turn: u32, message: &Message, at: Option<Timestamp>, is_open: bool) -> Vec<Row> {
    let is_note = message.origin.kind == MessageKind::SystemNotification;
    let text = message.text.trim_end();
    let text = match text.split_once('\n').filter(|_| is_note) {
        Some((first, output)) => format!("{}\n{}", safe::text(first), safe::output(output)).into(),
        None => safe::text(text),
    };
    let count = text.split('\n').count();
    let (most, start) = match is_note {
        true => (LONG_NOTE, START_OF_NOTE),
        false => (LONG_PROMPT, START_OF_PROMPT),
    };
    let is_long = count > most;
    let mut shown = &*text;
    if is_long && !is_open {
        let mut ends = text.match_indices('\n').map(|(end, _)| end);
        shown = &text[..ends.nth(start - 1).unwrap_or(text.len())];
    }
    let author = author(message);
    let (placed, mut attachments) = attachments(message, &text);
    let mut recordings = recordings(message);
    let stops: Vec<usize> = placed
        .iter()
        .filter_map(|image| Some(image.label.as_ref()?.end))
        .filter(|end| *end <= shown.len())
        .collect();
    let mut pieces = match is_note {
        true => prompt::with_output(shown),
        false => prompt::pieces(shown, &stops),
    };
    let mut images = share_out(placed, &mut pieces);
    let last = pieces.len() - 1;
    let pieces = pieces.into_iter().enumerate().map(|(index, piece)| {
        let is_last = index == last;
        let prompt = Prompt {
            text: piece.text,
            author: author.clone(),
            at,
            is_first: index == 0,
            is_last,
            continues: piece.continues,
            code: piece.code,
            images: std::mem::take(&mut images[index]),
            recordings: match is_last {
                true => std::mem::take(&mut recordings),
                false => Vec::new(),
            },
            attachments: match is_last {
                true => std::mem::take(&mut attachments),
                false => Vec::new(),
            },
            fold: (is_last && is_long).then(|| match is_open {
                true => "Show less".into(),
                false => format!("Show all {}", words::count(count, "line", "lines")),
            }),
        };
        Row {
            key: key(turn, index as u32),
            gap: if index == 0 { Gap::Turn } else { Gap::None },
            level: 0,
            frame: Frame::None,
            subject: None,
            is_wanted: false,
            content: Arc::new(Content::Prompt(prompt)),
        }
    });
    pieces.collect()
}

/// An image of a prompt.
struct Placed {
    image: Image,
    /// What the message calls it.
    name: String,
    /// What stands for it in the text, if anything does. Otherwise, it comes after the text.
    label: Option<Range<usize>>,
}

/// The images for each piece of a prompt, below what stands for them there. If that isn't visible,
/// because the prompt is folded, they come last.
fn share_out(placed: Vec<Placed>, pieces: &mut [prompt::Piece]) -> Vec<Vec<Image>> {
    let mut images = vec![Vec::new(); pieces.len()];
    let last = pieces.len() - 1;
    for Placed { image, label, .. } in placed {
        let below = label.and_then(|label| {
            let at = pieces.iter().position(|it| label.end <= it.range.end)?;
            let prompt::Piece {
                text, range, code, ..
            } = &mut pieces[at];
            if code.is_none() {
                // The image says more. But the agent got these words, so they're still there.
                let start = label.start.max(range.start) - range.start;
                let label = text.shown(&(start..label.end - range.start));
                text.make_quiet(label);
            }
            // Nothing comes into the middle of a line or of some code.
            let goes_on = |at: usize| {
                let is_inside = pieces[at].code.is_some_and(|(_, is_last)| !is_last);
                is_inside || pieces.get(at + 1).is_some_and(|next| next.continues)
            };
            (at..=last).find(|at| !goes_on(*at))
        });
        images[below.unwrap_or(last)].push(image);
    }
    images
}

/// The recordings of a message: those that the user has named, and those that come with it.
fn recordings(message: &Message) -> Vec<Recording> {
    #[derive(Deserialize)]
    struct FileChip {
        file: FileName,
    }
    #[derive(Deserialize)]
    struct FileName {
        path: String,
    }
    // Whoever else has written it could name any file.
    let is_by_user = message.origin.kind == MessageKind::User;
    let files = all_chips(message).filter(|_| is_by_user);
    let files = files.filter_map(|chip| serde_json::from_value::<FileChip>(chip).ok());
    let named = files.filter_map(|chip| Recording::named(&chip.file.path));
    let attached = message.attachments.iter().flatten();
    let mut all: Vec<Recording> = Vec::new();
    for recording in named.chain(attached.filter_map(Recording::attached)) {
        if all.iter().all(|it| it.source != recording.source) {
            all.push(recording);
        }
    }
    all
}

/// The images that come with a message, in the order of the text, and the names of everything else that can't be
/// seen or heard. `shown` is the text.
fn attachments(message: &Message, shown: &str) -> (Vec<Placed>, Vec<String>) {
    let mut placed: Vec<Placed> = Vec::new();
    let mut others = Vec::new();
    let mut chips = chips(message);
    for attachment in message.attachments.iter().flatten() {
        let name = label(attachment);
        let Some(mut image) = Image::attached(attachment) else {
            if Recording::attached(attachment).is_none() {
                others.push(name);
            }
            continue;
        };
        let chip = chips.iter().position(|chip| chip.is_about(attachment));
        let chip = chip.map(|chip| chips.remove(chip));
        let before = placed.iter().filter(|it| it.name == name);
        let before = before.filter_map(|it| it.label.clone()).next_back();
        if let Some(Chip { image: known, .. }) = &chip {
            // Not with the number that it has in the text.
            let own = known.name.as_deref().unwrap_or(&name);
            let size = Some((known.width, known.height));
            image = Image::new(image.source, own, size);
        }
        let label = chip.and_then(|chip| chip.shown(message, shown));
        let label = label.or_else(|| {
            let after = before.as_ref().map_or(0, |before| before.end);
            // One text can stand for several images.
            find_label(shown, &name, after).or(before)
        });
        placed.push(Placed { image, name, label });
    }
    // Those without a place in the text come last.
    placed.sort_by_key(|it| it.label.as_ref().map_or(usize::MAX, |label| label.start));
    (placed, others)
}

/// Finds what stands for an image in a text, such as `[Image: a.png]` for `a.png`.
fn find_label(text: &str, name: &str, after: usize) -> Option<Range<usize>> {
    let mut names = text[after..].match_indices(name).filter_map(|(at, name)| {
        let (start, end) = (after + at, after + at + name.len());
        if name.is_empty() || !text[end..].starts_with(']') {
            return None;
        }
        let open = text[..start].rfind(['[', ']', '\n'])?;
        text[open..].starts_with('[').then_some(open..end + 1)
    });
    names.next()
}

/// What Sepulkit's editor says about an image in a prompt: where it is, and how large. `message.rs` in
/// `sepulkit-desktop` writes this.
#[derive(Deserialize)]
struct Chip {
    /// In bytes of the text.
    start: usize,
    end: usize,
    image: ImageChip,
}

#[derive(Deserialize)]
struct ImageChip {
    /// The hash of its content.
    blob: String,
    width: u32,
    height: u32,
    #[serde(default)]
    name: Option<String>,
}

fn chips(message: &Message) -> Vec<Chip> {
    let chips = all_chips(message).filter_map(|chip| serde_json::from_value(chip).ok());
    chips.collect()
}

fn all_chips(message: &Message) -> impl Iterator<Item = Value> {
    #[derive(Deserialize)]
    struct Extra {
        #[serde(default)]
        chips: Vec<Value>,
    }
    let extra: Option<Extra> = extension::from_meta(message.meta.as_ref());
    extra.map_or(Vec::new(), |extra| extra.chips).into_iter()
}

impl Chip {
    fn is_about(&self, attachment: &MessageAttachment) -> bool {
        let MessageAttachment::Resource(resource) = attachment else {
            return false;
        };
        let content = resource.uri.rsplit('/').next();
        content == Some(&self.image.blob)
    }

    /// Where it is in the text that's shown. That can have marks for what nobody could see.
    fn shown(&self, message: &Message, shown: &str) -> Option<Range<usize>> {
        let place = |at: usize| Some(safe::text(message.text.get(..at)?).len());
        let range = place(self.start)?..place(self.end)?;
        let label = shown.get(range.clone())?;
        (label.starts_with('[') && label.ends_with(']')).then_some(range)
    }
}

/// Who has written a prompt, if it wasn't the user.
fn author(message: &Message) -> Option<String> {
    let (who, extension) = match &message.origin.kind {
        MessageKind::User => return None,
        MessageKind::Agent => ("Another agent", None),
        MessageKind::Tool => ("A tool", Some("The extension")),
        MessageKind::Automation => ("An automation", None),
        MessageKind::SystemNotification => ("Sepulkit", None),
        MessageKind::Unknown(_) => ("Somebody else", None),
    };
    let extra: Option<MessageExtra> = extension::from_meta(message.meta.as_ref());
    let name = extra.map_or(String::new(), |extra| {
        safe::joined(&extra.sender, LONGEST_NAME)
    });
    Some(match extension {
        _ if name.is_empty() => who.to_owned(),
        Some(extension) => format!("{extension} {name}"),
        None => format!("{who}, “{name}”"),
    })
}

fn label(attachment: &MessageAttachment) -> String {
    let label = match attachment {
        MessageAttachment::Simple(it) => &it.label,
        MessageAttachment::EmbeddedResource(it) => &it.label,
        MessageAttachment::Resource(it) => &it.label,
        MessageAttachment::Annotations(it) => &it.label,
        MessageAttachment::Chat(it) => &it.label,
        MessageAttachment::Unknown(_) => "Something that this version of Sepulkit doesn't know",
    };
    safe::line(label)
}
