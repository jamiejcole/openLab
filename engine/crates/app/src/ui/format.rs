// SPDX-License-Identifier: GPL-3.0-or-later

//! Edit > Format: what its items do to the styled words being edited, and the small windows of
//! fonts and colours two of them open. With characters selected in a cue's notes or a Text cue's
//! words an item is for those; with none, in notes for what is typed next, in a Text cue for the
//! cue's own style. The alignments are always the whole Text cue's.
//!
//! A menu or a window here never edits the words itself: it asks ([`Ask`]), and the field does it
//! as it is next drawn (`inspector/words.rs`), with the keys and the selection it had.

use std::ops::Range;

use eframe::egui::ecolor::Hsva;
use eframe::egui::{
    self, Color32, Context, Event, Key, Modifiers, Rect, Role, Sense, Ui, WidgetInfo, pos2, vec2,
};
use openlab_core::{
    Command, Cue, CueKind, CueProperty, MAX_FONT_SIZE, MIN_FONT_SIZE, TextAlign, TextRun,
    parse_text_colour,
};

use super::controls::{self as ctl, Size};
use super::cue_fonts;
use super::font_book::Book;
use super::tool_window::{self, Tool, Which};
use super::window::View;
use crate::strings::format as words;
use crate::styled::{Base, Edited, Words, style_of};
use crate::{cues, geometry};

/// An item of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    ShowFonts,
    Bold,
    Italic,
    Underline,
    Bigger,
    Smaller,
    ShowColours,
    CopyStyle,
    PasteStyle,
    AlignLeft,
    AlignCentre,
    AlignRight,
}

impl Format {
    const fn align(self) -> Option<TextAlign> {
        match self {
            Self::AlignLeft => Some(TextAlign::Left),
            Self::AlignCentre => Some(TextAlign::Centre),
            Self::AlignRight => Some(TextAlign::Right),
            _ => None,
        }
    }
}

/// What is asked of the field whose words are edited.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Item(Format),
    /// The face of this name, at the size each part has.
    Face(String),
    Size(f64),
    /// `#rrggbb`.
    Colour(String),
    /// The window's press is over: the field has the system's keys again, so what is typed next
    /// is typed in it.
    Done,
}

/// Whose words they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Of {
    Notes,
    /// A Text cue's.
    Cue,
}

/// The style Copy Style took: a font with its size, a colour, an underline, and a Text cue's
/// alignment where it was the whole cue's.
#[derive(Clone, Debug, PartialEq)]
struct Copied {
    style: TextRun,
    align: Option<TextAlign>,
}

fn copied(ctx: &Context) -> Option<Copied> {
    ctx.data(|d| d.get_temp(egui::Id::unique("copied-style")))
}

fn copy(ctx: &Context, style: TextRun, align: Option<TextAlign>) {
    let copied = Copied { style, align };
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("copied-style"), copied));
}

const CTRL: Modifiers = Modifiers::COMMAND;
const CTRL_ALT: Modifiers = Modifiers {
    alt: true,
    ..Modifiers::COMMAND
};
const CTRL_ALT_SHIFT: Modifiers = Modifiers {
    alt: true,
    shift: true,
    ..Modifiers::COMMAND
};

/// The items' keys, the Mac's with Ctrl for Command. They are the field's own, taken while its
/// words are typed in and nowhere else.
const CHORDS: [(Format, Modifiers, Key); 6] = [
    (Format::ShowFonts, CTRL_ALT_SHIFT, Key::T),
    (Format::Bigger, CTRL, Key::Plus),
    (Format::Smaller, CTRL, Key::Minus),
    (Format::ShowColours, CTRL_ALT_SHIFT, Key::C),
    (Format::CopyStyle, CTRL_ALT, Key::C),
    (Format::PasteStyle, CTRL_ALT, Key::V),
];

pub fn chord(format: Format) -> Option<(Modifiers, Key)> {
    let mut chords = CHORDS.iter();
    chords.find_map(|(f, m, k)| (*f == format).then_some((*m, *k)))
}

/// The item a key press asks for. Plus is a shifted key on many keyboards, and its key without
/// Shift asks for it too.
pub fn pressed(event: &Event) -> Option<Format> {
    let Event::Key {
        key,
        pressed: true,
        modifiers,
        ..
    } = event
    else {
        return None;
    };
    of_key(*key, *modifiers)
}

