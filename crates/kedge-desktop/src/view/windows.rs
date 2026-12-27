//! What GPUI has no way for on Windows.

// Every call gets valid pointers to local values.
#![allow(unsafe_code)]

use std::{ffi::OsStr, iter, os::windows::ffi::OsStrExt as _, ptr};

use windows_sys::Win32::{
    Foundation::ERROR_SUCCESS,
    System::Registry::{HKEY_CLASSES_ROOT, RRF_RT_ANY, RegGetValueW},
};

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(iter::once(0)).collect()
}

/// Whether a program has registered itself for links that start with this.
pub fn is_registered(scheme: &str) -> bool {
    let (key, value) = (wide(scheme), wide("URL Protocol"));
    let found = unsafe {
        RegGetValueW(
            HKEY_CLASSES_ROOT,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_ANY,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    found == ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_knows_what_windows_can_open() {
        assert!(is_registered("https") || is_registered("http"));
        assert!(!is_registered("kedge-nobody-has-this"));
    }
}
