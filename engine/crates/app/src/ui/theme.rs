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
pub(crate) fn is_font(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some([0, 1, 0, 0] | b"true" | b"OTTO" | b"ttcf")
    )
}

/// The box of a value a Fade is ticked to move stands out on this.
pub const TICKED: egui::Color32 = egui::Color32::from_rgb(133, 130, 33);

/// The family of large text (the GO area's names, big headings): the system font drawn as
/// AppKit draws it from 20 points up. The Mac's variable system font has a display cut there,
/// set tighter than its text cut; elsewhere it is the text family's fonts.
pub const DISPLAY: &str = "display";

/// Large text in [`DISPLAY`].
pub fn display(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(DISPLAY.into()))
}

/// The families of the system font's semibold and bold weights, as AppKit's
/// `.semibold` and `.bold` (titles, headings, a summary). Where the system lacks the weight's
/// file they are the regular face.
pub const SEMIBOLD: &str = "semibold";
pub const BOLD: &str = "bold";

/// Text in the semibold weight.
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Text in the bold weight.
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

/// The family whose letters are all as wide as each other, as AppKit's
/// `.monospacedSystemFont` (SysEx bytes, whose hex pairs then stand in line). egui's own
/// monospace family is the text one here: numbers alone line up in it, as on the Mac.
pub const FIXED: &str = "fixed";

/// Text in [`FIXED`].
pub fn fixed(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FIXED.into()))
}

/// The system's fixed-width fonts, the first there is.
fn fixed_files() -> Vec<PathBuf> {
    if cfg!(windows) {
        let windows =
            std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), PathBuf::from);
        ["CascadiaMono.ttf", "consola.ttf"]
            .iter()
            .map(|name| windows.join("Fonts").join(name))
            .collect()
    } else {
        vec![PathBuf::from("/System/Library/Fonts/SFNSMono.ttf")]
    }
}

/// The files of the heavier weights on Windows: Segoe UI Semibold and Bold. On macOS the
/// system font is one variable file, whose weight is set instead.
fn weight_files() -> [(&'static str, PathBuf); 2] {
    let windows = std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), PathBuf::from);
    [
        (SEMIBOLD, windows.join("Fonts").join("seguisb.ttf")),
        (BOLD, windows.join("Fonts").join("segoeuib.ttf")),
    ]
}

/// The weight axis's value for each heavier family: AppKit's semibold and bold.
fn weight_of(family: &str) -> f32 {
    if family == BOLD { 700.0 } else { 590.0 }
}

