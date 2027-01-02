//! Every program gets a guardian: a process that does nothing but wait for it and for us.
//!
//! On Linux the guardian adopts whatever the program and its descendants leave behind, also
//! processes that have detached themselves. So it can find and end them all. It does that when it's told to,
//! and when we end, even if we're killed. It needs neither root nor systemd. Elsewhere it can only end the
//! program's process group.
//!
//! When the program has ended, it says whether something is left. That ends then, unless there are [servers of
//! build tools](left) among it. Those stay, and so does their guardian.
//!
//! The guardian is a copy of this process that never returns from [`guard`]. Between `fork` and
//! `exec` or `_exit` a copy of a program with threads may only use functions that are
//! async-signal-safe: no memory allocation, no locks and no panics. That's why the code for both
//! new processes looks the way it does.
#![allow(unsafe_code)]

use std::{
    ffi::{CStr, CString, OsStr},
    fs::File,
    io,
    mem::zeroed,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::ffi::OsStrExt,
    },
    ptr::{null, null_mut},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use libc::{c_char, c_int, pid_t};
use serde::{Deserialize, Serialize};

use super::{
    A_LOT, Channels, End, Finished, GATHER, Input, LAST_OUTPUT, Launch, Next, NoLock, Outcome,
    PATIENCE, PAUSE, Paused, Rights, Stays, Talk, Watch, keep,
};

mod left;
use left::Rest;
pub use left::{Left, LeftParts, Overview, origin};

/// How long processes have to clean up after being asked to end. Then they're killed.
const GRACE: Duration = Duration::from_millis(500);

/// There's none yet. On Linux, a program could still ask Docker or systemd to start something outside, unless the
/// kernel is 7.1 or newer.
#[derive(Clone)]
pub enum Lock {}

impl Lock {
    pub fn new(_rights: &Rights) -> Result<Self, NoLock> {
        Err(NoLock::Unknown)
    }
}

/// Dropping this ends the program and everything it has started.
pub struct Running {
    /// The guardian acts as soon as this is closed, whatever the reason. `None` once it was.
    control: Option<OwnedFd>,
    status: OwnedFd,
    /// Whether it's told that its message is complete, see [`Launch`].
    is_plain: bool,
    message: Option<OwnedFd>,
    notes: OwnedFd,
    output: OwnedFd,
    guardian: Guardian,
    /// Once the guardian has started it.
    program: Option<pid_t>,
}

/// See [`Packed`](super::Packed).
#[derive(Serialize, Deserialize)]
pub struct Parts {
    guardian: pid_t,
    program: Option<pid_t>,
}

/// Our child. It has to be waited for, or it stays in the list of processes after its end. If another
/// process has started it, the system does that, and waiting for it here returns at once.
struct Guardian(pid_t);

/// Guardians that were still busy when nobody wanted to wait for them any more.
static LEFT: Mutex<Vec<pid_t>> = Mutex::new(Vec::new());

impl Guardian {
    fn wait(self) {
        // SAFETY: If it's our child, it's ending or has ended.
        unsafe { libc::waitpid(self.0, null_mut(), 0) };
        std::mem::forget(self);
    }

    /// Waits for those that have ended in the meantime.
    fn clean_up() {
        let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: This only waits for our children, and returns 0 as long as one is still there.
        left.retain(|guardian| unsafe { libc::waitpid(*guardian, null_mut(), libc::WNOHANG) == 0 });
    }
}

impl Drop for Guardian {
    fn drop(&mut self) {
        let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
        left.push(self.0);
    }
}

/// What the guardian reports: a letter and a number. An older one doesn't know the last of them, and ends what's
/// left at once.
const STARTED: u8 = b'S';
const FAILED: u8 = b'F';
const ENDED: u8 = b'E';
const LEFT_SOMETHING: u8 = b'L';
const RECORD: usize = 5;

