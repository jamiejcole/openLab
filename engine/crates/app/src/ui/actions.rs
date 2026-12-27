// SPDX-License-Identifier: GPL-3.0-or-later

//! Everything the operator can ask for by a menu, a key or a button, with its name and its key.

use eframe::egui::{Key, Modifiers};

use super::settings::Page;
use crate::cues::Field;
use crate::strings;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    New,
    Open,
    OpenRecent(usize),
    ClearRecent,
    /// One recent workspace, from the launcher's row menu.
    ForgetRecent(usize),
    Recover,
    NewFromQlab,
    /// The window that opens a copy of a template.
    ChooseTemplate,
    /// A new workspace from the template at this place of the list, blank first.
    FromTemplate(usize),
    /// The save sheet for a template, and its Save, under the name the sheet holds for it.
    SaveAsTemplate,
    StoreTemplate,
    ManageTemplates,
    /// The templates are read again: a list of them is about to be looked at.
    ListTemplates,
    /// Return in the launcher with a template window over it.
    TemplateReturn,
    /// Joins a show on another computer.
    Connect,
    Find,
    FindNext,
    FindPrevious,
    CopyMedia,
    /// The show file, in the file browser.
    ShowWorkspace,
    FindMissing,
    Preferences,
    Overrides,
    /// The Timecode Status window, one for the app.
    TimecodeStatus,
    About,
    /// Asks whether a newer version is out.
    LookForUpdate,
    Help,
    CrashReports,
    Licences,
    Close,
    CloseAll,
    Save,
    SaveAs,
    Settings,
    /// Workspace Settings, on this page.
    SettingsPage(Page),
    Quit,

    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    /// Chosen properties of the copied cue onto the selected cues.
    PasteProperties,
    /// Text into the field that was typed in as the menu was opened, plain as every field is.
    PasteMatchStyle,
    /// An item of Edit > Format, for the words the menu was opened from.
    Format(super::format::Format),
    /// The Edit menu's Cut, Copy, Paste and Select All, opened from a field: of its text.
    CutText,
    CopyText,
    PasteText,
    SelectText,
    Delete,
    SelectAll,

    /// A new cue of a type, by its wire name.
    Add(&'static str),

    Go,
    PauseAll,
    ResumeAll,
    ResetAll,
    StopAll,
    Panic,
    PauseResumeSelected,
    PanicSelected,
    LoadSelected,
    PreviewSelected,
    /// GO and Preview Selected on the audition outputs, always audition on or off.
    AuditionGo,
    AuditionPreview,
    /// The app's own GO and Preview audition, until switched off again.
    AlwaysAudition,
    /// This computer's desktops: black, and what they had again.
    BlackOutDesktops,
    RestoreDesktops,
    /// In a window on another computer's show: the playhead follows the selection.
    FollowSelection,

    LoadToTime,
    Renumber,
    DeleteNumbers,
    JumpToTargets,
    /// The cues in the selected Playlist group, in a new random order.
    ShuffleGroup,
    /// The selected cue's file, in the app this computer has for it, and in the file browser.
    OpenTarget,
    RevealTarget,
    /// The settings' template of the selected cue's type.
    EditTemplate,
    /// The copied cue's levels, or fade shape, onto the selected cues without the sheet.
    PasteLevels,
    PasteFadeShape,
    /// What the inspector's buttons of a Fade do.
    TakeLevels,
    TakeGeometry,
    /// The cues the selected ones target and are targeted by are drawn grey.
    HighlightRelated,
    /// What the selected Fades' last runs changed on their targets is put back.
    RevertFade,
    /// Edits of a Fade are heard and seen on its playing target at once.
    LiveFadePreview,

    ToggleInspector,
    ToggleToolbar,
    ToggleMasthead,
    ToggleToolbox,
    ToggleSidebar,
    ShowLists,
    ShowActive,
    /// The sidebar's other tab.
    SwitchSidebar,
    Warnings,
    Log,
    SelectCue,
    MovePlayheadToCue,
    SelectNext,
    SelectPrevious,
    PlayheadNext,
    PlayheadPrevious,
    /// The playhead to the next or previous run of cues.
    NextSequence,
    PreviousSequence,
    MoveUp,
    MoveDown,
    NextTab,
    PreviousTab,
    EditMode,
    ShowMode,
    OpenGroups,
    CloseGroups,

    /// The launcher, beside the workspaces.
    Launcher,
    Minimize,
    Zoom,
    FullScreen,
    BringAllToFront,

    Edit(Field),
    EditNotes,
    CycleContinue,
    ToggleFlag,
    CycleTargetType,
}

const CTRL: Modifiers = Modifiers::COMMAND;
const CTRL_SHIFT: Modifiers = Modifiers {
    shift: true,
    ..Modifiers::COMMAND
};
const CTRL_ALT: Modifiers = Modifiers {
    alt: true,
    ..Modifiers::COMMAND
};

