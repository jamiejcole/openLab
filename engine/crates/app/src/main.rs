// SPDX-License-Identifier: GPL-3.0-or-later
#![windows_subsystem = "windows"]

//! Starts the app: one instance, its engine, its window.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

use eframe::egui::Context;
use openlab_app::client::Client;
use openlab_app::instance::{self, Claim};
use openlab_app::prefs::Prefs;
use openlab_app::processes::EngineLaunch;
use openlab_app::session::{Session, Waker};
use openlab_app::ui::desktop::Blackout;
use openlab_app::ui::self_check::{self, Checked, Outcome, SelfCheck};
use openlab_app::ui::{self, App, Setup};
use openlab_app::{applog, strings};

fn main() -> ExitCode {
    let (check, arguments) = self_check_folder(std::env::args_os().skip(1).collect());
    let files = files(arguments.into_iter(), std::env::current_dir().ok());
    let Some(launch) = EngineLaunch::system() else {
        return refuse(check.as_deref(), strings::NO_HOME);
    };
    applog::open(&launch.app_support);
    let outcome: Outcome = Arc::default();
    if let Some(folder) = &check {
        if let Err(e) = std::fs::create_dir_all(folder) {
            applog::log(&format!(
                "self-check: cannot make {}: {e}",
                folder.display()
            ));
            return ExitCode::FAILURE;
        }
        self_check::watch(folder.clone(), outcome.clone());
    }

    // Wakes the window from the threads that hear from the engine, once there is a window.
    let window: Arc<OnceLock<Context>> = Arc::default();
    let wake: Waker = {
        let window = window.clone();
        Arc::new(move || {
            if let Some(ctx) = window.get() {
                ui::wake(ctx);
            }
        })
    };
    let first = match instance::claim(&launch.app_support, &files, wake.clone()) {
        Claim::First(first) => first,
        // A self-check handed to an app already running checked nothing.
        Claim::HandedOver if check.is_some() => return checked(check.as_deref(), &outcome),
        Claim::HandedOver => return ExitCode::SUCCESS,
        Claim::NoAnswer => return refuse(check.as_deref(), strings::ALREADY_RUNNING),
    };
    let app_support = launch.app_support.clone();
    let engine = launch.program.clone();
    let session = match Session::start(launch, wake.clone()) {
        Ok(session) => session,
        Err(e) => return refuse(check.as_deref(), &strings::cannot_run(&e)),
    };
    // The launcher is a window of its own size; a workspace asked for on the command line opens
    // at a workspace's.
    let (size, least) = if files.is_empty() {
        (ui::window::LAUNCHER_SIZE, ui::window::LAUNCHER_LEAST)
    } else {
        (ui::window::DEFAULT_SIZE, ui::window::MIN_SIZE)
    };
    let options = eframe::NativeOptions {
        viewport: ui::window_icon::builder()
            .with_title(strings::APP_NAME)
            .with_inner_size(size)
            .with_min_inner_size(least),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    let shared = outcome.clone();
    let folder = check.clone();
    let ran = eframe::run_native(
        strings::APP_NAME,
        options,
        Box::new(move |cc| {
            if !ui::theme::install(&cc.egui_ctx) {
                return Err(strings::NO_FONT.into());
            }
            let _ = window.set(cc.egui_ctx.clone());
            ui::first_frames::set_host(&cc.egui_ctx, &engine);
            let picker = match &folder {
                Some(folder) => self_check::picker(folder.clone()),
                None => ui::files::system(),
            };
            let mut app = App::new(Setup {
                clock: Box::new(openlab_adapters::steady_ms),
                client: Client::new(session),
                prefs: Prefs::load(&app_support),
                picker,
                wake,
                open: files,
                updates: openlab_app::updates::World::real(),
                handed: Some(first.handed),
            });
            if folder.is_none() {
                app.desktop = Blackout::new(
                    openlab_adapters::desktop::system(),
                    &app_support.join("openLab"),
                );
            }
            Ok(match folder {
                Some(folder) => Box::new(Checked {
                    app,
                    check: SelfCheck::new(folder, shared, ui::window_icon::fault),
                }),
                None => Box::new(app),
            })
        }),
    );
    match ran {
        Ok(()) if check.is_some() => checked(check.as_deref(), &outcome),
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => refuse(check.as_deref(), &strings::cannot_run(&e)),
    }
}

/// `--self-check <folder>` taken out of the arguments: the folder, and the rest.
fn self_check_folder(
    arguments: Vec<std::ffi::OsString>,
) -> (Option<PathBuf>, Vec<std::ffi::OsString>) {
    let mut folder = None;
    let mut rest = Vec::new();
    let mut all = arguments.into_iter();
    while let Some(a) = all.next() {
        if a == self_check::ARGUMENT {
            folder = all.next().map(PathBuf::from);
        } else {
            rest.push(a);
        }
    }
    (folder, rest)
}

/// The exit status of a self-check that ran: success only if it passed.
fn checked(folder: Option<&std::path::Path>, outcome: &Outcome) -> ExitCode {
    let ended = outcome.lock().ok().and_then(|o| o.clone());
    match ended {
        Some(Ok(_)) => ExitCode::SUCCESS,
        Some(Err(_)) => ExitCode::FAILURE,
        None => {
            if let Some(folder) = folder {
                self_check::report(folder, &Err("the app ended before the check did".into()));
            }
            ExitCode::FAILURE
        }
    }
}

/// The files named on the command line, as whole paths: an instance already running has another
/// working folder.
fn files(
    arguments: impl Iterator<Item = std::ffi::OsString>,
    here: Option<PathBuf>,
) -> Vec<PathBuf> {
    arguments
        .filter(|a| !a.is_empty() && !a.to_string_lossy().starts_with("--"))
        .map(|a| match &here {
            Some(here) => here.join(a),
            None => a.into(),
        })
        .collect()
}

/// Says why the app cannot run, in a window: it has no console. A self-check says it in its
/// report instead: no one is there to close the window.
fn refuse(check: Option<&std::path::Path>, why: &str) -> ExitCode {
    applog::log(why);
    if let Some(folder) = check {
        self_check::report(folder, &Err(why.to_owned()));
        return ExitCode::FAILURE;
    }
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(strings::APP_NAME)
        .set_description(why)
        .show();
    ExitCode::FAILURE
}
