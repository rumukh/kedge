//! The servers of build tools that stay when their command is over, see [`known`].
//!
//! They stay in the job of their command, and this process keeps that open. So they still end when this process
//! does, and so does everything that they start. That can be for another command, because they work for whoever
//! asks them. But then its variables say so.

use std::{
    fs::OpenOptions,
    io,
    mem::{size_of, size_of_val, zeroed},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, OwnedHandle},
    },
    path::Path,
    ptr::null_mut,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use windows_sys::{
    Wdk::System::Threading::NtQueryInformationProcess,
    Win32::{
        Foundation::{STATUS_PENDING, STATUS_SUCCESS, UNICODE_STRING},
        Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, GetFinalPathNameByHandleW, VOLUME_NAME_NT,
        },
        System::{
            Memory::{MEM_IMAGE, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQueryEx},
            ProcessStatus::GetMappedFileNameW,
            Threading::{
                PROCESS_BASIC_INFORMATION, PROCESS_QUERY_INFORMATION, TerminateProcess,
                WaitForSingleObject,
            },
        },
    },
};

use super::{
    super::{
        AboutCalls, Call,
        known::{self, Crowd, Member, Server, sort_out},
    },
    PATIENCE,
    job::{
        ENDING, Job, READING, basic_information, created, is_alive, name, number, open,
        parameters_of, path, read, system_time, variables_of,
    },
};

/// What runs on this computer at one moment. Here, the jobs know everything that matters.
pub struct Overview;

impl Overview {
    pub fn now() -> Self {
        Self
    }
}

/// The jobs of a command that's over, because servers of build tools have stayed in there. Dropping this ends
/// them.
pub struct Left {
    jobs: Vec<Job>,
}

/// See [`Packed`](super::super::Packed).
#[derive(Serialize, Deserialize)]
pub struct LeftParts {
    jobs: usize,
}

impl Left {
    pub fn new(jobs: Vec<Job>) -> Self {
        Self { jobs }
    }

    /// The servers that are still there. Ends what one of them has started for a call that isn't running any more.
    pub fn servers(&mut self, _: &Overview, about: &AboutCalls) -> Vec<Server> {
        let crowd = self.look(about, true);
        crowd.others.iter().for_each(end_one);
        crowd.servers
    }

    /// Everything else. Only for a command that's just ending.
    pub fn others(&self, about: &AboutCalls) -> Vec<OwnedHandle> {
        self.look(about, false).others
    }

    /// Ends whatever is at work for this call, also servers.
    pub fn end_work_for(&mut self, _: &Overview, call: &str) {
        let works = |process: &OwnedHandle| {
            let info = basic_information(process);
            info.and_then(|info| call_of(&info)).as_deref() == Some(call)
        };
        let all = self.processes().filter(works);
        all.for_each(|process| end_one(&process));
    }

    /// Whether one of the servers is at work for a call that's running.
    pub fn is_at_work(&self, _: &Overview, about: &AboutCalls) -> bool {
        let all = self.processes();
        let mut calls = all.filter_map(|process| call_of(&basic_information(&process)?));
        calls.any(|call| about(&call) == Call::Runs)
    }

    /// How much processor time all of it has used so far.
    pub fn used(&self, _: &Overview) -> Duration {
        self.jobs.iter().map(Job::used).sum()
    }

    fn processes(&self) -> impl Iterator<Item = OwnedHandle> {
        self.jobs.iter().flat_map(Job::processes)
    }

    fn look(&self, about: &AboutCalls, is_over: bool) -> Crowd<OwnedHandle> {
        let all = self.processes().filter(is_alive).filter_map(|process| {
            let (created, info) = (created(&process)?, basic_information(&process)?);
            // Whoever has another status has ended, and only has to close its files.
            let is_there = info.ExitStatus == STATUS_PENDING;
            let server = is_there.then(|| what_is(&process)).flatten();
            let is_console = name(&process).is_some_and(|name| name == "conhost");
            let has_call = server.is_none() && !is_console;
            Some(Member {
                id: info.UniqueProcessId as u32,
                parent: info.InheritedFromUniqueProcessId as u32,
                since: system_time(created),
                server,
                is_console,
                call: has_call.then(|| call_of(&info)).flatten(),
                process,
            })
        });
        sort_out(all.collect(), about, is_over)
    }

