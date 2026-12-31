/// Suffix for scratch paths. A process id alone repeats across runs (Wine
/// hands out the same ids), so a folder left by a failed run would collide.
pub fn run_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{}-{nanos}", std::process::id())
}
