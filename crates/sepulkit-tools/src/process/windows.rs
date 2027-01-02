//! Programs on Windows. What keeps them together is in [`job`].
#![allow(unsafe_code)]

use std::{
    ffi::{OsStr, OsString, c_void},
    io,
    marker::PhantomData,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::{
    Foundation::{
        ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
        PIPE_ACCESS_OUTBOUND, ReadFile, WriteFile,
    },
    System::{
        Diagnostics::Debug::{
            GetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX,
            SetErrorMode,
        },
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS},
        Threading::{
            ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, CreateEventW,
            DeleteProcThreadAttributeList, GetCurrentProcess, GetCurrentThread, GetExitCodeProcess,
            GetPriorityClass, GetThreadPriority, IDLE_PRIORITY_CLASS, INFINITE,
            InitializeProcThreadAttributeList, NORMAL_PRIORITY_CLASS,
            PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            ResetEvent, SetEvent, SetPriorityClass, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
            UpdateProcThreadAttribute, WaitForMultipleObjects, WaitForSingleObject,
        },
    },
};

use super::{
    A_LOT, Channels, End, Finished, GATHER, Input, LAST_OUTPUT, Launch, Next, Outcome, PATIENCE,
    PAUSE, PIPE_SIZE, Paused, Talk, Variables, Watch, keep, next_measure,
};

mod create;
pub use create::is_from_store;
#[cfg(test)]
pub use create::stuck;
use create::{Order, create};
mod job;
mod programs;
pub use job::MARK;
use job::{Family, is_alive};
mod left;
pub use left::{Left, LeftParts, Overview, Places, origin};
mod lock;
pub use lock::Lock;

/// How often to look for processes that have left the job of a program. Tests do it more often,
/// because looking at the wrong moment once kept programs from starting.
const LOOK_INTERVAL: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 1000 });

/// What the notes of a program say about it.
pub enum Progress {
    /// Its command doesn't run yet.
    Starting,
    /// It runs in the process with the number `shell`.
    Running { shell: usize },
    /// Only the cleaning up is missing, and there's no need to wait for that.
    Done { shell: usize, code: i32 },
}

/// Dropping this ends the program and everything it has started.
pub struct Running {
    // Goes first, so that nothing uses the pipes any more when they close.
    family: Family,
    process: OwnedHandle,
    /// Whether it goes ahead of other programs as long as its command doesn't run.
    goes_ahead: bool,
    /// Whether it's told that its message is complete, see [`Launch`].
    is_plain: bool,
    message: Option<OwnedHandle>,
    notes: Incoming,
    output: Incoming,
}

/// See [`Packed`](super::Packed).
#[derive(Serialize, Deserialize)]
pub struct Parts {
    #[serde(default)]
    goes_ahead: bool,
    family: job::Parts,
}

/// Until when the command of a program has to begin, or when it has.
enum Start {
    Until(Instant),
    At(Instant),
}

impl Running {
    pub fn start(launch: &Launch) -> io::Result<Running> {
        if launch.lock.is_none() {
            return Self::start_with(launch, None);
        }
        if is_from_store(launch.program) {
            let problem = "a program from the Store doesn't fit into a lock";
            return Err(io::Error::new(io::ErrorKind::Unsupported, problem));
        }
        let late = lock::late_channels();
        match Self::start_with(launch, Some(late)) {
            // Now it's known which ones they get.
            Err(_) if lock::late_channels() != late => {
                Self::start_with(launch, Some(lock::late_channels()))
            }
            result => result,
        }
    }

