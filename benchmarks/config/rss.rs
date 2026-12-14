// Query the benchmark process itself. A launcher's inherited high-water
// mark can exceed the memory used by this small host.
pub fn report() {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status")
        && let Some(line) = status.lines().find(|line| line.starts_with("VmHWM:"))
    {
        println!("peak native RSS {line}");
    }
}
