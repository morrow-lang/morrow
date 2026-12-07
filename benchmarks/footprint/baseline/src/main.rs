//! Footprint baseline: the same host shell as the Morrow probes (read a file, print a line)
//! without any script engine.
fn main() {
    let path = std::env::args().nth(1).unwrap_or_default();
    let bytes = std::fs::read(&path).unwrap_or_default();
    println!("{} bytes", bytes.len());
}