/// The item of a key with its modifiers.
pub fn of_key(key: Key, modifiers: Modifiers) -> Option<Format> {
    if !modifiers.command {
        return None;
    }
    if !modifiers.alt && matches!(key, Key::Plus | Key::Equals) {
        return Some(Format::Bigger);
    }
    let mut chords = CHORDS.iter();
    chords.find_map(|(f, m, k)| {
        (*k == key && m.alt == modifiers.alt && m.shift == modifiers.shift).then_some(*f)
    })
}

/// The sizes Bigger and Smaller step through, as the Mac's.
const SIZES: [f64; 31] = [
    1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 18.0, 24.0, 36.0,
    48.0, 60.0, 72.0, 96.0, 120.0, 144.0, 192.0, 240.0, 300.0, 400.0, 500.0, 600.0, 800.0, 1000.0,
];

fn stepped(size: f64, bigger: bool) -> f64 {
    let mut sizes = SIZES.into_iter();
    if bigger {
        sizes.find(|s| *s > size + 0.001).unwrap_or(MAX_FONT_SIZE)
    } else {
        let below = sizes.rev().find(|s| *s < size - 0.001);
        below.unwrap_or(MIN_FONT_SIZE)
    }
}

/// Whether a style is bold and italic, by its face and by what it asks for on top.
fn traits(ctx: &Context, style: &TextRun) -> (bool, bool) {
    let face = style
        .font
        .as_deref()
        .and_then(|f| cue_fonts::traits(ctx, f));
    let (bold, italic) = face.unwrap_or_default();
    (bold || style.bold, italic || style.italic)
}

/// Makes a style bold and italic as asked: the system's font has no name to store and takes the
/// marks, a named one its family's other face; where the family has none nothing changes.
fn set_traits(ctx: &Context, style: &mut TextRun, (bold, italic): (bool, bool)) {
    let Some(font) = &style.font else {
        (style.bold, style.italic) = (bold, italic);
        return;
    };
    if let Some(face) = cue_fonts::sibling(ctx, font, |_| (bold, italic)) {
        style.font = Some(face);
        (style.bold, style.italic) = (false, false);
    }
}

/// The edit of styled words an ask makes, to each part it is for.
type Edit = Box<dyn Fn(&mut TextRun)>;

fn edit_of(ctx: &Context, ask: &Ask, first: &TextRun) -> Option<Edit> {
    let ctx = ctx.clone();
    Some(match ask {
        Ask::Item(Format::Bold) => {
            let on = !traits(&ctx, first).0;
            Box::new(move |s| {
                let italic = traits(&ctx, s).1;
                set_traits(&ctx, s, (on, italic));
            })
        }
        Ask::Item(Format::Italic) => {
            let on = !traits(&ctx, first).1;
            Box::new(move |s| {
                let bold = traits(&ctx, s).0;
                set_traits(&ctx, s, (bold, on));
            })
        }
        Ask::Item(Format::Underline) => {
            let on = !first.underline;
            Box::new(move |s| s.underline = on)
        }
        Ask::Item(f @ (Format::Bigger | Format::Smaller)) => {
            let bigger = *f == Format::Bigger;
            Box::new(move |s| s.font_size = s.font_size.map(|size| stepped(size, bigger)))
        }
        Ask::Item(Format::PasteStyle) => {
            let style = copied(&ctx)?.style;
            Box::new(move |s| {
                // The system's font and colour have no value: the text's own stay.
                if style.font.is_some() {
                    s.font.clone_from(&style.font);
                }
                if style.colour.is_some() {
                    s.colour.clone_from(&style.colour);
                }
                s.font_size = style.font_size;
                (s.bold, s.italic) = (style.bold, style.italic);
                s.underline = style.underline;
            })
        }
        Ask::Face(name) => {
            let name = name.clone();
            Box::new(move |s| {
                s.font = Some(name.clone());
                (s.bold, s.italic) = (false, false);
            })
        }
        Ask::Size(size) => {
            let size = *size;
            Box::new(move |s| s.font_size = Some(size))
        }
        Ask::Colour(colour) => {
            let colour = colour.clone();
            Box::new(move |s| s.colour = Some(colour.clone()))
        }
        Ask::Item(_) | Ask::Done => return None,
    })
}

/// The words a field edits, for what an ask does to them.
pub struct Target<'a> {
    pub of: Of,
    pub typing: &'a mut Edited,
    /// The characters selected.
    pub selected: Range<usize>,
    /// The Text cue as the edits sent leave it.
    pub cue: &'a Cue,
}

