//! Locks programs in with a container of Windows.
//!
//! Windows 11 has these since September 2026, for everybody and without an administrator. Microsoft's own library for
//! them, MXC, calls the same functions. Their documentation has only the names so far. How to call them is from the
//! sources of that library (MIT), above all from `external/windows-sdk/ProcessSecurityEnvironment.fbs` in there.
//!
//! - **What a container allows can't change any more.** A new one takes about 25 ms.
//! - **Each one uses up a number,** and Windows has about 64,000 of them until its next start, for everybody together.
//!   So one is for many programs, and never for each command.
//! - **If we close it or end, nobody in there gets out.** They go on with what they're allowed.
//! - **Only one program from the Store fits in.** Windows refuses the second one. So there's none at all here.
//! - **Windows sets `LOCALAPPDATA`, `TEMP` and `TMP`** for everybody in there, whatever we say. Those folders belong to
//!   the container and go with it, also if we crash.
//! - **A process only inherits its input, its output and its errors,** whatever else is in the list for it. So
//!   [`hand_over`] gives it the rest.

use std::{
    ffi::{CStr, OsStr, c_void},
    io,
    mem::{size_of, transmute},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU32, AtomicUsize, Ordering},
    },
};

use if_addrs::IfAddr;
use windows_sys::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE},
    Security::{GetTokenInformation, TOKEN_QUERY, TokenAppContainerNumber},
    Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW},
    System::{
        JobObjects::{
            JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_DISPLAYSETTINGS,
            JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_GLOBALATOMS,
            JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
            JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
        },
        LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

use super::{
    super::{
        Channels,
        lock::{NoLock, Rights},
    },
    check, wide,
};

mod desktop;
mod flat;
use flat::{Fields, Value};
#[cfg(test)]
mod tests;

/// With this, `CreateProcessW` puts the new process into a container.
pub const ATTRIBUTE: u32 = 35 | 0x0002_0000;

/// From this number on, we make no more. That's half of what Windows has, and the others are for other programs.
/// Nobody gets there unless something goes wrong.
const MOST: u32 = 32_000;

/// How many there have been since the last start of Windows, as far as we know. The first one in each host is made
/// without knowing that.
static MADE: AtomicU32 = AtomicU32::new(0);

/// What Windows has to know: folders that stay closed, folders that only show their names, and servers of a program in
/// the same container. All of them are there since September 2026.
const NEEDED: u64 = 0x1 | 0x4 | 0x8;

/// Windows of other programs, the clipboard, the settings of the screen, and the end of the whole session.
const NO_WINDOWS: u32 = JOB_OBJECT_UILIMIT_DESKTOP
    | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
    | JOB_OBJECT_UILIMIT_EXITWINDOWS
    | JOB_OBJECT_UILIMIT_GLOBALATOMS
    | JOB_OBJECT_UILIMIT_HANDLES
    | JOB_OBJECT_UILIMIT_READCLIPBOARD
    | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
    | JOB_OBJECT_UILIMIT_WRITECLIPBOARD;

/// The addresses of computers nearby, and how many bits of them count. If a network is "public" for Windows, and most at
/// home are, the router and everybody else in there would count as internet.
const NEARBY: [(&str, u8); 9] = [
    ("10.0.0.0", 8),
    ("100.64.0.0", 10),
    ("169.254.0.0", 16),
    ("172.16.0.0", 12),
    ("192.168.0.0", 16),
    ("224.0.0.0", 4),
    ("fc00::", 7),
    ("fe80::", 10),
    ("ff00::", 8),
];

/// Programs that are started with it only get what its [`Rights`] say. Any number of them can be in there, one after
/// another or at once.
#[derive(Clone)]
pub struct Lock(Arc<Container>);

struct Container {
    handle: HANDLE,
    close: Close,
    desktop: &'static [u16],
    /// See [`open_drives`]. They're closed in there.
    drives: Vec<PathBuf>,
    /// The same for [`networks`], if the internet is open.
    networks: Option<Vec<(String, u8)>>,
}

// SAFETY: To us, it's only a number, and every thread may use it.
unsafe impl Send for Container {}
// SAFETY: As above.
unsafe impl Sync for Container {}

type Create = unsafe extern "system" fn(*const c_void, u32, u32, *mut HANDLE) -> i32;
type Close = unsafe extern "system" fn(HANDLE);
type Support = unsafe extern "system" fn(*mut u64) -> i32;
type Unknown = unsafe extern "system" fn() -> isize;

#[derive(Clone, Copy)]
struct Functions {
    create: Create,
    close: Close,
}

impl Functions {
    /// `None` if this Windows doesn't have them, or not all that we need.
    fn find() -> Option<Self> {
        let library = wide(OsStr::new("processmodel.dll"));
        // SAFETY: The name ends in a zero, and it's only looked up in the folder of Windows. The library stays.
        let library =
            unsafe { LoadLibraryExW(library.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if library.is_null() {
            return None;
        }
        // SAFETY: The library is there, and the name ends in a zero.
        let find = |name: &CStr| unsafe { GetProcAddress(library, name.as_ptr().cast()) };
        // SAFETY: These are their types.
        let (support, functions) = unsafe {
            (
                transmute::<Unknown, Support>(find(c"QueryProcessSecurityEnvironmentSupport")?),
                Self {
                    create: transmute::<Unknown, Create>(find(
                        c"CreateProcessSecurityEnvironment",
                    )?),
                    close: transmute::<Unknown, Close>(find(c"CloseProcessSecurityEnvironment")?),
                },
            )
        };
        let mut known = 0;
        // SAFETY: There's room for the answer.
        let result = unsafe { support(&mut known) };
        (result >= 0 && known & NEEDED == NEEDED).then_some(functions)
    }

    fn get() -> Option<Self> {
        static FOUND: OnceLock<Option<Functions>> = OnceLock::new();
        *FOUND.get_or_init(Self::find)
    }
}

impl Lock {
    /// Whether this Windows can do it at all.
    pub fn is_known() -> bool {
        Functions::get().is_some()
    }

    pub fn new(rights: &Rights) -> Result<Self, NoLock> {
        let drives = open_drives();
        let mut rights = rights.clone();
        rights.deny.extend(drives.iter().cloned());
        let networks = rights.internet.then(networks).transpose();
        let networks = networks.map_err(NoLock::Refused)?;
        let description = describe(&rights, networks.as_deref()).map_err(NoLock::Refused)?;
        let Functions { create, close } = Functions::get().ok_or(NoLock::Unknown)?;
        let desktop = desktop::name().map_err(NoLock::Refused)?;
        count(&MADE)?;
        let mut handle = null_mut();
        // SAFETY: The description is as long as it says, and there's room for the handle.
        let result = unsafe {
            create(
                description.as_ptr().cast(),
                description.len() as u32,
                0,
                &mut handle,
            )
        };
        if result < 0 || handle.is_null() {
            return Err(NoLock::Refused(problem(result)));
        }
        Ok(Self(Arc::new(Container {
            handle,
            close,
            desktop,
            drives,
            networks,
        })))
    }

    /// Whether it still keeps to its [`Rights`]. If somebody has plugged in a USB stick since then, it may be open in there,
    /// and nobody can change that any more. So whatever starts after that needs another lock. The same goes for a computer
    /// that somebody has taken to another network.
    pub fn holds(&self) -> bool {
        let Container {
            drives, networks, ..
        } = &*self.0;
        let knows_all = |known: &Vec<_>| {
            let now = self::networks();
            now.is_ok_and(|now| now.iter().all(|it| known.contains(it)))
        };
        open_drives().iter().all(|it| drives.contains(it))
            && networks.as_ref().is_none_or(knows_all)
    }

    /// The name of the desktop for its programs.
    pub fn desktop(&self) -> &'static [u16] {
        self.0.desktop
    }

    /// For [`ATTRIBUTE`]. It's open for as long as this is there.
    pub fn handle(&self) -> &HANDLE {
        &self.0.handle
    }

    /// Looks at the number that Windows has given to the container of this process.
    pub fn count(process: &OwnedHandle) {
        if let Ok(number) = number(process) {
            MADE.fetch_max(number, Ordering::Relaxed);
        }
    }
}

/// The numbers that the two further pipes of a shell get in a lock. Its command line has them in it, and that's written
/// before anybody can know them. But a new process has nothing else than its usual three, so they're the same each time.
static LATE: [AtomicUsize; 2] = [AtomicUsize::new(16), AtomicUsize::new(20)];

pub fn late_channels() -> Channels {
    let [message, notes] = [&LATE[0], &LATE[1]].map(|it| it.load(Ordering::Relaxed));
    Channels { message, notes }
}

/// Puts these into a process that hasn't run yet. If they get other numbers than it expects, it must never run. But
/// then [`late_channels`] says the right ones.
pub fn hand_over(process: &OwnedHandle, handles: [HANDLE; 2], late: Channels) -> io::Result<()> {
    let mut found = [0; 2];
    for (handle, found) in handles.into_iter().zip(&mut found) {
        let mut theirs = null_mut();
        // SAFETY: Both processes and the handle are open, and there's room for the new one.
        check(unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                handle,
                process.as_raw_handle(),
                &mut theirs,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        })?;
        *found = theirs as usize;
    }
    if found == [late.message, late.notes] {
        return Ok(());
    }
    for (number, found) in LATE.iter().zip(found) {
        number.store(found, Ordering::Relaxed);
    }
    Err(io::Error::other("its pipes got other numbers"))
}

/// It's 0 for a process without a container.
fn number(process: &OwnedHandle) -> io::Result<u32> {
    let mut token = null_mut();
    // SAFETY: The process is open, and there's room for the handle.
    check(unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut token) })?;
    // SAFETY: The call succeeded, so the handle is valid and ours.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let (mut number, mut length) = (0_u32, 0);
    // SAFETY: There's room for the answer, which has this size.
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenAppContainerNumber,
            (&raw mut number).cast(),
            size_of::<u32>() as u32,
            &mut length,
        )
    })?;
    Ok(number)
}

