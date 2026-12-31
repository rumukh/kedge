//! Starting the host with the computer, on Linux with systemd.
//!
//! It's a service of the user, not of the system: it has the same rights as the user's shell, and
//! nobody needs to be root for it. systemd only keeps the services of users who aren't logged in if
//! they're allowed to linger.
//!
//! What the service does is in `sepulkit_supervisor::run::service`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::{Duration, Instant},
};

use sepulkit_link::place::Place;
use sepulkit_supervisor::{run::own_folder, start::lasting, version::program};
use serde_json::json;
use tokio::{process::Command, time::sleep};

use crate::{
    args::ServiceChange,
    link::{Link, Result},
    once::{line, print_json},
    screen::note,
    work::only_for_users,
};

const UNIT: &str = "sepulkit-host.service";

/// The first time, it has to wait for the user's shell.
const LONGEST_START: Duration = Duration::from_secs(60);

pub async fn run(change: Option<ServiceChange>, json: bool) -> Result<()> {
    if !cfg!(target_os = "linux") {
        return Err(match cfg!(windows) {
            true => "This is only for Linux. Here, `sepulkit autostart on` does it.",
            false => "This is only for Linux. Here, the host starts when you use Sepulkit.",
        }
        .into());
    }
    match change {
        None => status(json).await,
        Some(ServiceChange::Install) => install(json).await,
        Some(ServiceChange::Remove) => remove(json).await,
    }
}

async fn install(json: bool) -> Result<()> {
    only_for_users()?;
    let own = own_folder().map_err(|error| error.to_string())?;
    let program = lasting(&place()?, &own, program::SUPERVISOR);
    if !program.is_file() {
        return Err(format!("There's no {}.", program.display()));
    }
    // With another folder, the service needs to know it. The usual one can move with the user.
    let settings =
        ["SEPULKIT_FOLDER", "SEPULKIT_PIPE", "SEPULKIT_LOG"].map(|name| (name, env::var(name)));
    let settings = settings.into_iter().filter_map(|(name, value)| {
        let value = value.ok().filter(|value| !value.is_empty())?;
        Some((name, value))
    });
    let text = unit(&program, &settings.collect::<Vec<_>>());
    let file = unit_file()?;
    let write = || {
        fs::create_dir_all(file.parent().unwrap_or(Path::new("/")))?;
        fs::write(&file, &text)
    };
    write().map_err(|error| format!("Can't write {}: {error}.", file.display()))?;

    let was_running = !place()?.wait_until_unused(Duration::ZERO).unwrap_or(true);
    systemctl(&["daemon-reload"]).await?;
    systemctl(&["enable", UNIT]).await?;
    // In case it's there already, with another program.
    systemctl(&["restart", UNIT]).await?;
    let lingers = linger().await;
    let start = Instant::now();
    let version = loop {
        match Link::connect_here(place()?, None).await {
            Ok(link) => break link.host().identity.version.clone(),
            Err(problem) if start.elapsed() > LONGEST_START => {
                return Err(format!(
                    "The service doesn't start: {problem} `journalctl --user -u {UNIT}` says more."
                ));
            }
            Err(_) => sleep(Duration::from_millis(200)).await,
        }
    };
    if json {
        print_json(
            &json!({ "unit": file, "version": version, "startsWithComputer": lingers.is_ok() }),
        );
        return Ok(());
    }
    line(&format!("The host is a service now, version {version}."));
    match lingers {
        Ok(()) => note("It starts with the computer, also if nobody logs in."),
        // Most systems only allow it with `sudo`, so the reason doesn't help anybody.
        Err(_) => note(&format!("! {}", only_while_logged_in())),
    }
    if was_running {
        note(
            "A host was running already, and it goes on. `sepulkit stop-host` starts a new one, which \
             then knows what your shell knows.",
        );
    }
    note("`sepulkit pair` lets another device work with the sessions here.");
    Ok(())
}

async fn remove(json: bool) -> Result<()> {
    only_for_users()?;
    let file = unit_file()?;
    if !file.exists() {
        return Err("The host isn't a service.".into());
    }
    remove_unit(&file).await?;
    match json {
        true => print_json(&json!({ "removed": file })),
        false => {
            line("The host isn't a service any more.");
            note("It starts when you use Sepulkit, and all sessions are still there.");
        }
    }
    Ok(())
}

/// If there's a service for this folder, it goes. That's a part of removing everything.
pub async fn remove_from(place: &Place) -> Result<()> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let file = unit_file()?;
    let unit = fs::read_to_string(&file).unwrap_or_default();
    match starts_from(&unit, &place.folder) {
        true => remove_unit(&file).await,
        false => Ok(()),
    }
}

/// Whether the program of this service is in the folder.
fn starts_from(unit: &str, folder: &Path) -> bool {
    // Up to the last slash.
    let start = start_line(&folder.join(""));
    let start = start.trim_end_matches('"');
    unit.lines().any(|line| line.starts_with(start))
}

async fn remove_unit(file: &Path) -> Result<()> {
    systemctl(&["disable", "--now", UNIT]).await?;
    fs::remove_file(file).map_err(|error| format!("Can't delete {}: {error}.", file.display()))?;
    systemctl(&["daemon-reload"]).await.map(drop)
}

