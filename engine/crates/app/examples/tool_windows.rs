// SPDX-License-Identifier: GPL-3.0-or-later
//! Opens a real window and a tool window beside it through `ui::tool_window`, with the system's
//! own windows (not the test harness, which draws tool windows inside): the tool window's
//! place and size as the system reports them, after it is closed and opened again, are
//! printed, then the program ends. `cargo run -p openlab-app --example tool_windows`.
#![allow(clippy::print_stdout)]

use eframe::egui::{self, Rect, ViewportCommand};
use openlab_app::ui::tool_window::{self, Frames, Tool, Which};

struct Probe {
    frames: Frames,
    open: bool,
    pass: u32,
}

impl eframe::App for Probe {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.pass += 1;
        let ctx = ui.ctx().clone();
        ui.label("workspace window");
        let which = Which::of(Tool::Status);
        let pass = self.pass;
        let shown = tool_window::show_in(
            &ctx,
            &mut self.frames,
            1,
            which,
            Tool::Status.spec(),
            "Status",
            Rect::NOTHING,
            &mut self.open,
            |ui| {
                ui.label(format!("tool window, pass {pass}"));
                ui.ctx().input(|i| i.viewport().inner_rect)
            },
        );
        let owner = ctx.input(|i| i.viewport().outer_rect);
        match self.pass {
            40 => {
                println!("owner outer {owner:?}");
                println!("open: inner as drawn {:?}", shown.inner.flatten());
                println!("open: seen {:?}", self.frames.seen(which));
                self.open = false;
            }
            50 => {
                println!("closed: drawn {:?}", shown.inner.is_some());
                self.open = true;
            }
            90 => {
                println!("reopened: inner as drawn {:?}", shown.inner.flatten());
                println!("reopened: seen {:?}", self.frames.seen(which));
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            _ => {}
        }
        ctx.request_repaint();
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1200.0, 828.0]),
        ..Default::default()
    };
    eframe::run_native(
        "tool windows",
        options,
        Box::new(|cc| {
            openlab_app::ui::theme::install(&cc.egui_ctx);
            Ok(Box::new(Probe {
                frames: Frames::default(),
                open: true,
                pass: 0,
            }))
        }),
    )
}
