//! The licences of everything that's built into a program.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    env,
    ffi::OsString,
    fmt::Write,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;

/// We use these under Apache's licence, and it's not in their packages. Somebody has looked at each
/// of them, and what they have from others is in the folder `licences`.
const UNDER_APACHE: [&str; 11] = [
    "accesskit",
    "accesskit_consumer",
    "accesskit_windows",
    "anes",
    "gpui-kit",
    "jni",
    "lyon_geom",
    "lyon_path",
    "mac",
    "profiling",
    "svg_fmt",
];

/// Where programs come from, and how they're built.
#[derive(Clone, Copy, Debug)]
pub struct Source<'a> {
    /// The `Cargo.toml` of the programs or of their workspace.
    pub manifest: &'a Path,
    /// The packages whose programs are shipped.
    pub programs: &'a [&'a str],
    /// Those that they're built with, besides the usual ones.
    pub features: &'a [&'a str],
    pub targets: &'a [&'a str],
}

/// Something in a program that Cargo knows nothing about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Library {
    /// With the version.
    pub name: String,
    /// Its short name, such as `Apache-2.0`.
    pub licence: String,
    /// Where to find it.
    pub address: String,
}

/// Returns a list of everything that's built into the programs, and then all licences and notices of
/// that, each text only once. What's only needed to build or to test them isn't in there.
///
/// Fails if there's something without a single text, so that nobody overlooks it. Then the text has
/// to be added to the folder `licences` of this crate, in a file with the name of the package. The
/// same goes for a package that has something from others in it, but not the licence of that.
pub fn licences(sources: &[Source]) -> Result<String, String> {
    licences_with(sources, &[])
}

/// The same for programs that also have these in them.
pub fn licences_with(sources: &[Source], libraries: &[Library]) -> Result<String, String> {
    // Every program in Rust has this one in it. Some of its parts need the text of Apache's licence.
    let mut parts = vec![Part {
        name: "The standard library of Rust".into(),
        about: "MIT OR Apache-2.0, https://github.com/rust-lang/rust".into(),
        texts: additions("rust")?.into_iter().chain(apache()?).collect(),
    }];
    let mut targets = sources.iter().flat_map(|source| source.targets);
    if targets.any(|target| target.contains("musl")) {
        parts.push(Part {
            name: "musl".into(),
            about: "MIT, https://musl.libc.org".into(),
            texts: additions("musl")?,
        });
    }
    let mut packages = BTreeMap::new();
    let all = sources.iter();
    let all = all.flat_map(|source| source.targets.iter().map(move |target| (source, target)));
    for (source, target) in all {
        let metadata = Metadata::read(source, target)?;
        let built = built(source, target)?;
        for package in metadata.built_in(source, &built)? {
            let name = package.full_name();
            if !packages.contains_key(&name) {
                packages.insert(name.clone(), package.part(name, &metadata.workspace_root)?);
            }
        }
    }
    parts.extend(packages.into_values());
    for library in libraries {
        parts.push(library.part()?);
    }

    let bare = parts.iter().filter(|part| part.texts.is_empty());
    let bare: Vec<_> = bare
        .map(|part| format!("{} ({})", part.name, part.about))
        .collect();
    if !bare.is_empty() {
        return Err(format!(
            "These have no licence file. Find their texts and put them into {}, in a file like \
             serde.txt for each of them:\n{}",
            folder_of_additions().display(),
            bare.join("\n")
        ));
    }
    Ok(show(&parts))
}

impl Library {
    fn part(&self) -> Result<Part, String> {
        // The part of its name that's also the name of its file.
        let short = self.name.split([':', ' ']).nth(1).unwrap_or(&self.name);
        let mut texts = additions(short)?;
        let is_known = !texts.is_empty();
        for licence in self.licence.split(" AND ") {
            match licence {
                "Apache-2.0" => texts.extend(apache()?),
                _ if is_known => {}
                // Each of the others has the names of its authors in it, so somebody has to find it.
                other => {
                    return Err(format!(
                        "{} is under {other}, and nobody has its text.",
                        self.name
                    ));
                }
            }
        }
        Ok(Part {
            name: self.name.clone(),
            about: format!("{}, {}", self.licence, self.address),
            texts,
        })
    }
}

