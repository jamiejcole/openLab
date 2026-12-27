// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace Settings: one file per page. A page draws from the workspace's settings and pushes
//! [`Do::Settings`]; Show Mode does not lock it. What a page asks the engine for (devices, where
//! patches play, the OSC port's state, displays) is kept in [`State`] until the page is opened
//! again.
//!
//! [`Do::Settings`]: super::window::Do::Settings

mod audio;
mod audition;
mod collaboration;
mod drafts;
mod general;
mod inputs;
mod keys;
mod midi;
mod midi_controls;
mod network;
mod osc;
mod osc_controls;
mod patch_editor;
mod patch_routing;
mod resize_stage;
mod route_dialog;
mod stage_canvas;
mod stage_editor;
mod stage_table;
mod stage_tools;
mod stage_warp;
mod templates;
pub mod transfer;
pub(super) mod video;
mod warp_tools;

use eframe::egui::{
    self, Id, Pos2, Rect, Response, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
    UiBuilder, WidgetInfo, pos2, vec2,
};
use openlab_core::protocol::{
    DeviceEntry, OutputState, PatchMappingEntry, Request, ResultData, RouteEntry, StageEntry,
    WireWarning,
};
use openlab_core::stage_link::Display;
use openlab_core::{Command, OscControlAction, PatchId, StageId, TransportKey};

pub(crate) use general::{open_in_its_app, reveal};
pub(crate) use keys::{answered as key_answered, record as record_key};
pub(crate) use stage_editor::take_canvas_keys;

use self::drafts::Drafts;
use super::App;
use super::controls::{self, Button, Segment};
use super::questions::{self, Kind, Reply};
use super::stand_back::Asks;
use super::tool_window::{self, Tool, Which};
use super::window::{Do, View};
use crate::client::Answer;
use crate::strings::{self, settings as words};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    General,
    /// Copying media, saving and backups.
    Files,
    /// How the cue list, a cart and the active cues are drawn.
    Display,
    Keys,
    OscControls,
    MidiControls,
    Templates,
    /// The workspace templates: a line, and the button that manages them.
    SavedTemplates,
    Audio,
    AudioInputs,
    Video,
    VideoOutputs,
    VideoDevices,
    MidiOutputs,
    Network,
    Osc,
    Collaboration,
    Audition,
}

impl Page {
    /// Every page, in the macOS app's order.
    pub const ALL: [Self; 18] = [
        Self::General,
        Self::Files,
        Self::Display,
        Self::Keys,
        Self::OscControls,
        Self::MidiControls,
        Self::Templates,
        Self::SavedTemplates,
        Self::Audio,
        Self::AudioInputs,
        Self::Video,
        Self::VideoOutputs,
        Self::VideoDevices,
        Self::MidiOutputs,
        Self::Network,
        Self::Osc,
        Self::Collaboration,
        Self::Audition,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::General => strings::PAGE_GENERAL,
            Self::Files => words::PAGE_FILES,
            Self::Display => words::PAGE_DISPLAY,
            Self::Keys => words::PAGE_KEYS,
            Self::OscControls => words::PAGE_OSC_CONTROLS,
            Self::Templates => words::PAGE_TEMPLATES,
            Self::SavedTemplates => strings::templates::PAGE,
            Self::Audio => words::PAGE_AUDIO,
            Self::AudioInputs => words::PAGE_AUDIO_INPUTS,
            Self::Video => words::PAGE_VIDEO,
            Self::VideoOutputs => words::PAGE_VIDEO_OUTPUTS,
            Self::VideoDevices => words::PAGE_VIDEO_DEVICES,
            Self::Network => words::PAGE_NETWORK,
            Self::Osc => words::PAGE_OSC,
            Self::Collaboration => strings::collab::PAGE,
            Self::MidiControls => words::PAGE_MIDI_CONTROLS,
            Self::MidiOutputs => words::PAGE_MIDI_OUTPUTS,
            Self::Audition => words::PAGE_AUDITION,
        }
    }

    /// Whether the whole page is about the computer the show is on: another one is only told that.
    pub fn is_the_computers(self) -> bool {
        matches!(
            self,
            Self::SavedTemplates | Self::VideoDevices | Self::Osc | Self::Collaboration
        )
    }

    /// The category it is listed under.
    pub fn category(self) -> Category {
        match self {
            Self::General | Self::Files | Self::Display => Category::General,
            Self::Keys | Self::OscControls | Self::MidiControls => Category::Controls,
            Self::Templates | Self::SavedTemplates => Category::Templates,
            Self::Audio | Self::AudioInputs => Category::Audio,
            Self::Video | Self::VideoOutputs | Self::VideoDevices => Category::Video,
            Self::MidiOutputs => Category::Midi,
            Self::Network | Self::Osc => Category::Network,
            Self::Collaboration => Category::Collaboration,
            Self::Audition => Category::Audition,
        }
    }
}

/// The list down the left of the window: each category shows its pages, the first when it is
/// chosen, in a bar over them when there are several.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    General,
    Controls,
    Templates,
    Audio,
    Video,
    Midi,
    Network,
    Collaboration,
    Audition,
}

impl Category {
    pub const ALL: [Self; 9] = [
        Self::General,
        Self::Controls,
        Self::Templates,
        Self::Audio,
        Self::Video,
        Self::Midi,
        Self::Network,
        Self::Collaboration,
        Self::Audition,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::General => words::GROUP_GENERAL,
            Self::Controls => words::GROUP_CONTROLS,
            Self::Templates => words::GROUP_TEMPLATES,
            Self::Audio => words::GROUP_AUDIO,
            Self::Video => words::GROUP_VIDEO,
            Self::Midi => words::GROUP_MIDI,
            Self::Network => words::GROUP_NETWORK,
            Self::Collaboration => strings::collab::PAGE,
            Self::Audition => words::GROUP_AUDITION,
        }
    }

    pub fn pages(self) -> Vec<Page> {
        Page::ALL
            .into_iter()
            .filter(|p| p.category() == self)
            .collect()
    }
}

/// What a reading of the adapter list answers.
type Adapters = std::io::Result<Vec<openlab_adapters::Adapter>>;

/// Starts reading this computer's network adapters, unless a reading is under way: the system
/// may be slow to answer, and the window must go on drawing.
fn read_adapters(state: &mut State) {
    if state.adapters_reading.is_some() {
        return;
    }
    let (send, receive) = std::sync::mpsc::channel();
    let started = std::thread::Builder::new()
        .name("network adapters".into())
        .spawn(move || {
            // The page may be gone by the time they are known: nobody to tell is fine.
            let _ = send.send(openlab_adapters::adapters());
        });
    state.adapters_reading = started.is_ok().then_some(receive);
}

