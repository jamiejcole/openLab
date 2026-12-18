// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::indexing_slicing
)]

//! Pictures of the app's AppKit-like controls, each state on its own canvas, named and placed
//! as `mac/scripts/appkit-twins.swift` places AppKit's own, so the two sets can be laid side by
//! side: `cargo run -p openlab-app --example controls -- <folder>` writes
//! `<dark|light>-<1|2>x-<sample>.png`.

use std::path::PathBuf;

use eframe::egui::{
    self, Align, Event, Layout, Modifiers, PointerButton, Rect, Response, Theme, Ui, UiBuilder,
    pos2, vec2,
};
use egui_kittest::Harness;
use openlab_app::ui::controls::{
    self, Bezel, Button, Segment, Size, Tick, colour_well, disclosure, popup, radio, segments,
    separator, slider, stepper,
};
use openlab_app::ui::theme::{self, Look};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Force {
    None,
    Press,
    Focus,
}

type Draw = fn(&mut Ui, Rect) -> Response;

struct Sample {
    name: &'static str,
    canvas: [f32; 2],
    frame: Rect,
    force: Force,
    enabled: bool,
    draw: Draw,
}

fn at(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}

fn sample(name: &'static str, canvas: [f32; 2], frame: Rect, draw: Draw) -> Sample {
    Sample {
        name,
        canvas,
        frame,
        force: Force::None,
        enabled: true,
        draw,
    }
}

impl Sample {
    fn pressed(mut self) -> Self {
        self.force = Force::Press;
        self
    }
    fn focused(mut self) -> Self {
        self.force = Force::Focus;
        self
    }
    fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }
}

