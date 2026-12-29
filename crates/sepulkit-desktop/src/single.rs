//! There's only one app for each folder, because two would overwrite each other's drafts. Whoever
//! starts a second one sees the window of the first.
//!
//! The app of the next version takes the folder over from this one, see [`change`](crate::change).

use std::{
    ffi::OsString,
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use sepulkit_link::pipe::{self, Lines, Listener};
use tokio::{
    io::AsyncWriteExt,
    sync::{mpsc::UnboundedSender, oneshot},
    time::timeout,
};

/// The first one may still be starting, or it's just ending and writes the last drafts.
const PATIENCE: Duration = Duration::from_secs(8);
const PAUSE: Duration = Duration::from_millis(50);

const SHOW: &[u8] = b"show\n";
const DONE: &[u8] = b"done\n";
const LONGEST: usize = 100;

/// Somebody has started another app. Whoever gets this shows the window and says so with it. If
/// it's dropped, the window is closing, and the other app starts as soon as this one is gone.
pub type Again = oneshot::Sender<()>;

/// The window of this app, for others that are started.
#[derive(Default)]
pub struct Shown(Mutex<Stage>);

#[derive(Default)]
enum Stage {
    /// It comes by itself, so nobody has to wait for it.
    #[default]
    Coming,
    There(UnboundedSender<Again>),
    /// The app is about to end.
    Gone,
}

impl Shown {
    fn stage(&self) -> MutexGuard<'_, Stage> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whenever somebody starts another app, `window` hears of it.
    pub fn has_come(&self, window: UnboundedSender<Again>) {
        let mut stage = self.stage();
        // The user can be faster than the app, and then it's closed already.
        if !matches!(*stage, Stage::Gone) {
            *stage = Stage::There(window);
        }
    }

    pub fn has_gone(&self) {
        *self.stage() = Stage::Gone;
    }

    /// Whether the user sees it now, or will in a moment.
    async fn show(&self) -> bool {
        let (again, shown) = oneshot::channel();
        match &*self.stage() {
            Stage::Coming => return true,
            Stage::There(window) if window.send(again).is_ok() => {}
            Stage::There(_) | Stage::Gone => return false,
        }
        matches!(timeout(PATIENCE, shown).await, Ok(Ok(())))
    }
}

/// The lock of the folder. Only whoever has it may write in there.
pub struct Lock {
    file: File,
    is_ours: Mutex<bool>,
}

impl Lock {
    /// Doesn't [take](Self::take) it yet.
    pub fn open(folder: &Path) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        let mut options = File::options();
        let file = options.create(true).truncate(false).write(true);
        Ok(Self {
            file: file.open(folder.join("lock"))?,
            is_ours: Mutex::new(false),
        })
    }

    fn is_ours(&self) -> MutexGuard<'_, bool> {
        self.is_ours.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn try_take(&self) -> io::Result<bool> {
        let mut is_ours = self.is_ours();
        if !*is_ours {
            match self.file.try_lock() {
                Ok(()) => *is_ours = true,
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
        Ok(*is_ours)
    }

    /// Takes the folder as soon as another app has let go of it. Fails if that takes too long.
    /// Blocks.
    pub fn take(&self) -> io::Result<()> {
        let start = Instant::now();
        while !self.try_take()? {
            if start.elapsed() > PATIENCE {
                return Err(io::Error::other("another app has the folder"));
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    /// Lets another app have it, if this one has it at all.
    pub fn let_go(&self) -> io::Result<()> {
        let mut is_ours = self.is_ours();
        if *is_ours {
            self.file.unlock()?;
            *is_ours = false;
        }
        Ok(())
    }
}

/// Where the first app listens.
fn door(host: &Path) -> PathBuf {
    let mut name: OsString = host.as_os_str().to_owned();
    name.push("-desktop");
    name.into()
}

/// Returns the lock of the folder, which has to be kept, or `None` if another app has it and shows
/// its window now. `host` is the pipe of the host.
pub fn enter(folder: &Path, host: &Path) -> io::Result<Option<Lock>> {
    let lock = Lock::open(folder)?;
    let start = Instant::now();
    loop {
        let is_late = start.elapsed() > PATIENCE;
        if lock.try_take()? {
            return Ok(Some(lock));
        }
        if is_late {
            return Err(io::Error::other(
                "Sepulkit is already running, but its window doesn't answer. End it in the Task \
                 Manager and start it again. Your agents and drafts are safe.",
            ));
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        if runtime.block_on(is_there(host)) {
            return Ok(None);
        }
        thread::sleep(PAUSE);
    }
}

/// Whether another app is there. If so, it shows its window now.
pub async fn is_there(host: &Path) -> bool {
    let asked = timeout(PATIENCE, ask(&door(host))).await;
    asked.is_ok_and(|asked| asked.is_ok())
}

async fn ask(door: &Path) -> io::Result<()> {
    let (answer, mut request) = tokio::io::split(pipe::connect(door).await?);
    request.write_all(SHOW).await?;
    match Lines::new(answer, LONGEST).next().await? {
        Some(_) => Ok(()),
        None => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

/// Tells the window whenever somebody has started another app.
pub async fn listen(host: &Path, window: &Shown) {
    let start = Instant::now();
    let mut listener = loop {
        match Listener::bind(&door(host)).await {
            Ok(listener) => break listener,
            // An app that has let us take over needs a moment to close its own.
            Err(_) if start.elapsed() < PATIENCE => tokio::time::sleep(PAUSE).await,
            Err(error) => return tracing::error!("can't listen to other starts: {error}"),
        }
    };
    loop {
        let Ok(other) = listener.accept().await else {
            tokio::time::sleep(PAUSE).await;
            continue;
        };
        let (request, mut answer) = tokio::io::split(other);
        let mut request = Lines::new(request, LONGEST);
        // It's one of our own, and it has nothing else to do.
        if let Ok(Ok(Some(_))) = timeout(PATIENCE, request.next()).await {
            let is_shown = window.show().await;
            tracing::info!(is_shown, "the app was started again");
            if is_shown {
                let _ = answer.write_all(DONE).await;
                let _ = answer.shutdown().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sepulkit_link::place::Place;
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;

    #[test]
    fn one_app_can_let_another_one_have_the_folder() {
        let folder = tempfile::tempdir().unwrap();
        let [first, second] = [(); 2].map(|()| Lock::open(folder.path()).unwrap());
        first.take().unwrap();
        assert!(!second.try_take().unwrap());
        first.let_go().unwrap();
        second.take().unwrap();
        assert!(!first.try_take().unwrap());
        // At its end, it doesn't have to know that.
        first.let_go().unwrap();
        assert!(!first.try_take().unwrap());
        // It ends, or it has given up.
        drop(second);
        first.take().unwrap();
    }

    #[test]
    fn the_second_one_leads_to_the_first() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::new(folder.path()).unwrap();
        let first = enter(folder.path(), &place.pipe).unwrap();
        assert!(first.is_some());

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let window = Arc::new(Shown::default());
        let (pipe, known) = (place.pipe.clone(), window.clone());
        runtime.spawn(async move { listen(&pipe, &known).await });
        // The first one is still starting.
        assert!(enter(folder.path(), &place.pipe).unwrap().is_none());

        let (starts, mut started) = unbounded_channel();
        window.has_come(starts);
        let shown = runtime.spawn(async move {
            started.recv().await.unwrap().send(()).unwrap();
            started
        });
        assert!(enter(folder.path(), &place.pipe).unwrap().is_none());
        let mut started = runtime.block_on(shown).unwrap();

        // While the window is closing, nobody shows it. So the next one waits until it can start.
        let end = thread::spawn(move || {
            drop(started.blocking_recv().unwrap());
            thread::sleep(Duration::from_millis(200));
            drop(first);
        });
        assert!(enter(folder.path(), &place.pipe).unwrap().is_some());
        end.join().unwrap();
    }

    #[tokio::test]
    async fn a_window_that_was_closed_at_once_doesnt_come_any_more() {
        let window = Shown::default();
        assert!(window.show().await);
        window.has_gone();
        assert!(!window.show().await);
        // The app only gets to this now.
        let (starts, _started) = unbounded_channel();
        window.has_come(starts);
        assert!(!window.show().await);
    }
}
