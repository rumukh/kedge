//! The supervisor's log. It says little, but it tells the whole story of a change.

use std::{
    fs::{self, OpenOptions},
    io,
    path::Path,
    sync::Mutex,
};

use tracing_subscriber::{
    EnvFilter, Layer, fmt, layer::SubscriberExt, registry, util::SubscriberInitExt,
};

/// In bytes. A larger file is put aside at the next start.
const LARGEST: u64 = 2 * 1024 * 1024;

/// `is_service` also sends everything to the system's log.
pub fn start(folder: &Path, is_service: bool) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let path = folder.join("supervisor.log");
    if fs::metadata(&path).is_ok_and(|file| file.len() > LARGEST) {
        let _ = fs::rename(&path, folder.join("supervisor.old.log"));
    }
    let file = OpenOptions::new().create(true).append(true).open(&path)?;
    let filter = || {
        let wanted = EnvFilter::try_from_env("SEPULKIT_LOG");
        wanted.unwrap_or_else(|_| EnvFilter::new("info"))
    };
    let layer = fmt::layer().with_ansi(false).with_target(false);
    let to_file = layer.with_writer(Mutex::new(file)).with_filter(filter());
    let to_system = is_service.then(|| {
        let layer = fmt::layer().with_ansi(false).with_target(false);
        // The system adds the time.
        let layer = layer.without_time().with_writer(io::stderr);
        layer.with_filter(filter())
    });
    let subscriber = registry().with(to_file).with(to_system);
    subscriber.try_init().map_err(io::Error::other)
}