    /// The servers that aren't at work for a call that runs, for [`Places::free`].
    pub fn idle(&self, about: &AboutCalls) -> Vec<Idle> {
        let idle = |process: OwnedHandle| {
            let info = basic_information(&process).filter(|_| is_server(&process))?;
            let is_at_work = call_of(&info).is_some_and(|call| about(&call) == Call::Runs);
            (!is_at_work).then_some(Idle(process, info))
        };
        self.processes().filter_map(idle).collect()
    }

    pub fn pack<'a>(&'a self, things: &mut Vec<BorrowedHandle<'a>>) -> LeftParts {
        things.extend(self.jobs.iter().map(|job| job.0.as_handle()));
        LeftParts {
            jobs: self.jobs.len(),
        }
    }

    /// Fails if one of the things is missing. If it does, nothing happens to the servers.
    pub fn unpack(parts: &LeftParts, things: Vec<OwnedHandle>) -> io::Result<Self> {
        if things.len() != parts.jobs {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let jobs = things.into_iter().map(Job).collect();
        Ok(Self { jobs })
    }

    /// Another process has the jobs open now, so nothing in there ends with this one.
    pub fn let_go(mut self) {
        self.jobs.clear();
    }
}

impl Drop for Left {
    fn drop(&mut self) {
        // Closing them would do the same, unless somebody else has them open, too.
        self.jobs.iter().for_each(Job::terminate);
    }
}

pub fn is_server(process: &OwnedHandle) -> bool {
    what_is(process).is_some()
}

fn what_is(process: &OwnedHandle) -> Option<&'static str> {
    known::server(&path(process)?, || line(process).map(|line| split(&line)))
}

/// The call for which somebody has started this process. Servers take over the variables of whoever asks them to
/// build something, so for those, it's the one that they work for. When they're done, it's mostly the first one.
fn call_of(info: &PROCESS_BASIC_INFORMATION) -> Option<String> {
    let process = open(info.UniqueProcessId, READING)?;
    let variables = variables_of(&process, info)?;
    let (units, _) = variables.as_chunks();
    let units: Vec<u16> = units.iter().map(|unit| u16::from_ne_bytes(*unit)).collect();
    let mut all = units.split(|unit| *unit == 0).map(String::from_utf16_lossy);
    all.find_map(|variable| {
        let (name, call) = variable.split_once('=')?;
        (name == crate::CALL_MARK).then(|| call.to_owned())
    })
}

pub fn end_one(process: &OwnedHandle) {
    let id = basic_information(process).map(|info| info.UniqueProcessId);
    // As long as this handle is open, no other process gets that number.
    if let Some(process) = id.and_then(|id| open(id, ENDING)) {
        // SAFETY: The handle is open.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
    }
}

/// How somebody has started it, with all arguments. Unlike its variables, everybody may ask for that.
fn line(process: &OwnedHandle) -> Option<String> {
    /// Not in Microsoft's documentation, but in every Windows since 8.1.
    const COMMAND_LINE: i32 = 60;
    const HEAD: usize = size_of::<UNICODE_STRING>();
    /// It can't be longer than that.
    const LARGEST: usize = HEAD + (u16::MAX as usize + 1);

    // Numbers, so that the head is where Windows expects it.
    let mut buffer = vec![0usize; LARGEST.div_ceil(size_of::<usize>())];
    // SAFETY: The handle is open. Pointer and size describe `buffer`, and the last argument may be null.
    let status = unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            COMMAND_LINE,
            buffer.as_mut_ptr().cast(),
            size_of_val(&*buffer) as u32,
            null_mut(),
        )
    };
    if status != STATUS_SUCCESS {
        return None;
    }
    // SAFETY: Windows has written one to the start of the buffer, which is large enough and aligned.
    let head = unsafe { buffer.as_ptr().cast::<UNICODE_STRING>().read() };
    let length = usize::from(head.Length) / size_of::<u16>();
    // SAFETY: The text comes right after the head, and the buffer has room for the longest one.
    let text = unsafe {
        let start = buffer.as_ptr().cast::<u8>().add(HEAD).cast::<u16>();
        std::slice::from_raw_parts(start, length)
    };
    Some(String::from_utf16_lossy(text))
}

