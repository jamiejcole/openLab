// SPDX-License-Identifier: GPL-3.0-or-later

//! Keys, taken before any widget sees them: GO and panic never depend on what has the focus.
//!
//! In order: Esc is panic, always. A key that types is the text's while text is being edited.
//! Then the workspace's key map, the list's own keys, the menu commands, and the cues' hotkeys.

use eframe::egui::{self, Event, Key, Modifiers};
use openlab_core::{Hotkey, Modifiers as HotkeyModifiers};

use super::actions::{self, Action};
use crate::client::Doc;
use crate::cues::Field;

/// What a key asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Press {
    Act(Action),
    /// GO, by its key: held back until the key was let go, where the workspace asks for that.
    GoKey,
    GoKeyUp,
    HotkeyDown(Hotkey),
    HotkeyUp(Hotkey),
    /// An arrow in the list; `extend` with Shift.
    Arrow {
        down: bool,
        extend: bool,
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
#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// Text is being edited in the window.
    pub typing: bool,
    /// The window shows the cue list, so the list's own keys work.
    pub list: bool,
    /// A question waits for an answer: only GO, panic and the key map work under it.
    pub question: bool,
    /// A cue's hotkey is being set: the next key is it.
    pub recording: bool,
}

/// Takes the key events that are the app's out of the input, and says what they ask for.
pub fn take(ctx: &egui::Context, doc: Option<&Doc>, place: Place) -> Vec<Press> {
    let mut out = Vec::new();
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
                    let found = if *pressed {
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
                Event::Copy if !place.typing && place.list => {
                    out.push(Press::Act(Action::Copy));
                    false
                }
                Event::Cut if !place.typing && place.list => {
                    out.push(Press::Act(Action::Cut));
                    false
                }
                Event::Paste(text) if !place.typing && place.list => {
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
            return if place.typing && is_text_command(key, modifiers) {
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

/// Ctrl with one of these edits the text a caret is in.
fn is_text_command(key: Key, modifiers: Modifiers) -> bool {
    modifiers.command
        && matches!(
            key,
            Key::A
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
    let go = doc.and_then(|d| d.store.workspace().settings.hotkeys.go.as_ref());
    // Let go with other modifiers than it was pressed with, it is the same key.
    if go.is_some_and(|go| go.key == released.key) {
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
