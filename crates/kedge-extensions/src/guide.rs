//! Everything that an agent needs to write a good extension at the first try. It only gets this when
//! it asks for it, so it costs nothing in all other sessions.

use std::path::{Path, PathBuf};

use crate::TYPES;

const GUIDE: &str = include_str!("../api/guide.md");

/// The first ones are in the guide itself.
const EXAMPLES: [(&str, &str); 4] = [
    ("todo", include_str!("../api/examples/todo.ts")),
    ("dots", include_str!("../api/examples/dots.ts")),
    ("checks", include_str!("../api/examples/checks.ts")),
    ("night", include_str!("../api/examples/night.ts")),
];

/// Where the files of extensions go that an agent works on. They live as long as the session.
pub fn folder(scratch: &Path) -> PathBuf {
    scratch.join("extensions")
}

pub fn text(scratch: &Path) -> String {
    let file = folder(scratch).join("todo.ts");
    let guide = GUIDE.replace("\r\n", "\n");
    let guide = guide.replace("{folder}", &file.display().to_string());
    let examples = EXAMPLES[..2].iter().map(|(name, example)| {
        let example = example.replace("\r\n", "\n");
        format!(
            "\n\n## An example: {name}\n\n```ts\n{}\n```",
            example.trim_end()
        )
    });
    // What comes last has the most weight. Some models would think for minutes now, because the user has
    // chosen that for other tasks, and because the examples look as if everything had to be right at once.
    format!(
        "{}\n\n## The types\n\n```ts\n{}\n```{}\n\nNow write the smallest version that does what the user has asked for \
         straight into the file, and publish it. Don't think it through first.",
        guide.trim_end(),
        TYPES.replace("\r\n", "\n").trim_end(),
        examples.collect::<String>()
    )
}

pub fn example(name: &str) -> Option<String> {
    let (_, example) = EXAMPLES.iter().find(|(known, _)| *known == name)?;
    Some(example.replace("\r\n", "\n"))
}

pub fn examples() -> Vec<&'static str> {
    EXAMPLES.iter().map(|(name, _)| *name).collect()
}
