//! Which programs run in the job of a command, when, and how they end.
//!
//! Windows tells the owner of a job about each process that begins or ends in there. It doesn't matter who has
//! started it, or what becomes of its exit code on the way: in a pipe, a loop or a script. But it only says its
//! number. So somebody has to look who that is at once, before it's gone. That's one thread for all commands.
//!
//! It's only about those that somebody has an [interest](Interests) in. Nothing in here ends a process, or keeps
//! one from ending.

use std::{
    collections::HashMap,
    ffi::c_void,
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use windows_sys::{
    Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation},
    Win32::{
        Foundation::{INVALID_HANDLE_VALUE, STATUS_SUCCESS, UNICODE_STRING},
        System::{
            IO::{CreateIoCompletionPort, GetQueuedCompletionStatus, PostQueuedCompletionStatus},
            SystemServices::{
                JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS, JOB_OBJECT_MSG_EXIT_PROCESS,
                JOB_OBJECT_MSG_NEW_PROCESS,
            },
            Threading::{GetExitCodeProcess, INFINITE},
        },
    },
};

use super::{
    super::{Interest, Interests, Program, Programs},
    Ahead,
    job::{self, Job, LOOKING, basic_information, created, folder_of, is_alive, when},
    own, words,
};

/// Comes back to whoever wants to know that everything before it was looked at. Windows doesn't use this one.
const ECHO: u32 = u32::MAX;

/// How long that may take. Usually it's less than a millisecond.
const LONGEST_ECHO: Duration = Duration::from_secs(5);

/// What the programs of one command do. Dropping this only means that nobody wants to know it any more.
pub struct Watched {
    key: usize,
    about: Arc<About>,
}

#[derive(Default)]
struct About {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    interests: Option<Interests>,
    /// Those that are there, by their number.
    alive: HashMap<usize, Alive>,
    seen: Vec<Seen>,
    /// How many there were, and how many more had been in the job before that.
    count: u32,
    before: u32,
    /// How many echoes somebody has asked for, and how many have come back.
    asked: u64,
    echoes: u64,
    /// For how long nobody was looking, or not at all of them.
    has_gaps: bool,
}

#[derive(Clone, Copy)]
struct Alive {
    /// Its number can belong to another process later, but that one is younger.
    created: u64,
    /// Where it is in [`State::seen`].
    own: Option<usize>,
    /// The same for the nearest one that it was started by, or itself.
    within: Option<usize>,
    /// Nothing that it starts counts any more.
    is_enough: bool,
    /// Nobody in the job has started it.
    is_shell: bool,
}

struct Seen {
    program: Program,
    /// Only as long as it's there.
    process: Option<OwnedHandle>,
}

/// See [`Packed`](super::super::Packed).
#[derive(Clone, Serialize, Deserialize)]
pub struct Parts {
    seen: Vec<Program>,
    alive: Vec<AliveParts>,
    count: u32,
    before: u32,
    has_gaps: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct AliveParts {
    id: usize,
    created: u64,
    own: Option<usize>,
    within: Option<usize>,
    is_enough: bool,
    #[serde(default)]
    is_shell: bool,
    has_handle: bool,
}

/// Where all jobs send their messages.
struct Post {
    port: OwnedHandle,
    all: Mutex<HashMap<usize, Arc<About>>>,
}

/// `None` if there can't be one.
fn post() -> Option<&'static Post> {
    static POST: OnceLock<Option<Post>> = OnceLock::new();
    let post = POST.get_or_init(|| {
        // SAFETY: Without a file, this only makes a new one. One thread at a time reads from it.
        let port = own(unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1) });
        Some(Post {
            port: port.ok()?,
            all: Mutex::default(),
        })
    });
    let post = post.as_ref()?;
    static READER: OnceLock<bool> = OnceLock::new();
    let reader = || thread::Builder::new().name("programs".into());
    let reads = READER.get_or_init(|| reader().spawn(|| post.read()).is_ok());
    reads.then_some(post)
}

impl Post {
    fn all(&self) -> MutexGuard<'_, HashMap<usize, Arc<About>>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self) {
        // Most programs only live for a moment.
        let _ahead = Ahead::new();
        loop {
            let (mut message, mut key, mut about) = (0, 0, null_mut());
            // SAFETY: The port stays open for ever, and there are places for all three answers.
            let has_one = unsafe {
                GetQueuedCompletionStatus(
                    self.port.as_raw_handle(),
                    &mut message,
                    &mut key,
                    &mut about,
                    INFINITE,
                )
            };
            if has_one == 0 {
                // Nothing waits for the end of an operation here, so that never happens.
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            let wanted = self.all().get(&key).cloned();
            if let Some(wanted) = wanted {
                wanted.hear(message, about as usize);
            }
        }
    }
}

impl About {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hear(&self, message: u32, id: usize) {
        match message {
            JOB_OBJECT_MSG_NEW_PROCESS => self.state().begins(id),
            JOB_OBJECT_MSG_EXIT_PROCESS | JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS => {
                self.state().ends(id);
            }
            ECHO => {
                self.state().echoes += 1;
                self.changed.notify_all();
            }
            _ => {}
        }
    }
}

