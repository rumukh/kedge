//! Text that Sepulkit shows, and what others have written in there.
//!
//! Models, web pages, commands and the authors of extensions can choose their words. [`safe`] shows
//! characters that nobody would see otherwise, [`sentence`] keeps the words of others apart from
//! those of Sepulkit, and [`tricks`] warns about what looks like something else. [`find`] looks for something
//! in there.

pub mod find;
pub mod safe;
pub mod sentence;
pub mod tricks;

pub fn size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} bytes"),
        1_000..1_000_000 => format!("{} KB", bytes / 1_000),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}
