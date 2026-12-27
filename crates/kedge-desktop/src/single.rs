//! There's only one app for each folder, because two would overwrite each other's drafts. Whoever
//! starts a second one sees the window of the first.

use std::{
    ffi::OsString,
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use kedge_link::pipe::{self, Lines, Listener};
use tokio::{io::AsyncWriteExt, sync::mpsc::UnboundedSender, time::timeout};

/// The first one may still be starting, or it's just ending and writes the last drafts.
const PATIENCE: Duration = Duration::from_secs(8);
const PAUSE: Duration = Duration::from_millis(50);

const SHOW: &[u8] = b"show\n";
const DONE: &[u8] = b"done\n";
const LONGEST: usize = 100;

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
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error),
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
        if start.elapsed() > PATIENCE {
            return Err(io::Error::other(
                "Kedge is already running, but its window doesn't answer. End it in the Task \
                 Manager and start it again. Your agents and drafts are safe.",
            ));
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

/// Tells `shown` whenever somebody has started another app.
pub async fn listen(host: &Path, shown: UnboundedSender<()>) {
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
            if shown.send(()).is_err() {
                return;
            }
            let _ = answer.write_all(DONE).await;
            let _ = answer.shutdown().await;
        }
    }
}

#[cfg(test)]
mod tests {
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
        let (shown, mut asked) = unbounded_channel();
        let pipe = place.pipe.clone();
        runtime.spawn(async move { listen(&pipe, shown).await });
        assert!(enter(folder.path(), &place.pipe).unwrap().is_none());
        assert!(asked.try_recv().is_ok());

        // Once it has ended, there's room for another one.
        drop(first);
        assert!(enter(folder.path(), &place.pipe).unwrap().is_some());
    }
}
