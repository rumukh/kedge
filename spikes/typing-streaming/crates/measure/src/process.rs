//! CPU time and memory of the measured process, read from outside.

#![allow(unsafe_code)]

use anyhow::Result;
use serde::Serialize;
use windows::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE},
    System::{
        ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
        },
        Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        WindowsProgramming::QueryProcessCycleTime,
    },
};

use crate::clock;

pub struct ProcessMeter(HANDLE);

// SAFETY: a process handle can be used from any thread.
unsafe impl Send for ProcessMeter {}

#[derive(Clone, Copy, Debug)]
pub struct CpuReading {
    at: i64,
    /// Time on all cores, in units of 100 ns.
    busy: u64,
    cycles: u64,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct CpuUse {
    /// 100 means one core was busy all the time.
    pub percent_of_one_core: f64,
    pub megacycles_per_second: f64,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Memory {
    pub working_set_mb: f64,
    /// The part of the working set no other process shares.
    pub private_working_set_mb: f64,
    pub committed_mb: f64,
}

impl ProcessMeter {
    pub fn new(process: u32) -> Result<Self> {
        // SAFETY: no pointers.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process)? };
        Ok(Self(handle))
    }

    pub fn cpu(&self) -> Result<CpuReading> {
        let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
        let mut cycles = 0;
        // SAFETY: the handle is open and all pointers are valid for the calls.
        unsafe {
            GetProcessTimes(self.0, &mut created, &mut exited, &mut kernel, &mut user)?;
            QueryProcessCycleTime(self.0, &mut cycles)?;
        }
        let whole =
            |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
        Ok(CpuReading {
            at: clock::now(),
            busy: whole(kernel) + whole(user),
            cycles,
        })
    }

    pub fn cpu_since(&self, earlier: CpuReading) -> Result<CpuUse> {
        let now = self.cpu()?;
        let seconds = clock::millis(now.at - earlier.at) / 1000.;
        Ok(CpuUse {
            percent_of_one_core: (now.busy - earlier.busy) as f64 / 1e7 / seconds * 100.,
            megacycles_per_second: (now.cycles - earlier.cycles) as f64 / 1e6 / seconds,
        })
    }

    pub fn memory(&self) -> Result<Memory> {
        let mut memory = PROCESS_MEMORY_COUNTERS_EX2::default();
        let size = size_of_val(&memory) as u32;
        memory.cb = size;
        // SAFETY: the structure starts with the plain counters, and `size` is its real size.
        unsafe {
            GetProcessMemoryInfo(
                self.0,
                (&raw mut memory).cast::<PROCESS_MEMORY_COUNTERS>(),
                size,
            )?;
        }
        let megabytes = |bytes: usize| bytes as f64 / 1024. / 1024.;
        Ok(Memory {
            working_set_mb: megabytes(memory.WorkingSetSize),
            private_working_set_mb: megabytes(memory.PrivateWorkingSetSize),
            committed_mb: megabytes(memory.PrivateUsage),
        })
    }
}

impl Drop for ProcessMeter {
    fn drop(&mut self) {
        // SAFETY: the handle is open and not used again.
        let _ = unsafe { CloseHandle(self.0) };
    }
}
