// SPDX-License-Identifier: GPL-3.0-or-later

//! Fonts, colours and sizes. Dark and light follow the system.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, Theme,
    Visuals,
};
use openlab_core::CueColor;

/// The system's own fonts: text first, then what stands in for characters it lacks. openLab ships
/// none.
fn font_files() -> Vec<PathBuf> {
    if cfg!(windows) {
        let windows =
            std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), PathBuf::from);
        ["segoeui.ttf", "seguisym.ttf", "msyh.ttc", "malgun.ttf"]
            .iter()
            .map(|name| windows.join("Fonts").join(name))
            .collect()
    } else {
        [
            "SFNS.ttf",
            "Supplemental/Arial.ttf",
            "Supplemental/Arial Unicode.ttf",
        ]
        .iter()
        .map(|name| PathBuf::from("/System/Library/Fonts").join(name))
        .collect()
    }
}

/// Whether the bytes start as a font file does: epaint panics on anything else.
fn is_font(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some([0, 1, 0, 0] | b"true" | b"OTTO" | b"ttcf")
    )
}

/// Loads the system's fonts. False: none could be read, and egui has nothing to draw with.
pub fn install(ctx: &egui::Context) -> bool {
    let mut fonts = FontDefinitions::empty();
    let mut names = Vec::new();
    for file in font_files() {
        if let Ok(bytes) = std::fs::read(&file)
            && is_font(&bytes)
        {
            let name = file.to_string_lossy().into_owned();
            fonts
                .font_data
                .insert(name.clone(), Arc::new(FontData::from_owned(bytes)));
            names.push(name);
        }
    }
    if names.is_empty() {
        return false;
    }
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.insert(family, names.clone());
    }
    ctx.set_fonts(fonts);
    for theme in [Theme::Dark, Theme::Light] {
        ctx.set_visuals_of(theme, visuals(&Look::of(theme == Theme::Dark)));
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(8.0, 3.0);
            style.spacing.interact_size.y = 22.0;
            style.interaction.selectable_labels = false;
            style.interaction.tooltip_delay = 0.6;
            for font in style.text_styles.values_mut() {
                font.size = 13.0;
            }
            style
                .text_styles
                .insert(egui::TextStyle::Small, FontId::proportional(11.0));
            style
                .text_styles
                .insert(egui::TextStyle::Heading, FontId::proportional(18.0));
        });
    }
    true
}

/// The colours the app's own drawing uses.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub dark: bool,
    /// Behind everything.
    pub window: Color32,
    /// Cue list rows, and every other one.
    pub row: Color32,
    pub row_alt: Color32,
    /// Bars, headers and wells.
    pub bar: Color32,
    pub well: Color32,
    pub line: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub selection: Color32,
    /// On a selected row.
    pub on_selection: Color32,
    pub green: Color32,
    pub yellow: Color32,
    pub red: Color32,
    pub orange: Color32,
    pub blue: Color32,
    pub go: Color32,
    pub on_go: Color32,
}

impl Look {
    pub fn of(dark: bool) -> Self {
        let rgb = Color32::from_rgb;
        if dark {
            Self {
                dark,
                window: rgb(38, 40, 43),
                row: rgb(30, 31, 34),
                row_alt: rgb(37, 39, 42),
                bar: rgb(52, 55, 59),
                well: rgb(22, 23, 25),
                line: rgb(74, 78, 83),
                text: rgb(232, 234, 237),
                dim: rgb(140, 146, 153),
                selection: rgb(28, 92, 166),
                on_selection: Color32::WHITE,
                green: rgb(64, 200, 96),
                yellow: rgb(246, 200, 48),
                red: rgb(240, 74, 66),
                orange: rgb(255, 150, 40),
                blue: rgb(88, 166, 255),
                go: rgb(60, 92, 78),
                on_go: Color32::WHITE,
            }
        } else {
            Self {
                dark,
                window: rgb(240, 241, 243),
                row: Color32::WHITE,
                row_alt: rgb(245, 246, 248),
                bar: rgb(224, 227, 231),
                well: Color32::WHITE,
                line: rgb(190, 195, 202),
                text: rgb(28, 30, 34),
                dim: rgb(104, 110, 118),
                selection: rgb(0, 103, 192),
                on_selection: Color32::WHITE,
                green: rgb(22, 140, 54),
                yellow: rgb(184, 134, 0),
                red: rgb(204, 32, 32),
                orange: rgb(208, 104, 0),
                blue: rgb(0, 103, 192),
                go: rgb(206, 228, 214),
                on_go: rgb(16, 60, 34),
            }
        }
    }

    pub fn from(ui: &egui::Ui) -> Self {
        Self::of(ui.visuals().dark_mode)
    }
}

fn visuals(look: &Look) -> Visuals {
    let mut v = if look.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    let corner = CornerRadius::same(4);
    v.panel_fill = look.window;
    v.window_fill = look.window;
    v.extreme_bg_color = look.well;
    v.faint_bg_color = look.row_alt;
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = CornerRadius::same(6);
    v.selection.bg_fill = look.selection;
    v.selection.stroke = Stroke::new(1.0, look.on_selection);
    v.hyperlink_color = look.blue;
    v.warn_fg_color = look.yellow;
    v.error_fg_color = look.red;
    for (widget, fill) in [
        (&mut v.widgets.noninteractive, look.window),
        (&mut v.widgets.inactive, look.bar),
        (&mut v.widgets.hovered, mix(look.bar, look.text, 0.12)),
        (&mut v.widgets.active, mix(look.bar, look.text, 0.22)),
        (&mut v.widgets.open, mix(look.bar, look.text, 0.12)),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.corner_radius = corner;
        widget.fg_stroke = Stroke::new(1.0, look.text);
        widget.expansion = 0.0;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, look.line);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, look.line);
    v
}

/// `a` with `part` of `b` in it.
pub fn mix(a: Color32, b: Color32, part: f32) -> Color32 {
    a.lerp_to_gamma(b, part)
}

/// A cue colour as it is shown; `None` for no colour.
pub fn cue_colour(colour: CueColor) -> Option<Color32> {
    let rgb = Color32::from_rgb;
    Some(match colour {
        CueColor::None => return None,
        CueColor::Red => rgb(226, 62, 56),
        CueColor::Orange => rgb(240, 140, 38),
        CueColor::Yellow => rgb(232, 200, 44),
        CueColor::Green => rgb(66, 178, 84),
        CueColor::Cyan => rgb(51, 199, 219),
        CueColor::Blue => rgb(58, 122, 232),
        CueColor::Purple => rgb(146, 84, 210),
        CueColor::Magenta => rgb(224, 51, 209),
        CueColor::DarkRed => rgb(158, 26, 31),
        CueColor::Apricot => rgb(246, 184, 132),
        CueColor::Olive => rgb(134, 138, 44),
        CueColor::DarkGreen => rgb(26, 102, 52),
        CueColor::LightBlue => rgb(138, 190, 244),
        CueColor::Navy => rgb(30, 54, 128),
        CueColor::Indigo => rgb(82, 72, 184),
        CueColor::Lilac => rgb(190, 164, 232),
        CueColor::Plum => rgb(112, 42, 108),
        CueColor::Raspberry => rgb(194, 34, 96),
        CueColor::Pink => rgb(246, 148, 186),
        CueColor::Grey => rgb(142, 146, 152),
    })
}