impl Running {
    pub fn start(launch: &Launch) -> io::Result<Running> {
        if let Some(lock) = launch.lock {
            match *lock {}
        }
        Guardian::clean_up();
        let input = File::open("/dev/null")?;
        let (their_message, message) = pipe()?;
        let (notes, their_notes) = pipe()?;
        let (output, their_output) = pipe()?;
        // If that's more than this user may have, it keeps its usual size.
        // SAFETY: The descriptor is open.
        #[cfg(target_os = "linux")]
        unsafe {
            libc::fcntl(
                output.as_raw_fd(),
                libc::F_SETPIPE_SZ,
                super::PIPE_SIZE as c_int,
            )
        };
        let (their_control, control) = pipe()?;
        let (status, their_status) = pipe()?;
        for ours in [&message, &notes, &output, &status] {
            never_block(ours)?;
        }
        // Scripts like to use the numbers from 3 to 9 themselves.
        let their_message = move_up(&their_message)?;
        let their_notes = move_up(&their_notes)?;

        let program = text(launch.program)?;
        let mut arguments = vec![program.clone()];
        for argument in (launch.arguments)(Channels {
            message: their_message.as_raw_fd() as usize,
            notes: their_notes.as_raw_fd() as usize,
        }) {
            arguments.push(text(&argument)?);
        }
        let mut variables = Vec::new();
        for (name, value) in launch.variables.iter() {
            let pair = [name.as_bytes(), b"=", value.as_bytes()].concat();
            variables.push(CString::new(pair)?);
        }
        let folder = text(launch.folder.as_os_str())?;
        let arguments = pointers(&arguments);
        let variables = pointers(&variables);
        let plan = Plan {
            program: &program,
            arguments: &arguments,
            variables: &variables,
            folder: &folder,
            is_plain: launch.is_plain,
            input: input.as_raw_fd(),
            output: their_output.as_raw_fd(),
            message: their_message.as_raw_fd(),
            notes: their_notes.as_raw_fd(),
            control: their_control.as_raw_fd(),
            status: their_status.as_raw_fd(),
        };

        // SAFETY: `plan` only refers to things that live until the end of this function, and the
        // copy never gets there. Signals stay blocked while it exists, because our handlers would
        // do the wrong thing in it.
        let guardian = unsafe {
            let (mut all, mut before) = (zeroed(), zeroed());
            libc::sigfillset(&mut all);
            libc::pthread_sigmask(libc::SIG_SETMASK, &all, &mut before);
            let guardian = libc::fork();
            if guardian == 0 {
                guard(&plan);
            }
            let failure = (guardian < 0).then(io::Error::last_os_error);
            libc::pthread_sigmask(libc::SIG_SETMASK, &before, null_mut());
            if let Some(failure) = failure {
                return Err(failure);
            }
            guardian
        };
        Ok(Running {
            control: Some(control),
            status,
            is_plain: launch.is_plain,
            message: Some(message),
            notes,
            output,
            guardian: Guardian(guardian),
            program: None,
        })
    }

    /// Sends the program its message and waits until it has ended. Then ends what it left behind.
    pub fn finish(self, message: &[u8], watch: Watch) -> io::Result<Outcome> {
        self.follow(Instant::now(), Vec::new(), message.to_vec(), watch)
    }