/// The arguments in such a line, without the program. That's how nearly all programs divide it.
fn split(line: &str) -> Vec<String> {
    let line = line.trim_start();
    let end = match line.strip_prefix('"') {
        Some(quoted) => quoted.find('"').map(|at| at + 2),
        None => line.find([' ', '\t']),
    };
    let mut rest = line[end.unwrap_or(line.len())..].chars().peekable();
    let mut all = Vec::new();
    let (mut argument, mut is_quoted) = (None::<String>, false);
    while let Some(char) = rest.next() {
        match char {
            ' ' | '\t' if !is_quoted => all.extend(argument.take()),
            '"' => {
                let argument = argument.get_or_insert_default();
                if is_quoted && rest.next_if_eq(&'"').is_some() {
                    argument.push('"');
                } else {
                    is_quoted = !is_quoted;
                }
            }
            '\\' => {
                let mut count = 1;
                while rest.next_if_eq(&'\\').is_some() {
                    count += 1;
                }
                let argument = argument.get_or_insert_default();
                // Only before a quotation mark, two of them stand for one.
                let is_before_mark = rest.peek() == Some(&'"');
                let shown = if is_before_mark { count / 2 } else { count };
                argument.extend(std::iter::repeat_n('\\', shown));
                if is_before_mark && count % 2 == 1 {
                    argument.extend(rest.next());
                }
            }
            char => argument.get_or_insert_default().push(char),
        }
    }
    all.extend(argument);
    all
}

/// A server that waits for work.
pub struct Idle(OwnedHandle, PROCESS_BASIC_INFORMATION);

/// What somebody wants to delete. Windows refuses that for a folder in which a program runs, or has its current
/// folder, and for one with a library in it that's loaded. Servers have nothing else open while they wait.
///
/// Everything here asks the disk. That can take long if a folder is on another computer.
pub struct Places(Vec<String>);

impl Places {
    pub fn new<'a>(all: impl Iterator<Item = &'a Path>) -> Self {
        Self(all.filter_map(real_name).collect())
    }

    fn have(&self, name: &str) -> bool {
        let mut all = self
            .0
            .iter()
            .filter_map(|place| name.strip_prefix(&**place));
        all.any(|rest| rest.is_empty() || rest.starts_with('\\'))
    }

    /// Ends those servers that have something open in there, and waits for that.
    pub fn free(&self, servers: Vec<Idle>) {
        let mut all = servers;
        all.retain(|Idle(process, info)| self.are_open_in(process, info));
        all.iter().for_each(|Idle(process, _)| end_one(process));
        let until = Instant::now() + PATIENCE;
        for Idle(process, _) in &all {
            let left = until.saturating_duration_since(Instant::now());
            // SAFETY: The handle is open.
            unsafe { WaitForSingleObject(process.as_raw_handle(), left.as_millis() as u32) };
        }
    }

    fn are_open_in(&self, process: &OwnedHandle, info: &PROCESS_BASIC_INFORMATION) -> bool {
        let is_here = |path: &Path| real_name(path).is_some_and(|name| self.have(&name));
        if path(process).is_some_and(|program| is_here(&program)) {
            return true;
        }
        let Some(process) = open(info.UniqueProcessId, READING | PROCESS_QUERY_INFORMATION) else {
            return false;
        };
        let folder = folder_of(&process, info);
        folder.is_some_and(|folder| is_here(Path::new(&folder)))
            || files_in_memory_of(&process, |name| self.have(name))
    }
}

