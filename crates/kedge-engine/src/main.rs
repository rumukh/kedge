use std::io;

use kedge_contain::inside::Allocator;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn main() -> io::Result<()> {
    kedge_engine::run()
}
