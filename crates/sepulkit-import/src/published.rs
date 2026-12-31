//! Images that a tool has shown to the user.
//!
//! The desktop app has a tool with which an agent publishes something: a message, and with it images,
//! two of them to compare, or links with a picture. Its result only says where the files are. Another
//! tool makes images, and its result is about files, too. What it looks like isn't documented, so this
//! takes every path of an image in there.

use std::collections::HashSet;

use sepulkit_core::blob::BlobId;
use sepulkit_tools::pictures::is_image;
use serde_json::Value;

use crate::event::Json;

/// The tool with which an agent publishes something. Its message is for the user, like a reply.
pub(crate) const PUBLISH: &str = "publish_chat_update";

/// An image that's only a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Named {
    pub name: String,
    pub path: String,
    /// What was in the file at that time, if somebody has noted it down.
    pub blob: Option<BlobId>,
}

/// No tool makes more images at once.
const MOST: usize = 1_000;

/// The images that the result of this tool names. It's the text of it, or something with a structure.
pub(crate) fn images(tool: &str, text: &str, structured: &Json) -> Vec<Named> {
    if tool != PUBLISH && !makes_images(tool) {
        return Vec::new();
    }
    let result = match structured.value() {
        Value::Null => serde_json::from_str::<Json>(text)
            .unwrap_or_default()
            .value(),
        structured => structured,
    };
    match tool {
        PUBLISH => {
            let attachments = result["attachments"].as_array().into_iter().flatten();
            attachments.flat_map(attached).collect()
        }
        _ => {
            let mut found = Vec::new();
            find_paths(&result, &mut found, &mut HashSet::new());
            found
        }
    }
}

fn attached(attachment: &Value) -> Vec<Named> {
    let text = |value: &Value| {
        let text = value.as_str().map(str::trim).unwrap_or_default();
        (!text.is_empty()).then(|| text.to_owned())
    };
    let title = text(&attachment["title"]).or_else(|| text(&attachment["fileName"]));
    // The file is at one of these places. Comparisons have two.
    let places = [
        (attachment, ""),
        (&attachment["before"], ", before"),
        (&attachment["after"], ", after"),
        (&attachment["thumbnail"], ""),
    ];
    let files = places.into_iter().filter_map(|(place, which)| {
        let file = &place["file"];
        let path = text(&file["absolutePath"]).or_else(|| text(&place["sourcePath"]))?;
        let title = title.clone().unwrap_or_else(|| file_name(&path));
        let hash = file["contentHash"].as_str().unwrap_or_default();
        let hash = hash.strip_prefix("sha256:").unwrap_or(hash);
        let is_hash = hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit());
        is_image(&path).then(|| Named {
            name: format!("{title}{which}"),
            path,
            blob: is_hash.then(|| BlobId(hash.to_ascii_lowercase())),
        })
    });
    files.collect()
}

fn makes_images(tool: &str) -> bool {
    let tool = tool.to_ascii_lowercase();
    let makes = ["generat", "creat", "edit", "draw"];
    tool.contains("image") && makes.iter().any(|word| tool.contains(word))
}

fn find_paths<'a>(value: &'a Value, found: &mut Vec<Named>, known: &mut HashSet<&'a str>) {
    match value {
        _ if found.len() == MOST => {}
        Value::String(path) => {
            if !path.contains("://") && is_image(path) && known.insert(path) {
                found.push(Named {
                    name: file_name(path),
                    path: path.clone(),
                    blob: None,
                });
            }
        }
        Value::Array(values) => values.iter().for_each(|it| find_paths(it, found, known)),
        Value::Object(fields) => fields.values().for_each(|it| find_paths(it, found, known)),
        _ => {}
    }
}

/// The last part of a path from any system.
pub(crate) fn file_name(path: &str) -> String {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn show(tool: &str, text: &str, structured: Value) -> Vec<String> {
        let structured = serde_json::from_str(&structured.to_string()).unwrap();
        let images = images(tool, text, &structured).into_iter();
        let show = |it: Named| {
            let blob = it
                .blob
                .map_or(String::new(), |blob| format!(" {}", &blob.0[..4]));
            format!("{} = {}{blob}", it.name, it.path)
        };
        images.map(show).collect()
    }

    #[test]
    fn what_was_published_is_found() {
        let hash = "AB12".repeat(16);
        let file = |path: &str| json!({ "absolutePath": path, "contentHash": hash, "size": 3 });
        let result = json!({
            "version": 1,
            "message": "Look",
            "attachments": [
                { "kind": "image", "title": "Start page", "file": file(r"C:\a\1.png") },
                { "kind": "image", "title": " ", "fileName": "2.JPG", "file": file("/a/2.JPG") },
                {
                    "kind": "comparison", "title": "Menu",
                    "before": { "file": file("/a/3.png") },
                    "after": { "sourcePath": "/a/4.webp", "file": { "contentHash": "?" } },
                },
                { "kind": "link", "title": "A page", "thumbnail": { "file": file("/a/5.gif") } },
                { "kind": "document", "title": "Notes", "file": file("/a/notes.md") },
                { "kind": "video", "title": "Film", "file": file("/a/film.mp4") },
                { "kind": "pr", "title": "A change", "url": "https://example.com/1.png" },
                "something else",
            ],
        });
        let expected = [
            r"Start page = C:\a\1.png ab12",
            "2.JPG = /a/2.JPG ab12",
            "Menu, before = /a/3.png ab12",
            "Menu, after = /a/4.webp",
            "A page = /a/5.gif ab12",
        ];
        let text = result.to_string();
        assert_eq!(show(PUBLISH, &text, Value::Null), expected);
        assert_eq!(show(PUBLISH, "Done.", result.clone()), expected);
        // Another tool may only talk about them.
        assert!(show("view", &text, result).is_empty());
        for broken in ["", "It didn't work.", "[]", r#"{"attachments":7}"#] {
            assert!(show(PUBLISH, broken, Value::Null).is_empty(), "{broken}");
        }
    }

    #[test]
    fn made_images_are_found_wherever_they_are() {
        let result = json!({
            "image": { "path": r"D:\out\a cat.png", "id": "x.png/7" },
            "all": [r"D:\out\a cat.png", "/out/b.webp", "https://example.com/c.png", 4],
        });
        let expected = ["a cat.png = D:\\out\\a cat.png", "b.webp = /out/b.webp"];
        for tool in ["image_generation", "create-image", "editImage"] {
            let mut found = show(tool, "", result.clone());
            found.sort();
            assert_eq!(found, expected, "{tool}");
        }
        assert!(show("view_image", "", result).is_empty());
        let many: Vec<String> = (0..100_000).map(|it| format!("{it}.png")).collect();
        assert_eq!(show("create_image", "", json!(many)).len(), MOST);
    }
}
