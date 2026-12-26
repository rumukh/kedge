//! Runs a script in the engine as an extension would get it, with a `print` function added.
//!   cargo run --release -p spike-runtime --example script -- crates/runtime/examples/features.js

use rquickjs::{CatchResultExt as _, Context, Function, Module, Runtime};

fn main() {
    let path = std::env::args().nth(1).expect("a script");
    let source = std::fs::read_to_string(path).expect("read the script");
    let runtime = Runtime::new().expect("start the engine");
    let context = Context::full(&runtime).expect("start the engine");
    context.with(|ctx| {
        let print = Function::new(ctx.clone(), |line: String| println!("{line}"));
        ctx.globals().set("print", print).expect("add print");
        Module::evaluate(ctx.clone(), "script", source)
            .and_then(|done| done.finish::<()>())
            .catch(&ctx)
            .unwrap_or_else(|error| panic!("{error}"));
    });
}
