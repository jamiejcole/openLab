// SPDX-License-Identifier: GPL-3.0-or-later

//! Keys, taken before any widget sees them: GO and panic never depend on what has the focus.
//!
//! In order: Esc is panic, always. A key that types is the text's while text is being edited.
//! Then the workspace's key map, the list's own keys, the menu commands, and the cues' hotkeys.

use eframe::egui::{self, Event, Key, Modifiers};
use openlab_core::{Hotkey, Modifiers as HotkeyModifiers};

use super::actions::{self, Action};
use super::controls;
use crate::client::Doc;
use crate::cues::Field;

/// Cue hotkeys held down, over the whole app: a hotkey plays every workspace's cues, and its
/// key-up is taken in whichever workspace window has the keys then.
///
/// So a key held while the keys move from one workspace window to another is let go when it
/// comes up, not at the move; it is let go at once only in a frame where no workspace window has
/// the keys, nor a list window or the inspector's of one (another program's or a settings window
/// is in front), since its key-up could then be lost.
#[derive(Debug, Default)]
pub struct Held {
    keys: Vec<Hotkey>,
    focused: bool,
}

impl Held {
    pub fn down(&mut self, hotkey: Hotkey) {
        self.keys.push(hotkey);
    }

    /// The held keys this key-up lets go of: those with its key, whatever the modifiers now.
    pub fn up(&mut self, hotkey: &Hotkey) -> Vec<Hotkey> {
        let (up, held) = std::mem::take(&mut self.keys)
            .into_iter()
            .partition(|h| h.key == hotkey.key);
        self.keys = held;
        up
    }

    /// Forgets the held keys without letting go of them: the engine they went to is gone.
    pub fn clear(&mut self) {
        self.keys.clear();
    }

    pub fn begin_frame(&mut self) {
        self.focused = false;
    }

    /// A workspace window drawn this frame, or a window of its own with its keys, and whether it
    /// has the keys.
    pub fn window(&mut self, focused: bool) {
        self.focused |= focused;
    }

    /// The keys to let go of now: all of them when no workspace window had the keys this frame,
    /// `None` when one had.
    pub fn end_frame(&mut self) -> Option<Vec<Hotkey>> {
        (!self.focused).then(|| std::mem::take(&mut self.keys))
    }
}

/// What a key asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Press {
    Act(Action),
    /// GO, by its key: held back until the key was let go, where the workspace asks for that.
    GoKey,
    /// Audition GO, by its key: held back as GO's.
    AuditionGoKey,
    GoKeyUp,
    HotkeyDown(Hotkey),
    HotkeyUp(Hotkey),
    /// An arrow in the list; `extend` with Shift.
    Arrow {
        down: bool,
        extend: bool,
    },
    /// Right opens the selected groups, Left closes them; `inside` with Alt, the groups in them too.
    Fold {
        open: bool,
        inside: bool,
    },
    /// The playhead to the next or previous run of cues.
    Sequence {
        next: bool,
    },
    /// Text pasted with no field open: cues, or nothing.
    Paste(String),
    /// Text pasted with Shift held: Paste Properties.
    PasteProperties(String),
    /// The key for the cue whose hotkey is being set; `None`: one that has no name.
    Record(Option<Hotkey>),
}

/// A key as show files name it, or `None` for one they have no name for.
pub fn hotkey(key: Key, modifiers: Modifiers) -> Option<Hotkey> {
    let name = match key {
        Key::Escape => "escape".to_owned(),
        Key::ArrowUp => "up".to_owned(),
        Key::ArrowDown => "down".to_owned(),
        Key::ArrowLeft => "left".to_owned(),
        Key::ArrowRight => "right".to_owned(),
        Key::Space => "space".to_owned(),
        Key::Enter => "return".to_owned(),
        Key::Tab => "tab".to_owned(),
        Key::Minus => "-".to_owned(),
        Key::Quote => "'".to_owned(),
        key => {
            let name = key.symbol_or_name();
            let function = name
                .strip_prefix('F')
                .and_then(|n| n.parse::<u8>().ok())
                .is_some_and(|n| (1..=12).contains(&n));
            if name.chars().count() != 1 && !function {
                return None;
            }
            name.to_lowercase()
        }
    };
    Some(Hotkey {
        key: name,
        modifiers: HotkeyModifiers {
            shift: modifiers.shift,
            // Ctrl is the command key here; only a Mac has the other one.
            control: cfg!(target_os = "macos") && modifiers.ctrl,
            alt: modifiers.alt,
            command: modifiers.command,
        },
    })
}