    fn start_with(launch: &Launch, late: Option<Channels>) -> io::Result<Running> {
        let mut variables = launch.variables.clone();
        let mut family = Family::new(&mut variables)?;
        let input = open(&wide(OsStr::new("NUL")), GENERIC_READ)?;
        let (message, their_message) = pipe(PIPE_ACCESS_OUTBOUND, GENERIC_READ)?;
        // Some programs, such as those from Git for Windows, ask what kind of pipe they got.
        let write = GENERIC_WRITE | FILE_READ_ATTRIBUTES;
        let (notes, their_notes) = pipe(PIPE_ACCESS_INBOUND, write)?;
        let (output, their_output) = pipe(PIPE_ACCESS_INBOUND, write)?;

        let channels = Channels {
            message: their_message.as_raw_handle() as usize,
            notes: their_notes.as_raw_handle() as usize,
        };
        let arguments = (launch.arguments)(late.unwrap_or(channels));
        let (program, mut line) = match launch.is_plain && is_script_of_cmd(launch.program) {
            true => script_line(launch.program, &arguments)?,
            false => (
                launch.program.to_owned(),
                line(launch.program, &arguments, launch.is_plain),
            ),
        };
        line.push(0);

        // A command is waiting for it, or will be soon. If it weren't ready by then, that would cost
        // seconds on a busy PC. What it starts itself doesn't inherit this.
        // SAFETY: Only asks about this process.
        let priority = match unsafe { GetPriorityClass(GetCurrentProcess()) } {
            // Someone wants us to stay in the background, and that goes for our programs, too.
            IDLE_PRIORITY_CLASS | BELOW_NORMAL_PRIORITY_CLASS => 0,
            _ if launch.is_plain => 0,
            _ => ABOVE_NORMAL_PRIORITY_CLASS,
        };
        let order = Order {
            program: wide(&program),
            line,
            folder: wide(launch.folder.as_os_str()),
            variables: block(&variables),
            handles: vec![input, their_message, their_notes, their_output],
            usual: match launch.is_plain {
                true => [1, 3, 2],
                false => [0, 3, 3],
            },
            priority,
            keeps_one: !launch.is_plain,
            lock: launch.lock.cloned(),
            late: late.filter(|_| !launch.is_plain),
        };
        // It sleeps until it's in the job, so it can't have started anything before. If we're killed in the
        // meantime, whoever has started us ends it, see `sepulkit_contain::sleepers`.
        //
        // Windows could also create it inside the job. Don't do that: if it's from the Store, and the first of
        // its package, all others that the user starts later get into our job, too, and end with our command.
        // Two more ways are no better. If it's awake at once, or belongs to us as to a debugger, and we're
        // killed at the wrong moment, Windows ends all others from its package.
        let created = create(&program, order)?;
        family.add(created.process())?;
        let process = created.wake();
        Ok(Running {
            family,
            process,
            goes_ahead: priority != 0,
            is_plain: launch.is_plain,
            message: Some(message),
            notes: Incoming::new(notes)?,
            output: Incoming::new(output)?,
        })
    }

    /// Whether the program is still there.
    pub fn is_alive(&self) -> bool {
        // SAFETY: The handle is valid for as long as `self` lives.
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }

    #[cfg(test)]
    pub fn kill(&mut self) {
        self.family.end();
    }

    fn go_ahead(&self, goes_ahead: bool) {
        let class = if goes_ahead {
            ABOVE_NORMAL_PRIORITY_CLASS
        } else {
            NORMAL_PRIORITY_CLASS
        };
        if self.goes_ahead {
            // SAFETY: The handle is valid for as long as `self` lives.
            unsafe { SetPriorityClass(self.process.as_raw_handle(), class) };
        }
    }

    /// Sends the program its message and waits until it has ended. Then ends what it left behind.
    ///
    /// `longest_start` is for [`Progress::Starting`], and the limit of the watch begins after it. A plain
    /// program runs at once. `progress` sees all notes so far.
    pub fn finish(
        mut self,
        message: &[u8],
        longest_start: Duration,
        progress: impl Fn(&[u8]) -> Progress,
        watch: Watch,
    ) -> io::Result<Outcome> {
        let _ahead = Ahead::new();
        settle();
        let start = match self.is_plain {
            true => Start::At(Instant::now()),
            false => Start::Until(Instant::now() + longest_start),
        };
        self.family.begin();
        if let Some(interests) = watch.interests {
            self.family.listen(interests, true);
        }
        let mut outgoing = self.message.take().map(Outgoing::new).transpose()?;
        if let Some(outgoing) = outgoing.as_mut().filter(|_| !message.is_empty()) {
            outgoing.send(message.to_vec());
        }
        self.follow(start, Vec::new(), outgoing, progress, watch)
    }

