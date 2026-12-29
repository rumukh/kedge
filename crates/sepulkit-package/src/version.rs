//! Everything that belongs to a version of Sepulkit, built from this code.
//!
//! This is the one place that knows that. `sepulkit handover` uses it, and so do the releases.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::Deserialize;

use crate::{Source, fill_tools, licences, this_computer};

/// The profile for versions that somebody only uses on their own computer. It's fast enough for
/// every day, and quickly built again after a change.
pub const FOR_THIS_COMPUTER: &str = "handover";

const STATIC_RUNTIME: &str =
    "target.'cfg(target_env = \"msvc\")'.rustflags = ['-Ctarget-feature=+crt-static']";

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
    ("sepulkit-cli", "sepulkit"),
    ("sepulkit-engine", "sepulkit-engine"),
    ("sepulkit-host", "sepulkit-host"),
    ("sepulkit-supervisor", "sepulkit-supervisor"),
];
const DESKTOP: &str = "sepulkit-desktop";
const BUILDER: &str = "sepulkit-builder";

/// These start the version that counts, and stay where they are for ever.
const LAUNCHERS: &str = "sepulkit-launcher";
const LAUNCHER: &str = "sepulkit-launcher";
const WINDOW_LAUNCHER: &str = "sepulkit-launcher-window";

impl Build<'_> {
    /// Builds everything. What Cargo says goes to the standard error output.
    pub fn run(&self) -> Result<Files, String> {
        let target = self.target.or(this_computer());
        let target = target.ok_or("Sepulkit has no programs for this kind of computer.")?;
        let is_for_windows = target.contains("windows");
        let suffix = if is_for_windows { ".exe" } else { "" };

        let [sepulkit, builder] = manifests();
        self.forget_other_copies("sepulkit", &sepulkit)?;
        self.forget_other_copies("sepulkit-builder", &builder)?;
        let built = self.build(&sepulkit, &packages(self.has_desktop))?;
        let builder = self.build(&builder, &[BUILDER])?;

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
        add(format!("bin/sepulkit{suffix}"), &built, LAUNCHER)?;
        if self.has_desktop {
            add(format!("{DESKTOP}{suffix}"), &built, DESKTOP)?;
            add(format!("bin/{DESKTOP}{suffix}"), &built, WINDOW_LAUNCHER)?;
        }
        // Whatever starts Sepulkit with the computer needs a path that stays. On Windows, a program for
        // terminals would open one.
        let launcher = if is_for_windows {
            WINDOW_LAUNCHER
        } else {
            LAUNCHER
        };
        add(format!("bin/sepulkit-supervisor{suffix}"), &built, launcher)?;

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

    /// Several copies of the code can share a build folder, so that they don't build all the crates
    /// of others again. But Cargo doesn't see when another copy was the last one that has built
    /// there: what it finds counts if it's newer than the files here. So everything that comes from
    /// Sepulkit's own code has to go then.
    fn forget_other_copies(&self, workspace: &str, manifest: &Path) -> Result<(), String> {
        #[derive(Deserialize)]
        struct Metadata {
            packages: Vec<Package>,
            target_directory: PathBuf,
        }
        #[derive(Deserialize)]
        struct Package {
            name: String,
        }
        let about = ["metadata", "--no-deps", "--format-version", "1"];
        let about = cargo(&about, manifest)?;
        let about: Metadata =
            serde_json::from_slice(&about).map_err(|problem| problem.to_string())?;
        if about.target_directory.starts_with(root()) {
            return Ok(());
        }
        let folder = about.target_directory.join(self.target.unwrap_or_default());
        let last = folder.join(format!(".{workspace}-{}", self.profile));
        let now = manifest.to_string_lossy();
        if fs::read_to_string(&last).is_ok_and(|last| last == now) {
            return Ok(());
        }
        let mut arguments = vec!["clean", "--quiet", "--profile", self.profile];
        for package in &about.packages {
            arguments.extend(["--package", &package.name]);
        }
        if let Some(target) = self.target {
            arguments.extend(["--target", target]);
        }
        cargo(&arguments, manifest)?;
        fs::create_dir_all(&folder)
            .and_then(|()| fs::write(&last, now.as_bytes()))
            .map_err(|problem| format!("{}: {problem}", last.display()))
    }

    /// Returns the programs by their names.
    fn build(
        &self,
        manifest: &Path,
        packages: &[&str],
    ) -> Result<BTreeMap<String, PathBuf>, String> {
        let mut arguments = vec!["build", "--profile", self.profile];
        arguments.push("--message-format=json-render-diagnostics");
        for package in packages {
            arguments.extend(["--package", package]);
        }
        arguments.extend(self.is_locked.then_some("--locked"));
        if let Some(target) = self.target {
            arguments.extend(["--target", target]);
            // Otherwise it would need a library that Windows doesn't have.
            let is_for_others = target.ends_with("windows-msvc");
            arguments.extend(
                is_for_others
                    .then_some(["--config", STATIC_RUNTIME])
                    .iter()
                    .flatten(),
            );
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
        let messages = cargo(&arguments, manifest)?;
        let messages = messages.split(|byte| *byte == b'\n');
        let messages = messages.filter_map(|line| serde_json::from_slice::<Message>(line).ok());
        let programs = messages.filter_map(|it| Some((it.target?.name, it.executable?)));
        Ok(programs.collect())
    }
}

/// The licences of everything that's built into the programs of a version for this system.
pub fn licences_of_sepulkit(target: &str, has_desktop: bool) -> Result<String, String> {
    let [sepulkit, builder] = manifests();
    let packages = packages(has_desktop);
    let targets = [target];
    let source = |manifest, programs| Source {
        manifest,
        programs,
        features: &[],
        targets: &targets,
    };
    licences(&[source(&sepulkit, &packages), source(&builder, &[BUILDER])])
}

/// The packages of the first workspace that have programs.
fn packages(has_desktop: bool) -> Vec<&'static str> {
    let programs = PROGRAMS.iter().map(|(package, _)| *package);
    let more = has_desktop.then_some(DESKTOP);
    programs.chain([LAUNCHERS]).chain(more).collect()
}