/// Where the keys are being pressed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Place {
    /// Text is being edited in the window.
    pub typing: bool,
    /// The window shows the cue list, so the list's own keys work.
    pub list: bool,
    /// Cut, Copy and Paste are the cues': also while a graph or board of the inspector has the
    /// list's other keys, as the Mac's Edit menu is.
    pub clipboard: bool,
    /// A question waits for an answer: only GO, panic and the key map work under it.
    pub question: bool,
    /// The question is a sheet that takes the keys itself (the paste sheet's Space, arrows and
    /// quick-set letters): none of them is the app's. Esc is still the panic.
    pub sheet: bool,
    /// A cue's hotkey is being set: the next key is it.
    pub recording: bool,
    /// The settings window, drawn inside this one (where the system gives no windows of their
    /// own), shows a page that takes Ctrl+N for its add pull-down: the key is the page's.
    pub page_takes_new: bool,
}

/// Takes the key events that are the app's out of the input, and says what they ask for.
pub fn take(ctx: &egui::Context, doc: Option<&Doc>, place: Place) -> Vec<Press> {
    let mut out = Vec::new();
    // An open menu has the keys: no press is the app's, only what is let go. Under any other
    // pop-up the list has none.
    let menu = controls::menu_open(ctx);
    let place = Place {
        list: place.list && !egui::Popup::is_any_open(ctx),
        clipboard: place.clipboard && !egui::Popup::is_any_open(ctx),
        ..place
    };
    ctx.input_mut(|input| {
        let events = std::mem::take(&mut input.events);
        // The text a taken key would type goes with it.
        let mut drop_text = false;
        let shift = input.modifiers.shift;
        for event in events {
            let keep = match &event {
                Event::Key {
                    key,
                    physical_key,
                    pressed,
                    repeat,
                    modifiers,
                } => {
                    let found = if *pressed && menu {
                        None
                    } else if *pressed {
                        press(doc, place, *key, *physical_key, *modifiers, *repeat)
                    } else {
                        release(doc, *key, *modifiers)
                    };
                    if *pressed {
                        drop_text = found.is_some();
                    }
                    match found {
                        Some(presses) => {
                            out.extend(presses);
                            // A field being edited ends on Esc, as everywhere.
                            *key == Key::Escape
                        }
                        None => true,
                    }
                }
                Event::Text(_) => !drop_text,
                Event::Copy if !place.typing && place.clipboard => {
                    out.push(Press::Act(Action::Copy));
                    false
                }
                Event::Cut if !place.typing && place.clipboard => {
                    out.push(Press::Act(Action::Cut));
                    false
                }
                Event::Paste(text) if !place.typing && place.clipboard => {
                    out.push(if shift {
                        Press::PasteProperties(text.clone())
                    } else {
                        Press::Paste(text.clone())
                    });
                    false
                }
                _ => true,
            };
            if keep {
                input.events.push(event);
            }
        }
    });
    out
}