async fn status(json: bool) -> Result<()> {
    let file = unit_file()?;
    let (installed, runs) = match file.exists() {
        true => (
            true,
            systemctl(&["is-active", "--quiet", UNIT]).await.is_ok(),
        ),
        false => (false, false),
    };
    let lingers = lingers().await;
    if json {
        print_json(&json!({
            "installed": installed,
            "running": runs,
            "startsWithComputer": installed && lingers,
        }));
        return Ok(());
    }
    if !installed {
        line("The host isn't a service. `sepulkit service install` makes it one.");
        return Ok(());
    }
    line(match runs {
        true => "The host is a service, and it's running.",
        false => "The host is a service, but it isn't running.",
    });
    match lingers {
        true => line("It starts with the computer, also if nobody logs in."),
        false => line(&only_while_logged_in()),
    }
    if !runs {
        note(&format!("`journalctl --user -u {UNIT}` says why."));
    }
    Ok(())
}

fn place() -> Result<Place> {
    Place::from_env().map_err(|error| error.to_string())
}

fn unit_file() -> Result<PathBuf> {
    let settings = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let settings = settings.filter(|folder| folder.is_absolute());
    let settings = settings.or_else(|| Some(env::home_dir()?.join(".config")));
    let settings = settings.ok_or("There's no home folder.")?;
    Ok(settings.join("systemd/user").join(UNIT))
}

/// The description of the service for systemd.
///
/// - It starts again whatever happens, and as often as necessary. The supervisor has its own way to
///   wait longer if a host always crashes.
/// - Only the supervisor is in the service. It makes a scope for each host. So if the supervisor
///   crashes, the host and the commands of its agents go on, and the next one finds them.
/// - `mixed` asks only the supervisor to end, which then ends all others by itself.
fn unit(program: &Path, variables: &[(&str, String)]) -> String {
    let variables = variables.iter();
    let variables = variables.map(|(name, value)| {
        let setting = quoted(&format!("{name}={value}"));
        format!("Environment={setting}\n")
    });
    let start = start_line(program);
    format!(
        "# `sepulkit service install` has made this, and `sepulkit service remove` deletes it.\n\
         [Unit]\n\
         Description=Sepulkit, which runs your agents\n\
         StartLimitIntervalSec=0\n\
         \n\
         [Service]\n\
         Type=notify\n\
         {start} --service\n\
         {}\
         Restart=always\n\
         RestartSec=1\n\
         KillMode=mixed\n\
         TimeoutStopSec=60\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        variables.collect::<String>()
    )
}

/// How a unit says which program to start.
fn start_line(program: &Path) -> String {
    let program = quoted(&program.to_string_lossy()).replace('$', "$$");
    format!("ExecStart={program}")
}

/// The way in which systemd reads any text as it is.
fn quoted(text: &str) -> String {
    let text = text.replace('\\', r"\\").replace('"', "\\\"");
    format!("\"{}\"", text.replace('%', "%%"))
}

/// Runs a program of systemd as the user would.
async fn ask(program: &str, arguments: &[&str]) -> Result<Output> {
    let mut command = Command::new(program);
    command.args(arguments).stdin(Stdio::null());
    // Without a login, for example after `su`, nobody has said where the user's systemd is.
    if env::var_os("XDG_RUNTIME_DIR").is_none() {
        let user = Command::new("id").arg("-u").output().await;
        let user = user.map(|user| String::from_utf8_lossy(&user.stdout).trim().to_owned());
        let folder = format!("/run/user/{}", user.unwrap_or_default());
        if Path::new(&folder).is_dir() {
            command.env("XDG_RUNTIME_DIR", folder);
        }
    }
    let output = command.output().await;
    let output = output
        .map_err(|error| format!("This needs systemd, and `{program}` doesn't start: {error}."))?;
    match output.status.success() {
        true => Ok(output),
        false => {
            let problem = String::from_utf8_lossy(&output.stderr);
            Err(format!(
                "`{program} {}` didn't work. {}",
                arguments.join(" "),
                problem.trim()
            ))
        }
    }
}

async fn systemctl(arguments: &[&str]) -> Result<()> {
    let arguments = [&["--user"], arguments].concat();
    ask("systemctl", &arguments).await.map(drop)
}

/// Makes sure that the user's services run without the user.
async fn linger() -> Result<()> {
    if lingers().await {
        return Ok(());
    }
    ask("loginctl", &["enable-linger"]).await.map(drop)
}

async fn lingers() -> bool {
    let user = user().unwrap_or_default();
    Path::new("/var/lib/systemd/linger").join(user).is_file()
}

fn user() -> Option<String> {
    let name = env::var("USER").or_else(|_| env::var("LOGNAME"));
    name.ok().filter(|name| !name.is_empty())
}

fn only_while_logged_in() -> String {
    let name = user().unwrap_or_else(|| "NAME".into());
    format!(
        "It only runs while you're logged in. `sudo loginctl enable-linger {name}` changes that."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_reads_every_path_as_it_is() {
        let folder = ("SEPULKIT_FOLDER", "/data/50% \"x\"".to_owned());
        let unit = unit(Path::new("/home/a b/$x/sepulkit-supervisor"), &[folder]);
        let has = |line: &str| assert!(unit.lines().any(|it| it == line), "{line} in {unit}");
        has(r#"ExecStart="/home/a b/$$x/sepulkit-supervisor" --service"#);
        has(r#"Environment="SEPULKIT_FOLDER=/data/50%% \"x\"""#);
        has("Restart=always");
    }

    /// There can be several Sepulkits, but only one service. It stays if another one goes.
    #[test]
    fn a_service_belongs_to_one_folder() {
        for folder in ["/home/me/.local/share/sepulkit", "/data/50% \"$x\""] {
            let folder = Path::new(folder);
            let of = |folder: &Path| unit(&folder.join("bin/sepulkit-supervisor"), &[]);
            assert!(starts_from(&of(folder), folder), "{}", of(folder));
            let other = PathBuf::from(format!("{}-work", folder.display()));
            assert!(!starts_from(&of(folder), &other));
            assert!(!starts_from(&of(&other), folder), "{}", of(&other));
        }
    }
}
