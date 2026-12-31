//! What a program leaves behind if it's killed while it creates another one.
//!
//! Some have to be created asleep, so that they're in their job before they do anything. If nobody is left who
//! could wake one of them up, it sleeps until the computer restarts. Hardly anybody would notice a single one.
//! But our tests kill hosts all the time, and after three days, there were 700 of them, and whoever wanted a
//! list of all processes waited for nine minutes.
#![allow(unsafe_code)]

use std::{
    ffi::c_void,
    io,
    mem::{size_of, zeroed},
    os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
};

use windows_sys::{
    Wdk::System::{
        SystemInformation::{NtQuerySystemInformation, SystemProcessInformation},
        Threading::{NtQueryInformationProcess, ProcessBasicInformation},
    },
    Win32::{
        Foundation::{
            ERROR_INVALID_PARAMETER, FILETIME, STATUS_INFO_LENGTH_MISMATCH, STATUS_PENDING,
            STATUS_SUCCESS, WAIT_TIMEOUT,
        },
        System::{
            Diagnostics::Debug::ReadProcessMemory,
            Threading::{
                GetProcessTimes, OpenProcess, PROCESS_BASIC_INFORMATION,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
                PROCESS_VM_READ, TerminateProcess, WaitForSingleObject,
            },
            WindowsProgramming::{SYSTEM_PROCESS_INFORMATION, SYSTEM_THREAD_INFORMATION},
        },
    },
};

/// How long to wait until one of them has ended, in milliseconds. It has nothing to clean up.
const PATIENCE: u32 = 5000;

/// A process that has never run. Whoever has created it is gone, so nobody will wake it up.
#[derive(Debug)]
pub struct Sleeper {
    process: OwnedHandle,
    pub about: About,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    pub name: String,
    pub number: u32,
    /// When it was created, in steps of 100 ns since 1601. Together with its number, that's only this one.
    pub created: u64,
    /// The number of the process that has created it.
    pub parent: u32,
}

impl Sleeper {
    /// Ends exactly this one, and waits until it's gone. As long as this has a handle to it, no other process
    /// gets its number.
    pub fn end(self) -> io::Result<()> {
        let process = self.process.as_raw_handle();
        // SAFETY: The handle is open and may do both.
        unsafe {
            check(TerminateProcess(process, 1))?;
            match WaitForSingleObject(process, PATIENCE) {
                WAIT_TIMEOUT => Err(io::ErrorKind::TimedOut.into()),
                _ => Ok(()),
            }
        }
    }
}

/// Those that this process has left behind. There are none as long as it lives, because it can still wake them
/// up.
///
/// While its handle is open, Windows gives its number to nobody else, not even after its end. So whoever was
/// created in its lifetime and has this number as its parent does come from there. Without such a handle, that
/// would be a guess.
pub fn left_by(process: BorrowedHandle) -> io::Result<Vec<Sleeper>> {
    // SAFETY: The handle is open. Without a time to wait, this returns at once.
    if unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_TIMEOUT {
        return Ok(Vec::new());
    }
    let parent = Details::of(process)?;
    let is_its_child = |it: &Sleeper| {
        let lifetime = parent.created..=parent.ended;
        it.about.parent == parent.number && lifetime.contains(&it.about.created)
    };
    let sleepers = sleepers(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)?.into_iter();
    Ok(sleepers.filter(is_its_child).collect())
}

/// All whose parents are gone. That's for tests, which only look at them: nobody knows where they come from, so
/// nobody may end them.
pub fn orphans() -> io::Result<Vec<About>> {
    let has_no_parent = |it: &About| match open(it.parent, PROCESS_QUERY_LIMITED_INFORMATION) {
        // Anything younger is another process that has the number of the parent by now.
        Ok(parent) => Details::of(parent.as_handle())
            .is_ok_and(|parent| parent.ended != 0 || parent.created > it.created),
        // Whatever else is wrong, somebody has this number.
        Err(error) => error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32),
    };
    let all = sleepers(0)?.into_iter().map(|it| it.about);
    Ok(all.filter(has_no_parent).collect())
}

/// All processes that have never run, and that we may open with these rights besides looking.
fn sleepers(rights: u32) -> io::Result<Vec<Sleeper>> {
    let suspended = suspended()?.into_iter();
    Ok(suspended
        .filter_map(|(number, name)| {
            let looking = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ;
            let process = open(number, looking | rights).ok()?;
            let details = Details::of(process.as_handle()).ok()?;
            // A program that was suspended later has done something before, and may be needed again.
            let has_never_run = details.used == 0 && !has_begun(&process, &details)?;
            // Hosts keep one asleep, which ends with them. For a moment, it can still be there.
            (has_never_run && !details.is_ending).then(|| Sleeper {
                process,
                about: About {
                    name,
                    number,
                    created: details.created,
                    parent: details.parent,
                },
            })
        })
        .collect())
}

