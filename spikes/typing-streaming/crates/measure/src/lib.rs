//! Measures when a window's frames reach the screen, from outside the measured process.
//!
//! The window paints a [`marker`] strip. [`record`] holds a key down in that window and reads the
//! strip back from the screen, and [`analyse`] turns the recording into latencies and gaps.

pub mod analysis;
pub mod clock;
pub mod keys;
pub mod marker;
pub mod process;
pub mod record;
pub mod screen;
pub mod stalls;

pub use analysis::{Analysis, Gap, Recording, ScreenFrame, Summary, analyse};
pub use record::{Plan, record};
pub use screen::ScreenReader;
