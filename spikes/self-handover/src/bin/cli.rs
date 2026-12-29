//! The `sepulkit` command, used by the agent from inside a shell command.
//!
//! `sepulkit install <version> <file>...` copies programs into a version folder.
//! `sepulkit handover <version>` asks for a handover and returns. It starts nothing itself.

use std::error::Error;
use std::process::ExitCode;
use std::time::Duration;

use self_handover::proto::{ClientToHost, HostToClient};
use self_handover::{Root, install, ipc};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["install", version, ref files @ ..] if !files.is_empty() => run_install(version, files),
        ["handover", version] => run_handover(version),
        _ => Err("usage: sepulkit install <version> <file>... | sepulkit handover <version>".into()),
    };
    match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("sepulkit: {error}");
            ExitCode::FAILURE
        }
    }
}

fn root() -> Result<Root> {
    Ok(Root(
        std::env::var_os("SEPULKIT_ROOT")
            .ok_or("SEPULKIT_ROOT isn't set")?
            .into(),
    ))
}

fn run_install(version: &str, files: &[&str]) -> Result<String> {
    install(&root()?, version, files)?;
    Ok(format!("installed version {version}"))
}

fn run_handover(version: &str) -> Result<String> {
    let request = ClientToHost::Handover {
        session: std::env::var("SEPULKIT_SESSION")?,
        call: std::env::var("SEPULKIT_CALL")?,
        version: version.into(),
    };
    let pipe = root()?.pipe("host");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let ask = async {
            let (mut incoming, out) = ipc::connect(&pipe).await?;
            out.send(&request);
            loop {
                match incoming.next().await {
                    Some(HostToClient::HandoverSaved { swap }) => {
                        return Ok(format!("handover to {version} requested: {swap}"));
                    }
                    Some(HostToClient::Refused { reason }) => return Err(reason.into()),
                    Some(_) => {}
                    None => return Err("the host closed the connection".into()),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), ask)
            .await
            .map_err(|_| "no answer from the host")?
    })
}
