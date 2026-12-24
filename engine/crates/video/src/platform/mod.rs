// SPDX-License-Identifier: GPL-3.0-or-later

//! The stage host's platforms: macOS draws with Metal in AppKit windows, Windows with Direct3D
//! in windows of its own; elsewhere there is no video output. What is drawn where, and how
//! pictures are decoded and paced, is the same on both (`paint`, `pictures`, `pacing`).

use std::process::ExitCode;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(all(target_os = "macos", test))]
use mac as native;
#[cfg(windows)]
mod windows;
#[cfg(all(windows, test))]
use self::windows as native;
#[cfg(any(target_os = "macos", windows))]
mod building;
#[cfg(test)]
#[cfg(all(
    any(target_os = "macos", target_os = "windows"),
    feature = "test-support"
))]
mod effect_tests;
#[cfg(any(target_os = "macos", windows))]
mod first_frame;
#[cfg(all(any(target_os = "macos", windows), feature = "test-support"))]
mod offscreen;
#[cfg(any(target_os = "macos", windows))]
mod pacing;
#[cfg(any(target_os = "macos", windows))]
mod paint;
#[cfg(any(target_os = "macos", windows))]
mod pictures;
#[cfg(any(target_os = "macos", windows))]
mod probing;
#[cfg(all(any(target_os = "macos", windows), feature = "test-support"))]
mod testspec;
#[cfg(any(target_os = "macos", windows))]
#[cfg(test)]
mod text_tests;
#[cfg(all(target_os = "macos", feature = "test-support"))]
pub use mac::{ControlsReport, MonitorReport, Presentation, WindowReport, window_report};
#[cfg(any(not(any(target_os = "macos", windows)), test))]
mod none;

/// The exit status of a bad command line.
const USAGE_EXIT: u8 = 2;

/// Prints a probe's one line and ends the probe process (`--probe <file>`).
fn print_probe(report: &openlab_core::video_probe::ProbeReport) -> ExitCode {
    use std::io::Write;
    let Ok(line) = report.to_line() else {
        return ExitCode::FAILURE;
    };
    let mut out = std::io::stdout().lock();
    match writeln!(out, "{line}").and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Runs the stage host with `args` until the engine says `quit` or its input ends; with
/// `--probe <file>`, says what the file is and exits; with `--frame still|movie <file> [<side>]`,
/// writes a small picture of it and exits (elsewhere than macOS and Windows there is none).
pub fn run(args: Vec<String>) -> ExitCode {
    #[cfg(target_os = "macos")]
    return mac::run(args);
    #[cfg(windows)]
    return windows::run(args);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        if let [flag, _] = args.as_slice()
            && flag == "--probe"
        {
            return print_probe(&openlab_core::video_probe::ProbeReport::Unsupported {
                reason: "this computer's openLab has no video".into(),
            });
        }
        if !args.is_empty() {
            return ExitCode::from(USAGE_EXIT);
        }
        let mut host = crate::host::Host::new(none::NoVideo);
        crate::host::serve(
            std::io::BufReader::new(std::io::stdin()),
            &mut std::io::stdout().lock(),
            |m, out| host.step(m, out),
        );
        ExitCode::SUCCESS
    }
}
