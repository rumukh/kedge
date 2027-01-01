//! The images of a session. A terminal can't show them, so this says which ones there are, and saves
//! them as files.

use std::{
    fs::File,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use ahp_types::{
    commands::ResourceReadResult,
    common::ROOT_RESOURCE_URI,
    state::{
        ChatState, Message, MessageAttachment, ResponsePart, ToolCallState, ToolResultContent,
    },
};
use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_link::{
    extension::{self, BLOB, CallExtra, ImageExtra, ImageInText},
    files,
};
use serde_json::json;

use crate::{
    link::{Link, Result, Talk},
    transcript::title,
};

/// How much of an ID is shown, and how much an agent sees of it where an image was cleared from its
/// conversation. Two images never have the same start in practice.
const ID: usize = 8;

/// A call can return a hundred images. So many of them are named.
const MOST_NAMED: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// It can be a path or a whole sentence.
    name: String,
    uri: String,
    /// What it is, as far as the chat says that.
    kind: Option<String>,
    size: Option<ImageExtra>,
}

/// The ID of the image at this address, which is the name of its content. `None` if Sepulkit doesn't have
/// that.
fn id(uri: &str) -> Option<&str> {
    uri.strip_prefix(BLOB)
}

/// Whether this could be the start of an ID, as an agent sees it.
pub fn is_start_of_id(text: &str) -> bool {
    text.len() >= ID && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// As much of the ID as somebody has to write.
pub fn short_id(uri: &str) -> Option<&str> {
    id(uri).map(|id| id.get(..ID).unwrap_or(id))
}

/// The same for the image that the host names in this line of an output, because text has no place
/// for it.
pub fn in_line(line: &str) -> Option<&str> {
    let uri = line.trim_end().strip_prefix('[')?.strip_suffix(']')?;
    // It's a hash. Anything else is only text that looks like this.
    let is_hash = |id: &str| id.len() == 64 && id.chars().all(|c| c.is_ascii_hexdigit());
    id(uri).filter(|id| is_hash(id)).and_then(|_| short_id(uri))
}

impl Image {
    /// In a line.
    pub fn describe(&self) -> String {
        let Some(id) = short_id(&self.uri) else {
            return format!("Image: {}. Sepulkit doesn't have it.", self.name);
        };
        let size = self.size.as_ref();
        let size = size.map(|size| format!(", {} × {}", size.width, size.height));
        format!("Image {id}: {}{}", self.name, size.unwrap_or_default())
    }
}

/// Those that the user has attached.
pub fn attached(message: &Message) -> Vec<Image> {
    let attachments = message.attachments.iter().flatten();
    let images = attachments.filter_map(|attachment| match attachment {
        MessageAttachment::Resource(it) if is_image(it.content_type.as_deref()) => Some(Image {
            name: it.label.clone(),
            uri: it.uri.clone(),
            kind: it.content_type.clone(),
            size: extension::from_meta(it.meta.as_ref()),
        }),
        _ => None,
    });
    images.collect()
}

/// Those that a part of an answer shows to the user.
pub fn shown(part: &ResponsePart) -> Vec<Image> {
    match part {
        ResponsePart::ContentRef(it) if is_image(it.content_type.as_deref()) => {
            let about = ImageInText::from_uri(&it.uri);
            let name = about.as_ref().map(ImageInText::name);
            let name = name.filter(|name| !name.is_empty());
            vec![Image {
                name: name.unwrap_or_else(|| "without a name".into()),
                uri: about.as_ref().map_or(&it.uri, |it| &it.content).clone(),
                kind: it.content_type.clone(),
                size: about.and_then(|about| about.size),
            }]
        }
        ResponsePart::ToolCall(call) => {
            let ToolCallState::Completed(call) = &call.tool_call else {
                return Vec::new();
            };
            let extra: Option<CallExtra> = extension::from_meta(call.meta.as_ref());
            let pictures = extra.unwrap_or_default().pictures.into_iter();
            let images = pictures.map(|it| Image {
                name: it.name,
                uri: it.uri,
                kind: None,
                size: it.size,
            });
            images.collect()
        }
        _ => Vec::new(),
    }
}

/// Those that the agent has got from a call.
fn returned(part: &ResponsePart) -> Vec<Image> {
    let ResponsePart::ToolCall(call) = part else {
        return Vec::new();
    };
    let content = match &call.tool_call {
        ToolCallState::Completed(call) => call.content.iter().flatten(),
        _ => return Vec::new(),
    };
    let title = title(&call.tool_call);
    // It becomes the name of the file. GPT-6 Luna didn't see that `/tmp/Read a.png` is a path, and gave up.
    let name = title.strip_prefix("Read ").unwrap_or(title);
    let images = content.filter_map(|part| match part {
        ToolResultContent::Resource(it) if is_image(it.content_type.as_deref()) => Some(Image {
            name: name.to_owned(),
            uri: it.uri.clone(),
            kind: it.content_type.clone(),
            size: None,
        }),
        _ => None,
    });
    images.collect()
}

/// What a part of an answer has, in lines.
pub fn describe(part: &ResponsePart) -> Vec<String> {
    let mut lines: Vec<String> = shown(part).iter().map(Image::describe).collect();
    let returned = returned(part);
    let ids: Vec<&str> = returned.iter().filter_map(|it| short_id(&it.uri)).collect();
    let named = ids[..ids.len().min(MOST_NAMED)].join(", ");
    lines.extend(match ids.len() {
        0 => None,
        1 => Some(format!("It has returned an image: {named}")),
        count @ 2..=MOST_NAMED => Some(format!("It has returned {count} images: {named}")),
        count => Some(format!("It has returned {count} images: {named}, …")),
    });
    lines
}

fn is_image(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|kind| kind.starts_with("image/"))
}