/// Takes a finished reading of the adapters. One that failed keeps what was known.
fn take_adapters(ui: &eframe::egui::Ui, state: &mut State) {
    use std::sync::mpsc::TryRecvError;
    let Some(reading) = &state.adapters_reading else {
        return;
    };
    match reading.try_recv() {
        Ok(found) => {
            if let Ok(found) = found {
                state.adapters = Some(found);
            }
            state.adapters_reading = None;
        }
        Err(TryRecvError::Empty) => {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        Err(TryRecvError::Disconnected) => state.adapters_reading = None,
    }
}

/// What the settings window remembers between frames.
#[derive(Default)]
pub struct State {
    /// The page whose answers were last asked for: they are asked again when another is shown.
    asked: Option<Page>,
    /// They are asked for again on the same page, whose line stays.
    stale: bool,
    /// How many of them are on their way.
    asking: u32,
    /// The three seconds in which another computer's show was last asked where it plays: it does
    /// not say so by itself.
    asked_at: Option<u64>,
    /// Another computer's show could not be edited when this was last drawn.
    locked: bool,
    /// What is being typed in its fields, until typing ends.
    draft: Drafts,
    /// What is typed in the patch editor, apart from the settings window's: entering Show Mode
    /// ends the one and leaves the other.
    patch_draft: Drafts,
    /// The next key pressed becomes this action's key.
    pub capture: Option<TransportKey>,
    /// Why the key last pressed for an action was not taken: said under the action's name until an
    /// edit is taken, or its next wait ends with no key.
    pub(crate) key_refusal: Option<(TransportKey, String)>,
    /// The next OSC message's address becomes this action's.
    pub osc_capture: Option<OscControlAction>,
    /// A passcode just added, brought into view once the table has it.
    osc_added: Option<String>,
    /// The patch editor is open on this patch.
    pub patch: Option<PatchId>,
    patch_tab: patch_editor::Tab,
    /// The output whose row has the keys in the patch editor: drawn also when scrolled out of view.
    patch_row: Option<openlab_core::PatchPlace>,
    /// The patch editor's chosen box on its board, and the one being typed in.
    patch_selected: Option<(u32, u32)>,
    patch_typing: Option<(u32, u32)>,
    /// The patch the editor was last brought to the front for: a newly opened editor comes in
    /// front of the settings window whose Edit button opened it, as the macOS app shows it.
    patch_fronted: Option<PatchId>,
    /// The open stage editors, one a stage, the one opened last at the end.
    editors: Vec<stage_editor::Editor>,
    /// The dialog that edits an output route, while it is up.
    pub(in crate::ui) route_dialog: Option<route_dialog::Dialog>,
    /// The question whether to delete a stage cues are on, while it is up.
    pub(in crate::ui) deleting: Option<(StageId, Kind)>,
    /// This window was closed with something typed in it: it is drawn once more, for that to be
    /// kept.
    closing: Option<Which>,
    /// A close, quit or Show Mode waits for what is typed: each window ends the typing in its
    /// field as it is next drawn. False: the settings window's own only, as entering Show Mode
    /// leaves the editors' as typed.
    end_asked: Option<bool>,
    template: Option<&'static str>,
    /// The Cue Templates page's tab.
    template_tab: crate::ui::inspector::Tab,
    pub devices: Option<Vec<DeviceEntry>>,
    pub mappings: Option<Vec<PatchMappingEntry>>,
    /// What the two above follow, as it was when they were last asked for.
    followed: Option<Followed>,
    pub osc_state: Option<OscState>,
    /// This computer's network adapters, once read; and the read under way, off this thread.
    adapters: Option<Vec<openlab_adapters::Adapter>>,
    adapters_reading: Option<std::sync::mpsc::Receiver<Adapters>>,
    pub displays: Option<Vec<Display>>,
    pub route_displays: Option<(Vec<RouteEntry>, Vec<StageEntry>)>,
    /// The size of the show's backups folder in bytes, once read; and the read under way, off
    /// this thread, since a folder of thousands of backups on a slow disk takes a while.
    pub(super) backups_size: Option<u64>,
    pub(super) backups_reading: Option<std::sync::mpsc::Receiver<u64>>,
    /// The MIDI patches as last drawn: what was said of them goes when one changes.
    midi_shown: Vec<openlab_core::MidiPatch>,
    /// The stage or route whose row on the Video pages is selected.
    video_row: Option<uuid::Uuid>,
    /// An empty stage just added, whose editor opens once the engine has it.
    stage_added: Option<StageId>,
    /// What went wrong with the last request of the page.
    pub problem: Option<String>,
    /// What it said when this frame began.
    problem_before: Option<String>,
    /// The open cue's (0) or close cue's (1) box ticked with no cue named yet: its field waits
    /// for a number, and nothing is stored until one is given. One at a time: the field that
    /// waits has the keys.
    start_waiting: Option<usize>,
    /// The field of a box just ticked takes the keys on its next drawing.
    start_focus: Option<usize>,
    pub import: Option<transfer::Import>,
    /// This computer's other open workspaces, which Import can take settings from.
    pub(crate) others: Vec<(crate::client::DocKey, String)>,
    /// A settings file being read or written.
    pub job: Option<transfer::Job>,
    /// The window is to be brought to the front when next drawn.
    front: bool,
    /// Another clock device was chosen: it is used once openLab starts again.
    pub clock_restart: bool,
    /// This computer's preferences, as the engine answered.
    pub machine: Option<Machine>,
    /// Find Missing Files is open.
    pub missing: Option<crate::ui::missing_files::State>,
    /// A file of another computer's show is being chosen, and what was asked for that so far.
    pub show_files: Option<crate::ui::show_files::State>,
    pub show_files_asked: u64,
    pub overrides_open: bool,
    /// What the Override Controls switches were clicked to and no status says yet.
    pub(super) overrides_asked: super::show_tools::Asked,
    /// Why the engine gives no answer about who may join (it was started without that).
    collab_unavailable: Option<String>,
    /// What was asked with the page's boxes, the two above the computers and each computer's rights,
    /// and is not known to be in what is shown yet.
    collab_asked: collaboration::Asked,
    /// The last refusal on that page.
    collab_refused: Option<collaboration::Refused>,
}

/// Which OSC the engine holds back, by where it comes from, for every open workspace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkInput {
    pub external_off: bool,
    pub local_off: bool,
}

impl NetworkInput {
    pub fn of(store: &crate::store::Store) -> Self {
        store
            .status
            .as_ref()
            .map(|s| Self {
                external_off: s.network_external_input_disabled,
                local_off: s.network_local_input_disabled,
            })
            .unwrap_or_default()
    }

    /// Nothing is heard, whoever sends it.
    pub fn hears_nothing(self) -> bool {
        self.external_off && self.local_off
    }

    /// A few words for each kind that is off.
    pub fn phrases(self) -> [Option<&'static str>; 2] {
        [
            self.external_off
                .then_some(crate::strings::EXTERNAL_INPUT_OFF),
            self.local_off.then_some(crate::strings::LOCAL_INPUT_OFF),
        ]
    }

    /// A sentence on what is held back.
    pub fn sentence(self) -> Option<&'static str> {
        match (self.external_off, self.local_off) {
            (true, true) => Some(crate::strings::ALL_INPUT_OFF_LONG),
            (true, false) => Some(crate::strings::EXTERNAL_INPUT_OFF_LONG),
            (false, true) => Some(crate::strings::LOCAL_INPUT_OFF_LONG),
            (false, false) => None,
        }
    }
}

/// The app preferences this computer keeps: autosave interval, log level, repeated-OSC window.
#[derive(Default)]
pub struct Machine {
    pub values: Option<(u32, u8, u32)>,
}

/// The OSC port as the engine has it open, or why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OscState {
    /// False when the engine runs no OSC: every field below is then unknown.
    pub running: bool,
    pub port: u16,
    pub open: bool,
    pub error: Option<String>,
    /// The plain-text port beside it, when the engine has one for the workspace.
    pub text: Option<openlab_core::protocol::OscTextState>,
}

impl State {
    /// Esc: what was typed and a key or address being waited for are dropped.
    pub fn cancel(&mut self) {
        self.draft.clear();
        self.patch_draft.clear();
        self.patch_typing = None;
        self.end_capture();
    }