/// Of the two workspaces.
fn manifests() -> [PathBuf; 2] {
    let root = root();
    ["Cargo.toml", "crates/sepulkit-builder/Cargo.toml"].map(|manifest| root.join(manifest))
}

/// Returns what Cargo has printed. What it says about its work goes to the standard error output.
fn cargo(arguments: &[&str], manifest: &Path) -> Result<Vec<u8>, String> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command.args(arguments).arg("--manifest-path").arg(manifest);
    command.stdin(Stdio::null()).stderr(Stdio::inherit());
    let output = command.output();
    let output = output.map_err(|problem| format!("Cargo doesn't start: {problem}"))?;
    match output.status.success() {
        true => Ok(output.stdout),
        false => Err(format!("`cargo {}` has failed.", arguments[0])),
    }
}

/// The folder with all of Sepulkit's code.
pub fn root() -> PathBuf {
    // This program may come from another copy of the code that shares the build folder. Cargo says
    // which copy it's about when it starts it.
    let now = env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let is_own = |folder: &PathBuf| folder.ends_with("crates/sepulkit-package");
    let own = now.filter(is_own);
    let own = own.unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    let root = own.ancestors().nth(2);
    root.unwrap_or(Path::new(".")).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without that, there can't be a release.
    #[test]
    fn everything_in_sepulkit_has_a_licence() {
        for (target, has_desktop) in [
            ("x86_64-pc-windows-msvc", true),
            ("x86_64-unknown-linux-gnu", false),
        ] {
            let all = licences_of_sepulkit(target, has_desktop).unwrap();
            // The app is only in one of them, and an encoder for pictures only in a test.
            assert_eq!(all.contains("- gpui-kit "), has_desktop);
            assert!(all.contains("- tsrs_compiler ") && !all.contains("- rav1e "));
        }
    }
}
