// SPDX-License-Identifier: GPL-3.0-or-later

//! The menu bar's words: the macOS app's menus and items, with the Windows places for what the
//! Mac keeps in its app menu.

pub const FILE: &str = "File";
pub const EDIT: &str = "Edit";
pub const CUES: &str = "Cues";
pub const TOOLS: &str = "Tools";
pub const VIEW: &str = "View";
pub const WINDOW: &str = "Window";
pub const HELP: &str = "Help";

pub const NEW: &str = "New Workspace";
pub const NEW_FROM_TEMPLATE: &str = "New Copy of a Template\u{2026}";
pub const NEW_FROM_QLAB: &str = "New Workspace from QLab File\u{2026}";
pub const OPEN: &str = "Open\u{2026}";
pub const OPEN_RECENT: &str = "Open Recent";
pub const NO_RECENT: &str = "No Recent Workspaces";
pub const CLEAR_RECENT: &str = "Clear Recent Workspaces";
pub const RECOVER: &str = "Recover Autosaves\u{2026}";
pub const CLOSE: &str = "Close";
pub const CLOSE_ALL: &str = "Close All";
pub const SAVE: &str = "Save";
pub const SAVE_AS: &str = "Save As\u{2026}";
pub const SAVE_AS_TEMPLATE: &str = "Save a Copy as Template\u{2026}";
pub const TEMPLATES: &str = "Saved Templates";
pub const TEMPLATES_NEW: &str = "Start From";
pub const MANAGE_TEMPLATES: &str = "Organize Templates\u{2026}";
pub const SHOW_FILES: &str = "Show Files";
pub const COPY_MEDIA: &str = "Copy Media into Show Folder";
pub const SHOW_WORKSPACE: &str = "Show Workspace in Explorer";
pub const WORKSPACE_SETTINGS: &str = "Workspace Settings";
pub const SETTINGS_WINDOW: &str = "Settings Window\u{2026}";
pub const PREFERENCES: &str = "openLab Preferences\u{2026}";
pub const EXIT: &str = "Exit";

pub const CUT: &str = "Cut";
pub const COPY: &str = "Copy";
pub const PASTE: &str = "Paste";
pub const PASTE_PROPERTIES: &str = "Paste Properties\u{2026}";
pub const PASTE_MATCH_STYLE: &str = "Paste and Match Style";
pub const DELETE: &str = "Delete";
pub const SELECT_ALL: &str = "Select All";
pub const FIND: &str = "Find";
pub const FIND_FIND: &str = "Find\u{2026}";
pub const FIND_NEXT: &str = "Find Next";
pub const FIND_PREVIOUS: &str = "Find Previous";

pub const LOAD_TO_TIME: &str = "Load to Time\u{2026}";
pub const RENUMBER: &str = "Renumber Selected Cues\u{2026}";
pub const DELETE_NUMBERS: &str = "Delete Numbers of Selected Cues";
pub const SHUFFLE_GROUP: &str = "Shuffle Order of Cues in Group";
pub const OPEN_TARGET: &str = "Open Target File in External Editor";
pub const EDIT_TEMPLATE: &str = "Edit Cue Template\u{2026}";
pub const PASTE_LEVELS: &str = "Paste Levels and Outputs";
pub const PASTE_FADE_SHAPE: &str = "Paste Fade Shape";
pub const TAKE_LEVELS: &str = "Take Levels from Target";
pub const TAKE_GEOMETRY: &str = super::TAKE_GEOMETRY;
pub const REVERT_FADE: &str = "Revert Fade Changes";
pub const LIVE_FADE_PREVIEW: &str = "Live Fade Preview";
pub const HIGHLIGHT_RELATED: &str = "Highlight Related Cues";
pub const ALWAYS_AUDITION: &str = "Always Audition";
pub const BLACK_OUT_DESKTOPS: &str = "Turn Desktops Black";
pub const RESTORE_DESKTOPS: &str = "Put Desktop Pictures Back";
pub const JUMP_TO_TARGETS: &str = "Jump to Targets of Selected Cues";
pub const FIND_MISSING: &str = "Find Missing Files\u{2026}";

pub const ENTER_FULL_SCREEN: &str = "Enter Full Screen";
pub const EXIT_FULL_SCREEN: &str = "Exit Full Screen";
pub const INSPECTOR: &str = "Inspector";
pub const CUE_TOOLBAR: &str = "Cue Toolbar";
pub const GO_AREA: &str = "GO Area";
pub const TOOLBOX: &str = "Toolbox";
pub const SIDEBAR: &str = "Sidebar";
pub const SIDEBAR_TAB: &str = "Switch Sidebar Between Lists and Active Cues";
pub const WARNINGS: &str = "Warnings";
pub const SELECT_CUE: &str = "Select Cue\u{2026}";
pub const SELECT_NEXT: &str = "Select Next";
pub const SELECT_PREVIOUS: &str = "Select Previous";
pub const NEXT_TAB: &str = "Select Next Inspector Tab";
pub const PREVIOUS_TAB: &str = "Select Previous Inspector Tab";
pub const MOVE_PLAYHEAD_TO_CUE: &str = "Move Playhead to Cue\u{2026}";
pub const PLAYHEAD_NEXT: &str = "Move Playhead to Next Cue";
pub const PLAYHEAD_PREVIOUS: &str = "Move Playhead to Previous Cue";
pub const NEXT_SEQUENCE: &str = "Move Playhead to Next Sequence";
pub const PREVIOUS_SEQUENCE: &str = "Move Playhead to Previous Sequence";
pub const MOVE_DOWN: &str = "Move Selected Cues Down";
pub const MOVE_UP: &str = "Move Selected Cues Up";
pub const EDIT_MODE: &str = "Enter Edit Mode";
pub const SHOW_MODE: &str = "Enter Show Mode";

pub const MINIMIZE: &str = "Minimize";
pub const ZOOM: &str = "Zoom";
pub const LAUNCHER: &str = "Launcher Window";
pub const STATUS: &str = "Workspace Status";
pub const OVERRIDES: &str = "Output Overrides";
pub const TIMECODE_STATUS: &str = "Timecode Status";
pub const BRING_ALL: &str = "Bring All to Front";

pub const ABOUT: &str = "About openLab";
pub const CRASH_REPORTS: &str = "Show Crash Reports in Explorer";
pub const LICENCES: &str = "Licences...";

/// "Edit Template for Audio Cues…".
pub fn edit_template(kind: &str) -> String {
    format!("Edit Template for {} Cues\u{2026}", super::kind(kind))
}

/// "New Audio Cue".
pub fn new_cue(kind: &str) -> String {
    format!("New {} Cue", super::kind(kind))
}
