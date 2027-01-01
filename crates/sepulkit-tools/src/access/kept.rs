//! Programs that keep running, so that an extension can go on talking to them: language servers, shells of
//! databases, and everything else that takes a while to start or that remembers something.
//!
//! Each has a thread that looks after it. What it writes waits in here until somebody reads it.

use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use memchr::memchr;
use tokio::sync::oneshot;

use super::{Access, LARGEST, Program, follow, start};
use crate::process::{End, Finished, Input, Limit, Running, Stop, Talk, Watch};

/// In bytes. It's enough to say why a program doesn't work.
const LAST_ERRORS: usize = 4_000;

/// For the user, who wants to see what it does.
const RECENT: usize = 8_000;

/// How long a program may take to end by itself if somebody waits for that.
const GRACE: Duration = Duration::from_secs(2);

/// And if nobody does. Some have a lot to clean up: on a busy computer, a browser needs that long.
const LONG_GRACE: Duration = Duration::from_secs(10);

/// A program that keeps running. Dropping this [dismisses](Kept::dismiss) it.
pub struct Kept(Arc<Inner>);

struct Inner {
    name: String,
    begun: Instant,
    input: Input,
    stop: Stop,
    /// It has none until it should end.
    limit: Limit,
    said: Mutex<Said>,
    /// Somebody knows that there's something new, and hasn't looked yet.
    is_told: AtomicBool,
    news: Box<dyn Fn(bool) + Send + Sync>,
}

#[derive(Default)]
struct Said {
    /// What nobody has read yet.
    output: VecDeque<u8>,
    /// What comes next is the rest of a line that's too long.
    skips: bool,
    errors: Tail<LAST_ERRORS>,
    /// Both together.
    recent: Tail<RECENT>,
    is_stopping: bool,
    end: Option<Over>,
}

/// How a program has ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Over {
    /// By itself, with this exit code.
    Exited(i32),
    Stopped,
    /// Nobody could look after it. The text says why.
    Failed(String),
}

/// The end of something that can have any length.
#[derive(Default)]
struct Tail<const MOST: usize>(Vec<u8>);

impl<const MOST: usize> Tail<MOST> {
    fn add(&mut self, bytes: &[u8]) {
        let last = &bytes[bytes.len().saturating_sub(MOST)..];
        self.0.extend_from_slice(last);
        let extra = self.0.len().saturating_sub(MOST);
        self.0.drain(..extra);
    }

    /// Without a line that isn't whole.
    fn text(&self) -> String {
        let is_cut = self.0.len() == MOST;
        let end = memchr(b'\n', &self.0).filter(|_| is_cut);
        let start = end.map_or(0, |end| end + 1);
        String::from_utf8_lossy(&self.0[start..]).into_owned()
    }
}

impl Access {
    /// Starts a program that keeps running. `news` is called with `false` when it has written something, and
    /// then not again until somebody has looked. Once it has ended, it's called with `true`, but that can be
    /// before this returns. It must not wait for anything.
    pub async fn start(
        &self,
        program: Program,
        news: impl Fn(bool) + Send + Sync + 'static,
    ) -> Result<Kept, String> {
        let name = program.name.clone();
        let path = self.path_of(&name)?;
        let variables = self.variables_for(&program);
        let failed = |problem: io::Error| format!("{name} wasn't started: {problem}");
        let kept = Kept::new(&name, news).map_err(failed)?;
        let inner = kept.0.clone();
        let (sender, started) = oneshot::channel();
        thread::Builder::new()
            .name("program".into())
            .spawn(move || match start(&program, &path, &variables) {
                Ok(running) => {
                    // Whoever wanted it may be gone. Then it's told to stop.
                    let _ = sender.send(Ok(()));
                    inner.look_after(running);
                }
                Err(problem) => drop(sender.send(Err(problem))),
            })
            .map_err(failed)?;
        match started.await {
            Ok(started) => started.map(|()| kept).map_err(failed),
            Err(_) => Err(format!("Sepulkit failed while it started {name}.")),
        }
    }
}

