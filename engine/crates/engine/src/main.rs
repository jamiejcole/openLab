// SPDX-License-Identifier: GPL-3.0-or-later

//! openlab-engine: the headless openLab show-playback engine.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use openlab_engine::host::Options;
use openlab_engine::platform::relaunch;

/// Debug builds forbid allocation where `assert_no_alloc` guards (the device callback):
/// without this global allocator the guard sees nothing. Violations are counted, not
/// fatal (`warn_debug`), and the control loop reports them as errors.
#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(not(feature = "test-support"))]
const USAGE: &str = "usage: openlab-engine [--version] [--open SHOW_FILE]... \
[--app-support DIR] [--watch-stdin] [--relaunch-app APP] [--collaboration NAME]";
/// A test-support build also takes `--virtual-device`.
#[cfg(feature = "test-support")]
const USAGE: &str = "usage: openlab-engine [--version] [--open SHOW_FILE]... \
[--app-support DIR] [--watch-stdin] [--relaunch-app APP] [--collaboration NAME] \
[--collaboration-port PORT] [--collaboration-finder PORT] [--collaboration-finder-peer PORT] [--virtual-device stepped|realtime] [--virtual-unplugged] [--virtual-displays ID:WxH,...] \
[--virtual-osc] [--virtual-news FILE]";

/// The exit status of a usage error (the convention of `getopt` tools: 2, not 1, which is a
/// failed run).
const USAGE_EXIT: u8 = 2;

enum Mode {
    /// `--version`: printed on stdout, exit 0.
    Print(String),
    /// A bad command line: the usage on stderr, exit 2, so whoever spawned the engine (the
    /// app) sees a failure, not a clean exit with no `engine.json`.
    Usage,
    /// Run the engine (starts with no workspace open; `--open` opens shows through `open`).
    Run(Options),
}

