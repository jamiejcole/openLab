// SPDX-License-Identifier: GPL-3.0-or-later

//! Every word the app shows, in one place. Our own words: names are like the macOS app's.

use openlab_core::protocol::{ErrorCode, WireCueState};
use openlab_core::video_probe::{ProbeReport, StillFormat, VideoCodec};
use openlab_core::{
    AudioDomain, ContinueMode, CueColor, CurveType, DevampMode, FadeCurve, FadeMode, GroupMode,
    NetworkFadeType, OthersScope, RowSize, SecondTrigger, StepName, TimecodeRate, Weekday,
};

use crate::client::Failure;
use crate::cues::Field;
use crate::reattach::Reattached;
use crate::supervisor::{Alarm, CannotStart};
use crate::ui::actions::Action;
use crate::ui::inspector::Tab;

pub mod collab;
pub mod desktop;
pub mod effects;
pub mod format;
pub mod menu;
pub mod problems;
pub mod settings;
pub mod spoken;
pub mod templates;
pub mod timecode;
pub mod updates;

pub use problems::{
    Item, Label, named_detail, nothing_to_fade, problem, reason, warning, warning_detail,
};

pub const APP_NAME: &str = "openLab";

// Taking workspaces up again after the engine went
pub const REATTACH_NO_AUTOSAVE: &str =
    "It was never saved and has no autosave, so there is nothing to reopen.";
pub const REATTACH_NOT_SEEN: &str = "The engine stopped before its window came. Open it again, or look in File > Recover Autosaves.";
pub const REATTACH_NOT_OPENED: &str =
    "The engine did not open it. Try opening it again with File > Open.";

// Cues
pub const NO_PATCH: &str =
    "The workspace has no audio patch to play it on. Add one in Workspace Settings > Audio.";
pub const NOT_MEDIA: &str = "openLab cannot play that. Drop audio, movie or picture files.";
pub const NO_TARGET_KIND: &str = "This kind of cue has no target.";
pub const SELF_TARGET: &str = "A cue cannot target itself.";
pub const WRONG_TARGET: &str = "This cue cannot act on that kind of target.";
pub const UNKNOWN_TARGET: &str = "No cue, cue list or cart has that number.";
pub const NUMBER_TAKEN: &str = "Another cue has that number.";
pub const BAD_TIME: &str = "Type a time as seconds, or as 1:30 or 1:02:03.5.";
pub const DECIMAL_COMMA: &str = "Use a point for parts of a second, not a comma.";
pub const FIXED_DURATION: &str = "The length of this cue comes from its file.";

/// A cue type's name, from its wire name.
pub fn kind(kind: &str) -> &'static str {
    match kind {
        "audio" => "Audio",
        "mic" => "Mic",
        "video" => "Video",
        "text" => "Text",
        "timecode" => "Timecode",
        "group" => "Group",
        "memo" => "Memo",
        "wait" => "Wait",
        "fade" => "Fade",
        "start" => "Start",
        "stop" => "Stop",
        "pause" => "Pause",
        "load" => "Load",
        "reset" => "Reset",
        "devamp" => "Devamp",
        "go_to" => "Go To",
        "target" => "Target",
        "arm" => "Arm",
        "disarm" => "Disarm",
        "network" => "Network",
        "midi" => "MIDI",
        _ => "Cue",
    }
}

/// A cue's type as its picture shows it: a group's with its mode.
pub fn cue_type(cue: &openlab_core::CueKind) -> String {
    match cue {
        openlab_core::CueKind::Group { mode, .. } => {
            format!("{}, {}", kind(cue.type_name()), group_mode(*mode).0)
        }
        _ => kind(cue.type_name()).to_owned(),
    }
}

pub fn wait_name(length: &str) -> String {
    format!("wait {length}")
}

/// The name an unnamed cue takes from the cue it acts on.
pub fn name_after_target(kind: &str, stops: bool, target: &str) -> String {
    if stops {
        format!("fade and stop {target}")
    } else {
        format!("{} {target}", self::kind(kind).to_lowercase())
    }
}

/// Why something did not work, as a sentence.
pub fn failure(failure: &Failure) -> String {
    if let Failure::Engine(body) = failure
        && let Some(text) = collab::refused(body)
    {
        return text;
    }
    let words = match failure {
        Failure::NotConnected | Failure::Disconnected => {
            "openLab cannot reach its engine right now. Wait for it to restart, then try again."
        }
        Failure::CalledOff => "Not done: everything was stopped first.",
        Failure::ShowMode => "Cues cannot be edited in Show Mode.",
        Failure::Timeout => "The engine did not answer in time. Try again in a moment.",
        Failure::Unreadable(_) => {
            "Something unexpected went wrong. Try again; if it keeps happening, check the log."
        }
        Failure::Engine(body) => match body.code {
            ErrorCode::NotFound => "The file cannot be found. It may have been moved or deleted.",
            ErrorCode::AlreadyOpen => "That workspace is already open.",
            ErrorCode::Io => {
                "A file could not be read or written. Check that the drive is connected, then try again."
            }
            ErrorCode::BadShowFile => {
                "The file is damaged or is not an openLab workspace. Open a backup copy if you have one, or look in File > Recover Autosaves."
            }
            ErrorCode::ShowFileTooNew => {
                "It was saved by a newer version of openLab. Update openLab, then open it again."
            }
            ErrorCode::Overdue => {
                "Not done: the engine was held up and got to it too late. Try again."
            }
            // The engine says why in words meant to be read.
            ErrorCode::CommandRefused => return problems::refusal(&body.message),
            _ => {
                "Something unexpected went wrong. Try again; if it keeps happening, check the log."
            }
        },
    };
    words.to_owned()
}

/// Why an edit was not made, as the footer says it.
pub fn edit_failure(failure: &Failure) -> String {
    match failure {
        Failure::Engine(body) if body.code == ErrorCode::CommandRefused => {
            format!("That change was not made: {}", body.message)
        }
        other => self::failure(other),
    }
}

/// An alarm's headline and what it means.
pub fn alarm(alarm: &Alarm) -> (&'static str, String) {
    match alarm {
        Alarm::EngineStopped { crashed } => (
            if *crashed {
                "The engine crashed"
            } else {
                "The engine stopped"
            },
            "The cues that were playing have stopped. openLab is starting a new engine and reopening your workspaces. Check the cue list before the next GO.".to_owned(),
        ),
        Alarm::NotResponding => (
            "The engine is not responding",
            "The engine is not answering, but it was not stopped: sound may still be playing. Wait a moment. If it stays stuck, end openlab-engine in Task Manager and open openLab again.".to_owned(),
        ),
        Alarm::NewEngineNotAnswering => (
            "The engine is not responding",
            "A new engine has started but is not answering. Nothing is playing on it. If it stays silent, openLab will stop it and start another.".to_owned(),
        ),
        Alarm::StartTimedOut => (
            "The engine could not be started",
            "The engine did not start in time. openLab is stopping it and trying again.".to_owned(),
        ),
        Alarm::StillStopping => (
            "The engine is still shutting down",
            "The old engine is still closing. openLab will start a new one as soon as it is done. If it stays stuck, end openlab-engine in Task Manager.".to_owned(),
        ),
        Alarm::CannotStart(why) => (
            "The engine could not be started",
            match why {
                CannotStart::Version => "The engine does not match this copy of openLab, so no show can play. Reinstall openLab.".to_owned(),
                CannotStart::CrashLoop => "The engine keeps stopping, so nothing can play. openLab will try again in a minute. If it keeps happening, restart the computer.".to_owned(),
                CannotStart::Missing => "The engine program, openlab-engine, is not beside the app. Reinstall openLab.".to_owned(),
                CannotStart::Spawn(error) => format!("The engine program could not be started: {error}. Close openLab and open it again."),
                CannotStart::Unkillable => "openLab could not stop an engine that is not answering, so it cannot start a new one. Sound may still be playing from it. Restart the computer when the show allows.".to_owned(),
            },
        ),
    }
}

// Load to Time's bar
pub const LOAD_BAR: &str = "Load to Time";
pub const LOAD_BAR_HINT: &str = "00:00.00";
pub const LOAD_BAR_FIELD: &str = "Time to load the standing-by cue to";
pub const LOAD_BAR_SLIDER: &str = "Scrub the standing-by cue";
pub const LOAD_BAR_NOTHING: &str = "No cue is standing by. Select a cue to stand it by.";

// The cue list
pub const NUMBER: &str = "Number";
pub const NAME: &str = "Name";
pub const TARGET: &str = "Target";
pub const PRE_WAIT: &str = "Pre-Wait";
pub const DURATION: &str = "Duration";
pub const POST_WAIT: &str = "Post-Wait";
pub const CONTINUE: &str = "Continue";
pub const NO_TARGET: &str = "?";
pub const SHOW_LEFT: &str = "Show the time left";
pub const SHOW_GONE: &str = "Show the time gone";
pub const LIST_EMPTY: &str =
    "This cue list is empty. Add a cue from the toolbar, or drop audio or video files here.";
pub const CUE_GONE: &str = "a deleted cue";
pub const BROKEN_INSIDE: &str = "A cue in this group has a problem.";
/// The menu of a row or tile, for the cues chosen and the one clicked.
pub const ROW_EDIT: &str = "Edit";
pub const ROW_PREVIEW: &str = "Preview";
pub const ROW_LOAD: &str = "Load";
pub const ROW_PANIC: &str = "Panic";
pub const ROW_MOVE_PLAYHEAD: &str = "Move Playhead to This Cue";
pub const ROW_REVEAL_FILE: &str = "Show Cue\u{2019}s File in Explorer";
pub const ROW_OPEN_FILE: &str = "Open Cue\u{2019}s File in Its Default App";
pub const ROW_FIND_FILE: &str = "Find Missing File\u{2026}";
pub const ROW_USE_SECOND_COLOUR: &str = "Switch to second color once started";
pub const ROW_SECOND_COLOUR: &str = "Second Color";

/// A list row for a screen reader.
pub fn row(title: &str, state: WireCueState, playhead: bool, held_back: bool) -> String {
    let mut out = title.to_owned();
    if state != WireCueState::Idle {
        out.push_str(", ");
        out.push_str(self::state(state));
    }
    if playhead {
        out.push_str(", standing by");
    }
    if held_back {
        out.push_str(", output switched off");
    }
    out
}

pub const HELD_BACK: &str =
    "Its output is switched off in Output Overrides: it runs and sends nothing.";
/// Ends what a cue crossfading out is read out as.
pub const ROW_CROSSFADING: &str = ", crossfading out";
/// Ends what an auditioning cue's row is read out as.
pub const ROW_AUDITIONING: &str = ", auditioning";
pub const AUDITIONING: &str = "Auditioning";
/// What an Active Cues row leads with: a preview with no run of its own, and a cue in its
/// post-wait.
pub const PREVIEWING: &str = "Previewing";
pub const POST_WAITING: &str = "Post-waiting";
pub const AUDITIONING_PAUSED: &str = "Auditioning, paused";
pub const GO_AUDITIONS: &str = "Always audition is on: this tries cues on the audition outputs. The footer names what still goes out in the show. Turn it off in the Tools menu on the computer that runs the show.";
/// The GO button's word while always audition is on.
pub const GO_TRY: &str = "TRY";
pub const FOOTER_AUDITION_SHOW: &str = "show outputs";
pub const FOOTER_AUDITION_NONE: &str = "no output";
pub const FOOTER_AUDITION_TIP: &str = "GO and Preview in this window audition. Cue hotkeys, cart tiles, MIDI and OSC still play in the show.";

pub fn footer_audition(place: &str) -> String {
    format!("Always audition \u{b7} audio: {place}")
}

/// The kinds of cue that go out in the show all the same, then where sound goes unless it is one
/// of them.
pub fn footer_audition_in_show(kinds: &str, place: Option<&str>) -> String {
    let words = format!("Always audition \u{b7} in show: {kinds}");
    match place {
        Some(place) => format!("{words} \u{b7} audio: {place}"),
        None => words,
    }
}

/// An audition patch nothing can be heard through now.
pub fn footer_audition_away(patch: &str) -> String {
    format!("{patch} (unavailable)")
}

/// A kind of cue in the footer's list of those that go out in the show.
pub fn audition_kind(row: openlab_core::AuditionRow) -> &'static str {
    use openlab_core::AuditionRow as Row;
    match row {
        Row::Audio { .. } => "audio",
        Row::Video { .. } => "video",
        Row::Midi { .. } => "MIDI",
        Row::Timecode { .. } => "timecode",
        Row::Network { .. } => "network",
        Row::PatchCues { .. } => "patches",
    }
}

