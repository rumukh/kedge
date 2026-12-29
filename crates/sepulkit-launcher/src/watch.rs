//! Whether the window of the app comes, and stays.

use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    thread::{self, sleep},
    time::{Duration, Instant},
};

use sepulkit_supervisor::launch::{IN_THE_WAY, LAUNCHED, PROBLEM, WINDOW_IS_THERE};

/// How the start has gone.
#[derive(Debug, PartialEq)]
pub enum Start {
    /// The window is there, or somebody else shows one.
    Fine,
    /// The app has ended. Nobody may know why.
    Failed(Option<String>),
    /// The same, but it's not the fault of this version.
    InTheWay(String),
    /// There's still no window.
    Late,
}

pub struct App {
    pub child: Child,
    lines: Receiver<String>,
}

impl App {
    /// Starts the app. It says on its standard output how it goes.
    pub fn start(command: &mut Command) -> std::io::Result<Self> {
        command.env(LAUNCHED, "1").stdin(Stdio::null());
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn()?;
        let (to, lines) = channel();
        if let Some(output) = child.stdout.take() {
            thread::spawn(move || {
                let mut lines = BufReader::new(output).lines().map_while(Result::ok);
                lines.try_for_each(|line| to.send(line))
            });
        }
        Ok(Self { child, lines })
    }

    /// Returns after `guard` at the latest if there's a window. Without one, after `patience`.
    pub fn watch(&mut self, patience: Duration, guard: Duration) -> Start {
        let start = Instant::now();
        let mut problem = None;
        let mut in_the_way = None;
        let has_window = loop {
            match self
                .lines
                .recv_timeout(patience.saturating_sub(start.elapsed()))
            {
                Ok(line) if line == WINDOW_IS_THERE => break true,
                Ok(line) => {
                    in_the_way = line.strip_prefix(IN_THE_WAY).map(Into::into).or(in_the_way);
                    problem = line.strip_prefix(PROBLEM).map(Into::into).or(problem);
                }
                Err(RecvTimeoutError::Timeout) => return Start::Late,
                Err(RecvTimeoutError::Disconnected) => break false,
            }
        };
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) if status.success() => return Start::Fine,
                Ok(Some(_)) => {
                    let rest = self.lines.try_iter();
                    let rest = rest.filter_map(|line| Some(line.strip_prefix(PROBLEM)?.to_owned()));
                    let problem = rest.last().or(problem);
                    return in_the_way.map_or(Start::Failed(problem), Start::InTheWay);
                }
                Ok(None) if start.elapsed() < guard => sleep(Duration::from_millis(50)),
                _ if has_window => return Start::Fine,
                _ => return Start::Late,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(20);

    fn watch(script: &str, patience: Duration, guard: Duration) -> Start {
        let mut command = Command::new("cmd");
        command.args(["/d", "/c", script]);
        sepulkit_supervisor::platform::hide_window(&mut command);
        let mut app = App::start(&mut command).unwrap();
        let start = app.watch(patience, guard);
        let _ = app.child.kill();
        let _ = app.child.wait();
        start
    }

    #[test]
    fn a_window_that_stays_is_fine() {
        let short = Duration::from_millis(300);
        let window = format!("echo {WINDOW_IS_THERE}& ping -n 30 127.0.0.1 >nul");
        assert_eq!(watch(&window, LONG, short), Start::Fine);
        // The user has closed it again, or another one is there already.
        let closed = format!("echo {WINDOW_IS_THERE}");
        assert_eq!(watch(&closed, LONG, LONG), Start::Fine);
        assert_eq!(watch("exit 0", LONG, LONG), Start::Fine);
    }

    #[test]
    fn a_window_that_goes_or_never_comes_isnt() {
        let crash = format!("echo {WINDOW_IS_THERE}& exit 3");
        assert_eq!(watch(&crash, LONG, LONG), Start::Failed(None));
        let problem = format!("echo {PROBLEM}no graphics& exit 1");
        let failed = Start::Failed(Some("no graphics".into()));
        assert_eq!(watch(&problem, LONG, LONG), failed);
        let other = format!("echo {IN_THE_WAY}another one hangs& exit 1");
        let failed = Start::InTheWay("another one hangs".into());
        assert_eq!(watch(&other, LONG, LONG), failed);
        let short = Duration::from_millis(500);
        assert_eq!(watch("ping -n 30 127.0.0.1 >nul", short, LONG), Start::Late);
    }
}
