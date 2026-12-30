//! Who may use what Sepulkit creates on Windows. All unsafe code of this crate is in here.

#![allow(unsafe_code)]

use std::{
    ffi::{OsStr, OsString, c_void},
    io, mem,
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
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
        },
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_ATTRIBUTES, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER, TokenElevationType,
        TokenElevationTypeFull, TokenUser,
    },
    Storage::FileSystem::{CreateDirectoryW, GetLogicalDrives},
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
    // Without `..` and `/`, which the prefix doesn't allow. Windows wants the prefix for long
    // paths.
    let folder = path::absolute(folder)?.into_os_string();
    let mut path = OsString::new();
    if !folder.to_string_lossy().starts_with(r"\\") {
        path.push(r"\\?\");
    }
    path.push(folder);
    let path: Vec<u16> = path.encode_wide().chain([0]).collect();
    let user = user()?;
    let rule = format!("D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
    with_rule(&rule, |attributes| {
        // SAFETY: The path ends in a zero, and both pointers are valid during the call.
        check(unsafe { CreateDirectoryW(path.as_ptr(), attributes) })
    })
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
