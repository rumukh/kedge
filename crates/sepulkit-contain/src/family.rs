//! A program together with everything that it starts.
//!
//! The `git` in the `PATH` on Windows only starts the real one and waits for it. Whoever ends only that one leaves the
//! real one behind, and that goes on reading a whole project.
#![cfg_attr(windows, allow(unsafe_code))]

#[cfg(windows)]
use std::os::windows::io::OwnedHandle;
use std::{
    io,
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus},
};

/// Dropping it ends all of them.
#[derive(Debug)]
pub struct Family {
    child: Child,
    /// `None` if Windows doesn't want to. Then it's only the first one.
    #[cfg(windows)]
    job: Option<OwnedHandle>,
    /// Somebody has waited for the first one. On Unix, its number can belong to others after that.
    has_ended: bool,
}

/// How much of the computer it gets while others need it, too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Usual,
    /// Everybody else goes first.
    Low,
}

impl Family {
    /// Starts a program without a window.
    pub fn spawn(mut command: Command, priority: Priority) -> io::Result<Self> {
        prepare(&mut command, priority);
        let child = command.spawn()?;
        #[cfg(windows)]
        // It takes some milliseconds until the first one has started the next one.
        let job = job_of(&child).ok();
        #[cfg(unix)]
        if priority == Priority::Low
            && let Some(id) = id_of(&child)
        {
            // It may have ended by now.
            let _ = rustix::process::setpriority_process(Some(id), 10);
        }
        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            has_ended: false,
        })
    }

    /// Those that it was started with. Can be taken once.
    pub fn pipes(&mut self) -> (Option<ChildStdin>, Option<ChildStdout>, Option<ChildStderr>) {
        let child = &mut self.child;
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    }

    /// Ends all of them, whatever they're doing.
    #[cfg(windows)]
    pub fn end(&mut self) {
        use std::os::windows::io::AsRawHandle;

        use windows_sys::Win32::System::JobObjects::TerminateJobObject;

        match &self.job {
            // SAFETY: The handle is open. They may all have ended, and that's fine.
            Some(job) => _ = unsafe { TerminateJobObject(job.as_raw_handle(), 1) },
            None => _ = self.child.kill(),
        }
    }

    /// Ends all of them, whatever they're doing. That's only possible until somebody has waited for the first one.
    #[cfg(unix)]
    pub fn end(&mut self) {
        if let Some(id) = id_of(&self.child).filter(|_| !self.has_ended) {
            // They may all have ended.
            let _ = rustix::process::kill_process_group(id, rustix::process::Signal::KILL);
        }
    }

    /// Waits until the first one has ended.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait()?;
        self.has_ended = true;
        Ok(status)
    }
}

impl Drop for Family {
    fn drop(&mut self) {
        self.end();
        if !self.has_ended {
            // On Unix, it stays in the list of processes until somebody asks how it has ended.
            let _ = self.child.wait();
        }
    }
}
#[cfg(windows)]
fn prepare(command: &mut Command, priority: Priority) {
    use std::os::windows::process::CommandExt;

    use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW};

    command.creation_flags(match priority {
        Priority::Usual => CREATE_NO_WINDOW,
        Priority::Low => CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS,
    });
}

#[cfg(unix)]
fn prepare(command: &mut Command, _: Priority) {
    use std::os::unix::process::CommandExt;

    // What it starts is in there as well.
    command.process_group(0);
}

#[cfg(unix)]
fn id_of(child: &Child) -> Option<rustix::process::Pid> {
    let id = i32::try_from(child.id()).ok()?;
    rustix::process::Pid::from_raw(id)
}

#[cfg(windows)]
fn job_of(child: &Child) -> io::Result<OwnedHandle> {
    use std::{
        mem::size_of,
        os::windows::io::{AsRawHandle, FromRawHandle},
        ptr::null,
    };

    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    // SAFETY: A job needs neither a name nor attributes.
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: It's new, and nobody else has it.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: Both handles are open. Pointer and size describe `limits`, and that's what Windows reads for this class.
    let is_in = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) != 0
            && AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0
    };
    match is_in {
        true => Ok(job),
        false => Err(io::Error::last_os_error()),
    }
}
