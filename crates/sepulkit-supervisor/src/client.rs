//! Asks a supervisor for something.

use std::{io, path::Path, time::Duration};

use sepulkit_link::pipe::{self, Lines, Stream};
use serde::{Serialize, de::DeserializeOwned};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

use crate::message::{self, ToClient, ToSupervisor};

/// In bytes. The longest message has a whole state in it.
const LONGEST: usize = 1024 * 1024;

/// `pipe` is the one of the host. Fails with `NotFound` or `ConnectionRefused` if there's no
/// supervisor, and with `TimedOut` if it's stuck.
pub async fn ask(pipe: &Path, question: &ToSupervisor, patience: Duration) -> io::Result<ToClient> {
    let ask = async {
        let mut stream = pipe::connect(&message::pipe(pipe)).await?;
        write(&mut stream, question).await?;
        let mut lines = lines(stream);
        read(&mut lines).await?.ok_or_else(|| {
            let problem = "the supervisor has closed the connection";
            io::Error::new(io::ErrorKind::ConnectionReset, problem)
        })
    };
    match timeout(patience, ask).await {
        Ok(answer) => answer,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the supervisor doesn't answer",
        )),
    }
}

/// Whether an error of [`ask`] means that there's no supervisor.
pub fn is_nobody_there(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

pub(crate) fn lines<R: AsyncRead + Unpin>(read: R) -> Lines<R> {
    Lines::new(read, LONGEST)
}

/// The next message. `None` at the end of the connection. Whatever nobody understands comes from
/// another version, and is skipped.
pub(crate) async fn read<R, T>(lines: &mut Lines<R>) -> io::Result<Option<T>>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    while let Some(line) = lines.next().await? {
        match serde_json::from_slice(line) {
            Ok(message) => return Ok(Some(message)),
            Err(error) => tracing::warn!(%error, "somebody has sent something strange"),
        }
    }
    Ok(None)
}

pub(crate) async fn write<W>(to: &mut W, message: &impl Serialize) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line).await?;
    to.flush().await
}

pub(crate) type Read = tokio::io::ReadHalf<Stream>;
pub(crate) type Write = tokio::io::WriteHalf<Stream>;
