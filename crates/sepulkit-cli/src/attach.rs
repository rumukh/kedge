//! Files that go with a prompt or a question, see `--attach`.
//!
//! Only the host knows what a model can take, and makes an image or a recording fit. So this only reads what's
//! there.

use std::{
    fs::File,
    io::{self, Read as _},
    path::Path,
};

use ahp_types::state::MessageAttachment;
use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_link::extension::{BLOB, LARGEST_ATTACHMENT};
use serde_json::json;
use tokio::task::spawn_blocking;

use crate::link::Result;

/// The shortest start of an ID that the host accepts.
const SHORTEST_ID: usize = 8;

/// So much of it is enough for a name.
const SHOWN_ID: usize = 12;

/// The ID of what's at this address, as somebody would write it. `None` if Sepulkit doesn't have that.
pub fn short_id(uri: &str) -> Option<&str> {
    let id = uri.strip_prefix(BLOB)?;
    Some(id.get(..SHOWN_ID).unwrap_or(id))
}

/// Each one is a path, the ID of something that Sepulkit has already, or one of these after `NAME=`.
pub async fn read(all: &[String]) -> Result<Vec<MessageAttachment>> {
    let all = all.to_vec();
    // Somewhere else, so that Ctrl+C still works.
    let read = spawn_blocking(move || {
        all.iter()
            .map(|it| read_one(it))
            .collect::<Result<Vec<_>>>()
    });
    let attachments = read.await.map_err(|error| error.to_string())??;
    let names: Vec<_> = attachments.iter().map(name).collect();
    for (index, name) in names.iter().enumerate() {
        if names[..index].contains(name) {
            return Err(format!(
                "Two files are called \"{name}\", and nobody could tell them apart. `--attach NAME={name}` \
                 gives one of them another name."
            ));
        }
    }
    Ok(attachments)
}

pub fn name(attachment: &MessageAttachment) -> &str {
    match attachment {
        MessageAttachment::EmbeddedResource(it) => &it.label,
        MessageAttachment::Resource(it) => &it.label,
        _ => "",
    }
}

fn read_one(text: &str) -> Result<MessageAttachment> {
    let (name, place) = match text.split_once('=') {
        // That can be part of the name of a file, too.
        Some((name, place)) if !Path::new(text).exists() => (Some(name), place),
        _ => (None, text),
    };
    if name.is_some_and(|name| name.trim().is_empty()) {
        return Err(format!("There's no name before the `=` in \"{text}\"."));
    }
    let path = Path::new(place);
    let is_id = place.len() >= SHORTEST_ID && place.chars().all(|it| it.is_ascii_hexdigit());
    let attachment = if is_id && !path.exists() {
        json!({
            "type": "resource",
            "label": name.unwrap_or_else(|| place.get(..SHOWN_ID).unwrap_or(place)),
            "uri": format!("{BLOB}{}", place.to_ascii_lowercase()),
        })
    } else {
        let content = content(path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => format!("There's no file \"{place}\"."),
            _ => format!("Can't read \"{place}\": {error}."),
        })?;
        let file = path.file_name().map(|name| name.to_string_lossy());
        json!({
            "type": "embeddedResource",
            "label": name.map_or_else(|| file.unwrap_or_default().into_owned(), str::to_owned),
            "data": BASE64_STANDARD.encode(content),
            // The host looks for itself.
            "contentType": "application/octet-stream",
        })
    };
    serde_json::from_value(attachment).map_err(|error| error.to_string())
}

fn content(path: &Path) -> io::Result<Vec<u8>> {
    if path.is_dir() {
        return Err(io::Error::other("it's a folder"));
    }
    let file = File::open(path)?;
    let mut content = Vec::new();
    file.take(LARGEST_ATTACHMENT as u64 + 1)
        .read_to_end(&mut content)?;
    if content.len() > LARGEST_ATTACHMENT {
        let limit = LARGEST_ATTACHMENT / (1024 * 1024);
        return Err(io::Error::other(format!("it has more than {limit} MB")));
    }
    Ok(content)
}

/// Goes behind a prompt, because what comes after that has no names. They stay in this order.
pub fn names(attachments: &[MessageAttachment]) -> String {
    let names: Vec<_> = attachments.iter().map(name).collect();
    format!("[Attached: {}]", names.join(", "))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[tokio::test]
    async fn every_form_of_it_is_understood() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name).to_string_lossy().into_owned();
        for name in ["a.ogg", "b=1.ogg", "cafe0123"] {
            fs::write(path(name), name).unwrap();
        }
        let id = "6FA1b2c3d4e5f607";
        for (text, expected) in [
            (path("a.ogg"), Ok(("a.ogg", Ok("a.ogg")))),
            (format!("x={}", path("a.ogg")), Ok(("x", Ok("a.ogg")))),
            (path("b=1.ogg"), Ok(("b=1.ogg", Ok("b=1.ogg")))),
            (format!("x y={}", path("none")), Err("There's no file")),
            (format!("x={}", path("b=1.ogg")), Ok(("x", Ok("b=1.ogg")))),
            (path("cafe0123"), Ok(("cafe0123", Ok("cafe0123")))),
            (id.into(), Ok(("6FA1b2c3d4e5", Err("6fa1b2c3d4e5f607")))),
            (format!("old={id}"), Ok(("old", Err("6fa1b2c3d4e5f607")))),
            (
                format!("={}", path("a.ogg")),
                Err("There's no name before the `=`"),
            ),
            ("6fa1b2".into(), Err("There's no file \"6fa1b2\".")),
            (
                folder.path().to_string_lossy().into_owned(),
                Err("Can't read"),
            ),
        ] {
            let read = read(std::slice::from_ref(&text)).await;
            match (read.as_deref(), expected) {
                (Ok([MessageAttachment::EmbeddedResource(it)]), Ok((name, Ok(content)))) => {
                    assert_eq!(
                        (&*it.label, &*it.data),
                        (name, &*BASE64_STANDARD.encode(content))
                    );
                }
                (Ok([MessageAttachment::Resource(it)]), Ok((name, Err(id)))) => {
                    assert_eq!((&*it.label, it.uri.strip_prefix(BLOB)), (name, Some(id)));
                }
                (Err(problem), Err(expected)) => {
                    assert!(problem.starts_with(expected), "{problem}")
                }
                (read, _) => panic!("{text}: {read:?}"),
            }
        }
    }

    #[tokio::test]
    async fn every_file_has_its_own_name() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.txt").to_string_lossy().into_owned();
        fs::write(&path, "1").unwrap();
        let problem = read(&[path.clone(), path.clone()]).await.unwrap_err();
        assert!(
            problem.starts_with("Two files are called \"a.txt\""),
            "{problem}"
        );
        let all = read(&[path.clone(), format!("b={path}")]).await.unwrap();
        assert_eq!(names(&all), "[Attached: a.txt, b]");
    }
}
