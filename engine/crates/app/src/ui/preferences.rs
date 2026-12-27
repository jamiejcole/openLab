// SPDX-License-Identifier: GPL-3.0-or-later

//! Preferences of this computer, for every workspace, in one window of the app's however many
//! workspaces are open, laid out as the macOS app's: a General tab (how long a workspace is left
//! alone before it is autosaved, how close repeated OSC messages are dropped, how much the show
//! log records) and an Audio tab (the device whose clock the show runs on and each output
//! device's buffer size). The engine keeps them in its machine settings; what is shown is what it
//! answered.

use crate::ui::theme::semibold;
use eframe::egui::{self, Align, Context, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use openlab_core::protocol::{Request, ResultData};

use super::controls::{self, Segment, Size};
use super::settings::{self, Machine, State};
use super::theme::Look;
use super::tool_window::{self, Frames, Tool, Which};
use super::window::{Do, View};
use crate::client::DocKey;
use crate::prefs::Launch;
use crate::strings::{self, settings as words};

/// The owner the window is drawn for: the app, not one of its workspaces.
const APP: u64 = u64::MAX;

/// The tab view's box: in from the window's sides and bottom, its top at the middle of the tabs.
const BOX_SIDE: f32 = 7.0;
const BOX_BOTTOM: f32 = 10.0;
const TABS_TOP: f32 = 5.0;
/// Where the tabs' pages start, from the window's top and left, and the room round a page.
const PAGE_TOP: f32 = 33.0;
const PAGE_LEFT: f32 = 9.0;
const INSET: f32 = 20.0;
/// The form's measures: the gap between rows and after the labels, the labels' column, where
/// help wraps, and the room between a control and its help.
const ROW_GAP: f32 = 14.0;
const LABEL_GAP: f32 = 10.0;
const LABEL_COLUMN: f32 = 110.0;
const HELP_WIDTH: f32 = 310.0;
const HELP_GAP: f32 = 4.0;
/// A number's field, and the room between it and its unit.
const NUMBER_WIDTH: f32 = 60.0;
const UNIT_GAP: f32 = 8.0;
/// The Audio tab: the device list's inset and row gap, and the width its help wraps at.
const LIST_INSET: f32 = 8.0;
const LIST_ROW_GAP: f32 = 8.0;
const LIST_HELP: f32 = 440.0;
/// A buffer size's pop-up: as wide as the macOS one, which fits its longest size.
const BUFFER_POPUP: f32 = 78.0;

/// The tabs, in the order shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    General,
    Audio,
}

/// The Preferences window: one for the app, whichever workspace window asked for it.
#[derive(Default)]
pub struct Shared {
    pub open: bool,
    /// The workspace window it was asked for in, and is drawn with (the first window, once that
    /// one closes). The engine is asked over the app's own connection: that window's show can be
    /// another computer's, and these settings are this one's.
    host: Option<DocKey>,
    /// What it shows and what is being typed in it.
    pub state: State,
    /// When the devices were last read, and whether an answer is awaited.
    read: Option<f64>,
    reading: bool,
    pub tab: Tab,
    /// This computer's launch choice and open-cue question, kept by the app: copied in before
    /// the window is drawn and taken back after it.
    pub own: Own,
    frames: Frames,
    front: bool,
}

/// The preferences the app keeps itself rather than the engine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Own {
    pub launch: Launch,
    /// Look for a newer version after each start.
    pub tell_updates: bool,
    pub ask_open_cue: bool,
    /// The keys that switch to another program are held in Show Mode.
    pub hold_keys: bool,
}

impl Shared {
    /// Preferences is asked for: it opens, or comes to the front if it is open.
    pub(super) fn open(&mut self, ctx: &Context, key: Option<DocKey>) {
        if !self.open {
            self.host = key;
        }
        self.open = true;
        self.front = true;
        ctx.request_repaint();
    }

    /// The workspace window that draws it, of those open (`first` is the first of them).
    pub(super) fn host(
        &self,
        open: impl Fn(DocKey) -> bool,
        first: Option<DocKey>,
    ) -> Option<DocKey> {
        self.host.filter(|h| open(*h)).or(first)
    }
}

