//! Sepulkit for the command line: `sepulkit`.
//!
//! It's a client like any other and only knows what the host tells it. [`work`] has everything
//! the user can do, and [`extensions`] what they can do with those. [`once`] does one of these
//! things and ends, [`talk`] stays.

mod allow_all;
mod args;
mod ask;
mod attach;
mod automations;
mod autostart;
mod browser;
mod calls;
mod changes;
mod choices;
#[cfg(windows)]
mod console;
mod devices;
mod download;
mod editor;
mod extensions;
mod families;
mod find;
mod handover;
mod images;
mod install;
mod link;
mod once;
mod running;
mod said;
mod saved;
mod screen;
mod service;
mod sources;
mod takeover;
mod talk;
mod terminal;
mod transcript;
mod uninstall;
mod update;
mod versions;
mod web;
mod work;

use std::{panic::resume_unwind, process::ExitCode, thread, time::Duration};

use sepulkit_link::remote::known;
use tokio::time::timeout;

pub use browser::sign_in::FOR_TESTS as WINDOW_FOR_TESTS;

use self::{
    args::{Arguments, Command},
    link::{Link, Result, Talk},
};

/// Saving takes some milliseconds, unless something is wrong with the disk.
const LONGEST_SAVE: Duration = Duration::from_secs(2);

pub fn main() -> ExitCode {
    let _terminal = terminal::AsBefore;
    let arguments = with_large_stack(Arguments::read);
    if let Some(device) = &arguments.on {
        link::work_on(device);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => {
            screen::note(&format!("sepulkit: Can't start: {error}"));
            return ExitCode::FAILURE;
        }
    };
    let result = with_large_stack(|| runtime.block_on(run(arguments)));
    let code = match result {
        Ok(code) => ExitCode::from(code),
        Err(problem) => {
            // Without one, somebody else has said it already.
            if !problem.is_empty() {
                screen::note(&format!("sepulkit: {problem}"));
            }
            ExitCode::FAILURE
        }
    };
    // Another device may have a new address, and the next command needs that.
    let _ = runtime.block_on(async { timeout(LONGEST_SAVE, known::saved()).await });
    // A thread may still wait for the next line of the user.
    runtime.shutdown_background();
    code
}

/// Without optimisations, the parser and most commands need more stack than the first thread has on
/// Windows.
fn with_large_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    thread::scope(|scope| {
        let thread = thread::Builder::new().stack_size(8 << 20);
        let thread = thread.spawn_scoped(scope, work);
        let done = thread.expect("there's room for a thread").join();
        done.unwrap_or_else(|crash| resume_unwind(crash))
    })
}

async fn run(arguments: Arguments) -> Result<u8> {
    if let Some(Command::Pair {
        address,
        code,
        view_only,
    }) = &arguments.command
    {
        if let Some(address) = address {
            return devices::use_code(address, code.as_deref(), arguments.json).await;
        }
        let mut link = Link::connect(arguments.on.as_deref()).await?;
        // There, Ctrl+C takes the code back.
        return devices::show_code(&mut link, *view_only, arguments.json).await;
    }
    if let Some(Command::Autostart { wish }) = arguments.command {
        return autostart::run(wish, arguments.json)
            .await
            .map(|()| once::DONE);
    }
    if let Some(Command::Service { change }) = arguments.command {
        return service::run(change, arguments.json)
            .await
            .map(|()| once::DONE);
    }
    if let Some(Command::Versions { change }) = arguments.command {
        let done = versions::run(arguments.on.as_deref(), change, arguments.json);
        return done.await.map(|()| once::DONE);
    }
    let (on, json) = (arguments.on.as_deref(), arguments.json);
    match arguments.command {
        Some(Command::Handover(wish)) => return change(handover::run(wish, json)).await,
        Some(Command::Install(wish)) => return change(install::run(wish, json)).await,
        Some(Command::Update(wish)) => return change(update::run(on, wish, json)).await,
        Some(Command::Uninstall(wish)) => return uninstall::run(wish).await.map(|()| once::DONE),
        Some(Command::Saved {
            what,
            restore,
            delete,
        }) => {
            let done = saved::run(&what, restore.as_deref(), delete.as_deref(), json);
            return done.map(|()| once::DONE);
        }
        Some(Command::Web { all, what }) => {
            return web::run(on, &what, all, json).await.map(|()| once::DONE);
        }
        Some(Command::Browser { what }) => return browser::run(on, &what, json).await,
        Some(Command::Find {
            words,
            limit,
            everywhere: true,
            within: _,
        }) => {
            let found = find::everywhere(&words.join(" "), limit, json).await;
            return found.map(|()| once::DONE);
        }
        Some(Command::Ask {
            model,
            attach,
            question,
        }) => {
            let asked = ask::run(on, model.as_deref(), &attach, &question, json);
            return asked.await.map(|()| once::DONE);
        }
        _ => {}
    }
    if is_talk(&arguments) && terminal::has_keys() {
        terminal::keep_keys();
    }
    match or_ctrl_c(start(arguments)).await? {
        None => Ok(once::INTERRUPTED),
        Some(Next::End(code)) => Ok(code),
        // There, Ctrl+C is for the agent first.
        Some(Next::Talk(link, talk, new_chat)) if talk::has_terminal() => {
            talk::run(*link, talk, new_chat).await
        }
        Some(Next::Talk(link, talk, new_chat)) => {
            let code = or_ctrl_c(talk::run(*link, talk, new_chat)).await?;
            Ok(code.unwrap_or(once::INTERRUPTED))
        }
    }
}

