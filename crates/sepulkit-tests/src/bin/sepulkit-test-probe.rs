//! The command that agents run in tests: `sepulkit-test-probe <id> <ms> <lines> <ledger>`. The path comes last:
//! of a long command, Sepulkit only shows the beginning, and tests look for the name in there. Whatever comes after
//! that makes no difference.
//!
//! A test can hold it back: it doesn't end as long as `<id>.hold` is next to the ledger. If there's
//! something in that file, it keeps saying that.
//!
//! Without arguments, it does nothing until the one that has started it is gone.

use std::{
    env,
    ffi::OsStr,
    fs,
    io::{self, Write as _},
    path::PathBuf,
    thread,
    time::Duration,
};

use sepulkit_link::CALL_MARK;
use sepulkit_tests::ledger::{Act, live, write};

fn main() -> io::Result<()> {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    if arguments.is_empty() {
        return io::copy(&mut io::stdin(), &mut io::sink()).map(drop);
    }
    let [id, time, lines, ledger, ..] = &arguments[..] else {
        panic!("these aren't the arguments: {arguments:?}");
    };
    let text = |it: &OsStr| it.to_str().expect("it's text").to_owned();
    let number = |it: &OsStr| -> u32 { text(it).parse().expect("a number") };
    let (id, lines, ledger) = (text(id), number(lines), PathBuf::from(ledger));
    let time = Duration::from_millis(number(time).into());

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
