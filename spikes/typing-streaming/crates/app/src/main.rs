//! Go/no-go test: typing stays instant while a reply streams.
//!
//! `typing-streaming run` starts `typing-streaming window` as a separate process, measures it
//! from outside and prints a report. See `docs/gates/typing-streaming.md`.

mod options;
mod run;
mod window;

use anyhow::{Result, bail};

const HELP: &str = "\
typing-streaming run [options]       measure and report
typing-streaming startup [options]   measure only the time to the first frame
typing-streaming window [options]    just show the window; close it to quit
typing-streaming watch [options]     measure a window of another program that paints the strip

Window:
  --rows N               transcript rows (20000)
  --size WxH             window size (1280x1000)
  --at X,Y               window position (80,80)
  --pump LIST            when to force a paint: off, or key | change, MS | refresh, park (change)
  --priority P           what runs before other programs: normal | ui | process (process)
  --reuse WHAT           pictures to reuse: nothing | transcript | rows (rows)
  --split-after N        continue a message in a new row after N characters, 0 is never (1500)
  --rate N               streamed tokens per second (200)
  --update-ms N          time between transcript updates (16)
  --message-tokens A-B   length of streamed messages (120-900)
  --prefill N            characters already in the editor (0)
  --clear-after N        empty the editor after N typed characters, 0 is never (0)

Run:
  --seconds N            typing while streaming (20)
  --idle-seconds N       idle before and after (5)
  --stream-seconds N     streaming without typing (5)
  --settle-seconds N     wait before measuring (2)
  --launches N           starts to measure in `startup` (10)
  --label TEXT           name for the report
  --out FILE             also write the report as JSON
  --samples FILE         also write every key and frame time as CSV
  --target HANDLE,PID    the window for `watch` and its process
  --verify               prove that the strip matches the editor's pixels (short runs only)
  --costs                show what the UI thread did in each pause; needs --features profiler
  --stacks               the same with call trees, which slows it down
";

fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1);
    let command = arguments.next().unwrap_or_default();
    let options = options::parse(arguments)?;
    match command.as_str() {
        "run" => run::run(&options),
        "startup" => run::startup(&options),
        "watch" => run::watch(&options),
        "window" => {
            window::show(options.window);
            Ok(())
        }
        "" | "help" | "--help" => {
            print!("{HELP}");
            Ok(())
        }
        other => bail!("unknown command {other}\n\n{HELP}"),
    }
}