/// Loads the system's fonts. False: none could be read, and egui has nothing to draw with.
pub fn install(ctx: &egui::Context) -> bool {
    let mut fonts = FontDefinitions::empty();
    let mut names = Vec::new();
    let mut display = Vec::new();
    // Each heavier family's own faces, first in its list, before the regular ones.
    let mut heavier: Vec<(&str, Vec<String>)> = vec![(SEMIBOLD, Vec::new()), (BOLD, Vec::new())];
    for file in font_files() {
        if let Ok(bytes) = std::fs::read(&file)
            && is_font(&bytes)
        {
            let name = file.to_string_lossy().into_owned();
            let data = FontData::from_owned(bytes);
            // The Mac's system font is one variable file. AppKit draws text up to 17 points with
            // its text cut (optical size 17), wider than the file's default display cut, and
            // large text with the cut of its size (22 for the GO area's 22-point names).
            if file.ends_with("SFNS.ttf") {
                let cut = |size: f32| egui::FontTweak {
                    coords: egui::epaint::text::VariationCoords::new([(b"opsz", size)]),
                    ..Default::default()
                };
                let large = format!("{name} {DISPLAY}");
                fonts
                    .font_data
                    .insert(large.clone(), Arc::new(data.clone().tweak(cut(22.0))));
                display.push(large);
                for (family, faces) in &mut heavier {
                    let weighted = egui::FontTweak {
                        coords: egui::epaint::text::VariationCoords::new([
                            (b"opsz", 17.0),
                            (b"wght", weight_of(family)),
                        ]),
                        ..Default::default()
                    };
                    let face = format!("{name} {family}");
                    fonts
                        .font_data
                        .insert(face.clone(), Arc::new(data.clone().tweak(weighted)));
                    faces.push(face);
                }
                fonts
                    .font_data
                    .insert(name.clone(), Arc::new(data.tweak(cut(17.0))));
            } else {
                fonts.font_data.insert(name.clone(), Arc::new(data));
                display.push(name.clone());
            }
            names.push(name);
        }
    }
    if names.is_empty() {
        return false;
    }
    if cfg!(windows) {
        for ((family, faces), (_, file)) in heavier.iter_mut().zip(weight_files()) {
            match std::fs::read(&file) {
                Ok(bytes) if is_font(&bytes) => {
                    let face = file.to_string_lossy().into_owned();
                    fonts
                        .font_data
                        .insert(face.clone(), Arc::new(FontData::from_owned(bytes)));
                    faces.push(face);
                }
                _ => crate::applog::log(&format!(
                    "font: no {family} face at {}; drawn in the regular weight",
                    file.display()
                )),
            }
        }
    }
    for (family, faces) in heavier {
        let mut list = faces;
        list.extend(names.iter().cloned());
        fonts.families.insert(FontFamily::Name(family.into()), list);
    }
    let mut fixed = Vec::new();
    let found = fixed_files().into_iter().find_map(|file| {
        let bytes = std::fs::read(&file).ok().filter(|b| is_font(b))?;
        Some((file.to_string_lossy().into_owned(), bytes))
    });
    if let Some((face, bytes)) = found {
        fonts
            .font_data
            .insert(face.clone(), Arc::new(FontData::from_owned(bytes)));
        fixed.push(face);
    } else {
        crate::applog::log("font: no fixed-width face; SysEx is drawn in the text font");
    }
    fixed.extend(names.iter().cloned());
    fonts.families.insert(FontFamily::Name(FIXED.into()), fixed);
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.insert(family, names.clone());
    }
    fonts
        .families
        .insert(FontFamily::Name(DISPLAY.into()), display);
    // Where typing ends, first: it can hold a press back, and the rule after it works on the input
    // as the window takes it.
    super::typing::install(ctx);
    super::menu_highlight::install(ctx);
    // How long and how far a press may go and still act, for every control.
    ctx.add_plugin(super::press::Presses::default());
    ctx.add_plugin(super::spoken::Speech::default());
    // Ctrl with plus or minus is Bigger and Smaller, and never makes the whole app larger.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    super::cue_fonts::set_base(ctx, &fonts);
    ctx.set_fonts(fonts);
    for theme in [Theme::Dark, Theme::Light] {
        ctx.set_visuals_of(theme, visuals(&Look::of(theme == Theme::Dark)));
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(12.0, 4.0);
            style.spacing.interact_size.y = 24.0;
            style.interaction.selectable_labels = false;
            style.interaction.tooltip_delay = 0.6;
            // AppKit's scroll views draw no fade over their edges: a row half out of view is
            // drawn as it is.
            style.spacing.scroll.fade.strength = 0.0;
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

/// The colours the app draws with: the macOS app's, which are AppKit's system colours in each
/// appearance (read from AppKit in sRGB) and a few of its own. Colours AppKit gives with an alpha
/// keep it, so they blend over what is under them as AppKit's do.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub dark: bool,
    /// Behind everything (`windowBackgroundColor`).
    pub window: Color32,
    /// Table rows, and every other one (`alternatingContentBackgroundColors`).
    pub row: Color32,
    pub row_alt: Color32,
    /// Bars and headers: the window's own colour, as AppKit draws a header on it.
    pub bar: Color32,
    /// Inside a text box (`textBackgroundColor`).
    pub well: Color32,
    /// Lines between parts (`separatorColor`).
    pub line: Color32,
    /// Between a window's areas, as a split view's divider: never seen through.
    pub divider: Color32,
    /// Text (`labelColor`) and quieter text (`secondaryLabelColor`).
    pub text: Color32,
    pub dim: Color32,
    /// Still quieter: placeholders and disabled text (`tertiaryLabelColor`).
    pub faint: Color32,
    /// A text label's words and a secondary label's. AppKit draws a label's text nearer opaque
    /// than its colour (measured from `NSTextField` labels: `labelColor` peaks at 98% where a
    /// fill of it is 85%, `secondaryLabelColor` at 80% dark and 75% light), while a control's
    /// title and every fill keep the colour.
    pub label: Color32,
    pub label_dim: Color32,
    /// A selection in the front window (`selectedContentBackgroundColor`), and in a window
    /// behind (`unemphasizedSelectedContentBackgroundColor`).
    pub selection: Color32,
    pub selection_behind: Color32,
    /// On a selected row (`alternateSelectedControlTextColor`).
    pub on_selection: Color32,
    /// The accent (`controlAccentColor`) and the focus ring (`keyboardFocusIndicatorColor`).
    pub accent: Color32,
    pub focus: Color32,
    /// The system's own colours (`systemGreen` and so on).
    pub green: Color32,
    pub yellow: Color32,
    /// The system grey, which a related cue's row is tinted with.
    pub grey: Color32,
    pub red: Color32,
    pub orange: Color32,
    pub blue: Color32,
    /// Paused, loaded and every warning: the system yellow on dark, a deeper gold on light.
    pub caution: Color32,
    /// The GO button's face and its words.
    pub go: Color32,
    pub on_go: Color32,
    /// Its face and edge while always audition is on.
    pub go_audition: Color32,
    pub go_audition_edge: Color32,
}