    /// The type whose template the Cue Templates page shows, once one is picked.
    pub fn template(&self) -> Option<&'static str> {
        self.template
    }

    /// The Cue Templates page is to show this type's.
    pub fn pick_template(&mut self, kind: &'static str) {
        self.template = Some(kind);
    }

    /// The wait for a key ends with none pressed; what was said of the last one is done with.
    fn end_capture(&mut self) {
        if let Some(key) = self.capture.take() {
            self.key_refusal.take_if(|(of, _)| *of == key);
        }
    }

    /// Says something at the window's foot, as a refusal is said.
    pub fn say(&mut self, text: String) {
        self.problem = Some(text);
    }

    /// An edit was sent: what was said before it no longer applies. Something said in the same
    /// frame is newer than that and stays.
    pub fn edited(&mut self) {
        if self.problem == self.problem_before {
            self.problem = None;
        }
    }

    /// Puts the patch editor's typing where the fields write, and back.
    fn swap_patch_draft(&mut self) {
        std::mem::swap(&mut self.draft, &mut self.patch_draft);
    }

    /// Whether a window of it that was closed goes now. With something typed it stays for one
    /// more drawing, in which its field ends the typing and what was typed is kept.
    fn goes(&mut self, which: Which) -> bool {
        if self.closing.take() == Some(which) || !self.typing() {
            return true;
        }
        self.closing = Some(which);
        false
    }

    /// Takes the keys from the field typed in, in the last drawing of a window that was closed,
    /// or when what is typed is waited for.
    fn end_typing(&self, ui: &Ui, which: Which) {
        let asked = |editors| editors || which.tool == Tool::Settings;
        if (self.closing == Some(which) || self.end_asked.is_some_and(asked))
            && let Some(field) = ui.ctx().memory(|m| m.focused())
        {
            ui.ctx().memory_mut(|m| m.surrender_focus(field));
        }
    }

    /// Asks the windows with something typed to end it as they are next drawn, as Return in the
    /// field would. False when nothing is typed.
    pub(super) fn ask_end(&mut self, editors: bool) -> bool {
        // Only what will be ended counts, or it would be waited for again.
        let in_editors =
            !self.patch_draft.is_empty() || self.editors.iter().any(|e| !e.draft.is_empty());
        if self.draft.is_empty() && !(editors && in_editors) {
            return false;
        }
        self.end_asked = Some(editors);
        self.problem = None;
        for editor in &mut self.editors {
            editor.message.clear();
        }
        true
    }

    /// The windows have been drawn since [`Self::ask_end`]. True when what was typed in one was
    /// refused: it says why, and is brought to the front.
    pub(super) fn ended(&mut self) -> bool {
        let Some(editors) = self.end_asked.take() else {
            return false;
        };
        // A draft whose field was not drawn goes, so it cannot be waited for again.
        self.draft.clear();
        if editors {
            self.patch_draft.clear();
            self.patch_typing = None;
        }
        let mut refused = self.problem.is_some();
        self.front |= refused;
        for editor in &mut self.editors {
            if editors {
                editor.draft.clear();
            }
            if !editor.message.is_empty() {
                editor.front = true;
                refused = true;
            }
        }
        refused
    }

    /// Whether text is being typed in one of its fields.
    pub fn typing(&self) -> bool {
        !self.draft.is_empty() || !self.patch_draft.is_empty()
    }

    /// Nothing is waited for any more: the fields keep the keys.
    pub(super) fn forget_end(&mut self) {
        self.end_asked = None;
    }

    /// What was said on the page goes, as it is asked for anew.
    fn clear_line(&mut self) {
        self.problem = None;
        self.key_refusal = None;
    }

    /// The page's answers are asked for again when it is next drawn. What was said there stays: a
    /// refusal is often why.
    pub fn refresh(&mut self) {
        self.stale = true;
    }

    /// Whether what is asked for page `page` is to be asked for now.
    fn asks(&mut self, page: Page) -> bool {
        let stale = std::mem::take(&mut self.stale);
        let new = self.asked != Some(page);
        if new {
            self.asked = Some(page);
            self.clear_line();
        }
        new || stale
    }

    /// Opens the patch's editor, or brings it to the front. The settings window stays as it is.
    pub fn open_patch(&mut self, patch: PatchId) {
        self.patch = Some(patch);
        self.patch_fronted = None;
    }

    /// Opens the stage's editor, or brings the one it has to the front.
    pub fn open_stage(&mut self, stage: StageId) {
        match self.editors.iter().position(|e| e.stage == stage) {
            Some(at) => {
                let mut editor = self.editors.remove(at);
                editor.front = true;
                self.editors.push(editor);
            }
            None => self.editors.push(stage_editor::Editor::new(stage)),
        }
    }

    /// The stages whose editors are open, the one opened last at the end.
    pub fn open_stages(&self) -> Vec<StageId> {
        self.editors.iter().map(|e| e.stage).collect()
    }

    /// A stage's canvas has the keys: while windows share one input, the arrows and letters are
    /// its own and not the list's.
    pub fn canvas_has_keys(&self, ctx: &egui::Context) -> bool {
        let focused = ctx.memory(|m| m.focused());
        !super::controls::keys_elsewhere(ctx)
            && focused.is_some()
            && self.editors.iter().any(|e| e.canvas == focused)
    }

    fn editor_mut(&mut self, stage: StageId) -> Option<&mut stage_editor::Editor> {
        self.editors.iter_mut().find(|e| e.stage == stage)
    }

    /// A stage editor's size dialog is up.
    pub(in crate::ui) fn resizes_stage(&self) -> bool {
        self.editors.iter().any(|e| e.resize.is_some())
    }

    /// An undo or redo was sent.
    pub fn undone(&mut self) {
        for editor in &mut self.editors {
            editor.undone();
        }
    }

    /// Something stands over the window and takes its Return and its clicks.
    fn covered(&self) -> bool {
        self.import.is_some() || self.route_dialog.is_some() || self.deleting.is_some()
    }

    /// Workspace Settings is asked for: it opens, or comes to the front if it is open. It is
    /// never closed this way, as the macOS app's command only shows its window.
    pub fn open_in_front(&mut self, open: &mut bool) {
        *open = true;
        self.front = true;
    }
}

/// Brings a tool window of `owner` to the front, whether it is a window of its own or drawn in
/// its workspace window.
pub(crate) fn to_front(ctx: &egui::Context, owner: u64, which: Which) {
    tool_window::front(ctx, owner, which);
    if ctx.embed_viewports() {
        let id = Id::unique(("tool window", owner, which));
        ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, id));
    }
}

/// What changes where the patches play: the devices' states, the warnings about them and the
/// patches themselves. `outputs` are the names of those playing that the list of devices lacks, with
/// the second they were looked for: the engine lists a device a little after it is back.
#[derive(Clone, PartialEq)]
struct Followed {
    outputs: Vec<(String, OutputState, u32)>,
    warnings: Vec<WireWarning>,
    /// Each patch, its name and its count of outputs, all that where it plays goes by: a level
    /// that moves is no reason to read them.
    patches: Vec<(PatchId, String, usize)>,
    unlisted: Option<u64>,
}