pub const FOOTER_OUTPUT_OVERRIDE: &str = "Output override on";
/// Network output that is off, by where it goes.
pub const EXTERNAL_OUTPUT_OFF: &str = "Network output to other devices off";
pub const LOCAL_OUTPUT_OFF: &str = "Network output to this computer off";
pub const ALL_OUTPUT_OFF: &str = "All network output off";
pub const FOOTER_INPUT_OVERRIDE: &str = "MIDI input override on";
pub const FOOTER_TIMECODE_INPUT_OVERRIDE: &str = "Timecode input override on";
pub const EXTERNAL_INPUT_OFF: &str = "Outside OSC off";
pub const LOCAL_INPUT_OFF: &str = "Local OSC off";
pub const EXTERNAL_INPUT_OFF_LONG: &str = "OSC from other devices is off in Output Overrides: remotes do nothing here, but for a stop of everything.";
pub const LOCAL_INPUT_OFF_LONG: &str = "OSC from this computer is off in Output Overrides: it does nothing here, but for a stop of everything.";
pub const ALL_INPUT_OFF_LONG: &str =
    "All OSC is off in Output Overrides: it does nothing here, but for a stop of everything.";

/// A cue's state, then why, as its mark's tooltip says it.
pub fn state_reason(cue: WireCueState, why: &str) -> String {
    format!("{}: {why}", state_title(cue))
}

/// [`state`] as it starts a line.
pub fn state_title(cue: WireCueState) -> String {
    let state = state(cue);
    let (first, rest) = state.split_at_checked(1).unwrap_or((state, ""));
    format!("{}{rest}", first.to_uppercase())
}

pub fn state(state: WireCueState) -> &'static str {
    match state {
        WireCueState::Idle => "not playing",
        WireCueState::Loaded => "loaded",
        WireCueState::PreWaiting => "in its pre-wait",
        WireCueState::Running => "playing",
        WireCueState::PostWaiting => "in its post-wait",
        WireCueState::Paused => "paused",
        WireCueState::Fading => "fading",
        WireCueState::Stopping => "stopping",
        WireCueState::Broken => "broken",
    }
}

pub fn field(field: Field) -> &'static str {
    match field {
        Field::Number => NUMBER,
        Field::Name => NAME,
        Field::Target => TARGET,
        Field::PreWait => PRE_WAIT,
        Field::Duration => DURATION,
        Field::PostWait => POST_WAIT,
    }
}

pub fn continue_mode(mode: ContinueMode) -> &'static str {
    match mode {
        ContinueMode::DoNotContinue => "Do not continue",
        ContinueMode::AutoContinue => "Auto-continue",
        ContinueMode::AutoFollow => "Auto-follow",
    }
}

pub fn colour(colour: CueColor) -> &'static str {
    match colour {
        CueColor::None => "None",
        CueColor::Red => "Red",
        CueColor::Orange => "Orange",
        CueColor::Yellow => "Yellow",
        CueColor::Green => "Green",
        CueColor::Cyan => "Cyan",
        CueColor::Blue => "Blue",
        CueColor::Purple => "Purple",
        CueColor::Magenta => "Magenta",
        CueColor::DarkRed => "Dark red",
        CueColor::Apricot => "Apricot",
        CueColor::Olive => "Olive",
        CueColor::DarkGreen => "Dark green",
        CueColor::LightBlue => "Light blue",
        CueColor::Navy => "Navy",
        CueColor::Indigo => "Indigo",
        CueColor::Lilac => "Lilac",
        CueColor::Plum => "Plum",
        CueColor::Raspberry => "Raspberry",
        CueColor::Pink => "Pink",
        CueColor::Grey => "Gray",
    }
}

pub fn row_size(size: RowSize) -> &'static str {
    match size {
        RowSize::Small => "Small",
        RowSize::Medium => "Medium",
        RowSize::Large => "Large",
    }
}

// Menus

pub fn action(action: Action) -> &'static str {
    match action {
        Action::New => "New Workspace",
        Action::Open => "Open...",
        Action::OpenRecent(_) => menu::OPEN_RECENT,
        Action::ClearRecent => menu::CLEAR_RECENT,
        Action::ForgetRecent(_) => LAUNCHER_FORGET,
        Action::Recover => "Recover Autosaves...",
        Action::Find => "Find...",
        Action::FindNext => "Find Next",
        Action::FindPrevious => "Find Previous",
        Action::NewFromQlab => "New from QLab Workspace...",
        Action::ChooseTemplate => menu::NEW_FROM_TEMPLATE,
        Action::FromTemplate(_) => menu::TEMPLATES_NEW,
        Action::SaveAsTemplate | Action::StoreTemplate => menu::SAVE_AS_TEMPLATE,
        Action::ManageTemplates => menu::MANAGE_TEMPLATES,
        Action::ListTemplates | Action::TemplateReturn => menu::TEMPLATES,
        Action::CopyMedia => "Copy Media into Show Folder",
        Action::ShowWorkspace => menu::SHOW_WORKSPACE,
        Action::FindMissing => "Find Missing Files...",
        Action::Preferences => "Preferences...",
        Action::Overrides => "Output Overrides",
        Action::TimecodeStatus => menu::TIMECODE_STATUS,
        Action::About => "About openLab",
        Action::LookForUpdate => updates::LOOK,
        Action::Help => HELP_ITEM,
        Action::CrashReports => menu::CRASH_REPORTS,
        Action::Licences => menu::LICENCES,
        Action::Close => "Close Workspace",
        Action::CloseAll => "Close All",
        Action::Save => "Save",
        Action::SaveAs => "Save As...",
        Action::Settings => "Workspace Settings...",
        Action::SettingsPage(page) => page.name(),
        Action::Quit => "Exit",
        Action::Undo => "Undo",
        Action::Redo => "Redo",
        Action::Cut => "Cut",
        Action::Copy => "Copy",
        Action::Paste => "Paste",
        Action::PasteProperties => "Paste Properties\u{2026}",
        Action::PasteMatchStyle => menu::PASTE_MATCH_STYLE,
        Action::Format(item) => format_item(item),
        Action::CutText => menu::CUT,
        Action::CopyText => menu::COPY,
        Action::PasteText => menu::PASTE,
        Action::SelectText => menu::SELECT_ALL,
        Action::Delete => "Delete",
        Action::Connect => collab::CONNECT_TITLE,
        Action::SelectAll => "Select All",
        Action::Add(kind) => self::kind(kind),
        Action::Go => "GO",
        Action::PauseAll => "Pause All",
        Action::ResumeAll => "Resume All",
        Action::ResetAll => "Reset All",
        Action::StopAll => "Stop All",
        Action::Panic => "Panic",
        Action::PauseResumeSelected => "Pause or Resume Selected",
        Action::PanicSelected => "Panic Selected",
        Action::LoadSelected => "Load Selected",
        Action::PreviewSelected => "Preview Selected",
        Action::AuditionGo => "Audition GO",
        Action::AuditionPreview => "Audition Preview",
        Action::AlwaysAudition => menu::ALWAYS_AUDITION,
        Action::BlackOutDesktops => menu::BLACK_OUT_DESKTOPS,
        Action::RestoreDesktops => menu::RESTORE_DESKTOPS,
        Action::FollowSelection => collab::FOLLOW,
        Action::LoadToTime => "Load to Time...",
        Action::Renumber => "Renumber Selected...",
        Action::DeleteNumbers => "Remove Numbers of Selected",
        Action::JumpToTargets => "Go to Target",
        Action::ShuffleGroup => menu::SHUFFLE_GROUP,
        Action::OpenTarget => menu::OPEN_TARGET,
        Action::RevealTarget => ROW_REVEAL_FILE,
        Action::EditTemplate => menu::EDIT_TEMPLATE,
        Action::PasteLevels => menu::PASTE_LEVELS,
        Action::PasteFadeShape => menu::PASTE_FADE_SHAPE,
        Action::TakeLevels => menu::TAKE_LEVELS,
        Action::TakeGeometry => menu::TAKE_GEOMETRY,
        Action::HighlightRelated => menu::HIGHLIGHT_RELATED,
        Action::RevertFade => menu::REVERT_FADE,
        Action::LiveFadePreview => menu::LIVE_FADE_PREVIEW,
        Action::ToggleInspector => "Inspector",
        Action::ToggleToolbar => "Cue Types",
        Action::ToggleMasthead => "GO Area",
        Action::ToggleToolbox => "Toolbox",
        Action::ToggleSidebar => "Lists and Active Cues",
        Action::ShowLists => "Cue Lists",
        Action::ShowActive => "Active Cues",
        Action::SwitchSidebar => menu::SIDEBAR_TAB,
        Action::Warnings => "Warnings",
        Action::Log => "Workspace Status",
        Action::SelectCue => "Select Cue...",
        Action::MovePlayheadToCue => "Move Playhead to Cue...",
        Action::SelectNext => "Select Next",
        Action::SelectPrevious => "Select Previous",
        Action::PlayheadNext => "Playhead Down",
        Action::PlayheadPrevious => "Playhead Up",
        Action::NextSequence => menu::NEXT_SEQUENCE,
        Action::PreviousSequence => menu::PREVIOUS_SEQUENCE,
        Action::MoveUp => "Move Up",
        Action::MoveDown => "Move Down",
        Action::NextTab => "Next Inspector Tab",
        Action::PreviousTab => "Previous Inspector Tab",
        Action::EditMode => "Edit Mode",
        Action::ShowMode => "Show Mode",
        Action::OpenGroups => "Open All Groups",
        Action::CloseGroups => "Close All Groups",
        Action::Launcher => menu::LAUNCHER,
        Action::Minimize => menu::MINIMIZE,
        Action::Zoom => menu::ZOOM,
        Action::FullScreen => menu::ENTER_FULL_SCREEN,
        Action::BringAllToFront => menu::BRING_ALL,
        Action::Edit(field) => self::field(field),
        Action::EditNotes => NOTES,
        Action::CycleContinue => CONTINUE,
        Action::ToggleFlag => FLAGGED,
        Action::CycleTargetType => TARGET,
    }
}

/// Undo or Redo with what it would take back.
pub fn undo(action: Action, step: Option<StepName>) -> String {
    let name = self::action(action);
    match step.and_then(|s| serde_json::to_value(s).ok()) {
        Some(serde_json::Value::String(step)) => format!("{name} {}", step.replace('_', " ")),
        _ => name.to_owned(),
    }
}

pub fn chord(ctrl: bool, alt: bool, shift: bool, key: &str) -> String {
    let mut out = String::new();
    for (on, name) in [(ctrl, "Ctrl+"), (alt, "Alt+"), (shift, "Shift+")] {
        if on {
            out.push_str(name);
        }
    }
    out.push_str(key);
    out
}

/// A hotkey as the inspector shows it.
pub fn hotkey(hotkey: &openlab_core::Hotkey) -> String {
    let m = hotkey.modifiers;
    let mut key = hotkey.key.clone();
    if let Some(first) = key.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    let mac = if m.control { "Control+" } else { "" };
    format!("{mac}{}", chord(m.command, m.alt, m.shift, &key))
}

// The window
/// Beside the tabs of a list or cart that its triggers do not start.
pub const LIST_DISARMED: &str = "Disarmed: its triggers do not start it";

pub fn sidebar_disarmed(list: &str) -> String {
    format!("{list} is disarmed: its triggers do not start it. GO on it still works.")
}

/// The standing-by line while GO is on another list than the one shown.
pub fn standby_elsewhere(list: &str, cue: &str) -> String {
    format!("GO on {list}: {cue}")
}

pub fn go_elsewhere(list: &str) -> String {
    format!("GO is on the list \u{201c}{list}\u{201d}")
}

pub const NOTHING_STANDING_BY: &str = "No cue standing by";
pub const MODE_EDIT: &str = "Edit";
pub const MODE_SHOW: &str = "Show";

pub fn window_title(name: &str, list: &str, dirty: bool, show: bool) -> String {
    let mark = if dirty { "*" } else { "" };
    let mode = if show { " (Show Mode)" } else { "" };
    format!("{mark}{name} - {list}{mode} - {APP_NAME}")
}

/// "3 cues in 1 list", and with carts "3 cues in 1 list and 1 cart".
pub fn cue_count(cues: usize, lists: usize, carts: usize) -> String {
    let cue = if cues == 1 { "cue" } else { "cues" };
    let list = if lists == 1 { "list" } else { "lists" };
    if carts == 0 {
        return format!("{cues} {cue} in {lists} {list}");
    }
    let cart = if carts == 1 { "cart" } else { "carts" };
    format!("{cues} {cue} in {lists} {list} and {carts} {cart}")
}

pub fn left_out(count: usize) -> String {
    if count == 1 {
        "1 file was left out: openLab cannot play it.".to_owned()
    } else {
        format!("{count} files were left out: openLab cannot play them.")
    }
}

/// Files past the most one drop makes cues of.
pub fn dropped_over(count: usize, made: usize) -> String {
    let made = if made == 1 {
        "1 cue"
    } else {
        &format!("{made} cues")
    };
    if count == 1 {
        format!("One drop makes {made} at most: 1 more file was left out.")
    } else {
        format!("One drop makes {made} at most: {count} more files were left out.")
    }
}

pub const READING_FOLDER: &str = "Reading the dropped folder\u{2026}";

/// The end of a [`READING_FOLDER`].
pub fn folder_read(made: usize) -> String {
    if made == 1 {
        "1 cue was made from the dropped folder.".to_owned()
    } else {
        format!("{made} cues were made from the dropped folder.")
    }
}

