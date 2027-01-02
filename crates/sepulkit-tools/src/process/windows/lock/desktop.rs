//! Programs in a lock get a desktop of their own, which Windows never shows. Nobody was asked about them, so they
//! mustn't open a window in front of the user, such as one that looks like Sepulkit and wants a password.

use std::{
    ffi::OsStr,
    io,
    mem::size_of,
    ptr::{null, null_mut},
    sync::{Mutex, OnceLock, PoisonError},
};

use windows_sys::Win32::{
    Foundation::{GENERIC_ALL, LocalFree},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    System::StationsAndDesktops::CreateDesktopW,
};

use super::super::{check, wide};

/// Its name, for a new process. All locks of this process share it. It's there as long as this process or one that's
/// on it.
pub fn name() -> io::Result<&'static [u16]> {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    static IS_THERE: Mutex<bool> = Mutex::new(false);
    let name = || wide(OsStr::new(&format!("sepulkit-{}", std::process::id())));
    let name = NAME.get_or_init(name);
    let mut is_there = IS_THERE.lock().unwrap_or_else(PoisonError::into_inner);
    if !*is_there {
        create(name)?;
        *is_there = true;
    }
    Ok(name)
}

fn create(name: &[u16]) -> io::Result<()> {
    // For its owner and for every container. They have less integrity than others, so that has to be enough.
    let rule = wide(OsStr::new("D:(A;;GA;;;OW)(A;;GA;;;AC)S:(ML;;NW;;;LW)"));
    let mut descriptor = null_mut();
    // SAFETY: The text ends in a zero, and there's room for the result. The size may be null.
    check(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rule.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    })?;
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: The name ends in a zero, `security` outlives the call, and the others have to be null. Nobody closes the
    // handle, because it's needed until the end of this process.
    let desktop =
        unsafe { CreateDesktopW(name.as_ptr(), null(), null(), 0, GENERIC_ALL, &security) };
    let result = match desktop.is_null() {
        true => Err(io::Error::last_os_error()),
        false => Ok(()),
    };
    // SAFETY: It came from the call above, and nobody uses it any more.
    unsafe { LocalFree(descriptor) };
    result
}
