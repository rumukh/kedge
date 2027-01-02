//! Creates processes, and takes care with those from the Microsoft Store. PowerShell often comes from there.
//!
//! All programs of a package share a container. When the last of them has ended, Windows removes it, and the
//! next one gets a new one. If two are created at that very moment, the service that does this, `Appinfo`, runs
//! in circles for ever. From then on, whoever wants to create a program of that package hangs. It doesn't help
//! to end those who have caused it, and Windows can't stop the service either. But an administrator can end its
//! process and then start it again. Restarting Windows helps, too.
//!
//! It's a bug in Windows, and nine lines of PowerShell without anything of ours show it within a few minutes.
//! But if there's only one at a time, that has never happened, so here they come one after another. And as long
//! as they come and go, one more PowerShell stays there, asleep. So there's no last one, and Windows removes
//! nothing. That's for everybody else who creates some, such as commands and the user.
//!
//! If somebody gets Windows stuck all the same, nobody waits here for ever. The user hears what helps, and as
//! soon as they've done it, everything goes on.

use std::{
    ffi::OsStr,
    io,
    mem::{size_of, zeroed},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::null,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, SendError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{ERROR_CANT_ACCESS_FILE, GENERIC_READ},
    System::Rpc::RPC_S_CALL_FAILED,
    System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION, ResumeThread, STARTF_USECOUNTCHARS,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    },
};

use super::{
    super::Channels,
    Attributes, check,
    job::{Job, is_alive},
    lock::{self, Lock},
    open, wide,
};

/// PowerShell cuts tables off at the width of its console, even if nobody sees that one. The
/// default of 120 cuts off many paths.
const CONSOLE_SIZE: (u32, u32) = (200, 9000);

/// How long Windows may take to create a program from the Store. Usually it's 20 ms.
const LONGEST: Duration = Duration::from_secs(60);

/// If somebody ends that service, whatever it's just creating fails with the first of these. And in each process
/// that it has worked for, the next creation fails with the second one. The one after that works.
const SERVICE_HAS_GONE: [u32; 2] = [RPC_S_CALL_FAILED.cast_unsigned(), ERROR_CANT_ACCESS_FILE];

/// How long one stays asleep after the last creation. The Store can't update PowerShell before that.
const KEEP: Duration = Duration::from_secs(60 * 60);

/// What it takes to create a process. All that Windows needs meanwhile is in here, because it may still need it
/// when nobody waits for the process any more. All texts end in a zero.
pub struct Order {
    pub program: Vec<u16>,
    pub line: Vec<u16>,
    pub folder: Vec<u16>,
    pub variables: Vec<u16>,
    /// It inherits these and nothing else.
    pub handles: Vec<OwnedHandle>,
    /// Which of them are its input, its output and its errors.
    pub usual: [usize; 3],
    pub priority: u32,
    /// Whether to keep another one of the same program asleep if it's from the Store.
    pub keeps_one: bool,
    pub lock: Option<Lock>,
    /// In a lock, a process only inherits the usual three. If it needs its second and its third handle as well, they
    /// get these numbers.
    pub late: Option<Channels>,
}

/// A process that sleeps until somebody wakes it up. If nobody wants it, it ends without ever having run.
pub struct Created {
    process: Option<OwnedHandle>,
    thread: OwnedHandle,
}

impl Created {
    pub fn process(&self) -> &OwnedHandle {
        self.process.as_ref().expect("only its last user takes it")
    }

    pub fn wake(self) -> OwnedHandle {
        // SAFETY: The handle is open.
        unsafe { ResumeThread(self.thread.as_raw_handle()) };
        self.leave_asleep()
    }

    fn leave_asleep(mut self) -> OwnedHandle {
        self.process.take().expect("only its last user takes it")
    }
}

impl Drop for Created {
    fn drop(&mut self) {
        if let Some(process) = &self.process {
            // SAFETY: The handle is open.
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        }
    }
}

/// Whether Windows puts this program into the container of a package. All of them are in a folder with this
/// name, and so is what they add to the `PATH`.
pub fn is_from_store(program: &OsStr) -> bool {
    let mut parts = Path::new(program).components();
    parts.any(|it| it.as_os_str().eq_ignore_ascii_case("WindowsApps"))
}

