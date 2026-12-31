//! Gives another process of the same user something that's open in this one: a pipe, a process, a file.
//!
//! On Unix, a socket can carry that. On Windows, whoever gets something takes it out of the other
//! process. So whoever gives something has to keep it open until there's an answer, and has to wait for
//! the first words of the other one before that.

use std::{io, path::Path};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::pipe::system;

/// A file descriptor on Unix, a handle on Windows.
#[cfg(unix)]
pub type Thing = std::os::fd::OwnedFd;
#[cfg(windows)]
pub type Thing = std::os::windows::io::OwnedHandle;

/// The same, but somebody else has it.
#[cfg(unix)]
pub type ThingRef<'a> = std::os::fd::BorrowedFd<'a>;
#[cfg(windows)]
pub type ThingRef<'a> = std::os::windows::io::BorrowedHandle<'a>;

/// What somebody gives, and what it says about that.
pub type Gift = (Vec<u8>, Vec<Thing>);

/// The longest message, in bytes. More than that is a mistake.
const LONGEST: usize = 64 * 1024 * 1024;

/// How long the message is, and how many things belong to it.
const HEAD: usize = 8;

/// Where others can bring something. Only the current user can.
pub struct Listener(system::Listener);

impl Listener {
    pub async fn bind(name: &Path) -> io::Result<Self> {
        system::Listener::bind(name).await.map(Self)
    }

    /// An error is about the one who has come. The listener still works.
    pub async fn accept(&mut self) -> io::Result<Taker> {
        Taker::new(self.0.accept_raw().await?)
    }
}

/// For whoever gets something.
pub struct Taker {
    stream: end::Accepted,
    /// Everything comes out of this one.
    #[cfg(windows)]
    from: Thing,
}

impl Taker {
    fn new(stream: end::Accepted) -> io::Result<Self> {
        Ok(Self {
            #[cfg(windows)]
            from: crate::windows::client_of(&stream)?,
            stream,
        })
    }

    pub async fn say(&mut self, words: &[u8]) -> io::Result<()> {
        self.stream.write_all(&head(words, 0)?).await?;
        self.stream.write_all(words).await?;
        self.stream.flush().await
    }

    /// Waits for the next gift. `None` if nothing more comes.
    pub async fn take(&mut self) -> io::Result<Option<Gift>> {
        #[cfg(unix)]
        return end::take(&mut self.stream).await;
        #[cfg(windows)]
        end::take(&mut self.stream, &self.from).await
    }
}

/// For whoever gives something.
pub struct Giver(end::Connected);

impl Giver {
    /// Fails if nobody listens there, or if it's somebody else's.
    pub async fn connect(name: &Path) -> io::Result<Self> {
        system::connect_raw(name).await.map(Self)
    }

    /// The things have to stay open until there's an answer.
    pub async fn give(&mut self, words: &[u8], things: &[ThingRef<'_>]) -> io::Result<()> {
        let head = head(words, things.len())?;
        end::give(&mut self.0, &head, things).await?;
        self.0.write_all(words).await?;
        self.0.flush().await
    }

    /// Waits for what the other one says.
    pub async fn hear(&mut self) -> io::Result<Vec<u8>> {
        let mut head = [0; HEAD];
        self.0.read_exact(&mut head).await?;
        let (length, _) = sizes(head)?;
        read(&mut self.0, length).await
    }
}

fn head(words: &[u8], things: usize) -> io::Result<[u8; HEAD]> {
    let too_much = || io::Error::new(io::ErrorKind::InvalidInput, "that's too much at once");
    let is_fine = words.len() <= LONGEST && things <= end::MOST_THINGS;
    let numbers = [words.len(), things].map(|number| number as u32);
    let mut head = [0; HEAD];
    head[..4].copy_from_slice(&numbers[0].to_le_bytes());
    head[4..].copy_from_slice(&numbers[1].to_le_bytes());
    is_fine.then_some(head).ok_or_else(too_much)
}

/// The length of the message, and how many things there are.
fn sizes(head: [u8; HEAD]) -> io::Result<(usize, usize)> {
    let [a, b, c, d, e, f, g, h] = head;
    let numbers = [[a, b, c, d], [e, f, g, h]].map(|number| u32::from_le_bytes(number) as usize);
    match numbers {
        [length @ ..=LONGEST, things @ ..=end::MOST_THINGS] => Ok((length, things)),
        _ => Err(odd("it's too long")),
    }
}

fn odd(problem: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, problem)
}

