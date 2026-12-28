//! Kedge's own programs for extensions, for tests.

use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
};

use kedge_extensions::Programs;

/// Builds them, unless `KEDGE_ENGINE` and `KEDGE_BUILDER` say where they are. The builder has a
/// workspace of its own, so building all of Kedge doesn't build it. The first time, that takes a few
/// minutes.
pub fn programs() -> Programs {
    static PROGRAMS: LazyLock<Programs> = LazyLock::new(|| Programs {
        engine: find("KEDGE_ENGINE", "kedge-engine"),
        builder: find("KEDGE_BUILDER", "kedge-builder"),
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