impl Inner {
    fn said(&self) -> MutexGuard<'_, Said> {
        self.said.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn look_after(&self, running: Running) {
        let mut take = |bytes: Option<&[u8]>| self.hears(bytes.unwrap_or_default());
        let mut take_errors = |bytes: &[u8]| {
            let mut said = self.said();
            said.errors.add(bytes);
            said.recent.add(bytes);
        };
        let watch = Watch {
            limit: &self.limit,
            goes_on: None,
            stop: &self.stop,
            output: &mut take,
            effort: &|_, _| {},
            interests: None,
            talk: Some(Talk {
                input: &self.input,
                errors: &mut take_errors,
            }),
            stays: None,
        };
        self.has_ended(follow(running, b"", watch));
    }

    fn hears(&self, mut bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut said = self.said();
        said.recent.add(bytes);
        if said.is_stopping {
            return;
        }
        if said.skips {
            let Some(end) = memchr(b'\n', bytes) else {
                return;
            };
            said.skips = false;
            bytes = &bytes[end + 1..];
        }
        said.output.extend(bytes);
        if said.output.len() >= LARGEST {
            self.input.hold_output(true);
        }
        drop(said);
        self.tell();
    }

    fn has_ended(&self, ended: io::Result<Finished>) {
        let mut said = self.said();
        said.end = Some(match ended.map(|finished| finished.end) {
            _ if said.is_stopping => Over::Stopped,
            Ok(End::Exited(code)) => Over::Exited(code),
            Ok(End::TimedOut | End::Stopped) => Over::Stopped,
            Err(problem) => Over::Failed(problem.to_string()),
        });
        drop(said);
        // Whoever hasn't looked at its last words has to know this all the same.
        (self.news)(true);
    }

    fn tell(&self) {
        if !self.is_told.swap(true, Ordering::SeqCst) {
            (self.news)(false);
        }
    }
}

impl Kept {
    fn new(name: &str, news: impl Fn(bool) + Send + Sync + 'static) -> io::Result<Self> {
        Ok(Self(Arc::new(Inner {
            name: name.to_owned(),
            begun: Instant::now(),
            input: Input::new()?,
            stop: Stop::new()?,
            limit: Limit::new(None),
            said: Mutex::default(),
            is_told: AtomicBool::new(false),
            news: Box::new(news),
        })))
    }

    /// Gives it something to read.
    pub fn write(&self, text: String) -> Result<(), String> {
        let Inner { name, input, .. } = &*self.0;
        if let Some(how) = self.how_it_ended() {
            return Err(how);
        }
        if input.waiting() + text.len() > LARGEST {
            let most = LARGEST >> 20;
            return Err(format!(
                "{name} can't get this, because no more than {most} MB can wait until it reads them."
            ));
        }
        input.send(text.into_bytes());
        Ok(())
    }

    /// The next line that it has written, without its end. `None` if there's none at the moment. If one is
    /// too long, this says so once, and the next one comes after it.
    pub fn take_line(&self) -> Option<Result<String, String>> {
        let Inner { name, input, .. } = &*self.0;
        // Before looking, so that nothing gets lost that comes in the meantime.
        self.0.is_told.store(false, Ordering::SeqCst);
        let mut said = self.0.said();
        let (first, second) = said.output.as_slices();
        let end = memchr(b'\n', first);
        let end = end.or_else(|| Some(first.len() + memchr(b'\n', second)?));
        let all = said.output.len();
        let line = match end {
            Some(end) => {
                let mut line: Vec<u8> = said.output.drain(..=end).collect();
                line.pop();
                line.pop_if(|last| *last == b'\r');
                Ok(String::from_utf8_lossy(&line).into_owned())
            }
            None if all >= LARGEST => {
                said.output.clear();
                said.skips = true;
                let most = LARGEST >> 20;
                Err(format!(
                    "{name} has written a line of more than {most} MB, and that's too long to read."
                ))
            }
            // It had no time to end its last one.
            None if all > 0 && said.end.is_some() => {
                let line: Vec<u8> = said.output.drain(..).collect();
                Ok(String::from_utf8_lossy(&line).into_owned())
            }
            None => return None,
        };
        input.hold_output(false);
        Some(line)
    }