impl Target<'_> {
    pub fn base(&self) -> Base {
        base(self.of, self.cue)
    }

    /// The Text cue as a whole is meant, and not some of its words.
    fn whole(&self) -> bool {
        self.of == Of::Cue && self.selected.is_empty()
    }

    /// The style meant, whole.
    pub fn style(&self) -> TextRun {
        let base = self.base();
        if self.whole() {
            return base.full(&TextRun::default());
        }
        style_of(&base.full(&self.typing.style(&self.selected)))
    }
}

pub fn base(of: Of, cue: &Cue) -> Base {
    match &cue.kind {
        CueKind::Text { style, .. } if of == Of::Cue => Base::of(style),
        _ => Base::notes(),
    }
}

/// What an ask came to.
#[derive(Debug, PartialEq)]
pub enum Done {
    /// The words' styles changed; the name of the steps it is one of, if any.
    Words(Option<&'static str>),
    /// An edit of the cue itself, and the name of its steps.
    Cue(Box<Command>, Option<&'static str>),
    Nothing,
    /// The fonts are still being listed: to be asked again.
    Later,
}

/// Does what is asked to the words, or says what does it to their cue.
pub fn carry_out(ctx: &Context, target: &mut Target<'_>, ask: &Ask) -> Done {
    let named = |style: &TextRun| {
        let font = style.font.as_deref();
        font.is_some_and(|f| !cue_fonts::known(ctx, f))
    };
    let base = target.base();
    let style = target.style();
    let units = |at: usize| target.typing.words().unit_of(at);
    if matches!(ask, Ask::Item(Format::Bold | Format::Italic))
        && (named(&style)
            || target
                .typing
                .words()
                .stretches(units(target.selected.start), units(target.selected.end))
                .iter()
                .any(|s| named(&base.full(s))))
    {
        return Done::Later;
    }
    let join = match ask {
        Ask::Face(_) => Some("text-font"),
        Ask::Size(_) => Some("text-font"),
        Ask::Colour(_) => Some("text-colour"),
        _ => None,
    };
    if let Ask::Item(item) = ask
        && let Some(align) = item.align()
    {
        return match &target.cue.kind {
            CueKind::Text { style, .. } if target.of == Of::Cue && style.align != align => set(
                target.cue,
                [("align", serde_json::to_value(align).ok())],
                None,
            ),
            _ => Done::Nothing,
        };
    }
    if *ask == Ask::Item(Format::CopyStyle) {
        let align = match &target.cue.kind {
            CueKind::Text { style, .. } if target.whole() => Some(style.align),
            _ => None,
        };
        copy(ctx, style, align);
        return Done::Nothing;
    }
    let Some(edit) = edit_of(ctx, ask, &style) else {
        return Done::Nothing;
    };
    if !target.whole() {
        let selected = target.selected.clone();
        return if target.typing.restyle(&selected, &base, join, edit) {
            Done::Words(join)
        } else {
            Done::Nothing
        };
    }
    // A Text cue has no underline of its own.
    let mut to = style.clone();
    edit(&mut to);
    let align = match ask {
        Ask::Item(Format::PasteStyle) => copied(ctx).and_then(|c| c.align),
        _ => None,
    };
    let changed = |now: bool, value: serde_json::Value| now.then_some(value);
    set(
        target.cue,
        [
            ("font", changed(to.font != style.font, to.font.into())),
            (
                "font_size",
                changed(to.font_size != style.font_size, to.font_size.into()),
            ),
            (
                "text_colour",
                changed(to.colour != style.colour, to.colour.into()),
            ),
            ("align", align.and_then(|a| serde_json::to_value(a).ok())),
        ],
        join,
    )
}

fn set<const N: usize>(
    cue: &Cue,
    fields: [(&str, Option<serde_json::Value>); N],
    join: Option<&'static str>,
) -> Done {
    let mut value = serde_json::Map::new();
    for (key, field) in fields {
        if let Some(field) = field {
            value.insert(key.to_owned(), field);
        }
    }
    if value.is_empty() {
        return Done::Nothing;
    }
    let command = cues::set(cue.id, CueProperty::KindFields { value });
    Done::Cue(Box::new(command), join)
}

/// Words copied here, so that pasting them brings their styles; whatever else is on the clipboard
/// is plain.
#[derive(Clone)]
struct Taken {
    words: Words,
    base: Base,
}

/// Remembers the words a Copy or Cut in a field takes.
pub fn took(ctx: &Context, words: Words, base: Base) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("copied-words"), Taken { words, base }));
}