/// Reads the devices and where the patches play again when either may have changed, while they are
/// shown (WorkspaceSettingsWindowController.swift:262-275, PatchEditorWindowController.swift:131-154).
fn follow_devices(ctx: &egui::Context, view: &mut View<'_>) {
    let settings = &view.win.settings;
    let page = view.win.settings_open && view.win.settings_page == Page::Audio;
    if settings.asked.is_none() || !page && settings.patch.is_none() || !view.bound {
        view.win.settings.followed = None;
        return;
    }
    let store = &view.doc.store;
    let outputs = store.status.as_ref().map_or(&[][..], |s| &s.outputs);
    let listed = settings.devices.as_deref();
    let missing = listed.is_some_and(|listed| {
        let up = outputs.iter().filter(|o| o.state == OutputState::Up);
        up.into_iter()
            .any(|o| !listed.iter().any(|d| d.name == o.name))
    });
    let unlisted = missing.then(|| ctx.input(|i| i.time) as u64);
    let states = || outputs.iter().map(|o| (&o.name, o.state, o.channels));
    let patches = || {
        let all = store.workspace().patches.iter();
        all.map(|p| (p.id, &p.name, p.outputs.len()))
    };
    let same = settings.followed.as_ref().is_some_and(|was| {
        (was.outputs.iter().map(|(n, s, c)| (n, *s, *c))).eq(states())
            && was.warnings == store.warnings
            && (was.patches.iter().map(|(id, n, c)| (*id, n, *c))).eq(patches())
            && was.unlisted == unlisted
    });
    if same {
        return;
    }
    let first = settings.followed.is_none();
    view.win.settings.followed = Some(Followed {
        outputs: states().map(|(n, s, c)| (n.clone(), s, c)).collect(),
        warnings: store.warnings.clone(),
        patches: patches().map(|(id, n, c)| (id, n.clone(), c)).collect(),
        unlisted,
    });
    // The page asked for them itself as it was shown.
    if !first {
        devices(view);
        mappings(view);
    }
}

/// Asks another computer's show now and then where its patches and routes are, while that shows.
fn follow_elsewhere(ctx: &egui::Context, view: &mut View<'_>) {
    let settings = &view.win.settings;
    let page = view.win.settings_open.then_some(view.win.settings_page);
    let patches = page == Some(Page::Audio) || settings.patch.is_some();
    let routes =
        matches!(page, Some(Page::Video | Page::VideoOutputs)) || !settings.editors.is_empty();
    if !view.doc.is_remote() || !(patches || routes) || !view.bound {
        view.win.settings.asked_at = None;
        return;
    }
    let now = Some((ctx.input(|i| i.time) / 3.0) as u64);
    // An answer that takes long is waited for, not asked for again.
    if settings.asking > 0 || settings.asked_at == now || view.doc.link_down() {
        return;
    }
    view.win.settings.asked_at = now;
    ctx.request_repaint_after(std::time::Duration::from_secs(3));
    if patches {
        mappings(view);
    }
    if routes {
        route_displays(view);
    }
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    follow_devices(ctx, view);
    follow_elsewhere(ctx, view);
    let locked = view.doc.is_remote() && view.doc.edit_refusal().is_some();
    if std::mem::replace(&mut view.win.settings.locked, locked) && !locked {
        // What was refused for that is no longer so, and what the pages show may be old.
        view.win.settings.problem = None;
        view.win.settings.refresh();
    }
    view.win.settings.problem_before = view.win.settings.problem.clone();
    // A wait for an OSC address swallows the next message the workspace gets, so it never
    // outlasts the page that asked for it.
    let capturing = view.win.settings_open && view.win.settings_page == Page::OscControls;
    if !capturing && view.win.settings.osc_capture.take().is_some() {
        view.out.push(Do::OscCapture(false));
    }
    if !view.win.settings_open {
        view.win.settings.capture = None;
        // The dialogs go with the settings window; the patch and stage editors stand without it.
        view.win.settings.import = None;
        transfer::poll(ctx, view);
        view.win.settings.route_dialog = None;
        view.win.settings.deleting = None;
        if view.win.settings.patch.is_none() {
            view.win.settings.asked = None;
        } else if view.win.settings.asks(Page::Audio) {
            ask_for(view, Page::Audio);
        }
        patch_editor::window(ctx, view);
        stage_editor::window(ctx, view);
        return;
    }
    let mut open = true;
    let title = words::settings_title(view.doc.name());
    let which = Which::of(Tool::Settings);
    let last = view.win.settings.closing == Some(which);
    tool_window::show(ctx, view, which, &title, &mut open, |ui, view| {
        view.win.settings.end_typing(ui, which);
        let whole = inside(ui);
        if frame(ui, view, whole) {
            view.win.settings_open = false;
        }
    });
    // Under a sheet the window does not close, as on the Mac.
    let sheet = view.win.settings.import.is_some();
    view.win.settings_open &= open || sheet;
    if last || !view.win.settings_open {
        view.win.settings_open = !view.win.settings.goes(which);
    }
    if std::mem::take(&mut view.win.settings.front) {
        to_front(ctx, view.win.key.0, which);
    }
    patch_editor::window(ctx, view);
    stage_editor::window(ctx, view);
    route_dialog::window(ctx, view);
    transfer::poll(ctx, view);
}

/// The window's whole inside, under its title bar: the macOS app lays its window out from its
/// edges, where egui gives the room inside a margin.
pub(crate) fn inside(ui: &mut Ui) -> Rect {
    let margin = if ui.ctx().embed_viewports() {
        f32::from(ui.style().spacing.window_margin.left)
    } else {
        // `CentralPanel`'s own.
        8.0
    };
    let room = ui.max_rect();
    // The window keeps the size it was given: nothing is laid out past its room.
    ui.allocate_rect(room, Sense::hover());
    room.expand(margin)
}

/// A part of the window to lay out in, drawn over the rest of it.
pub(crate) fn part(ui: &mut Ui, rect: Rect, clip: Rect) -> Ui {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_clip_rect(rect.intersect(clip));
    child
}

/// The window's room round its parts, and the parts' sizes: the macOS app's.
const EDGE: f32 = 12.0;
const LIST_WIDTH: f32 = 130.0;
const LIST_ROW: f32 = 24.0;
const GAP: f32 = 8.0;
const BOTTOM_ROW: f32 = 32.0;
const BOTTOM_GAP: f32 = 10.0;
/// How far inside its part a page is laid out.
pub(crate) const PAGE_INSET: f32 = 16.0;