    fn follow(
        mut self,
        mut start: Start,
        mut notes: Vec<u8>,
        mut message: Option<Outgoing>,
        progress: impl Fn(&[u8]) -> Progress,
        watch: Watch,
    ) -> io::Result<Outcome> {
        let Watch {
            limit,
            goes_on,
            stop,
            output,
            effort,
            interests: _,
            talk,
            stays,
        } = watch;
        let (input, mut errors) = match talk {
            Some(Talk { input, errors }) => (Some(input), Some(errors)),
            None => (None, None),
        };
        let mut take_notes = |notes: &mut Vec<u8>, bytes: &[u8]| match &mut errors {
            Some(errors) => errors(bytes),
            None => keep(notes, bytes),
        };
        let has_room = || input.is_none_or(|input| !input.is_full());
        let started = Instant::now();
        let mut next_look = started + LOOK_INTERVAL;
        let mut measure_at = next_measure(started, started);
        self.notes.start();
        self.output.start();
        // When to take more output, and when to say that there's nothing new.
        let mut next_output = None;
        let mut next_silence = None;

        let mut end = loop {
            if let Some(input) = input {
                // Before looking at anything, so that nothing gets lost that comes in the meantime.
                input.bell.silence();
            }
            let now = Instant::now();
            let is_due = |time: Option<Instant>| time.is_some_and(|time| time <= now);
            let deadline = match start {
                Start::Until(until) => until,
                Start::At(begun) => limit.end(begun),
            };
            let is_over = deadline <= now;
            if let Some(outgoing) = message.as_mut().filter(|it| self.is_plain && it.is_idle()) {
                match input.map_or(Next::End, Input::next) {
                    Next::Text(text) => outgoing.send(text),
                    Next::Nothing => {}
                    // Closing it says that there's no more.
                    Next::End => message = None,
                }
            }
            if next_look <= now {
                // They'll be ended with the others anyway. But if this process is killed before
                // that, only those that were found end with it.
                self.family.look_for_strays(true);
                next_look = Instant::now() + LOOK_INTERVAL;
                if measure_at <= now {
                    effort(self.family.effort(), &self.family.asks());
                    measure_at = next_measure(started, now);
                }
            }
            if is_due(next_output) {
                next_output = None;
            }
            if next_output.is_none() && has_room() {
                self.output.start();
            }
            if is_due(next_silence) {
                next_silence = None;
                output(None);
            }
            let next = [next_output, next_silence].into_iter().flatten();
            let next = next.fold(deadline.min(next_look), Instant::min);
            // Whoever shows the output may have kept us from noticing that the program has ended.
            let wait = if is_over {
                Duration::ZERO
            } else {
                next.saturating_duration_since(Instant::now())
            };
            // If several are ready, the first one wins. A program that floods us with output
            // can't keep us from noticing the others.
            let mut handles = vec![self.process.as_raw_handle(), stop.now.handle()];
            let mut add = |handle: Option<HANDLE>| {
                handles.extend(handle);
                handle.map(|_| handles.len() - 1)
            };
            let notes_at = add(self.notes.event());
            // If one of these is ready, there may be nothing left to pause.
            let can_pause = matches!(start, Start::At(_));
            let pause_at = add(can_pause.then(|| stop.pause.handle()));
            let outgoing = message.as_ref().filter(|_| self.is_plain);
            let message_at = add(outgoing.and_then(Outgoing::event));
            let output_at = add(self.output.event());
            add(input.map(|input| input.bell.handle()));
            let ready = wait_for_any(&handles, wait)?;
            // Maybe it has ended just before that, or said so.
            let has_news = ready.is_some_and(|at| at <= 1 || Some(at) == notes_at);
            if is_over && !has_news {
                let runs = matches!(start, Start::At(_));
                if let Some(goes_on) = goes_on.filter(|_| runs) {
                    effort(self.family.effort(), &self.family.asks());
                    if goes_on() {
                        continue;
                    }
                }
                break End::TimedOut;
            }
            match ready {
                None => {}
                Some(0) => {
                    let mut code = 0;
                    // SAFETY: A valid handle and a valid place to write to.
                    check(unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) })?;
                    break End::Exited(code.cast_signed());
                }
                Some(1) => break End::Stopped,
                at if at == pause_at => {
                    // The next pause needs another call.
                    stop.pause.silence();
                    // The next host looks for them, too. But if nobody has the program for a moment,
                    // only those that were found end.
                    self.family.look_for_strays(true);
                    self.notes.pause(|bytes| take_notes(&mut notes, bytes));
                    self.output.pause(|bytes| output(Some(bytes)));
                    output(None);
                    if let Progress::Done { code, .. } = progress(&notes) {
                        break End::Exited(code);
                    }
                    let ran = match start {
                        Start::Until(_) => Duration::ZERO,
                        Start::At(begun) => begun.elapsed(),
                    };
                    let running = Box::new(self);
                    return Ok(Outcome::Paused(Paused {
                        running,
                        notes,
                        ran,
                    }));
                }
                at if at == notes_at => {
                    self.notes.take(|bytes| take_notes(&mut notes, bytes));
                    match progress(&notes) {
                        Progress::Starting => {}
                        Progress::Running { .. } => {
                            if let Start::Until(_) = start {
                                start = Start::At(Instant::now());
                                self.go_ahead(false);
                            }
                        }
                        Progress::Done { code, .. } => break End::Exited(code),
                    }
                    self.notes.start();
                }
                at if at == message_at => message.iter_mut().for_each(Outgoing::is_through),
                at if at == output_at => {
                    let length = self.output.take(|bytes| output(Some(bytes)));
                    next_output = (length < A_LOT).then(|| Instant::now() + GATHER);
                    next_silence = Some(Instant::now() + PAUSE);
                }
                // There's something new in the input.
                Some(_) => {}
            }
        };
        drop(message);
        // The next command waits for it, see `settle`.
        self.go_ahead(true);
        let stays = stays.filter(|stays| stays.after(end));
        let left_running = match (end, progress(&notes)) {
            (End::Exited(_), Progress::Running { shell } | Progress::Done { shell, .. }) => {
                self.family.left_running_by(shell, stays.is_some())
            }
            _ => Vec::new(),
        };
        let programs = self.family.programs();
        let (are_gone, left) = match stays {
            Some(stays) => self.family.end_command(stays.about),
            None => (self.family.end(), None),
        };
        if are_gone {
            leaving().append(&mut self.family.leaving);
        }

        // Everything that was written is in the pipes by now. This doesn't wait until they're
        // closed, because another thread may have started a program at the wrong moment, which
        // then got a copy of the other end.
        self.notes.take_rest(|bytes| take_notes(&mut notes, bytes));
        if let (End::Exited(_), Progress::Done { code, .. }) = (end, progress(&notes)) {
            // It was gone before we had read this. Its own exit code says less.
            end = End::Exited(code);
        }
        self.output.take_rest(|bytes| output(Some(bytes)));
        output(None);
        Ok(Outcome::Finished(Finished {
            end,
            notes,
            survivors: !are_gone,
            left_running,
            left,
            programs,
        }))
    }

    pub(super) fn pack<'a>(&'a self, things: &mut Vec<BorrowedHandle<'a>>) -> Parts {
        let pipes = [&self.notes, &self.output].map(|it| it.pipe.as_handle());
        things.push(self.process.as_handle());
        things.extend(pipes);
        Parts {
            goes_ahead: self.goes_ahead,
            family: self.family.pack(things),
        }
    }

    pub(super) fn unpack(
        parts: Parts,
        next: &mut impl FnMut() -> io::Result<OwnedHandle>,
    ) -> io::Result<Self> {
        let (process, notes, output) = (next()?, next()?, next()?);
        let (notes, output) = (Incoming::new(notes)?, Incoming::new(output)?);
        // Goes last. From then on, dropping it ends the program.
        let mut family = Family::unpack(parts.family, next)?;
        family.know(&process);
        Ok(Self {
            family,
            process,
            goes_ahead: parts.goes_ahead,
            is_plain: false,
            message: None,
            notes,
            output,
        })
    }

    pub(super) fn let_go(mut self) {
        self.family.let_go();
    }
}