/// What a press is; `None` leaves it to the widgets. A taken repeat asks for nothing.
fn press(
    doc: Option<&Doc>,
    place: Place,
    key: Key,
    physical: Option<Key>,
    modifiers: Modifiers,
    repeat: bool,
) -> Option<Vec<Press>> {
    let once = |press: Press| Some(if repeat { Vec::new() } else { vec![press] });
    if key == Key::Escape {
        return once(Press::Act(Action::Panic));
    }
    if place.recording {
        return once(Press::Record(hotkey(key, modifiers)));
    }
    if place.sheet {
        return None;
    }
    if place.page_takes_new && key == Key::N && modifiers.command && !modifiers.shift {
        return None;
    }
    let types = !modifiers.command && !modifiers.ctrl;
    if types && place.typing {
        return None;
    }
    if let Some(doc) = doc {
        let hotkeys = &doc.store.workspace().settings.hotkeys;
        let pressed = hotkey(key, modifiers);
        let action = pressed.as_ref().and_then(|h| hotkeys.action_of(h));
        match action {
            Some("go") => return once(Press::GoKey),
            Some("audition_go") => return once(Press::AuditionGoKey),
            Some(name) => {
                if let Some(action) = transport(name) {
                    return once(Press::Act(action));
                }
                if place.question {
                    return None;
                }
                // Taken even where it does nothing: a letter never moves the list.
                return match list_key(name) {
                    Some(action) if place.list => once(Press::Act(action)),
                    _ => None,
                };
            }
            None => {}
        }
        if place.question {
            return None;
        }
        if place.list && types {
            let plain = !modifiers.any();
            match key {
                Key::ArrowUp | Key::ArrowDown if !modifiers.alt => {
                    return Some(vec![Press::Arrow {
                        down: key == Key::ArrowDown,
                        extend: modifiers.shift,
                    }]);
                }
                Key::ArrowLeft | Key::ArrowRight => {
                    return Some(vec![Press::Fold {
                        open: key == Key::ArrowRight,
                        inside: modifiers.alt,
                    }]);
                }
                Key::Delete if plain => {
                    return once(Press::Act(Action::Delete));
                }
                _ => {}
            }
        }
        let menu = menu_key(doc, key, physical, modifiers);
        if let Some(action) = menu {
            // Stepping through the list goes on while the key is held.
            let steps = matches!(
                action,
                Action::SelectNext
                    | Action::SelectPrevious
                    | Action::PlayheadNext
                    | Action::PlayheadPrevious
            );
            // Greyed on the Mac while text is typed (AppDelegate.swift:480, 511): the cues are not
            // what the caret is in.
            let not_typing = matches!(action, Action::DeleteNumbers | Action::JumpToTargets);
            return if place.typing && (not_typing || is_text_command(key, modifiers)) {
                None
            } else if steps {
                Some(vec![Press::Act(action)])
            } else {
                once(Press::Act(action))
            };
        }
        if let Some(hotkey) = pressed
            && !doc.store.workspace().cues_with_hotkey(&hotkey).is_empty()
        {
            return once(Press::HotkeyDown(hotkey));
        }
        if place.list && types {
            let asked = match key {
                Key::Equals => Press::Sequence { next: true },
                Key::Minus => Press::Sequence { next: false },
                _ if modifiers.shift && key == Key::Period => Press::Act(Action::OpenGroups),
                _ if modifiers.shift && key == Key::Comma => Press::Act(Action::CloseGroups),
                _ => return None,
            };
            return once(asked);
        }
        return None;
    }
    if place.question || (place.typing && is_text_command(key, modifiers)) {
        return None;
    }
    actions::of_key(modifiers, key, physical, &[]).and_then(|action| once(Press::Act(action)))
}

/// Ctrl with one of these edits the text a caret is in (V: Ctrl+Shift+V is no Paste Properties
/// there, whose paste the field would take).
fn is_text_command(key: Key, modifiers: Modifiers) -> bool {
    modifiers.command
        && matches!(
            key,
            Key::A
                | Key::V
                | Key::Z
                | Key::Y
                | Key::Backspace
                | Key::Delete
                | Key::ArrowLeft
                | Key::ArrowRight
                | Key::ArrowUp
                | Key::ArrowDown
        )
}

fn menu_key(doc: &Doc, key: Key, physical: Option<Key>, modifiers: Modifiers) -> Option<Action> {
    let toolbox = actions::toolbox(&doc.store.workspace().settings.toolbox_order);
    actions::of_key(modifiers, key, physical, &toolbox)
}

fn release(doc: Option<&Doc>, key: Key, modifiers: Modifiers) -> Option<Vec<Press>> {
    let released = hotkey(key, modifiers)?;
    let hotkeys = doc.map(|d| &d.store.workspace().settings.hotkeys);
    let mut go = (hotkeys.into_iter()).flat_map(|h| [&h.go, &h.audition_go]);
    // Let go with other modifiers than it was pressed with, it is the same key.
    if go.any(|go| go.as_ref().is_some_and(|go| go.key == released.key)) {
        return Some(vec![Press::GoKeyUp]);
    }
    Some(vec![Press::HotkeyUp(released)])
}

fn transport(name: &str) -> Option<Action> {
    Some(match name {
        "pause_all" => Action::PauseAll,
        "resume_all" => Action::ResumeAll,
        "load_selected" => Action::LoadSelected,
        "pause_resume_selected" => Action::PauseResumeSelected,
        "preview_selected" => Action::PreviewSelected,
        "audition_preview" => Action::AuditionPreview,
        "panic_selected" => Action::PanicSelected,
        _ => return None,
    })
}