pub fn create(program: &OsStr, mut order: Order) -> io::Result<Created> {
    if !is_from_store(program) {
        return order.create();
    }
    static CREATOR: OnceLock<Creator> = OnceLock::new();
    static KEEPER: Mutex<Option<Keeper>> = Mutex::new(None);
    let keeper = || KEEPER.lock().unwrap_or_else(PoisonError::into_inner);
    let creator = CREATOR.get_or_init(|| Creator::new(LONGEST, KEEP, move || *keeper() = None));
    let created = creator.wait_for(move || {
        if order.keeps_one {
            keep_one(&mut keeper(), &order);
        }
        order.create()
    });
    created.unwrap_or_else(|| Err(stuck()))
}

/// Only what it says about the kind of error counts for others.
pub fn stuck() -> io::Error {
    let problem = "Windows is stuck, and can't start programs from the Store";
    io::Error::new(io::ErrorKind::TimedOut, problem)
}

/// Creates something again if that service has gone, until neither of the two can be the reason any more. Nothing
/// has run until then, so nothing happens twice.
fn in_spite_of_the_service<T>(mut create: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut result = create();
    for _ in SERVICE_HAS_GONE {
        let code = result.as_ref().err().and_then(io::Error::raw_os_error);
        if !code.is_some_and(|code| SERVICE_HAS_GONE.contains(&code.cast_unsigned())) {
            break;
        }
        result = create();
    }
    result
}

impl Order {
    fn create(&mut self) -> io::Result<Created> {
        in_spite_of_the_service(|| self.try_to_create())
    }

    fn try_to_create(&mut self) -> io::Result<Created> {
        // Without this list the program would also get what other threads happen to have open
        // for their own programs.
        let handles: Vec<_> = self.handles.iter().map(|it| it.as_raw_handle()).collect();
        let mut attributes = Attributes::new(&handles)?;
        if let Some(lock) = &self.lock {
            attributes.set(lock::ATTRIBUTE, lock.handle())?;
        }
        // SAFETY: Plain C structs for which all zeroes is a valid start.
        let (mut startup, mut started): (STARTUPINFOEXW, PROCESS_INFORMATION) =
            unsafe { (zeroed(), zeroed()) };
        let [input, output, errors] = self.usual.map(|it| handles[it]);
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES | STARTF_USECOUNTCHARS;
        startup.StartupInfo.hStdInput = input;
        startup.StartupInfo.hStdOutput = output;
        startup.StartupInfo.hStdError = errors;
        startup.StartupInfo.dwXCountChars = CONSOLE_SIZE.0;
        startup.StartupInfo.dwYCountChars = CONSOLE_SIZE.1;
        startup.lpAttributeList = attributes.list();
        if let Some(lock) = &self.lock {
            startup.StartupInfo.lpDesktop = lock.desktop().as_ptr().cast_mut();
        }
        // SAFETY: All texts end in a zero and outlive the call, and the command line is
        // writable, as required. So do the attributes.
        check(unsafe {
            CreateProcessW(
                self.program.as_ptr(),
                self.line.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT
                    | CREATE_UNICODE_ENVIRONMENT
                    | CREATE_NO_WINDOW
                    | CREATE_SUSPENDED
                    | self.priority,
                self.variables.as_ptr().cast(),
                self.folder.as_ptr(),
                (&raw const startup).cast(),
                &mut started,
            )
        })?;
        // SAFETY: The call succeeded, so both handles are valid and ours.
        let own = |handle| unsafe { OwnedHandle::from_raw_handle(handle) };
        let created = Created {
            process: Some(own(started.hProcess)),
            thread: own(started.hThread),
        };
        if self.lock.is_some() {
            Lock::count(created.process());
        }
        if let Some(late) = self.late {
            lock::hand_over(created.process(), [handles[1], handles[2]], late)?;
        }
        Ok(created)
    }
}

/// One of its package that never runs. It ends with this process.
struct Keeper {
    program: Vec<u16>,
    process: OwnedHandle,
    _job: Job,
}

/// Makes sure that there's one, before anything else of this package is created.
fn keep_one(keeper: &mut Option<Keeper>, order: &Order) {
    let is_there = |it: &Keeper| it.program == order.program && is_alive(&it.process);
    if !keeper.as_ref().is_some_and(is_there) {
        // Without it, everything works as well. And if nothing can be created, the next one says why.
        *keeper = Keeper::new(order).ok();
    }
}

