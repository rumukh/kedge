//! The launcher of the desktop app.

#![allow(unsafe_code)]

use std::{
    env, fs,
    path::Path,
    process::{Command, ExitCode},
    ptr::null_mut,
    time::Duration,
};

use sepulkit_link::place::Place;
use sepulkit_supervisor::{
    autostart::BACKGROUND,
    by_hand::{self, Wish},
    launch::{CHECK, Launcher},
    start::in_background,
    state,
    version::LAUNCHERS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, IDYES, MB_DEFBUTTON2, MB_ICONERROR, MB_ICONWARNING, MB_OK,
    MB_SETFOREGROUND, MB_YESNO, MessageBoxW,
};

use crate::watch::{App, Start};

/// The first start after an update can take a while, because a virus scanner looks at everything.
const LONGEST_START: Duration = Duration::from_secs(60);

/// An app that crashes this soon isn't of much use.
const GUARD: Duration = Duration::from_secs(60);

pub fn main() -> ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    // Then it isn't the user who has started this, and nobody wants to see a window.
    let is = |wanted: &str| arguments.first().is_some_and(|it| it == wanted);
    let (is_check, is_background) = (is(CHECK), is(BACKGROUND));
    let fail = |problem: &str| {
        if !is_check && !is_background {
            show(problem, MB_OK | MB_ICONERROR);
        }
        ExitCode::FAILURE
    };
    let launcher = match Launcher::own() {
        Ok(launcher) => launcher,
        Err(problem) => return fail(&problem),
    };
    let place = match launcher.place() {
        Ok(place) => place,
        Err(error) => return fail(&error.to_string()),
    };
    if is_background {
        return background(&launcher, &place);
    }
    loop {
        let programs = launcher.programs();
        let Some(program) = programs.first() else {
            let folder = launcher.folder.display();
            return fail(&format!("There's no version of Sepulkit in {folder}."));
        };
        let mut command = Command::new(program);
        let (mut app, start) = match App::start(command.args(&arguments)) {
            Ok(mut app) => {
                // SAFETY: No pointers are involved. If it fails, the window opens in the background.
                unsafe { AllowSetForegroundWindow(app.child.id()) };
                let start = app.watch(LONGEST_START, GUARD);
                (Some(app), start)
            }
            Err(error) => (
                None,
                Start::Failed(Some(format!("It doesn't start: {error}."))),
            ),
        };
        let problem = match start {
            Start::Fine => return ExitCode::SUCCESS,
            _ if is_check => return ExitCode::FAILURE,
            Start::InTheWay(problem) => return fail(&problem),
            Start::Failed(problem) => problem.unwrap_or_else(|| "It has crashed.".into()),
            Start::Late => "It has been starting for a minute now.".into(),
        };
        let Some(earlier) = earlier(&place, program) else {
            let logs = place.logs();
            let log = logs.join("desktop.log");
            return fail(&format!(
                "Sepulkit's window doesn't open. {problem}\n\nMaybe {} says why.",
                log.display()
            ));
        };
        let question = format!(
            "Sepulkit's window doesn't open. {problem}\n\nDo you want to go back to the version \
             {earlier}? Your sessions stay as they are."
        );
        if !ask(&question) {
            return ExitCode::FAILURE;
        }
        if let Some(app) = &mut app {
            let _ = app.child.kill();
        }
        let back = Wish::Back {
            to: Some(earlier),
            at_once: true,
        };
        if by_hand::main(&place, &back) != ExitCode::SUCCESS {
            let log = place.logs().join("supervisor.log");
            return fail(&format!(
                "That didn't work. Maybe {} says why.",
                log.display()
            ));
        }
    }
}

/// Windows has started this, because the user has signed in. If something is wrong, the window says so
/// when they open it. Until then, only the log knows.
fn background(launcher: &Launcher, place: &Place) -> ExitCode {
    let started = in_background(place, &launcher.folder.join(LAUNCHERS));
    let words = match &started {
        Ok(()) => "Sepulkit works in the background.",
        Err(problem) => problem,
    };
    let time = by_hand::time(state::now());
    let log = place.logs().join("started-with-windows.log");
    let _ = fs::write(log, format!("{time} {words}\n"));
    match started {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// The name of the version to go back to from the one of this program.
fn earlier(place: &Place, program: &Path) -> Option<String> {
    let (state, _) = by_hand::list(place).ok()?;
    let name = program.parent()?.file_name()?.to_str()?;
    let current = state.current.iter().chain(&state.before);
    let mut others = current.filter(|version| version.name != name);
    others.next().map(|version| version.name.clone())
}

fn ask(question: &str) -> bool {
    show(question, MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING) == IDYES
}

fn show(text: &str, kind: u32) -> i32 {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (text, title) = (wide(text), wide("Sepulkit"));
    // SAFETY: Both texts end in a zero and live until this returns. There's no window above it.
    unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            kind | MB_SETFOREGROUND,
        )
    }
}
