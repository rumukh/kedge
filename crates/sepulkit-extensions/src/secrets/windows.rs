#![allow(unsafe_code)]

use std::{
    fs::OpenOptions,
    io,
    ptr::{null, null_mut},
};

use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

pub const ARE_PLAIN: bool = false;

/// The folder of Sepulkit already belongs to the user, and the values are encrypted.
pub fn only_for_the_user(_: &mut OpenOptions) {}

/// Encrypts something so that only this user can read it, and only on this computer.
pub fn lock(value: &[u8]) -> io::Result<Vec<u8>> {
    run(value, |input, output| {
        // SAFETY: Both structures live until the call returns, and all other pointers may be null.
        unsafe {
            CryptProtectData(
                input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        }
    })
}

pub fn unlock(locked: &[u8]) -> io::Result<Vec<u8>> {
    run(locked, |input, output| {
        // SAFETY: As in `lock`.
        unsafe {
            CryptUnprotectData(
                input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        }
    })
}

fn run(
    bytes: &[u8],
    act: impl FnOnce(*const CRYPT_INTEGER_BLOB, *mut CRYPT_INTEGER_BLOB) -> i32,
) -> io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len()).map_err(io::Error::other)?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    if act(&input, &mut output) == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Windows has allocated this many bytes for us. They're freed once, after the copy.
    unsafe {
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}
