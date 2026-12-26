//! The local connection between host and clients: a named pipe on Windows, a Unix socket
//! elsewhere.
//!
//! Only the current user can open it, and both sides check who the other one is. Other local agent
//! servers were taken over because they trusted whoever connected (CVE-2026-22812,
//! CVE-2026-25253).

use std::{io, path::Path, pin::Pin, task};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader, ReadBuf};

pub struct Listener(system::Listener);

impl Listener {
    /// Call this only as the owner of the folder's lock, because on Unix it replaces what an
    /// earlier host has left behind.
    pub fn bind(pipe: &Path) -> io::Result<Listener> {
        system::Listener::bind(pipe).map(Listener)
    }

    /// An error is about one client or about a lack of resources. The listener still works.
    pub async fn accept(&mut self) -> io::Result<Stream> {
        self.0.accept().await
    }
}

/// Fails with `NotFound` or `ConnectionRefused` if there's no host.
pub async fn connect(pipe: &Path) -> io::Result<Stream> {
    system::connect(pipe).await
}

trait Both: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Both for T {}

pub struct Stream(Box<dyn Both>);

impl Stream {
    /// Anything that carries bytes both ways.
    pub fn new(stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static) -> Stream {
        Stream(Box::new(stream))
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> task::Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        bytes: &[u8],
    ) -> task::Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, bytes)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
    ) -> task::Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
    ) -> task::Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

/// Reads messages, one per line.
pub struct Lines<R> {
    reader: BufReader<R>,
    line: Vec<u8>,
    is_complete: bool,
    longest: usize,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    /// A message of more bytes than `longest` is an error, so that nobody can fill the memory.
    pub fn new(reader: R, longest: usize) -> Self {
        Self {
            reader: BufReader::with_capacity(64 * 1024, reader),
            line: Vec::new(),
            is_complete: false,
            longest,
        }
    }

