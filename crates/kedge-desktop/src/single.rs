//! There's only one app for each folder, because two would overwrite each other's drafts. Whoever
//! starts a second one sees the window of the first.

use std::{
    ffi::OsString,
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

use kedge_link::pipe::{self, Lines, Listener};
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

/// The window of this app, as soon as there is one.
pub type Shown = OnceLock<UnboundedSender<Again>>;

/// Where the first app listens.
fn door(host: &Path) -> PathBuf {
    let mut name: OsString = host.as_os_str().to_owned();
    name.push("-desktop");
    name.into()
}

/// Returns the lock of the folder, which has to be kept, or `None` if another app has it and shows
/// its window now. `host` is the pipe of the host.
pub fn enter(folder: &Path, host: &Path) -> io::Result<Option<File>> {
    fs::create_dir_all(folder)?;
    let mut options = File::options();
    let lock = options.create(true).truncate(false).write(true);
    let lock = lock.open(folder.join("lock"))?;
    let start = Instant::now();
    loop {
        let is_late = start.elapsed() > PATIENCE;
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error),
        }
        if is_late {
            return Err(io::Error::other(
                "Kedge is already running, but its window doesn't answer. End it in the Task \
                 Manager and start it again. Your agents and drafts are safe.",
            ));
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        if runtime.block_on(async {
            timeout(PATIENCE, ask(&door(host)))
                .await
                .is_ok_and(|it| it.is_ok())
        }) {
            return Ok(None);
        }
        thread::sleep(PAUSE);
    }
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
    let mut listener = match Listener::bind(&door(host)).await {
        Ok(listener) => listener,
        Err(error) => return tracing::error!("can't listen to other starts: {error}"),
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
            tracing::info!("the app was started again");
            if is_shown(window).await {
                let _ = answer.write_all(DONE).await;
                let _ = answer.shutdown().await;
            }
        }
    }
}

async fn is_shown(window: &Shown) -> bool {
    let Some(window) = window.get() else {
        // This app is still starting, so its window comes by itself.
        return true;
    };
    let (again, shown) = oneshot::channel();
    window.send(again).is_ok() && matches!(timeout(PATIENCE, shown).await, Ok(Ok(())))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use kedge_link::place::Place;
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;

    #[test]
    fn the_second_one_leads_to_the_first() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::new(folder.path()).unwrap();
        let first = enter(folder.path(), &place.pipe).unwrap();
        assert!(first.is_some());

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let window = Arc::new(Shown::new());
        let (pipe, known) = (place.pipe.clone(), window.clone());
        runtime.spawn(async move { listen(&pipe, &known).await });
        // The first one is still starting.
        assert!(enter(folder.path(), &place.pipe).unwrap().is_none());

        let (starts, mut started) = unbounded_channel();
        window.set(starts).unwrap();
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
}