/// Whether this is for a conversation, and not only for a single thing.
fn is_talk(arguments: &Arguments) -> bool {
    match &arguments.command {
        None | Some(Command::Open { .. }) => true,
        Some(Command::Chat { prompt, .. }) => prompt.is_empty() && !arguments.json,
        _ => false,
    }
}

/// For what brings in another version.
async fn change(work: impl Future<Output = Result<()>>) -> Result<u8> {
    tokio::select! {
        biased;
        Ok(()) = tokio::signal::ctrl_c() => {
            screen::note(&format!(
                "If the change has begun already, it goes on. `{} versions` shows which version \
                 counts.",
                link::program()
            ));
            Ok(once::INTERRUPTED)
        }
        done = work => done.map(|()| once::DONE),
    }
}

enum Next {
    End(u8),
    /// The last part says whether it's a chat that was just created for this.
    Talk(Box<Link>, Talk, bool),
}

async fn start(arguments: Arguments) -> Result<Next> {
    let (on, allows_all) = (arguments.on.as_deref(), arguments.allow_all);
    match (&arguments.command, on) {
        (Some(Command::StopHost), None) => {
            return once::stop_host_here().await.map(Next::End);
        }
        (Some(Command::SignOut), None) if !once::had_host_here()? => {
            return Ok(Next::End(once::nobody_to_sign_out(arguments.json)));
        }
        _ => {}
    }
    let mut link = Link::connect(on).await?;
    if allows_all {
        allow_all::check(&link)?;
    }
    let is_talk = is_talk(&arguments);
    let is_new_chat = is_talk && matches!(arguments.command, Some(Command::Chat { .. }));
    let talk = match arguments.command {
        None => talk::latest(&mut link).await?,
        Some(Command::Chat { how, .. }) if is_talk => talk::new_chat(&mut link, &how).await?,
        Some(Command::StopHost) => {
            return once::stop_host_there(&mut link).await.map(Next::End);
        }
        Some(Command::Open { session }) => work::find_session(&mut link, &session).await?,
        Some(command) => {
            let code = once::run(&mut link, command, arguments.json).await?;
            return Ok(Next::End(code));
        }
    };
    if allows_all {
        allow_all::change_in(&mut link, &talk, Some(true)).await?;
    }
    Ok(Next::Talk(Box::new(link), talk, is_new_chat))
}

/// Ctrl+C only ends this program. Then the result is `None`.
async fn or_ctrl_c<T>(work: impl Future<Output = Result<T>>) -> Result<Option<T>> {
    tokio::select! {
        biased;
        Ok(()) = tokio::signal::ctrl_c() => {
            let program = link::program();
            screen::note(&format!(
                "If the agent is working, it goes on. `{program} stop` stops it."
            ));
            Ok(None)
        }
        done = work => done.map(Some),
    }
}