impl Drop for Container {
    fn drop(&mut self) {
        // SAFETY: It's open, and nobody uses it any more.
        unsafe { (self.close)(self.handle) };
    }
}

/// Counts one more, unless there were too many already.
fn count(made: &AtomicU32) -> Result<(), NoLock> {
    let more = |made| (made < MOST).then(|| made + 1);
    let counted = made.try_update(Ordering::Relaxed, Ordering::Relaxed, more);
    counted.map(drop).map_err(|_| NoLock::TooMany)
}

/// Functions of this kind put the numbers of all others into the lower half of theirs.
fn problem(result: i32) -> io::Error {
    const OTHERS: u32 = 0x8007_0000;
    match result.cast_unsigned() {
        code if code & 0xFFFF_0000 == OTHERS => {
            io::Error::from_raw_os_error((code & 0xFFFF).cast_signed())
        }
        code => io::Error::other(format!("{code:#010x}")),
    }
}

/// The names are from `ProcessSecurityEnvironment.fbs`, see above. Only additions are allowed there, so the places
/// stay the same.
fn describe(rights: &Rights, networks: Option<&[(String, u8)]>) -> io::Result<Vec<u8>> {
    let mut capabilities = vec!["registryRead"];
    if rights.internet {
        capabilities.push("internetClient");
    }
    let nearby = NEARBY.map(|(address, bits)| (address.to_owned(), bits));
    let networks = networks.unwrap_or_default().iter().cloned();
    let nearby = nearby.into_iter().chain(networks).map(|(address, bits)| {
        let subnet = vec![Some(Value::Text(address)), Some(Value::Byte(bits))];
        Value::Table(vec![Some(Value::Table(subnet))])
    });
    let to_nearby = Value::Table(vec![Some(Value::List(nearby.collect()))]);
    let egress: Fields = vec![
        // default_action
        Some(Value::Byte(u8::from(rights.internet))),
        // allow
        None,
        // deny: that's what counts if both fit
        Some(Value::List(vec![to_nearby])),
    ];
    let network_policy: Fields = vec![
        // proxy
        None,
        Some(Value::Table(egress)),
    ];
    let fields = vec![
        // version: the first one with fs_enumerate
        Some(Value::Pair(1, 1)),
        // capabilities. Without `registryRead`, .NET and others can't look up a single setting.
        Some(Value::Text(capabilities.join(","))),
        // disallow_win32k_system_calls: most programs couldn't even start then.
        None,
        // ui_restrictions
        Some(Value::Long(NO_WINDOWS.into())),
        // fs_read_write
        folders(&rights.change)?,
        // fs_read_only
        folders(&rights.read)?,
        // fs_deny
        folders(&rights.deny)?,
        Some(Value::Table(network_policy)),
        // fs_enumerate
        folders(&rights.names)?,
    ];
    Ok(flat::write(*b"PSEC", &fields))
}

