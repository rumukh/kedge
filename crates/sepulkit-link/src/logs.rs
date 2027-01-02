//! The files that logs go into, and what no log may have, whatever somebody asks for with `SEPULKIT_LOG`.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use tracing::{Level, Metadata};

/// What goes into a log if nobody asks for something else. Of libraries, only what's wrong is of interest.
pub const USUAL: &str = "warn,sepulkit=info";

/// When these trace, they write down each line that they draw, each character from an input method and each message
/// of a WebSocket. Any of those can have a key for a company in it, and everything else that people type.
const TELLTALES: [&str; 3] = ["cosmic_text", "zed_xim", "tungstenite"];

/// Whether this may go into a log. It's for a filter on top of the one that somebody has chosen.
pub fn is_discreet(entry: &Metadata) -> bool {
    *entry.level() <= Level::INFO
        || !TELLTALES
            .iter()
            .any(|name| entry.target().starts_with(name))
}

/// A file that doesn't grow forever. A full one is kept until the next one is full, too.
pub struct LogFile {
    folder: PathBuf,
    name: &'static str,
    file: File,
    size: u64,
    largest: u64,
}

impl LogFile {
    /// `name` is without its ending, such as `host`, and `largest` is in bytes.
    pub fn open(folder: &Path, name: &'static str, largest: u64) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        let path = folder.join(format!("{name}.log"));
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self {
            folder: folder.to_owned(),
            name,
            size: file.metadata()?.len(),
            file,
            largest,
        })
    }

    fn make_room(&mut self) {
        // If that doesn't work, for example because someone has the file open, it grows on.
        self.size = 0;
        let path = |ending: &str| self.folder.join(format!("{}{ending}", self.name));
        if fs::rename(path(".log"), path(".old.log")).is_ok()
            && let Ok(new) = Self::open(&self.folder, self.name, self.largest)
        {
            *self = new;
        }
    }
}

/// Gets one line at a time. There's nobody to tell if that fails.
impl Write for LogFile {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        if self.size > self.largest {
            self.make_room();
        }
        if self.file.write_all(line).is_ok() {
            self.size += line.len() as u64;
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_log_makes_room_for_a_new_one() {
        let folder = tempfile::tempdir().unwrap();
        let read = |name: &str| fs::read_to_string(folder.path().join(name)).unwrap_or_default();
        fs::write(folder.path().join("host.log"), "from before\n").unwrap();
        let mut log = LogFile::open(folder.path(), "host", 20).unwrap();
        let mut write = |line: &str| log.write_all(line.as_bytes()).unwrap();

        write("the first one\n");
        assert_eq!(read("host.old.log"), "");
        write("the second one\n");
        assert_eq!(read("host.old.log"), "from before\nthe first one\n");
        assert_eq!(read("host.log"), "the second one\n");
        write("the third one\n");
        write("the fourth one\n");
        assert_eq!(read("host.old.log"), "the second one\nthe third one\n");
        assert_eq!(read("host.log"), "the fourth one\n");
    }
}