    fn follow(
        mut self,
        begun: Instant,
        mut notes: Vec<u8>,
        mut message: Vec<u8>,
        watch: Watch,
    ) -> io::Result<Outcome> {
        let Watch {
            limit,
            goes_on,
            stop,
            output,
            effort,
            // Nobody tells us who they are.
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
        // How much of the message the program has got.
        let mut sent = 0;
        let mut buffer = vec![0; 64 * 1024];
        // How long to wait for the end, once it was told to come to it.
        let mut patience = None;
        let mut end = None;
        let mut failure = None;
        let mut reports = Vec::new();
        let mut survivors = false;
        let mut rest = None;
        // When to take more output, and when to say that there's nothing new.
        let mut next_output = None;
        let mut next_silence = None;
        #[cfg(target_os = "linux")]
        let started = Instant::now();
        #[cfg(target_os = "linux")]
        let mut next_measure = super::next_measure(started, started);
        #[cfg(target_os = "linux")]
        let measure = |guardian| {
            let overview = Overview::now();
            effort(
                overview.effort_below(guardian),
                &overview.asks_below(guardian),
            );
        };
        #[cfg(not(target_os = "linux"))]
        let _ = effort;
        let [mut notes_open, mut output_open] = [true, true];

        loop {
            if let Some(input) = input {
                // Before looking at anything, so that nothing gets lost that comes in the meantime.
                input.bell.silence();
            }
            let now = Instant::now();
            let until = patience.unwrap_or_else(|| limit.end(begun));
            let is_due = |time: Option<Instant>| time.is_some_and(|time| time <= now);
            // Whoever shows the output may have kept us from noticing that the program has ended.
            let has_news = || {
                let mut status = [wait_for(&self.status, libc::POLLIN, true)];
                poll(&mut status, Duration::ZERO).is_ok_and(|ready| ready > 0)
            };
            if until <= now && !has_news() {
                if let Some(goes_on) = goes_on.filter(|_| patience.is_none()) {
                    #[cfg(target_os = "linux")]
                    measure(self.guardian.0);
                    if goes_on() {
                        continue;
                    }
                }
                if self.control.take().is_none() {
                    survivors = true;
                    break;
                }
                end.get_or_insert(End::TimedOut);
                patience = Some(Instant::now() + PATIENCE);
                continue;
            }
            #[cfg(target_os = "linux")]
            if next_measure <= now {
                next_measure = super::next_measure(started, now);
                // Once it has to end, most of it may be gone. Then this would say that it has done nothing and that it
                // can't ask anybody.
                if patience.is_none() {
                    measure(self.guardian.0);
                }
            }
            if is_due(next_output) {
                next_output = None;
            }
            if is_due(next_silence) {
                next_silence = None;
                output(None);
            }
            if self.is_plain && self.message.is_some() && sent == message.len() {
                match input.map_or(Next::End, Input::next) {
                    Next::Text(text) => (message, sent) = (text, 0),
                    Next::Nothing => {}
                    // Closing it says that there's no more.
                    Next::End => self.message = None,
                }
            }
            let is_sent = sent == message.len();
            let has_room = input.is_none_or(|input| !input.is_full());
            let next = [next_output, next_silence].into_iter().flatten();
            #[cfg(target_os = "linux")]
            let next = next.chain([next_measure]);
            let next = next.fold(until, Instant::min);
            let to_program = self.message.as_ref().filter(|_| !is_sent);
            // There has to be something that goes on, and nobody else can send the rest of this.
            let can_pause = self.control.is_some()
                && self.program.is_some()
                && end.is_none()
                && failure.is_none()
                && reports.is_empty()
                && is_sent;
            let mut waiting = [
                wait_for(&self.status, libc::POLLIN, true),
                wait_for(&stop.now.0, libc::POLLIN, self.control.is_some()),
                match to_program {
                    Some(pipe) => wait_for(pipe, libc::POLLOUT, true),
                    None => wait_for(&self.status, 0, false),
                },
                wait_for(&self.notes, libc::POLLIN, notes_open),
                wait_for(
                    &self.output,
                    libc::POLLIN,
                    output_open && next_output.is_none() && has_room,
                ),
                wait_for(&stop.pause.0, libc::POLLIN, can_pause),
                match input {
                    Some(input) => wait_for(&input.bell.0, libc::POLLIN, true),
                    None => wait_for(&self.status, 0, false),
                },
            ];
            let wait = next.saturating_duration_since(Instant::now());
            if poll(&mut waiting, wait)? == 0 {
                continue;
            }
            let [
                status_ready,
                stopped,
                message_ready,
                notes_ready,
                output_ready,
                paused,
                _,
            ] = waiting.map(|one| one.revents != 0);
            if paused && !status_ready && !stopped {
                stop.pause.silence();
                output(None);
                // The program has got all of it.
                self.message = None;
                let (running, ran) = (Box::new(self), begun.elapsed());
                return Ok(Outcome::Paused(Paused {
                    running,
                    notes,
                    ran,
                }));
            }

            let mut is_over = false;
            if status_ready {
                let length = read(&self.status, &mut buffer)?.unwrap_or(0);
                reports.extend_from_slice(&buffer[..length]);
                let (complete, _) = reports.as_chunks::<RECORD>();
                for &[kind, a, b, c, d] in complete {
                    let number = i32::from_ne_bytes([a, b, c, d]);
                    match kind {
                        STARTED => self.program = Some(number),
                        FAILED => failure = Some(io::Error::from_raw_os_error(number)),
                        LEFT_SOMETHING => is_over = true,
                        _ => {
                            end.get_or_insert(End::Exited(number));
                            patience.get_or_insert_with(|| Instant::now() + PATIENCE);
                        }
                    }
                }
                reports.drain(..complete.as_flattened().len());
                if length == 0 {
                    // The guardian has ended, and that means that everything has.
                    break;
                }
            }
            if stopped && self.control.is_some() {
                end.get_or_insert(End::Stopped);
                is_over = true;
            }
            if is_over && self.control.is_some() {
                let found = end
                    .zip(stays)
                    .and_then(|(end, stays)| self.servers(end, stays));
                if let Some((found, is_rest_gone)) = found {
                    survivors = !is_rest_gone;
                    rest = Some(found);
                    break;
                }
                self.control = None;
                patience = Some(Instant::now() + PATIENCE);
            }
            if message_ready && let Some(pipe) = &self.message {
                sent += write(pipe, &message[sent..]);
            }
            if notes_ready {
                match read(&self.notes, &mut buffer)? {
                    Some(0) => notes_open = false,
                    length => take_notes(&mut notes, &buffer[..length.unwrap_or(0)]),
                }
            }
            if output_ready {
                match read(&self.output, &mut buffer)? {
                    Some(0) => output_open = false,
                    length => {
                        let length = length.unwrap_or(0);
                        output(Some(&buffer[..length]));
                        let now = Instant::now();
                        next_output = (length < A_LOT).then(|| now + GATHER);
                        next_silence = Some(now + PAUSE);
                    }
                }
            }
        }

        // Everything that was written is in the pipes by now.
        let mut left = LAST_OUTPUT;
        while left > 0
            && let Some(length @ 1..) = read(&self.notes, &mut buffer)?
        {
            left = left.saturating_sub(length);
            take_notes(&mut notes, &buffer[..length]);
        }
        let mut left = LAST_OUTPUT;
        while left > 0
            && let Some(length @ 1..) = read(&self.output, &mut buffer)?
        {
            left = left.saturating_sub(length);
            output(Some(&buffer[..length]));
        }
        output(None);
        let program = self.program.unwrap_or_default();
        let left = match rest.zip(self.control.take()) {
            Some((rest, control)) => {
                let (status, guardian) = (self.status, self.guardian);
                Some(Left::new(rest, control, status, guardian, program))
            }
            None if survivors => None,
            None => {
                self.guardian.wait();
                None
            }
        };
        if let Some(failure) = failure {
            return Err(failure);
        }
        let Some(end) = end else {
            // Someone has killed the guardian, so what it watched over is on its own.
            if let Some(program) = self.program {
                // SAFETY: Only sends a signal, to the group that the program was started in.
                unsafe { libc::kill(-program, libc::SIGKILL) };
            }
            return Err(io::Error::other("the process that watches it was killed"));
        };
        Ok(Outcome::Finished(Finished {
            programs: None,
            end,
            notes,
            survivors,
            left,
        }))
    }

    /// If there are servers that may stay, this ends everything else, and returns whether that has worked.
    /// Without any, the guardian does it.
    fn servers(&self, end: End, stays: Stays) -> Option<(Rest, bool)> {
        if !stays.after(end) {
            return None;
        }
        let mut rest = Rest::new(self.guardian.0, self.program?);
        if !rest.has_servers() {
            return None;
        }
        let worked = rest.end_others(stays.about);
        Some((rest, worked))
    }

    pub(super) fn pack<'a>(&'a self, things: &mut Vec<BorrowedFd<'a>>) -> Parts {
        // It's there as long as the program isn't about to end.
        things.extend(self.control.as_ref().map(OwnedFd::as_fd));
        things.extend([&self.status, &self.notes, &self.output].map(OwnedFd::as_fd));
        Parts {
            guardian: self.guardian.0,
            program: self.program,
        }
    }

