//! What the scripted commands run, and the other half of the checks in `facts`.
//!
//! Every command writes a line to a ledger that no Sepulkit process ever touches. That's how the test knows what
//! really ran, and how often.

use std::error::Error;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use self_handover::platform::{Job, Launch, What};
use self_handover::{now_ms, retry};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        // Records that this command ran.
        ["effect"] => effect(&std::env::var("SEPULKIT_CALL")?),
        ["effect", label] => effect(label),
        ["sleep", ms] => pause(ms),
        // Records an effect after a while, if it's still alive by then.
        ["later", label, ms] => {
            pause(ms)?;
            effect(label)
        }
        // Starts a process that outlives this one, the way an updater might try to.
        ["detach", label, ms] => {
            start(&["later", label, ms], false)?;
            println!("detached a process");
            Ok(())
        }
        // The same, but asks Windows to put it outside the job.
        ["escape", label, ms] => {
            match start(&["later", label, ms], true) {
                Ok(()) => println!("escape worked"),
                Err(error) => println!(
                    "escape refused: error {}",
                    error.raw_os_error().unwrap_or(0)
                ),
            }
            Ok(())
        }
        // Plays the host in `facts`: runs a command in a job of its own and passes on what it says.
        ["run-in-job", ref rest @ ..] => {
            let job = Job::deadly("probe")?;
            let log = std::env::temp_dir().join(format!("sepulkit-probe-{}.txt", std::process::id()));
            let (program, arguments) = (std::env::current_exe()?, owned(rest));
            let launch = Launch {
                what: What::Program(&program, &arguments),
                folder: Path::new("."),
                variables: &[],
                output: &File::create(&log)?,
                job: Some(&job),
                leave_job: false,
            };
            launch.start()?.wait(None);
            print!("{}", std::fs::read_to_string(&log)?);
            std::fs::remove_file(&log)?;
            Ok(())
        }
        // For `facts`: hold something until killed, after saying so.
        ["hold-lock", path] => {
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(path)?;
            file.lock()?;
            println!("ready");
            loop {
                std::thread::park();
            }
        }
        #[cfg(windows)]
        ["serve-pipe" | "serve-pipe-politely" | "hold-pipe", name] => pipe(args[0], name),
        _ => Err(format!("unknown arguments: {args:?}").into()),
    }
}

/// One end of a named pipe, for `facts`.
#[cfg(windows)]
fn pipe(what: &str, name: &str) -> Result<()> {
    use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            if what == "hold-pipe" {
                let _pipe = ClientOptions::new().open(name)?;
                println!("ready");
                return std::future::pending().await;
            }
            let pipe = ServerOptions::new()
                .first_pipe_instance(true)
                .create(name)?;
            println!("ready");
            pipe.connect().await?;
            if what == "serve-pipe" {
                let _next = ServerOptions::new().create(name)?;
                return std::future::pending().await;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            pipe.disconnect()?;
            Ok(())
        })
}

fn owned(arguments: &[&str]) -> Vec<String> {
    arguments.iter().map(|text| text.to_string()).collect()
}
fn pause(ms: &str) -> Result<()> {
    std::thread::sleep(Duration::from_millis(ms.parse()?));
    Ok(())
}

fn effect(label: &str) -> Result<()> {
    let ledger = PathBuf::from(std::env::var("SEPULKIT_ROOT")?).join("ledger.txt");
    let line = format!("{label} {} {}\n", std::process::id(), now_ms());
    // One write in append mode, so lines of different processes don't mix.
    retry("write ledger", || {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&ledger)?
            .write_all(line.as_bytes())
    })?;
    println!("effect {label}");
    Ok(())
}

fn start(arguments: &[&str], leave_job: bool) -> std::io::Result<()> {
    let (program, arguments) = (std::env::current_exe()?, owned(arguments));
    let launch = Launch {
        what: What::Program(&program, &arguments),
        folder: Path::new("."),
        variables: &[],
        output: &File::create(if cfg!(windows) { "NUL" } else { "/dev/null" })?,
        job: None,
        leave_job,
    };
    launch.start().map(drop)
}
