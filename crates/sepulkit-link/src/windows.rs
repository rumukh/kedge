//! Who may use what Sepulkit creates on Windows. All unsafe code of this crate is in here.

#![allow(unsafe_code)]

use std::{
    ffi::{OsStr, OsString, c_void},
    fs, io, mem,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    },
    path::{self, Path},
    ptr::null_mut,
};

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_SUCCESS, HANDLE, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetNamedSecurityInfoW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
            SE_KERNEL_OBJECT,
        },
        DACL_SECURITY_INFORMATION, GetAce, GetTokenInformation, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
        SetFileSecurityW, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER, TokenElevationType,
        TokenElevationTypeFull, TokenUser,
    },
    Storage::FileSystem::{
        CreateDirectoryW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
        GetVolumePathNameW,
    },
    System::{
        Pipes::GetNamedPipeClientProcessId,
        Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_DUP_HANDLE},
    },
};

/// Memory that Windows allocated for us.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: Only made from pointers that Windows says to free like this, and nobody else
        // frees them.
        unsafe { LocalFree(self.0) };
    }
}

/// The ID of the user this process runs as.
pub fn user() -> io::Result<String> {
    let mut answer = Answer::default();
    ask_token(TokenUser, &mut answer)?;
    // SAFETY: That's what the answer starts with. Its pointer goes to the rest of `answer`, which
    // stays where it is until the end of this function.
    text(unsafe { (*answer.as_ptr().cast::<TOKEN_USER>()).User.Sid })
}

/// The letters of all drives. The first bit is `A`.
pub fn drives() -> u32 {
    // SAFETY: It has no requirements.
    unsafe { GetLogicalDrives() }
}

/// Whether this process was started as administrator, and so can do more than other programs of
/// the same user. If UAC is off, all of them can do the same, so it's false then.
pub fn is_administrator() -> io::Result<bool> {
    let mut answer = Answer::default();
    ask_token(TokenElevationType, &mut answer)?;
    // SAFETY: That's what the answer is.
    let kind = unsafe { *answer.as_ptr().cast::<i32>() };
    Ok(kind == TokenElevationTypeFull)
}

/// More than the 84 bytes of the longest answer, and aligned for the pointer in it.
type Answer = [usize; 32];

/// The answer may have a pointer to another part of itself, so it mustn't be moved.
fn ask_token(question: TOKEN_INFORMATION_CLASS, answer: &mut Answer) -> io::Result<()> {
    let mut token = null_mut();
    // SAFETY: The first handle always refers to this process. The other one is a valid place to
    // write to.
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    // SAFETY: The call succeeded, so this is a valid handle that nobody else owns.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };

    let mut size = 0;
    // SAFETY: Pointer and size describe `answer`.
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            question,
            answer.as_mut_ptr().cast(),
            size_of_val(answer) as u32,
            &mut size,
        )
    })
}

/// The ID of the user who owns this pipe. Nobody can make a pipe that belongs to someone else,
/// except an administrator.
pub fn owner(pipe: RawHandle) -> io::Result<String> {
    let (mut owner, mut descriptor) = (null_mut(), null_mut());
    // SAFETY: The handle is open while its owner is borrowed by the caller. The two places to
    // write to are valid, and the parts we don't ask for may be null.
    let result = unsafe {
        GetSecurityInfo(
            pipe,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if result != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    // `owner` points into this.
    let _descriptor = Local(descriptor);
    text(owner)
}

/// Creates an instance of a pipe that belongs to this user, and that nobody else can open.
pub fn create_pipe(
    user: &str,
    options: &ServerOptions,
    name: &OsStr,
) -> io::Result<NamedPipeServer> {
    with_rule(&format!("O:{user}D:P(A;;FA;;;{user})"), |attributes| {
        // SAFETY: Points to a complete `SECURITY_ATTRIBUTES` that's alive during the call.
        unsafe { options.create_with_security_attributes_raw(name, (&raw mut *attributes).cast()) }
    })
}

/// The process at the other end, for [`take_from`]. As long as it says something, it's really that one,
/// and not another one that has got its number.
pub fn client_of(pipe: &NamedPipeServer) -> io::Result<OwnedHandle> {
    let mut process = 0;
    // SAFETY: The handle is open, and the place to write to is valid.
    check(unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut process) })?;
    // SAFETY: It has no requirements.
    let process = unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, process) };
    own(process)
}

