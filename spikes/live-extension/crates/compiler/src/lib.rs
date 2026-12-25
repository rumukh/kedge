//! TypeScript in, JavaScript or problems out. Nothing here touches the disk or starts a program.

pub use spike_protocol::Problem;

#[cfg(feature = "oxc")]
mod transpile;
#[cfg(feature = "tsrs")]
mod types;

#[cfg(feature = "oxc")]
pub use transpile::transpile;
#[cfg(feature = "tsrs")]
pub use types::{Checked, check};

/// What an extension can import, and the only thing its code is checked against besides the
/// ECMAScript library.
pub const API: &str = include_str!("../../../api/kedge.d.ts");

#[cfg(any(feature = "oxc", feature = "tsrs"))]
fn problem(source: &str, offset: usize, code: i32, message: String) -> Problem {
    let before = source.get(..offset).unwrap_or(source);
    let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
    Problem {
        line: before.matches('\n').count() + 1,
        column: before[line_start..].chars().count() + 1,
        code,
        message,
    }
}
