use std::io;

use sepulkit_contain::inside::Allocator;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn main() -> io::Result<()> {
    sepulkit_engine::run()
}