    /// All that it has written and nobody has read. Often, that isn't a whole line.
    pub fn take_all(&self) -> String {
        self.0.is_told.store(false, Ordering::SeqCst);
        let mut said = self.0.said();
        let bytes: Vec<u8> = said.output.drain(..).collect();
        let end = match said.end {
            None => bytes.len() - unfinished(&bytes),
            Some(_) => bytes.len(),
        };
        // The rest of a letter is still on its way.
        said.output.extend(&bytes[end..]);
        self.0.input.hold_output(false);
        String::from_utf8_lossy(&bytes[..end]).into_owned()
    }

    /// Whether it has ended and everything was read.
    pub fn is_through(&self) -> bool {
        let said = self.0.said();
        said.end.is_some() && said.output.is_empty()
    }

    pub fn end(&self) -> Option<Over> {
        self.0.said().end.clone()
    }

    /// Whether it runs, and nobody has told it to stop.
    pub fn is_going(&self) -> bool {
        let said = self.0.said();
        said.end.is_none() && !said.is_stopping
    }

    /// Why nobody can talk to it any more, if that's so.
    pub fn how_it_ended(&self) -> Option<String> {
        let name = &self.0.name;
        let said = self.0.said();
        let how = match said.end.as_ref()? {
            Over::Exited(code) => format!("{name} has ended with exit code {code}."),
            Over::Stopped => return Some(format!("{name} was stopped.")),
            Over::Failed(problem) => format!("{name} doesn't run: {problem}."),
        };
        let errors = said.errors.text();
        Some(match errors.trim() {
            "" => how,
            errors => format!("{how} The last that it has written to stderr:\n{errors}"),
        })
    }

    /// The end of what it has written to stderr.
    pub fn errors(&self) -> String {
        self.0.said().errors.text()
    }

    /// The end of everything that it has written, whether somebody has read it or not.
    pub fn recent(&self) -> String {
        self.0.said().recent.text()
    }

    /// Ends it for somebody who waits for that. First it hears that there's nothing more to read. Most
    /// programs end then and clean up. After a moment, it's ended with everything that it has started.
    pub fn stop(&self) {
        self.end_within(GRACE);
    }

    /// The same if nobody needs it any more and nobody waits. So it has more time.
    pub fn dismiss(&self) {
        self.end_within(LONG_GRACE);
    }

    fn end_within(&self, grace: Duration) {
        let Inner {
            begun,
            input,
            limit,
            ..
        } = &*self.0;
        let end = begun.elapsed() + grace;
        let mut said = self.0.said();
        said.is_stopping = true;
        if limit.get().is_none_or(|known| end < known) {
            limit.set(Some(end));
        }
        drop(said);
        // It can't end if it has to wait until somebody reads what it writes.
        input.hold_output(false);
        input.complete();
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.dismiss();
    }
}

