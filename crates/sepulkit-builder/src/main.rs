use std::{
    io::{self, stdin, stdout},
    process::ExitCode,
};

use sepulkit_contain::inside::{Allocator, settle_in};
use sepulkit_extension_messages::{Build, read, write};

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

/// Everything in it comes from others, so their notices have to be with it.
const NOTICES: &str = include_str!("../NOTICE");

fn main() -> io::Result<ExitCode> {
    if std::env::args().nth(1).as_deref() == Some("--notices") {
        println!("{NOTICES}");
        return Ok(ExitCode::SUCCESS);
    }
    settle_in();
    if let Some(Build { source }) = read(&mut stdin().lock())? {
        write(&mut stdout().lock(), &sepulkit_builder::build(&source))?;
    }
    Ok(ExitCode::SUCCESS)
}