/// The names and versions of all packages that Cargo builds for these programs. `cargo metadata`
/// also knows those that only tests and examples of the same workspace switch on.
fn built(source: &Source, target: &str) -> Result<HashSet<String>, String> {
    let mut arguments = vec!["tree", "--edges", "normal,build", "--prefix", "none"];
    arguments.extend(["--format", "{p}", "--target", target]);
    for program in source.programs {
        arguments.extend(["--package", program]);
    }
    let packages = cargo(&arguments, source)?;
    let packages = String::from_utf8_lossy(&packages);
    let packages = packages.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let (name, version) = (words.next()?, words.next()?);
        Some(format!("{name} {}", version.trim_start_matches('v')))
    });
    Ok(packages.collect())
}

/// Returns what Cargo says about the programs.
fn cargo(arguments: &[&str], source: &Source) -> Result<Vec<u8>, String> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let mut command = Command::new(cargo);
    command.args(arguments).arg("--locked");
    command.arg("--manifest-path").arg(source.manifest);
    if !source.features.is_empty() {
        command.args(["--features", &source.features.join(",")]);
    }
    let output = command.output();
    let output = output.map_err(|problem| format!("cargo wasn't started: {problem}"))?;
    if !output.status.success() {
        let errors = String::from_utf8_lossy(&output.stderr);
        let name = arguments[0];
        return Err(format!("cargo {name} has failed: {}", errors.trim()));
    }
    Ok(output.stdout)
}

/// Something that's built into a program.
struct Part {
    /// With the version.
    name: String,
    /// Which licences it has, and where to find it.
    about: String,
    texts: BTreeSet<String>,
}

fn show(parts: &[Part]) -> String {
    let mut shown = String::new();
    for part in parts {
        let _ = writeln!(shown, "- {}: {}", part.name, part.about);
    }
    // In the order in which they come up, with everything that each of them belongs to.
    let mut texts: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut places = HashMap::new();
    for part in parts {
        for text in &part.texts {
            let place = *places.entry(text).or_insert_with(|| {
                texts.push((text, Vec::new()));
                texts.len() - 1
            });
            texts[place].1.push(&part.name);
        }
    }
    let line = "=".repeat(80);
    for (text, names) in texts {
        let names = in_lines(&names);
        let _ = write!(shown, "\n{line}\nFor {names}:\n{line}\n\n{text}\n");
    }
    shown
}

/// Hundreds of packages can have the same text.
fn in_lines(names: &[&str]) -> String {
    let mut lines = vec![String::new()];
    for name in names {
        match lines.last_mut() {
            Some(line) if line.is_empty() => line.push_str(name),
            Some(line) if line.len() + name.len() < 92 => {
                line.push_str(", ");
                line.push_str(name);
            }
            _ => lines.push((*name).to_owned()),
        }
    }
    lines.join(",\n")
}

/// What `cargo metadata` says, as far as it's needed.
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
    workspace_root: PathBuf,
    resolve: Resolve,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    license: Option<String>,
    license_file: Option<PathBuf>,
    repository: Option<String>,
    manifest_path: PathBuf,
    /// `None` if it's only on this computer.
    source: Option<String>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    pkg: String,
    dep_kinds: Vec<DependencyKind>,
}

#[derive(Deserialize)]
struct DependencyKind {
    /// `None` for ordinary ones, otherwise `build` or `dev`.
    kind: Option<String>,
}

impl Metadata {
    fn read(source: &Source, target: &str) -> Result<Self, String> {
        let arguments = ["metadata", "--format-version", "1"];
        let platform = ["--filter-platform", target];
        let metadata = cargo(&[&arguments[..], &platform].concat(), source)?;
        serde_json::from_slice(&metadata)
            .map_err(|problem| format!("cargo metadata says something unexpected: {problem}"))
    }

    /// `built` is everything that's built at all.
    fn built_in(&self, source: &Source, built: &HashSet<String>) -> Result<Vec<&Package>, String> {
        let packages = self.packages.iter().map(|it| (&it.id, it));
        let packages: HashMap<_, _> = packages.collect();
        let nodes = self.resolve.nodes.iter().map(|it| (&it.id, &it.deps));
        let nodes: HashMap<_, _> = nodes.collect();
        let mut waiting = Vec::new();
        for name in source.programs {
            let is_it = |it: &&Package| it.name == *name && self.workspace_members.contains(&it.id);
            let program = self.packages.iter().find(is_it);
            waiting.push(program.ok_or_else(|| {
                format!("There's no package {name} in {}", source.manifest.display())
            })?);
        }
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        while let Some(package) = waiting.pop() {
            if !seen.insert(&package.id) {
                continue;
            }
            found.push(package);
            let dependencies = nodes.get(&package.id).into_iter().copied().flatten();
            for dependency in dependencies {
                let other = packages.get(&dependency.pkg).copied();
                let other = other.filter(|it| it.is_built_in(&dependency.dep_kinds));
                waiting.extend(other.filter(|it| built.contains(&it.full_name())));
            }
        }
        Ok(found)
    }
}

