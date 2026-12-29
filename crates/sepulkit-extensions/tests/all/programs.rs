//! Sepulkit's own programs for extensions, for tests.

use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
};

use sepulkit_extensions::Programs;

/// Builds them, unless `SEPULKIT_ENGINE` and `SEPULKIT_BUILDER` say where they are. The builder has a
/// workspace of its own, so building all of Sepulkit doesn't build it. The first time, that takes a few
/// minutes.
pub fn programs() -> Programs {
    static PROGRAMS: LazyLock<Programs> = LazyLock::new(|| Programs {
        engine: find("SEPULKIT_ENGINE", "sepulkit-engine"),
        builder: find("SEPULKIT_BUILDER", "sepulkit-builder"),
        app: None,
    });
    PROGRAMS.clone()
}

fn find(variable: &str, name: &str) -> PathBuf {
    if let Some(program) = env::var_os(variable) {
        return program.into();
    }
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let output = Command::new(env!("CARGO"))
        .args(["build", "--quiet", "--locked", "--bin", name])
        .arg("--message-format=json-render-diagnostics")
        .current_dir(crates.join(name))
        .stderr(Stdio::inherit())
        .output()
        .unwrap();
    assert!(output.status.success(), "{name} can't be built");
    let messages = String::from_utf8(output.stdout).unwrap();
    let mut programs = messages.lines().filter_map(|line| {
        let message: serde_json::Value = serde_json::from_str(line).ok()?;
        Some(PathBuf::from(message["executable"].as_str()?))
    });
    let is_it = |program: &PathBuf| program.file_stem().is_some_and(|stem| stem == name);
    programs.find(is_it).unwrap()
}
