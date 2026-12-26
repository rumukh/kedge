//! The command that agents run in tests: `kedge-test-probe <ledger> <id> <ms> <lines>`.

use std::{env, io, path::PathBuf, thread, time::Duration};

use kedge_tests::ledger::{Act, write};

fn main() -> io::Result<()> {
    let mut arguments = env::args_os().skip(1);
    let ledger = PathBuf::from(arguments.next().expect("a ledger"));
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
    write(&ledger, &id, Act::Ended)?;
    println!("{id} is done");
    Ok(())
}
