//! Go/no-go test: TypeScript extensions go live in the running app and can't break it.
//!
//! `live-extension run` starts `live-extension window`, which starts `live-extension host`. Each is
//! a process of its own, as in the design. See `docs/gates/live-extension.md`.

mod host;
mod run;
mod window;

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};

const HELP: &str = "\
live-extension demo [seconds]      shows the window with the todo panel. Edit the file it names
live-extension check               clicks and types through the whole path and reports
live-extension run [options]       swaps versions while a reply streams and a key is held down
live-extension hostile [options]   the same, with extensions that hang or eat memory

Options:
  --swaps N        how many new versions go live (100)
  --every-ms N     time between two of them (1200)
  --panel NAME     typical | largest (typical)
  --still on       show the panel but save nothing, to compare with
  --label TEXT     name for the report
  --out FILE       also write the report as JSON
  --samples FILE   also write every image, key press and swap as CSV
  --pump, --priority and --rows are for the window. See `typing-streaming help`
";

fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1);
    let command = arguments.next().unwrap_or_default();
    match command.as_str() {
        "host" => host::run(&PathBuf::from(
            arguments.next().context("host needs a file")?,
        )),
        "window" => window::show(window::Options::parse(arguments)?),
        "demo" => run::demo(match arguments.next() {
            Some(seconds) => Some(std::time::Duration::from_secs(seconds.parse()?)),
            None => None,
        }),
        "check" => run::check(),
        "run" => run::swaps(&run::Options::parse(arguments)?),
        "hostile" => run::hostile(&run::Options::parse(arguments)?),
        "" | "help" | "--help" => {
            print!("{HELP}");
            Ok(())
        }
        other => bail!("unknown command {other}\n\n{HELP}"),
    }
}