async fn read(stream: &mut (impl AsyncRead + Unpin), length: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    // Nobody has to have the memory for that before it's here.
    let count = stream.take(length as u64).read_to_end(&mut bytes).await?;
    match count == length {
        true => Ok(bytes),
        false => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

#[cfg(windows)]
mod end {
    //! The things are numbers, and only this other process knows what they mean.

    use std::{io, os::windows::io::AsRawHandle};

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::windows::named_pipe::{NamedPipeClient, NamedPipeServer},
    };

    use super::{Gift, HEAD, Thing, ThingRef, read, sizes};
    use crate::windows;

    pub type Accepted = NamedPipeServer;
    pub type Connected = NamedPipeClient;

    pub const MOST_THINGS: usize = 100_000;

    pub async fn give(
        stream: &mut Connected,
        head: &[u8],
        things: &[ThingRef<'_>],
    ) -> io::Result<()> {
        let numbers = things.iter().flat_map(|thing| {
            let number = thing.as_raw_handle() as usize as u64;
            number.to_le_bytes()
        });
        let head: Vec<u8> = head.iter().copied().chain(numbers).collect();
        stream.write_all(&head).await
    }

    pub async fn take(stream: &mut Accepted, from: &Thing) -> io::Result<Option<Gift>> {
        let mut head = [0; HEAD];
        match stream.read_exact(&mut head).await {
            Err(error) if is_gone(&error) => return Ok(None),
            read => read?,
        };
        let (length, count) = sizes(head)?;
        let numbers = read(stream, count * 8).await?;
        let words = read(stream, length).await?;
        let (numbers, _) = numbers.as_chunks();
        let things = numbers.iter().map(|number| {
            let number = u64::from_le_bytes(*number);
            windows::take_from(from, number)
        });
        Ok(Some((words, things.collect::<io::Result<_>>()?)))
    }

    fn is_gone(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
        )
    }
}

#[cfg(unix)]
mod end {
    //! The things come together with the first bytes.

    use std::{
        io::{self, IoSlice, IoSliceMut},
        mem::MaybeUninit,
        os::fd::BorrowedFd,
    };

    use rustix::{
        cmsg_space,
        net::{
            RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
            SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
        },
    };
    use tokio::{io::Interest, net::UnixStream};

    use super::{Gift, HEAD, Thing, odd, read, sizes};

    pub type Accepted = UnixStream;
    pub type Connected = UnixStream;

    /// The systems allow some more.
    pub const MOST_THINGS: usize = 64;

    #[cfg(target_os = "linux")]
    const FLAGS: RecvFlags = RecvFlags::CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    const FLAGS: RecvFlags = RecvFlags::empty();

    pub async fn give(
        stream: &mut Connected,
        head: &[u8],
        things: &[BorrowedFd<'_>],
    ) -> io::Result<()> {
        let mut left = head;
        let mut things = things;
        while !left.is_empty() {
            let send = || {
                let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(MOST_THINGS))];
                let mut more = SendAncillaryBuffer::new(&mut space);
                if !things.is_empty() {
                    more.push(SendAncillaryMessage::ScmRights(things));
                }
                let bytes = [IoSlice::new(left)];
                Ok(sendmsg(&*stream, &bytes, &mut more, SendFlags::empty())?)
            };
            let sent = stream.async_io(Interest::WRITABLE, send).await?;
            left = &left[sent..];
            // They're on their way with the first byte.
            things = &[];
        }
        Ok(())
    }

    pub async fn take(stream: &mut Accepted) -> io::Result<Option<Gift>> {
        let mut head = [0; HEAD];
        let mut things: Vec<Thing> = Vec::new();
        let mut filled = 0;
        while filled < HEAD {
            let receive = || {
                let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(MOST_THINGS))];
                let mut more = RecvAncillaryBuffer::new(&mut space);
                let mut bytes = [IoSliceMut::new(&mut head[filled..])];
                let received = recvmsg(&*stream, &mut bytes, &mut more, FLAGS)?;
                for message in more.drain() {
                    if let RecvAncillaryMessage::ScmRights(all) = message {
                        things.extend(all);
                    }
                }
                Ok(received.bytes)
            };
            match stream.async_io(Interest::READABLE, receive).await? {
                0 if filled == 0 => return Ok(None),
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                length => filled += length,
            }
        }
        // Programs that somebody starts in between can get them. Only Linux can avoid that.
        #[cfg(not(target_os = "linux"))]
        for thing in &things {
            rustix::io::fcntl_setfd(thing, rustix::io::FdFlags::CLOEXEC)?;
        }
        let (length, count) = sizes(head)?;
        let words = read(stream, length).await?;
        match things.len() == count {
            true => Ok(Some((words, things))),
            // This process may not have so many open.
            false => Err(odd("something is missing")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs::File,
        io::{Read, Seek, Write},
    };

    #[cfg(unix)]
    use std::os::fd::AsFd;
    #[cfg(windows)]
    use std::os::windows::io::AsHandle;

    use super::*;

    fn name(folder: &Path) -> std::path::PathBuf {
        match cfg!(windows) {
            true => format!(r"\\.\pipe\sepulkit-test-{}", uuid::Uuid::now_v7()).into(),
            false => folder.join("next.sock"),
        }
    }

    fn borrow(file: &File) -> ThingRef<'_> {
        #[cfg(unix)]
        return file.as_fd();
        #[cfg(windows)]
        file.as_handle()
    }

    #[tokio::test]
    async fn what_somebody_gives_works_at_the_other_end() {
        let folder = tempfile::tempdir().unwrap();
        let name = name(folder.path());
        assert!(Giver::connect(&name).await.is_err(), "nobody is there");
        let mut listener = Listener::bind(&name).await.unwrap();
        // A second visitor is as welcome as the first one.
        for round in 0..2 {
            let mut files = [(); 3].map(|()| tempfile::tempfile_in(folder.path()).unwrap());
            for (index, file) in files.iter_mut().enumerate() {
                write!(file, "{round} {index}").unwrap();
                file.rewind().unwrap();
            }
            let long = vec![b'x'; 300_000];
            let giving = async {
                let mut giver = Giver::connect(&name).await.unwrap();
                assert_eq!(giver.hear().await.unwrap(), b"Who's there?");
                let things = files.each_ref().map(borrow);
                giver.give(b"three", &things).await.unwrap();
                assert_eq!(giver.hear().await.unwrap(), b"thanks");
                giver.give(&long, &[]).await.unwrap();
                assert_eq!(giver.hear().await.unwrap(), b"");
                drop(files);
            };
            let taking = async {
                let mut taker = listener.accept().await.unwrap();
                taker.say(b"Who's there?").await.unwrap();
                let (words, things) = taker.take().await.unwrap().unwrap();
                assert_eq!(words, b"three");
                taker.say(b"thanks").await.unwrap();
                let (words, none) = taker.take().await.unwrap().unwrap();
                assert!(words == long && none.is_empty());
                taker.say(b"").await.unwrap();
                assert!(taker.take().await.unwrap().is_none());
                things
            };
            let ((), things) = tokio::join!(giving, taking);
            // By now, the other one has closed its own.
            for (index, thing) in things.into_iter().enumerate() {
                let mut text = String::new();
                File::from(thing).read_to_string(&mut text).unwrap();
                assert_eq!(text, format!("{round} {index}"));
            }
        }
    }

    /// Whoever gives something may be gone before the other one gets round to listening.
    #[tokio::test]
    async fn last_words_are_heard() {
        let folder = tempfile::tempdir().unwrap();
        let name = name(folder.path());
        let mut listener = Listener::bind(&name).await.unwrap();
        let (giver, taker) = tokio::join!(Giver::connect(&name), listener.accept());
        let (mut giver, mut taker) = (giver.unwrap(), taker.unwrap());
        giver.give(b"It's", &[]).await.unwrap();
        giver.give(b"yours", &[]).await.unwrap();
        drop(giver);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        for expected in [&b"It's"[..], b"yours"] {
            let (words, _) = taker.take().await.unwrap().unwrap();
            assert_eq!(words, expected);
        }
        assert!(taker.take().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn too_much_at_once_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let name = name(folder.path());
        let mut listener = Listener::bind(&name).await.unwrap();
        let (giver, taker) = tokio::join!(Giver::connect(&name), listener.accept());
        let (mut giver, mut taker) = (giver.unwrap(), taker.unwrap());
        assert!(giver.give(&vec![0; LONGEST + 1], &[]).await.is_err());
        let mut head = [0xff; HEAD];
        assert!(sizes(head).is_err());
        head[..4].fill(0);
        assert!(sizes(head).is_err());
        // Somebody goes in the middle of a word.
        giver
            .0
            .write_all(&[9, 0, 0, 0, 0, 0, 0, 0, 1])
            .await
            .unwrap();
        drop(giver);
        assert!(taker.take().await.is_err());
    }
}