pub const NOTHING_IN_FOLDER: &str = "The dropped folder holds nothing openLab can play.";
pub const FOLDER_CUT: &str = "Not everything in the dropped folder could be read.";
pub const DROP_UNANSWERED: &str = "Not everything dropped was added: its disk is not responding.";
pub const DROP_PLACE_GONE: &str =
    "The files were not added: the list or group they were dropped in is gone.";

pub const NO_TARGET_TYPE: &str =
    "Only Fade and Reset cues can act on a patch, and only where the workspace has one.";
pub const SAVED: &str = "Saved.";
pub const NOTHING_TO_PASTE: &str = "The clipboard holds no cues.";
pub const TOO_MUCH_TO_COPY: &str = "That is too much to copy at once. Copy fewer cues at a time.";

pub fn copied(copied: u64, failed: u64) -> String {
    let files = |n: u64| {
        if n == 1 {
            "1 file".to_owned()
        } else {
            format!("{n} files")
        }
    };
    if failed > 0 {
        format!(
            "{} could not be copied into the show folder; the cues use them where they are.",
            files(failed)
        )
    } else {
        format!("{} copied into the show folder.", files(copied))
    }
}

// The sidebar
pub const NEW_LIST: &str = "New List";
pub const RENAME: &str = "Rename List\u{2026}";
pub const DELETE_LIST: &str = "Delete";
pub fn list_warnings(count: usize) -> String {
    format!("Warnings ({count})")
}
pub const PAUSE: &str = "Pause";
pub const RESUME: &str = "Resume";
pub const PANIC_CUE: &str = "Fade out and stop";

pub use openlab_core::new_list_name as list_name;

// Carts
pub const NEW_CART: &str = "New Cart";
pub use openlab_core::new_cart_name as cart_name;
/// An empty tile, as a screen reader names it: where it is.
pub fn empty_tile(row: u16, column: u16) -> String {
    format!("Empty tile, row {row}, column {column}")
}
/// A tile's start button, named by its cue.
pub fn start_tile(title: &str) -> String {
    format!("Start {title}")
}
pub const GROUP_IN_CART: &str = "A cart cannot hold a Group cue. Put the group in a cue list and start it from the cart with a Start cue.";
pub const TILE_TAKEN: &str = "That tile already holds a cue.";
pub const GRID_TAB: &str = "Grid Size";
pub const GRID_SIZE: &str = "Tiles in this cart:";
pub const GRID_ROWS: &str = "Rows";
pub const GRID_COLUMNS: &str = "Columns";
pub const GRID_RANGE: &str = "A cart has 1 to 15 rows and 1 to 15 columns.";

pub fn elapsed(elapsed: &str, remaining: Option<&str>) -> String {
    match remaining {
        Some(left) => format!("{elapsed} gone, {left} left"),
        None => format!("{elapsed} gone"),
    }
}

// The inspector
pub const INSPECT_NONE: &str = "Select a cue to see its settings.";
pub const MIXED: &str = "Mixed";
pub const NOTES: &str = "Notes";
pub const COLOUR: &str = "Colour";
pub const SECOND_COLOUR: &str = "Second color once started";
pub const FLAGGED: &str = "Flagged";
pub const AUTO_LOAD: &str = "Load ahead";
pub const ARMED: &str = "Armed";
pub const SKIP_DISARMED: &str = "Skip disarmed";
pub const FILE: &str = "File";
pub const NO_FILE: &str = "No file";
pub const CHOOSE: &str = "Choose\u{2026}";
pub const SHOW_TARGET: &str = "Show this cue in the list";
pub const FORMAT: &str = "Format";
pub const OUTPUT_PATCH: &str = "Output patch";
pub const PATCH_GONE: &str = "Deleted patch";
pub const DESTINATION_GONE: &str = "Deleted destination";
pub const START_TIME: &str = "Start time";
pub const END_TIME: &str = "End time";
pub const PLAY_TIMES: &str = "Play";
pub const PLAY_ENDLESS: &str = "Infinite loop";
pub const BAD_COUNT: &str = "Type a whole number of times, up to a million.";
pub const BAD_LEVEL: &str = "Type a level in dB.";
pub const BAD_CLOCK: &str =
    "Type a time of day as hours:minutes:seconds (10:30 is ten minutes thirty past midnight).";
pub const HOTKEY_ON: &str = "Hotkey on";
pub const HOTKEY_SET: &str = "Set hotkey";
pub const HOTKEY_CLEAR: &str = "Remove the hotkey";
pub const HOTKEY_PRESS: &str = "Press a key\u{2026}";
pub const HOTKEY_NONE: &str = "Click to set";
pub const HOTKEY_RESERVED: &str = "Esc and the arrow keys cannot be hotkeys.";
pub const HOTKEY_WORKSPACE: &str = "That key already has a use in this workspace.";
pub const HOTKEY_MENU: &str = "That key belongs to a menu command.";
pub const HOTKEY_UNUSABLE: &str = "That key cannot be a hotkey.";
pub const HOTKEY_TAKEN: &str = "Another cue already has that hotkey.";
pub const HOTKEY_TAKEN_LIST: &str = "A cue list or cart already has that hotkey.";
pub const CLOCK: &str = "Time of day";
pub const CLOCK_ON: &str = "Time of day on";
pub const CLOCK_FACE: &str = "Clock face";
pub const CLOCK_24: &str = "24-hour";
pub const CLOCK_AM: &str = "AM";
pub const CLOCK_PM: &str = "PM";
pub const WHEN_STARTS: &str = "As this cue's action starts:";
pub const WHEN_CART_STARTS: &str = "As this cart starts:";
pub const FADE_OTHERS: &str = "Fade out and stop";
pub const OVER: &str = "over";
pub const FADE_OTHERS_SCOPE: &str = "Which cues it fades out";
pub const FADE_OTHERS_TIME: &str = "Time to fade others out";
pub const DUCK_OTHERS: &str = "Duck the list's other audio cues while it runs";
pub const BOOST_OTHERS: &str = "Boost the list's other audio cues while it runs";
pub const DUCK_CART_OTHERS: &str = "Duck the cart's other audio cues while it runs";
pub const BOOST_CART_OTHERS: &str = "Boost the cart's other audio cues while it runs";
/// The tooltip of a cart's two boxes over.
pub const CART_ONLY_LOADS: &str =
    "Starting a cart only loads its cues, so it fades out and ducks nothing.";
pub const DUCK_BY: &str = "by";
pub const DUCK_LEVEL: &str = "Change in dB";
pub const DUCK_TIME: &str = "Time to change it";
pub const SECOND: &str = "When triggered a second time while playing";
pub const SECOND_ON_RELEASE: &str = "Second trigger on release";
/// Why that box is off.
pub const NOTHING_RELEASED: &str =
    "Switch on a hotkey or a MIDI note-on trigger first: only a key or note can be let go of.";

// The inspector's frame and its window (the macOS app's words)
pub const POP_OUT: &str = "Pop Out Inspector Window";
pub const POP_IN: &str = "Pop In Inspector Window";

pub const INSPECTOR_COLOUR: &str = "Color";
pub const TAKES_NO_TARGET: &str = "(takes no target)";
pub const TARGET_NONE: &str = "(no target)";
pub const TARGET_GONE: &str = "Its target no longer exists. Choose a new target.";
pub const NO_FILE_YET: &str = "No file yet: double-click here or use the folder button";
pub const FILE_MISSING: &str = "The file cannot be found. Choose it again.";
pub const FILE_UNSUPPORTED: &str = "This file cannot be played. Choose another.";
pub const CLEAR_TARGET: &str = "Clear target";
pub const REVEAL_FILE: &str = "Show in Explorer";
pub const PATCH_MISSING: &str = "Its patch no longer exists. Choose another.";

pub const VIDEO_FORMAT: &str = "Video format";
pub const OUTPUT_FORMAT: &str = "Output format";
pub const OUTPUT_FORMAT_NOT_CONNECTED: &str = "Device not connected";
pub const OUTPUT_FORMAT_NO_DEVICE: &str = "No device on this computer";

/// The output-format line: the outputs of the device a patch plays on and the rate it runs at,
/// either alone while the other is not known.
pub fn output_format(outputs: Option<u32>, sample_rate: Option<u32>) -> String {
    let count = outputs.map(|n| patch_outputs(n as usize));
    match (count, sample_rate) {
        (Some(count), Some(rate)) => format!("{count}, {} kHz", f64::from(rate) / 1000.0),
        (None, Some(rate)) => format!("{} kHz", f64::from(rate) / 1000.0),
        (Some(count), None) => count,
        (None, None) => String::new(),
    }
}
pub const NOT_READ: &str = "Not read";
pub const EDIT_PATCH: &str = "Edit\u{2026}";

// A Mic cue's I/O rows (the macOS app's words)
pub const MIC_INPUT: &str = "Audio input";
pub const MIC_EDIT_INPUT: &str = "Open the audio input patches in Workspace Settings";
pub const MIC_CHANNELS: &str = "Channels";
pub const MIC_FROM: &str = "from input";
pub const MIC_NEW_PATCH: &str = "New Input Patch On";
pub const MIC_SETTINGS: &str = "Audio Inputs Settings\u{2026}";
pub const MIC_PATCH_GONE: &str = "Deleted patch";
/// No patch, in the I/O tab's patch menus.
pub const IO_PATCH_NONE: &str = "None";

/// After the first input: how many inputs the patch's device has.
pub fn mic_inputs(n: u16) -> String {
    if n == 1 {
        "of 1 input".to_owned()
    } else {
        format!("of {n} inputs")
    }
}

/// An input patch as the input pop-up lists it: its name and the device it reads.
pub fn mic_patch_item(name: &str, device: &str) -> String {
    let name = if name.is_empty() {
        settings::UNTITLED_PATCH
    } else {
        name
    };
    format!("{name} \u{2013} {device}")
}

// Audio input devices, as a patch names its device
pub const INPUT_NO_DEVICE: &str = "No device";
pub const INPUT_SYSTEM: &str = "System input";
pub const INPUT_SYSTEM_NONE: &str = "none";

/// The system's input, with the device it is now.
pub fn input_system_now(device: &str) -> String {
    format!("System input: {device}")
}

pub fn input_not_connected(device: &str) -> String {
    format!("{device} (not connected)")
}

/// A new input patch's name with no device to name it after.
pub fn input_new_name(n: usize) -> String {
    format!("Input {n}")
}

// The Triggers tab's words (the macOS app's)
pub const TRIGGERS_HOTKEY: &str = "Hotkey:";
pub const TRIGGERS_MIDI: &str = "MIDI:";
pub const TRIGGERS_CLOCK: &str = "Time of day:";
pub const HOTKEY_CLEAR_BUTTON: &str = "Clear";
pub const DUCK_DB_OVER: &str = "dB over";
pub const CLOCK_DAYS: &str = "Days";
pub const CLOCK_EVERY_DAY: &str = "Every day";
pub const CLOCK_WEEKDAYS: &str = "Weekdays";
pub const CLOCK_WEEKENDS: &str = "Weekends";
pub const CLOCK_LAST_DAY: &str = "A time-of-day trigger needs at least one day.";
pub const MIDI_WAITING_MARK: &str = "\u{2026}";

pub fn weekday_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Sunday => "Sunday",
        Weekday::Monday => "Monday",
        Weekday::Tuesday => "Tuesday",
        Weekday::Wednesday => "Wednesday",
        Weekday::Thursday => "Thursday",
        Weekday::Friday => "Friday",
        Weekday::Saturday => "Saturday",
    }
}

pub fn midi_channel(n: u8) -> String {
    format!("Channel {n}")
}

pub fn inspector_window_title(workspace: &str, cue: &str) -> String {
    format!("{workspace} \u{2014} {cue}")
}

pub fn inspector_window_cues(workspace: &str, count: usize) -> String {
    format!("{workspace} \u{2014} {count} cues")
}

pub fn inspector_window_count(count: usize) -> String {
    match count {
        0 => "No selected cues".to_owned(),
        1 => "1 selected cue".to_owned(),
        n => format!("{n} selected cues"),
    }
}

// Targets
pub const TARGET_TYPE: &str = "Target type";
pub const TARGET_CUE: &str = "Cue";
pub const TARGET_PATCH_KIND: &str = "Patch";
pub const TARGET_PATCH: &str = "Target patch";
pub const PATCH_NONE: &str = "(no patch)";

// A Group's mode
pub const MODE_ABOUT: &str = "How starting this group starts the cues inside it.";
pub const PLAYLIST_LOOP: &str = "Loop playlist";
pub const PLAYLIST_SHUFFLE: &str = "Shuffle playlist";
pub const CROSSFADE: &str = "Crossfade cues";
pub const CROSSFADE_TIME: &str = "Crossfade time";
pub const CROSSFADE_RESET: &str = "Reset Fades";
pub const CROSSFADE_OUT: &str = "Outgoing cue";
pub const CROSSFADE_IN: &str = "Incoming cue";
pub const CROSSFADE_OUT_SHORT: &str = "Outgoing";
pub const CROSSFADE_IN_SHORT: &str = "Incoming";
pub const CROSSFADE_POINT: &str = "Point at";
pub const CROSSFADE_POINT_TIME: &str = "Time of the chosen point";
pub const CROSSFADE_LEVEL: &str = "level";
pub const CROSSFADE_POINT_LEVEL: &str = "Level of the chosen point";
pub const BAD_CROSSFADE_LEVEL: &str = "The level is a percentage from 0 to 100.";