    pub(super) fn unpack(
        parts: Parts,
        next: &mut impl FnMut() -> io::Result<OwnedFd>,
    ) -> io::Result<Self> {
        Ok(Self {
            control: Some(next()?),
            status: next()?,
            is_plain: false,
            message: None,
            notes: next()?,
            output: next()?,
            guardian: Guardian(parts.guardian),
            program: parts.program,
        })
    }

    /// The guardian doesn't notice, because the other process has the same pipe open.
    pub(super) fn let_go(self) {
        drop(self);
    }
}

impl Paused {
    /// Goes on where [`Running::finish`] has paused.
    pub fn finish(self, watch: Watch) -> io::Result<Outcome> {
        let now = Instant::now();
        let begun = now.checked_sub(self.ran).unwrap_or(now);
        self.running.follow(begun, self.notes, Vec::new(), watch)
    }
}

/// Wakes up the thread that looks after a program. It has where that arrives, and where it's sent from.
pub struct Bell(OwnedFd, OwnedFd);

impl Bell {
    pub fn new() -> io::Result<Bell> {
        let (receiver, sender) = pipe()?;
        never_block(&receiver)?;
        never_block(&sender)?;
        Ok(Bell(receiver, sender))
    }

    pub fn ring(&self) {
        write(&self.1, b"!");
    }

