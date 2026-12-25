//! What the app, the host and the extension process say to each other: JSON with a length in front.

use std::io::{self, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

pub mod ui;

/// No message is longer than this, in either direction. Checked before reading the message, so an
/// extension can't make the host allocate.
pub const MAX_MESSAGE: usize = 16 << 20;

/// Host to extension process. There is never more than one request without a reply.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Request {
    /// Runs the module and then its tests, without touching any state the user has.
    /// The tests are skipped for a version that has already passed them.
    Load {
        javascript: String,
        test: bool,
    },
    /// Describes the panel for the first time, starting from what the previous version saved.
    Start {
        saved: Option<Box<RawValue>>,
    },
    /// Something the user did.
    Event(ui::Event),
    Memory,
}

/// Extension process to host.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Reply {
    Loaded {
        /// How many tests passed.
        tests: usize,
        micros: LoadMicros,
        log: Vec<String>,
    },
    Shown {
        /// Missing when nothing changed.
        panel: Option<Box<RawValue>>,
        /// What the next version, or this one after a restart, starts from.
        saved: Option<Box<RawValue>>,
        /// An event handler threw. The panel still works, but the author should know.
        threw: Option<String>,
        micros: u64,
        log: Vec<String>,
    },
    /// The version can't go on.
    Failed(Failure),
    Memory(Memory),
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadMicros {
    /// Creating the engine with its standard library.
    pub engine: u64,
    /// Running the module.
    pub module: u64,
    pub tests: u64,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Memory {
    /// What the engine has allocated for this extension.
    pub engine: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureKind {
    /// The module or `view` threw.
    Threw,
    TestFailed,
    /// Stopped by the engine's own limit.
    TooSlow,
    TooMuchMemory,
    /// Stopped by the host because it kept running without a reply.
    NoReply,
    /// It hardly got to run at all, because the computer was busy or something held it up. That
    /// says nothing about the extension.
    Stalled,
    /// The process ended by itself or was ended by a limit of the operating system.
    Died,
    /// What it asked the app to draw isn't valid or is too big.
    BadPanel,
}

impl Failure {
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// A panel that can't be shown.
impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::new(FailureKind::BadPanel, message)
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

/// Host to builder: one TypeScript file.
#[derive(Debug, Serialize, Deserialize)]
pub struct Build {
    pub source: String,
}

/// Builder to host.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Built {
    /// Missing when there are problems.
    pub javascript: Option<String>,
    pub problems: Vec<Problem>,
    pub transpile_micros: u64,
    pub check_micros: u64,
}

/// Something the author has to fix. Lines and columns start at 1.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub line: usize,
    pub column: usize,
    /// The TypeScript error number, or 0 when the text couldn't be parsed.
    pub code: i32,
    pub message: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            line,
            column,
            code,
            message,
        } = self;
        write!(f, "{line}:{column} TS{code}: {message}")
    }
}

pub fn write(output: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut bytes = vec![0; 4];
    serde_json::to_writer(&mut bytes, message)?;
    let length = bytes.len() - 4;
    if length > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{length} byte message"),
        ));
    }
    bytes[..4].copy_from_slice(&(length as u32).to_le_bytes());
    output.write_all(&bytes)?;
    output.flush()
}

/// The next message, or `None` when the other side is gone.
pub fn read<T: DeserializeOwned>(input: &mut impl Read) -> io::Result<Option<T>> {
    let mut length = [0; 4];
    match input.read_exact(&mut length) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{length} byte message"),
        ));
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_survive_the_trip() {
        let mut bytes = Vec::new();
        let javascript = String::from("let x = \"é\n\"");
        write(
            &mut bytes,
            &Request::Load {
                javascript,
                test: true,
            },
        )
        .unwrap();
        write(&mut bytes, &Request::Memory).unwrap();
        let mut input = bytes.as_slice();
        assert!(matches!(
            read(&mut input).unwrap(),
            Some(Request::Load { javascript, .. }) if javascript == "let x = \"é\n\""
        ));
        assert!(matches!(read(&mut input).unwrap(), Some(Request::Memory)));
        assert!(read::<Request>(&mut input).unwrap().is_none());
    }

    #[test]
    fn a_huge_length_is_refused_before_allocating() {
        let error = read::<Reply>(&mut [0xff, 0xff, 0xff, 0xff, 0].as_slice()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