/// A side of a crossfade with how long it takes, beside its curve menu.
pub fn crossfade_length(side: &str, seconds: f64) -> String {
    format!("{side}, {seconds:.1} s")
}

pub fn group_mode(mode: GroupMode) -> (&'static str, &'static str) {
    match mode {
        GroupMode::Timeline => (
            "Timeline",
            "Every child cue starts together, each after its own pre-wait, so the group plays as a timeline.",
        ),
        GroupMode::Playlist { .. } => (
            "Playlist",
            "One child cue plays at a time, in order. Loop, shuffle and crossfade are on the Playlist tab.",
        ),
        GroupMode::StartFirstAndEnter => (
            "Start first and enter",
            "Starts the first child cue and moves the playhead inside the group, so the next GO runs the second child.",
        ),
        GroupMode::StartFirstAndGoToNext => (
            "Start first",
            "Starts the first child cue and puts the playhead on the cue after the group.",
        ),
        GroupMode::StartRandom => (
            "Start random",
            "Starts one child cue picked at random, then puts the playhead on the cue after the group.",
        ),
    }
}

// Load, Target and Devamp cues
pub const LOAD_TO: &str = "Load target to time";
pub const NEW_TARGET: &str = "New target cue number";
pub const NEW_TARGET_ABOUT: &str =
    "When this cue runs, its target acts on that cue instead, until it is reset.";
pub const NEW_TARGET_IS_TARGET: &str =
    "The new target cannot be the cue whose target this cue changes.";
pub const DEVAMP_LEAVES: &str = "Leaves";
pub const DEVAMP_START_NEXT: &str = "Start next cue";
pub const DEVAMP_STOP: &str = "Stop target when its slice ends";

pub fn devamp_mode(mode: DevampMode) -> &'static str {
    match mode {
        DevampMode::CurrentSlice => "The loop now playing",
        DevampMode::LoopingCue => "The cue's own loop",
    }
}

// Levels
pub const SILENT: &str = "-inf";
pub const LEVEL_MAIN: &str = "main";
pub fn meter_name(output: u32) -> String {
    format!("Meter, output {}", output + 1)
}
pub const LEVEL_MAIN_NAME: &str = "Main level";
pub const LEVEL_INPUTS: &str = "inputs";
pub const LEVEL_ROUTES: &str = "crosspoints";
pub const MUTE: &str = "Mute";
pub const LEVEL_DEFAULTS: &str = "Set Default Levels";
pub const LEVEL_SILENT: &str = "Set All Silent";
pub const LEVEL_GANGS: &str = "Gangs";
pub const LEVEL_FADE_GANGS: &str = "Set Gangs";
pub const LEVEL_CLEAR_MUTES: &str = "Clear Mutes";
pub const LEVEL_FROM_TARGET: &str = "Set Levels from Target";
pub const LEVEL_EDIT_PATCH: &str = "Edit Patch";
/// A level that differs between the cues shown.
pub const MIXED_LEVEL: &str = "\u{2013}";
pub const LEVEL_ACTIVE: &str = "Fade this level";
pub const TRIM_ABOUT: &str = "The trim turns the whole cue up or down after its levels, to suit the room. No Fade cue changes it.";

pub const TRIM_TOO_HIGH: &str = "A trim cannot be above the workspace's highest level.";
pub const STOP_TARGET: &str = "Stop target when done";
pub const PREVIEW: &str = "Preview";
pub const LIVE_PREVIEW_ON: &str = "Live fade preview is on: edits to this Fade are heard and seen on its playing target. Click to turn it off.";
pub const LIVE_PREVIEW_OFF: &str =
    "Live fade preview is off: edits to this Fade wait until it runs. Click to turn it on.";
pub const FADE_MODE: &str = "Fade mode";

pub fn fade_mode(mode: FadeMode) -> &'static str {
    match mode {
        FadeMode::Absolute => "Absolute",
        FadeMode::Relative => "Relative",
    }
}

pub const CURVE_SHAPE: &str = "Curve shape";
pub const CURVE_STRENGTH: &str = "Strength";
pub const CURVE_DOMAIN: &str = "Level scale";
pub const CURVE_RESET: &str = "Reset Curve";
pub const CURVE_LOCK: &str = "Mirror the two curves";
pub const CURVE_RISING: &str = "Curve of a level going up";
pub const CURVE_FALLING: &str = "Curve of a level going down";
pub const BAD_STRENGTH: &str = "Type a strength from 0.01 to 100.";

pub fn curve_type(kind: CurveType) -> &'static str {
    match kind {
        CurveType::SCurve => "S-curve",
        CurveType::Custom => "Custom",
        CurveType::Parametric => "Parametric",
        CurveType::Linear => "Straight lines",
    }
}

pub fn audio_domain(domain: AudioDomain) -> &'static str {
    match domain {
        AudioDomain::Slider => "Fader",
        AudioDomain::Decibel => "Decibels",
        AudioDomain::Linear => "Amplitude",
    }
}

pub fn curve_readout(percent: f64, at: &str) -> String {
    format!("{percent:.1}% at {at}")
}

// Time & Loops
pub const TRIM_ORDER: &str = "The start must be at least 0.05 s before the end.";
pub const TRIM_SLICES: &str = "The trims must be at least 0.05 s outside the slices.";
pub const SLICE_PLACE: &str = "A slice needs at least 0.05 s on each side, inside the trims.";
pub const TOO_MANY_SLICES: &str = "A cue can have at most 254 slices.";

pub const WAVEFORM: &str = "Waveform";
pub const WAVEFORM_MISSING: &str = "The file cannot be found or cannot be read";
pub const WAVEFORM_FAILED: &str = "The waveform could not be read";
pub const WAVEFORM_STILL: &str = "A still image has no timeline";
pub const HOLD_AT_END: &str = "Keep last frame";
pub const RATE: &str = "Rate:";
pub const PLAYBACK_RATE: &str = "Playback rate";
pub const KEEP_PITCH: &str = "Keep pitch";
pub const BAD_RATE: &str =
    "Type a rate above 0, from 0.03 (slowest) to 33 (fastest). 1 plays the file as it is.";
pub const FADE_RATE: &str = "Change rate to:";
pub const FADE_RATE_TO: &str = "Rate to fade to";
pub const SLICE_COUNT: &str = "Slice count";
pub const DELETE_SLICES: &str = "Delete Slices";
pub const NEW_SLICE: &str = "New Slice";
pub const BUILT_IN_FADES: &str = "Built-in fades";
pub const FADE_SHAPE: &str = "Fade shape";
pub const FADES_TO_TRIMS: &str = "Keep Fades to Start and End";
pub const STOP_PREVIEW: &str = "Stop preview";
pub const RESET_PREVIEW: &str = "Stop the preview and go back to the start";
pub const NEW_SLICES: &str = "New Slices";
pub const TRIM_START: &str = "Start";
pub const TRIM_END: &str = "End";
pub const ENDLESS_MARK: &str = "\u{221e}";
pub const STILL_FADE_IN: &str = "Fade in";
pub const STILL_FADE_OUT: &str = "Fade out";
pub const ZOOM_IN_ABOUT: &str = "Zoom in";
pub const ZOOM_OUT_ABOUT: &str = "Zoom out";

// Geometry
pub const GEOMETRY: &str = "Geometry";
pub const PLACEMENT: &str = "Placement";
pub const FULL_STAGE: &str = "Full stage";
pub const CUSTOM_PLACE: &str = "Custom";
pub const FILL_STYLE: &str = "Style";
pub const LAYER: &str = "Layer";
pub const LAYER_TOP: &str = "top";
pub const LAYER_BOTTOM: &str = "bottom";
pub const OPACITY: &str = "Opacity";
pub const SMOOTH: &str = "Smooth scaling";
pub const POSITION: &str = "Position";
pub const SCALE: &str = "Scale";
pub const SCALE_LOCK: &str = "Keep the scale's width and height equal";
pub const ROTATION: &str = "Rotation";
pub const CROP: &str = "Crop";
pub const ANCHOR: &str = "Anchor";
pub const STAGE_PREVIEW: &str = "The picture on its stage; drag to move it";
pub const NOT_A_NUMBER: &str = "That is not a number.";
pub const RANGE_POSITION: &str = "Position is from -65536 to 65536 pixels.";
pub const RANGE_SCALE: &str = "Scale is from -100 to 100.";
pub const RANGE_ROTATION: &str = "A turn about one axis is from -100000 to 100000 degrees.";
pub const RANGE_CROP: &str = "Crop is from 0 to 16384 pixels.";
pub const RANGE_ANCHOR: &str = "Anchor is from -65536 to 65536 pixels.";
pub const RANGE_OPACITY: &str = "Opacity is from 0 to 100 %.";
pub const RANGE_LAYER: &str = "Layer is a whole number from 0 (bottom) to 1000 (top).";
pub const NO_STAGE: &str = "No stage";
/// The I/O tab's stage pop-up: its stages' heading, then what opens the Video settings and what
/// adds a stage for the cue.
pub const STAGES_HEADING: &str = "Stages";
pub const STAGE_SETTINGS: &str = "Video Settings\u{2026}";
pub const STAGE_ADDED_FOR_CUE: &str = "New Stage";
pub const RESET: &str = "Reset";

pub fn fill_style(style: openlab_core::FillStyle) -> &'static str {
    match style {
        openlab_core::FillStyle::Fit => "Fit",
        openlab_core::FillStyle::Fill => "Fill",
        openlab_core::FillStyle::Stretch => "Stretch",
    }
}

/// A geometry field's name, as a screen reader says it.
pub fn geometry_field(field: crate::geometry::Field) -> String {
    use crate::geometry::Field;
    match field {
        Field::Layer => LAYER.to_owned(),
        Field::Opacity => "Opacity, percent".to_owned(),
        Field::X => "Position across, pixels".to_owned(),
        Field::Y => "Position up, pixels".to_owned(),
        Field::ScaleX => "Scale across".to_owned(),
        Field::ScaleY => "Scale up".to_owned(),
        Field::AnchorX => "Anchor across, pixels".to_owned(),
        Field::AnchorY => "Anchor up, pixels".to_owned(),
        Field::Crop(edge) => {
            let side = ["top", "bottom", "left", "right"]
                .get(edge)
                .copied()
                .unwrap_or("right");
            format!("Crop from the {side}, pixels")
        }
        Field::Turn(axis) => format!("Angle about {axis:?}"),
    }
}

pub fn axis(axis: openlab_core::Axis) -> &'static str {
    match axis {
        openlab_core::Axis::X => "X",
        openlab_core::Axis::Y => "Y",
        openlab_core::Axis::Z => "Z",
    }
}

pub fn reset_what(what: crate::geometry::Reset) -> String {
    format!("Reset the {}", format!("{what:?}").to_lowercase())
}

// Text
pub const TEXT_TAB: &str = "Text";
pub const TEXT_FIELD: &str = "Text cue's text";
pub const FONT: &str = "Font";
pub const FONT_SIZE: &str = "Font size";
/// The button that opens the font chooser, and what it is called.
pub const FONT_BUTTON: &str = "Aa";
pub const FONT_CHOOSER: &str = "Font, size and style";
pub const TEXT_COLOUR: &str = "Text colour";
pub const BACKGROUND: &str = "Background colour";
pub const NO_BACKGROUND: &str = "No background colour";
pub const TEXT_WIDTH: &str = "Width:";
pub const AUTO_WIDTH: &str = "auto";
pub const PICTURE_SIZE_INVALID: &str = "invalid size";
/// Beside a Text cue's size when its font is not on this computer.
pub fn font_missing(font: &str) -> String {
    format!("{font} is not installed; shown in another font")
}
pub const LINE_SPACING: &str = "Line Spacing:";
pub const TEXT_PREVIEW: &str = "Preview:";
/// An item of Edit > Format.
pub const fn format_item(item: crate::ui::format::Format) -> &'static str {
    use crate::ui::format::Format;
    match item {
        Format::ShowFonts => format::SHOW_FONTS,
        Format::Bold => format::BOLD,
        Format::Italic => format::ITALIC,
        Format::Underline => format::UNDERLINE,
        Format::Bigger => format::BIGGER,
        Format::Smaller => format::SMALLER,
        Format::ShowColours => format::SHOW_COLOURS,
        Format::CopyStyle => format::COPY_STYLE,
        Format::PasteStyle => format::PASTE_STYLE,
        Format::AlignLeft => format::ALIGN_LEFT,
        Format::AlignRight => format::ALIGN_RIGHT,
        Format::AlignCentre => format::ALIGN_CENTRE,
    }
}
pub const TOO_MANY_STYLES: &str =
    "This text has as many styled parts as one can hold, so the style was not changed.";
