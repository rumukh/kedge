//! Kedge for the command line: `kedge`.
//!
//! It's a client like any other and only knows what the host tells it. [`work`] has everything
//! the user can do. [`once`] does one of these things and ends, [`talk`] stays.

mod args;
mod link;
mod once;
mod screen;
mod talk;
mod transcript;
mod work;

use std::process::ExitCode;

use clap::Parser;

use self::{
    args::{Arguments, Command},
    link::{Link, Result},
};

pub fn main() -> ExitCode {
    let arguments = Arguments::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => {
            screen::note(&format!("kedge: Can't start: {error}"));
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(run(arguments));
    // A thread may still wait for the next line of the user.
    runtime.shutdown_background();
    match result {
        Ok(code) => ExitCode::from(code),
        Err(problem) => {
            screen::note(&format!("kedge: {problem}"));
            ExitCode::FAILURE
        }
    }
}

async fn run(arguments: Arguments) -> Result<u8> {
    if let Some(Command::StopHost) = arguments.command {
        return once::stop_host().await;
    }
    let mut link = Link::connect().await?;
    let talk = match arguments.command {
        None => talk::latest_here(&mut link).await?,
        Some(Command::Open { session }) => work::find_session(&mut link, &session).await?,
        Some(command) => return once::run(&mut link, command, arguments.json).await,
    };
    talk::run(link, talk).await
}
