//! Job Objects and processes on Windows. The only unsafe code in the test.
#![allow(unsafe_code)]

use super::What;

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io;
use std::marker::PhantomData;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, FILETIME, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW,
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess, GetProcessTimes,
    GetSystemTimes, INFINITE, InitializeProcThreadAttributeList, OpenProcess,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, SetPriorityClass, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};
/// A group of processes that end together.
pub struct Job(OwnedHandle);

impl Job {
    /// Everything in the job ends when the last handle to it closes, and nothing can leave it. The name is only
    /// used on Linux.
    pub fn deadly(_name: &str) -> io::Result<Job> {
        // SAFETY: Both arguments may be null: default security, no name.
        let raw = unsafe { CreateJobObjectW(null(), null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The call succeeded, so this is a valid handle that nobody else owns.
        let job = Job(unsafe { OwnedHandle::from_raw_handle(raw) });
        job.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        Ok(job)
    }

    /// Lets the processes outlive the job's handles, and lets them start others outside the job.
    pub fn defuse(&self) -> io::Result<()> {
        self.limit(JOB_OBJECT_LIMIT_BREAKAWAY_OK)
    }

    fn limit(&self, flags: JOB_OBJECT_LIMIT) -> io::Result<()> {
        // SAFETY: A plain C struct for which all zeroes means "no limits".
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        limits.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: Pointer and size describe `limits`, which outlives the call.
        check(unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })
    }

    pub fn terminate(&self) -> io::Result<()> {
        // SAFETY: The handle is valid for as long as `self` lives.
        check(unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) })
    }

    /// How many processes are still in the job.
    pub fn alive(&self) -> io::Result<u32> {
        // SAFETY: A plain C struct of numbers.
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { zeroed() };
        // SAFETY: Pointer and size describe `info`, which outlives the call. The last argument may be null.
        check(unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        })?;
        Ok(info.ActiveProcesses)
    }
}

pub struct Process {
    handle: OwnedHandle,
    pub pid: u32,
    /// When it was created. Together with the ID this identifies it for good, because IDs are reused.
    pub created: u64,
}

impl Process {
    /// Finds a running process that was started earlier, perhaps by a supervisor that no longer exists.
    pub fn find(pid: u32, created: u64) -> Option<Process> {
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
        // SAFETY: No pointers involved. A failure returns null.
        let raw = unsafe { OpenProcess(access, 0, pid) };
        if raw.is_null() {
            return None;
        }
        // SAFETY: The call succeeded, so this is a valid handle that nobody else owns.
        let process = Process::own(unsafe { OwnedHandle::from_raw_handle(raw) }, pid).ok()?;
        (process.created == created && process.wait(Some(Duration::ZERO)).is_none())
            .then_some(process)
    }

    /// The process that calls this.
    pub fn this() -> io::Result<Process> {
        // SAFETY: This handle always refers to the calling process, and duplicating it gives us one of our own.
        let this = unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) };
        Process::own(this.try_clone_to_owned()?, std::process::id())
    }

    fn own(handle: OwnedHandle, pid: u32) -> io::Result<Process> {
        // SAFETY: A plain C struct of numbers.
        let mut times: [FILETIME; 4] = unsafe { zeroed() };
        let [created, exited, kernel, user] = &mut times;
        // SAFETY: Four valid, distinct places to write to.
        check(unsafe { GetProcessTimes(handle.as_raw_handle(), created, exited, kernel, user) })?;
        let created = u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime);
        Ok(Process {
            handle,
            pid,
            created,
        })
    }

    /// Waits for the end and returns the exit code, or nothing if the time runs out.
    pub fn wait(&self, limit: Option<Duration>) -> Option<u32> {
        let limit = limit.map_or(INFINITE, |limit| {
            u32::try_from(limit.as_millis()).unwrap_or(INFINITE - 1)
        });
        // SAFETY: The handle is valid for as long as `self` lives.
        if unsafe { WaitForSingleObject(self.handle.as_raw_handle(), limit) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0;
        // SAFETY: A valid handle and a valid place to write to.
        unsafe { GetExitCodeProcess(self.handle.as_raw_handle(), &mut code) };
        Some(code)
    }

    /// Asks Windows to end it. It's gone when `wait` returns.
    pub fn kill(&self) {
        // SAFETY: The handle is valid. Failing means it has already ended.
        unsafe { TerminateProcess(self.handle.as_raw_handle(), 1) };
    }
}