pub const RANGE_FONT_SIZE: &str = "A font size is from 1 to 1000 pixels.";
pub const RANGE_TEXT_WIDTH: &str = "Type a width in pixels, or auto for as wide as the text.";
pub const RANGE_LINE_SPACING: &str = "Line spacing is from 0.1 to 10.";

/// A Text cue picture's size, as wide by high.
pub fn picture_size(width: u32, height: u32) -> String {
    format!("{width}\u{d7}{height}")
}

pub fn text_align(align: openlab_core::TextAlign) -> &'static str {
    match align {
        openlab_core::TextAlign::Left => "Align left",
        openlab_core::TextAlign::Justified => "Justify",
        openlab_core::TextAlign::Right => "Align right",
        openlab_core::TextAlign::Centre | openlab_core::TextAlign::Invalid => "Centre",
    }
}

// I/O of Video and Text cues
pub const STAGE: &str = "Stage";
pub const VIDEO_CLOCK: &str = "Clock";
pub const VIDEO_CLOCK_TIP: &str = "The clock this cue plays by: the display's, for the smoothest picture, or the audio device of its patch, to stay in step with the other cues there";
pub const CLOCK_VIDEO: &str = "Video clock";
pub const CLOCK_AUDIO: &str = "Audio clock";
pub const STAGE_MONITOR: &str = "Monitor";
pub const STAGE_MONITOR_TIP: &str = "Open a monitor window: a live copy of this cue's stage picture, whether or not a display shows it";
pub const EDIT_STAGE: &str = "Edit\u{2026}";
pub const EDIT_STAGE_NAME: &str = "Open the stage's editor";
/// A stage as the stage pop-up names it: its name, then where it goes.
pub fn stage_title(name: &str, goes: &[String]) -> String {
    if goes.is_empty() {
        format!("{name} (not routed)")
    } else {
        format!("{name} ({})", goes.join(", "))
    }
}
/// A route that has no display, where a stage goes.
pub fn route_no_display(route: &str) -> String {
    format!("{route}: no display")
}
pub const SOUND_FORMAT: &str = "Sound format";
pub const FIRST_TRACK_PLAYS: &str = "The first track plays.";

pub fn audio_track(n: usize, format: &str) -> String {
    format!("Track {n}: {format}")
}

pub fn track_missing(n: usize) -> String {
    format!("Track {n} (not in the file)")
}

pub fn pixel_size(width: u32, height: u32) -> String {
    format!("{width} \u{d7} {height}")
}

fn video_codec(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "H.264",
        VideoCodec::Hevc => "HEVC",
        VideoCodec::ProRes => "ProRes",
        VideoCodec::Hap => "HAP",
        VideoCodec::HapAlpha => "HAP Alpha",
        VideoCodec::HapQ => "HAP Q",
    }
}

fn still_format(format: StillFormat) -> &'static str {
    match format {
        StillFormat::Png => "PNG",
        StillFormat::Jpeg => "JPEG",
        StillFormat::Tiff => "TIFF",
    }
}

/// A picture file as its probe read it: its codec, size and frame rate to three decimals (29.97,
/// 23.976), or its format and size.
pub fn picture_format(report: &ProbeReport) -> String {
    match report {
        ProbeReport::Video {
            codec,
            width,
            height,
            fps,
            ..
        } => format!(
            "{}, {}, {} fps",
            video_codec(*codec),
            pixel_size(*width, *height),
            crate::geometry::number((fps * 1000.0).round() / 1000.0)
        ),
        ProbeReport::Still {
            format,
            width,
            height,
        } => format!(
            "{} image, {}",
            still_format(*format),
            pixel_size(*width, *height)
        ),
        ProbeReport::Missing => "No file there".to_owned(),
        ProbeReport::Unsupported { reason } => reason.clone(),
    }
}

// A Fade's geometry
pub const TAKE_GEOMETRY: &str = "Take Geometry from Target";
pub const FADE_PREVIEW: &str = "The target's picture on its stage as the fade leaves it";
pub const TURN_DEGREES: &str = "Degrees to turn about the axis";
pub const ROTATION_TYPE: &str = "How the rotation turns the picture";

pub fn fade_value(which: crate::geometry::Fade) -> String {
    format!("Fade the {}", fade_value_short(which).to_lowercase())
}

pub fn fade_value_short(which: crate::geometry::Fade) -> &'static str {
    use crate::geometry::Fade;
    match which {
        Fade::Opacity => OPACITY,
        Fade::Position => POSITION,
        Fade::Scale => SCALE,
        Fade::Rotation => ROTATION,
    }
}

pub fn fade_reset(which: crate::geometry::Fade) -> String {
    format!("Reset the {}", fade_value_short(which).to_lowercase())
}

pub fn rotation_type(t: openlab_core::RotationType) -> &'static str {
    match t {
        openlab_core::RotationType::Orientation => "3D turn",
        openlab_core::RotationType::X => "Turn about X",
        openlab_core::RotationType::Y => "Turn about Y",
        openlab_core::RotationType::Z => "Turn about Z",
    }
}

// A Fade's path
pub const FADE_CURVE: &str = "Curve";
pub const FADE_PATH: &str = "Path";
pub const FADE_ALONG_CURVE: &str = "Fade along the curve";
pub const FADE_ALONG_PATH: &str = "Fade along a path";
pub const PATH_MOVES: &str = "Moves";
pub const PATH_CHOSEN: &str = "Chosen values:";
pub const PATH_X_AXIS: &str = "X axis:";
pub const PATH_Y_AXIS: &str = "Y axis:";
pub const PATH_ORIGIN: &str = "Where the axes cross";
pub const PATH_CANVAS: &str = "The path's canvas";
pub const PATH_WIDTH: &str = "Width:";
pub const PATH_HEIGHT: &str = "Height:";
pub const PATH_MERGE: &str = "Merge:";
/// The merge of a path with no length to come onto yet.
pub const PATH_NO_MERGE: &str = "---";
pub const PATH_SMOOTH: &str = "Rounded path";
pub const PATH_LOOP: &str = "Repeat path";
pub const PATH_ZOOM_OUT: &str = "Zoom the canvas out";
pub const PATH_ZOOM_IN: &str = "Zoom the canvas in";
pub const PATH_RESET: &str = "Remove every point of the path";
pub const PATH_POINT_X: &str = "The selected point's x";
pub const PATH_POINT_Y: &str = "The selected point's y";
pub const PATH_MIXED: &str = "(mixed)";
pub const PATH_TOO_MANY: &str = "A path holds at most 1000 points; no point was added.";
pub const PATH_BAD_SIZE: &str = "A side of the canvas is a number from 1 to 10000000.";
pub const PATH_BAD_MERGE: &str = "Merge is a number from 0 to 100 percent.";
pub const PATH_BAD_POINT: &str = "A point's value is a number between -10000000 and 10000000.";
pub const PATH_SELECT: &str = "Select: click a point, or drag a box round several";
pub const PATH_DRAW: &str =
    "Draw: click to add points, double-click to finish, Alt-click to add a point on the path";
pub const PATH_CIRCLE: &str = "Circle: drag to set its diameter, with Alt from its centre";
pub const PATH_FLIP_VERTICAL: &str = "Flip the selected points (all if none) top to bottom";
pub const PATH_FLIP_HORIZONTAL: &str = "Flip the selected points (all if none) left to right";
pub const PATH_TURN: &str = "Turn the selected points (all if none) a quarter turn clockwise, \
     with Alt the other way";
pub const PATH_REVERSE: &str = "Reverse the order of the selected points (all if none)";
pub const PATH_HELP: &str = "Keys and tools of the path's canvas";
pub const PATH_HELP_TITLE: &str = "Path canvas keys";
pub const PATH_HELP_TEXT: &str = "Select tool: click a point, Shift-click to add or drop one, \
     drag an empty place to select the points in a box, drag a point to move it with the others \
     selected, Shift-drag to keep to one direction.\n\
     Left and Right: the previous or next point. Up and Down: nudge the selected points by 1 \
     (Shift: 10); with Alt, Left and Right nudge too.\n\
     Delete: remove the selected points. Ctrl+A: select every point. Escape: select none, and \
     panic, as everywhere.\n\
     Draw tool: click to add a point at the end, double-click to finish and go back to the \
     select tool, Alt-click to add a point on the path.\n\
     Circle tool: drag to draw a ring of points; with Alt the press is its centre.\n\
     Scroll pans the canvas; Alt-scroll or the zoom buttons zoom.";

pub fn path_moves(moves: crate::fade_path::Moves) -> &'static str {
    use crate::fade_path::Moves;
    match moves {
        Moves::Nothing => "Nothing",
        Moves::Position => "Position",
        Moves::Chosen => "Chosen values",
    }
}

pub fn path_axis(axis: openlab_core::PathAxis) -> &'static str {
    use openlab_core::{PathAxis, RotationType};
    match axis {
        PathAxis::None => "Nothing",
        PathAxis::TranslationX => "Position x",
        PathAxis::TranslationY => "Position y",
        PathAxis::RotationX => rotation_type(RotationType::X),
        PathAxis::RotationY => rotation_type(RotationType::Y),
        PathAxis::RotationZ => rotation_type(RotationType::Z),
        PathAxis::ScaleX => "Scale x",
        PathAxis::ScaleY => "Scale y",
    }
}

pub fn path_origin(origin: openlab_core::PathOrigin) -> &'static str {
    use openlab_core::PathOrigin;
    match origin {
        PathOrigin::Centre => "Centre",
        PathOrigin::TopLeft => "Top left",
        PathOrigin::TopRight => "Top right",
        PathOrigin::BottomLeft => "Bottom left",
        PathOrigin::BottomRight => "Bottom right",
    }
}

// Paste Properties
pub const NOTHING_SELECTED: &str = "Select the cues to paste the properties onto.";
pub const NO_PROPERTIES: &str = "The selected cues can take none of the copied cue's properties.";
pub const PASTE_APPLY: &str = "Paste";
pub const PASTE_HINT: &str = "Space ticks the highlighted row";
pub const PASTE_QUICK: &str = "Quick sets:";
pub const PASTE_OPEN_WITH: &str = "Open with:";

/// A quick set's words in the list: a flip of its boxes, but for the two that tick or clear all.
pub fn paste_quick_set(preset: crate::paste::Preset) -> String {
    use crate::paste::Preset;
    match preset {
        Preset::All => "Tick all, or clear all".to_owned(),
        Preset::Clear => "Untick all".to_owned(),
        other => format!("Flip {}", paste_default_name(other)),
    }
}

/// A quick set's name, as the pop-up of the set the sheet opens with lists it.
pub fn paste_default_name(preset: crate::paste::Preset) -> String {
    use crate::paste::Preset;
    match preset {
        Preset::All => "every box",
        Preset::Clear => "untick all",
        Preset::Previous => "last applied set",
        Preset::AudioLevelsAndPatch => "audio levels with patch",
        Preset::VideoGeometry => "video placement",
        Preset::FadeCurve => "fade shape",
        Preset::AudioLevels => "audio volumes",
        Preset::AudioPatch => "audio output",
    }
    .to_owned()
}

pub fn paste_title(name: &str, count: usize) -> String {
    let name = if name.is_empty() {
        "the copied cue"
    } else {
        name
    };
    match count {
        1 => format!("Paste properties of {name} onto the selected cue"),
        n => format!("Paste properties of {name} onto {n} selected cues"),
    }
}

pub fn paste_category(category: crate::paste::Category) -> &'static str {
    use crate::paste::Category;
    match category {
        Category::Basics => "Basics",
        Category::Triggers => "Triggers",
        Category::Io => "Output",
        Category::TimeLoops => "Timing & loops",
        Category::Levels => "Levels",
        Category::Geometry => "Video geometry",
        Category::Text => "Text",
        Category::Fade => "Fade curve",
        Category::Mode => "Group mode",
        Category::LoadTime => "Load time",
        Category::Devamp => "Devamp",
        Category::Network => "Network message",
        Category::AudioEffects => effects::PASTE_CATEGORY,
        Category::VideoEffects => effects::PASTE_VIDEO_CATEGORY,
    }
}