pub(super) fn window(ctx: &Context, view: &mut View<'_>, shared: &mut Shared) {
    if !shared.open {
        shared.state = State::default();
        shared.read = None;
        return;
    }
    shared.host = Some(view.win.key);
    if shared.state.machine.is_none() {
        shared.state.machine = Some(Machine::default());
        ask(view, Request::Preferences, store);
        devices(view);
    }
    follow_devices(ctx, view, shared);
    let mut open = true;
    let which = Which::of(Tool::Preferences);
    let shown = tool_window::show_in(
        ctx,
        &mut shared.frames,
        APP,
        which,
        which.tool.spec(),
        words::PREFERENCES,
        view.win.below_go,
        &mut open,
        |ui| {
            let whole = settings::inside(ui);
            let own = &mut shared.own;
            contents(ui, view, &mut shared.state, &mut shared.tab, own, whole);
        },
    );
    // An app window: GO and the hotkeys do nothing in it, on the Mac as here.
    if shown.focused {
        view.win.front = Some(tool_window::Front::Keyless);
    }
    for _ in 0..shown.escapes {
        view.out.push(Do::Act(super::actions::Action::Panic));
    }
    shared.open = open;
    if std::mem::take(&mut shared.front) {
        settings::to_front(ctx, APP, which);
    }
}

/// A request whose answer the window keeps; a refusal is said in it.
fn ask(view: &mut View<'_>, request: Request, then: impl FnOnce(&mut State, ResultData) + 'static) {
    view.out.push(Do::AskApp(
        request,
        Box::new(move |app, _key, answer| {
            let state = &mut app.preferences.state;
            match answer {
                Ok(body) => {
                    if let Some(data) = body.data {
                        then(state, data);
                    }
                }
                Err(failure) => state.problem = Some(strings::failure(&failure)),
            }
        }),
    ));
}

/// A change of this machine's settings; the devices are asked for again after it.
fn tell(view: &mut View<'_>, request: Request) {
    ask(view, request, |_, _| {});
    devices(view);
}

fn devices(view: &mut View<'_>) {
    ask(view, Request::ListDevices, |state, data| {
        if let ResultData::Devices { devices, .. } = data {
            state.devices = Some(devices);
        }
    });
}

/// How often the devices are read again while the window is open: nothing tells the app of one that
/// was unplugged or came back but is not playing (PreferencesWindowController.swift:92).
const FOLLOW: f64 = 2.0;

fn follow_devices(ctx: &Context, view: &mut View<'_>, shared: &mut Shared) {
    let now = ctx.input(|i| i.time);
    let since = *shared.read.get_or_insert(now);
    if shared.reading || now - since < FOLLOW {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(FOLLOW));
        return;
    }
    shared.reading = true;
    shared.read = Some(now);
    // An engine away now is no refusal to tell of: it is asked again.
    view.out.push(Do::AskApp(
        Request::ListDevices,
        Box::new(|app, _key, answer| {
            app.preferences.reading = false;
            if let Ok(body) = answer
                && let Some(ResultData::Devices { devices, .. }) = body.data
            {
                app.preferences.state.devices = Some(devices);
            }
        }),
    ));
}

fn store(state: &mut State, data: ResultData) {
    if let ResultData::Preferences {
        autosave_interval,
        log_level,
        duplicate_osc_ms,
    } = data
        && let Some(machine) = state.machine.as_mut()
    {
        machine.values = Some((autosave_interval, log_level, duplicate_osc_ms));
    }
}

fn contents(
    ui: &mut Ui,
    view: &mut View<'_>,
    state: &mut State,
    tab: &mut Tab,
    own: &mut Own,
    whole: Rect,
) {
    let look = view.look;
    // The tab view's box, and its tabs over the middle of its top edge.
    let tabs = [
        Segment::text(words::PREFS_GENERAL),
        Segment::text(words::PREFS_AUDIO),
    ];
    let tab_h = Size::Regular.height();
    let boxed = Rect::from_min_max(
        pos2(
            whole.left() + BOX_SIDE,
            whole.top() + TABS_TOP + tab_h / 2.0,
        ),
        pos2(whole.right() - BOX_SIDE, whole.bottom() - BOX_BOTTOM),
    );
    let painter = ui.painter_at(whole);
    painter.rect_filled(boxed, 4, controls::tone(&look, 0.03));
    painter.rect_stroke(boxed, 4, Stroke::new(1.0, look.line), StrokeKind::Inside);
    let widths: f32 = tabs
        .iter()
        .map(|t| controls::segment_fit(ui, t, Size::Regular))
        .sum::<f32>()
        + 1.0;
    let bar = Rect::from_min_size(
        pos2(whole.center().x - widths / 2.0, whole.top() + TABS_TOP),
        vec2(widths, tab_h),
    );
    // The bar interrupts the box's line.
    painter.rect_filled(bar, 4, look.window);
    let mut bar_ui = settings::part(ui, bar, whole);
    let chosen = match tab {
        Tab::General => 0,
        Tab::Audio => 1,
    };
    match controls::segments(
        &mut bar_ui,
        "preferences tabs",
        &tabs,
        Some(chosen),
        Size::Regular,
        None,
    ) {
        Some(0) => *tab = Tab::General,
        Some(1) => *tab = Tab::Audio,
        _ => {}
    }
    let page = Rect::from_min_max(
        pos2(whole.left() + PAGE_LEFT, whole.top() + PAGE_TOP),
        pos2(whole.right() - PAGE_LEFT, boxed.bottom() - 1.0),
    );
    // A row may run past the help's width into the page's right margin, as the macOS form's
    // repeated-OSC row does.
    let room = Rect::from_min_max(page.min + vec2(INSET, INSET), page.max - vec2(2.0, INSET));
    let mut page_ui = settings::part(ui, room, whole);
    match tab {
        Tab::General => {
            egui::ScrollArea::vertical()
                .id_salt("preferences general")
                .auto_shrink(false)
                .show(&mut page_ui, |ui| general(ui, view, state, own));
        }
        Tab::Audio => audio(&mut page_ui, view, state, page.shrink(INSET)),
    }
}