/// Opens something here that's open in this other process, and has this number there.
pub fn take_from(process: &OwnedHandle, number: u64) -> io::Result<OwnedHandle> {
    let mut taken = null_mut();
    // SAFETY: Both processes are open, and the place to write to is valid. Whatever the number stands for
    // is only looked up in the other process.
    check(unsafe {
        DuplicateHandle(
            process.as_raw_handle(),
            number as usize as HANDLE,
            GetCurrentProcess(),
            &mut taken,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    })?;
    own(taken)
}

fn own(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Only used on handles that Windows has just created for us.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// Creates a folder that nobody but this user can open, except the system and administrators.
/// They can open everything anyway, and backups need it.
pub fn create_folder(folder: &Path) -> io::Result<()> {
    let path = with_zero(folder)?;
    with_rule(&rule_for_folders()?, |attributes| {
        // SAFETY: The path ends in a zero, and both pointers are valid during the call.
        check(unsafe { CreateDirectoryW(path.as_ptr(), attributes) })
    })
}

/// Gives the same rule to a folder that's there already. What's in it keeps its own ones.
pub fn close_folder(folder: &Path) -> io::Result<()> {
    let path = with_zero(folder)?;
    with_rule(&rule_for_folders()?, |attributes| {
        let what = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        // SAFETY: The path ends in a zero, and the descriptor is alive during the call.
        check(unsafe { SetFileSecurityW(path.as_ptr(), what, attributes.lpSecurityDescriptor) })
    })
}

fn rule_for_folders() -> io::Result<String> {
    let user = user()?;
    Ok(format!(
        "D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
    ))
}

fn with_zero(path: &Path) -> io::Result<Vec<u16>> {
    // Without `..` and `/`, which the prefix doesn't allow. Windows wants the prefix for long
    // paths.
    let path = path::absolute(path)?.into_os_string();
    let mut whole = OsString::new();
    if !path.to_string_lossy().starts_with(r"\\") {
        whole.push(r"\\?\");
    }
    whole.push(path);
    Ok(whole.encode_wide().chain([0]).collect())
}

/// Who can read or change what's in a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Only this user. The system and administrators don't count.
    Closed,
    /// Others can, too.
    Open,
    /// Nobody can say that about a network drive, or about a disk that has no such rules, as most USB
    /// sticks.
    Unknown,
}

pub fn access(folder: &Path) -> io::Result<Access> {
    /// The system, administrators, and whoever owns something in there.
    const FINE: [&str; 4] = ["S-1-5-18", "S-1-5-32-544", "S-1-3-0", "S-1-3-4"];
    const ALLOWS: u8 = 0;
    /// Everything but looking at its name, its attributes and its rules, and going through it.
    const MATTERS: u32 = 0xF00D_0057;

    // Otherwise it would be about a link, and not about what that leads to.
    let path = with_zero(&fs::canonicalize(folder)?)?;
    if !has_rules(&path) {
        return Ok(Access::Unknown);
    }
    let (mut owner, mut rules, mut descriptor) = (null_mut(), null_mut::<ACL>(), null_mut());
    // SAFETY: The path ends in a zero. The three places to write to are valid, and the parts we don't
    // ask for may be null.
    let result = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut rules,
            null_mut(),
            &mut descriptor,
        )
    };
    if result != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    // `owner` and `rules` point into this.
    let _descriptor = Local(descriptor);
    let user = user()?;
    let is_other = |id: &str| id != user && !FINE.contains(&id);
    // Whoever owns it can change the rules. Without any, everybody can do everything.
    if is_other(&text(owner)?) || rules.is_null() {
        return Ok(Access::Open);
    }
    // SAFETY: The call succeeded, so it points to a complete list.
    let count = unsafe { (*rules).AceCount };
    for at in 0..u32::from(count) {
        let mut rule = null_mut();
        // SAFETY: The list has that many entries, and the place to write to is valid.
        check(unsafe { GetAce(rules, at, &mut rule) })?;
        // SAFETY: Every entry starts with this.
        let header = unsafe { *rule.cast::<ACE_HEADER>() };
        if header.AceType != ALLOWS {
            continue;
        }
        let rule = rule.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: That's what an entry of this type is. The ID of the user starts at its last field
        // and ends with the entry.
        let (mask, id) = unsafe { ((*rule).Mask, text((&raw mut (*rule).SidStart).cast())?) };
        if mask & MATTERS != 0 && is_other(&id) {
            return Ok(Access::Open);
        }
    }
    Ok(Access::Closed)
}

/// Whether the disk of this path has rules about who may do what, and this computer knows everybody in
/// them.
fn has_rules(path: &[u16]) -> bool {
    const REMOTE: u32 = 4;
    const PERSISTENT_ACLS: u32 = 8;
    let mut root = vec![0; path.len().max(261)];
    // SAFETY: The path ends in a zero, and the size is that of `root`.
    let has_root =
        unsafe { GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
    if has_root == 0 {
        return true;
    }
    // SAFETY: Windows has written a text there that ends in a zero.
    if unsafe { GetDriveTypeW(root.as_ptr()) } == REMOTE {
        return false;
    }
    let mut flags = 0;
    // SAFETY: The same text. The place to write to is valid, and what we don't ask for may be null.
    let has_flags = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    has_flags == 0 || flags & PERSISTENT_ACLS != 0
}

/// For creating something with this access rule, which is written in Microsoft's SDDL.
fn with_rule<R>(
    rule: &str,
    create: impl FnOnce(&mut SECURITY_ATTRIBUTES) -> io::Result<R>,
) -> io::Result<R> {
    let rule: Vec<u16> = rule.encode_utf16().chain([0]).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: The text ends in a zero, and the place to write to is valid. The size isn't needed,
    // so it may be null.
    check(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rule.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    })?;
    let descriptor = Local(descriptor);
    create(&mut SECURITY_ATTRIBUTES {
        nLength: mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    })
}

fn text(id: PSID) -> io::Result<String> {
    let mut text = null_mut();
    // SAFETY: Callers pass the valid ID of a user. The place to write to is valid.
    check(unsafe { ConvertSidToStringSidW(id, &mut text) })?;
    let _text = Local(text.cast());
    // SAFETY: The call succeeded, so `text` points to characters that end in a zero.
    let characters = unsafe {
        let length = (0..).take_while(|at| *text.add(*at) != 0).count();
        std::slice::from_raw_parts(text, length)
    };
    String::from_utf16(characters).map_err(io::Error::other)
}

fn check(result: i32) -> io::Result<()> {
    match result {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}