    fn silence(&self) {
        while let Ok(Some(1..)) = read(&self.0, &mut [0; 64]) {}
    }
}

/// Only Windows opens dialogs.
pub fn no_error_dialogs() {}

/// Everything that the new processes need, prepared so that they don't have to allocate.
struct Plan<'a> {
    program: &'a CStr,
    arguments: &'a [*const c_char],
    variables: &'a [*const c_char],
    folder: &'a CStr,
    is_plain: bool,
    input: RawFd,
    output: RawFd,
    message: RawFd,
    notes: RawFd,
    control: RawFd,
    status: RawFd,
}

/// The life of a guardian.
///
/// # Safety
/// Must be called in a process that was just forked, with all signals blocked.
unsafe fn guard(plan: &Plan) -> ! {
    // SAFETY: Only async-signal-safe functions, on descriptors that this process has.
    unsafe {
        // A signal to our group, such as Ctrl+C in a terminal, must not reach the guardian.
        libc::setsid();
        #[cfg(target_os = "linux")]
        {
            libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
            libc::prctl(libc::PR_SET_NAME, c"sepulkit-guardian".as_ptr(), 0, 0, 0);
        }
        // Without a handler, a child that ends wouldn't interrupt `pselect`.
        let mut action: libc::sigaction = zeroed();
        action.sa_sigaction = ignore as *const () as usize;
        libc::sigaction(libc::SIGCHLD, &action, null_mut());

        let program = libc::fork();
        if program == 0 {
            become_program(plan);
        }
        if program < 0 {
            report(plan.status, FAILED, errno());
            libc::_exit(1);
        }
        // The program does the same. Whoever comes first, it's done before anyone relies on it.
        libc::setpgid(program, program);

        // Keep only these two. The rest belongs to us or to the program, and an open pipe looks
        // as if it were still in use.
        libc::dup2(plan.control, 0);
        libc::dup2(plan.status, 1);
        close_from(2);
        report(1, STARTED, program);

        let mut told: [pid_t; 256] = [0; 256];
        let mut has_group = true;
        let mut ending: Option<Instant> = None;
        // Whether the program has ended, and whether somebody knows that something is left.
        let (mut is_over, mut is_known) = (false, false);
        loop {
            loop {
                let mut status = 0;
                let child = libc::waitpid(-1, &mut status, libc::WNOHANG);
                if child == program {
                    let code = if libc::WIFSIGNALED(status) {
                        128 + libc::WTERMSIG(status)
                    } else {
                        libc::WEXITSTATUS(status)
                    };
                    report(1, ENDED, code);
                    is_over = true;
                } else if child == 0 {
                    break;
                } else if child < 0 {
                    // Nobody is left. Elsewhere than on Linux that says nothing about
                    // processes that the program has started and left behind.
                    if cfg!(target_os = "linux") || libc::kill(-program, 0) != 0 {
                        libc::_exit(0);
                    }
                    break;
                }
            }
            if is_over && !is_known {
                // From now on, it's up to them how long that may stay.
                report(1, LEFT_SOMETHING, 0);
                is_known = true;
            }
            let mut pause = libc::timespec {
                tv_sec: 0,
                tv_nsec: 5_000_000,
            };
            if let Some(since) = ending {
                let elapsed = since.elapsed();
                let signal = if elapsed < GRACE {
                    libc::SIGTERM
                } else {
                    libc::SIGKILL
                };
                end_all(program, signal, &mut told, &mut has_group);
                if elapsed > PATIENCE {
                    // Something can't be killed, for example because it belongs to root.
                    pause.tv_sec = 1;
                }
            }
            let has_to_look = is_over && !cfg!(target_os = "linux");
            let pause = if ending.is_some() {
                &raw const pause
            } else if has_to_look {
                // Nobody tells us when the last one of the group ends.
                pause.tv_sec = 1;
                &raw const pause
            } else {
                null()
            };

            let mut waiting: libc::fd_set = zeroed();
            let mut count = 0;
            if ending.is_none() {
                libc::FD_SET(0, &mut waiting);
                count = 1;
            }
            let mut mask = zeroed();
            libc::sigfillset(&mut mask);
            libc::sigdelset(&mut mask, libc::SIGCHLD);
            let ready = libc::pselect(count, &mut waiting, null_mut(), null_mut(), pause, &mask);
            if ready > 0 {
                // We've let go of the other end, or we're gone.
                ending = Some(Instant::now());
                #[cfg(target_os = "linux")]
                if is_over {
                    // That can be long after, and then another group may have the number.
                    has_group = false;
                    for_each_child(|_, group| has_group |= group == program);
                }
            }
        }
    }
}

