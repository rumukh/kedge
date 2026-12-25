//! The extension process. It runs one extension and does nothing but answer the host.

use std::io::{self, stdin, stdout};

use spike_contain::inside;
use spike_protocol::{Failure, FailureKind, Memory, Reply, Request, read, write};

mod engine;

use engine::Extension;

/// Answers the host until it hangs up.
pub fn run() -> io::Result<()> {
    inside::settle_in();
    inside::start_nothing_more();
    let (mut input, mut output) = (stdin().lock(), stdout().lock());
    let mut extension = None;
    while let Some(request) = read(&mut input)? {
        let reply = answer(&mut extension, request).unwrap_or_else(Reply::Failed);
        write(&mut output, &reply)?;
    }
    // The engine isn't taken apart: the process is about to give everything back anyway.
    std::mem::forget(extension);
    Ok(())
}

fn answer(extension: &mut Option<Extension>, request: Request) -> Result<Reply, Failure> {
    if let Request::Load { javascript, test } = request {
        let (tests, micros, log) = if test {
            Extension::test(&javascript)?
        } else {
            Default::default()
        };
        *extension = Some(Extension::load(&javascript)?);
        return Ok(Reply::Loaded { tests, micros, log });
    }
    let extension = extension
        .as_ref()
        .ok_or_else(|| Failure::new(FailureKind::Died, "nothing has been loaded yet"))?;
    match request {
        Request::Load { .. } => unreachable!("handled above"),
        Request::Start { saved } => extension.start(saved.as_deref()),
        Request::Event(event) => extension.event(&event),
        Request::Memory => Ok(Reply::Memory(Memory {
            engine: extension.memory(),
        })),
    }
}