    /// `None` when the other side has closed the connection, even in the middle of a message.
    ///
    /// Safe to use in `select!`: what was read before the call was dropped isn't lost.
    pub async fn next(&mut self) -> io::Result<Option<&[u8]>> {
        if self.is_complete {
            self.is_complete = false;
            self.line.clear();
            // One huge message shouldn't cost memory forever.
            self.line.shrink_to(1024 * 1024);
        }
        let room = self.longest + 1 - self.line.len();
        let mut reader = (&mut self.reader).take(room as u64);
        reader.read_until(b'\n', &mut self.line).await?;
        self.is_complete = true;
        if self.line.pop_if(|last| *last == b'\n').is_some() {
            return Ok(Some(&self.line));
        }
        if self.line.len() > self.longest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the message is too long",
            ));
        }
        Ok(None)
    }
}
#[cfg(windows)]
mod system {
    use std::{
        ffi::{OsStr, OsString},
        io, mem,
        os::windows::io::AsRawHandle,
        path::Path,
        time::Duration,
    };

    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};

    use super::Stream;

    const ERROR_PIPE_BUSY: i32 = 231;

    pub struct Listener {
        name: OsString,
        user: String,
        /// The instance the next client gets. One is always there, or clients would think that
        /// there's no host.
        waiting: NamedPipeServer,
    }

    impl Listener {
        pub fn bind(name: &Path) -> io::Result<Listener> {
            let user = security::user()?;
            let name = name.as_os_str().to_owned();
            let waiting = create(&name, &user, true)?;
            Ok(Listener {
                name,
                user,
                waiting,
            })
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            let connected = self.waiting.connect().await;
            // Also after an error, because then this instance is used up.
            let next = create(&self.name, &self.user, false)?;
            let current = mem::replace(&mut self.waiting, next);
            connected.map(|()| Stream::new(current))
        }
    }

    /// Being first means that nobody can have put a pipe of their own in the way.
    fn create(name: &OsStr, user: &str, first: bool) -> io::Result<NamedPipeServer> {
        let mut options = ServerOptions::new();
        options.first_pipe_instance(first);
        security::create_for(user, &options, name)
    }

    pub async fn connect(name: &Path) -> io::Result<Stream> {
        loop {
            match ClientOptions::new().open(name) {
                Ok(pipe) => {
                    if security::owner(pipe.as_raw_handle())? != security::user()? {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "the pipe of the Kedge host belongs to someone else",
                        ));
                    }
                    return Ok(Stream::new(pipe));
                }
                // The host is there, but someone else was faster.
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Who may open a pipe, and who owns it. All unsafe code of the pipe is in here.
    mod security {
        #![allow(unsafe_code)]

        use std::{
            ffi::{OsStr, c_void},
            io,
            os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
            ptr::null_mut,
        };

        use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
        use windows_sys::Win32::{
            Foundation::{ERROR_SUCCESS, LocalFree},
            Security::{
                Authorization::{
                    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                    GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
                },
                GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
                SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
            },
            System::Threading::{GetCurrentProcess, OpenProcessToken},
        };

        /// Memory that Windows allocated for us.
        struct Local(*mut c_void);

        impl Drop for Local {
            fn drop(&mut self) {
                // SAFETY: Only made from pointers that Windows says to free like this, and nobody
                // else frees them.
                unsafe { LocalFree(self.0) };
            }
        }

        /// The ID of the user this process runs as.
        pub fn user() -> io::Result<String> {
            let mut token = null_mut();
            // SAFETY: The first handle always refers to this process. The other one is a valid
            // place to write to.
            check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
            // SAFETY: The call succeeded, so this is a valid handle that nobody else owns.
            let token = unsafe { OwnedHandle::from_raw_handle(token) };

            // More than the 84 bytes of the longest answer, and aligned for the pointer in it.
            let mut buffer = [0_usize; 32];
            let mut size = 0;
            // SAFETY: Pointer and size describe `buffer`.
            check(unsafe {
                GetTokenInformation(
                    token.as_raw_handle(),
                    TokenUser,
                    buffer.as_mut_ptr().cast(),
                    size_of_val(&buffer) as u32,
                    &mut size,
                )
            })?;
            // SAFETY: The call succeeded, so the buffer starts with this struct. Its pointer goes
            // to the rest of the buffer, which is alive until the end of this function.
            text(unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid })
        }

        /// The ID of the user who owns this pipe. Nobody can make a pipe that belongs to someone
        /// else, except an administrator.
        pub fn owner(pipe: RawHandle) -> io::Result<String> {
            let (mut owner, mut descriptor) = (null_mut(), null_mut());
            // SAFETY: The handle is open while its owner is borrowed by the caller. The two places
            // to write to are valid, and the parts we don't ask for may be null.
            let result = unsafe {
                GetSecurityInfo(
                    pipe,
                    SE_KERNEL_OBJECT,
                    OWNER_SECURITY_INFORMATION,
                    &mut owner,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut descriptor,
                )
            };
            if result != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(result as i32));
            }
            // `owner` points into this.
            let _descriptor = Local(descriptor);
            text(owner)
        }

        /// Creates an instance of a pipe that belongs to this user, and that nobody else can open.
        pub fn create_for(
            user: &str,
            options: &ServerOptions,
            name: &OsStr,
        ) -> io::Result<NamedPipeServer> {
            let rule: Vec<u16> = format!("O:{user}D:P(A;;FA;;;{user})\0")
                .encode_utf16()
                .collect();
            let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
            // SAFETY: The text ends in a zero, and the place to write to is valid. The size isn't
            // needed, so it may be null.
            check(unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    rule.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    null_mut(),
                )
            })?;
            let descriptor = Local(descriptor);
            let mut attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: 0,
            };
            // SAFETY: Points to a complete `SECURITY_ATTRIBUTES`, which is alive until after the
            // call, and so is the descriptor in it.
            unsafe {
                options.create_with_security_attributes_raw(name, (&raw mut attributes).cast())
            }
        }

        fn text(id: PSID) -> io::Result<String> {
            let mut text = null_mut();
            // SAFETY: Callers pass the valid ID of a user. The place to write to is valid.
            check(unsafe { ConvertSidToStringSidW(id, &mut text) })?;
            let _text = Local(text.cast());
            // SAFETY: The call succeeded, so `text` points to characters that end in a zero.
            let characters = unsafe {
                let length = (0..).take_while(|at| *text.add(*at) != 0).count();
                std::slice::from_raw_parts(text, length)
            };
            String::from_utf16(characters).map_err(io::Error::other)
        }

        fn check(result: i32) -> io::Result<()> {
            match result {
                0 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn the_pipe_of_another_program_is_not_replaced() {
            let name = format!(r"\\.\pipe\kedge-test-{}", uuid::Uuid::now_v7());
            let _theirs = ServerOptions::new().create(&name).unwrap();

            assert!(Listener::bind(Path::new(&name)).is_err());
        }

        #[tokio::test]
        async fn nobody_else_is_in_the_access_list() {
            let name = format!(r"\\.\pipe\kedge-test-{}", uuid::Uuid::now_v7());
            let _listener = Listener::bind(Path::new(&name)).unwrap();
            // `icacls` can't read pipes, but .NET can.
            let script = format!(
                "$ErrorActionPreference = 'Stop'; \
                 $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', '{}', 'InOut'); \
                 $pipe.Connect(5000); \
                 $pipe.GetAccessControl().GetSecurityDescriptorSddlForm('Access, Owner')",
                &name[r"\\.\pipe\".len()..]
            );
            let output = tokio::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .output()
                .await
                .unwrap();
            let rule = String::from_utf8_lossy(&output.stdout);
            let user = security::user().unwrap();

            assert!(rule.starts_with(&format!("O:{user}")), "{rule}");
            assert_eq!(rule.matches("(A;").count(), 1, "{rule}");
            assert!(rule.contains(&format!(";;;{user})")), "{rule}");
        }
    }
}

#[cfg(unix)]
mod system {
    use std::{fs, io, os::unix::fs::PermissionsExt, path::Path};

    use tokio::net::{UnixListener, UnixStream};

    use super::Stream;

    pub struct Listener(UnixListener);

    impl Listener {
        pub fn bind(path: &Path) -> io::Result<Listener> {
            // The caller owns the folder, so this belonged to a host that's gone.
            match fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            let listener = UnixListener::bind(path).map_err(|error| match error.kind() {
                io::ErrorKind::InvalidInput => io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "the path {} is too long for a socket. Set KEDGE_PIPE to a shorter one",
                        path.display()
                    ),
                ),
                _ => error,
            })?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            Ok(Listener(listener))
        }

        pub async fn accept(&mut self) -> io::Result<Stream> {
            let (stream, _) = self.0.accept().await?;
            check(&stream, "a client")?;
            Ok(Stream::new(stream))
        }
    }

    pub async fn connect(path: &Path) -> io::Result<Stream> {
        let stream = UnixStream::connect(path).await?;
        check(&stream, "the Kedge host")?;
        Ok(Stream::new(stream))
    }

    /// The system says who's on the other side, whatever the access rights of the file are.
    fn check(stream: &UnixStream, who: &str) -> io::Result<()> {
        if stream.peer_cred()?.uid() == rustix::process::geteuid().as_raw() {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{who} belongs to another user"),
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn only_the_owner_can_open_the_socket_and_a_dead_one_is_replaced() {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("host.sock");
            drop(Listener::bind(&path).unwrap());
            assert!(path.exists(), "a killed host leaves its socket behind");

            let mut listener = Listener::bind(&path).unwrap();
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let (accepted, connected) = tokio::join!(listener.accept(), connect(&path));
            assert!(accepted.is_ok() && connected.is_ok());
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    #[tokio::test]
    async fn messages_of_any_size_get_through_both_ways() {
        let folder = tempfile::tempdir().unwrap();
        let place = crate::place::Place::new(folder.path()).unwrap();
        let mut listener = Listener::bind(&place.pipe).unwrap();
        let echo = tokio::spawn(async move {
            // Two clients one after the other, so that a second instance is needed.
            for _ in 0..2 {
                let (read, mut write) = tokio::io::split(listener.accept().await.unwrap());
                let mut lines = Lines::new(read, 10_000_000);
                while let Some(line) = lines.next().await.unwrap() {
                    let mut line = line.to_vec();
                    line.push(b'\n');
                    write.write_all(&line).await.unwrap();
                }
            }
        });

        for _ in 0..2 {
            let (read, mut write) = tokio::io::split(connect(&place.pipe).await.unwrap());
            let mut lines = Lines::new(read, 10_000_000);
            for size in [0, 1, 70_000, 3_000_000] {
                let message = vec![b'x'; size];
                let sent = async {
                    write.write_all(&message).await.unwrap();
                    write.write_all(b"\n").await.unwrap();
                };
                let (received, ()) = tokio::join!(lines.next(), sent);
                assert_eq!(received.unwrap(), Some(&message[..]), "{size} bytes");
            }
        }
        echo.await.unwrap();
    }

    #[tokio::test]
    async fn a_message_that_never_ends_is_an_error() {
        let mut lines = Lines::new(&b"0123456789\nshort\n"[..], 9);
        assert!(lines.next().await.is_err());

        let mut lines = Lines::new(&b"012345678\nhalf a mess"[..], 9 + 2);
        assert_eq!(lines.next().await.unwrap(), Some(&b"012345678"[..]));
        assert_eq!(lines.next().await.unwrap(), None);
    }
}