/// The numbers and names of processes with only one thread, if that's suspended.
fn suspended() -> io::Result<Vec<(u32, String)>> {
    const WAITING: u32 = 5;
    const SUSPENDED: u32 = 5;
    let list = list()?;
    let start = list.as_ptr().cast::<u8>();
    let (mut found, mut at) = (Vec::new(), 0);
    loop {
        // SAFETY: Windows has put such an entry there, with as many threads behind it as it says. All of it is
        // in `list`, and so are the names.
        let (entry, thread) = unsafe {
            let entry = start.add(at).cast::<SYSTEM_PROCESS_INFORMATION>();
            let thread = entry.add(1).cast::<SYSTEM_THREAD_INFORMATION>();
            let has_one = (*entry).NumberOfThreads == 1;
            (entry.read(), has_one.then(|| thread.read()))
        };
        if thread.is_some_and(|it| (it.ThreadState, it.WaitReason) == (WAITING, SUSPENDED)) {
            let (name, length) = (entry.ImageName.Buffer, entry.ImageName.Length / 2);
            let name = match name.is_null() {
                true => String::new(),
                // SAFETY: See above.
                false => unsafe {
                    String::from_utf16_lossy(std::slice::from_raw_parts(name, length.into()))
                },
            };
            found.push((entry.UniqueProcessId as usize as u32, name));
        }
        match entry.NextEntryOffset {
            0 => return Ok(found),
            next => at += next as usize,
        }
    }
}

/// What Windows says about all processes and their threads. It's a list of `u64`, because the entries need that
/// alignment.
fn list() -> io::Result<Vec<u64>> {
    let mut list = vec![0_u64; 1 << 17];
    loop {
        let (size, mut needed) = (size_of::<u64>() * list.len(), 0);
        // SAFETY: Pointer and size describe `list`, and there's a place for the size that it takes.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                list.as_mut_ptr().cast(),
                size as u32,
                &mut needed,
            )
        };
        match status {
            STATUS_SUCCESS => return Ok(list),
            // There may be more of them the next time.
            STATUS_INFO_LENGTH_MISMATCH => list = vec![0; list.len() * 2],
            status => {
                let problem = format!("Windows doesn't list the processes: {status:#x}");
                return Err(io::Error::other(problem));
            }
        }
    }
}

struct Details {
    number: u32,
    parent: u32,
    created: u64,
    /// 0 if it's still there.
    ended: u64,
    /// Whether somebody has ended it, although it may not be gone yet.
    is_ending: bool,
    /// How much processor time, in the same steps. Windows doesn't count every little bit.
    used: u64,
    /// Where it has what its loader knows.
    block: usize,
}

impl Details {
    fn of(process: BorrowedHandle) -> io::Result<Self> {
        let mut times = [FILETIME::default(); 4];
        let [created, ended, kernel, user] = &mut times;
        // SAFETY: The handle is open, and each pointer is a place of its own for one result.
        check(unsafe { GetProcessTimes(process.as_raw_handle(), created, ended, kernel, user) })?;
        let [created, ended, kernel, user] =
            times.map(|it| u64::from(it.dwHighDateTime) << 32 | u64::from(it.dwLowDateTime));
        // SAFETY: A plain C struct of numbers and pointers.
        let mut info: PROCESS_BASIC_INFORMATION = unsafe { zeroed() };
        // SAFETY: The handle is open. Pointer and size describe `info`, and the last argument may be null.
        let status = unsafe {
            NtQueryInformationProcess(
                process.as_raw_handle(),
                ProcessBasicInformation,
                (&raw mut info).cast(),
                size_of::<PROCESS_BASIC_INFORMATION>() as u32,
                null_mut(),
            )
        };
        if status != STATUS_SUCCESS {
            let problem = format!("Windows says nothing about a process: {status:#x}");
            return Err(io::Error::other(problem));
        }
        Ok(Self {
            number: info.UniqueProcessId as u32,
            parent: info.InheritedFromUniqueProcessId as u32,
            created,
            ended,
            is_ending: info.ExitStatus != STATUS_PENDING,
            used: kernel + user,
            block: info.PebBaseAddress as usize,
        })
    }
}

