use std::path::{Path, PathBuf};
use std::{fs, io};

use serde_json::{Value, json};

use crate::convo::ToolCall;

#[derive(Clone)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

pub fn specs() -> Vec<ToolSpec> {
    let name = json!({"type": "string", "description": "File name without a folder"});
    vec![
        ToolSpec {
            name: "read",
            description: "Returns the text of a file in the task folder.",
            parameters: json!({
                "type": "object",
                "properties": {"name": name.clone()},
                "required": ["name"],
                "additionalProperties": false,
            }),
        },
        ToolSpec {
            name: "write",
            description: "Creates or replaces a text file in the task folder.",
            parameters: json!({
                "type": "object",
                "properties": {"name": name, "text": {"type": "string"}},
                "required": ["name", "text"],
                "additionalProperties": false,
            }),
        },
    ]
}

/// Runs tool calls inside one folder.
pub struct Tools {
    root: PathBuf,
}

impl Tools {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn run(&self, call: &ToolCall) -> Result<String, String> {
        let arguments: Value = serde_json::from_str(&call.arguments)
            .map_err(|error| format!("Error: the arguments aren't valid JSON: {error}"))?;
        let path = self.path(&arguments["name"])?;
        match call.name.as_str() {
            "read" => fs::read_to_string(path).map_err(|error| format!("Error: {error}")),
            "write" => {
                let text = arguments["text"]
                    .as_str()
                    .ok_or("Error: \"text\" is missing")?;
                fs::write(path, text).map_err(|error| format!("Error: {error}"))?;
                Ok("Saved.".to_owned())
            }
            other => Err(format!("Error: there is no tool called {other}")),
        }
    }

    fn path(&self, name: &Value) -> Result<PathBuf, String> {
        let plain = |name: &&str| {
            !name.is_empty()
                && !name.starts_with('.')
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        };
        name.as_str()
            .filter(plain)
            .map(|name| self.root.join(name))
            .ok_or_else(|| "Error: \"name\" must be a plain file name".to_owned())
    }
}

/// A task that needs one tool call after another: each file names the next, and the names are
/// random, so no step can be guessed or done in parallel.
pub struct Chain {
    pub prompt: String,
    pub answer: u64,
}

pub fn lay_out_chain(root: &Path, files: usize, seed: u64) -> io::Result<Chain> {
    // SplitMix64. Simpler generators gave tasks with similar seeds the same file names.
    let mut state = seed;
    let mut random = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = state;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    };
    let names: Vec<String> = (0..files)
        .map(|_| format!("{:08x}.txt", random() as u32))
        .collect();
    let mut answer = 0;
    for (at, name) in names.iter().enumerate() {
        let value = random() % 90 + 10;
        answer += value;
        let next = match names.get(at + 1) {
            Some(next) => format!("Next file: {next}"),
            None => "This is the last file.".to_owned(),
        };
        fs::write(root.join(name), format!("Value: {value}\n{next}\n"))?;
    }
    Ok(Chain {
        prompt: format!(
            "Start with the file {}. Each file holds a value and names the next file. Follow them \
             to the last one. Then write the sum of all values, and nothing else, to answer.txt \
             and reply with the sum.",
            names[0]
        ),
        answer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_with_similar_seeds_share_no_file_names() {
        let root = std::env::temp_dir().join(format!("sepulkit-chain-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let run = 1_798_215_432_364;
        for number in 0..8_u64 {
            lay_out_chain(&root, 4, run ^ (number << 48)).unwrap();
        }
        assert_eq!(fs::read_dir(&root).unwrap().count(), 32);
        fs::remove_dir_all(&root).unwrap();
    }
}