/// A label of the form's label column, its right edge at the column's, on a control `height`
/// high.
fn form_label(ui: &mut Ui, look: &Look, left: f32, top: f32, text: &str, height: f32) {
    let width = settings::label_width(ui, text);
    let line = Size::Regular.line();
    let rect = Rect::from_min_size(
        pos2(left + LABEL_COLUMN - width, top + (height - line) / 2.0),
        vec2(width, line),
    );
    let mut cell = settings::part(ui, rect, ui.clip_rect());
    controls::label(
        &mut cell,
        text,
        controls::font(Size::Regular),
        look.label,
        None,
    );
}

/// Help under a control: small, in the secondary colour, wrapped at `width`. Its height.
fn help(
    ui: &mut Ui,
    look: &Look,
    left: f32,
    top: f32,
    text: &str,
    width: f32,
    colour: Option<egui::Color32>,
) -> f32 {
    let colour = colour.unwrap_or(look.label_dim);
    let galley = ui.painter().layout_job(help_job(text, width, colour));
    let rect = Rect::from_min_size(pos2(left, top), vec2(width, galley.size().y));
    let response = ui.interact(
        rect,
        egui::Id::unique(("preferences help", text)),
        Sense::hover(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    ui.painter().galley(rect.min, galley, colour);
    rect.height()
}

/// A field for a whole number, right-aligned, with its unit after it: the number once typing
/// ends with one in `range`; anything else is said.
#[allow(clippy::too_many_arguments)]
fn number(
    ui: &mut Ui,
    state: &mut State,
    look: &Look,
    at: egui::Pos2,
    name: &str,
    shown: u32,
    range: std::ops::RangeInclusive<u32>,
    unit: &str,
) -> Option<u32> {
    let height = Size::Regular.field_height();
    let rect = Rect::from_min_size(at, vec2(NUMBER_WIDTH, height));
    let mut cell = settings::part(ui, rect, ui.clip_rect());
    let typed = settings::field(
        &mut cell,
        state,
        name,
        &shown.to_string(),
        NUMBER_WIDTH,
        Align::Max,
    );
    let unit_at = pos2(
        rect.right() + UNIT_GAP,
        rect.top() + (height - Size::Regular.line()) / 2.0,
    );
    let width = settings::label_width(ui, unit);
    let mut cell = settings::part(
        ui,
        Rect::from_min_size(unit_at, vec2(width, Size::Regular.line())),
        ui.clip_rect(),
    );
    controls::label(
        &mut cell,
        unit,
        controls::font(Size::Regular),
        look.label,
        None,
    );
    let typed = typed?;
    match typed.trim().parse::<u32>() {
        Ok(value) if range.contains(&value) => Some(value),
        _ => {
            state.problem = Some(words::out_of_range(
                f64::from(*range.start()),
                f64::from(*range.end()),
            ));
            None
        }
    }
}

fn general(ui: &mut Ui, view: &mut View<'_>, state: &mut State, own: &mut Own) {
    let look = view.look;
    let left = ui.max_rect().left();
    let control = left + LABEL_COLUMN + LABEL_GAP;
    let mut y = ui.max_rect().top();
    let field_h = Size::Regular.field_height();

    // What happens at launch, and whether an open cue is asked about: this computer's, kept by
    // the app, so shown before the engine answers.
    let popup_h = Size::Regular.height();
    form_label(ui, &look, left, y, words::AT_LAUNCH, popup_h);
    let mut cell = settings::part(
        ui,
        Rect::from_min_size(pos2(control, y), vec2(HELP_WIDTH, popup_h)),
        ui.clip_rect(),
    );
    let (response, _) = controls::popup(
        &mut cell,
        words::launch(own.launch),
        Some(HELP_WIDTH),
        Size::Regular,
        false,
        |ui| {
            for choice in Launch::ALL {
                if controls::menu_choice(ui, choice == own.launch, words::launch(choice)).clicked()
                {
                    own.launch = choice;
                }
            }
        },
    );
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, true, words::AT_LAUNCH);
        info.current_text_value = Some(words::launch(own.launch).to_owned());
        info
    });
    y += popup_h + HELP_GAP;
    y += help(
        ui,
        &look,
        control,
        y,
        words::AT_LAUNCH_NOTE,
        HELP_WIDTH,
        None,
    );
    y += ROW_GAP;
    for (on, name, note) in [
        (
            &mut own.tell_updates,
            strings::updates::TELL,
            strings::updates::TELL_NOTE,
        ),
        (&mut own.hold_keys, words::HOLD_KEYS, words::HOLD_KEYS_NOTE),
        (
            &mut own.ask_open_cue,
            words::ASK_OPEN_CUE,
            words::ASK_OPEN_CUE_NOTE,
        ),
    ] {
        let line = Size::Regular.line();
        let mut cell = settings::part(
            ui,
            Rect::from_min_size(pos2(control, y), vec2(HELP_WIDTH, line)),
            ui.clip_rect(),
        );
        if controls::check(&mut cell, settings::tick_of(*on), name, Size::Regular).clicked() {
            *on = !*on;
        }
        y += line + HELP_GAP;
        y += help(ui, &look, control, y, note, HELP_WIDTH, None);
        y += ROW_GAP;
    }

    let values = state.machine.as_ref().and_then(|m| m.values);
    let Some((autosave, log_level, duplicate)) = values else {
        help(ui, &look, control, y, words::ASKING, HELP_WIDTH, None);
        return;
    };
    let mut change = (None, None, None);

    // Autosave after, its help and what was refused.
    form_label(ui, &look, left, y, words::AUTOSAVE_AFTER, field_h);
    change.0 = number(
        ui,
        state,
        &look,
        pos2(control, y),
        words::AUTOSAVE_AFTER,
        autosave,
        5..=600,
        words::SECONDS,
    );
    y += field_h + HELP_GAP;
    y += help(
        ui,
        &look,
        control,
        y,
        words::AUTOSAVE_NOTE,
        HELP_WIDTH,
        None,
    );
    if let Some(problem) = state.problem.clone() {
        y += HELP_GAP;
        y += help(ui, &look, control, y, &problem, HELP_WIDTH, Some(look.red));
    }
    y += ROW_GAP;

    // The repeated-OSC window: its label leads its field in the control column.
    let name_w = settings::label_width(ui, words::DUPLICATE_OSC);
    let line = Size::Regular.line();
    let mut cell = settings::part(
        ui,
        Rect::from_min_size(
            pos2(control, y + (field_h - line) / 2.0),
            vec2(name_w, line),
        ),
        ui.clip_rect(),
    );
    controls::label(
        &mut cell,
        words::DUPLICATE_OSC,
        controls::font(Size::Regular),
        look.label,
        None,
    );
    change.2 = number(
        ui,
        state,
        &look,
        pos2(control + name_w + UNIT_GAP, y),
        words::DUPLICATE_OSC,
        duplicate,
        0..=1000,
        words::MILLISECONDS,
    );
    y += field_h + HELP_GAP;
    y += help(
        ui,
        &look,
        control,
        y,
        words::DUPLICATE_NOTE,
        HELP_WIDTH,
        None,
    );
    y += ROW_GAP;

    // Log level.
    let popup_h = Size::Regular.height();
    form_label(ui, &look, left, y, words::LOG_LEVEL, popup_h);
    let mut cell = settings::part(
        ui,
        Rect::from_min_size(pos2(control, y), vec2(HELP_WIDTH, popup_h)),
        ui.clip_rect(),
    );
    let mut level = log_level;
    let (response, _) = controls::popup(
        &mut cell,
        words::log_level(level),
        Some(HELP_WIDTH),
        Size::Regular,
        false,
        |ui| {
            for value in 0..=3 {
                if controls::menu_choice(ui, value == level, words::log_level(value)).clicked() {
                    level = value;
                }
            }
        },
    );
    let _ = response;
    if level != log_level {
        change.1 = Some(level);
    }
    y += popup_h + HELP_GAP;
    y += help(
        ui,
        &look,
        control,
        y,
        words::LOG_LEVEL_NOTE,
        HELP_WIDTH,
        None,
    );

    let used = Rect::from_min_max(ui.max_rect().min, pos2(control + HELP_WIDTH, y));
    ui.allocate_rect(used, Sense::hover());
    if change != (None, None, None) {
        let request = Request::SetPreferences {
            autosave_interval: change.0,
            log_level: change.1,
            duplicate_osc_ms: change.2,
        };
        ask(view, request, store);
    }
}

