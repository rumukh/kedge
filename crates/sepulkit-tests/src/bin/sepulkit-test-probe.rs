//! The command that agents run in tests: `sepulkit-test-probe <ledger> <id> <ms> <lines>`.
//!
//! A test can hold it back: it doesn't end as long as `<id>.hold` is next to the ledger.
//!
//! Without arguments, it does nothing until the one that has started it is gone.

use std::{env, io, path::PathBuf, thread, time::Duration};

use sepulkit_tests::ledger::{Act, write};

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

    write(&ledger, &id, Act::Started)?;
    for line in 0..lines {
        println!("line {line} of {id}");
        thread::sleep(time / lines);
    }
    if lines == 0 {
        thread::sleep(time);
    }
    while ledger.with_file_name(format!("{id}.hold")).exists() {
        thread::sleep(Duration::from_millis(5));
    }
    write(&ledger, &id, Act::Ended)?;
    println!("{id} is done");
    Ok(())
}