/// AppKit's white or black at an alpha, as it gives its label and separator colours.
pub fn ink(dark: bool, alpha: f32) -> Color32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let a = (alpha * 255.0 + 0.5) as u8;
    if dark {
        Color32::from_white_alpha(a)
    } else {
        Color32::from_black_alpha(a)
    }
}

impl Look {
    pub fn of(dark: bool) -> Self {
        let rgb = Color32::from_rgb;
        let go = rgb(110, 110, 143);
        if dark {
            Self {
                dark,
                window: rgb(30, 30, 30),
                row: rgb(30, 30, 30),
                row_alt: rgb(41, 41, 41),
                bar: rgb(30, 30, 30),
                well: rgb(30, 30, 30),
                line: ink(true, 0.098),
                divider: Color32::BLACK,
                text: ink(true, 0.847),
                dim: ink(true, 0.549),
                faint: ink(true, 0.247),
                label: ink(true, 0.978),
                label_dim: ink(true, 0.796),
                selection: rgb(0, 89, 209),
                selection_behind: rgb(70, 70, 70),
                on_selection: Color32::WHITE,
                accent: rgb(0, 122, 255),
                focus: Color32::from_rgba_unmultiplied(26, 169, 255, 127),
                green: rgb(48, 209, 88),
                yellow: rgb(255, 214, 0),
                grey: rgb(152, 152, 157),
                red: rgb(255, 66, 69),
                orange: rgb(255, 146, 48),
                blue: rgb(0, 145, 255),
                caution: rgb(255, 214, 0),
                go,
                on_go: Color32::WHITE,
                go_audition: rgb(13, 102, 222),
                go_audition_edge: rgb(115, 184, 255),
            }
        } else {
            Self {
                dark,
                window: Color32::WHITE,
                row: Color32::WHITE,
                row_alt: rgb(244, 245, 245),
                bar: Color32::WHITE,
                well: Color32::WHITE,
                line: ink(false, 0.098),
                divider: Color32::from_gray(230),
                text: ink(false, 0.847),
                dim: ink(false, 0.498),
                faint: ink(false, 0.259),
                label: ink(false, 0.976),
                label_dim: ink(false, 0.749),
                selection: rgb(0, 100, 225),
                selection_behind: rgb(220, 220, 220),
                on_selection: Color32::WHITE,
                accent: rgb(0, 122, 255),
                focus: Color32::from_rgba_unmultiplied(0, 103, 244, 127),
                green: rgb(52, 199, 89),
                yellow: rgb(255, 204, 0),
                grey: rgb(142, 142, 147),
                red: rgb(255, 56, 60),
                orange: rgb(255, 141, 40),
                blue: rgb(0, 136, 255),
                caution: rgb(184, 135, 0),
                go,
                on_go: Color32::WHITE,
                go_audition: rgb(13, 102, 222),
                go_audition_edge: rgb(115, 184, 255),
            }
        }
    }