fn audio(ui: &mut Ui, view: &mut View<'_>, state: &mut State, page: Rect) {
    let look = view.look;
    let left = page.left();
    let control = left + LABEL_COLUMN + LABEL_GAP;
    let mut y = page.top();
    let Some(devices) = state.devices.clone() else {
        help(ui, &look, control, y, words::ASKING, HELP_WIDTH, None);
        return;
    };

    // The clock device, its help, and that a change waits for a restart.
    let popup_h = Size::Regular.height();
    form_label(ui, &look, left, y, words::CLOCK_DEVICE, popup_h);
    let primary = devices.iter().find(|d| d.primary).map(|d| d.name.clone());
    let mut chosen = primary.clone();
    let mut cell = settings::part(
        ui,
        Rect::from_min_size(pos2(control, y), vec2(HELP_WIDTH, popup_h)),
        ui.clip_rect(),
    );
    controls::popup(
        &mut cell,
        primary.as_deref().unwrap_or(words::SYSTEM_DEFAULT),
        Some(HELP_WIDTH),
        Size::Regular,
        false,
        |ui| {
            if controls::menu_choice(ui, primary.is_none(), words::SYSTEM_DEFAULT).clicked() {
                chosen = None;
            }
            for device in &devices {
                let on = primary.as_ref() == Some(&device.name);
                if controls::menu_choice(ui, on, &device.name).clicked() {
                    chosen = Some(device.name.clone());
                }
            }
        },
    );
    if chosen != primary {
        tell(view, Request::SetOutputDevice { device: chosen });
        state.clock_restart = true;
    }
    y += popup_h + HELP_GAP;
    y += help(ui, &look, control, y, words::CLOCK_NOTE, HELP_WIDTH, None);
    if state.clock_restart {
        y += help(
            ui,
            &look,
            control,
            y,
            words::RESTART_FOR_CLOCK,
            HELP_WIDTH,
            Some(look.orange),
        );
    }
    y += ROW_GAP + 6.0;

    // The headers over the list: semibold, small, secondary.
    let header_h = Size::Small.line();
    let bold = semibold(Size::Small.font());
    let buffer_w = controls::text_width(ui, words::BUFFER_SIZE, Size::Small).ceil();
    for (x, w, text) in [
        (left, page.width() - buffer_w, words::OUTPUT_DEVICE),
        (page.right() - buffer_w, buffer_w, words::BUFFER_SIZE),
    ] {
        let mut cell = settings::part(
            ui,
            Rect::from_min_size(pos2(x, y), vec2(w, header_h)),
            ui.clip_rect(),
        );
        controls::label(&mut cell, text, bold.clone(), look.label_dim, None);
    }
    y += header_h + LIST_HELP_GAP;

    // Under the list: its help and what was refused.
    let help_w = LIST_HELP.min(page.width());
    let help_h = text_height(ui, words::BUFFER_NOTE, help_w);
    let problem = state.problem.clone();
    let problem_h = problem
        .as_deref()
        .map_or(0.0, |p| text_height(ui, p, help_w) + LIST_HELP_GAP);
    let list_bottom = (page.bottom() - help_h - problem_h - LIST_HELP_GAP).max(y + 80.0);
    let list = Rect::from_min_max(pos2(left, y), pos2(page.right(), list_bottom));
    device_list(ui, view, state, &look, list, &devices);
    let mut y = list.bottom() + LIST_HELP_GAP;
    y += help(ui, &look, left, y, words::BUFFER_NOTE, help_w, None);
    if let Some(problem) = problem {
        y += LIST_HELP_GAP;
        help(ui, &look, left, y, &problem, help_w, Some(look.red));
    }
}