fn list_key(name: &str) -> Option<Action> {
    Some(match name {
        "edit_number" => Action::Edit(Field::Number),
        "edit_name" => Action::Edit(Field::Name),
        "edit_notes" => Action::EditNotes,
        "edit_target" => Action::Edit(Field::Target),
        "edit_pre_wait" => Action::Edit(Field::PreWait),
        "edit_duration" => Action::Edit(Field::Duration),
        "edit_post_wait" => Action::Edit(Field::PostWait),
        "cycle_continue" => Action::CycleContinue,
        "toggle_flag" => Action::ToggleFlag,
        "cycle_target_type" => Action::CycleTargetType,
        _ => return None,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_held_hotkey_is_let_go_only_when_no_workspace_window_has_the_keys() {
        let f5 = hotkey(Key::F5, Modifiers::NONE).unwrap();
        let mut held = Held::default();
        // Window A has the keys and B, behind it, does not: the key stays down.
        held.begin_frame();
        held.window(true);
        held.down(f5.clone());
        held.window(false);
        assert_eq!(held.end_frame(), None);
        // The keys move to B while the key is down: still down, for B hears its key-up.
        held.begin_frame();
        held.window(false);
        held.window(true);
        assert_eq!(held.end_frame(), None);
        // Up with Shift now held is the same key.
        let shifted = hotkey(Key::F5, Modifiers::SHIFT).unwrap();
        assert_eq!(held.up(&shifted), vec![f5.clone()]);
        assert!(held.up(&f5).is_empty());
        // Down again, then neither window has the keys: let go of at once, and only once.
        held.down(f5.clone());
        held.begin_frame();
        held.window(false);
        held.window(false);
        assert_eq!(held.end_frame(), Some(vec![f5]));
        held.begin_frame();
        assert_eq!(held.end_frame(), Some(vec![]));
    }

    /// The workspace window behind its list window (or its inspector's) is told first that it
    /// has no keys, then the window in front that it has them: the key stays down for its key-up.
    #[test]
    fn a_hotkey_held_in_a_list_window_in_front_stays_down() {
        let f5 = hotkey(Key::F5, Modifiers::NONE).unwrap();
        let mut held = Held::default();
        held.begin_frame();
        held.window(false);
        held.down(f5.clone());
        held.window(true);
        assert_eq!(held.end_frame(), None);
        assert_eq!(held.up(&f5), vec![f5]);
    }

    #[test]
    fn ctrl_and_a_digit_adds_the_cue_type_command_and_that_digit_adds_on_the_mac() {
        let toolbox = actions::toolbox(&[]);
        let add = |key| actions::of_key(Modifiers::COMMAND, key, None, &toolbox);
        let keys = [
            (Key::Num0, Some("group")),
            (Key::Num1, Some("audio")),
            (Key::Num2, Some("mic")),
            (Key::Num3, Some("video")),
            (Key::Num4, None),
            (Key::Num5, Some("text")),
            (Key::Num6, None),
            (Key::Num7, Some("fade")),
            (Key::Num8, Some("network")),
            (Key::Num9, Some("midi")),
        ];
        for (key, kind) in keys {
            assert_eq!(add(key), kind.map(Action::Add), "{key:?}");
        }
        assert_eq!(actions::chord_text(Action::Add("midi"), &toolbox), "Ctrl+9");
        assert_eq!(actions::chord_text(Action::Add("timecode"), &toolbox), "");
        // A kind moved to the top takes the key of its place.
        let moved = actions::toolbox(&["memo".to_owned()]);
        let memo = actions::of_key(Modifiers::COMMAND, Key::Num0, None, &moved);
        assert_eq!(memo, Some(Action::Add("memo")));
    }

    /// Ctrl+Shift+V is Paste Properties, which asks for the clipboard; in a field being typed in
    /// it is the field's, or the field would take that paste.
    #[test]
    fn ctrl_shift_v_is_paste_properties_except_in_a_field() {
        let place = |typing| Place {
            typing,
            list: true,
            clipboard: true,
            question: false,
            sheet: false,
            recording: false,
            page_takes_new: false,
        };
        let both = Modifiers::COMMAND | Modifiers::SHIFT;
        assert_eq!(
            press(None, place(false), Key::V, None, both, false),
            Some(vec![Press::Act(Action::PasteProperties)])
        );
        assert_eq!(press(None, place(true), Key::V, None, both, false), None);
    }

    #[test]
    fn keys_have_the_names_shows_store() {
        let name = |key, modifiers| hotkey(key, modifiers).map(|h| h.key);
        assert_eq!(name(Key::Space, Modifiers::NONE).as_deref(), Some("space"));
        assert_eq!(name(Key::A, Modifiers::SHIFT).as_deref(), Some("a"));
        assert_eq!(
            name(Key::OpenBracket, Modifiers::NONE).as_deref(),
            Some("[")
        );
        assert_eq!(name(Key::F5, Modifiers::NONE).as_deref(), Some("f5"));
        assert_eq!(name(Key::Num7, Modifiers::NONE).as_deref(), Some("7"));
        assert_eq!(name(Key::Home, Modifiers::NONE), None);
        assert_eq!(name(Key::F13, Modifiers::NONE), None);
        assert!(
            hotkey(Key::S, Modifiers::COMMAND)
                .unwrap()
                .modifiers
                .command
        );
    }
}
