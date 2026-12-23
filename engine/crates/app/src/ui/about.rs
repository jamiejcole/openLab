// SPDX-License-Identifier: GPL-3.0-or-later

//! The About window, as the macOS app's: the app's icon, its name, version, what it is and its
//! licence, centred in a column, with no buttons. It never stops the show behind it; Esc in it
//! panics, as everywhere, and closes it.

use eframe::egui::{self, Color32, Key, Rect, TextureHandle, Ui, pos2, vec2};

use super::actions::Action;
use super::tool_window::{self, Tool, Which};
use super::window::{Do, View};
use crate::strings;

/// The icon's artwork: the macOS app's own, at twice its size here for a sharp picture.
const ICON_PNG: &[u8] =
    include_bytes!("../../../../../mac/openLab/Assets.xcassets/AppIcon.appiconset/icon-128.png");

/// The icon's side, the column's insets and the room between its parts, as the Mac's.
const ICON: f32 = 64.0;
const TOP: f32 = 24.0;
const SPACING: f32 = 10.0;
const WRAP: f32 = 280.0;
const WIDTH: f32 = 320.0;

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    if !view.win.about_open {
        return;
    }
    let mut open = true;
    let mut frames = std::mem::take(&mut view.win.tools);
    let which = Which::of(Tool::About);
    let shown = tool_window::show_in(
        ctx,
        &mut frames,
        view.win.key.0,
        which,
        which.tool.spec(),
        strings::action(Action::About),
        view.win.below_go,
        &mut open,
        |ui| contents(ui, view.look),
    );
    view.win.tools = frames;
    if shown.focused {
        view.win.front = Some(tool_window::Front::Keyless);
    }
    // Drawn inside the workspace window (the test harness), the window stands in front, so Esc
    // that reaches it is its own.
    let escape =
        shown.escapes > 0 || (ctx.embed_viewports() && ctx.input(|i| i.key_pressed(Key::Escape)));
    for _ in 0..shown.escapes {
        view.out.push(Do::Act(Action::Panic));
    }
    view.win.about_open = open && !escape;
}

/// The artwork decoded once per app: `None` when it cannot be read, and the window shows no
/// picture then.
pub(super) fn texture(ctx: &egui::Context) -> Option<TextureHandle> {
    let id = egui::Id::unique("about icon");
    if let Some(found) = ctx.data(|d| d.get_temp::<Option<TextureHandle>>(id)) {
        return found;
    }
    let made = decode(ICON_PNG)
        .map(|image| ctx.load_texture("about icon", image, egui::TextureOptions::LINEAR));
    if made.is_none() {
        crate::applog::log("about: the app icon could not be decoded");
    }
    ctx.data_mut(|d| d.insert_temp(id, made.clone()));
    made
}

/// An 8-bit RGBA or RGB picture as egui takes it.
pub fn decode(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let pixels = buf.get(..info.buffer_size())?;
    match info.color_type {
        png::ColorType::Rgba => Some(egui::ColorImage::from_rgba_unmultiplied([w, h], pixels)),
        png::ColorType::Rgb => Some(egui::ColorImage::from_rgb([w, h], pixels)),
        _ => None,
    }
}

fn contents(ui: &mut Ui, look: super::theme::Look) {
    let inside = super::status::whole(ui);
    let painter = ui.painter().clone();
    // The window is the column's width: drawn inside another, it is only as big as what it holds.
    let centre = inside.left() + WIDTH / 2.0;
    let mut y = inside.top() + TOP;
    let icon = Rect::from_center_size(pos2(centre, y + ICON / 2.0), vec2(ICON, ICON));
    if let Some(texture) = texture(ui.ctx()) {
        painter.image(
            texture.id(),
            icon,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    y = icon.bottom() + SPACING;
    let version = strings::about_version(env!("CARGO_PKG_VERSION"));
    let parts = [
        (strings::ABOUT_NAME, super::theme::bold(18.0), look.label),
        (
            version.as_str(),
            egui::FontId::proportional(13.0),
            look.label_dim,
        ),
        (
            strings::ABOUT_DESCRIPTION,
            egui::FontId::proportional(13.0),
            look.label,
        ),
        (
            strings::ABOUT_LICENCE,
            egui::FontId::proportional(11.0),
            look.label_dim,
        ),
    ];
    for (text, font, colour) in parts {
        // AppKit's line for 11-point text is 14 points, a point taller than egui's.
        let line = (font.size == 11.0).then_some(14.0);
        let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, colour, WRAP);
        if let Some(section) = job.sections.first_mut() {
            section.format.line_height = line;
        }
        job.halign = egui::Align::Center;
        let galley = painter.layout_job(job);
        let size = galley.size();
        let rect = Rect::from_min_size(pos2(centre - size.x / 2.0, y), size);
        painter.galley(pos2(centre, y), galley, colour);
        ui.interact(rect, ui.scope_id().with(text), egui::Sense::hover())
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
        y = rect.bottom() + SPACING;
    }
    let used = Rect::from_min_max(inside.min, pos2(inside.left() + WIDTH, y - SPACING + TOP))
        .shrink(ui.max_rect().left() - inside.left());
    ui.expand_to_include_rect(used);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The artwork ships in the program and is a picture egui can draw.
    #[test]
    fn the_icon_decodes() {
        let image = decode(ICON_PNG).expect("the icon decodes");
        assert_eq!(image.resolution(), [128, 128]);
        assert!(decode(b"not a picture").is_none());
    }
}