    /// The same without the colours that say a cue plays, is held, or is previewed: for cues shown
    /// as they last were.
    pub fn at_rest(self) -> Self {
        Self {
            green: self.dim,
            caution: self.dim,
            blue: self.dim,
            ..self
        }
    }

    pub fn from(ui: &egui::Ui) -> Self {
        Self::of(ui.visuals().dark_mode)
    }
}

const LIGHT_TEXT_GAMMA: egui::epaint::FontColorTransferFunction =
    egui::epaint::FontColorTransferFunction::Gamma(0.5);

fn visuals(look: &Look) -> Visuals {
    use super::controls::{State, face, tone};
    let mut v = if look.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    // Dark text on a light ground drawn by its plain coverage comes out thinner than AppKit's;
    // this gamma gave the ink of the Mac's labels, list rows and fields most nearly, measured at
    // 1x and 2x. Light text on dark keeps egui's own, which already matches.
    if !look.dark {
        v.text_options.color_transfer_function = LIGHT_TEXT_GAMMA;
    }
    // egui's own widgets, until each is one of `controls`: AppKit's faces and corners.
    let corner = CornerRadius::same(6);
    v.panel_fill = look.window;
    v.window_fill = look.window;
    v.extreme_bg_color = look.well;
    v.text_edit_bg_color = Some(look.well);
    v.faint_bg_color = look.row_alt;
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_stroke = Stroke::new(1.0, look.line);
    v.selection.bg_fill = look.selection;
    v.selection.stroke = Stroke::new(1.0, look.on_selection);
    v.hyperlink_color = look.accent;
    v.warn_fg_color = look.caution;
    v.error_fg_color = look.red;
    for (widget, state) in [
        (&mut v.widgets.noninteractive, State::Normal),
        (&mut v.widgets.inactive, State::Normal),
        (&mut v.widgets.hovered, State::Hovered),
        (&mut v.widgets.active, State::Pressed),
        (&mut v.widgets.open, State::Pressed),
    ] {
        widget.bg_fill = face(look, state);
        widget.weak_bg_fill = face(look, state);
        widget.bg_stroke = Stroke::NONE;
        widget.corner_radius = corner;
        widget.fg_stroke = Stroke::new(1.0, look.text);
        widget.expansion = 0.0;
    }
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, look.label);
    v.widgets.noninteractive.bg_fill = look.window;
    v.widgets.noninteractive.weak_bg_fill = look.window;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, look.line);
    // A text box's edge, as AppKit's field.
    v.widgets.inactive.bg_stroke =
        Stroke::new(1.0, tone(look, if look.dark { 0.04 } else { 0.09 }));
    v.widgets.hovered.bg_stroke = v.widgets.inactive.bg_stroke;
    v.widgets.active.bg_stroke = Stroke::new(2.0, look.focus);
    v
}

/// `a` with `part` of `b` in it.
pub fn mix(a: Color32, b: Color32, part: f32) -> Color32 {
    a.lerp_to_gamma(b, part)
}