/// The category list, the page bar and the page, and Import, Export, the message and Done
/// under them. True when Done was pressed.
fn frame(ui: &mut Ui, view: &mut View<'_>, whole: Rect) -> bool {
    // Taken before the page draws: the Return that ends typing in a field takes the keys from it
    // in this frame, and must not press Done as well.
    let typing = ui.ctx().memory(|m| m.focused().is_some()) || view.win.settings.typing();
    let bottom = Rect::from_min_max(
        pos2(whole.left() + EDGE, whole.bottom() - EDGE - BOTTOM_ROW),
        pos2(whole.right() - EDGE, whole.bottom() - EDGE),
    );
    let list = Rect::from_min_max(
        pos2(whole.left() + EDGE, whole.top() + EDGE),
        pos2(whole.left() + EDGE + LIST_WIDTH, bottom.top() - BOTTOM_GAP),
    );
    categories(ui, view, list);
    let pages = Rect::from_min_max(
        pos2(list.right() + GAP, list.top()),
        pos2(whole.right() - EDGE, list.bottom()),
    );
    let page = view.win.settings_page;
    let siblings = page.category().pages();
    let mut top = pages.top();
    if siblings.len() > 1 {
        let parts: Vec<Segment<'_>> = siblings.iter().map(|p| Segment::text(p.name())).collect();
        let chosen = siblings.iter().position(|p| *p == page);
        let bar = Rect::from_min_size(
            pages.min,
            vec2(pages.width(), controls::Size::Regular.height()),
        );
        let mut bar_ui = part(ui, bar, whole);
        let clicked = controls::segments_filling(
            &mut bar_ui,
            "settings pages",
            &parts,
            chosen,
            controls::Size::Regular,
            pages.width(),
        );
        if let Some(page) = clicked.and_then(|i| siblings.get(i)) {
            view.win.settings_page = *page;
        }
        top = bar.bottom() + GAP;
    }
    if view.win.settings.asks(view.win.settings_page) {
        ask_for(view, view.win.settings_page);
    }
    let holder = Rect::from_min_max(pos2(pages.left(), top), pages.max);
    let content = holder.shrink(PAGE_INSET);
    let mut page_ui = part(ui, content, whole);
    // A page fits the window at its least size; one that does not scrolls.
    ScrollArea::vertical()
        .id_salt(("settings page", view.win.settings_page))
        .auto_shrink(false)
        .show(&mut page_ui, |ui| {
            // Inside what scrolls, so that it still does.
            let theirs = view.doc.is_remote() && view.win.settings_page.is_the_computers();
            if theirs || view.doc.edit_refusal().is_some() {
                ui.disable();
            }
            show(ui, view);
        });
    let done = bottom_row(ui, view, bottom, whole, typing);
    if view.win.settings.import.is_some() {
        transfer::sheet(ui, view, whole);
    }
    if view.win.settings.deleting.is_some() {
        crate::ui::spoken::blocker(ui, Asks::DeleteStage, whole);
    }
    if view.win.settings.route_dialog.is_some() {
        // Under what stands over the window: a press on it brings the dialog to the front.
        let behind = crate::ui::spoken::blocker(ui, Asks::Route, whole);
        if behind.is_pointer_button_down_on() {
            to_front(ui.ctx(), view.win.key.0, Which::of(Tool::RouteEditor));
        }
    }
    if let Some((stage, question)) = view.win.settings.deleting.take() {
        match questions::sheet(ui.ctx(), Asks::DeleteStage, whole, &question) {
            None => view.win.settings.deleting = Some((stage, question)),
            Some(Reply::Yes) => set(view, Command::RemoveStage { id: stage }),
            Some(_) => {}
        }
    }
    done
}

/// The categories, one a row, the chosen one's row in the selection colour.
fn categories(ui: &mut Ui, view: &mut View<'_>, list: Rect) {
    let look = view.look;
    let painter = ui.painter().clone();
    painter.rect_stroke(list, 0, Stroke::new(1.0, look.line), StrokeKind::Inside);
    let chosen = view.win.settings_page.category();
    let id = ui.make_persistent_id("settings categories");
    for (i, category) in Category::ALL.into_iter().enumerate() {
        let row = Rect::from_min_size(
            pos2(list.left() + 1.0, list.top() + 1.0 + LIST_ROW * i as f32),
            vec2(list.width() - 2.0, LIST_ROW),
        );
        let on = category == chosen;
        let response = ui.interact(row, id.with(i), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, on, category.name()));
        if on {
            painter.rect_filled(row, 0, look.selection);
        }
        let colour = if on { look.on_selection } else { look.label };
        let room = row.width() - 2.0 * CATEGORY_TEXT;
        let galley =
            controls::truncated(ui, category.name(), controls::Size::Regular, room, colour);
        let at = pos2(
            row.left() + CATEGORY_TEXT,
            (row.center().y - galley.size().y / 2.0).round(),
        );
        painter.galley(at, galley, colour);
        // The category on show keeps its page.
        if response.clicked()
            && !on
            && let Some(first) = category.pages().first()
        {
            view.win.settings_page = *first;
        }
    }
}

/// How far in from a category row's left its name is drawn.
const CATEGORY_TEXT: f32 = 12.0;

/// Import and Export at the left, what the page last said, Done at the right. True when Done
/// was pressed (or Return, with no text being typed).
fn bottom_row(ui: &mut Ui, view: &mut View<'_>, bottom: Rect, whole: Rect, typing: bool) -> bool {
    let mut row = part(ui, bottom, whole);
    let mut done = false;
    row.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        transfer::buttons(ui, view);
        let done_button = Button::new(words::DONE).default_button(true);
        let done_width = done_button.fitting(ui).x;
        let left = ui.cursor().left();
        let message_room = (bottom.right() - done_width - GAP - left).max(0.0);
        match (view.win.settings.problem.clone(), elsewhere_note(view)) {
            (None, Some(note)) => line_in(ui, note, message_room, view.look.label_dim),
            (problem, _) => message_line(ui, view, &problem.unwrap_or_default(), message_room),
        }
        ui.add_space((bottom.right() - done_width - ui.cursor().left()).max(0.0));
        done = done_button.show(ui).clicked();
    });
    // Return presses Done while nothing is typed in a field.
    if !typing && !view.win.settings.covered() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        done = true;
    }
    done
}

/// What a page last said (a refusal, a file written): red, in the small font, two lines at most.
fn message_line(ui: &mut Ui, view: &View<'_>, text: &str, width: f32) {
    line_in(ui, text, width, view.look.red);
}

/// Why something on the page is off in another computer's show; nothing in a show of ours.
fn elsewhere_note(view: &View<'_>) -> Option<&'static str> {
    use strings::collab;
    if !view.doc.is_remote() {
        return None;
    }
    let page = view.win.settings_page;
    if page.is_the_computers() {
        return Some(collab::SETTINGS_PAGE_THEIRS);
    }
    if let Some(code) = view.doc.edit_refusal() {
        return Some(if view.doc.gave_up(code) {
            collab::SETTINGS_GIVEN_UP
        } else {
            collab::settings_locked(code)
        });
    }
    match page {
        Page::Files => Some(collab::SETTINGS_DISK_THEIRS),
        Page::OscControls | Page::MidiControls => Some(collab::SETTINGS_CAPTURE_THEIRS),
        Page::Audio | Page::AudioInputs | Page::MidiOutputs | Page::Network => {
            Some(collab::SETTINGS_DEVICES_THEIRS)
        }
        Page::Video | Page::VideoOutputs => Some(collab::SETTINGS_DISPLAYS_THEIRS),
        _ => None,
    }
}

/// Greys what is chosen on the computer the show is on, when that is another one.
pub(super) fn off_elsewhere(ui: &mut Ui, view: &View<'_>) {
    if view.doc.is_remote() {
        ui.disable();
    }
}

fn line_in(ui: &mut Ui, text: &str, width: f32, colour: egui::Color32) {
    let font = controls::font(controls::Size::Small);
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, colour, width);
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = false;
    let galley = ui.painter().layout_job(job);
    let (rect, response) = ui.allocate_exact_size(vec2(width, BOTTOM_ROW), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    let at = pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, colour);
}

fn show(ui: &mut Ui, view: &mut View<'_>) {
    match view.win.settings_page {
        Page::General => general::show(ui, view),
        Page::Files => general::files(ui, view),
        Page::Display => general::display(ui, view),
        Page::Keys => keys::show(ui, view),
        Page::OscControls => osc_controls::show(ui, view),
        Page::Templates => templates::show(ui, view),
        Page::SavedTemplates => saved_templates(ui, view),
        Page::Audio => audio::show(ui, view),
        // Show Mode locks the input patches, as the Mac does (the page does it: its privacy
        // button stays on).
        Page::AudioInputs => inputs::show(ui, view),
        Page::Video => video::stages(ui, view),
        Page::VideoOutputs => video::outputs(ui, view),
        Page::VideoDevices => video::devices(ui, view),
        Page::Network => network::show(ui, view),
        Page::Osc => osc::show(ui, view),
        Page::Collaboration => collaboration::show(ui, view),
        Page::Audition => audition::show(ui, view),
        // Show Mode locks MIDI controls and patches, as the Mac does.
        Page::MidiControls => {
            ui.add_enabled_ui(!view.doc.show_mode(), |ui| midi_controls::show(ui, view));
        }
        Page::MidiOutputs => {
            ui.add_enabled_ui(!view.doc.show_mode(), |ui| midi::show(ui, view));
        }
    }
}