/// Whether it has begun to load its libraries, which is the first thing that every program does. `None` if
/// nobody can tell. This place is the same in every 64-bit Windows.
fn has_begun(process: &OwnedHandle, details: &Details) -> Option<bool> {
    const LOADER: usize = 0x18;
    let (mut loader, mut length) = (0_usize, 0);
    // SAFETY: The handle is open. Pointer and size describe `loader`. The address belongs to the other process,
    // and Windows checks it.
    let worked = unsafe {
        ReadProcessMemory(
            process.as_raw_handle(),
            (details.block + LOADER) as *const c_void,
            (&raw mut loader).cast(),
            size_of::<usize>(),
            &mut length,
        )
    };
    (worked != 0 && length == size_of::<usize>()).then_some(loader != 0)
}

fn open(number: u32, access: u32) -> io::Result<OwnedHandle> {
    // SAFETY: Plain numbers.
    let process = unsafe { OpenProcess(access, 0, number) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The call succeeded, so it's an open handle that nobody else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(process) })
}

fn check(succeeded: i32) -> io::Result<()> {
    match succeeded {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        os::windows::process::CommandExt,
        process::{Child, Command, Stdio},
    };

    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

    use super::*;

    /// How this test program is asked to create two others, one of them asleep.
    const CREATE_TWO: &str = "SEPULKIT_CREATE_TWO";

    fn ping(flags: u32) -> Child {
        let mut command = Command::new("ping");
        command.args(["-n", "60", "127.0.0.1"]).stdin(Stdio::null());
        command.stdout(Stdio::null()).stderr(Stdio::null());
        command
            .creation_flags(CREATE_NO_WINDOW | flags)
            .spawn()
            .unwrap()
    }

    /// `None` once it has ended, also if its number belongs to another one by then.
    fn find(number: u32, created: u64) -> Option<OwnedHandle> {
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE;
        let process = open(number, access).ok()?;
        let details = Details::of(process.as_handle()).ok()?;
        (details.created == created && details.ended == 0).then_some(process)
    }

    #[test]
    #[ignore = "only does something when another test starts it"]
    fn a_role_for_another_test() {
        if std::env::var_os(CREATE_TWO).is_none() {
            return;
        }
        let children = [ping(CREATE_SUSPENDED), ping(0)];
        let about = children.each_ref().map(|it| {
            let created = Details::of(it.as_handle()).unwrap().created;
            format!("{} {created}", it.id())
        });
        println!("\ncreated {}", about.join(" "));
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    #[test]
    fn only_what_nobody_can_wake_up_is_ended() {
        // One that sleeps as well, but it's ours.
        let mut own = ping(CREATE_SUSPENDED);
        let mut parent = Command::new(std::env::current_exe().unwrap());
        parent.args(["--ignored", "--exact", "--nocapture"]);
        let mut parent = parent
            .arg("sleepers::tests::a_role_for_another_test")
            .env(CREATE_TWO, "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = io::BufReader::new(parent.stdout.take().unwrap());
        let line = loop {
            let mut line = String::new();
            assert_ne!(io::BufRead::read_line(&mut said, &mut line).unwrap(), 0);
            if let Some(line) = line.strip_prefix("created ") {
                break line.trim().to_owned();
            }
        };
        let numbers: Vec<u64> = line.split(' ').map(|it| it.parse().unwrap()).collect();
        let [asleep, asleep_since, awake, awake_since] = numbers[..] else {
            panic!("{line}");
        };
        let (asleep, awake) = (asleep as u32, awake as u32);

        assert!(left_by(parent.as_handle()).unwrap().is_empty(), "it lives");
        let is_orphan = |number| {
            let all = orphans().unwrap();
            all.iter().any(|it| it.number == number)
        };
        assert!(!is_orphan(asleep));
        parent.kill().unwrap();
        parent.wait().unwrap();

        assert!(is_orphan(asleep));
        let left = left_by(parent.as_handle()).unwrap();
        let [sleeper] = <[Sleeper; 1]>::try_from(left).unwrap();
        let expected = About {
            name: sleeper.about.name.clone(),
            number: asleep,
            created: asleep_since,
            parent: parent.id(),
        };
        assert_eq!(sleeper.about, expected);
        assert!(expected.name.eq_ignore_ascii_case("ping.exe"));
        sleeper.end().unwrap();
        assert!(left_by(parent.as_handle()).unwrap().is_empty());
        assert!(!is_orphan(asleep));
        assert!(find(asleep, asleep_since).is_none());

        // The one that runs is still there, and so is ours.
        let awake = find(awake, awake_since).unwrap();
        assert!(own.try_wait().unwrap().is_none());
        // SAFETY: The handle is open and may do this.
        check(unsafe { TerminateProcess(awake.as_raw_handle(), 1) }).unwrap();
        own.kill().unwrap();
        own.wait().unwrap();
    }
}
