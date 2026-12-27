use std::{path::PathBuf, str::FromStr, time::Duration};

use anyhow::{Context as _, Result, anyhow, bail};

#[derive(Clone, Debug)]
pub struct Options {
    pub window: spike_window::Options,
    /// The arguments that describe the window, to pass on to its process.
    pub window_arguments: Vec<String>,
    pub seconds: Duration,
    pub idle: Duration,
    pub stream: Duration,
    pub settle: Duration,
    pub launches: usize,
    /// The handle of a window and its process.
    pub target: Option<(isize, u32)>,
    pub label: String,
    pub out: Option<PathBuf>,
    pub samples: Option<PathBuf>,
    pub verify: bool,
    pub costs: bool,
    pub stacks: bool,
}

pub fn parse(mut arguments: impl Iterator<Item = String>) -> Result<Options> {
    let mut options = Options {
        window: Default::default(),
        window_arguments: Vec::new(),
        seconds: Duration::from_secs(20),
        idle: Duration::from_secs(5),
        stream: Duration::from_secs(5),
        settle: Duration::from_secs(2),
        launches: 10,
        target: None,
        label: String::new(),
        out: None,
        samples: None,
        verify: false,
        costs: false,
        stacks: false,
    };
    while let Some(name) = arguments.next() {
        match name.as_str() {
            "--verify" => options.verify = true,
            "--costs" => options.costs = true,
            "--stacks" => (options.costs, options.stacks) = (true, true),
            _ => {}
        }
        if ["--verify", "--costs", "--stacks"].contains(&name.as_str()) {
            continue;
        }
        let value = arguments
            .next()
            .with_context(|| format!("{name} needs a value"))?;
        let window = &mut options.window;
        let mut describes_window = true;
        match name.as_str() {
            "--rows" => window.rows = number(&value)?,
            "--size" => [window.bounds[2], window.bounds[3]] = pair(&value, 'x')?,
            "--at" => [window.bounds[0], window.bounds[1]] = pair(&value, ',')?,
            "--pump" => window.pump = value.parse()?,
            "--priority" => window.priority = value.parse()?,
            "--reuse" => window.reuse = value.parse()?,
            "--split-after" => window.split_after = number(&value)?,
            "--rate" => window.tokens_per_second = number(&value)?,
            "--update-ms" => window.update_every = Duration::from_millis(number(&value)?),
            "--message-tokens" => window.message_tokens = pair(&value, '-')?.into(),
            "--prefill" => window.prefill = number(&value)?,
            "--clear-after" => window.clear_after = number(&value)?,
            _ => describes_window = false,
        }
        if describes_window {
            options.window_arguments.extend([name, value]);
            continue;
        }
        match name.as_str() {
            "--seconds" => options.seconds = seconds(&value)?,
            "--idle-seconds" => options.idle = seconds(&value)?,
            "--stream-seconds" => options.stream = seconds(&value)?,
            "--settle-seconds" => options.settle = seconds(&value)?,
            "--launches" => options.launches = number(&value)?,
            "--target" => {
                let [handle, process] = pair::<i64>(&value, ',')?;
                options.target = Some((handle as isize, process as u32));
            }
            "--label" => options.label = value,
            "--out" => options.out = Some(value.into()),
            "--samples" => options.samples = Some(value.into()),
            _ => bail!("unknown option {name}"),
        }
    }
    Ok(options)
}

fn number<T: FromStr>(text: &str) -> Result<T> {
    text.parse().map_err(|_| anyhow!("{text} isn't a number"))
}

fn seconds(text: &str) -> Result<Duration> {
    Ok(Duration::from_secs_f64(number(text)?))
}

fn pair<T: FromStr>(text: &str, separator: char) -> Result<[T; 2]> {
    let (first, second) = text
        .split_once(separator)
        .with_context(|| format!("expected two numbers separated by {separator}, got {text}"))?;
    Ok([number(first)?, number(second)?])
}