/// Paste and Match Style, with V.
pub const PASTE_PLAIN: Modifiers = Modifiers {
    alt: true,
    shift: true,
    ..Modifiers::COMMAND
};

/// The menu commands' keys. Cut, copy and paste come from the system as events of their own;
/// Ctrl+Shift+V comes as a key, and asks the system for the clipboard.
const CHORDS: &[(Action, Modifiers, Key)] = &[
    (Action::PasteProperties, CTRL_SHIFT, Key::V),
    (Action::New, CTRL, Key::N),
    (Action::ChooseTemplate, CTRL_SHIFT, Key::N),
    (Action::Open, CTRL, Key::O),
    (Action::Connect, CTRL_SHIFT, Key::K),
    (Action::Close, CTRL, Key::W),
    (Action::CloseAll, CTRL_ALT, Key::W),
    (Action::Save, CTRL, Key::S),
    (Action::SaveAs, CTRL_SHIFT, Key::S),
    (Action::Settings, CTRL, Key::Comma),
    (Action::Quit, CTRL, Key::Q),
    (Action::Undo, CTRL, Key::Z),
    (Action::Redo, CTRL_SHIFT, Key::Z),
    (Action::Redo, CTRL, Key::Y),
    (Action::Delete, CTRL, Key::Backspace),
    (Action::SelectAll, CTRL, Key::A),
    (Action::LoadToTime, CTRL, Key::T),
    (Action::JumpToTargets, CTRL_ALT, Key::J),
    (Action::TakeLevels, CTRL_SHIFT, Key::T),
    // The Mac's has Control too, which is Ctrl here already.
    (Action::TakeGeometry, CTRL_ALT, Key::V),
    (Action::RevertFade, CTRL_SHIFT, Key::R),
    (Action::LiveFadePreview, CTRL_SHIFT, Key::P),
    (Action::Overrides, CTRL_SHIFT, Key::O),
    (Action::TimecodeStatus, CTRL_SHIFT, Key::E),
    (Action::Launcher, CTRL_SHIFT, Key::Num1),
    (Action::SwitchSidebar, CTRL_SHIFT, Key::L),
    (Action::FullScreen, CTRL_SHIFT, Key::F),
    (Action::Renumber, CTRL, Key::R),
    (Action::DeleteNumbers, CTRL, Key::D),
    (Action::ToggleInspector, CTRL, Key::I),
    (Action::ToggleToolbox, CTRL, Key::K),
    (Action::ToggleSidebar, CTRL, Key::L),
    (Action::Warnings, CTRL, Key::B),
    (Action::SelectCue, CTRL, Key::J),
    (Action::MovePlayheadToCue, CTRL_SHIFT, Key::J),
    (Action::Log, CTRL_SHIFT, Key::W),
    (Action::Find, CTRL, Key::F),
    (Action::FindNext, CTRL, Key::G),
    (Action::FindPrevious, CTRL_SHIFT, Key::G),
    (Action::SelectNext, CTRL, Key::ArrowDown),
    (Action::SelectPrevious, CTRL, Key::ArrowUp),
    (Action::PlayheadNext, CTRL_SHIFT, Key::ArrowDown),
    (Action::PlayheadPrevious, CTRL_SHIFT, Key::ArrowUp),
    (Action::MoveDown, CTRL_ALT, Key::ArrowDown),
    (Action::MoveUp, CTRL_ALT, Key::ArrowUp),
    (Action::NextTab, CTRL, Key::ArrowRight),
    (Action::PreviousTab, CTRL, Key::ArrowLeft),
    (Action::EditMode, CTRL_SHIFT, Key::OpenBracket),
    (Action::ShowMode, CTRL_SHIFT, Key::CloseBracket),
];

/// The keys of the first eight cue types in the toolbox's order, by place: QLab's digits for the
/// types openLab has (the types it lacks hold 4 and 6), so a default workspace has QLab's keys
/// and each digit adds what it adds on the Mac.
const DIGITS: [Key; 8] = [
    Key::Num0,
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num5,
    Key::Num7,
    Key::Num8,
    Key::Num9,
];

/// The order cue types are offered in: the workspace's own, what it leaves out after it.
pub fn toolbox(order: &[String]) -> Vec<&'static str> {
    let all = [
        "group", "audio", "mic", "video", "text", "fade", "network", "midi", "timecode", "start",
        "stop", "pause", "load", "reset", "devamp", "go_to", "target", "arm", "disarm", "wait",
        "memo",
    ];
    let mut out: Vec<&'static str> = Vec::with_capacity(all.len());
    for name in order {
        if let Some(kind) = all.iter().find(|k| *k == name)
            && !out.contains(kind)
        {
            out.push(kind);
        }
    }
    out.extend(all.iter().filter(|k| !order.iter().any(|o| o == *k)));
    out
}