/// Saved Templates, as the Mac's: which is the default, and the button that
/// manages them.
fn saved_templates(ui: &mut Ui, view: &mut View<'_>) {
    use crate::strings::templates::PAGE_MANAGE;
    ui.spacing_mut().item_spacing.y = 12.0;
    let font = controls::font(controls::Size::Regular);
    if let Some(name) = &view.win.templates.default {
        let whole = crate::strings::templates::default_is(name);
        let shown = controls::middle_cut(ui.painter(), &whole, ui.available_width(), &font);
        controls::label(ui, &shown, font, view.look.label, None).on_hover_text(whole);
    }
    if Button::new(PAGE_MANAGE).show(ui).clicked() {
        view.act(super::actions::Action::ManageTemplates);
    }
}

/// Asks the engine for what a page shows of this machine.
fn ask_for(view: &mut View<'_>, page: Page) {
    if view.doc.is_remote() && (page.is_the_computers() || page == Page::Network) {
        return;
    }
    match page {
        Page::Audio => {
            devices(view);
            mappings(view);
        }
        Page::Network => read_adapters(&mut view.win.settings),
        Page::Osc => {
            read_adapters(&mut view.win.settings);
            // An engine with no OSC listener refuses the question: that is said as the state.
            let port = view.doc.store.workspace().settings.osc_port;
            view.out.push(Do::Ask(
                Request::OscState,
                Box::new(move |app, key, answer: Answer| {
                    let Some(window) = app.window_mut(key) else {
                        return;
                    };
                    window.settings.osc_state = Some(match answer {
                        Ok(body) => match body.data {
                            Some(ResultData::Osc {
                                port,
                                open,
                                error,
                                text,
                            }) => OscState {
                                running: true,
                                port,
                                open,
                                error,
                                text,
                            },
                            _ => return,
                        },
                        Err(_) => OscState {
                            running: false,
                            port,
                            open: false,
                            error: None,
                            text: None,
                        },
                    });
                }),
            ));
        }
        Page::Collaboration => collaboration::read(view),
        Page::Files => general::read_backups_size(view),
        Page::SavedTemplates => view.act(super::actions::Action::ListTemplates),
        Page::Video | Page::VideoOutputs | Page::VideoDevices => {
            ask(view, Request::ListDisplays, |state, data| {
                if let ResultData::Displays { displays, .. } = data {
                    state.displays = Some(displays);
                }
            });
            route_displays(view);
        }
        _ => {}
    }
}

pub(super) fn devices(view: &mut View<'_>) {
    ask(view, Request::ListDevices, |state, data| {
        if let ResultData::Devices { devices, .. } = data {
            state.devices = Some(devices);
        }
    });
}

pub(super) fn mappings(view: &mut View<'_>) {
    ask(view, Request::ListPatchMappings, |state, data| {
        if let ResultData::PatchMappings { patches } = data {
            state.mappings = Some(patches);
        }
    });
}

pub(super) fn route_displays(view: &mut View<'_>) {
    // Another computer's are kept with its show, as ours come there by themselves.
    if view.doc.is_remote() {
        if !view.doc.answers(&Request::ListRouteDisplays) {
            return;
        }
        view.win.settings.asking += 1;
        let keep = |app: &mut App, key, answer: Answer| {
            let Some(window) = app.window_mut(key) else {
                return;
            };
            window.settings.asking = window.settings.asking.saturating_sub(1);
            if let Ok(body) = answer
                && let Some(ResultData::RouteDisplays { routes, stages }) = body.data
            {
                window.settings.route_displays = Some((routes.clone(), stages.clone()));
                if let Some(doc) = app.client.doc_mut(key) {
                    (doc.store.routes, doc.store.stages) = (routes, stages);
                }
            }
        };
        view.out
            .push(Do::Ask(Request::ListRouteDisplays, Box::new(keep)));
        return;
    }
    ask(view, Request::ListRouteDisplays, |state, data| {
        if let ResultData::RouteDisplays { routes, stages } = data {
            state.route_displays = Some((routes, stages));
        }
    });
}

/// A request whose answer the page keeps. A refusal is shown at the top of the page.
pub(super) fn ask(
    view: &mut View<'_>,
    request: Request,
    then: impl FnOnce(&mut State, ResultData) + 'static,
) {
    if !view.doc.answers(&request) {
        return;
    }
    view.win.settings.asking += 1;
    view.out.push(Do::Ask(
        request,
        Box::new(move |app, key, answer: Answer| {
            let Some(window) = app.window_mut(key) else {
                return;
            };
            window.settings.asking = window.settings.asking.saturating_sub(1);
            match answer {
                Ok(body) => {
                    if let Some(data) = body.data {
                        then(&mut window.settings, data);
                    }
                }
                Err(failure) => window.settings.problem = Some(strings::failure(&failure)),
            }
        }),
    ));
}

/// A request that changes something of this machine; what the page shows is asked for again
/// after it, and a refusal is shown at the top of the page.
pub(super) fn tell(view: &mut View<'_>, request: Request) {
    view.out.push(Do::Ask(
        request,
        Box::new(move |app, key, answer: Answer| {
            let Some(window) = app.window_mut(key) else {
                return;
            };
            if let Err(failure) = answer {
                window.settings.problem = Some(strings::failure(&failure));
            }
            window.settings.refresh();
        }),
    ));
}

/// An edit of the workspace's settings.
pub(super) fn set(view: &mut View<'_>, command: Command) {
    view.out.push(Do::Settings(command));
}

/// A text field that shows `shown` and gives what was typed when typing ends (Enter, Tab, a click
/// elsewhere) and it differs. `name` names it to a screen reader and tells it apart.
pub(super) fn text(
    ui: &mut Ui,
    state: &mut State,
    name: &str,
    shown: &str,
    width: f32,
) -> Option<String> {
    field(ui, state, name, shown, width, egui::Align::Min)
}

/// A patch's name field: [`text`] that says untitled, faintly, while it is empty.
pub(super) fn patch_name(
    ui: &mut Ui,
    state: &mut State,
    name: &str,
    shown: &str,
    width: f32,
) -> Option<String> {
    let (align, size) = (egui::Align::Min, controls::Size::Regular);
    let hint = crate::strings::settings::UNTITLED_PATCH;
    hinted_in(ui, &mut state.draft, name, shown, width, align, size, hint)
}

/// [`text`] with its words placed as `align` says (a number's at the right, as AppKit's).
pub(super) fn field(
    ui: &mut Ui,
    state: &mut State,
    name: &str,
    shown: &str,
    width: f32,
    align: egui::Align,
) -> Option<String> {
    field_sized(
        ui,
        state,
        name,
        shown,
        width,
        align,
        controls::Size::Regular,
    )
}

/// [`field`] at an AppKit control size.
pub(super) fn field_sized(
    ui: &mut Ui,
    state: &mut State,
    name: &str,
    shown: &str,
    width: f32,
    align: egui::Align,
    size: controls::Size,
) -> Option<String> {
    field_in(ui, &mut state.draft, name, shown, width, align, size)
}

/// [`field_sized`] that keeps what is being typed in `draft`. Esc drops it: the model's value
/// shows again.
pub(super) fn field_in(
    ui: &mut Ui,
    draft: &mut Drafts,
    name: &str,
    shown: &str,
    width: f32,
    align: egui::Align,
    size: controls::Size,
) -> Option<String> {
    hinted_in(ui, draft, name, shown, width, align, size, "")
}