impl Paused {
    /// Goes on where [`Running::finish`] has paused.
    pub fn finish(
        mut self,
        progress: impl Fn(&[u8]) -> Progress,
        watch: Watch,
    ) -> io::Result<Outcome> {
        let _ahead = Ahead::new();
        if let Some(interests) = watch.interests {
            self.running.family.listen(interests, false);
        }
        let now = Instant::now();
        let begun = now.checked_sub(self.ran).unwrap_or(now);
        let start = Start::At(begun);
        self.running
            .follow(start, self.notes, None, progress, watch)
    }
}

/// Processes that have ended, but may not have closed their files and folders yet. PowerShell takes 20
/// ms for that, and ten times as long on a busy PC.
fn leaving() -> MutexGuard<'static, Vec<OwnedHandle>> {
    static LEAVING: Mutex<Vec<OwnedHandle>> = Mutex::new(Vec::new());
    let mut leaving = LEAVING.lock().unwrap_or_else(PoisonError::into_inner);
    leaving.retain(is_alive);
    leaving
}

/// Waits for them, so that a command can delete the folder that the last one was in, or replace the
/// program that it has run. Usually they're long gone, because the model had to think in between.
/// That's why the last command doesn't do the waiting.
pub fn settle() {
    let begun = Instant::now();
    loop {
        // Others may be waiting for the same one.
        let next = leaving().first().map(OwnedHandle::try_clone);
        let Some(Ok(process)) = next else {
            return;
        };
        let left = PATIENCE.saturating_sub(begun.elapsed());
        if left.is_zero() {
            // Nobody should have to wait for these again.
            leaving().clear();
            return;
        }
        // SAFETY: The handle is open.
        unsafe { WaitForSingleObject(process.as_raw_handle(), left.as_millis() as u32) };
    }
}