impl Package {
    fn full_name(&self) -> String {
        format!("{} {}", self.name, self.version)
    }

    /// Whether it becomes a part of whatever depends on it in these ways.
    fn is_built_in(&self, kinds: &[DependencyKind]) -> bool {
        let mut own = self.targets.iter().flat_map(|target| &target.kind);
        // Those only run while the program is built.
        let is_macro = own.any(|kind| kind == "proc-macro");
        let mut kinds = kinds.iter().map(|it| it.kind.as_deref());
        // Such as `openssl-src`: a build script compiles what's in there.
        let is_source = |kind| kind == Some("build") && self.name.ends_with("-src");
        !is_macro && kinds.any(|kind| kind.is_none() || is_source(kind))
    }

    fn part(&self, name: String, root: &Path) -> Result<Part, String> {
        let failed = |problem: io::Error| format!("{name}: {problem}");
        let folder = self.manifest_path.parent().unwrap_or(Path::new(""));
        let mut texts = additions(&self.name)?;
        if UNDER_APACHE.contains(&&*self.name) {
            texts.extend(apache()?);
        }
        find_texts(folder, true, &mut texts).map_err(failed)?;
        if let Some(file) = &self.license_file {
            texts.extend(read(&folder.join(file)).map_err(failed)?);
        }
        if texts.is_empty() && self.source.is_none() {
            // Those of a workspace have their licence at its top. Below that can be what earlier builds
            // have made, also the very list that this is for. With each build, it would get longer.
            find_texts(root, false, &mut texts).map_err(failed)?;
        }
        let place = match self.source {
            Some(_) => format!("https://crates.io/crates/{}/{}", self.name, self.version),
            None => self.repository.clone().unwrap_or_default(),
        };
        let licence = self.license.as_deref().unwrap_or("see below");
        Ok(Part {
            name,
            about: format!("{licence}, {place}"),
            texts,
        })
    }
}

/// Looks for licences and notices in a folder, and maybe in everything below it. If a package has
/// something from others in it, their licence is mostly there, too.
fn find_texts(folder: &Path, goes_deeper: bool, texts: &mut BTreeSet<String>) -> io::Result<()> {
    let lower = |path: &Path| {
        let name = path.file_name().unwrap_or_default();
        name.to_string_lossy().to_lowercase()
    };
    let is_for_licences = ["licenses", "licences"].contains(&&*lower(folder));
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let name = lower(&path);
        if path.is_dir() {
            // Another package, or something that doesn't belong to this one.
            let is_foreign = path.join("Cargo.toml").exists()
                || [".git", "node_modules", "target"].contains(&&*name);
            if goes_deeper && !is_foreign {
                find_texts(&path, goes_deeper, texts)?;
            }
        } else if (is_for_licences || is_name_of_text(&name)) && !is_name_of_code(&name) {
            texts.extend(read(&path)?);
        }
    }
    Ok(())
}

fn is_name_of_text(name: &str) -> bool {
    ["license", "licence", "notice", "copying", "copyright"]
        .iter()
        .any(|part| name.contains(part))
}

fn is_name_of_code(name: &str) -> bool {
    const ENDINGS: &str = "rs c h cc cpp hpp m mm s go java js mjs ts py rb pl sh ps1 json toml yml \
                           yaml lock png svg";
    let ending = name.rsplit_once('.').map(|(_, ending)| ending);
    ending.is_some_and(|ending| ENDINGS.split_whitespace().any(|code| code == ending))
}

/// Without what makes no difference: how lines end, and empty ones around it. `None` if there's
/// nothing in it.
fn read(file: &Path) -> io::Result<Option<String>> {
    let text = fs::read(file)?;
    let text = String::from_utf8_lossy(&text);
    let lines: Vec<_> = text.lines().map(str::trim_end).collect();
    let text = lines.join("\n");
    let text = text.trim_start_matches(['\u{feff}', '\n']).trim_end();
    Ok(Some(text.to_owned()).filter(|text| !text.is_empty()))
}

fn apache() -> Result<Option<String>, String> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../LICENSE-APACHE");
    read(&file).map_err(|problem| format!("{}: {problem}", file.display()))
}

fn folder_of_additions() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("licences")
}