/// [`field_in`] with faint words shown while it is empty.
#[allow(clippy::too_many_arguments)]
fn hinted_in(
    ui: &mut Ui,
    draft: &mut Drafts,
    name: &str,
    shown: &str,
    width: f32,
    align: egui::Align,
    size: controls::Size,
    hint: &str,
) -> Option<String> {
    let id = ui.make_persistent_id(name);
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        draft.drop_text(id);
    }
    let mut text = draft.text(id, shown);
    let response = appkit_field(ui, &mut text, id, width, align, size, hint);
    named(&response, name, &text);
    draft.drawn(&response, text, shown)
}

/// A dialog's field: what is typed is in `text` as it is typed.
fn live_field(
    ui: &mut Ui,
    name: &str,
    text: &mut String,
    width: f32,
    align: egui::Align,
) -> Response {
    let id = ui.make_persistent_id(name);
    let response = appkit_field(ui, text, id, width, align, controls::Size::Regular, "");
    named(&response, name, text);
    response
}

/// How a dialog was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answered {
    Ok,
    Cancel,
}

/// The keys that answer a dialog: Return is its OK and Esc its Cancel, unless a menu of it is
/// open, which they are for. Read before the dialog is drawn: the menu closes as it is.
fn dialog_keys(ui: &Ui) -> Option<Answered> {
    if egui::Popup::is_any_open(ui.ctx()) {
        return None;
    }
    ui.input(|i| {
        if i.key_pressed(egui::Key::Escape) {
            Some(Answered::Cancel)
        } else if i.key_pressed(egui::Key::Enter) {
            Some(Answered::Ok)
        } else {
            None
        }
    })
}

/// What a dialog says is wrong, in red, wrapped at `width`; one line's room when it is empty.
/// The height it takes.
fn message_at(ui: &mut Ui, at: Pos2, width: f32, text: &str, size: controls::Size) -> f32 {
    if text.is_empty() {
        return size.line();
    }
    let rect = Rect::from_min_size(
        at,
        vec2(width, text_height(ui, text, width, controls::font(size))),
    );
    let clip = ui.clip_rect();
    let mut cell = part(ui, rect, clip);
    let red = view_look(ui).red;
    Form::new(&cell).words(&mut cell, 0.0, width, text, controls::font(size), red)
}

/// An AppKit text field: its bezel, the words six points in.
fn appkit_field(
    ui: &mut Ui,
    text: &mut String,
    id: Id,
    width: f32,
    align: egui::Align,
    size: controls::Size,
    hint: &str,
) -> Response {
    let look = view_look(ui);
    let height = size.field_height();
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let inner = rect.shrink2(vec2(6.0, (height - size.line()) / 2.0));
    // The bezel under the words, with the focus ring while the field has the keys. Off, it
    // keeps its bezel and shows its words in the faint ink, not faded twice, as AppKit's.
    let focused = ui.memory(|m| m.has_focus(id));
    let mut painter = ui.painter().clone();
    painter.set_opacity(1.0);
    controls::field_bezel(&painter, rect, size, focused, &look);
    let colour = controls::ink(&look, ui.is_enabled());
    let mut words = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    words.set_opacity(1.0);
    let response = words.put(
        inner,
        TextEdit::singleline(text)
            .id(id)
            .frame(egui::Frame::NONE)
            .font(controls::font(size))
            .text_color(colour)
            .hint_text(egui::RichText::new(hint).color(look.dim))
            .align(egui::Align2([align, egui::Align::Min]))
            .margin(egui::Vec2::ZERO),
    );
    super::cue_list::select_on_tab(&response);
    response
}

/// A check box's state from a flag.
pub(super) fn tick_of(on: bool) -> controls::Tick {
    if on {
        controls::Tick::On
    } else {
        controls::Tick::Off
    }
}

fn view_look(ui: &Ui) -> super::theme::Look {
    super::theme::Look::from(ui)
}

/// Ctrl+N pressed for a page that adds with it.
fn new_pressed(ui: &Ui) -> bool {
    let shortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::N);
    ui.is_enabled() && ui.input_mut(|i| i.consume_shortcut(&shortcut))
}

impl Page {
    /// Whether Ctrl+N adds a row there, as Command-N on the Mac.
    pub(crate) fn takes_new(self) -> bool {
        matches!(
            self,
            Self::Video | Self::VideoOutputs | Self::AudioInputs | Self::MidiOutputs
        )
    }
}

/// A number typed in a field: `None` until typing ends with a number in `range`; anything else
/// is said and the old value stays.
pub(super) fn number(
    ui: &mut Ui,
    view: &mut View<'_>,
    name: &str,
    shown: f64,
    range: std::ops::RangeInclusive<f64>,
    width: f32,
) -> Option<f64> {
    let typed = text(ui, &mut view.win.settings, name, &trim(shown), width)?;
    match typed.trim().parse::<f64>() {
        Ok(value) if value.is_finite() && range.contains(&value) => Some(value),
        _ => {
            view.win.settings.problem = Some(words::out_of_range(*range.start(), *range.end()));
            None
        }
    }
}

/// A number as typed: no trailing zeros.
pub(super) fn trim(value: f64) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