/// While this exists, its thread goes ahead of the programs that it looks after, even while they
/// start. If many start at once, it could otherwise be kept from running for seconds, and it's the
/// one that finds strays and keeps to the time limit.
struct Ahead {
    before: i32,
    /// It has to end on the thread that it began on.
    thread: PhantomData<*const ()>,
}

impl Ahead {
    fn new() -> Ahead {
        // SAFETY: Both calls are only about this thread.
        let before = unsafe {
            let before = GetThreadPriority(GetCurrentThread());
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            before
        };
        Ahead {
            before,
            thread: PhantomData,
        }
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        // SAFETY: As above.
        unsafe { SetThreadPriority(GetCurrentThread(), self.before) };
    }
}

/// Wakes up the thread that looks after a program.
pub struct Bell(OwnedHandle);

impl Bell {
    pub fn new() -> io::Result<Bell> {
        event().map(Bell)
    }

    pub fn ring(&self) {
        // SAFETY: The handle is valid for as long as `self` lives.
        unsafe { SetEvent(self.handle()) };
    }

    fn silence(&self) {
        // SAFETY: As above.
        unsafe { ResetEvent(self.handle()) };
    }

    fn handle(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
}

/// Makes Windows report errors to the program that caused them, instead of opening a dialog and
/// waiting for someone to close it. Programs started from now on inherit that. Without it, a
/// program that lacks a DLL would hang until its time is up.
pub fn no_error_dialogs() {
    // SAFETY: These only read and set flags of this process.
    unsafe {
        SetErrorMode(
            GetErrorMode()
                | SEM_FAILCRITICALERRORS
                | SEM_NOGPFAULTERRORBOX
                | SEM_NOOPENFILEERRORBOX,
        )
    };
}

/// Our end of a pipe that a program writes to.
struct Incoming {
    pipe: OwnedHandle,
    transfer: Transfer,
    is_open: bool,
}

impl Incoming {
    fn new(pipe: OwnedHandle) -> io::Result<Incoming> {
        Ok(Incoming {
            pipe,
            transfer: Transfer::new(vec![0; 64 * 1024])?,
            is_open: true,
        })
    }

    /// Signalled once something has arrived.
    fn event(&self) -> Option<HANDLE> {
        (self.is_open && self.transfer.is_pending).then(|| self.transfer.event.as_raw_handle())
    }

    fn is_ready(&self) -> bool {
        self.event().is_some_and(|event| {
            // SAFETY: The handle is valid for as long as `self` lives.
            unsafe { WaitForSingleObject(event, 0) == WAIT_OBJECT_0 }
        })
    }