impl State {
    fn begins(&mut self, id: usize) {
        let Some(process) = job::open(id, LOOKING) else {
            // It was too fast.
            self.has_gaps = true;
            self.count += 1;
            return;
        };
        let (Some(created), Some(info)) = (created(&process), basic_information(&process)) else {
            return;
        };
        if self.alive.get(&id).is_some_and(|it| it.created == created) {
            // Windows says it once more if somebody else listens from now on.
            return;
        }
        self.count += 1;
        let parent = self.alive.get(&info.InheritedFromUniqueProcessId);
        let parent = parent.filter(|it| it.created <= created).copied();
        let mut alive = Alive {
            created,
            own: None,
            within: parent.and_then(|it| it.within),
            is_enough: parent.is_some_and(|it| it.is_enough),
            is_shell: parent.is_none(),
        };
        let counts = |interest: &Interest| {
            *interest != Interest::OfShell || parent.is_some_and(|it| it.is_shell)
        };
        if !alive.is_enough
            && let Some(line) = line_of(&process)
            && let Some(interest) = self.interests.and_then(|interests| interests(&line))
            && counts(&interest)
        {
            alive.own = Some(self.seen.len());
            alive.is_enough = interest == Interest::Itself;
            self.seen.push(Seen {
                program: Program {
                    line,
                    folder: folder_of(id),
                    interest,
                    within: alive.within,
                    begun: when(created),
                    ended: None,
                },
                process: Some(process),
            });
            alive.within = alive.own;
        }
        self.alive.insert(id, alive);
    }

    fn ends(&mut self, id: usize) {
        let Some(gone) = self.alive.remove(&id) else {
            return;
        };
        if let Some(own) = gone.own {
            self.seen[own].has_ended();
        }
    }
}

impl Seen {
    fn has_ended(&mut self) {
        let Some(process) = self.process.take() else {
            return;
        };
        let mut code = 0;
        // SAFETY: The handle is open, and there's a place for the answer.
        let known = unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) };
        let ended = job::ended(&process).filter(|_| known != 0);
        self.program.ended = ended.map(|at| (when(at), code.cast_signed()));
    }
}

impl Watched {
    /// Hears about everything that begins and ends in this job from now on, and what's in there already.
    pub fn new(job: &Job, interests: Interests) -> Option<Self> {
        let about = State {
            interests: Some(interests),
            ..State::default()
        };
        Self::listen(job, about)
    }

    fn listen(job: &Job, state: State) -> Option<Self> {
        static KEYS: AtomicUsize = AtomicUsize::new(1);
        let post = post()?;
        let key = KEYS.fetch_add(1, Ordering::Relaxed);
        let about = Arc::new(About {
            state: Mutex::new(state),
            changed: Condvar::new(),
        });
        post.all().insert(key, about.clone());
        let watched = Self { key, about };
        watched.add(job).ok()?;
        Some(watched)
    }

    /// The same for another job of this command.
    pub fn add(&self, job: &Job) -> io::Result<()> {
        let post = post().ok_or_else(|| io::Error::other("nobody listens"))?;
        job.reports_to(&post.port, self.key)
    }

    /// Something has run somewhere else before anybody could look.
    pub fn has_missed_something(&self) {
        self.about.state().has_gaps = true;
    }

    /// Nothing of this command has run yet. `total` says how many there have ever been in its job.
    pub fn starts_now(&self, total: u32) {
        self.catch_up();
        let mut state = self.about.state();
        state.before = total.saturating_sub(state.count);
    }

    /// Waits until everything was looked at that has happened until now.
    fn catch_up(&self) {
        let Some(post) = post() else { return };
        let mut state = self.about.state();
        state.asked += 1;
        let wanted = state.asked;
        // SAFETY: The port is open. The last argument may be null.
        let sent = unsafe {
            PostQueuedCompletionStatus(post.port.as_raw_handle(), ECHO, self.key, null_mut())
        };
        if sent != 0 {
            let waits = |state: &mut State| state.echoes < wanted;
            let waited = self
                .about
                .changed
                .wait_timeout_while(state, LONGEST_ECHO, waits);
            drop(waited);
        }
    }

    /// What's known by now. Those that are still there have no end. `total` says how many there have ever been
    /// in the job. Windows doesn't promise to tell about all of them.
    pub fn look(&self, total: u32) -> Programs {
        self.catch_up();
        let state = self.about.state();
        Programs {
            all: state.seen.iter().map(|seen| seen.program.clone()).collect(),
            has_gaps: state.has_gaps || total > state.before + state.count,
        }
    }