pub fn paste_property(prop: crate::paste::Prop) -> &'static str {
    use crate::paste::Prop;
    match prop {
        Prop::Name => "Name",
        Prop::Notes => "Notes",
        Prop::PreWait => "Pre-wait",
        Prop::PostWait => "Post-wait",
        Prop::Duration => "Duration",
        Prop::ContinueMode => "Continue mode",
        Prop::Colour => "Color",
        Prop::SecondColour => "Second color",
        Prop::Flagged => "Flagged",
        Prop::AutoLoad => "Load ahead",
        Prop::Armed => "Armed",
        Prop::SkipIfDisarmed => "Skip when disarmed",
        Prop::FadeAndStopOthers => "Fade out and stop others",
        Prop::DuckOthers => "Duck or boost others",
        Prop::SecondTrigger => "When triggered again",
        Prop::SecondTriggerOnRelease => "Second trigger on release",
        Prop::WallClock => "Time-of-day trigger",
        Prop::OutputPatch => "Output patch",
        Prop::Stage => "Stage",
        Prop::Rate => "Playback rate",
        Prop::KeepPitch => "Keep pitch",
        Prop::Levels => "Main, output and routing levels",
        Prop::VideoGeometry => "Placement, size, turn, crop and opacity",
        Prop::FadeGeometry => "Picture values to fade, and the path",
        Prop::TextStyle => "Text, font, colours, alignment, width and line spacing",
        Prop::FadeCurve => "Curve shape",
        Prop::FadeMode => "Absolute or relative",
        Prop::FadeStopTarget => "Stop target when done",
        Prop::BuiltInFades => "Fade in and out shape",
        Prop::GroupMode => "Mode, loop, shuffle and crossfade",
        Prop::LoadTime => "Time to load to",
        Prop::DevampMode => "What it leaves",
        Prop::DevampStartNext => "Start next cue",
        Prop::DevampStopTarget => "Stop target when its slice ends",
        Prop::NetworkDestination => "Destination",
        Prop::NetworkMessage => "Address and arguments",
        Prop::AudioEffects | Prop::VideoEffects => effects::PASTE_PROPERTY,
        Prop::BlendMode => effects::PASTE_BLEND,
    }
}

pub fn level_output(output: u32) -> String {
    format!("Output {output} level")
}

pub fn level_input(input: u32) -> String {
    format!("File channel {input} input level")
}

pub fn level_route(input: u32, output: u32) -> String {
    format!("File channel {input} to output {output}")
}

pub fn fader(level: &str) -> String {
    format!("{level} fader")
}

// Network cues
pub const DESTINATION: &str = "Destination";
pub const DESTINATION_NONE: &str = "(no destination)";
pub const NET_FADE: &str = "Fade";
pub const NET_AT: &str = "at";
pub const NET_RATE: &str = "Messages a second";
pub const SEND: &str = "Send";
pub const MESSAGE: &str = "Message";
pub const MESSAGE_HINT: &str = r#"/address 1 2.5 "some words" \T"#;
pub const BAD_MESSAGE: &str =
    r#"Put words with spaces in double quotes, and write \T or \F for true or false."#;
pub const NET_HINT: &str = r#"Type an address and its arguments: /lights/go 5 2.5 "two words""#;
pub const NET_HINT_1D: &str =
    "Type an address and its arguments, with #v# where the fade's value goes: /lights/3/level #v#";
pub const NET_HINT_2D: &str = "Type an address and its arguments, with #x# and #y# where the path's two values go: /source/1/position #x# #y#";
pub const NET_HINT_TEXT: &str = "Type the text to send, in plain ASCII. It goes out once, as it is; Shift-Enter starts a new line.";
pub const NET_HINT_HEX: &str =
    "Type the bytes to send, each as two hex digits: 02 41 4F 0D. They go out once.";
pub const NET_AS: &str = "as";
pub const NET_NUMBERS: &str = "How the values are sent";
/// The fields' names, and the words drawn beside them.
pub const NET_FROM: &str = "From";
pub const NET_TO: &str = "To";
pub const NET_FROM_LABEL: &str = "From:";
pub const NET_TO_LABEL: &str = "To:";
pub const NET_SHAPE: &str = "The fade's shape";
pub const NET_REMOVE_POINTS: &str = "Remove points";
pub const NET_GRAPH: &str = "Graph of the value over the fade";
pub const NET_CURVES_DIFFER: &str = "The selected cues' curves differ.";
pub const NET_PATHS_DIFFER: &str = "The selected cues' paths differ.";
pub const NET_BAD_VALUE: &str = "From and To are numbers from -1000000000 to 1000000000.";
pub const NET_DECIMAL_COMMA: &str = "Use a full stop for decimals, as in 1.5.";
pub const NET_PREVIEW_ON: &str = "Live fade preview is on: a point drawn or moved on the path is sent at once. Click to turn it off.";
pub const NET_PREVIEW_OFF: &str =
    "Live fade preview is off: the path is sent only when the cue runs. Click to turn it on.";

pub fn network_numbers(numbers: openlab_core::NetworkNumberType) -> &'static str {
    match numbers {
        openlab_core::NetworkNumberType::Floats => "decimals",
        openlab_core::NetworkNumberType::Integers => "whole numbers",
    }
}

pub fn network_shape(shape: CurveType) -> &'static str {
    match shape {
        CurveType::Custom => "Custom shape",
        CurveType::Linear => "Straight line",
        CurveType::SCurve | CurveType::Parametric => curve_type(shape),
    }
}

/// A curve point's value, and when it is sent where the cues share a duration.
pub fn network_readout(value: f64, at: Option<&str>) -> String {
    match at {
        Some(at) => format!("{value:.3} at {at}"),
        None => format!("{value:.3}"),
    }
}

pub fn network_fade(fade: NetworkFadeType, timed: bool) -> &'static str {
    match fade {
        NetworkFadeType::None if timed => "Resend",
        NetworkFadeType::None => "None",
        NetworkFadeType::Fade1d => "1D fade",
        NetworkFadeType::Fade2d => "2D fade",
    }
}

pub fn per_second(rate: u32) -> String {
    format!("{rate} fps")
}

// Timecode cues
pub const TIMECODE_TYPE: &str = "Type:";
pub const TIMECODE_LTC: &str = "Linear timecode (LTC)";
pub const TIMECODE_MTC: &str = "MIDI timecode (MTC)";
pub const TIMECODE_NO_MTC: &str = "openLab sends linear timecode only.";
pub const TIMECODE_PATCH: &str = "Audio patch:";
pub const CHANNEL: &str = "Channel:";
pub const FRAME_RATE: &str = "Frame rate:";
pub const TIMECODE_START: &str = "Start time:";
pub const TIMECODE_END: &str = "End time:";
pub const BAD_CHANNEL: &str = "Type a whole number; 0 is no channel.";
pub const BAD_TIMECODE: &str = "Type hours, minutes, seconds and frames, as 1:00:00:00.";
pub const TIMECODE_ORDER: &str = "The end cannot come before the start.";

pub fn frame_rate(rate: TimecodeRate) -> &'static str {
    match rate {
        TimecodeRate::Fps23_976 => "23.976 fps",
        TimecodeRate::Fps24 => "24 fps",
        TimecodeRate::Fps24_975 => "24.975 fps",
        TimecodeRate::Fps25 => "25 fps",
        TimecodeRate::Fps29_97Df => "29.97 fps drop-frame",
        TimecodeRate::Fps29_97Nd => "29.97 fps non-drop",
        TimecodeRate::Fps30Df => "30 fps drop-frame",
        TimecodeRate::Fps30Nd => "30 fps non-drop",
    }
}

pub fn tab(tab: Tab) -> &'static str {
    match tab {
        Tab::Basics => "Basics",
        Tab::Triggers => "Triggers",
        Tab::Io => "I/O",
        Tab::TimeLoops => "Timing & Loops",
        Tab::Mode => "Mode",
        Tab::Playlist => "Playlist",
        Tab::LoadTime => "Load Time",
        Tab::NewTarget => "New Target",
        Tab::Levels | Tab::FadeLevels => "Levels",
        Tab::Trim => "Trim",
        Tab::Curve => "Curve",
        Tab::AudioFx => "Audio FX",
        Tab::Geometry => GEOMETRY,
        Tab::Text => TEXT_TAB,
        Tab::FadeGeometry => GEOMETRY,
        Tab::Devamp => "Devamp",
        Tab::VideoFx => "Video FX",
        Tab::Network | Tab::Timecode | Tab::Midi => "Settings",
    }
}

pub fn others(scope: OthersScope) -> &'static str {
    match scope {
        OthersScope::Peers => "its peers",
        OthersScope::List => "its list",
        OthersScope::All => "every list",
    }
}

/// The same for a cart's own triggers.
pub fn cart_others(scope: OthersScope) -> &'static str {
    match scope {
        OthersScope::Peers => "its own cues",
        OthersScope::List => "the whole cart",
        OthersScope::All => "every cart and list",
    }
}

pub fn second_trigger(second: SecondTrigger) -> &'static str {
    match second {
        SecondTrigger::Nothing => "Do nothing",
        SecondTrigger::Panic => "Panic (fade out)",
        SecondTrigger::Stop => "Stop",
        SecondTrigger::HardStop => "Hard stop",
        SecondTrigger::HardStopAndRestart => "Hard stop and restart",
        SecondTrigger::Devamp => "Devamp",
        SecondTrigger::PlayNext => "Play next (playlist)",
        SecondTrigger::PlayPrevious => "Play previous (playlist)",
    }
}

pub fn weekday(day: Weekday) -> &'static str {
    match day {
        Weekday::Sunday => "Sun",
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
    }
}

pub fn sound_format(codec: &str, channels: u16, sample_rate: u32) -> String {
    let codec = match codec {
        "mp4a" | "aac" => "AAC",
        "alac" => "Apple Lossless",
        "lpcm" | "sowt" | "twos" | "in24" | "in32" | "fl32" | "fl64" | "pcm" => "PCM",
        "pcm_float" => "PCM (float)",
        "flac" => "FLAC",
        "mp1" => "MP1",
        "mp2" => "MP2",
        "mp3" => "MP3",
        "vorbis" => "Vorbis",
        "opus" => "Opus",
        "other" => "Other codec",
        other => other,
    };
    let channel = if channels == 1 { "channel" } else { "channels" };
    let khz = f64::from(sample_rate) / 1000.0;
    format!("{codec}, {channels} {channel}, {khz} kHz")
}

pub fn patch_outputs(count: usize) -> String {
    if count == 1 {
        "1 output".to_owned()
    } else {
        format!("{count} outputs")
    }
}

pub const SLICES_NOTE: &str = "This media is sliced. Each slice has its own play count: type it \
     below the slice (a number, a letter for endless, 0 to skip).";

/// Under the shared play count of several cues, some of them sliced.
pub const SLICED_KEEP_COUNTS: &str = "A sliced cue here keeps the counts of its slices.";

/// A built-in fade's stored curve, by the macOS app's names.
pub fn fade_curve(curve: FadeCurve) -> &'static str {
    match curve {
        FadeCurve::Linear => "Linear",
        FadeCurve::EqualPower => "Equal power",
        FadeCurve::SCurve => "S-curve",
        FadeCurve::Logarithmic => "Logarithmic",
        FadeCurve::Exponential => "Exponential",
    }
}

// The launcher
pub const LAUNCH_NEW: &str = "New Workspace";
pub const STARTING: &str = "Starting the engine...";
pub const OPENING: &str = "Opening...";

// Files
pub const FILES_WORKSPACE: &str = "openLab workspace";
pub const FILES_AUDIO: &str = "Audio";
pub const FILES_VIDEO: &str = "Movies and pictures";
pub const FILES_ALL: &str = "All files";
pub const ALREADY_RUNNING: &str = "openLab is already running but is not answering. Look for its window, or end it in Task Manager, then try again.";
pub const NO_FONT: &str =
    "openLab found no font to draw its window with. Restore the Windows font Segoe UI.";
pub const NOT_A_PATH: &str = "That file's name cannot be used.";

// Questions
pub const OK: &str = "OK";
pub const FILES_IMAGES: &str = "Pictures";
pub const FILES_TEXT: &str = "Text";
pub const CANCEL: &str = "Cancel";
pub const SAVE: &str = "Save";
pub const DONT_SAVE: &str = "Don't Save";
pub const DISMISS: &str = "Dismiss";

// Notes that could not be stored
pub const NOTES_NOT_SAVED: &str = "Notes not saved";
pub const NOTES_COPY: &str = "Copy Text";
pub const NOTES_CUE_GONE: &str = "The cue these notes were typed for was deleted.";

/// Words typed as Show Mode came on from outside, which nothing could store.
pub fn typed_not_saved(words: &[String]) -> String {
    let words: Vec<_> = (words.iter())
        .map(|w| format!("\u{201c}{w}\u{201d}"))
        .collect();
    format!(
        "Show Mode came on before this could be saved: {}",
        words.join(", ")
    )
}

pub const NOTES_WORKSPACE_GONE: &str = "The workspace these notes were typed in has closed.";

pub fn notes_refused(cue: &str, why: &str) -> String {
    format!("The notes for \u{201c}{cue}\u{201d} could not be stored. {why}")
}

pub fn notes_kept(message: &str, file: &str) -> String {
    format!("{message} Their text is also in {file}.")
}

/// The footer's line: the file first, or the reason would push it out.
pub fn notes_kept_in(file: &str) -> String {
    format!("Notes not saved: their text is in {file}")
}

/// The footer's line while the file cannot be written either.
pub fn notes_held(message: &str) -> String {
    format!(
        "Notes not saved, and no file to put them in yet: openLab holds them and keeps trying. {message}"
    )
}
pub const PLAYING_TITLE: &str = "Cues are playing";
pub const QUIT_PLAYING: &str = "Closing openLab stops them.";
pub const CLOSE_PLAYING: &str = "Closing the workspace stops them.";
pub const STOP_AND_CLOSE: &str = "Stop and Close";
pub fn close_show_mode_title(workspace: &str) -> String {
    format!("Close \u{201c}{workspace}\u{201d} while it is in Show Mode?")
}
pub const CLOSE_SHOW_MODE: &str =
    "Show Mode protects a live show from stray changes. Closing the workspace ends it.";