/// The networks that this computer is in, as in [`NEARBY`] and without those. With IPv6, everybody at home has an address
/// in the internet, too.
fn networks() -> io::Result<Vec<(String, u8)>> {
    let is_nearby = |ip| {
        let mut nearby = NEARBY.iter();
        nearby.any(|(start, bits)| start_of(ip, *bits) == *start)
    };
    let all = if_addrs::get_if_addrs()?.into_iter().filter_map(|it| {
        let (bits, most) = match &it.addr {
            IfAddr::V4(it) => (it.prefixlen, 32),
            IfAddr::V6(it) => (it.prefixlen, 128),
        };
        // With all bits, it's only this computer. And with a few, it's no network but the way to all others.
        let counts = (8..most).contains(&bits) && !it.is_loopback() && !is_nearby(it.ip());
        counts.then(|| (start_of(it.ip(), bits), bits))
    });
    Ok(all.collect())
}

/// The first address of a network, from any one in it.
fn start_of(ip: IpAddr, bits: u8) -> String {
    let bits = u32::from(bits);
    match ip {
        IpAddr::V4(ip) => {
            let others = u32::MAX.checked_shr(bits).unwrap_or(0);
            Ipv4Addr::from_bits(ip.to_bits() & !others).to_string()
        }
        IpAddr::V6(ip) => {
            let others = u128::MAX.checked_shr(bits).unwrap_or(0);
            Ipv6Addr::from_bits(ip.to_bits() & !others).to_string()
        }
    }
}
/// Drives that don't know any permissions, such as most USB sticks. Everybody in a container could use everything on
/// them, so they're closed, except for what somebody has a right to.
fn open_drives() -> Vec<PathBuf> {
    let all = ('A'..='Z').map(|letter| format!("{letter}:\\"));
    let open = all.filter(|top| has_permissions(top) == Some(false));
    open.map(PathBuf::from).collect()
}