fn push(ui: &mut Ui, f: Rect) -> Response {
    Button::new("Choose…")
        .width(f.width())
        .height(f.height())
        .show(ui)
}
fn push_default(ui: &mut Ui, f: Rect) -> Response {
    Button::new("Choose…")
        .width(f.width())
        .height(f.height())
        .default_button(true)
        .show(ui)
}
fn push_small(ui: &mut Ui, f: Rect) -> Response {
    Button::new("New List")
        .size(Size::Small)
        .width(f.width())
        .height(f.height())
        .show(ui)
}
fn textured(ui: &mut Ui, f: Rect) -> Response {
    Button::icon("settings", "Settings")
        .bezel(Bezel::Textured)
        .width(f.width())
        .height(f.height())
        .show(ui)
}
fn borderless(ui: &mut Ui, f: Rect) -> Response {
    Button::icon("settings", "Settings")
        .bezel(Bezel::Borderless)
        .width(f.width())
        .height(f.height())
        .show(ui)
}
fn roundrect(ui: &mut Ui, f: Rect) -> Response {
    Button::new("Edit")
        .bezel(Bezel::RoundRect)
        .size(Size::Small)
        .width(f.width())
        .height(f.height())
        .show(ui)
}
fn inline(ui: &mut Ui, f: Rect) -> Response {
    Button::new("Edit")
        .bezel(Bezel::Inline)
        .size(Size::Small)
        .width(f.width())
        .height(f.height())
        .show(ui)
}
fn regular_square(ui: &mut Ui, f: Rect) -> Response {
    Button::icon("transport-play", "Play")
        .bezel(Bezel::Square)
        .width(f.width())
        .height(f.height())
        .show(ui)
}
fn disclosure_closed(ui: &mut Ui, _: Rect) -> Response {
    disclosure(ui, false, "Show")
}
fn disclosure_open(ui: &mut Ui, _: Rect) -> Response {
    disclosure(ui, true, "Hide")
}
fn toolbar_segments(ui: &mut Ui, f: Rect) -> Response {
    let parts = [
        Segment::icon("kind-group", "Group"),
        Segment::icon("kind-audio", "Audio"),
        Segment::icon("kind-video", "Video"),
    ];
    let w = (f.width() - 2.0) / 3.0;
    segments(ui, "tools", &parts, None, Size::Regular, Some(w));
    ui.response()
}
fn select_segments(ui: &mut Ui, f: Rect) -> Response {
    let parts = [Segment::text("Edit"), Segment::text("Show")];
    let w = (f.width() - 1.0) / 2.0;
    segments(ui, "mode", &parts, Some(0), Size::Regular, Some(w));
    ui.response()
}
fn popup_regular(ui: &mut Ui, f: Rect) -> Response {
    popup(
        ui,
        "Do not continue",
        Some(f.width()),
        Size::Regular,
        false,
        |_| (),
    )
    .0
}
fn pulldown(ui: &mut Ui, f: Rect) -> Response {
    popup(ui, "Add", Some(f.width()), Size::Regular, true, |_| ()).0
}
fn popup_small(ui: &mut Ui, f: Rect) -> Response {
    popup(
        ui,
        "Do not continue",
        Some(f.width()),
        Size::Small,
        false,
        |_| (),
    )
    .0
}
fn popup_mini(ui: &mut Ui, f: Rect) -> Response {
    popup(
        ui,
        "Do not continue",
        Some(f.width()),
        Size::Mini,
        false,
        |_| (),
    )
    .0
}
fn field_with(ui: &mut Ui, f: Rect, text: &str, hint: &str, size: Size) -> Response {
    let id = ui.make_persistent_id(("field", text, hint));
    let mut value = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_else(|| text.to_owned()));
    let r = controls::field(ui, &mut value, f.width(), size, "Time", hint);
    ui.data_mut(|d| d.insert_temp(id, value));
    r
}
fn field(ui: &mut Ui, f: Rect) -> Response {
    field_with(ui, f, "00:00.000", "", Size::Regular)
}
fn field_disabled(ui: &mut Ui, f: Rect) -> Response {
    field_with(ui, f, "00:30.000", "", Size::Regular)
}
fn field_placeholder(ui: &mut Ui, f: Rect) -> Response {
    field_with(ui, f, "", "Notes", Size::Regular)
}
fn field_small(ui: &mut Ui, f: Rect) -> Response {
    field_with(ui, f, "00:00.000", "", Size::Small)
}
fn check_off(ui: &mut Ui, _: Rect) -> Response {
    controls::check(ui, Tick::Off, "Armed", Size::Regular)
}
fn check_on(ui: &mut Ui, _: Rect) -> Response {
    controls::check(ui, Tick::On, "Armed", Size::Regular)
}
fn check_mixed(ui: &mut Ui, _: Rect) -> Response {
    controls::check(ui, Tick::Mixed, "Armed", Size::Regular)
}
fn check_small(ui: &mut Ui, _: Rect) -> Response {
    controls::check(ui, Tick::On, "Armed", Size::Small)
}
fn radio_off(ui: &mut Ui, _: Rect) -> Response {
    radio(ui, false, "Playlist")
}
fn radio_on(ui: &mut Ui, _: Rect) -> Response {
    radio(ui, true, "Playlist")
}
fn the_stepper(ui: &mut Ui, _: Rect) -> Response {
    stepper(ui, "stepper", "Layer");
    ui.response()
}
fn the_slider(ui: &mut Ui, f: Rect) -> Response {
    let mut v = 0.4;
    slider(ui, &mut v, f.width(), "Level")
}
fn well(ui: &mut Ui, _: Rect) -> Response {
    let look = Look::from(ui);
    colour_well(ui, look.red, "Colour")
}
fn line(ui: &mut Ui, f: Rect) -> Response {
    separator(ui, f.width())
}
fn label_at(ui: &mut Ui, size: f32, secondary: bool) -> Response {
    let look = Look::from(ui);
    ui.label(
        egui::RichText::new(if size > 20.0 {
            "1 · Intro"
        } else {
            "Pre-Wait 00:00.00"
        })
        .size(size)
        .color(if secondary { look.dim } else { look.text }),
    )
}
fn label_13(ui: &mut Ui, _: Rect) -> Response {
    label_at(ui, 13.0, false)
}
fn label_11(ui: &mut Ui, _: Rect) -> Response {
    label_at(ui, 11.0, false)
}
fn label_9(ui: &mut Ui, _: Rect) -> Response {
    label_at(ui, 9.0, false)
}
fn label_secondary(ui: &mut Ui, _: Rect) -> Response {
    label_at(ui, 13.0, true)
}
fn label_22(ui: &mut Ui, _: Rect) -> Response {
    label_at(ui, 22.0, false)
}
fn table_with(ui: &mut Ui, f: Rect, selected: Option<usize>) -> Response {
    let look = Look::from(ui);
    let painter = ui.painter().clone();
    let header = Rect::from_min_size(f.min, vec2(f.width(), controls::HEADER_HEIGHT));
    let split = header.left() + 85.0;
    controls::header_cell(
        &painter,
        Rect::from_min_max(header.min, pos2(split, header.bottom())),
        "Number",
        &look,
        false,
    );
    controls::header_cell(
        &painter,
        Rect::from_min_max(pos2(split, header.top()), header.max),
        "Name",
        &look,
        true,
    );
    painter.line_segment(
        [
            pos2(header.left(), header.bottom() - 0.5),
            pos2(header.right(), header.bottom() - 0.5),
        ],
        egui::Stroke::new(1.0, look.line),
    );
    for i in 0..4 {
        let row = Rect::from_min_size(
            pos2(f.left(), header.bottom() + 20.0 * i as f32),
            vec2(f.width(), 20.0),
        );
        let chosen = selected == Some(i);
        painter.rect_filled(row, 0, controls::row_fill(&look, i, chosen, true));
        let ink = if chosen { look.on_selection } else { look.text };
        let font = controls::font(Size::Regular);
        painter.text(
            pos2(row.left() + 10.0, row.center().y),
            egui::Align2::LEFT_CENTER,
            format!("{}", i + 1),
            font.clone(),
            ink,
        );
        painter.text(
            pos2(split + 2.0, row.center().y),
            egui::Align2::LEFT_CENTER,
            format!("Row {}", i + 1),
            font,
            ink,
        );
    }
    ui.allocate_rect(f, egui::Sense::hover())
}
fn table(ui: &mut Ui, f: Rect) -> Response {
    table_with(ui, f, None)
}
fn table_selected(ui: &mut Ui, f: Rect) -> Response {
    table_with(ui, f, Some(1))
}