impl Keeper {
    fn new(order: &Order) -> io::Result<Self> {
        // It never does that, but whoever looks at it finds out what it's for.
        let line = "pwsh -NoProfile -Command \"# Sepulkit keeps this one asleep, so that Windows doesn't get \
                    stuck. See docs/design.md\"";
        let created = Order {
            program: order.program.clone(),
            line: wide(OsStr::new(line)),
            folder: order.folder.clone(),
            variables: order.variables.clone(),
            handles: vec![open(&wide(OsStr::new("NUL")), GENERIC_READ)?],
            usual: [0; 3],
            priority: 0,
            keeps_one: false,
            lock: None,
            late: None,
        }
        .create()?;
        let job = Job::new()?;
        job.add(created.process())?;
        Ok(Self {
            program: order.program.clone(),
            process: created.leave_asleep(),
            _job: job,
        })
    }
}

type Work = Box<dyn FnOnce() + Send>;

/// Does one thing after another on a thread of its own, so nobody has to wait for ever.
struct Creator {
    work: Sender<Work>,
    /// Since when it has been busy with the current one.
    busy: Arc<Mutex<Option<Instant>>>,
    patience: Duration,
}

impl Creator {
    /// Calls `rests` whenever there was nothing to do for so long.
    fn new(patience: Duration, long: Duration, rests: impl Fn() + Send + 'static) -> Self {
        let (work, next) = mpsc::channel::<Work>();
        let busy = Arc::<Mutex<Option<Instant>>>::default();
        let set = {
            let busy = Arc::clone(&busy);
            move |since| *busy.lock().unwrap_or_else(PoisonError::into_inner) = since
        };
        let creator = thread::Builder::new().name("new processes".into());
        // Without one, `wait_for` does it itself.
        let _ = creator.spawn(move || {
            loop {
                match next.recv_timeout(long) {
                    Ok(work) => {
                        set(Some(Instant::now()));
                        work();
                        set(None);
                    }
                    Err(RecvTimeoutError::Timeout) => rests(),
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        Self {
            work,
            busy,
            patience,
        }
    }

    /// Returns `None` if that takes too long, or if it's already clear that it would. What comes of it later
    /// is dropped.
    fn wait_for<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let busy = *self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        if busy.is_some_and(|since| since.elapsed() > self.patience) {
            return None;
        }
        let (answer, result) = mpsc::sync_channel(1);
        let is_wanted = Arc::new(AtomicBool::new(true));
        let still_wanted = Arc::clone(&is_wanted);
        let work = move || {
            if still_wanted.load(Ordering::SeqCst) {
                let _ = answer.send(work());
            }
        };
        if let Err(SendError(work)) = self.work.send(Box::new(work)) {
            work();
        }
        let result = result.recv_timeout(self.patience).ok();
        is_wanted.store(false, Ordering::SeqCst);
        result
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::Threading::{GetProcessId, INFINITE, WaitForSingleObject},
    };

    use super::*;

    #[test]
    fn programs_from_the_store_are_known_by_their_folder() {
        for (program, expected) in [
            (
                r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\pwsh.exe",
                true,
            ),
            (
                r"D:\WindowsApps\Microsoft.PowerShell_7.7.1.0_x64__8wekyb3d8bbwe\pwsh.exe",
                true,
            ),
            (
                r"c:\users\me\appdata\local\microsoft\windowsapps\PWSH.EXE",
                true,
            ),
            (r"C:\Program Files\PowerShell\7\pwsh.exe", false),
            (r"C:\WindowsAppsAreGreat\pwsh.exe", false),
        ] {
            assert_eq!(is_from_store(OsStr::new(program)), expected, "{program}");
        }
    }

    /// The user has freed Windows. A creation that hung fails because of that, and so does the next one.
    #[test]
    fn it_works_again_when_the_service_was_started_again() {
        for (codes, tries, end) in [
            (&[][..], 1, Ok(())),
            (&[1920], 2, Ok(())),
            (&[1726, 1920], 3, Ok(())),
            // It's about something else.
            (&[5], 1, Err(5)),
            (&[1920, 2], 2, Err(2)),
            (&[1920; 9], 3, Err(1920)),
        ] {
            let mut count = 0;
            let result = in_spite_of_the_service(|| {
                count += 1;
                match codes.get(count - 1) {
                    Some(code) => Err(io::Error::from_raw_os_error(*code)),
                    None => Ok(()),
                }
            });
            let result = result.map_err(|problem| problem.raw_os_error().unwrap());
            assert_eq!((count, result), (tries, end), "{codes:?}");
        }
    }

    #[test]
    fn there_are_never_two_at_a_time() {
        let creator = Creator::new(LONGEST, KEEP, || {});
        let at_work = Arc::new(AtomicBool::new(false));
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..5 {
                        let at_work = Arc::clone(&at_work);
                        let was_alone = creator.wait_for(move || {
                            let was_alone = !at_work.swap(true, Ordering::SeqCst);
                            thread::sleep(Duration::from_millis(2));
                            at_work.store(false, Ordering::SeqCst);
                            was_alone
                        });
                        assert_eq!(was_alone, Some(true));
                    }
                });
            }
        });
    }

    #[test]
    fn it_says_when_there_was_nothing_to_do() {
        let (rests, waits) = mpsc::channel();
        let long = Duration::from_millis(50);
        let creator = Creator::new(LONGEST, long, move || {
            let _ = rests.send(Instant::now());
        });
        let last = creator.wait_for(Instant::now).unwrap();
        let rested = waits.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(rested - last >= long);
        assert_eq!(creator.wait_for(|| 1), Some(1));
    }

    /// Somebody can end it, for example together with all other PowerShells.
    #[test]
    fn one_stays_there() {
        let system = std::env::var_os("SystemRoot").unwrap();
        let program = Path::new(&system).join(r"System32\PING.EXE");
        let order = Order {
            program: wide(program.as_os_str()),
            line: Vec::new(),
            folder: wide(&system),
            variables: vec![0, 0],
            handles: Vec::new(),
            usual: [0; 3],
            priority: 0,
            keeps_one: true,
            lock: None,
            late: None,
        };
        let mut keeper = None;
        let number = |keeper: &Option<Keeper>| {
            let process = &keeper.as_ref().unwrap().process;
            assert!(is_alive(process));
            // SAFETY: The handle is open.
            unsafe { GetProcessId(process.as_raw_handle()) }
        };
        keep_one(&mut keeper, &order);
        let first = number(&keeper);
        keep_one(&mut keeper, &order);
        assert_eq!(number(&keeper), first);

        let process = keeper.as_ref().unwrap().process.try_clone().unwrap();
        // SAFETY: The handle is open.
        unsafe {
            TerminateProcess(process.as_raw_handle(), 1);
            WaitForSingleObject(process.as_raw_handle(), INFINITE);
        }
        keep_one(&mut keeper, &order);
        let second = keeper.as_ref().unwrap().process.try_clone().unwrap();
        assert_ne!(number(&keeper), first);
        drop(keeper);
        // SAFETY: The handle is open.
        let end = unsafe { WaitForSingleObject(second.as_raw_handle(), 20_000) };
        assert_eq!(end, WAIT_OBJECT_0, "it ends with whoever has it");
    }

    /// Windows gets stuck. Nobody hangs with it, and as soon as it goes on, everything works again.
    #[test]
    fn nobody_waits_for_ever() {
        let creator = Creator::new(Duration::from_millis(300), KEEP, || {});
        assert_eq!(creator.wait_for(|| 1), Some(1));

        let (go_on, waits) = mpsc::channel::<()>();
        let result = Arc::new(());
        let late = Arc::clone(&result);
        let stuck = creator.wait_for(move || {
            let _ = waits.recv();
            late
        });
        assert!(stuck.is_none());
        // By now it's clear that waiting doesn't help.
        thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        assert_eq!(creator.wait_for(|| 2), None);
        assert!(start.elapsed() < Duration::from_millis(250));

        assert_eq!(Arc::strong_count(&result), 2);
        go_on.send(()).unwrap();
        let start = Instant::now();
        while Arc::strong_count(&result) > 1 {
            assert!(start.elapsed() < Duration::from_secs(20), "nobody drops it");
            thread::sleep(Duration::from_millis(1));
        }
        // Until it's done with that, it still says that it's stuck.
        while creator.wait_for(|| 3) != Some(3) {
            assert!(start.elapsed() < Duration::from_secs(20), "it stays stuck");
            thread::sleep(Duration::from_millis(1));
        }
    }
}
