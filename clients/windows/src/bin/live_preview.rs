//! Explicit synthetic Live protocol diagnostic, no actual audio devices.

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-live-preview runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [flag, python] = args.as_slice() else {
        eprintln!("usage: freefall-live-preview --fixture ABSOLUTE_PYTHON");
        std::process::exit(2);
    };
    if flag != "--fixture" {
        eprintln!("only the synthetic Live fixture is enabled");
        std::process::exit(2);
    }
    match freefall_windows::live_preview::run_fixture(std::path::Path::new(python), || false) {
        Ok(p) => println!(
            "Synthetic Live completed: {} replies, {} voice frames, {} interruptions; no devices used.",
            p.final_replies, p.voice_frames, p.interruptions
        ),
        Err(error) => {
            eprintln!("Live fixture: {error}");
            std::process::exit(1);
        }
    }
}
