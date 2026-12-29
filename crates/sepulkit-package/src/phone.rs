//! The app for Android. Gradle builds it, and only its licences come from here: Gradle doesn't know
//! what's in the half in Rust, and Cargo knows nothing about the one in Kotlin.

use std::{fs, path::Path};

use serde::Deserialize;

use crate::{
    licences::{Library, Source, licences_with},
    version::root,
};

const PACKAGE: &str = "sepulkit-mobile";

/// The processor doesn't matter: each of them gets the same packages.
const TARGET: &str = "aarch64-linux-android";

/// The licences of everything in the app. `libraries` is what Gradle's plugin Licensee says about the
/// half in Kotlin, a file called `artifacts.json`.
pub fn licences_of_phone(libraries: &Path) -> Result<String, String> {
    let failed = |problem: String| format!("{}: {problem}", libraries.display());
    let text = fs::read(libraries).map_err(|problem| failed(problem.to_string()))?;
    let artifacts: Vec<Artifact> =
        serde_json::from_slice(&text).map_err(|problem| failed(problem.to_string()))?;
    let libraries: Vec<_> = artifacts.into_iter().map(Library::from).collect();
    let source = Source {
        manifest: &root().join("Cargo.toml"),
        programs: &[PACKAGE],
        features: &[],
        targets: &[TARGET],
    };
    licences_with(&[source], &libraries)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Artifact {
    group_id: String,
    artifact_id: String,
    version: String,
    #[serde(default)]
    spdx_licenses: Vec<Licence>,
    #[serde(default)]
    unknown_licenses: Vec<Licence>,
    scm: Option<Place>,
}

#[derive(Deserialize)]
struct Licence {
    /// `None` if it's one that nobody knows.
    identifier: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct Place {
    url: String,
}

impl From<Artifact> for Library {
    fn from(artifact: Artifact) -> Self {
        let Artifact {
            group_id,
            artifact_id,
            version,
            ..
        } = artifact;
        let licences = artifact.spdx_licenses.into_iter();
        let licences = licences.chain(artifact.unknown_licenses);
        let licences = licences.map(|it| it.identifier.or(it.name).unwrap_or_default());
        let place = artifact.scm.map(|place| place.url);
        Self {
            address: place.unwrap_or_else(|| {
                format!("https://central.sonatype.com/artifact/{group_id}/{artifact_id}")
            }),
            name: format!("{group_id}:{artifact_id} {version}"),
            licence: licences.collect::<Vec<_>>().join(" AND "),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Without that, nobody may get the app.
    #[test]
    fn everything_in_the_app_has_a_licence() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("artifacts.json");
        let library = |name: &str, licences: &[&str]| {
            let licences = licences.iter();
            let licences = licences.map(|it| json!({ "identifier": it, "name": it, "url": "" }));
            json!({
                "groupId": "org.example",
                "artifactId": name,
                "version": "1.2.3",
                "spdxLicenses": licences.collect::<Vec<_>>(),
                "scm": { "url": "https://example.org/code" },
            })
        };
        let apache = &["Apache-2.0"][..];
        let two = &["Apache-2.0", "BSD-3-Clause"][..];
        let camera = library("camera-core", two);
        let all = json!([library("one", apache), library("two", apache), camera]);
        fs::write(&file, all.to_string()).unwrap();
        let text = licences_of_phone(&file).unwrap();
        for part in [
            "- org.example:one 1.2.3: Apache-2.0, https://example.org/code\n",
            "- The standard library of Rust:",
            "- jni 0",
            "- sepulkit-mobile ",
            "org.example:two 1.2.3",
            "- org.example:camera-core 1.2.3: Apache-2.0 AND BSD-3-Clause,",
            "The LibYuv Project Authors.",
        ] {
            assert!(text.contains(part), "{part}");
        }
        // It's only for the desktop app.
        assert!(!text.contains("- gpui"));

        for (licences, wrong) in [
            (&["GPL-3.0-only"][..], "GPL-3.0-only"),
            (two, "BSD-3-Clause"),
        ] {
            let other = json!([library("one", licences)]);
            fs::write(&file, other.to_string()).unwrap();
            let problem = licences_of_phone(&file).unwrap_err();
            let words = format!("org.example:one 1.2.3 is under {wrong}");
            assert!(problem.contains(&words), "{problem}");
        }
    }
}