fn tabs(ui: &mut Ui, _: Rect) -> Response {
    let tabs = [
        controls::Tab {
            title: "Basics",
            marked: false,
        },
        controls::Tab {
            title: "Triggers",
            marked: false,
        },
        controls::Tab {
            title: "Levels",
            marked: true,
        },
    ];
    controls::tab_strip(ui, "tabs", &tabs, Some(0));
    ui.response()
}

fn samples() -> Vec<Sample> {
    let wide = at(10.0, 8.0, 120.0, 24.0);
    let small = at(10.0, 10.0, 100.0, 20.0);
    let icon = at(10.0, 8.0, 36.0, 24.0);
    let toolbar = at(10.0, 6.0, 110.0, 24.0);
    let pair = at(10.0, 8.0, 110.0, 24.0);
    let pop = at(10.0, 8.0, 160.0, 24.0);
    let text = at(10.0, 8.0, 160.0, 24.0);
    let tick = at(10.0, 10.0, 140.0, 18.0);
    vec![
        sample("push", [140.0, 40.0], wide, push),
        sample("push-pressed", [140.0, 40.0], wide, push).pressed(),
        sample("push-disabled", [140.0, 40.0], wide, push).disabled(),
        sample("push-default", [140.0, 40.0], wide, push_default),
        sample("push-focused", [140.0, 40.0], wide, push).focused(),
        sample("push-small", [140.0, 40.0], small, push_small),
        sample("push-small-pressed", [140.0, 40.0], small, push_small).pressed(),
        sample("push-small-disabled", [140.0, 40.0], small, push_small).disabled(),
        sample("textured", [60.0, 40.0], icon, textured),
        sample("textured-pressed", [60.0, 40.0], icon, textured).pressed(),
        sample("textured-disabled", [60.0, 40.0], icon, textured).disabled(),
        sample("borderless", [60.0, 40.0], icon, borderless),
        sample("borderless-pressed", [60.0, 40.0], icon, borderless).pressed(),
        sample(
            "roundrect",
            [140.0, 40.0],
            at(10.0, 10.0, 100.0, 20.0),
            roundrect,
        ),
        sample("inline", [140.0, 40.0], at(10.0, 11.0, 60.0, 18.0), inline),
        sample(
            "regularsquare",
            [80.0, 70.0],
            at(10.0, 10.0, 44.0, 44.0),
            regular_square,
        ),
        sample(
            "disclosure-closed",
            [40.0, 30.0],
            at(10.0, 11.0, 13.0, 13.0),
            disclosure_closed,
        ),
        sample(
            "disclosure-open",
            [40.0, 30.0],
            at(10.0, 11.0, 13.0, 13.0),
            disclosure_open,
        ),
        sample("segments-toolbar", [140.0, 36.0], toolbar, toolbar_segments),
        sample(
            "segments-toolbar-disabled",
            [140.0, 36.0],
            toolbar,
            toolbar_segments,
        )
        .disabled(),
        sample("segments-select", [140.0, 40.0], pair, select_segments),
        sample(
            "segments-select-disabled",
            [140.0, 40.0],
            pair,
            select_segments,
        )
        .disabled(),
        sample("popup", [180.0, 40.0], pop, popup_regular),
        sample("popup-pressed", [180.0, 40.0], pop, popup_regular).pressed(),
        sample("popup-disabled", [180.0, 40.0], pop, popup_regular).disabled(),
        sample("popup-focused", [180.0, 40.0], pop, popup_regular).focused(),
        sample("pulldown", [180.0, 40.0], pop, pulldown),
        sample(
            "popup-small",
            [180.0, 40.0],
            at(10.0, 10.0, 140.0, 20.0),
            popup_small,
        ),
        sample(
            "popup-mini",
            [180.0, 40.0],
            at(10.0, 12.0, 120.0, 16.0),
            popup_mini,
        ),
        sample("field", [180.0, 40.0], text, field),
        sample("field-placeholder", [180.0, 40.0], text, field_placeholder),
        sample("field-focused", [180.0, 40.0], text, field).focused(),
        sample("field-disabled", [180.0, 40.0], text, field_disabled).disabled(),
        sample(
            "field-small",
            [180.0, 40.0],
            at(10.0, 9.0, 160.0, 21.0),
            field_small,
        ),
        sample("check-off", [160.0, 38.0], tick, check_off),
        sample("check-on", [160.0, 38.0], tick, check_on),
        sample("check-mixed", [160.0, 38.0], tick, check_mixed),
        sample("check-pressed", [160.0, 38.0], tick, check_off).pressed(),
        sample("check-disabled-on", [160.0, 38.0], tick, check_on).disabled(),
        sample("check-disabled-off", [160.0, 38.0], tick, check_off).disabled(),
        sample("check-focused", [160.0, 38.0], tick, check_on).focused(),
        sample(
            "check-small",
            [160.0, 38.0],
            at(10.0, 11.0, 140.0, 16.0),
            check_small,
        ),
        sample("radio-off", [160.0, 38.0], tick, radio_off),
        sample("radio-on", [160.0, 38.0], tick, radio_on),
        sample("radio-disabled-on", [160.0, 38.0], tick, radio_on).disabled(),
        sample(
            "stepper",
            [40.0, 40.0],
            at(9.5, 7.0, 20.0, 26.0),
            the_stepper,
        ),
        sample(
            "slider",
            [180.0, 40.0],
            at(10.0, 9.0, 160.0, 21.0),
            the_slider,
        ),
        sample(
            "slider-disabled",
            [180.0, 40.0],
            at(10.0, 9.0, 160.0, 21.0),
            the_slider,
        )
        .disabled(),
        sample("colourwell", [80.0, 40.0], at(10.0, 8.0, 44.0, 24.0), well),
        sample("separator", [180.0, 20.0], at(10.0, 10.0, 160.0, 1.0), line),
        sample(
            "label-13",
            [200.0, 30.0],
            at(10.0, 7.0, 180.0, 17.0),
            label_13,
        ),
        sample(
            "label-11",
            [200.0, 30.0],
            at(10.0, 8.0, 180.0, 14.0),
            label_11,
        ),
        sample(
            "label-9",
            [200.0, 30.0],
            at(10.0, 8.0, 180.0, 12.0),
            label_9,
        ),
        sample(
            "label-secondary",
            [200.0, 30.0],
            at(10.0, 7.0, 180.0, 17.0),
            label_secondary,
        ),
        sample(
            "label-bold-22",
            [260.0, 40.0],
            at(10.0, 6.0, 240.0, 28.0),
            label_22,
        ),
        sample("tabstrip", [240.0, 40.0], at(10.0, 8.0, 220.0, 24.0), tabs),
        sample("table", [260.0, 110.0], at(0.0, 0.0, 260.0, 110.0), table),
        sample(
            "table-selected",
            [260.0, 110.0],
            at(0.0, 0.0, 260.0, 110.0),
            table_selected,
        ),
    ]
}