/// Makes Windows report errors to the program instead of opening a dialog and waiting for someone to click it away.
/// Without this, starting a file that isn't a program never returns. Child processes inherit the setting.
pub fn no_error_dialogs() {
    // SAFETY: Only sets a flag of this process.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX)
    };
}

/// Lets this process run before others when there's more to do than the computer can manage. Processes it starts
/// get normal priority again.
pub fn raise_priority() {
    // SAFETY: Only changes the priority of this process.
    unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
}

/// How long all processors together have been idle, and how long they've existed, in 100 ns units.
pub fn cpu_times() -> (u64, u64) {
    let join =
        |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    // SAFETY: Plain C structs of numbers.
    let (mut idle, mut kernel, mut user): (FILETIME, FILETIME, FILETIME) =
        unsafe { (zeroed(), zeroed(), zeroed()) };
    // SAFETY: Three valid, distinct places to write to.
    unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    // Windows counts idle time as kernel time.
    (join(idle), join(kernel) + join(user))
}

/// Nothing to do here: the commands of a host have ended with it, because their jobs closed.
pub fn end_leftovers(_job: &str) -> io::Result<usize> {
    Ok(0)
}

/// Nothing to do here either: a host that nobody wrote down has ended with the supervisor that started it.
pub fn end_unknown(_known: &[&str]) -> io::Result<()> {
    Ok(())
}

/// Ends this process at once and without any cleanup, like a kill from outside.
pub fn kill_self() -> ! {
    // SAFETY: Refers to this process. Nothing runs afterwards.
    unsafe { TerminateProcess(GetCurrentProcess(), 137) };
    std::process::abort()
}

/// How to start something.
pub struct Launch<'a> {
    pub what: What<'a>,
    pub folder: &'a Path,
    /// Added to this process's own environment.
    pub variables: &'a [(&'a str, String)],
    /// Receives stdout and stderr.
    pub output: &'a File,
    /// The process is created inside this job, so there's no moment in which it's outside.
    pub job: Option<&'a Job>,
    pub leave_job: bool,
}

impl Launch<'_> {
    pub fn start(&self) -> io::Result<Process> {
        let (program, arguments) = match self.what {
            What::Program(program, arguments) => (
                program.to_owned(),
                arguments
                    .iter()
                    .map(|text| quote(text))
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            // The outer quotes are for `cmd` itself. It takes everything between them as it is.
            What::Shell(command) => (
                std::env::var_os("ComSpec")
                    .ok_or(io::Error::other("ComSpec isn't set"))?
                    .into(),
                format!("/d /s /c \"{command}\""),
            ),
        };
        let mut command_line = wide(OsStr::new(&format!(
            "\"{}\" {arguments}",
            program.display()
        )));
        let program = wide(program.as_os_str());
        let folder = wide(self.folder.as_os_str());
        let environment = environment(self.variables);

        // Children get exactly these two handles. Without the list, a command could keep the lock file or the
        // pipe of this host open and block the next one.
        let input = inheritable(&File::open("NUL")?)?;
        let output = inheritable(self.output)?;
        let handles = [input.as_raw_handle(), output.as_raw_handle()];
        let jobs: Vec<RawHandle> = self.job.iter().map(|job| job.0.as_raw_handle()).collect();

        let mut attributes = Attributes::new(2)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
        if !jobs.is_empty() {
            attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        }

        // SAFETY: Plain C structs for which all zeroes is a valid start.
        let (mut startup, mut started): (STARTUPINFOEXW, PROCESS_INFORMATION) =
            unsafe { (zeroed(), zeroed()) };
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = input.as_raw_handle();
        startup.StartupInfo.hStdOutput = output.as_raw_handle();
        startup.StartupInfo.hStdError = output.as_raw_handle();
        startup.lpAttributeList = attributes.buffer.as_mut_ptr().cast();

        let mut flags =
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW;
        if self.leave_job {
            flags |= CREATE_BREAKAWAY_FROM_JOB;
        }

        // SAFETY: All strings end in a zero and outlive the call. The command line is writable, as required.
        // The attribute list and the handles it refers to are alive until after the call.
        check(unsafe {
            CreateProcessW(
                program.as_ptr(),
                command_line.as_mut_ptr(),
                null(),
                null(),
                1,
                flags,
                environment.as_ptr().cast(),
                folder.as_ptr(),
                (&raw const startup).cast(),
                &mut started,
            )
        })?;
        // SAFETY: The call succeeded, so both handles are valid and ours.
        let (process, _thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(started.hProcess),
                OwnedHandle::from_raw_handle(started.hThread),
            )
        };
        Process::own(process, started.dwProcessId)
    }
}

