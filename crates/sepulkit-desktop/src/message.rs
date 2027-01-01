//! Prompts, from the editor to a host and back.
//!
//! A message has one text, and images follow it. So chips become words in the text that say what
//! they stand for. Where they are is in the details of the message, which a host keeps. So the
//! editor gets them back when the user changes a waiting prompt.

use std::{collections::HashMap, ops::Range};

use ahp_types::state::{
    ChatState, Message, MessageAttachment, MessageEmbeddedResourceAttachment, MessageKind,
    MessageOrigin, MessageResourceAttachment, ModelSelection, ResponsePart,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_core::blob::BlobId;
use sepulkit_editor::{File, Image, Part, Prompt, Session};
use sepulkit_link::extension::{self, BLOB, META, Timing};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::words;

/// How much of a prompt fits into a list, in characters.
const LINE: usize = 160;

/// Under [`META`](extension::META) in a message.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Extra {
    /// Each is a [`Chip`], or something that only a newer version knows.
    #[serde(default)]
    chips: Vec<Value>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Chip {
    /// In bytes of the text.
    start: usize,
    end: usize,
    #[serde(flatten)]
    what: What,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum What {
    File(File),
    Session(Session),
    Image(Image),
    /// The text itself.
    Pasted(()),
}

/// What the host gets. `kept` are attachments that the editor doesn't know, see [`kept`].
///
/// Images make this slow, so don't call it on the UI thread.
pub fn message(
    prompt: &Prompt,
    model: Option<ModelSelection>,
    kept: Vec<MessageAttachment>,
) -> Message {
    let mut text = String::new();
    let mut chips = Vec::new();
    let mut attachments = Vec::new();
    let count = prompt.images().count();
    for part in &prompt.parts {
        let start = text.len();
        let what = match part {
            Part::Text(part) => {
                if chips.last().is_some_and(is_long) && !part.starts_with('\n') {
                    text.push('\n');
                }
                text.push_str(part);
                continue;
            }
            Part::File(file) => {
                let mark = if file.path.contains('`') { "" } else { "`" };
                text.push_str(&format!("{mark}{}{mark}", file.path));
                What::File(file.clone())
            }
            Part::Session(session) => {
                let Session { id, title } = session;
                text.push_str(&format!("\"{title}\" (Sepulkit session {id})"));
                What::Session(session.clone())
            }
            Part::Pasted(pasted) => {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                let start = text.len();
                text.push_str(pasted);
                let what = What::Pasted(());
                let end = text.len();
                chips.push(Chip { start, end, what });
                continue;
            }
            Part::Image(image) => {
                let number = (count > 1).then(|| format!(" {}", attachments.len() + 1));
                let name = image.name.as_ref().map(|name| format!(": {name}"));
                let label = format!(
                    "Image{}{}",
                    number.unwrap_or_default(),
                    name.unwrap_or_default()
                );
                text.push_str(&format!("[{label}]"));
                attachments.push(attach(image, label));
                What::Image(image.clone())
            }
        };
        let end = text.len();
        chips.push(Chip { start, end, what });
    }
    attachments.extend(kept);
    let chips: Vec<Value> = chips.iter().map(|chip| json!(chip)).collect();
    let meta = match chips.is_empty() {
        true => None,
        false => extension::to_meta(&Extra { chips }),
    };
    Message {
        text,
        origin: MessageOrigin {
            kind: MessageKind::User,
            extra: Map::new(),
        },
        attachments: Some(attachments).filter(|it| !it.is_empty()),
        model,
        agent: None,
        meta,
        extra: Map::new(),
    }
}

/// The user has only sent it, and `asked` is the call about which the agent was asking them. So the host decides
/// when the agent gets it.
pub fn leave_open(message: &mut Message, asked: Option<String>) {
    let timing = Timing {
        undecided: true,
        asked,
    };
    let meta = message.meta.get_or_insert_default();
    let own = meta.entry(META).or_insert_with(|| json!({}));
    if let (Value::Object(own), Value::Object(timing)) = (own, json!(timing)) {
        own.extend(timing);
    }
}

fn is_long(chip: &Chip) -> bool {
    matches!(chip.what, What::Pasted(_))
}

fn attach(image: &Image, label: String) -> MessageAttachment {
    let display_kind = Some("image".to_owned());
    match &image.content {
        Some(content) => MessageAttachment::EmbeddedResource(MessageEmbeddedResourceAttachment {
            label,
            range: None,
            display_kind,
            meta: None,
            data: BASE64_STANDARD.encode(content),
            content_type: image.media_type.clone(),
            selection: None,
            extra: Map::new(),
        }),
        // It was in a waiting prompt, so the host has it.
        None => MessageAttachment::Resource(MessageResourceAttachment {
            label,
            range: None,
            display_kind,
            meta: None,
            uri: image_uri(image),
            size_hint: None,
            content_type: Some(image.media_type.clone()),
            nonce: None,
            selection: None,
            extra: Map::new(),
        }),
    }
}

/// How the agent's last answer starts.
pub fn last_words(chat: &ChatState) -> Option<String> {
    // Images divide an answer into several parts.
    let is_answer = |part: &&ResponsePart| {
        matches!(
            part,
            ResponsePart::Markdown(_) | ResponsePart::ContentRef(_)
        )
    };
    let parts = chat.turns.last()?.response_parts.iter().rev();
    let answer = parts.skip_while(|part| !is_answer(part));
    let texts = answer.take_while(is_answer).filter_map(|part| match part {
        ResponsePart::Markdown(text) => Some(&text.content),
        _ => None,
    });
    let line = words::first_line(texts.last()?, LINE);
    Some(line).filter(|line| !line.is_empty())
}

/// The same prompt for the editor. Images come without their content.
pub fn prompt(message: &Message) -> Prompt {
    let text = message.text.as_str();
    let extra: Option<Extra> = extension::from_meta(message.meta.as_ref());
    let mut parts = Vec::new();
    let mut at = 0;
    let push_text = |parts: &mut Vec<Part>, range: Range<usize>| {
        if let Some(text) = text.get(range).filter(|text| !text.is_empty()) {
            parts.push(Part::Text(text.to_owned()));
        }
    };
    let chips = extra.unwrap_or_default().chips.into_iter();
    for chip in chips.filter_map(|chip| Chip::deserialize(chip).ok()) {
        let Some(shown) = text.get(chip.start..chip.end).filter(|_| chip.start >= at) else {
            continue;
        };
        let part = match chip.what {
            // The mark would make this device send one of its own files. Only the user does that.
            What::File(file) => Part::File(File {
                is_here: false,
                ..file
            }),
            What::Session(session) => Part::Session(session),
            What::Image(image) => Part::Image(image),
            What::Pasted(()) => Part::Pasted(shown.into()),
        };
        push_text(&mut parts, at..chip.start);
        parts.push(part);
        at = chip.end;
    }
    push_text(&mut parts, at..text.len());
    // Another program has sent it, so nothing says where they were.
    for image in message.attachments.iter().flatten().filter_map(as_image) {
        let is_it = |part: &Part| matches!(part, Part::Image(it) if it.blob == image.blob);
        if !parts.iter().any(is_it) {
            parts.push(Part::Image(image));
        }
    }
    Prompt { parts }
}

/// A prompt in one line, for a list.
pub fn line(prompt: &Prompt) -> String {
    let mut line = String::new();
    for part in &prompt.parts {
        let text: &str = match part {
            Part::Text(text) => text,
            Part::Pasted(text) => text,
            Part::File(file) => &file.label,
            Part::Session(session) => &session.title,
            Part::Image(image) => image.name.as_deref().unwrap_or("an image"),
        };
        let is_first = line.is_empty();
        let text = if is_first { text.trim_start() } else { text };
        // It may have megabytes.
        let mut letters = text.char_indices().take(LINE + 1);
        let end = letters.find(|(_, letter)| *letter == '\n');
        let end = end.or_else(|| text.char_indices().nth(LINE + 1));
        let end = end.map_or(text.len(), |(end, _)| end);
        line.push_str(&text[..end]);
        if end < text.len() {
            break;
        }
    }
    words::first_line(&line, LINE)
}

/// The attachments that a [`prompt`] doesn't have. They'd get lost if the user changes it, unless
/// they're sent again as they are.
pub fn kept(message: &Message) -> Vec<MessageAttachment> {
    let attachments = message.attachments.iter().flatten();
    let kept = attachments.filter(|attachment| as_image(attachment).is_none());
    kept.cloned().collect()
}

fn as_image(attachment: &MessageAttachment) -> Option<Image> {
    let MessageAttachment::Resource(resource) = attachment else {
        return None;
    };
    let blob = resource.uri.strip_prefix(BLOB)?;
    let media_type = resource.content_type.as_ref();
    Some(Image {
        blob: BlobId(blob.to_owned()),
        // It can also be a recording.
        media_type: media_type
            .filter(|kind| kind.starts_with("image/"))?
            .clone(),
        width: 0,
        height: 0,
        name: None,
        content: None,
    })
}

/// Where a host has the content of an image.
pub fn image_uri(image: &Image) -> String {
    format!("{BLOB}{}", image.blob)
}

/// The prompts of a chat, from old to new, for going back to them with the up arrow.
pub fn earlier<'a>(messages: impl Iterator<Item = &'a Message>) -> Vec<Prompt> {
    let by_user = messages.filter(|message| message.origin.kind == MessageKind::User);
    let mut prompts: Vec<Prompt> = by_user.map(prompt).collect();
    prompts.dedup();
    prompts
}

/// Fills in the images that somebody has the content of.
pub fn fill(prompt: &mut Prompt, contents: &HashMap<BlobId, bytes::Bytes>) {
    for image in prompt.images_mut() {
        if image.content.is_none() {
            image.content = contents.get(&image.blob).cloned();
        }
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;

    fn image(id: &str, name: Option<&str>) -> Image {
        Image {
            blob: BlobId(id.into()),
            media_type: "image/png".into(),
            width: 4,
            height: 3,
            name: name.map(str::to_owned),
            content: Some(Bytes::from_static(b"\x89PNG")),
        }
    }

    fn text(text: &str) -> Part {
        Part::Text(text.into())
    }

    fn all_kinds() -> Prompt {
        Prompt {
            parts: vec![
                text("Look at "),
                Part::File(File {
                    path: "src/é main.rs".into(),
                    label: "main.rs".into(),
                    is_here: false,
                }),
                text(" and "),
                Part::Image(image("aa", Some("shot.png"))),
                text(", like in "),
                Part::Session(Session {
                    id: "7".into(),
                    title: "Fix it".into(),
                }),
                text(". It says:\n"),
                Part::Pasted("one\ntwo".into()),
                text("\nand "),
                Part::Image(image("bb", None)),
            ],
        }
    }

    /// The way through the host and its disk. It takes images out, see `prompts.rs` there.
    fn through_the_host(message: &Message) -> Message {
        let mut json = serde_json::to_value(message).unwrap();
        let attachments = json["attachments"].as_array_mut();
        for (index, attachment) in attachments.into_iter().flatten().enumerate() {
            if attachment["type"] == "embeddedResource" {
                *attachment = json!({
                    "type": "resource",
                    "label": attachment["label"],
                    "uri": format!("{BLOB}{}", ["aa", "bb"][index]),
                    "contentType": attachment["contentType"],
                    "displayKind": "image",
                });
            }
        }
        serde_json::from_str(&json.to_string()).unwrap()
    }

    #[test]
    fn the_model_gets_words_for_everything() {
        let message = message(&all_kinds(), None, Vec::new());
        let expected = "Look at `src/é main.rs` and [Image 1: shot.png], like in \"Fix it\" \
                        (Sepulkit session 7). It says:\none\ntwo\nand [Image 2]";
        assert_eq!(message.text, expected);
        assert_eq!(message.attachments.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn a_waiting_prompt_comes_back_as_it_was() {
        let sent = message(&all_kinds(), None, Vec::new());
        let back = through_the_host(&sent);
        assert_eq!(prompt(&back), all_kinds());
        assert_eq!(kept(&back), []);
        // Now without the content of its images, which the host has.
        let again = message(&prompt(&back), None, Vec::new());
        assert_eq!(again.text, sent.text);
        assert_eq!(through_the_host(&again), back);
    }

    /// Only what the user adds in this window is a file of this device.
    #[test]
    fn a_host_cant_name_files_of_this_device() {
        let mut sent = message(&all_kinds(), None, Vec::new());
        let chips = sent.meta.as_mut().unwrap()[extension::META]["chips"].as_array_mut();
        chips.unwrap()[0]["file"]["is_here"] = json!(true);
        let back = through_the_host(&sent);
        assert_ne!(
            back,
            through_the_host(&message(&all_kinds(), None, Vec::new()))
        );
        assert_eq!(prompt(&back), all_kinds());
    }

    #[test]
    fn a_prompt_fits_into_one_line() {
        assert_eq!(
            line(&all_kinds()),
            "Look at main.rs and shot.png, like in Fix it. It says:"
        );
        assert_eq!(line(&"\n\n## **Fix** it\nnow".into()), "Fix it");
        let long = line(&"word ".repeat(1_000_000).as_str().into());
        assert!(long.ends_with("word…") && long.chars().count() <= LINE + 1);
    }

    #[test]
    fn an_answer_with_images_starts_before_them() {
        let text = |text: &str| json!({ "kind": "markdown", "id": text, "content": text });
        let image = json!({ "kind": "contentRef", "uri": format!("{BLOB}aa?address=a.png") });
        let error = json!({ "kind": "error", "error": { "errorType": "x", "message": "y" } });
        let start = "# It's **done**\n\n![](a.png)\n\n";
        let parts = json!([
            text("I'll look."),
            error,
            text(start),
            image,
            text("More."),
            error
        ]);
        let chat: ChatState = serde_json::from_value(json!({
            "resource": "", "title": "", "status": 1, "modifiedAt": "", "turns": [{
                "id": "1", "startedAt": "2026-01-01T00:00:00.000Z", "state": "complete",
                "message": { "text": "Go", "origin": { "kind": "user" } },
                "responseParts": parts,
            }],
        }))
        .unwrap();
        assert_eq!(last_words(&chat).as_deref(), Some("It's done"));
    }

    #[test]
    fn whatever_is_left_open_still_has_its_images() {
        let mut sent = message(&all_kinds(), None, Vec::new());
        leave_open(&mut sent, Some("call-1".into()));
        assert_eq!(prompt(&through_the_host(&sent)), all_kinds());
        let timing: Timing = extension::from_meta(sent.meta.as_ref()).unwrap();
        assert!(timing.undecided);
        assert_eq!(timing.asked.as_deref(), Some("call-1"));
    }

    #[test]
    fn a_plain_prompt_has_nothing_extra() {
        let plain = message(&"**Fix** it".into(), None, Vec::new());
        assert_eq!((plain.meta, plain.attachments), (None, None));
        assert_eq!(plain.text, "**Fix** it");
    }

    #[test]
    fn a_long_text_gets_its_own_lines() {
        let prompt = Prompt {
            parts: vec![
                text("See "),
                Part::Pasted("one\ntwo".into()),
                text(" there"),
            ],
        };
        let message = message(&prompt, None, Vec::new());
        assert_eq!(message.text, "See \none\ntwo\n there");
    }

    #[test]
    fn prompts_of_other_programs_keep_what_they_have() {
        let message: Message = serde_json::from_value(json!({
            "text": "look",
            "origin": { "kind": "user" },
            "attachments": [
                { "type": "simple", "label": "note", "modelRepresentation": "be quick" },
                { "type": "resource", "label": "x", "uri": format!("{BLOB}cc"),
                  "contentType": "image/gif" },
                { "type": "resource", "label": "y", "uri": format!("{BLOB}dd"),
                  "contentType": "audio/ogg" },
            ],
            "_meta": { "sepulkit": { "chips": [
                { "start": 90, "end": 99, "pasted": null },
                { "start": 0, "end": 2, "hologram": { "depth": 3 } },
            ] } },
        }))
        .unwrap();
        let prompt = prompt(&message);
        assert_eq!(prompt.parts[0], text("look"));
        assert_eq!(prompt.images().next().unwrap().blob.0, "cc");
        assert_eq!(prompt.parts.len(), 2);
        assert_eq!(kept(&message).len(), 2);
    }

    #[test]
    fn the_up_arrow_only_knows_the_user() {
        let by = |kind: &str, text: &str| -> Message {
            serde_json::from_value(json!({ "text": text, "origin": { "kind": kind } })).unwrap()
        };
        let messages = [
            by("user", "one"),
            by("systemNotification", "go on"),
            by("user", "one"),
            by("user", "two"),
        ];
        assert_eq!(earlier(messages.iter()), ["one".into(), "two".into()]);
    }
}