fn draw(s: &Sample, ui: &mut Ui) -> Response {
    let look = Look::from(ui);
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(0.0, 0.0), vec2(4000.0, 4000.0)),
        0,
        look.window,
    );
    let builder = UiBuilder::new()
        .max_rect(s.frame)
        .layout(Layout::left_to_right(Align::Center));
    let draw = s.draw;
    let frame = s.frame;
    let enabled = s.enabled;
    ui.scope_builder(builder, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.add_enabled_ui(enabled, |ui| draw(ui, frame)).inner
    })
    .inner
}

fn main() {
    let folder = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("the folder for the pictures"),
    );
    std::fs::create_dir_all(&folder).unwrap();
    let mut written = 0;
    for (theme, dark) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        for scale in [1.0_f32, 2.0] {
            for s in samples() {
                let target = std::rc::Rc::new(std::cell::Cell::new(None::<Rect>));
                let seen = target.clone();
                let fonts = std::cell::Cell::new(false);
                let mut h = Harness::builder()
                    .with_size(vec2(s.canvas[0], s.canvas[1]))
                    .with_pixels_per_point(scale)
                    .with_theme(theme)
                    .wgpu()
                    .with_render_cursor(false)
                    .build_ui(|ui| {
                        // The fonts are the system's, installed on the first frame and used
                        // from the next.
                        if !fonts.replace(true) {
                            assert!(theme::install(ui.ctx()), "no font on this machine");
                            ui.ctx().set_theme(theme);
                            return;
                        }
                        let r = draw(&s, ui);
                        if s.force == Force::Focus && seen.get().is_none() {
                            r.request_focus();
                        }
                        seen.set(Some(r.rect));
                    });
                h.run();
                if s.force == Force::Press
                    && let Some(r) = target.get()
                {
                    let pos = r.center();
                    h.input_mut().events.push(Event::PointerMoved(pos));
                    h.input_mut().events.push(Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    });
                    h.step();
                    h.step();
                }
                let picture = h.render().expect("a picture");
                let name = format!("{dark}-{}x-{}.png", scale as u32, s.name);
                picture.save(folder.join(name)).unwrap();
                written += 1;
            }
        }
    }
    println!("wrote {written} pictures to {}", folder.display());
}