/// The words `text` was copied as, for a text of `base`.
pub fn taken(ctx: &Context, text: &str, base: &Base) -> Option<Words> {
    let taken: Taken = ctx.data(|d| d.get_temp(egui::Id::unique("copied-words")))?;
    (taken.words.text == text).then(|| taken.base.moved(&taken.words, base))
}

/// How long a paste asked of the system may take to come, in seconds.
const PASTE_WAIT: f64 = 3.0;

/// The paste about to come takes the style where it goes, and brings none.
pub fn paste_plain(ctx: &Context) {
    let until = ctx.input(|i| i.time) + PASTE_WAIT;
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("paste-plain"), until));
}

/// Whether the paste that came is to be plain, told once.
pub fn pastes_plain(ctx: &Context) -> bool {
    let until: Option<f64> = ctx.data_mut(|d| d.remove_temp(egui::Id::unique("paste-plain")));
    until.is_some_and(|until| ctx.input(|i| i.time) <= until)
}

/// Whether an item of the menu can do anything to words of `of` with this many selected.
pub fn is_on(ctx: &Context, format: Format, of: Of, any_selected: bool) -> bool {
    match format {
        Format::Underline => of == Of::Notes || any_selected,
        Format::PasteStyle => copied(ctx).is_some(),
        Format::AlignLeft | Format::AlignCentre | Format::AlignRight => of == Of::Cue,
        _ => true,
    }
}

/// The two windows of a workspace window.
#[derive(Debug, Default)]
pub struct Panels {
    pub fonts: bool,
    pub colours: bool,
    /// The family whose faces are listed, chosen for the font this was.
    family: Option<(Option<String>, String)>,
    size: Option<String>,
    /// The colour picked last and not shown by the words yet, so a drag stays where it is.
    picked: Option<Color32>,
    pressed: bool,
}

impl Panels {
    pub fn drop_typed(&mut self) {
        self.size = None;
    }
}

const MARGIN: f32 = 10.0;
const ROW: f32 = 19.0;
/// How far the picker's marker stands out of its square.
const MARKER: f32 = 22.0;

/// The windows of fonts and colours that are open.
pub fn windows(ctx: &Context, view: &mut View<'_>) {
    for (tool, title) in [
        (Tool::Fonts, words::FONTS_TITLE),
        (Tool::Colours, words::COLOURS_TITLE),
    ] {
        let fonts = tool == Tool::Fonts;
        let panels = &view.win.inspector.panels;
        let mut open = if fonts { panels.fonts } else { panels.colours };
        if !open {
            continue;
        }
        tool_window::show_as(
            ctx,
            view,
            Which::of(tool),
            tool.spec(),
            title,
            &mut open,
            |ui, view| panel(ui, view, fonts),
        );
        let panels = &mut view.win.inspector.panels;
        if fonts {
            panels.fonts &= open;
        } else {
            panels.colours &= open;
        }
    }
}

fn panel(ui: &mut Ui, view: &mut View<'_>, fonts: bool) {
    let whole = super::status::whole(ui).intersect(ui.clip_rect());
    ui.painter().rect_filled(whole, 0.0, view.look.window);
    // The window is as large as it was made, whatever is in it.
    ui.allocate_rect(ui.max_rect(), Sense::hover());
    let locked = view.doc.edit_locked();
    let style = view.win.inspector.format_style(ui.ctx()).cloned();
    let style = style.filter(|_| !locked);
    let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(whole.shrink(if fonts {
        MARGIN
    } else {
        MARKER
    })));
    let mut asks = Vec::new();
    inside.add_enabled_ui(style.is_some(), |ui| {
        let style = style.unwrap_or_default();
        if fonts {
            faces(ui, view, &style, &mut asks);
        } else {
            colours(ui, view, &style, &mut asks);
        }
    });
    // Its keys go back to the words once the press is over.
    let down = ui.input(|i| i.pointer.any_down());
    let panels = &mut view.win.inspector.panels;
    panels.pressed |= !asks.is_empty();
    if panels.pressed && !down {
        panels.pressed = false;
        asks.push(Ask::Done);
    }
    if !asks.is_empty() {
        view.win.inspector.ask_format(asks);
        ui.ctx().request_repaint();
        ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
    }
}

