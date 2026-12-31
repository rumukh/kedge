//! The desktop app for tests. Cargo only tells tests where the programs of their own crate are.

fn main() -> std::process::ExitCode {
    use std::{env, process, thread, time::Duration};

    use sepulkit_desktop::{change::NEXT, program};
    use sepulkit_supervisor::{platform::no_error_dialogs, run::CHECK};
    use sepulkit_tests::{Flavour, STAYS};

    no_error_dialogs();
    let flavour = Flavour::own();
    let is_told = |it: &str| env::args().any(|argument| argument == it);
    match flavour {
        Flavour::WindowFailsItsCheck if is_told(CHECK) => {
            eprintln!("This window doesn't like this computer.");
            return process::ExitCode::FAILURE;
        }
        Flavour::WindowCrashesAtTheStart if is_told(NEXT) => process::abort(),
        Flavour::WindowNeverComes if is_told(NEXT) => return process::ExitCode::SUCCESS,
        _ => {}
    }
    let end = program::run_with(true, move |_, cx| {
        cx.spawn(async move |cx| {
            let moment = Duration::from_millis(300);
            cx.background_executor().timer(moment).await;
            match flavour {
                Flavour::WindowCrashesLater => process::abort(),
                Flavour::WindowHangs => thread::sleep(Duration::MAX),
                _ => {}
            }
        })
        .detach();
    });
    let stay = env::var(STAYS).ok().and_then(|time| time.parse().ok());
    thread::sleep(Duration::from_millis(stay.unwrap_or(0)));
    end
}