fn mode(args: &[String]) -> Mode {
    if args.iter().any(|a| a == "--version") {
        return Mode::Print(format!("openlab-engine {VERSION}"));
    }
    let mut options = Options::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--open" => match rest.next() {
                Some(path) => options.open.push(PathBuf::from(path)),
                None => return Mode::Usage,
            },
            "--app-support" => match rest.next() {
                Some(dir) => options.app_support = Some(PathBuf::from(dir)),
                None => return Mode::Usage,
            },
            "--watch-stdin" => options.watch_stdin = true,
            "--relaunch-app" => match rest.next() {
                Some(id) if relaunch::valid_app(id) => options.relaunch_app = Some(id.clone()),
                _ => return Mode::Usage,
            },
            // Any name will do: one others could not be shown is put right, as a show must open
            // whatever this computer is called.
            "--collaboration" => match rest.next() {
                Some(name) => options.collaboration = Some(name.clone()),
                None => return Mode::Usage,
            },
            #[cfg(feature = "test-support")]
            "--collaboration-port" => match rest.next().and_then(|port| port.parse().ok()) {
                Some(port) => options.collaboration_port = Some(port),
                None => return Mode::Usage,
            },
            #[cfg(feature = "test-support")]
            "--collaboration-finder" => match rest.next().and_then(|port| port.parse().ok()) {
                Some(port) => options.collaboration_finder = Some(port),
                None => return Mode::Usage,
            },
            // Test-support builds only: a release engine has no such option and refuses it as
            // any unknown one (mac/scripts/verify-bundle.sh checks the bundled engine does).
            #[cfg(feature = "test-support")]
            "--collaboration-finder-peer" => match rest.next().and_then(|port| port.parse().ok()) {
                Some(port) => options.collaboration_finder_peer = Some(port),
                None => return Mode::Usage,
            },
            // Test-support builds only: a release engine has no such option and refuses it as
            // any unknown one (mac/scripts/verify-bundle.sh checks the bundled engine does).
            #[cfg(feature = "test-support")]
            "--virtual-device" => {
                match rest
                    .next()
                    .and_then(|m| openlab_engine::control::virtual_device::VirtualMode::parse(m))
                {
                    Some(mode) => options.virtual_device = Some(mode),
                    None => return Mode::Usage,
                }
            }
            #[cfg(feature = "test-support")]
            "--virtual-osc" => options.virtual_osc = true,
            #[cfg(feature = "test-support")]
            "--virtual-unplugged" => options.virtual_unplugged = true,
            #[cfg(feature = "test-support")]
            "--virtual-news" => match rest.next() {
                Some(file) if !file.is_empty() && !file.starts_with('-') => {
                    options.virtual_news = Some(file.into())
                }
                _ => return Mode::Usage,
            },
            #[cfg(feature = "test-support")]
            "--virtual-displays" => match rest.next() {
                Some(list) if !list.is_empty() && !list.starts_with('-') => {
                    options.virtual_displays = Some(list.clone())
                }
                _ => return Mode::Usage,
            },
            _ => return Mode::Usage,
        }
    }
    Mode::Run(options)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match mode(&args) {
        // `println!` panics if stdout is closed (e.g. a broken pipe); a failed write is just a
        // failed run.
        Mode::Print(text) => match writeln!(std::io::stdout().lock(), "{text}") {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        Mode::Usage => {
            let _ = writeln!(std::io::stderr().lock(), "{USAGE}");
            ExitCode::from(USAGE_EXIT)
        }
        Mode::Run(options) => match openlab_engine::host::run(options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                let _ = writeln!(std::io::stderr().lock(), "openlab-engine: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_flag_prints_version() {
        assert!(
            matches!(mode(&["--version".to_owned()]), Mode::Print(t) if t == format!("openlab-engine {VERSION}"))
        );
        assert!(matches!(mode(&[]), Mode::Run(o) if o.open.is_empty() && !o.watch_stdin));
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The app as `--relaunch-app` names it here: its bundle id on macOS, its program elsewhere.
    const APP: &str = if cfg!(target_os = "macos") {
        "dev.openlab.openLab"
    } else if cfg!(windows) {
        r"C:\Program Files\openLab\openLab.exe"
    } else {
        "/opt/openLab/openLab"
    };

    /// No positional show file any more; `--open` (repeatable) is the dev/test path.
    #[test]
    fn options_parse_and_anything_else_is_a_usage_error() {
        let Mode::Run(o) = mode(&args(&[
            "--open",
            "a.openlab",
            "--open",
            "b.openlab",
            "--app-support",
            "/tmp/x",
            "--watch-stdin",
            "--relaunch-app",
            APP,
            "--collaboration",
            "Front of house",
        ])) else {
            panic!("not run")
        };
        assert_eq!(
            o.open,
            [PathBuf::from("a.openlab"), PathBuf::from("b.openlab")]
        );
        assert_eq!(o.app_support, Some(PathBuf::from("/tmp/x")));
        assert!(o.watch_stdin);
        assert_eq!(o.relaunch_app.as_deref(), Some(APP));
        assert_eq!(o.collaboration.as_deref(), Some("Front of house"));
        for bad in [
            &["show.openlab"][..],
            &["--open"],
            &["--app-support"],
            &["--nope"],
            &["--relaunch-app"],
            &["--collaboration"],
            &["--relaunch-app", "not a bundle id"],
        ] {
            assert!(matches!(mode(&args(bad)), Mode::Usage), "{bad:?}");
        }
    }

    /// QA-01: a test-support build takes `--virtual-device stepped|realtime` and nothing else
    /// after it.
    #[cfg(feature = "test-support")]
    #[test]
    fn the_virtual_device_option_names_its_mode() {
        use openlab_engine::control::virtual_device::VirtualMode;
        for (arg, mode) in [
            ("stepped", VirtualMode::Stepped),
            ("realtime", VirtualMode::Realtime),
        ] {
            let Mode::Run(o) = mode_of(&["--virtual-device", arg]) else {
                panic!("{arg}: not run")
            };
            assert_eq!(o.virtual_device, Some(mode));
        }
        let Mode::Run(o) = mode_of(&["--virtual-displays", "V1:1920x1080"]) else {
            panic!("--virtual-displays: not run")
        };
        assert_eq!(o.virtual_displays.as_deref(), Some("V1:1920x1080"));
        let Mode::Run(o) = mode_of(&["--virtual-device", "stepped", "--virtual-unplugged"]) else {
            panic!("--virtual-unplugged: not run")
        };
        assert!(o.virtual_unplugged);
        let Mode::Run(o) = mode_of(&["--virtual-news", "/tmp/news"]) else {
            panic!("--virtual-news: not run")
        };
        assert_eq!(o.virtual_news, Some("/tmp/news".into()));
        for bad in [
            &["--virtual-device"][..],
            &["--virtual-device", "fast"],
            &["--virtual-displays"],
            &["--virtual-displays", ""],
            &["--virtual-news"],
        ] {
            assert!(matches!(mode_of(bad), Mode::Usage), "{bad:?}");
        }
        assert!(
            matches!(mode_of(&[]), Mode::Run(o) if o.virtual_device.is_none() && !o.virtual_unplugged)
        );
    }

    #[cfg(feature = "test-support")]
    fn mode_of(list: &[&str]) -> Mode {
        mode(&args(list))
    }

    /// The debug binary's global allocator is `assert_no_alloc`'s, so an allocation
    /// inside a guarded section is detected (counted: `warn_debug`).
    #[cfg(debug_assertions)]
    #[test]
    fn allocations_in_a_guarded_section_are_detected() {
        let before = assert_no_alloc::violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            let v = vec![1u8; 16];
            std::hint::black_box(&v);
        });
        assert!(assert_no_alloc::violation_count() > before);
    }
}