    /// Asks for more, unless that has been done already.
    fn start(&mut self) {
        let transfer = &mut self.transfer;
        if !self.is_open || transfer.is_pending {
            return;
        }
        // SAFETY: The handle is open. The buffer and the structure are on the heap, and
        // `Transfer` keeps them until Windows is done with them.
        let started = unsafe {
            ReadFile(
                self.pipe.as_raw_handle(),
                transfer.buffer.as_mut_ptr(),
                transfer.buffer.len() as u32,
                null_mut(),
                &mut *transfer.state,
            )
        };
        transfer.is_pending = started != 0 || last_error() == ERROR_IO_PENDING;
        self.is_open = transfer.is_pending;
    }

    /// Hands over what has arrived and returns its length. Only call this once the event is
    /// signalled.
    fn take(&mut self, receive: impl FnOnce(&[u8])) -> usize {
        let Some(length) = self.transfer.result(&self.pipe) else {
            // The other end is closed.
            self.is_open = false;
            return 0;
        };
        receive(&self.transfer.buffer[..length]);
        length
    }

    /// Doesn't ask for more any longer. Hands over what has just come.
    fn pause(&mut self, receive: impl FnOnce(&[u8])) {
        if let Some(length) = self.transfer.cancel(&self.pipe) {
            receive(&self.transfer.buffer[..length]);
        }
    }

    /// Hands over what's in the pipe, without waiting for more.
    fn take_rest(&mut self, mut receive: impl FnMut(&[u8])) {
        let mut left = LAST_OUTPUT;
        self.start();
        while left > 0 && self.is_ready() {
            left = left.saturating_sub(self.take(&mut receive).max(1));
            self.start();
        }
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        self.transfer.cancel(&self.pipe);
    }
}

/// Our end of the pipe that a program reads from. It doesn't matter if something never arrives, because
/// that means that the program has ended.
struct Outgoing {
    pipe: OwnedHandle,
    transfer: Transfer,
}

impl Outgoing {
    fn new(pipe: OwnedHandle) -> io::Result<Outgoing> {
        let transfer = Transfer::new(Vec::new())?;
        Ok(Outgoing { pipe, transfer })
    }

    /// Whether it can take the next message.
    fn is_idle(&self) -> bool {
        !self.transfer.is_pending
    }

    /// If another one is still on its way, its rest gets lost.
    fn send(&mut self, message: Vec<u8>) {
        self.transfer.cancel(&self.pipe);
        let transfer = &mut self.transfer;
        transfer.buffer = message;
        // SAFETY: As in `Incoming::start`.
        let started = unsafe {
            WriteFile(
                self.pipe.as_raw_handle(),
                transfer.buffer.as_ptr(),
                transfer.buffer.len() as u32,
                null_mut(),
                &mut *transfer.state,
            )
        };
        transfer.is_pending = started != 0 || last_error() == ERROR_IO_PENDING;
    }

    /// Signalled once everything is in the pipe.
    fn event(&self) -> Option<HANDLE> {
        let transfer = &self.transfer;
        transfer.is_pending.then(|| transfer.event.as_raw_handle())
    }

    /// Everything is in the pipe.
    fn is_through(&mut self) {
        self.transfer.result(&self.pipe);
    }
}

impl Drop for Outgoing {
    fn drop(&mut self) {
        self.transfer.cancel(&self.pipe);
    }
}

/// What Windows works on while a read or a write goes on. Whoever owns this has to call `cancel`
/// before dropping it.
struct Transfer {
    buffer: Vec<u8>,
    state: Box<OVERLAPPED>,
    event: OwnedHandle,
    is_pending: bool,
}

// SAFETY: `state` holds a handle and no pointer into any thread's own memory.
unsafe impl Send for Transfer {}

impl Transfer {
    fn new(buffer: Vec<u8>) -> io::Result<Transfer> {
        let event = event()?;
        let state = Box::new(OVERLAPPED {
            hEvent: event.as_raw_handle(),
            ..OVERLAPPED::default()
        });
        Ok(Transfer {
            buffer,
            state,
            event,
            is_pending: false,
        })
    }

    /// Waits for the end and returns the number of bytes, or `None` if it failed.
    fn result(&mut self, pipe: &OwnedHandle) -> Option<usize> {
        let mut length = 0;
        // SAFETY: The handle is open, and `state` belongs to an operation on it.
        let worked =
            unsafe { GetOverlappedResult(pipe.as_raw_handle(), &*self.state, &mut length, 1) };
        self.is_pending = false;
        (worked != 0).then_some(length as usize)
    }

