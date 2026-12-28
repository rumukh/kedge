//! Everything that belongs to a version of Kedge, built from this code.
//!
//! This is the one place that knows that. `kedge handover` uses it, and so do the releases.

use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::Deserialize;

use crate::{fill_tools, this_computer};

/// The profile for versions that somebody only uses on their own computer. It's fast enough for
/// every day, and quickly built again after a change.
pub const FOR_THIS_COMPUTER: &str = "handover";

/// How to build a version.
#[derive(Clone, Debug)]
pub struct Build<'a> {
    /// The system that it's for. This computer if there's none.
    pub target: Option<&'a str>,
    /// The profile of Cargo.
    pub profile: &'a str,
    pub has_desktop: bool,
    /// Exactly what's in `Cargo.lock`.
    pub is_locked: bool,
}

/// Where each file is, by its name in the folder of the version. All of them use `/`.
pub type Files = BTreeMap<String, PathBuf>;

/// The programs of the first workspace, by their packages.
const PROGRAMS: [(&str, &str); 4] = [
    ("kedge-cli", "kedge"),
    ("kedge-engine", "kedge-engine"),
    ("kedge-host", "kedge-host"),
    ("kedge-supervisor", "kedge-supervisor"),
];
const DESKTOP: &str = "kedge-desktop";
const BUILDER: &str = "kedge-builder";

/// These start the version that counts, and stay where they are for ever.
const LAUNCHERS: &str = "kedge-launcher";
const LAUNCHER: &str = "kedge-launcher";
const WINDOW_LAUNCHER: &str = "kedge-launcher-window";

impl Build<'_> {
    /// Builds everything. What Cargo says goes to the standard error output.
    pub fn run(&self) -> Result<Files, String> {
        let root = root();
        let target = self.target.or(this_computer());
        let target = target.ok_or("Kedge has no programs for this kind of computer.")?;
        let is_for_windows = target.contains("windows");
        let suffix = if is_for_windows { ".exe" } else { "" };

        let mut packages = PROGRAMS.map(|(package, _)| package).to_vec();
        packages.push(LAUNCHERS);
        packages.extend(self.has_desktop.then_some(DESKTOP));
        let built = self.cargo(&root.join("Cargo.toml"), &packages)?;
        let builder = root.join("crates/kedge-builder/Cargo.toml");
        let builder = self.cargo(&builder, &[BUILDER])?;

        let mut files = Files::new();
        let mut add = |name: String, from: &BTreeMap<String, PathBuf>, program: &str| {
            let path = from.get(program);
            let path = path.ok_or_else(|| format!("Cargo hasn't made the program {program}."))?;
            files.insert(name, path.clone());
            Ok::<_, String>(())
        };
        for (_, program) in PROGRAMS {
            add(format!("{program}{suffix}"), &built, program)?;
        }
        add(format!("{BUILDER}{suffix}"), &builder, BUILDER)?;
        add(format!("bin/kedge{suffix}"), &built, LAUNCHER)?;
        if self.has_desktop {
            add(format!("{DESKTOP}{suffix}"), &built, DESKTOP)?;
            add(format!("bin/{DESKTOP}{suffix}"), &built, WINDOW_LAUNCHER)?;
        }
        if !is_for_windows {
            // The systems that can start it with the computer need a path that stays.
            add("bin/kedge-supervisor".into(), &built, LAUNCHER)?;
        }

        let any = built.values().next().ok_or("There are no programs.")?;
        let tools = any.with_file_name(format!("tools-{target}"));
        fill_tools(target, &tools)?;
        let entries = tools.read_dir().map_err(|problem| problem.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|problem| problem.to_string())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            files.insert(format!("tools/{name}"), entry.path());
        }
        Ok(files)
    }

    /// Returns the programs by their names.
    fn cargo(
        &self,
        manifest: &Path,
        packages: &[&str],
    ) -> Result<BTreeMap<String, PathBuf>, String> {
        let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut command = Command::new(cargo);
        command.args(["build", "--profile", self.profile, "--manifest-path"]);
        command.arg(manifest);
        command.arg("--message-format=json-render-diagnostics");
        for package in packages {
            command.args(["--package", package]);
        }
        command.args(self.is_locked.then_some("--locked"));
        if let Some(target) = self.target {
            command.args(["--target", target]);
        }
        command.stdin(Stdio::null()).stderr(Stdio::inherit());
        let output = command.output();
        let output = output.map_err(|problem| format!("Cargo doesn't start: {problem}"))?;
        if !output.status.success() {
            return Err(format!("{} can't be built.", packages.join(", ")));
        }
        #[derive(Deserialize)]
        struct Message {
            executable: Option<PathBuf>,
            target: Option<Target>,
        }
        #[derive(Deserialize)]
        struct Target {
            name: String,
        }
        let messages = output.stdout.split(|byte| *byte == b'\n');
        let messages = messages.filter_map(|line| serde_json::from_slice::<Message>(line).ok());
        let programs = messages.filter_map(|it| Some((it.target?.name, it.executable?)));
        Ok(programs.collect())
    }
}

/// The folder with all of Kedge's code.
fn root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2);
    root.unwrap_or(Path::new(".")).to_owned()
}
