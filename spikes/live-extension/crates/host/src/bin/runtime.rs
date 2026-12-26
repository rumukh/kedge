//! The process an extension runs in.

use spike_contain::inside::Allocator;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn main() -> std::io::Result<()> {
    spike_runtime::run()
}