    /// Returns the number of bytes if it was faster than this.
    fn cancel(&mut self, pipe: &OwnedHandle) -> Option<usize> {
        if !self.is_pending {
            return None;
        }
        // SAFETY: As in `result`, which then waits until Windows no longer uses the buffer.
        unsafe { CancelIoEx(pipe.as_raw_handle(), &*self.state) };
        self.result(pipe)
    }
}

/// Settings for a new process. `'a` keeps the handles alive, because Windows only stores a pointer
/// to them.
struct Attributes<'a> {
    list: Vec<usize>,
    handles: PhantomData<&'a [RawHandle]>,
}

impl<'a> Attributes<'a> {
    /// The new process gets these handles and no others.
    fn new(handles: &'a [RawHandle]) -> io::Result<Attributes<'a>> {
        // If the program is from the Store, its children stay with it instead of leaving its job
        // and ours. For other programs this changes nothing. The number is Microsoft's
        // PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_DISABLE_PROCESS_TREE.
        static KEEP_CHILDREN: u32 = 2;
        /// These two, and maybe a [lock](lock::ATTRIBUTE).
        const MOST: u32 = 3;

        let mut size = 0;
        // SAFETY: Without a list, the call only reports the size it needs.
        unsafe { InitializeProcThreadAttributeList(null_mut(), MOST, 0, &mut size) };
        let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: The buffer has the requested size and the alignment of a pointer.
        check(unsafe {
            InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), MOST, 0, &mut size)
        })?;
        let mut attributes = Attributes {
            list,
            handles: PhantomData,
        };
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY, &KEEP_CHILDREN)?;
        Ok(attributes)
    }

    fn set<T: ?Sized>(&mut self, attribute: u32, value: &'a T) -> io::Result<()> {
        // SAFETY: The list was initialised in `new`. Pointer and size describe `value`, which
        // outlives the list.
        check(unsafe {
            UpdateProcThreadAttribute(
                self.list(),
                0,
                attribute as usize,
                (&raw const *value).cast(),
                size_of_val(value),
                null_mut(),
                null(),
            )
        })
    }

    fn list(&mut self) -> *mut c_void {
        self.list.as_mut_ptr().cast()
    }
}

impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        // SAFETY: Initialised in `new` and not used afterwards.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

/// Our end can be waited for together with other things. The other one is an ordinary pipe that a
/// program inherits. An anonymous pipe can't do the first part, so this one has a name.
fn pipe(direction: u32, their_access: u32) -> io::Result<(OwnedHandle, OwnedHandle)> {
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let name = format!(r"\\.\pipe\sepulkit-tools-{}-{number}", std::process::id());
    let name = wide(OsStr::new(&name));
    // SAFETY: The name ends in a zero, and the last argument may be null. The flag makes the call
    // fail if someone else already uses the name.
    let ours = own(unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            direction | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            PIPE_SIZE,
            PIPE_SIZE,
            0,
            null(),
        )
    })?;
    // There's only one place, so this fails if someone else was faster.
    let theirs = open(&name, their_access)?;
    Ok((ours, theirs))
}

/// Opens something that a program may inherit.
fn open(name: &[u16], access: u32) -> io::Result<OwnedHandle> {
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: The name ends in a zero, and `security` outlives the call.
    own(unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &security,
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    })
}

/// It stays signalled until something else is started with it.
fn event() -> io::Result<OwnedHandle> {
    // SAFETY: Default security and no name.
    own(unsafe { CreateEventW(null(), 1, 0, null()) })
}

/// Returns the position of the first handle that's signalled, or `None` if the time runs out.
fn wait_for_any(handles: &[HANDLE], limit: Duration) -> io::Result<Option<usize>> {
    // Rounded up, or the last millisecond would become a busy loop.
    let limit = limit.as_micros().div_ceil(1000);
    let limit = u32::try_from(limit).unwrap_or(INFINITE - 1);
    // SAFETY: Pointer and length describe `handles`, all of which the caller keeps open.
    match unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, limit) } {
        WAIT_TIMEOUT => Ok(None),
        WAIT_FAILED => Err(io::Error::last_os_error()),
        position => Ok(Some((position - WAIT_OBJECT_0) as usize)),
    }
}