/// The room between the parts of the Audio tab.
const LIST_HELP_GAP: f32 = 8.0;

fn text_height(ui: &Ui, text: &str, width: f32) -> f32 {
    let job = help_job(text, width, egui::Color32::WHITE);
    ui.painter().layout_job(job).size().y
}

/// A help text `width` wide. AppKit sets a wrapping small label's lines 14 points apart, a point
/// more than the font's own line (measured on the Mac's Preferences window).
fn help_job(text: &str, width: f32, colour: egui::Color32) -> egui::text::LayoutJob {
    let mut job =
        egui::text::LayoutJob::simple(text.to_owned(), controls::font(Size::Small), colour, width);
    if let Some(section) = job.sections.first_mut() {
        section.format.line_height = Some(Size::Small.line() + 1.0);
    }
    job
}

/// The output devices in a bordered list: each one's name over its outputs, and its buffer size
/// at the right.
fn device_list(
    ui: &mut Ui,
    view: &mut View<'_>,
    state: &mut State,
    look: &Look,
    list: Rect,
    devices: &[openlab_core::protocol::DeviceEntry],
) {
    let painter = ui.painter_at(list.expand(1.0));
    painter.rect_stroke(list, 0, Stroke::new(1.0, look.line), StrokeKind::Inside);
    let mut inner = settings::part(ui, list.shrink(1.0), list.shrink(1.0));
    egui::ScrollArea::vertical()
        .id_salt("preferences devices")
        .auto_shrink(false)
        .show(&mut inner, |ui| {
            let room = ui.max_rect().shrink(LIST_INSET);
            let mut y = room.top();
            if devices.is_empty() {
                y += help(
                    ui,
                    look,
                    room.left(),
                    y,
                    words::NO_OUTPUT_DEVICES,
                    room.width(),
                    None,
                );
            }
            let popup_h = Size::Regular.height();
            let popup_w = BUFFER_POPUP;
            for device in devices {
                let ui = &mut controls::keyed(ui, &device.name);
                let name_room = (room.width() - popup_w - 12.0).max(20.0);
                let line = Size::Regular.line();
                let mut cell = settings::part(
                    ui,
                    Rect::from_min_size(pos2(room.left(), y), vec2(name_room, line)),
                    ui.clip_rect(),
                );
                controls::label(
                    &mut cell,
                    &device.name,
                    controls::font(Size::Regular),
                    look.label,
                    Some(name_room),
                );
                let detail = words::device_detail(device.output_channels, device.primary);
                let mut cell = settings::part(
                    ui,
                    Rect::from_min_size(
                        pos2(room.left(), y + line + 1.0),
                        vec2(name_room, Size::Small.line()),
                    ),
                    ui.clip_rect(),
                );
                controls::label(
                    &mut cell,
                    &detail,
                    controls::font(Size::Small),
                    look.label_dim,
                    Some(name_room),
                );
                let row_h = line + 1.0 + Size::Small.line();
                let mut cell = settings::part(
                    ui,
                    Rect::from_min_size(
                        pos2(room.right() - popup_w, y + (row_h - popup_h) / 2.0),
                        vec2(popup_w, popup_h),
                    ),
                    ui.clip_rect(),
                );
                let now = device.buffer_frames;
                let mut sizes: Vec<u32> = words::BUFFER_SIZES.to_vec();
                if !sizes.contains(&now) {
                    sizes.push(now);
                }
                let mut picked = None;
                let name = words::buffer_of(&device.name);
                let (response, _) = controls::popup(
                    &mut cell,
                    &now.to_string(),
                    Some(popup_w),
                    Size::Regular,
                    false,
                    |ui| {
                        for size in &sizes {
                            if controls::menu_choice(ui, *size == now, size.to_string()).clicked() {
                                picked = Some(*size);
                            }
                        }
                    },
                );
                response.widget_info(|| {
                    let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &name);
                    info.current_text_value = Some(now.to_string());
                    info
                });
                if let Some(frames) = picked.filter(|f| *f != now) {
                    state.problem = None;
                    tell(
                        view,
                        Request::SetBufferSize {
                            device: device.name.clone(),
                            frames,
                        },
                    );
                }
                y += row_h.max(popup_h) + LIST_ROW_GAP;
            }
            let used = Rect::from_min_max(room.min, pos2(room.right(), y));
            ui.allocate_rect(used, Sense::hover());
        });
}