/// Families, the faces of the one chosen, and sizes.
fn faces(ui: &mut Ui, view: &mut View<'_>, style: &TextRun, asks: &mut Vec<Ask>) {
    let look = view.look;
    let area = ui.max_rect();
    let Some(book) = cue_fonts::book(ui.ctx()) else {
        ctl::label(
            ui,
            words::READING,
            ctl::font(Size::Small),
            look.label_dim,
            None,
        );
        return;
    };
    let empty = Book::default();
    let book = book.get().unwrap_or(&empty);
    let now = style
        .font
        .as_deref()
        .and_then(|f| cue_fonts::found(book, f));
    let panels = &mut view.win.inspector.panels;
    if panels
        .family
        .as_ref()
        .is_some_and(|(of, _)| *of != style.font)
    {
        panels.family = None;
    }
    let family = (panels.family.as_ref().map(|(_, f)| f.clone()))
        .or_else(|| now.map(|f| f.family.clone()))
        .unwrap_or_default();
    let sizes = 58.0;
    let each = (area.width() - sizes - 2.0 * MARGIN) / 2.0;
    let column = |at: f32, width: f32| {
        Rect::from_min_size(
            pos2(area.left() + at, area.top()),
            vec2(width, area.height()),
        )
    };
    let families = book.families();
    let names: Vec<&str> = families.iter().map(String::as_str).collect();
    let at = names.iter().position(|n| *n == family);
    let first = column(0.0, each);
    if let Some(name) = list(ui, view, first, words::FAMILY, &names, at) {
        // As near as the family has to the face it was: bold stays bold.
        let was = (now.map(|f| (f.bold, f.italic))).unwrap_or((style.bold, style.italic));
        let faces = book.in_family(name);
        let face = (faces.iter().find(|f| (f.bold, f.italic) == was).copied())
            .filter(|_| was != (false, false))
            .or_else(|| book.first_of(name));
        if let Some(face) = face {
            asks.push(Ask::Face(face.name.clone()));
        }
    }
    let faces = book.in_family(&family);
    let names: Vec<&str> = faces.iter().map(|f| f.style.as_str()).collect();
    let at = faces
        .iter()
        .position(|f| now.is_some_and(|n| n.name == f.name));
    let second = column(each + MARGIN, each);
    if let Some(name) = list(ui, view, second, words::FACE, &names, at)
        && let Some(face) = faces.iter().find(|f| f.style == name)
    {
        asks.push(Ask::Face(face.name.clone()));
    }
    let third = column(2.0 * (each + MARGIN), sizes);
    let field = Rect::from_min_size(
        pos2(third.left(), third.top() + ROW),
        vec2(sizes, Size::Small.field_height()),
    );
    let size = style.font_size.unwrap_or_default();
    let shown = geometry::number(size);
    let panels = &mut view.win.inspector.panels;
    let mut text = panels.size.take().unwrap_or_else(|| shown.clone());
    let typed = ui.put(
        field,
        egui::TextEdit::singleline(&mut text)
            .font(ctl::font(Size::Small))
            .desired_width(sizes),
    );
    typed.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::TextInput, true, words::SIZE);
        info.current_text_value = Some(text.clone());
        info
    });
    if typed.has_focus() {
        panels.size = Some(text);
    } else if typed.lost_focus() && text != shown {
        let value = text.trim().replace(',', ".").parse::<f64>();
        match value
            .ok()
            .filter(|v| (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(v))
        {
            Some(value) => asks.push(Ask::Size(value)),
            None => {
                let why = crate::strings::RANGE_FONT_SIZE.to_owned();
                view.out.push(super::window::Do::Refuse(why));
            }
        }
    }
    let list_area = third.with_min_y(field.bottom() + 4.0 - ROW);
    let texts: Vec<String> = SIZES.iter().map(|s| geometry::number(*s)).collect();
    let names: Vec<&str> = texts.iter().map(String::as_str).collect();
    #[allow(clippy::float_cmp)]
    let at = SIZES.iter().position(|s| *s == size);
    if let Some(name) = list(ui, view, list_area, "", &names, at)
        && let Some(size) = SIZES.get(names.iter().position(|n| *n == name).unwrap_or(0))
    {
        asks.push(Ask::Size(*size));
    }
    heading(ui, third, words::SIZE);
}

fn heading(ui: &mut Ui, area: Rect, text: &str) {
    let ink = super::theme::Look::from(&*ui).label_dim;
    let at = area.with_max_y(area.top() + ROW);
    let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(at));
    ctl::label(&mut cell, text, ctl::font(Size::Small), ink, None);
}