/// The command line for a program.
fn line(program: &OsStr, arguments: &[OsString], is_plain: bool) -> Vec<u16> {
    let mut line = Vec::new();
    quote(&mut line, program);
    for argument in arguments {
        line.push(u16::from(b' '));
        // `cmd` doesn't understand its own options if they're in quotes. Others look for files if
        // there's a `*` that isn't.
        let is_simple = |unit: u16| {
            char::from_u32(unit.into())
                .is_some_and(|char| char.is_ascii_alphanumeric() || r"-_./\:=,+@".contains(char))
        };
        if is_plain && !argument.is_empty() && argument.encode_wide().all(is_simple) {
            line.extend(argument.encode_wide());
        } else {
            quote(&mut line, argument);
        }
    }
    line
}

pub fn is_script_of_cmd(program: &OsStr) -> bool {
    let ending = Path::new(program).extension().unwrap_or_default();
    ending.eq_ignore_ascii_case("cmd") || ending.eq_ignore_ascii_case("bat")
}

/// The same for a script of `cmd`, together with the program that runs it. Windows would do that by
/// itself, but gets it wrong if there's a space in the path.
///
/// `cmd` has no way to write quotes, `%` or line breaks into an argument, so there can't be any.
fn script_line(script: &OsStr, arguments: &[OsString]) -> io::Result<(OsString, Vec<u16>)> {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let program = Path::new(&system)
        .join(r"System32\cmd.exe")
        .into_os_string();
    let mut line = OsString::from("cmd.exe /e:ON /v:OFF /d /s /c \"");
    for (index, word) in [script.to_owned()].iter().chain(arguments).enumerate() {
        let is_strange = |unit| {
            ["\"", "%", "\r", "\n"]
                .iter()
                .any(|it| wide(OsStr::new(it))[0] == unit)
        };
        if word.encode_wide().any(is_strange) {
            let problem = "a script of cmd can't have quotes, % or line breaks in its arguments";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, problem));
        }
        line.push(if index > 0 { " \"" } else { "\"" });
        line.push(word);
        line.push("\"");
    }
    line.push("\"");
    Ok((program, line.encode_wide().collect()))
}

/// Adds an argument the way that C programs and .NET take a command line apart again.
fn quote(line: &mut Vec<u16>, argument: &OsStr) {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    line.push(QUOTE);
    let mut backslashes = 0;
    for unit in argument.encode_wide() {
        match unit {
            BACKSLASH => backslashes += 1,
            // Backslashes only count as special in front of a quote.
            QUOTE => {
                line.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        line.push(unit);
    }
    line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
    line.push(QUOTE);
}

/// The other way round: takes a command line apart like C programs and .NET do. Its first word is the program,
/// and there, quotes are all that counts.
fn words(line: &str) -> Vec<String> {
    let is_space = |char: char| char == ' ' || char == '\t';
    let mut words = Vec::new();
    let mut rest = line.trim_start_matches(is_space).chars().peekable();
    while rest.peek().is_some() {
        let (mut word, mut is_quoted, mut backslashes) = (String::new(), false, 0);
        while let Some(char) = rest.next_if(|char| is_quoted || !is_space(*char)) {
            let counts = !words.is_empty();
            match char {
                '\\' if counts => {
                    backslashes += 1;
                    continue;
                }
                '"' => {
                    // Two of them stand for one, and a single one masks the quote.
                    word.extend(std::iter::repeat_n('\\', backslashes / 2));
                    let is_masked = backslashes % 2 == 1;
                    backslashes = 0;
                    if is_masked || counts && is_quoted && rest.next_if_eq(&'"').is_some() {
                        word.push('"');
                    } else {
                        is_quoted = !is_quoted;
                    }
                }
                _ => {
                    word.extend(std::iter::repeat_n('\\', backslashes));
                    backslashes = 0;
                    word.push(char);
                }
            }
        }
        word.extend(std::iter::repeat_n('\\', backslashes));
        words.push(word);
        while rest.next_if(|char| is_space(*char)).is_some() {}
    }
    words
}

fn block(variables: &Variables) -> Vec<u16> {
    let mut block = Vec::new();
    for (name, value) in variables.iter() {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn own(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Only used on handles that Windows has just created for us.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn last_error() -> u32 {
    io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(0)
        .cast_unsigned()
}
