//! The smallest program with the parts the features select, to see what each adds. See `sizes.ps1`.

fn main() {
    let source = std::io::read_to_string(std::io::stdin()).expect("read the source");
    #[cfg(feature = "oxc")]
    println!("{:?}", spike_builder::transpile(&source));
    #[cfg(feature = "tsrs")]
    println!("{:?}", spike_builder::check(&source, false));
    println!("{} bytes", source.len());
}