/// What Windows itself calls it. It has only one such name, and that has no large letters in here.
fn real_name(path: &Path) -> Option<String> {
    let mut options = OpenOptions::new();
    // That's enough to ask for its name, and needed for folders.
    options
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    let file = options.open(path).ok()?;
    let mut name = vec![0u16; 1 << 15];
    // SAFETY: The handle is open. Pointer and length describe `name`.
    let length = unsafe {
        let (start, length) = (name.as_mut_ptr(), name.len() as u32);
        GetFinalPathNameByHandleW(file.as_raw_handle(), start, length, VOLUME_NAME_NT)
    };
    let name = name
        .get(..length as usize)
        .filter(|name| !name.is_empty())?;
    let name = String::from_utf16_lossy(name).to_lowercase();
    Some(name.trim_end_matches('\\').to_owned())
}

/// The current folder of another process. As with its variables, the place is the same in every 64-bit Windows.
fn folder_of(process: &OwnedHandle, info: &PROCESS_BASIC_INFORMATION) -> Option<String> {
    const FOLDER: usize = 0x38;
    let at = parameters_of(process, info)? + FOLDER;
    // The length comes first, in the lowest two bytes, and then where the text is.
    let length = number(process, at)? & 0xffff;
    let text = read(process, number(process, at + size_of::<usize>())?, length)?;
    let (units, _) = text.as_chunks();
    let units: Vec<u16> = units.iter().map(|unit| u16::from_ne_bytes(*unit)).collect();
    Some(String::from_utf16_lossy(&units))
}