/// Shift and the bracket keys: a layout gives the shifted character.
fn plain(key: Key) -> Key {
    match key {
        Key::OpenCurlyBracket => Key::OpenBracket,
        Key::CloseCurlyBracket => Key::CloseBracket,
        Key::Exclamationmark => Key::Num1,
        key => key,
    }
}

/// The menu command a key press is. `logical` or `physical` may match a digit: some layouts give
/// digits only with Shift.
pub fn of_key(
    modifiers: Modifiers,
    logical: Key,
    physical: Option<Key>,
    toolbox: &[&'static str],
) -> Option<Action> {
    if !modifiers.command {
        return None;
    }
    let key = plain(logical);
    let chord = CHORDS
        .iter()
        .find(|(_, m, k)| *k == key && m.shift == modifiers.shift && m.alt == modifiers.alt);
    if let Some((action, ..)) = chord {
        return Some(*action);
    }
    if modifiers.shift || modifiers.alt {
        return None;
    }
    let digit = DIGITS
        .iter()
        .position(|d| *d == key || Some(*d) == physical)?;
    toolbox.get(digit).copied().map(Action::Add)
}

/// The key's text beside a menu item.
pub fn chord_text(action: Action, toolbox: &[&'static str]) -> String {
    let (modifiers, key) = match action {
        Action::Cut => (CTRL, Key::X),
        Action::Copy => (CTRL, Key::C),
        Action::Paste => (CTRL, Key::V),
        // Taken by the field it pastes into, and by the list (`keys.rs`), not as commands.
        Action::PasteMatchStyle => (PASTE_PLAIN, Key::V),
        Action::Format(item) => match super::format::chord(item) {
            Some(chord) => chord,
            None => return String::new(),
        },
        Action::NextSequence => (Modifiers::NONE, Key::Equals),
        Action::PreviousSequence => (Modifiers::NONE, Key::Minus),
        Action::Panic => return "Esc".to_owned(),
        Action::Add(kind) => {
            let at = toolbox.iter().position(|k| *k == kind);
            match at.and_then(|i| DIGITS.get(i)) {
                Some(key) => (CTRL, *key),
                None => return String::new(),
            }
        }
        _ => match CHORDS.iter().find(|(a, ..)| *a == action) {
            Some((_, m, k)) => (*m, *k),
            None => return String::new(),
        },
    };
    strings::chord(
        modifiers.command,
        modifiers.alt,
        modifiers.shift,
        key_text(key),
    )
}

pub fn key_text(key: Key) -> &'static str {
    match key {
        Key::ArrowUp => "Up",
        Key::ArrowDown => "Down",
        Key::ArrowLeft => "Left",
        Key::ArrowRight => "Right",
        Key::Minus => "-",
        Key::Equals => "=",
        key => key.symbol_or_name(),
    }
}

/// Whether the command is the show computer's alone: its Show Mode, its files and its outputs.
pub fn is_host_only(action: Action) -> bool {
    matches!(
        action,
        Action::SaveAs
            | Action::SaveAsTemplate
            | Action::StoreTemplate
            | Action::EditMode
            | Action::ShowMode
            | Action::CopyMedia
            | Action::ShowWorkspace
            | Action::OpenTarget
            | Action::RevealTarget
            | Action::EditTemplate
            | Action::FindMissing
            | Action::LiveFadePreview
            | Action::AlwaysAudition
            | Action::Overrides
    )
}

/// Whether the command is off while text is typed, its menu item and its key: the cues are not what
/// the caret is in (AppDelegate.swift, `validateMenuItem`).
pub fn is_off_typing(action: Action) -> bool {
    matches!(
        action,
        Action::Delete
            | Action::PasteProperties
            | Action::PasteLevels
            | Action::PasteFadeShape
            | Action::DeleteNumbers
            | Action::JumpToTargets
            | Action::RevertFade
            | Action::TakeLevels
            | Action::TakeGeometry
            | Action::SelectCue
            | Action::SelectNext
            | Action::SelectPrevious
            | Action::NextTab
            | Action::PreviousTab
            | Action::MovePlayheadToCue
            | Action::PlayheadNext
            | Action::PlayheadPrevious
            | Action::NextSequence
            | Action::PreviousSequence
    )
}

/// Whether the command edits the show, so Show Mode locks it.
pub fn is_edit(action: Action) -> bool {
    matches!(
        action,
        Action::Undo
            | Action::Redo
            | Action::Cut
            | Action::Paste
            | Action::PasteProperties
            | Action::PasteLevels
            | Action::Format(_)
            | Action::PasteFadeShape
            | Action::TakeLevels
            | Action::TakeGeometry
            | Action::ShuffleGroup
            | Action::EditTemplate
            | Action::Delete
            | Action::Add(_)
            | Action::Renumber
            | Action::DeleteNumbers
            | Action::MoveUp
            | Action::MoveDown
            | Action::Edit(_)
            | Action::EditNotes
            | Action::CycleContinue
            | Action::ToggleFlag
            | Action::CycleTargetType
            | Action::FindMissing
    )
}