/// A titled list of names with one chosen: the one pressed.
fn list<'n>(
    ui: &mut Ui,
    view: &View<'_>,
    area: Rect,
    title: &str,
    names: &[&'n str],
    chosen: Option<usize>,
) -> Option<&'n str> {
    let look = view.look;
    if !title.is_empty() {
        heading(ui, area, title);
    }
    let rows = area.with_min_y(area.top() + ROW);
    ui.painter().rect(
        rows,
        0.0,
        look.row,
        egui::Stroke::new(1.0, look.line),
        egui::StrokeKind::Inside,
    );
    let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(rows.shrink(1.0)));
    inside.spacing_mut().item_spacing.y = 0.0;
    let id = ui
        .scope_id()
        .with(("format-list", title, area.left() as i32));
    let mut picked = None;
    let mut scroll = egui::ScrollArea::vertical().id_salt(id).auto_shrink(false);
    // The one chosen is in view as the list comes up and as it changes.
    let shown = ui.data_mut(|d| {
        let was: Option<Option<usize>> = d.get_temp(id);
        d.insert_temp(id, chosen);
        was
    });
    if let Some(at) = chosen
        && shown != Some(chosen)
    {
        #[allow(clippy::cast_precision_loss)]
        let top = at as f32 * ROW - rows.height() / 2.0;
        scroll = scroll.vertical_scroll_offset(top.max(0.0));
    }
    scroll.show_rows(&mut inside, ROW, names.len(), |ui, range| {
        for at in range {
            let Some(name) = names.get(at) else { continue };
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
            let response = ui.interact(rect, id.with(name), Sense::click());
            let on = chosen == Some(at);
            response
                .widget_info(|| WidgetInfo::selected(Role::ListItem, ui.is_enabled(), on, *name));
            let ink = if on { look.on_selection } else { look.text };
            if on {
                ui.painter().rect_filled(rect, 0.0, look.selection);
            }
            let cut = ctl::truncated(ui, name, Size::Small, rect.width() - 10.0, ink);
            let y = rect.center().y - cut.size().y / 2.0;
            ui.painter().galley(pos2(rect.left() + 5.0, y), cut, ink);
            if response.clicked() {
                picked = Some(*name);
            }
        }
    });
    picked
}

fn colours(ui: &mut Ui, view: &mut View<'_>, style: &TextRun, asks: &mut Vec<Ask>) {
    // The app's ink is a little clear and the picker's colours are not: compared as they are, the
    // window would give the words a colour as it opens.
    let own = view.look.text;
    let own = Color32::from(Hsva {
        a: 1.0,
        ..Hsva::from(own)
    });
    let now = (style.colour.as_deref().and_then(parse_text_colour))
        .map_or(own, |[r, g, b]| Color32::from_rgb(r, g, b));
    let held = ui.input(|i| i.pointer.any_down());
    let panels = &mut view.win.inspector.panels;
    if !held {
        panels.picked = None;
    }
    let mut picked = panels.picked.unwrap_or(now);
    let opaque = egui::color_picker::Alpha::Opaque;
    ui.spacing_mut().slider_width = 230.0;
    if egui::color_picker::color_picker_color32(ui, &mut picked, opaque) && picked != now {
        panels.picked = Some(picked);
        asks.push(Ask::Colour(format!(
            "#{:02x}{:02x}{:02x}",
            picked.r(),
            picked.g(),
            picked.b()
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_step_from_any_size_and_stop_at_the_ends() {
        assert_eq!(stepped(12.0, true), 13.0);
        assert_eq!(stepped(14.0, true), 18.0);
        assert_eq!(stepped(15.5, true), 18.0);
        assert_eq!(stepped(15.5, false), 14.0);
        assert_eq!(stepped(1.0, false), 1.0);
        assert_eq!(stepped(1000.0, true), 1000.0);
    }

    #[test]
    fn plus_is_bigger_with_and_without_shift() {
        let shift = Modifiers::COMMAND | Modifiers::SHIFT;
        assert_eq!(of_key(Key::Equals, CTRL), Some(Format::Bigger));
        assert_eq!(of_key(Key::Plus, shift), Some(Format::Bigger));
        assert_eq!(of_key(Key::Minus, CTRL), Some(Format::Smaller));
        assert_eq!(of_key(Key::C, CTRL), None);
        assert_eq!(of_key(Key::C, CTRL_ALT), Some(Format::CopyStyle));
        assert_eq!(of_key(Key::C, CTRL_ALT_SHIFT), Some(Format::ShowColours));
        assert_eq!(of_key(Key::Minus, Modifiers::NONE), None);
    }
}