/// Whether one of the files that are a part of its memory is such a one. All programs and libraries that it has
/// loaded are. Their names are as in [`real_name`].
fn files_in_memory_of(process: &OwnedHandle, is_one: impl Fn(&str) -> bool) -> bool {
    let (mut at, mut name) = (0usize, vec![0u16; 1 << 15]);
    loop {
        // SAFETY: A plain C struct of numbers.
        let mut region: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
        // SAFETY: The handle is open. Pointer and size describe `region`. The address belongs to the other
        // process, and Windows checks it.
        let size = unsafe {
            let size = size_of::<MEMORY_BASIC_INFORMATION>();
            VirtualQueryEx(process.as_raw_handle(), at as *const _, &mut region, size)
        };
        let next = (region.BaseAddress as usize).checked_add(region.RegionSize);
        let Some(next) = next.filter(|next| size != 0 && *next > at) else {
            return false;
        };
        let is_first = region.BaseAddress == region.AllocationBase;
        if is_first && matches!(region.Type, MEM_IMAGE | MEM_MAPPED) {
            // SAFETY: The handle is open. Pointer and length describe `name`.
            let length = unsafe {
                let (start, length) = (name.as_mut_ptr(), name.len() as u32);
                GetMappedFileNameW(process.as_raw_handle(), region.BaseAddress, start, length)
            };
            let name = name.get(..length as usize).unwrap_or_default();
            let mut name = String::from_utf16_lossy(name).to_lowercase();
            // It's what somebody has written to open it, and that can have short names like `PROGRA~1` in it.
            if name.contains('~') {
                let real = real_name(Path::new(&format!(r"\\?\GLOBALROOT{name}")));
                name = real.unwrap_or(name);
            }
            if is_one(&name) {
                return true;
            }
        }
        at = next;
    }
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::OsString,
        fs::{self, File},
        io::{BufRead, BufReader},
        iter,
        os::windows::{ffi::OsStringExt, process::CommandExt},
        path::PathBuf,
        process::{Child, Command, Stdio},
    };

    use windows_sys::Win32::{
        Storage::FileSystem::GetShortPathNameW,
        System::{
            Memory::{
                CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile,
            },
            Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED},
        },
    };

    use super::{
        super::{own, wide},
        *,
    };

    fn handle(child: &Child) -> OwnedHandle {
        child.as_handle().try_clone_to_owned().unwrap()
    }

    #[test]
    fn a_line_is_divided_as_its_program_does_it() {
        let arguments = [
            "/nologo",
            "a b",
            r"c\d",
            r#"e"f"#,
            r"g h\",
            r#"i\"j"#,
            "",
            r"f:\\bazel\\A-server.jar",
            "-pipename:x",
        ];
        // It never runs.
        let mut child = Command::new("cmd");
        child
            .args(arguments)
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        let mut child = child.spawn().unwrap();
        let line = line(&handle(&child));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(split(&line.unwrap()), arguments);
        assert_eq!(split(r#""C:\a b\java.exe" -jar x.jar"#), ["-jar", "x.jar"]);
        assert_eq!(split("java  -version "), ["-version"]);
        assert!(split("").is_empty() && split("java").is_empty());
    }

    /// Servers take over the variables of whoever asks them for something.
    #[test]
    fn a_process_says_for_whom_it_works_now() {
        let mut child = Command::new("powershell");
        let script = "$env:SEPULKIT_CALL = 'b'; 'ready'; Start-Sleep 60";
        child
            .args(["-NoProfile", "-Command", script])
            .env(crate::CALL_MARK, "a");
        child
            .stdout(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        let mut child = child.spawn().unwrap();
        let mut line = String::new();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        output.read_line(&mut line).unwrap();
        let call = call_of(&basic_information(&handle(&child)).unwrap());
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((line.trim(), call.as_deref()), ("ready", Some("b")));
    }

    /// If this volume has such names.
    fn short_name(path: &Path) -> PathBuf {
        let (long, mut short) = (wide(path.as_os_str()), vec![0u16; 1 << 15]);
        // SAFETY: The text ends with a zero. Pointer and length describe `short`.
        let length = unsafe {
            let (start, length) = (short.as_mut_ptr(), short.len() as u32);
            GetShortPathNameW(long.as_ptr(), start, length)
        };
        OsString::from_wide(&short[..length as usize]).into()
    }

    #[test]
    fn whoever_has_loaded_a_file_has_its_folder_open() {
        let folder = tempfile::tempdir().unwrap();
        let [x, xy] = ["a long name", "a long name and more"].map(|name| folder.path().join(name));
        fs::create_dir(&x).unwrap();
        fs::create_dir(&xy).unwrap();
        // Windows reports the name with which somebody has opened a file first.
        let [by_short_name, library] = [&short_name(&xy), &xy].map(|it| it.join("Library.dll"));
        fs::write(&by_short_name, [1; 100]).unwrap();
        let process = open(std::process::id() as usize, READING).unwrap();
        let info = basic_information(&process).unwrap();
        let is_open = |place: &Path| Places::new(iter::once(place)).are_open_in(&process, &info);
        assert!(!is_open(folder.path()));

        let file = File::open(by_short_name).unwrap();
        // SAFETY: The handle is open. Without a name and a size, it's all of the file.
        let mapping = own(unsafe {
            let file = file.as_raw_handle();
            CreateFileMappingW(
                file,
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        });
        let mapping = mapping.unwrap();
        // SAFETY: The handle is open.
        let view = unsafe { MapViewOfFile(mapping.as_raw_handle(), FILE_MAP_READ, 0, 0, 0) };
        assert!(!view.Value.is_null());
        drop((file, mapping));
        let capitals = library.to_str().unwrap().to_uppercase();
        for place in [folder.path(), &xy, &library, Path::new(&capitals)] {
            assert!(is_open(place), "{}", place.display());
        }
        assert!(!is_open(&x), "only the start of its name is the same");
        assert!(!is_open(&folder.path().join("gone")));
        // SAFETY: Nobody uses it any more.
        unsafe { UnmapViewOfFile(view) };
        assert!(!is_open(folder.path()));
    }
}