/// # Safety
/// As for [`guard`].
unsafe fn become_program(plan: &Plan) -> ! {
    // SAFETY: Only async-signal-safe functions. The pointers in `plan` are valid, and both lists
    // end in a null pointer.
    unsafe {
        libc::setpgid(0, 0);
        libc::dup2(plan.output, 1);
        if plan.is_plain {
            libc::dup2(plan.message, 0);
            libc::dup2(plan.notes, 2);
        } else {
            libc::dup2(plan.input, 0);
            libc::dup2(plan.output, 2);
            // These two keep their numbers. All others close by themselves.
            libc::fcntl(plan.message, libc::F_SETFD, 0);
            libc::fcntl(plan.notes, libc::F_SETFD, 0);
        }
        // Rust programs ignore this signal, and others would inherit that.
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        let mut none = zeroed();
        libc::sigemptyset(&mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &none, null_mut());
        if libc::chdir(plan.folder.as_ptr()) == 0 {
            libc::execve(
                plan.program.as_ptr(),
                plan.arguments.as_ptr(),
                plan.variables.as_ptr(),
            );
        }
        report(plan.status, FAILED, errno());
        libc::_exit(127);
    }
}

extern "C" fn ignore(_: c_int) {}

/// # Safety
/// As for [`guard`].
unsafe fn report(status: RawFd, kind: u8, number: i32) {
    let [a, b, c, d] = number.to_ne_bytes();
    let record: [u8; RECORD] = [kind, a, b, c, d];
    // SAFETY: Pointer and length describe `record`. A pipe takes something this short in one go.
    unsafe { libc::write(status, record.as_ptr().cast(), RECORD) };
}

/// Sends a signal to the program's group and to every child of the guardian that isn't in it.
/// Grandchildren become children once their parents have ended.
///
/// `has_group` becomes `false` once the group is empty. From then on, another one may get its
/// number.
///
/// # Safety
/// As for [`guard`].
unsafe fn end_all(program: pid_t, signal: c_int, told: &mut [pid_t; 256], has_group: &mut bool) {
    // SAFETY: These only send signals.
    let mut tell = |process: pid_t| unsafe {
        if signal == libc::SIGTERM {
            // Many programs give up cleaning up when they're asked twice.
            if told.contains(&process) {
                return true;
            }
            if let Some(free) = told.iter_mut().find(|one| **one == 0) {
                *free = process;
            }
        }
        libc::kill(process, signal) == 0 || errno() != libc::ESRCH
    };
    *has_group = *has_group && tell(-program);
    #[cfg(target_os = "linux")]
    // SAFETY: As for this function.
    unsafe {
        for_each_child(|child, group| {
            if group != program || signal == libc::SIGKILL || !*has_group {
                tell(child);
            }
        });
    }
}