/// Names a widget to a screen reader (and to the tests).
pub(super) fn named(response: &Response, name: &str, value: &str) {
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(egui::Role::TextInput, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
}

/// A page laid out as an AppKit grid is: rows down from the page's top, each as tall as its
/// tallest cell and `ROW_GAP` under the one before, the cells at the columns' left edges.
pub(super) struct Form {
    origin: Pos2,
    clip: Rect,
    /// The top of the next row, from the page's top.
    pub y: f32,
    /// The widest a row reached, from the page's left.
    pub right: f32,
}

/// The room between two rows of a settings grid.
pub(super) const ROW_GAP: f32 = 6.0;

impl Form {
    pub fn new(ui: &Ui) -> Self {
        Self {
            origin: ui.max_rect().min,
            clip: ui.clip_rect(),
            y: 0.0,
            right: 0.0,
        }
    }

    /// A cell `x` in from the page's left, `width` wide and `height` high, on this row.
    pub fn cell(&mut self, ui: &mut Ui, x: f32, width: f32, height: f32) -> Ui {
        let rect = Rect::from_min_size(self.origin + vec2(x, self.y), vec2(width, height));
        self.right = self.right.max(x + width);
        part(ui, rect, self.clip)
    }

    /// The row ends `height` down; the next starts the grid's gap after it, and `extra` more
    /// (a negative padding pulls it up, as AppKit's `topPadding`).
    pub fn next(&mut self, height: f32, extra: f32) {
        self.y += height + ROW_GAP + extra;
    }

    /// A rule across `width`: a row of a one-point line, a point of padding over and under it.
    pub fn rule(&mut self, ui: &Ui, width: f32) {
        let top = self.origin.y + self.y + 1.0;
        let look = super::theme::Look::from(ui);
        ui.painter().with_clip_rect(self.clip).rect_filled(
            Rect::from_min_size(pos2(self.origin.x, top), vec2(width, 1.0)),
            0,
            look.line,
        );
        self.next(3.0, 0.0);
    }

    /// A note in the small font and the secondary colour, wrapped at `width`; its row starts
    /// `pull` points nearer the row above.
    pub fn note(&mut self, ui: &mut Ui, text: &str, width: f32, pull: f32) {
        self.y -= pull;
        let look = super::theme::Look::from(ui);
        let font = controls::font(controls::Size::Small);
        let h = self.words(ui, 0.0, width, text, font, look.label_dim);
        self.next(h, 0.0);
    }

    /// Words wrapped at `width`, `x` in on this row, as an AppKit wrapping label: its height.
    pub fn words(
        &mut self,
        ui: &mut Ui,
        x: f32,
        width: f32,
        text: &str,
        font: egui::FontId,
        colour: egui::Color32,
    ) -> f32 {
        let line = controls::label_line(&font);
        let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, colour, width);
        if let Some(section) = job.sections.first_mut() {
            section.format.line_height = Some(line);
        }
        let galley = ui.painter().layout_job(job);
        let size = vec2(width, galley.size().y);
        let mut cell = self.cell(ui, x, size.x, size.y);
        let (rect, response) = cell.allocate_exact_size(size, Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
        // A label keeps its colour beside controls that are off.
        controls::crisp(&cell).galley(rect.min, galley, colour);
        size.y
    }

    /// Takes the room the rows used, so the page scrolls when it is taller than its part.
    pub fn end(self, ui: &mut Ui) {
        let used = Rect::from_min_size(self.origin, vec2(self.right, (self.y - ROW_GAP).max(0.0)));
        ui.allocate_rect(used, Sense::hover());
    }
}

/// A label's width as AppKit's: its words and an inset each side.
pub(super) fn label_width(ui: &Ui, text: &str) -> f32 {
    controls::text_width(ui, text, controls::Size::Regular).ceil()
}

/// A check box's width with its title.
pub(super) fn check_width(ui: &Ui, text: &str) -> f32 {
    // The box, the gap after it, the title.
    16.0 + 6.0 + controls::text_width(ui, text, controls::Size::Regular).ceil()
}

/// A label in the regular font and the label colour, on a row `height` high, at its top.
pub(super) fn label_at(form: &mut Form, ui: &mut Ui, x: f32, text: &str, colour: egui::Color32) {
    let width = label_width(ui, text);
    let mut cell = form.cell(ui, x, width, controls::Size::Regular.line());
    controls::label(
        &mut cell,
        text,
        controls::font(controls::Size::Regular),
        colour,
        None,
    );
}

/// A row's grip, as the macOS app's: three short lines in the secondary colour. It is dragged to
/// move its row ([`dropped_at`]).
pub(super) fn grip(ui: &mut Ui, rect: Rect, id: Id, name: &str) -> Response {
    let response = ui.interact(rect, id, Sense::drag());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
    let look = super::theme::Look::from(ui);
    let colour = if enabled { look.label_dim } else { look.faint };
    let width = rect.width().min(10.0);
    let left = rect.center().x - width / 2.0;
    for i in -1..=1 {
        let y = (rect.center().y + i as f32 * 3.0).round() + 0.5;
        ui.painter().line_segment(
            [pos2(left, y), pos2(left + width, y)],
            Stroke::new(1.0, colour),
        );
    }
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    response
}

/// Which way a list's rows follow each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Along {
    Down,
    Across,
}

/// Where a row dragged by its grip goes: the line between rows it would land at is drawn while
/// it is dragged, and its new index is given when it is let go somewhere else. `rows` are the
/// rows' rects in order and `from` the dragged one's index.
pub(super) fn dropped_at(
    ui: &Ui,
    grip: &Response,
    rows: &[Rect],
    from: usize,
    along: Along,
) -> Option<usize> {
    let gap = dropped_gap(ui, grip, rows, along)?;
    // A gap after the row itself is one place fewer once it is taken out.
    let to = if gap > from { gap - 1 } else { gap };
    (to != from).then_some(to)
}

/// [`dropped_at`] as the gap it is let go in: before the row of that index, or after the last.
pub(super) fn dropped_gap(ui: &Ui, grip: &Response, rows: &[Rect], along: Along) -> Option<usize> {
    if !(grip.dragged() || grip.drag_stopped()) || rows.is_empty() {
        return None;
    }
    let of = |p: Pos2| match along {
        Along::Down => p.y,
        Along::Across => p.x,
    };
    let pointer = of(grip.interact_pointer_pos()?);
    // The gap the pointer is nearest: before the first row whose middle is past it.
    let gap = rows
        .iter()
        .position(|r| pointer < of(r.center()))
        .unwrap_or(rows.len());
    if grip.dragged() {
        let look = super::theme::Look::from(ui);
        let at = match (rows.get(gap.wrapping_sub(1)), rows.get(gap)) {
            (Some(before), Some(after)) => (of(before.max) + of(after.min)) / 2.0,
            (Some(before), None) => of(before.max) + 1.0,
            (None, Some(after)) => of(after.min) - 1.0,
            (None, None) => return None,
        };
        let all = rows.iter().copied().reduce(Rect::union)?;
        let line = match along {
            Along::Down => Rect::from_x_y_ranges(all.x_range(), at - 1.0..=at + 1.0),
            Along::Across => Rect::from_x_y_ranges(at - 1.0..=at + 1.0, all.y_range()),
        };
        ui.painter().rect_filled(line, 0, look.accent);
        return None;
    }
    Some(gap)
}

/// A list's border, as AppKit's bezel-bordered scroll view: a one-point line round `rect`.
pub(super) fn list_border(ui: &Ui, rect: Rect) {
    let look = super::theme::Look::from(ui);
    ui.painter()
        .rect_stroke(rect, 0, Stroke::new(1.0, look.line), StrokeKind::Inside);
}

/// What a bordered list with nothing in it says, `top` points down it: centred, and wrapped 24
/// points in from its sides.
pub(super) fn empty_over(
    ui: &mut Ui,
    look: crate::ui::theme::Look,
    list: Rect,
    top: f32,
    text: &str,
) {
    let mut cell = part(
        ui,
        Rect::from_min_max(list.min + vec2(24.0, top), list.max - vec2(24.0, 0.0)),
        list,
    );
    cell.vertical_centered(|ui| {
        let text = egui::RichText::new(text)
            .font(controls::font(controls::Size::Regular))
            .color(look.label_dim);
        ui.add(egui::Label::new(text).wrap().selectable(false));
    });
}

/// The height of `text` wrapped at `width` in `font`, as [`Form::words`] lays it out.
pub(super) fn text_height(ui: &Ui, text: &str, width: f32, font: egui::FontId) -> f32 {
    let line = controls::label_line(&font);
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, egui::Color32::WHITE, width);
    if let Some(section) = job.sections.first_mut() {
        section.format.line_height = Some(line);
    }
    ui.painter().layout_job(job).size().y
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colours a field paints, enabled or off.
    fn painted(enabled: bool) -> Vec<egui::Color32> {
        let ctx = egui::Context::default();
        assert!(
            super::super::theme::install(&ctx),
            "no system font could be read"
        );
        let mut text = "00:00.000".to_owned();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                appkit_field(
                    ui,
                    &mut text,
                    Id::unique("field"),
                    80.0,
                    egui::Align::Min,
                    controls::Size::Regular,
                    "",
                );
            });
        });
        out.textures_delta.clear();
        fn visit(shape: &egui::Shape, colours: &mut Vec<egui::Color32>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| visit(s, colours)),
                egui::Shape::Rect(r) => colours.extend([r.fill, r.stroke.color]),
                egui::Shape::Text(t) => colours.push(t.fallback_color),
                _ => {}
            }
        }
        let mut colours = Vec::new();
        for clipped in &out.shapes {
            visit(&clipped.shape, &mut colours);
        }
        colours
    }

    /// An off field keeps its bezel as an enabled one draws it, as AppKit's does; only its
    /// words are quieter.
    #[test]
    fn an_off_field_keeps_its_bezel() {
        let on = painted(true);
        let off = painted(false);
        assert!(on.len() >= 2, "{on:?}");
        assert_eq!(off.get(..2), on.get(..2), "the bezel's fill and edge");
    }
}