pub const CLOSE_WORKSPACE: &str = "Close Workspace";
pub const QUIT_SHOW_MODE_TITLE: &str = "Quit openLab while a workspace is in Show Mode?";
pub const QUIT_SHOW_MODE: &str =
    "Show Mode protects a live show from stray changes. Quitting closes every workspace.";
pub const QUIT: &str = "Quit";
pub const UNSAVED_TEXT: &str = "Your changes are lost if you don't save them.";
pub const RECOVERY_TITLE: &str = "Open the autosave?";

// A workspace's open cue.
pub fn open_cue_title(cue: &str, workspace: &str) -> String {
    format!("Do you want to run cue {cue}, the open cue of \u{201c}{workspace}\u{201d}?")
}
pub const OPEN_CUE_TEXT: &str = "The workspace is set to start this cue when it opens.";
pub const OPEN_CUE_RUN: &str = "Run Cue";
pub const OPEN_CUE_SKIP: &str = "Don\u{2019}t Run";
pub fn open_cue_skipped(cue: &str) -> String {
    format!("Open cue {cue} was not started because Ctrl and Alt were held.")
}
pub const OPEN_CUE_NO_MODEL: &str = "The workspace\u{2019}s settings did not arrive from the engine in time, so no open cue was started.";
pub const OPEN_CUE_GONE: &str = "The open cue is no longer in the workspace, so nothing was started. Choose another in the settings.";
pub fn open_cue_disarmed(cue: &str) -> String {
    format!("Open cue {cue} is disarmed, so it was not started.")
}
pub fn open_cue_broken(cue: &str) -> String {
    format!("Open cue {cue} is broken, so it was not started.")
}
pub fn open_cue_failed(cue: &str, why: &str) -> String {
    format!("Open cue {cue} could not be started: {why}")
}
pub fn close_cue_title(cue: &str, workspace: &str) -> String {
    format!("Do you want to run cue {cue} before closing \u{201c}{workspace}\u{201d}?")
}
pub const CLOSE_CUE_TEXT: &str =
    "Don\u{2019}t Run closes the workspace without it. Cancel keeps the workspace open.";
pub const CLOSE_CUE_PLAYING: &str = "Cues are still playing in it, and closing stops them.";
pub const CLOSE_CUE_SHOW_MODE: &str = "It is in Show Mode.";
pub const CLOSE_CUE_RUN: &str = "Run Cue";
pub const CLOSE_CUE_SKIP: &str = "Don\u{2019}t Run";
pub const CLOSE_CUE_GONE: &str =
    "The close cue is no longer in the workspace, so it was not offered.";
pub fn close_cue_disarmed(cue: &str) -> String {
    format!("Close cue {cue} is disarmed, so it was not offered.")
}
pub fn close_cue_broken(cue: &str) -> String {
    format!("Close cue {cue} is broken, so it was not offered.")
}
pub fn close_cue_failed(cue: &str, why: &str) -> String {
    format!("Close cue {cue} could not be started: {why}")
}
pub fn not_reopened(name: &str, why: &str) -> String {
    format!("{name} was not reopened: {why}")
}
pub const RECOVERY_RESTORE: &str = "Open the Autosave";
pub const RECOVERY_IGNORE: &str = "Open as Last Saved";
pub const RECOVER_TITLE: &str = "Autosaved workspaces";
pub const RECOVER_TEXT: &str =
    "These were autosaved but not saved to a file. File > Recover Autosaves shows them again.";
pub const RECOVER_NONE: &str = "There are no autosaves to recover.";
pub const RECOVER_OPEN: &str = "Open";
pub const RECOVER_DELETE: &str = "Delete";
pub const RECOVER_DELETE_SURE: &str = "Delete for good?";
pub const UNTITLED: &str = "Untitled workspace";
pub const NOT_OPENED: &str = "The workspace was not opened";
pub const NOT_SAVED: &str = "The workspace was not saved";
pub const NOT_CLOSED: &str = "The workspace was not closed";
pub const RENUMBER_TITLE: &str = "Renumber the selected cues";
pub const RENUMBER_START: &str = "First number";
pub const RENUMBER_STEP: &str = "Step";
pub const RENUMBER_PREFIX: &str = "Prefix";
pub const RENUMBER_SUFFIX: &str = "Suffix";
pub const RENUMBER_BAD: &str = "The first number is 0 or more, the step above 0.";
pub const SELECT_TITLE: &str = "Choose a Cue";
pub const MOVE_PLAYHEAD_TITLE: &str = "Place the Playhead";
pub const SELECT_PROMPT: &str = "Number of the cue:";
pub const PROMPT_PLAYHEAD: &str = "Use the Playhead's Cue";
pub const PROMPT_OR: &str = "or";
pub const PROMPT_EMPTY: &str = "Type a cue number first.";

pub fn no_cue_numbered(number: &str) -> String {
    format!("No cue is numbered {number}.")
}
pub const RENAME_TITLE: &str = "Rename the cue list";
pub const LIST_NAME: &str = "List name";

pub fn unsaved_title(name: &str) -> String {
    format!("Save the changes to \u{201c}{name}\u{201d}?")
}

pub fn recovery_text(name: &str) -> String {
    format!(
        "\u{201c}{name}\u{201d} has an autosave newer than the saved file: edits that were never saved."
    )
}

pub fn delete_list_title(name: &str) -> String {
    format!("Delete \u{201c}{name}\u{201d}?")
}

pub fn delete_list_text(cues: usize) -> String {
    match cues {
        0 => "It has no cues. You can undo this.".to_owned(),
        1 => "Its cue is deleted with it. You can undo this.".to_owned(),
        n => format!("Its {n} cues are deleted with it. You can undo this."),
    }
}

/// How long ago something was saved.
pub fn ago(now_ms: i64, then_ms: i64) -> String {
    let minutes = now_ms.saturating_sub(then_ms).max(0) / 60_000;
    let (n, unit) = match minutes {
        0 => return "just now".to_owned(),
        m if m < 60 => (m, "minute"),
        m if m < 48 * 60 => (m / 60, "hour"),
        m => (m / (24 * 60), "day"),
    };
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {unit}{s} ago")
}

// The alarm
pub const RESTARTED: &str = "The engine was restarted";
pub const RESTARTED_TEXT: &str = "A new engine is running and your workspaces are open again. The cues that were playing have stopped. Check the cue list before the next GO.";

pub fn reattached(found: &Reattached) -> String {
    let mut out = RESTARTED_TEXT.to_owned();
    for name in &found.restored {
        out.push_str(&format!(
            "\n\u{201c}{name}\u{201d} was opened from its autosave: edits after it are lost."
        ));
    }
    for name in &found.edits_lost {
        out.push_str(&format!(
            "\n\u{201c}{name}\u{201d} was opened from its file: its unsaved edits are lost. File > Recover Autosaves may have an earlier copy."
        ));
    }
    for (name, why) in &found.failed {
        out.push_str(&format!(
            "\n\u{201c}{name}\u{201d} could not be opened. {why}"
        ));
    }
    out
}

pub const CLEAR: &str = "Clear";

// Workspace Settings
pub const PAGE_GENERAL: &str = "General";

// Starting
pub const NO_HOME: &str = "openLab cannot find the folder for its own files on this computer.";

/// The system refused the hook that keeps the keys here in Show Mode.
pub fn keys_not_held(error: &dyn std::fmt::Display) -> String {
    format!("Alt+Tab and Ctrl+Esc still switch away in Show Mode: Windows refused ({error})")
}

/// The system refused to leave the app out of power throttling.
pub fn may_be_slowed(error: &dyn std::fmt::Display) -> String {
    format!("Windows may slow openLab down while its windows are covered: it refused ({error})")
}

pub fn cannot_run(error: &dyn std::fmt::Display) -> String {
    format!("openLab cannot start: {error}.")
}

// Find
pub const FIND_LABEL: &str = "Find:";
pub const FIND_HINT: &str = "Name, number, notes, file or message";
pub const FIND_PREVIOUS: &str = "Go to the found cue before";
pub const FIND_NEXT: &str = "Go to the next found cue";
pub const FIND_SELECT_FOUND: &str = "Select Found";
pub const FIND_DONE: &str = "Done";

pub fn find_of(at: usize, of: usize) -> String {
    format!("{at} of {of}")
}

pub fn find_found(count: usize) -> String {
    format!("{count} found")
}

// The MIDI cue and the MIDI trigger
pub const MIDI_PATCH: &str = "Patch";
pub const MIDI_NO_PATCH: &str = "No patch";
pub const MIDI_EDIT_PATCHES: &str = "Edit MIDI Patches\u{2026}";
pub const MIDI_NEW_PATCH: &str = "Add Patch for Device";
pub const MIDI_MESSAGE: &str = "Message";
pub const MIDI_COMMAND: &str = "Command";
pub const MIDI_CHANNEL: &str = "Channel";
pub const MIDI_BYTE_1: &str = "First byte";
pub const MIDI_BYTE_2: &str = "Second byte";
pub const MIDI_FADE: &str = "Fade over the duration";
pub const MIDI_FADE_TIME: &str = "Fade duration";
pub const MIDI_BEND: &str = "Bend value";
pub const MIDI_NO_OUTPUTS: &str = "No MIDI outputs";
pub const MIDI_REFUSED_CHANNEL: &str = "Type a whole number from 1 to 16.";
pub const MIDI_REFUSED_DATA: &str = "Type a whole number from 0 to 127.";
pub const MIDI_REFUSED_BEND: &str = "Type a whole number from 0 to 16383.";
pub const MIDI_REFUSED_DEVICE: &str = "Type a whole number from 0 to 127.";
pub const MIDI_FADE_TO: &str = "to";
pub const MIDI_FORMAT: &str = "Format";
pub const MIDI_DEVICE: &str = "Device";
pub const MIDI_Q_NUMBER: &str = "Cue number";
pub const MIDI_Q_LIST: &str = "list";
pub const MIDI_Q_PATH: &str = "path";
pub const MIDI_SYSEX: &str = "SysEx message";
pub const MIDI_SYSEX_HINT: &str = "For example: 43 10 3E 0D";
pub const MIDI_SYSEX_NOTE: &str =
    "Hex bytes, spaces between them optional. Leave out F0 and F7: they are added.";
pub const MIDI_SEND: &str = "Send Now";
pub const MIDI_TRIGGER_ON: &str = "Start this cue by a MIDI message";
pub const MIDI_TRIGGER_MESSAGE: &str = "MIDI trigger message";
pub const MIDI_TRIGGER_BYTE_1: &str = "MIDI trigger first byte";
pub const MIDI_TRIGGER_BYTE_2: &str = "MIDI trigger second byte";
pub const MIDI_TRIGGER_CHANNEL: &str = "MIDI trigger channel";
pub const MIDI_CAPTURE: &str = "Capture";
pub const MIDI_WAITING: &str = "Waiting\u{2026}";
pub const MIDI_ANY_CHANNEL: &str = "Any channel";
pub const MIDI_BYTE_REFUSED: &str =
    "Type a number from 0 to 127, the same after > or <, or leave it empty for any.";
pub const MIDI_TRIGGER_UNUSABLE: &str =
    "That message cannot start a cue: send a note, controller, program or pressure message.";
pub const MIDI_MSC_FIELD_LONG: &str =
    "An MSC cue number, list or path holds at most 32 characters.";
pub const MIDI_MSC_FIELD_CHARACTERS: &str =
    "An MSC cue number, list or path holds only plain letters, digits and signs.";

pub fn midi_workspace_channel(channel: Option<u8>) -> String {
    match channel {
        Some(n) => format!("Workspace's channel ({n})"),
        None => "Workspace's channel (any)".to_owned(),
    }
}

pub fn midi_command(command: openlab_core::MidiCommand) -> &'static str {
    use openlab_core::MidiCommand as C;
    match command {
        C::NoteOn => "Note on",
        C::NoteOff => "Note off",
        C::ProgramChange => "Program change",
        C::ControlChange => "Control change",
        C::KeyPressure => "Key pressure",
        C::ChannelPressure => "Channel pressure",
        C::PitchBend => "Pitch bend",
    }
}

/// What the first byte of a voice command is called.
pub fn midi_byte_1(command: openlab_core::MidiCommand) -> &'static str {
    use openlab_core::MidiCommand as C;
    match command {
        C::NoteOn | C::NoteOff | C::KeyPressure => "Note",
        C::ControlChange => "Controller",
        C::ProgramChange => "Program",
        C::ChannelPressure => "Pressure",
        C::PitchBend => "Bend",
    }
}