/// All that Sepulkit has of a chat, as far as that's loaded, the latest ones first.
fn latest(chat: &ChatState) -> impl Iterator<Item = Image> {
    let active = chat.active_turn.iter();
    let active = active.map(|turn| (&turn.message, &turn.response_parts));
    let ended = chat.turns.iter().rev();
    let ended = ended.map(|turn| (&turn.message, &turn.response_parts));
    let images = active.chain(ended).flat_map(|(message, parts)| {
        let parts = parts.iter().rev();
        let images = parts.flat_map(|part| returned(part).into_iter().rev().chain(shown(part)));
        images.chain(attached(message).into_iter().rev())
    });
    images.filter(|image| id(&image.uri).is_some())
}

/// Finds an image by the start of its ID. Without one, it's the last one.
pub async fn find(link: &mut Link, talk: &Talk, name: Option<&str>) -> Result<Image> {
    let start = name.unwrap_or_default().to_ascii_lowercase();
    loop {
        let is_it = |image: &Image| id(&image.uri).is_some_and(|id| id.starts_with(&start));
        if let Some(image) = latest(link.chat(talk)?).find(is_it) {
            return Ok(image);
        }
        if !link.load_more(talk).await? {
            return Err(match name {
                Some(_) => "There's no such image in this session.".into(),
                None => "There's no image in this session.".into(),
            });
        }
    }
}

/// Saves an image, and returns where. That's in the current folder and under its own name, unless `to`
/// says something else. It never takes the place of another file.
pub async fn save(link: &mut Link, image: &Image, to: Option<&Path>) -> Result<PathBuf> {
    let params = json!({ "channel": ROOT_RESOURCE_URI, "uri": image.uri, "encoding": "base64" });
    let read: ResourceReadResult = link.request("resourceRead", params).await?;
    let content = BASE64_STANDARD.decode(&read.data);
    let content = content.map_err(|error| format!("The image arrived damaged: {error}"))?;
    let kind = read.content_type.filter(|kind| is_image(Some(kind)));
    let ending = ending(kind.or(image.kind.clone()).as_deref());
    let name = files::name_of_image(&image.name, ending);
    let written = match to {
        Some(file) if !file.is_dir() => write(file, &content).map(|()| file.to_owned()),
        folder => write_free(folder.unwrap_or(Path::new("")), &name, &content),
    };
    written.map_err(|(path, error)| match error.kind() {
        io::ErrorKind::AlreadyExists => {
            format!("There's already something at {}.", path.display())
        }
        _ => format!("Can't write {}: {error}", path.display()),
    })
}