/// Goes through `/proc`. There's a file that lists the children, but not every kernel has it.
///
/// # Safety
/// As for [`guard`].
#[cfg(target_os = "linux")]
unsafe fn for_each_child(mut found: impl FnMut(pid_t, pid_t)) {
    // SAFETY: Every pointer comes with the length of the buffer behind it.
    unsafe {
        let own = libc::getpid();
        let folder = libc::open(c"/proc".as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY);
        if folder < 0 {
            return;
        }
        #[repr(align(8))]
        struct Entries([u8; 4096]);
        let mut entries = Entries([0; 4096]);
        loop {
            let length = libc::syscall(
                libc::SYS_getdents64,
                folder,
                entries.0.as_mut_ptr(),
                entries.0.len(),
            );
            let Some(mut rest) = usize::try_from(length)
                .ok()
                .filter(|length| *length > 0)
                .and_then(|length| entries.0.get(..length))
            else {
                break;
            };
            // Each entry: 8 bytes inode, 8 offset, 2 its own length, 1 type, then the name.
            while let Some(&[low, high]) = rest.get(16..18) {
                let name = rest.get(19..).unwrap_or_default();
                if let Some(process) = number(name)
                    && let Some((parent, group)) = parent_and_group(name)
                    && parent == own
                {
                    found(process, group);
                }
                rest = rest
                    .get(usize::from(u16::from_ne_bytes([low, high])).max(1)..)
                    .unwrap_or_default();
            }
        }
        libc::close(folder);
    }
}

/// Reads `/proc/<process>/stat`. `name` starts with the process ID as text.
///
/// # Safety
/// As for [`guard`].
#[cfg(target_os = "linux")]
unsafe fn parent_and_group(name: &[u8]) -> Option<(pid_t, pid_t)> {
    let digits = name.iter().take_while(|byte| byte.is_ascii_digit()).count();
    let mut path = [0u8; 32];
    let pieces = [b"/proc/".as_slice(), name.get(..digits)?, b"/stat"];
    let mut at = 0;
    for piece in pieces {
        path.get_mut(at..at + piece.len())?.copy_from_slice(piece);
        at += piece.len();
    }
    path.get(at)?;
    let mut stat = [0u8; 512];
    // SAFETY: The path ends in a zero, because `path.get(at)` still is one. Pointer and length
    // describe `stat`.
    let length = unsafe {
        let file = libc::open(path.as_ptr().cast(), libc::O_RDONLY);
        if file < 0 {
            return None;
        }
        let length = libc::read(file, stat.as_mut_ptr().cast(), stat.len());
        libc::close(file);
        length
    };
    let stat = stat.get(..usize::try_from(length).ok()?)?;
    // `4711 (name) S 1 4711 ...`: state, parent, group. The name can contain anything.
    let after_name = stat.iter().rposition(|byte| *byte == b')')?;
    let mut fields = stat
        .get(after_name + 1..)?
        .split(|byte| *byte == b' ')
        .filter(|field| !field.is_empty())
        .skip(1);
    Some((number(fields.next()?)?, number(fields.next()?)?))
}

/// The number that `text` starts with.
#[cfg(target_os = "linux")]
fn number(text: &[u8]) -> Option<pid_t> {
    let digits = text.iter().take_while(|byte| byte.is_ascii_digit());
    digits.fold(None, |number: Option<pid_t>, digit| {
        number
            .unwrap_or(0)
            .checked_mul(10)?
            .checked_add(pid_t::from(digit - b'0'))
    })
}

/// # Safety
/// As for [`guard`]. Closes descriptors that others may own.
unsafe fn close_from(first: RawFd) {
    // SAFETY: The copy of this process owns nothing that it still needs.
    unsafe {
        #[cfg(target_os = "linux")]
        if libc::syscall(libc::SYS_close_range, first, c_int::MAX, 0) == 0 {
            return;
        }
        let limit = libc::sysconf(libc::_SC_OPEN_MAX).clamp(256, 65_536);
        for descriptor in first..limit as RawFd {
            libc::close(descriptor);
        }
    }
}