/// Extra settings for process creation. `'a` keeps the values alive that Windows only stores pointers to.
struct Attributes<'a> {
    buffer: Vec<usize>,
    values: PhantomData<&'a ()>,
}

impl<'a> Attributes<'a> {
    fn new(count: u32) -> io::Result<Attributes<'a>> {
        let mut size = 0;
        // SAFETY: Without a list, the call only reports the size it needs.
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
        let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: The buffer has the requested size and pointer alignment.
        check(unsafe {
            InitializeProcThreadAttributeList(buffer.as_mut_ptr().cast(), count, 0, &mut size)
        })?;
        Ok(Attributes {
            buffer,
            values: PhantomData,
        })
    }

    fn set(&mut self, attribute: u32, handles: &'a [RawHandle]) -> io::Result<()> {
        // SAFETY: The list was initialised in `new`. Pointer and size describe `handles`, which outlives the list.
        check(unsafe {
            UpdateProcThreadAttribute(
                self.buffer.as_mut_ptr().cast(),
                0,
                attribute as usize,
                handles.as_ptr().cast::<c_void>(),
                size_of_val(handles),
                null_mut(),
                null(),
            )
        })
    }
}

impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        // SAFETY: Initialised in `new` and not used afterwards.
        unsafe { DeleteProcThreadAttributeList(self.buffer.as_mut_ptr().cast()) };
    }
}

/// A copy of the handle that a child process may inherit.
fn inheritable(file: &File) -> io::Result<OwnedHandle> {
    let mut copy = null_mut();
    // SAFETY: A valid source handle, this process on both sides, and a valid place to write to.
    check(unsafe {
        let this = GetCurrentProcess();
        DuplicateHandle(
            this,
            file.as_raw_handle(),
            this,
            &mut copy,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    })?;
    // SAFETY: The call succeeded, so this is a valid handle that nobody else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(copy) })
}

fn environment(added: &[(&str, String)]) -> Vec<u16> {
    // Names ignore case, so the upper-case form is the key.
    let mut all: BTreeMap<OsString, (OsString, OsString)> = std::env::vars_os()
        .map(|(name, value)| (name.to_ascii_uppercase(), (name, value)))
        .collect();
    for (name, value) in added {
        all.insert(
            OsString::from(name).to_ascii_uppercase(),
            (name.into(), value.into()),
        );
    }
    let mut block = Vec::new();
    for (name, value) in all.values() {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

/// Our own arguments are names, numbers and paths. None contains a quote or ends in a backslash.
fn quote(argument: &str) -> String {
    format!("\"{argument}\"")
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Whether the error can go away by itself: access denied, sharing or lock violation, folder not empty,
/// delete pending, file still mapped.
pub fn is_passing(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32 | 33 | 145 | 303 | 1224))
}