/// What the second byte is called, for a command that has one.
pub fn midi_byte_2(command: openlab_core::MidiCommand) -> Option<&'static str> {
    use openlab_core::MidiCommand as C;
    match command {
        C::NoteOn | C::NoteOff => Some("Velocity"),
        C::ControlChange => Some("Value"),
        C::KeyPressure => Some("Pressure"),
        C::ProgramChange | C::ChannelPressure | C::PitchBend => None,
    }
}

pub fn midi_message_type(kind: openlab_core::MidiMessageType) -> &'static str {
    match kind {
        openlab_core::MidiMessageType::Voice => "Voice message",
        openlab_core::MidiMessageType::Msc => "Show Control (MSC)",
        openlab_core::MidiMessageType::Sysex => "System exclusive (SysEx)",
    }
}

pub fn midi_msc_format(format: u8) -> String {
    match format {
        0x01 => "Lighting".to_owned(),
        0x10 => "Sound".to_owned(),
        0x20 => "Machinery".to_owned(),
        0x30 => "Video".to_owned(),
        0x40 => "Projection".to_owned(),
        0x50 => "Process control".to_owned(),
        0x60 => "Pyrotechnics".to_owned(),
        0x7F => "All types".to_owned(),
        other => format!("Format {other}"),
    }
}

pub fn midi_msc_command(command: openlab_core::MscCommand) -> &'static str {
    use openlab_core::MscCommand as C;
    match command {
        C::Go => "GO",
        C::Stop => "STOP",
        C::Resume => "RESUME",
        C::Load => "LOAD",
        C::AllOff => "ALL_OFF",
        C::Reset => "RESET",
        C::StandbyPlus => "STANDBY+",
        C::StandbyMinus => "STANDBY-",
        C::SequencePlus => "SEQUENCE+",
        C::SequenceMinus => "SEQUENCE-",
    }
}

/// What a MIDI cue is named when it has no name of its own: the command as its pop-up reads it,
/// as the Mac's (MidiSpec.swift:275).
pub fn midi_cue_name(message: &openlab_core::MidiCue) -> String {
    use openlab_core::MidiMessageType as T;
    match message.message_type {
        T::Voice => format!("MIDI {}", midi_command(message.command)),
        T::Msc => format!("MSC {}", midi_msc_command(message.msc_command)),
        T::Sysex => "MIDI SysEx".to_owned(),
    }
}

// The main window: footer, toolbox, sidebar, cue list, list window and launcher
pub const FOOTER_SETTINGS_TIP: &str = "Workspace Settings";
pub const FOOTER_WARNINGS_TIP: &str = "Show the Warnings list";
pub const FOOTER_ALARM: &str = "ALARM:";
pub const FOOTER_DEVICE_LOST: &str = "Audio device lost";
pub const FOOTER_DEVICE_FAILED: &str = "Audio device failed";
pub const COPY_NOTICE_STOPPED: &str =
    "Copying media into the show folder was stopped; no cue was changed.";
pub const COPY_NOTICE_CUE_GONE: &str = "(deleted cue)";

pub fn footer_output_lost(device: &str) -> String {
    format!("Audio device lost: {device}")
}

pub fn footer_output_failed(device: &str) -> String {
    format!("Audio device failed: {device}")
}

/// What a footer toggle's tooltip says.
pub fn footer_toggle_tip(action: Action) -> &'static str {
    match action {
        Action::ToggleToolbox => "Show or hide the toolbox",
        Action::ToggleMasthead => "Show or hide the GO button, standby line and cue toolbar",
        Action::ToggleInspector => "Show or hide the inspector",
        Action::ToggleSidebar => "Show or hide the sidebar",
        other => self::action(other),
    }
}

pub fn warnings_count(count: usize) -> String {
    if count == 1 {
        "1 warning".to_owned()
    } else {
        format!("{count} warnings")
    }
}

pub fn copy_notice(copied: u64, already: u64, failed: u64) -> String {
    let mut text =
        format!("Media copied into the show folder: {copied} new, {already} already there.");
    if failed > 0 {
        text.push_str(&format!(" {failed} could not be copied."));
    }
    text
}

pub fn copy_failure(
    cue: &str,
    file: &str,
    reason: openlab_core::protocol::MediaCopyReason,
) -> String {
    use openlab_core::protocol::MediaCopyReason as R;
    let why = match reason {
        R::Missing => "the file is missing",
        R::Unreadable => "the file cannot be read",
        R::DiskFull => "the disk is full",
        R::ReadOnly => "the show folder cannot be written",
        R::NotResponding => "a disk stopped responding",
        R::BadName => "the file's name cannot be used",
        R::Other => "it could not be copied",
    };
    format!("Cue {cue}, {file}: {why}")
}

pub fn copy_more(count: u64) -> String {
    format!("and {count} more (see the log)")
}

pub fn active_count_tab(count: usize) -> String {
    if count == 1 {
        "1 Active Cue".to_owned()
    } else {
        format!("{count} Active Cues")
    }
}

/// An active cue's times: gone, and left where the end is known.
pub fn active_times(gone: &str, left: Option<&str>) -> String {
    match left {
        Some(left) => format!("{gone}  -{left}"),
        None => gone.to_owned(),
    }
}

/// An Active Cues row where the word and both times do not fit.
pub fn active_left(word: &str, left: &str) -> String {
    format!("{word}  -{left}")
}

pub const NO_ACTIVE_CUES: &str = "No cues are running. Press GO to start one.";

/// The sidebar's first tab: "2 Cue Lists", and with carts "1 List and 1 Cart".
pub fn lists_tab(lists: usize, carts: usize) -> String {
    if carts == 0 {
        return if lists == 1 {
            "1 Cue List".to_owned()
        } else {
            format!("{lists} Cue Lists")
        };
    }
    let count = |n: usize, one: &str, many: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {many}")
        }
    };
    format!(
        "{} and {}",
        count(lists, "List", "Lists"),
        count(carts, "Cart", "Carts")
    )
}

pub const PANIC_ALL: &str = "Panic All";
pub const OPEN_IN_WINDOW: &str = "Open in New Window";

pub fn sidebar_open_list(list: &str) -> String {
    format!("Show the cues of {list}")
}

/// The words a list window's footer shows while the workspace is in Show Mode.
pub const LIST_WINDOW_SHOW_MODE: &str = "SHOW MODE";
pub const LIST_WINDOW_PICKER: &str = "Cue list shown in this window";
pub const LIST_WINDOW_EMPTY: &str =
    "This cue list is empty. Add cues in the workspace window, or drop audio or video files here.";

pub fn list_window_title(workspace: &str, list: &str, show_mode: bool) -> String {
    let mode = if show_mode { " (Show Mode)" } else { "" };
    format!("{workspace} \u{2014} {list}{mode}")
}

// The launcher, as the macOS app's: its two actions with a line each, the recent workspaces.
pub const LAUNCHER_NEW_DETAIL: &str = "Start with an empty cue list";
pub const LAUNCHER_OPEN: &str = "Open Workspace";
pub const LAUNCHER_OPEN_DETAIL: &str = "Choose a saved file";
pub const LAUNCHER_QLAB_DETAIL: &str = "Bring in a QLab 5 workspace";
pub const LAUNCHER_RECENT: &str = "Recent Workspaces";
pub const LAUNCHER_FORGET: &str = "Clear Recent Show";
pub fn launcher_unreachable_notice(name: &str) -> String {
    format!(
        "\u{201c}{name}\u{201d} is on a disk that is not answering. It may open when the disk comes back."
    )
}
/// A recent workspace's folder, on a disk that did not answer.
pub fn launcher_unreachable(folder: &str) -> String {
    format!("Not reachable: {folder}")
}
pub const LAUNCHER_NO_RECENT: &str = "No recent workspaces";
pub const LAUNCHER_NO_RECENT_DETAIL: &str = "Workspaces you open or save will be listed here.";
pub const LAUNCHER_STARTING_DETAIL: &str =
    "New, Open and the recent workspaces are ready in a moment.";

pub fn launcher_version(version: &str) -> String {
    format!("Version {version}")
}

// The status window (Warnings, Logs, Info) and the About window
pub const STATUS_WARNINGS: &str = "Warnings";
pub const STATUS_LOGS: &str = "Logs";
pub const STATUS_INFO: &str = "Info";
pub const STATUS_NAME: &str = "Workspace:";
pub const STATUS_ID: &str = "Workspace ID:";
pub const STATUS_FILE: &str = "File:";
pub const STATUS_COPY: &str = "Copy";
pub const STATUS_NOT_SAVED: &str = "Not saved yet";
pub const STATUS_ID_NOTE: &str =
    "The workspace ID can be used in OSC addresses that act on this workspace.";

pub fn status_title(workspace: &str) -> String {
    format!("Workspace Status: {workspace}")
}

pub const WARNINGS_NONE: &str =
    "No warnings. Problems with cues, devices and files are listed here.";
pub const WARNINGS_ONE: &str = "1 warning";
pub const WARNINGS_INSPECT: &str = "Inspect Cue";
pub const WARNINGS_HIDE: &str = "Hide";
pub const WARNINGS_UNHIDE: &str = "Unhide";
pub const WARNINGS_SHOW_HIDDEN: &str = "Show hidden";
pub const WARNINGS_RELINK: &str = "Find Missing Files\u{2026}";

pub const LOG_CUE_STARTS: &str = "Cue starts";
pub const LOG_OSC_IN: &str = "OSC received";
pub const LOG_OSC_OUT: &str = "OSC sent";
pub const LOG_MIDI_IN: &str = "MIDI received";
pub const LOG_MIDI_OUT: &str = "MIDI sent";
pub const LOG_CUE_STARTS_TIP: &str = "List the records of cues being started, stopped or triggered";
pub const LOG_OSC_IN_TIP: &str = "List the records of OSC messages received";
pub const LOG_OSC_OUT_TIP: &str = "List the records of OSC messages sent by Network cues";
pub const LOG_MIDI_IN_TIP: &str = "List the records of MIDI messages received";
pub const LOG_MIDI_OUT_TIP: &str = "List the records of MIDI messages sent by MIDI cues";
pub const LOG_SEARCH: &str = "Search";
pub const SEARCH_CLEAR: &str = "Clear the search";
pub const LOG_CLEAR: &str = "Empty Log";
pub const LOG_SHOW: &str = "Show";
pub const LOG_TAIL_FAILED: &str = "The engine's log history could not be loaded.";
pub fn log_dropped(count: u64) -> String {
    format!("{count} records were dropped by the engine.")
}
pub const LOG_REFRESH: &str = "Refresh";
pub const LOG_LEVELS: [&str; 4] = [
    "All records",
    "Info and above",
    "Warnings and errors",
    "Errors only",
];
pub const LOG_COLUMNS: [&str; 4] = ["Time", "Level", "Kind", "Message"];
pub const LOG_EMPTY: &str = "No log records yet.";
pub const LOG_EMPTY_FILTERED: &str =
    "No records match. Change the ticks, the search or Show to see more.";

pub fn log_level(level: openlab_core::protocol::LogLevel) -> &'static str {
    use openlab_core::protocol::LogLevel as L;
    match level {
        L::Error => "ERROR",
        L::Warn => "WARN",
        L::Info => "INFO",
        L::Debug => "DEBUG",
    }
}

pub const ABOUT_NAME: &str = "openLab";
pub const ABOUT_DESCRIPTION: &str = "Show playback for live theatre";
pub const ABOUT_LICENCE: &str = "Licensed under the GNU General Public License (GPLv3).";

pub fn about_version(version: &str) -> String {
    format!("Version {version}")
}

// The cue number sheet
pub const PROMPT_SELECT: &str = "Select It";
pub const PROMPT_MOVE: &str = "Move It Here";
pub const PROMPT_CLOSE: &str = "Close";

// The Find Missing Files window
pub const MISSING_INTRO: &str = "Choose a folder to search, sub-folders included, for the files your cues and stages cannot find. Tick the files to use, then Relink.";
pub const MISSING_CHOOSE: &str = "Choose Folder\u{2026}";
pub const MISSING_CLOSE: &str = "Close";
pub const MISSING_COLUMNS: [&str; 3] = ["Use", "Used by", "File found"];

pub fn missing_found(found: usize, missing: usize) -> String {
    if missing == 1 {
        format!("Found {found} of 1 missing file.")
    } else {
        format!("Found {found} of {missing} missing files.")
    }
}

/// A show file that is not where it was saved, and one whose disk does not answer.
pub fn show_file_missing(name: &str) -> String {
    format!("\u{201c}{name}\u{201d} is not there, so it cannot be shown in Explorer.")
}

pub fn show_file_unreachable(name: &str) -> String {
    format!(
        "\u{201c}{name}\u{201d} is on a disk that is not answering, so it cannot be shown in Explorer."
    )
}

pub const NO_CRASH_REPORTS: &str = "There are no crash reports on this computer.";
pub const NO_LICENCES: &str = "This copy of openLab does not contain its licence texts. They are \
    in the source repository, in LICENSE and THIRD-PARTY-NOTICES.txt.";
/// The help item and what it says: openLab has no help pages yet.
pub const HELP_ITEM: &str = "openLab Help";
pub const NO_HELP: &str = "There is no help for openLab yet.";