/// How the name of such a file ends.
fn ending(kind: Option<&str>) -> &'static str {
    match kind.unwrap_or_default() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/bmp" => "bmp",
        "image/tiff" => "tif",
        "image/avif" => "avif",
        "image/heic" => "heic",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        _ => "image",
    }
}

type Problem = (PathBuf, io::Error);

fn write(path: &Path, content: &[u8]) -> std::result::Result<(), Problem> {
    let written = File::create_new(path).and_then(|mut file| file.write_all(content));
    written.map_err(|error| (path.to_owned(), error))
}

/// If there's a file with this name already, the new one gets a number.
fn write_free(folder: &Path, name: &str, content: &[u8]) -> std::result::Result<PathBuf, Problem> {
    let (start, ending) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut path = folder.join(name);
    let mut number = 1;
    loop {
        match write(&path, content) {
            Err((_, error)) if error.kind() == io::ErrorKind::AlreadyExists && number < 1_000 => {
                number += 1;
                path = folder.join(format!("{start} ({number}).{ending}"));
            }
            written => return written.map(|()| path),
        }
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_link::extension::{MISSING, ShownPicture};
    use serde_json::{Value, json};

    use super::*;

    fn part(part: Value) -> ResponsePart {
        serde_json::from_value(part).unwrap()
    }

    fn call(count: usize, pictures: &Value) -> ResponsePart {
        let content = (0..count).map(|number| {
            let uri = format!("{BLOB}{number}23456789");
            json!({ "type": "resource", "uri": uri, "contentType": "image/png" })
        });
        part(json!({ "kind": "toolCall", "toolCall": {
            "status": "completed", "toolCallId": "x", "toolName": "read", "displayName": "read",
            "invocationMessage": "Read shots/a.png", "pastTenseMessage": "Read shots/a.png",
            "confirmed": "not-needed", "success": true, "content": content.collect::<Vec<_>>(),
            "_meta": { "sepulkit": { "pictures": pictures } },
        } }))
    }

    #[test]
    fn a_line_says_which_image_it_is() {
        let picture = |name: &str, uri: String, size| ShownPicture {
            name: name.into(),
            uri,
            size,
        };
        let size = ImageExtra {
            width: 640,
            height: 480,
        };
        let pictures = json!([
            picture("Start page", format!("{BLOB}abcdef0123"), Some(size)),
            picture("Gone", MISSING.into(), None),
        ]);
        let expected = [
            "Image abcdef01: Start page, 640 × 480",
            "Image: Gone. Sepulkit doesn't have it.",
            "It has returned an image: 02345678",
        ];
        assert_eq!(describe(&call(1, &pictures)), expected);
        let none = json!([]);
        assert_eq!(
            describe(&call(3, &none)),
            ["It has returned 3 images: 02345678, 12345678, 22345678"]
        );
        let many = describe(&call(7, &none)).remove(0);
        assert!(many.starts_with("It has returned 7 images: ") && many.ends_with("42345678, …"));

        let image = |uri: String| {
            describe(&part(
                json!({ "kind": "contentRef", "uri": uri, "contentType": "image/png" }),
            ))
        };
        let named = format!("{BLOB}abcdef0123?address=out/a%20b.png&width=7&height=8");
        assert_eq!(image(named), ["Image abcdef01: a b.png, 7 × 8"]);
        let expected = ["Image abcdef01: without a name"];
        assert_eq!(image(format!("{BLOB}abcdef0123")), expected);
    }

    #[test]
    fn an_image_never_takes_the_place_of_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let save = |content: &[u8]| write_free(folder.path(), "a.b.png", content).unwrap();
        assert_eq!(save(b"one"), path("a.b.png"));
        assert_eq!(save(b"two"), path("a.b (2).png"));
        assert_eq!(save(b"three"), path("a.b (3).png"));
        let (at, error) = write(&path("a.b.png"), b"four").unwrap_err();
        assert_eq!(at, path("a.b.png"));
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(path("a.b.png")).unwrap(), b"one");
    }
}
