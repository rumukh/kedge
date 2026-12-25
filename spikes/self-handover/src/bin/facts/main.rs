//! Checks what the design takes for granted about Windows. Run it before trusting the rest.

#[cfg(windows)]
mod windows;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    return windows::run();
    #[cfg(not(windows))]
    Err("there's nothing to check on this system".into())
}
