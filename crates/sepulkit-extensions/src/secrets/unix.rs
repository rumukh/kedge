use std::{fs::OpenOptions, io, os::unix::fs::OpenOptionsExt};

pub const ARE_PLAIN: bool = true;

pub fn only_for_the_user(options: &mut OpenOptions) {
    options.mode(0o600);
}

/// The file is only for the user, like the ones of other programs such as `git` and `gh`.
pub fn lock(value: &[u8]) -> io::Result<Vec<u8>> {
    Ok(value.to_vec())
}

pub fn unlock(locked: &[u8]) -> io::Result<Vec<u8>> {
    Ok(locked.to_vec())
}
