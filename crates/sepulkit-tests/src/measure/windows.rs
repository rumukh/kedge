// Rust has no safe way to do this. Every call gets pointers to local values of the right size, and
// each handle is open until its owner is dropped.
#![allow(unsafe_code)]

use std::{
    io, mem,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

use windows_sys::{
    Win32::{
        Foundation::{FILETIME, HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            Threading::{
                GR_GDIOBJECTS, GR_USEROBJECTS, GetGuiResources, GetProcessHandleCount,
                GetProcessIoCounters, GetProcessTimes, IO_COUNTERS, OpenProcess,
                PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
            },
            WindowsProgramming::QueryProcessCycleTime,
        },
    },
    core::BOOL,
};

use super::{Process, Used};

fn check(result: BOOL) -> io::Result<()> {
    match result {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

fn open(process: u32, rights: u32) -> io::Result<OwnedHandle> {
    let handle = unsafe { OpenProcess(rights, 0, process) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub fn used(process: u32) -> io::Result<Used> {
    let owner = open(process, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let handle: HANDLE = owner.as_raw_handle();
    let mut memory = PROCESS_MEMORY_COUNTERS_EX {
        cb: mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    let (mut cycles, mut handles, mut traffic) = (0, 0, IO_COUNTERS::default());
    unsafe {
        let size = memory.cb;
        check(K32GetProcessMemoryInfo(
            handle,
            (&raw mut memory).cast(),
            size,
        ))?;
        check(QueryProcessCycleTime(handle, &raw mut cycles))?;
        check(GetProcessHandleCount(handle, &raw mut handles))?;
        check(GetProcessIoCounters(handle, &raw mut traffic))?;
    }
    let mut threads = None;
    each_process(|entry| {
        if entry.th32ProcessID == process {
            threads = Some(entry.cntThreads);
        }
    })?;
    let gone = || io::Error::new(io::ErrorKind::NotFound, "it has ended");
    Ok(Used {
        memory: memory.PrivateUsage as u64,
        handles: Some(handles.into()),
        threads: threads.ok_or_else(gone)?.into(),
        // Windows' usual times grow in steps of 15.6 ms, and whoever runs at that moment gets the
        // whole step. Something short that a timer starts runs exactly then, so it would look much
        // more expensive than it is.
        cpu: Duration::from_secs_f64(cycles as f64 / cycles_in_a_second()),
        written: Some(traffic.WriteTransferCount),
    })
}

/// They're always the same, however fast the processor runs at the moment.
fn cycles_in_a_second() -> f64 {
    static CYCLES: OnceLock<f64> = OnceLock::new();
    *CYCLES.get_or_init(|| {
        let (start, before) = (Instant::now(), cycles());
        thread::sleep(Duration::from_millis(100));
        (cycles() - before) as f64 / start.elapsed().as_secs_f64()
    })
}

#[cfg(target_arch = "x86_64")]
fn cycles() -> u64 {
    unsafe { std::arch::x86_64::_rdtsc() }
}

/// On Arm, CI only tests what has nothing to do with speed.
#[cfg(not(target_arch = "x86_64"))]
fn cycles() -> u64 {
    unimplemented!("nobody has measured anything there yet")
}

pub fn window_parts(process: u32) -> Option<u64> {
    let owner = open(process, PROCESS_QUERY_INFORMATION).ok()?;
    let count = |kind| unsafe { GetGuiResources(owner.as_raw_handle(), kind) };
    Some(u64::from(count(GR_GDIOBJECTS)) + u64::from(count(GR_USEROBJECTS)))
}

fn each_process(mut look: impl FnMut(&PROCESSENTRY32W)) -> io::Result<()> {
    let list = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if list == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let list = unsafe { OwnedHandle::from_raw_handle(list) };
    let mut entry = PROCESSENTRY32W {
        dwSize: mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut has_one = unsafe { Process32FirstW(list.as_raw_handle(), &raw mut entry) };
    while has_one != 0 {
        look(&entry);
        has_one = unsafe { Process32NextW(list.as_raw_handle(), &raw mut entry) };
    }
    Ok(())
}

pub fn processes() -> io::Result<Vec<Process>> {
    let mut all = Vec::new();
    each_process(|entry| {
        let name = &entry.szExeFile;
        let end = name.iter().position(|it| *it == 0).unwrap_or(name.len());
        let name = String::from_utf16_lossy(&name[..end]);
        all.push(Process {
            id: entry.th32ProcessID,
            parent: entry.th32ParentProcessID,
            name: name.trim_end_matches(".exe").to_owned(),
            is_dead: false,
            started: started(entry.th32ProcessID).unwrap_or(0),
        });
    })?;
    Ok(all)
}

fn started(process: u32) -> io::Result<u64> {
    let owner = open(process, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut times = [FILETIME::default(); 4];
    let [start, end, kernel, user] = &mut times;
    check(unsafe { GetProcessTimes(owner.as_raw_handle(), start, end, kernel, user) })?;
    Ok(u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime))
}
