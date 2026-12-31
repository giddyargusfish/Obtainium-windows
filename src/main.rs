#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;
#[cfg(all(windows, test, feature = "qa-fixtures"))]
mod material_slice;
#[cfg(windows)]
mod platform;

/// Suffix for test scratch paths. A process id alone repeats across runs.
#[cfg(all(windows, test))]
fn run_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{}-{nanos}", std::process::id())
}

fn main() {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        let mut args = std::env::args_os().skip(1);
        let flag = args.next();
        if flag.as_deref() == Some(OsStr::new("--background-check")) {
            std::process::exit(platform::run_background());
        }
        if flag.as_deref() == Some(OsStr::new(obtainium_windows::periodic::task::ARGUMENT)) {
            std::process::exit(platform::run_scheduled());
        }
        let review = if flag.as_deref() == Some(OsStr::new("--review-source")) {
            let link = args.next();
            let value = link
                .as_deref()
                .and_then(OsStr::to_str)
                .filter(|_| args.next().is_none());
            Some(obtainium_windows::source_link::startup(value))
        } else {
            None
        };
        desktop::run(review);
    }
    #[cfg(not(windows))]
    eprintln!(
        "The desktop application runs on Windows. Run cargo test to test the portable release logic."
    );
}
