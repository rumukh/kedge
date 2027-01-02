//! What a build or a package manager makes again. It can be huge, and whoever deletes it often needs the
//! space, so it isn't kept.

use std::{ffi::OsString, fs, io::Read, path::Path};

/// Cargo, pytest, uv and many others put it into their folders, for whoever makes a backup.
/// See <https://bford.info/cachedir/>.
const TAG: &str = "CACHEDIR.TAG";
const SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// Only programs use these names.
const NAMES: &str = "node_modules __pycache__ .vs cmake-build-debug cmake-build-release .next .nuxt .output \
     .turbo .parcel-cache .angular .svelte-kit .vite .astro .docusaurus .dart_tool .pytest_cache \
     .mypy_cache .ruff_cache .tox .nox .eggs .nyc_output .stack-work dist-newstyle zig-cache .zig-cache \
     elm-stuff bower_components deriveddata .terraform";

/// Anything can have one of these, and somebody's home has settings in `.gradle`. So git has to ignore it, and
/// one of those files has to be next to it. With a dot, that's only the end of its name.
const USUAL: &str = "target dist build out bin obj debug release x64 coverage test-results playwright-report _build \
     pods .gradle";
const NEXT_TO: &str = "cargo.toml package.json tsconfig.json pyproject.toml setup.py go.mod pom.xml build.gradle \
     build.gradle.kts cmakelists.txt makefile meson.build mix.exs dune-project podfile pubspec.yaml .csproj \
     .fsproj .vbproj .vcxproj .sln .slnx";

/// What's in an environment of Python. Some people have it right in their project.
const ENVIRONMENT: &str =
    "pyvenv.cfg bin scripts lib lib64 include share etc man .gitignore .lock cachedir.tag";

fn has(names: &str, name: &str) -> bool {
    names.split_whitespace().any(|it| it == name)
}

/// Whether a command names a folder that only programs use, for example to clean up.
pub fn are_named_in(text: &str) -> bool {
    let is_end = |it: char| it.is_whitespace() || "/\\\"'`;,()[]{}*=|&<>".contains(it);
    let mut words = text.split(is_end);
    words.any(|word| has(NAMES, &word.to_lowercase()))
}

/// Whether everything in a folder is like that. `names` are those of what's in it. `is_ignored`: git doesn't want to
/// know it.
pub fn is_built(folder: &Path, names: &[OsString], is_ignored: bool) -> bool {
    let small = |name: &OsString| name.to_string_lossy().to_lowercase();
    let name = folder
        .file_name()
        .map(|it| it.to_string_lossy().to_lowercase());
    let name = name.unwrap_or_default();
    let is_in = |name: &str| names.iter().any(|it| it == name);
    has(NAMES, &name)
        || is_in(TAG) && is_tag(&folder.join(TAG))
        || is_in("pyvenv.cfg") && names.iter().all(|it| has(ENVIRONMENT, &small(it)))
        || is_ignored && has(USUAL, &name) && is_next_to_build(folder)
}

fn is_tag(file: &Path) -> bool {
    let mut start = [0; SIGNATURE.len()];
    // It could also be a named pipe, and opening one waits for someone to write to it.
    let is_file = fs::symlink_metadata(file).is_ok_and(|it| it.is_file());
    let mut read = || fs::File::open(file)?.read_exact(&mut start);
    is_file && read().is_ok() && start == SIGNATURE
}

fn is_next_to_build(folder: &Path) -> bool {
    let around = folder.parent().map(fs::read_dir).into_iter().flatten();
    around.flatten().flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let mut files = NEXT_TO.split_whitespace();
        files.any(|file| name == file || file.starts_with('.') && name.ends_with(file))
    })
}