/// How many bytes at the end are the beginning of a letter.
fn unfinished(bytes: &[u8]) -> usize {
    for (after, byte) in bytes.iter().rev().take(3).enumerate() {
        let length = match byte {
            0x80..0xc0 => continue,
            0xc0..0xe0 => 2,
            0xe0..0xf0 => 3,
            0xf0.. => 4,
            _ => 1,
        };
        let has = after + 1;
        return if length > has { has } else { 0 };
    }
    0
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, sync::mpsc};

    use super::*;
    use crate::{automations::KnownAutomations, shell::OwnPrograms};

    /// Answers each line. At the end, it leaves a file behind.
    const PARROT: &str = if cfg!(windows) {
        "@echo off\r\n\
         echo ready %NAME%\r\n\
         :next\r\n\
         set line=\r\n\
         set /p line=\r\n\
         if errorlevel 1 goto end\r\n\
         if \"%line%\"==\"die\" exit 3\r\n\
         >&2 echo saw %line%\r\n\
         echo got %line%\r\n\
         goto next\r\n\
         :end\r\n\
         echo bye> bye\r\n"
    } else {
        "echo ready $NAME\n\
         while read -r line; do\n\
           [ \"$line\" = die ] && exit 3\n\
           echo \"saw $line\" >&2\n\
           echo \"got $line\"\n\
         done\n\
         echo bye > bye\n"
    };

    const PATIENCE: Duration = Duration::from_secs(60);

    struct Chat {
        kept: Kept,
        news: mpsc::Receiver<()>,
    }

    async fn run(folder: &Path, name: &str, arguments: &[&str]) -> Chat {
        let access = Access::new(
            Arc::default(),
            &OwnPrograms::default(),
            KnownAutomations::default(),
        );
        let program = Program {
            name: name.into(),
            arguments: arguments.iter().map(ToString::to_string).collect(),
            variables: vec![("NAME".into(), "Ada".into())],
            folder: folder.into(),
        };
        let (sender, news) = mpsc::channel();
        let kept = access.start(program, move |_| {
            // The test may be over.
            let _ = sender.send(());
        });
        let kept = kept.await.unwrap();
        Chat { kept, news }
    }

    async fn parrot(folder: &Path) -> Chat {
        let (name, script, arguments) = match cfg!(windows) {
            true => ("cmd", "parrot.cmd", ["/c", "parrot.cmd"].as_slice()),
            false => ("sh", "parrot.sh", ["parrot.sh"].as_slice()),
        };
        fs::write(folder.join(script), PARROT).unwrap();
        run(folder, name, arguments).await
    }

    /// Prints a file, and then ends.
    async fn print(folder: &Path, content: &[u8]) -> Chat {
        fs::write(folder.join("large"), content).unwrap();
        match cfg!(windows) {
            true => run(folder, "cmd", &["/c", "type large"]).await,
            false => run(folder, "cat", &["large"]).await,
        }
    }

    impl Chat {
        /// Only looks when there's something new. So it fails if nobody says so, but not just because the computer is
        /// busy.
        fn wait<T>(&self, mut look: impl FnMut(&Kept) -> Option<T>) -> T {
            loop {
                if let Some(found) = look(&self.kept) {
                    return found;
                }
                let news = self.news.recv_timeout(PATIENCE);
                assert!(news.is_ok(), "nothing new: {}", self.kept.recent());
            }
        }

        fn line(&self) -> Result<String, String> {
            self.wait(Kept::take_line)
        }

        /// Nobody reads, so nobody hears of it either.
        fn is_full(&self) {
            while self.kept.0.said().output.len() < LARGEST {
                thread::sleep(Duration::from_millis(10));
            }
        }

        /// It has ended, and this has read the rest.
        fn rest(&self) -> (String, Over) {
            let mut rest = String::new();
            self.wait(|kept| {
                rest += &kept.take_all();
                kept.is_through().then_some(())
            });
            (rest, self.kept.end().unwrap())
        }
    }

    #[tokio::test]
    async fn a_program_answers_as_often_as_somebody_asks() {
        let folder = tempfile::tempdir().unwrap();
        let it = parrot(folder.path()).await;
        assert_eq!(it.line().unwrap(), "ready Ada");
        for word in ["one", "two", "three"] {
            it.kept.write(format!("{word}\n")).unwrap();
            assert_eq!(it.line().unwrap(), format!("got {word}"));
        }
        // An empty text must not look like the end.
        it.kept.write(String::new()).unwrap();
        it.kept.write("four\n".into()).unwrap();
        let mut text = String::new();
        it.wait(|kept| {
            text += &kept.take_all();
            text.ends_with('\n').then_some(())
        });
        assert_eq!(text.trim_end(), "got four");
        assert_eq!(it.kept.take_all(), "");
        assert_eq!(it.kept.end(), None);

        it.kept.write("die\n".into()).unwrap();
        assert_eq!(it.rest(), (String::new(), Over::Exited(3)));
        assert_eq!(it.kept.take_line(), None);
        let problem = it.kept.write("five\n".into()).unwrap_err();
        assert!(
            problem.contains("has ended with exit code 3.") && problem.contains("\nsaw one"),
            "{problem}"
        );
        assert!(it.kept.recent().contains("got two"));
        assert!(!folder.path().join("bye").exists());
    }

    #[tokio::test]
    async fn a_program_can_clean_up_before_it_ends() {
        let folder = tempfile::tempdir().unwrap();
        let it = parrot(folder.path()).await;
        it.line().unwrap();
        it.kept.stop();
        assert_eq!(it.rest().1, Over::Stopped);
        assert!(folder.path().join("bye").exists());
        assert!(it.kept.how_it_ended().unwrap().ends_with("was stopped."));

        // One that doesn't listen ends all the same.
        let stubborn = match cfg!(windows) {
            true => run(folder.path(), "ping", &["-n", "60", "127.0.0.1"]).await,
            false => run(folder.path(), "sleep", &["60"]).await,
        };
        // Once somebody waits for that, it goes faster, and nobody can slow it down again.
        let begun = Instant::now();
        stubborn.kept.dismiss();
        stubborn.kept.stop();
        stubborn.kept.dismiss();
        assert_eq!(stubborn.rest().1, Over::Stopped);
        assert!(begun.elapsed() >= GRACE && begun.elapsed() < LONG_GRACE);
    }

    #[tokio::test]
    async fn a_program_waits_until_somebody_reads() {
        let folder = tempfile::tempdir().unwrap();
        let line = "ä line that's a bit longer\n";
        let count = 3 * LARGEST / line.len();
        let content = line.repeat(count) + "the end\n";
        let it = print(folder.path(), content.as_bytes()).await;
        it.is_full();
        thread::sleep(Duration::from_millis(300));
        let waiting = it.kept.0.said().output.len();
        assert!(waiting < LARGEST + (64 << 10), "{waiting} bytes");
        assert_eq!(it.kept.end(), None);
        assert_eq!(it.line().unwrap(), line.trim_end());
        // Both ways to read get along with each other.
        let (rest, end) = it.rest();
        assert!(rest == content[line.len()..], "{} bytes", rest.len());
        assert_eq!(end, Over::Exited(0));

        // One that should stop gets to its end by itself, also if nobody reads any more.
        let it = print(folder.path(), content.as_bytes()).await;
        it.is_full();
        it.kept.end_within(PATIENCE);
        it.wait(Kept::end);
        let last = it.kept.recent();
        assert!(last.trim_end().ends_with("the end"), "{last}");
    }

    #[tokio::test]
    async fn a_line_that_is_too_long_hides_no_other() {
        let folder = tempfile::tempdir().unwrap();
        let long = "x".repeat(LARGEST * 2);
        let content = format!("before\r\n{long}\nafter\nlast");
        let it = print(folder.path(), content.as_bytes()).await;
        assert_eq!(it.line().unwrap(), "before");
        let problem = it.line().unwrap_err();
        assert!(problem.contains("a line of more than 4 MB"), "{problem}");
        assert_eq!(it.line().unwrap(), "after");
        assert_eq!(it.line().unwrap(), "last");
        assert_eq!(it.rest(), (String::new(), Over::Exited(0)));
    }

    #[test]
    fn a_letter_comes_in_one_piece() {
        for (text, left) in [
            ("".as_bytes(), 0),
            (b"a", 0),
            ("é".as_bytes(), 0),
            (b"a\xc3", 1),
            (b"\xe2\x82", 2),
            ("€".as_bytes(), 0),
            (b"\xf0\x9f\x98", 3),
            ("😀".as_bytes(), 0),
            // That isn't text, and nobody should wait for the rest of it.
            (b"\x80\x80\x80\x80", 0),
        ] {
            assert_eq!(unfinished(text), left, "{text:?}");
        }
    }
}
