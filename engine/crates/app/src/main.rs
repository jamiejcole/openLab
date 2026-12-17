// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Starts the app: one instance, its engine, its window.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

use eframe::egui::{Context, ViewportBuilder};
use openlab_app::client::Client;
use openlab_app::instance::{self, Claim};
use openlab_app::prefs::Prefs;
use openlab_app::processes::EngineLaunch;
use openlab_app::session::{Session, Waker};
use openlab_app::ui::{self, App, Setup};
use openlab_app::{applog, strings};

fn main() -> ExitCode {
    let files = files(std::env::args_os().skip(1), std::env::current_dir().ok());
    let Some(launch) = EngineLaunch::system() else {
        return refuse(strings::NO_HOME);
    };
    applog::open(&launch.app_support);

    // Wakes the window from the threads that hear from the engine, once there is a window.
    let window: Arc<OnceLock<Context>> = Arc::default();
    let wake: Waker = {
        let window = window.clone();
        Arc::new(move || {
            if let Some(ctx) = window.get() {
                ctx.request_repaint();
            }
        })
    };
    let first = match instance::claim(&launch.app_support, &files, wake.clone()) {
        Claim::First(first) => first,
        Claim::HandedOver => return ExitCode::SUCCESS,
        Claim::NoAnswer => return refuse(strings::ALREADY_RUNNING),
    };
    let app_support = launch.app_support.clone();
    let session = match Session::start(launch, wake.clone()) {
        Ok(session) => session,
        Err(e) => return refuse(&strings::cannot_run(&e)),
    };
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title(strings::APP_NAME)
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size(ui::window::MIN_SIZE),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    let ran = eframe::run_native(
        strings::APP_NAME,
        options,
        Box::new(move |cc| {
            if !ui::theme::install(&cc.egui_ctx) {
                return Err(strings::NO_FONT.into());
            }
            let _ = window.set(cc.egui_ctx.clone());
            Ok(Box::new(App::new(Setup {
                client: Client::new(session),
                prefs: Prefs::load(&app_support),
                picker: ui::files::system(),
                wake,
                open: files,
                handed: Some(first.handed),
            })))
        }),
    );
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => refuse(&strings::cannot_run(&e)),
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

/// Says why the app cannot run, in a window: it has no console.
fn refuse(why: &str) -> ExitCode {
    applog::log(why);
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(strings::APP_NAME)
        .set_description(why)
        .show();
    ExitCode::FAILURE
}