/// A cue colour's tint, as the macOS app's (CueRowStyle.swift): the system's own colours where
/// there is one, so they follow dark and light, and fixed ones for the rest.
pub fn cue_colour(colour: CueColor, look: &Look) -> Option<Color32> {
    let rgb = Color32::from_rgb;
    let system = |dark: Color32, light: Color32| if look.dark { dark } else { light };
    Some(match colour {
        CueColor::None => return None,
        CueColor::Red => look.red,
        CueColor::Orange => look.orange,
        CueColor::Yellow => look.yellow,
        CueColor::Green => look.green,
        CueColor::Cyan => rgb(51, 199, 219),
        CueColor::Blue => system(rgb(0, 145, 255), rgb(0, 136, 255)),
        CueColor::Purple => system(rgb(219, 52, 242), rgb(203, 48, 224)),
        CueColor::Magenta => rgb(224, 51, 209),
        CueColor::DarkRed => rgb(158, 26, 31),
        CueColor::Apricot => rgb(250, 176, 120),
        CueColor::Olive => rgb(140, 143, 31),
        CueColor::DarkGreen => rgb(26, 115, 46),
        CueColor::LightBlue => rgb(140, 199, 255),
        CueColor::Navy => rgb(51, 69, 168),
        CueColor::Indigo => rgb(92, 51, 184),
        CueColor::Lilac => rgb(199, 163, 235),
        CueColor::Plum => rgb(143, 66, 128),
        CueColor::Raspberry => rgb(219, 31, 102),
        CueColor::Pink => rgb(255, 153, 194),
        CueColor::Grey => rgb(143, 143, 148),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each heavier weight is a family text can be laid out in, and on a system with the
    /// weight's face it is drawn wider than the regular one.
    #[test]
    fn semibold_and_bold_resolve() {
        let ctx = egui::Context::default();
        if !install(&ctx) {
            // No system font to read here: nothing can be drawn, and that is said, not passed.
            panic!("no system font could be read");
        }
        let mut widths = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for font in [FontId::proportional(13.0), semibold(13.0), bold(13.0)] {
                let galley = ui.painter().layout_no_wrap(
                    "Workspace Status".to_owned(),
                    font,
                    Color32::WHITE,
                );
                widths.push(galley.size().x);
            }
        });
        out.textures_delta.clear();
        assert_eq!(widths.len(), 3);
        assert!(widths.iter().all(|w| *w > 50.0), "{widths:?}");
        assert!(
            widths[1] > widths[0] && widths[2] > widths[1],
            "semibold and bold are drawn heavier: {widths:?}"
        );
    }

    /// In the fixed-width family a space and an `i` are as wide as a `W`.
    #[test]
    fn the_fixed_family_gives_every_letter_one_width() {
        let ctx = egui::Context::default();
        assert!(install(&ctx), "no system font could be read");
        let mut widths = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for text in ["i i", "WWW", "43 "] {
                let ink = Color32::WHITE;
                let galley = (ui.painter()).layout_no_wrap(text.to_owned(), fixed(11.0), ink);
                widths.push(galley.size().x);
            }
        });
        out.textures_delta.clear();
        assert!(
            widths.windows(2).all(|w| (w[0] - w[1]).abs() < 0.1),
            "{widths:?}"
        );
    }

    /// Dark text on light is drawn heavier than its plain coverage, as AppKit draws it; light
    /// text on dark keeps egui's own transfer.
    #[test]
    fn light_text_is_drawn_as_heavy_as_appkits() {
        let ctx = egui::Context::default();
        assert!(install(&ctx), "no system font could be read");
        let of = |theme| {
            ctx.style_of(theme)
                .visuals
                .text_options
                .color_transfer_function
        };
        assert_eq!(of(Theme::Light), LIGHT_TEXT_GAMMA);
        assert_eq!(
            of(Theme::Dark),
            egui::epaint::FontColorTransferFunction::DARK_MODE_DEFAULT
        );
    }

    /// No scroll area in either appearance lays a fade over a row at its edge (the list's first
    /// row under the header, a settings list's last row).
    #[test]
    fn scroll_areas_draw_no_edge_fade() {
        let ctx = egui::Context::default();
        assert!(install(&ctx), "no system font could be read");
        for theme in [Theme::Dark, Theme::Light] {
            let fade = ctx.style_of(theme).spacing.scroll.fade;
            assert!(fade.strength <= 0.0, "{theme:?}: {fade:?}");
        }
    }
}