/// What we have found out ourselves about a package.
fn additions(name: &str) -> Result<BTreeSet<String>, String> {
    let file = folder_of_additions().join(format!("{name}.txt"));
    match read(&file) {
        Ok(text) => Ok(text.into_iter().collect()),
        Err(problem) if problem.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(problem) => Err(format!("{}: {problem}", file.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(folder: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = folder.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    fn package(name: &str, more: &str) -> String {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"1.2.3\"\nedition = \"2024\"\nlicense = \"MIT\"\n{more}"
        )
    }

    #[test]
    fn only_what_is_built_in_counts() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let names = [
            "app",
            "used",
            "deeper",
            "c-src",
            "builds",
            "tests",
            "makes",
            "other-system",
        ];
        let members = names.map(|name| format!("\"{name}\"")).join(", ");
        let workspace = format!("[workspace]\nresolver = \"3\"\nmembers = [{members}]\n");
        write(folder, &[("Cargo.toml", &workspace)]);
        for name in names {
            let more = match name {
                "app" => {
                    "[dependencies]\nused = { path = \"../used\" }\nmakes = { path = \"../makes\" }\n\
                     [build-dependencies]\nbuilds = { path = \"../builds\" }\nc-src = { path = \"../c-src\" }\n\
                     [dev-dependencies]\ntests = { path = \"../tests\" }\n\
                     [target.'cfg(target_os = \"haiku\")'.dependencies]\nother-system = { path = \"../other-system\" }\n"
                }
                "used" => "[dependencies]\ndeeper = { path = \"../deeper\" }\n",
                "makes" => "[lib]\nproc-macro = true\n",
                _ => "",
            };
            write(
                &folder.join(name),
                &[("Cargo.toml", &package(name, more)), ("src/lib.rs", "")],
            );
        }
        let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut lock = Command::new(cargo);
        lock.args(["generate-lockfile", "--offline"])
            .current_dir(folder);
        assert!(lock.status().unwrap().success());

        let source = Source {
            manifest: &folder.join("Cargo.toml"),
            programs: &["app"],
            features: &[],
            targets: &["x86_64-unknown-linux-gnu"],
        };
        // Nobody has a text yet. The other packages aren't in the program, so they don't matter.
        let problem = licences(&[source]).unwrap_err();
        let missing: Vec<_> = problem.lines().skip(1).collect();
        assert_eq!(
            missing,
            [
                "app 1.2.3 (MIT, )",
                "c-src 1.2.3 (MIT, )",
                "deeper 1.2.3 (MIT, )",
                "used 1.2.3 (MIT, )"
            ]
        );

        write(
            folder,
            &[
                ("LICENSE", "for the whole workspace"),
                ("phone/build/licences.txt", "from an earlier build"),
                ("used/LICENSE-MIT", "\r\nthe same text  \r\n\r\nby a\r\n"),
                ("used/vendor/zlib/NOTICE.txt", "a notice"),
                ("used/src/licenses/BSD.txt", "text in a folder"),
                ("used/src/license.rs", "fn code() {}"),
                ("used/README.md", "no licence"),
                ("deeper/COPYING", "the same text\n\nby a"),
                ("tests/LICENSE", "only for tests"),
            ],
        );
        let text = licences(&[source]).unwrap();
        for (names, licence) in [
            ("app 1.2.3, c-src 1.2.3", "for the whole workspace"),
            ("deeper 1.2.3, used 1.2.3", "the same text\n\nby a"),
            ("used 1.2.3", "a notice"),
            ("used 1.2.3", "text in a folder"),
        ] {
            let line = "=".repeat(80);
            let expected = format!("\n{line}\nFor {names}:\n{line}\n\n{licence}\n");
            assert_eq!(text.matches(&expected).count(), 1, "{names}:\n{text}");
        }
        for other in [
            "fn code",
            "no licence",
            "only for tests",
            "from an earlier build",
            "other-system",
            "makes",
            "musl",
        ] {
            assert!(!text.contains(other), "{other}:\n{text}");
        }
        assert!(text.contains("The Rust Standard Library is licensed under"));

        let problem = licences(&[Source {
            programs: &["nobody"],
            ..source
        }]);
        assert!(problem.unwrap_err().contains("nobody"));
    }

    #[test]
    fn long_lists_get_several_lines() {
        let names: Vec<_> = (100..130)
            .map(|number| format!("package-{number}"))
            .collect();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let lines = in_lines(&names);
        assert!(
            lines
                .lines()
                .all(|line| (80..100).contains(&line.len()) || line.ends_with("129"))
        );
        assert_eq!(lines.replace(",\n", ", "), names.join(", "));
    }
}
