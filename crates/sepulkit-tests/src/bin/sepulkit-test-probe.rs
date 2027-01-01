//! The command that agents run in tests: `sepulkit-test-probe <ledger> <id> <ms> <lines>`.
//!
//! A test can hold it back: it doesn't end as long as `<id>.hold` is next to the ledger. If there's
//! something in that file, it keeps saying that.
//!
//! Without arguments, it does nothing until the one that has started it is gone.

use std::{
    env, fs,
    io::{self, Write as _},
    path::PathBuf,
    thread,
    time::Duration,
};

use sepulkit_link::CALL_MARK;
use sepulkit_tests::ledger::{Act, live, write};

fn main() -> io::Result<()> {
    let mut arguments = env::args_os().skip(1);
    let Some(ledger) = arguments.next().map(PathBuf::from) else {
        return io::copy(&mut io::stdin(), &mut io::sink()).map(drop);
    };
    let mut text = || {
        let argument = arguments.next().expect("another argument");
        argument.into_string().expect("it's text")
    };
    let id = text();
    let time = Duration::from_millis(text().parse().expect("a number"));
    let lines: u32 = text().parse().expect("a number");

    // Only the shell makes sure that it ends with its host.
    let is_in_shell = env::var_os(CALL_MARK).is_some();
    let _alive = is_in_shell.then(|| live(&ledger)).transpose()?;
    write(&ledger, &id, Act::Started)?;
    for line in 0..lines {
        println!("line {line} of {id}");
        thread::sleep(time / lines);
    }
    if lines == 0 {
        thread::sleep(time);
    }
    let hold = ledger.with_file_name(format!("{id}.hold"));
    for times in 0.. {
        if !hold.exists() {
            break;
        }
        if times % 10 == 0 {
            print!("{}", fs::read_to_string(&hold).unwrap_or_default());
            io::stdout().flush()?;
        }
        thread::sleep(Duration::from_millis(5));
    }
    write(&ledger, &id, Act::Ended)?;
    println!("{id} is done");
    Ok(())
}