/// `None` if there's no such drive, or if it's on another computer. That one could take minutes to answer.
fn has_permissions(top: &str) -> Option<bool> {
    const REMOTE: u32 = 4;
    const PERSISTENT_ACLS: u32 = 8;
    let top = wide(OsStr::new(top));
    // SAFETY: The name ends in a zero.
    if unsafe { GetDriveTypeW(top.as_ptr()) } == REMOTE {
        return None;
    }
    let mut flags = 0;
    // SAFETY: The name ends in a zero, there's room for the flags, and nobody wants the rest.
    let is_there = unsafe {
        GetVolumeInformationW(
            top.as_ptr(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    (is_there != 0).then_some(flags & PERSISTENT_ACLS != 0)
}

fn folders(all: &[PathBuf]) -> io::Result<Option<Value>> {
    let all: Vec<_> = all
        .iter()
        .map(|it| plain(it).map(Value::Text))
        .collect::<io::Result<_>>()?;
    Ok((!all.is_empty()).then_some(Value::List(all)))
}

/// A whole path on a drive, in its usual form. Windows would take any other one for another place, or not count it.
fn plain(path: &Path) -> io::Result<String> {
    let mut parts = path.components();
    let is_whole = matches!(parts.next(), Some(Component::Prefix(it)) if matches!(it.kind(), Prefix::Disk(_)))
        && parts.next() == Some(Component::RootDir)
        && parts.all(|part| matches!(part, Component::Normal(_)));
    let usual: PathBuf = path.components().collect();
    let text = usual.to_str().filter(|_| is_whole);
    text.map(String::from).ok_or_else(|| {
        let problem = format!("a lock can't have `{}` in it", path.display());
        io::Error::new(io::ErrorKind::InvalidInput, problem)
    })
}