fn errno() -> i32 {
    // This only reads the number, so it's fine in a new process, too.
    io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// Returns the end to read from and the end to write to. Other programs don't inherit them.
fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: Room for two descriptors. If the call succeeds, both are ours.
    unsafe {
        #[cfg(target_os = "linux")]
        check(libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC))?;
        #[cfg(not(target_os = "linux"))]
        check(libc::pipe(ends.as_mut_ptr()))?;
        let ends = ends.map(|end| OwnedFd::from_raw_fd(end));
        #[cfg(not(target_os = "linux"))]
        for end in &ends {
            check(libc::fcntl(
                end.as_raw_fd(),
                libc::F_SETFD,
                libc::FD_CLOEXEC,
            ))?;
        }
        let [reader, writer] = ends;
        Ok((reader, writer))
    }
}

fn move_up(descriptor: &OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: The descriptor is open. If the call succeeds, the new one is ours.
    unsafe {
        let copy = libc::fcntl(descriptor.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 100);
        check(copy)?;
        Ok(OwnedFd::from_raw_fd(copy))
    }
}

fn never_block(descriptor: &OwnedFd) -> io::Result<()> {
    // SAFETY: The descriptor is open.
    unsafe {
        let flags = libc::fcntl(descriptor.as_raw_fd(), libc::F_GETFL);
        check(flags)?;
        check(libc::fcntl(
            descriptor.as_raw_fd(),
            libc::F_SETFL,
            flags | libc::O_NONBLOCK,
        ))
    }
}

fn wait_for(descriptor: &OwnedFd, events: i16, wanted: bool) -> libc::pollfd {
    libc::pollfd {
        // `poll` skips negative ones.
        fd: if wanted { descriptor.as_raw_fd() } else { -1 },
        events,
        revents: 0,
    }
}

/// Returns how many are ready.
fn poll(waiting: &mut [libc::pollfd], limit: Duration) -> io::Result<usize> {
    // Rounded up, or the last millisecond would become a busy loop.
    let limit = limit.as_micros().div_ceil(1000);
    let limit = c_int::try_from(limit).unwrap_or(c_int::MAX);
    // SAFETY: Pointer and length describe `waiting`.
    let ready = unsafe { libc::poll(waiting.as_mut_ptr(), waiting.len() as _, limit) };
    match usize::try_from(ready) {
        Ok(ready) => Ok(ready),
        Err(_) if errno() == libc::EINTR => {
            waiting.iter_mut().for_each(|one| one.revents = 0);
            Ok(0)
        }
        Err(_) => Err(io::Error::last_os_error()),
    }
}

/// Returns `None` if there's nothing at the moment, and 0 if the other end is closed.
fn read(descriptor: &OwnedFd, buffer: &mut [u8]) -> io::Result<Option<usize>> {
    // SAFETY: Pointer and length describe `buffer`.
    let length = unsafe {
        libc::read(
            descriptor.as_raw_fd(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    match usize::try_from(length) {
        Ok(length) => Ok(Some(length)),
        Err(_) if matches!(errno(), libc::EAGAIN | libc::EINTR) => Ok(None),
        Err(_) => Err(io::Error::last_os_error()),
    }
}

/// Returns how much is done. If the reader is gone, that's everything.
fn write(descriptor: &OwnedFd, bytes: &[u8]) -> usize {
    // SAFETY: Pointer and length describe `bytes`.
    let length = unsafe { libc::write(descriptor.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
    match usize::try_from(length) {
        Ok(length) => length,
        Err(_) if matches!(errno(), libc::EAGAIN | libc::EINTR) => 0,
        Err(_) => bytes.len(),
    }
}

fn text(text: &OsStr) -> io::Result<CString> {
    Ok(CString::new(text.as_bytes())?)
}

/// The form that `execve` wants. The result is only valid as long as `texts` is.
fn pointers(texts: &[CString]) -> Vec<*const c_char> {
    texts
        .iter()
        .map(|text| text.as_ptr())
        .chain([null()])
        .collect()
}

fn check(result: c_int) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
