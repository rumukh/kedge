//! See `sepulkit-package --help`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{Parser, Subcommand};
use sepulkit_package::{
    Build, FOR_THIS_COMPUTER, fill_tools, licences_of_phone, licences_of_ripgrep, release,
    this_computer,
};
use serde_json::json;

/// Puts together what Sepulkit ships.
#[derive(Parser)]
struct Arguments {
    #[command(subcommand)]
    step: Step,
}

#[derive(Subcommand)]
enum Step {
    /// Fill the folder with programs that Sepulkit brings along for its agents.
    ///
    /// If it's right already, this does nothing and needs no network.
    Tools {
        /// The system that it's for. This computer if left out.
        #[arg(long, value_name = "TRIPLE")]
        target: Option<String>,
        /// `tools` next to this program if left out. While you work on Sepulkit, that's where its host
        /// looks for them.
        #[arg(long)]
        folder: Option<PathBuf>,
    },
    /// Write `ripgrep-licences.txt` in this crate anew, after a change of its version.
    RipgrepLicences,
    /// Build everything that belongs to a version of Sepulkit on this computer, for `sepulkit handover`.
    /// The last line says where each file is, as JSON.
    Version {
        /// Also build the desktop app.
        #[arg(long)]
        desktop: bool,
        /// The profile of Cargo.
        #[arg(long, default_value = FOR_THIS_COMPUTER)]
        profile: String,
    },
    /// Build a release for a system, and make an archive of it.
    Release {
        #[arg(long, value_name = "TRIPLE")]
        target: String,
        /// Where everything goes. The last line says in which folder in there it is.
        #[arg(long)]
        folder: PathBuf,
        /// The number of the version. The one of this code if left out.
        #[arg(long, default_value = env!("CARGO_PKG_VERSION"))]
        number: String,
        /// What's new, in a few words.
        #[arg(long)]
        about: Option<String>,
        #[arg(long)]
        commit: Option<String>,
    },
    /// Write the licences of everything in the app for Android into a file. Gradle builds the rest.
    PhoneLicences {
        /// What Gradle says about the libraries in there: `artifacts.json` of its plugin Licensee.
        #[arg(long)]
        libraries: PathBuf,
        #[arg(long)]
        file: PathBuf,
    },
    /// Write down what's in a folder with the archives for all systems, for `sepulkit update` and for
    /// people.
    List {
        #[arg(long)]
        folder: PathBuf,
        #[arg(long, default_value = env!("CARGO_PKG_VERSION"))]
        number: String,
        #[arg(long)]
        about: Option<String>,
    },
}

fn main() -> ExitCode {
    match run(Arguments::parse().step) {
        Ok(done) => {
            println!("{done}");
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

fn run(step: Step) -> Result<String, String> {
    match step {
        Step::Tools { target, folder } => {
            let target = target.as_deref().or(this_computer());
            let target = target.ok_or("Sepulkit has no programs for this kind of computer.")?;
            let folder = match folder {
                Some(folder) => folder,
                None => env::current_exe()
                    .map_err(|problem| problem.to_string())?
                    .with_file_name("tools"),
            };
            fill_tools(target, &folder)?;
            Ok(format!("{} has everything.", folder.display()))
        }
        Step::Version { desktop, profile } => {
            let build = Build {
                target: None,
                profile: &profile,
                has_desktop: desktop,
                is_locked: false,
            };
            Ok(json!({ "files": build.run()? }).to_string())
        }
        Step::Release {
            target,
            folder,
            number,
            about,
            commit,
        } => {
            let (about, commit) = (about.as_deref(), commit.as_deref());
            let made = release::make(&target, &number, about, commit, &folder)?;
            Ok(made.display().to_string())
        }
        Step::List {
            folder,
            number,
            about,
        } => {
            release::list(&folder, &number, about.as_deref())?;
            Ok(format!("{} is complete.", folder.display()))
        }
        Step::PhoneLicences { libraries, file } => {
            fs::write(&file, licences_of_phone(&libraries)?)
                .map_err(|problem| format!("{}: {problem}", file.display()))?;
            Ok(format!("{} is new.", file.display()))
        }
        Step::RipgrepLicences => {
            let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("ripgrep-licences.txt");
            fs::write(&file, licences_of_ripgrep()?)
                .map_err(|problem| format!("{}: {problem}", file.display()))?;
            Ok(format!("{} is new.", file.display()))
        }
    }
}