    /// Another process goes on with this. It needs the handles, too.
    pub fn pack(&self) -> (Parts, Vec<OwnedHandle>) {
        self.catch_up();
        let state = self.about.state();
        let mut handles = Vec::new();
        let alive = state.alive.iter().map(|(id, it)| {
            let process = it.own.and_then(|own| state.seen[own].process.as_ref());
            let process = process.and_then(|process| process.try_clone().ok());
            let has_handle = process.is_some();
            handles.extend(process);
            AliveParts {
                id: *id,
                created: it.created,
                own: it.own,
                within: it.within,
                is_enough: it.is_enough,
                is_shell: it.is_shell,
                has_handle,
            }
        });
        let parts = Parts {
            alive: alive.collect(),
            seen: state.seen.iter().map(|it| it.program.clone()).collect(),
            count: state.count,
            before: state.before,
            has_gaps: state.has_gaps,
        };
        (parts, handles)
    }
}

/// What another process has known about a command until it has given that away.
pub struct Before {
    parts: Parts,
    handles: Vec<OwnedHandle>,
}

impl Before {
    pub fn unpack(
        parts: Parts,
        next: &mut impl FnMut() -> io::Result<OwnedHandle>,
    ) -> io::Result<Self> {
        let count = parts.alive.iter().filter(|it| it.has_handle).count();
        let handles = (0..count).map(|_| next()).collect::<io::Result<_>>()?;
        Ok(Self { parts, handles })
    }

    /// The same once more, for whoever has to give it away again at once.
    pub fn pack(&self) -> io::Result<(Parts, Vec<OwnedHandle>)> {
        let handles = self.handles.iter().map(OwnedHandle::try_clone);
        Ok((self.parts.clone(), handles.collect::<io::Result<_>>()?))
    }

    /// Goes on with it. Nobody was looking in the meantime.
    pub fn go_on(self, job: &Job, interests: Interests) -> Option<Watched> {
        let Self { parts, handles } = self;
        let mut handles = handles.into_iter();
        let mut state = State {
            interests: Some(interests),
            seen: parts
                .seen
                .into_iter()
                .map(|program| Seen {
                    program,
                    process: None,
                })
                .collect(),
            count: parts.count,
            before: parts.before,
            has_gaps: parts.has_gaps,
            ..State::default()
        };
        for it in parts.alive {
            let process = it.has_handle.then(|| handles.next()).flatten();
            let exists = |at: &usize| *at < state.seen.len();
            let (own, within) = (it.own.filter(exists), it.within.filter(exists));
            if let Some(own) = own {
                state.seen[own].process = process;
            }
            let alive = Alive {
                created: it.created,
                own,
                within,
                is_enough: it.is_enough,
                is_shell: it.is_shell,
            };
            state.alive.insert(it.id, alive);
        }
        let watched = Watched::listen(job, state)?;
        // From now on, each end comes as a message. But who has ended before that?
        let mut state = watched.about.state();
        let has_ended = |seen: &mut Seen| seen.process.as_ref().is_some_and(|it| !is_alive(it));
        for seen in state
            .seen
            .iter_mut()
            .filter_map(|seen| has_ended(seen).then_some(seen))
        {
            seen.has_ended();
        }
        drop(state);
        Some(watched)
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        if let Some(post) = post() {
            post.all().remove(&self.key);
        }
    }
}

/// The program and its arguments, as it was started. Everybody may ask for that.
fn line_of(process: &OwnedHandle) -> Option<Vec<String>> {
    // The longest line that Windows allows, with its head.
    let mut buffer = vec![0u64; (2 * 32_768 + size_of::<UNICODE_STRING>()).div_ceil(8)];
    let mut length = 0;
    // SAFETY: The handle is open. Pointer and size describe `buffer`.
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast::<c_void>(),
            (buffer.len() * 8) as u32,
            &mut length,
        )
    };
    if status != STATUS_SUCCESS {
        return None;
    }
    // SAFETY: Windows has written one of these to the start, and there's room for it.
    let head = unsafe { buffer.as_ptr().cast::<UNICODE_STRING>().read() };
    let units = usize::from(head.Length) / 2;
    let start = (head.Buffer as usize).checked_sub(buffer.as_ptr() as usize)?;
    let units = (start + 2 * units <= buffer.len() * 8 && start % 2 == 0).then_some(units)?;
    // SAFETY: It's behind the head, in the same buffer, as the line before this has made sure.
    let line = unsafe { std::slice::from_raw_parts(head.Buffer.cast_const(), units) };
    Some(take_apart(&String::from_utf16_lossy(line)))
}

/// `cmd` has rules of its own. Behind `/c`, there's a whole line in quotes, and those within it aren't masked.
fn take_apart(line: &str) -> Vec<String> {
    let all = words(line);
    let is_cmd = all.first().is_some_and(|program| {
        let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
        ["cmd", "cmd.exe"]
            .iter()
            .any(|cmd| name.eq_ignore_ascii_case(cmd))
    });
    let behind = line.to_ascii_lowercase().find(" /c ").filter(|_| is_cmd);
    let Some(at) = behind.map(|at| at + 4) else {
        return all;
    };
    let given = line[at..].trim();
    let inside = given.strip_prefix('"').and_then(|it| it.strip_suffix('"'));
    let inside = inside.filter(|it| it.contains('"')).unwrap_or(given);
    [words(&line[..at]), words(inside)].concat()
}
