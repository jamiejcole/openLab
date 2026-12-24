// SPDX-License-Identifier: GPL-3.0-or-later

//! What a press on a button, row or tile comes to when it is let go, as on the Mac: it acts when
//! let go inside what was pressed, however long it was held and however far it slid there.
//!
//! egui drops a click held over 0.8 seconds or moved over 6 points, so a firm press on Panic All
//! did nothing. One rule for the whole app, by egui's own click limits, set anew before each
//! window takes its input: no limit of time, and none of distance while what was pressed takes
//! clicks alone. What can be dragged too (a cue's row, a fader) keeps the distance: past it the
//! press is a drag, as is one on a divider lying over it. A press let go outside does nothing.

use std::collections::HashMap;

use eframe::egui::accesskit::{Action, ActionRequest, TreeId};
use eframe::egui::{
    Context, Event, Id, InputOptions, Plugin, Popup, Pos2, RawInput, Rect, Response, Ui, ViewportId,
};

/// The press under way in a window, on something that takes clicks and no drags.
#[derive(Clone, Copy, Debug)]
struct Held {
    id: Id,
    /// Where it was last drawn: a row may move under the pointer.
    rect: Rect,
    from: Pos2,
    /// A finger was held on it as long as opens a menu, and none is open.
    long: bool,
}

#[derive(Default)]
pub struct Presses {
    held: HashMap<ViewportId, Held>,
    /// Where each window's last click was, since only one near it can be its second.
    clicked: HashMap<ViewportId, Pos2>,
}

impl Presses {
    /// The limits for the input a window is about to take. A release outside what was pressed is
    /// made a press that moved off it.
    fn limits(&self, window: ViewportId, touch: bool, events: &mut Vec<Event>) -> InputOptions {
        let usual = InputOptions::default();
        let mut limits = usual;
        // A finger held still opens the menu of what is under it, after egui's own time.
        if !touch {
            limits.max_click_duration = f64::INFINITY;
        }
        let Some(held) = self.held.get(&window) else {
            return limits;
        };
        let let_go = events.iter().enumerate().find_map(|(i, e)| match e {
            Event::PointerButton {
                pos,
                pressed: false,
                ..
            } => Some((i, *pos)),
            _ => None,
        });
        // A finger on a button acts as a mouse does; only the menu waits on its time.
        limits.max_click_dist = f32::INFINITY;
        if let Some((at, pos)) = let_go {
            // A press a hair outside a small thing is taken as on it, so its own place counts too.
            if held.rect.contains(pos) || held.from.distance(pos) <= usual.max_click_dist {
                if held.long {
                    // egui has let go of the press by now: it is made a click by name.
                    events.push(Event::AccessKitActionRequest(ActionRequest {
                        action: Action::Click,
                        target_tree: TreeId::ROOT,
                        target_node: held.id.accesskit_id(),
                        data: None,
                    }));
                }
                limits.max_click_duration = f64::INFINITY;
                let near = |last: &Pos2| last.distance(pos) < usual.max_click_dist;
                if !self.clicked.get(&window).is_some_and(near) {
                    limits.max_double_click_delay = 0.0;
                }
            } else {
                limits.max_click_dist = usual.max_click_dist;
                events.insert(at, Event::PointerMoved(pos));
            }
        }
        limits
    }
}

/// The click-only thing the button went down on; none where the press is a drag's: of a divider or
/// grip lying over it, or a finger's, which scrolls the list it is in.
fn pressed_on(ctx: &Context, touch: bool) -> Option<Held> {
    let from = ctx.input(|i| i.pointer.press_origin())?;
    let near = ctx.interaction_snapshot(|s| s.contains_pointer.clone());
    let pressed = |id| {
        ctx.read_response(id)
            .filter(|on| on.is_pointer_button_down_on())
    };
    let (dragged, others): (Vec<_>, Vec<_>) = near
        .into_iter()
        .filter_map(pressed)
        .partition(|on| on.sense.senses_drag());
    let on = others.into_iter().find(|on| on.sense.senses_click())?;
    // A list that can be dragged by touch is under all of its rows and buttons.
    let over = |drag: &Response| touch || !drag.interact_rect.contains_rect(on.interact_rect);
    (!dragged.iter().any(over)).then_some(Held {
        id: on.id,
        rect: on.interact_rect,
        from,
        long: false,
    })
}

impl Plugin for Presses {
    fn debug_name(&self) -> &'static str {
        "presses"
    }

    fn input_hook(&mut self, ctx: &Context, input: &mut RawInput) {
        let window = input.viewport_id;
        let touch = ctx.input_for(window, |i| i.any_touches())
            || input
                .events
                .iter()
                .any(|e| matches!(e, Event::Touch { .. }));
        let limits = self.limits(window, touch, &mut input.events);
        ctx.options_mut(|o| {
            o.input_options.max_click_dist = limits.max_click_dist;
            o.input_options.max_click_duration = limits.max_click_duration;
            o.input_options.max_double_click_delay = limits.max_double_click_delay;
        });
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let window = ctx.viewport_id();
        let (pressed, released, down, touch, clicked) = ctx.input(|i| {
            let p = &i.pointer;
            let clicked = p.any_click().then(|| p.interact_pos()).flatten();
            let touch = i.any_touches();
            (
                p.any_pressed(),
                p.any_released(),
                p.any_down(),
                touch,
                clicked,
            )
        });
        if let Some(at) = clicked {
            self.clicked.insert(window, at);
        }
        if released || !down {
            self.held.remove(&window);
        }
        if pressed
            && down
            && !self.held.contains_key(&window)
            && let Some(held) = pressed_on(ctx, touch)
        {
            self.held.insert(window, held);
        }
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let window = ctx.viewport_id();
        if let Some(held) = self.held.get_mut(&window) {
            match ctx.read_response(held.id) {
                Some(now) => {
                    held.rect = now.interact_rect;
                    held.long |= now.long_touched();
                    held.long &= !Popup::is_any_open(ctx);
                }
                // Gone from under the press, which is then nothing's.
                None => {
                    self.held.remove(&window);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{
        Modifiers, PointerButton, Sense, TextEdit, TouchDeviceId, TouchId, TouchPhase, vec2,
    };

    use super::*;

    /// Holds a finger on a button for a second and a half and lifts it: how often the button was
    /// clicked, and whether its menu, where it has one, came up.
    fn finger_held(menu: bool) -> (usize, bool) {
        let ctx = Context::default();
        ctx.add_plugin(Presses::default());
        let at = Pos2::new(20.0, 10.0);
        let finger = |down: bool| {
            vec![
                Event::Touch {
                    device_id: TouchDeviceId(1),
                    id: TouchId(1),
                    phase: if down {
                        TouchPhase::Start
                    } else {
                        TouchPhase::End
                    },
                    pos: at,
                    force: None,
                },
                Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed: down,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        let (mut clicks, mut opened) = (0, false);
        for frame in 0..100_u32 {
            let input = RawInput {
                time: Some(f64::from(frame) / 60.0),
                events: match frame {
                    2 => finger(true),
                    92 => finger(false),
                    _ => Vec::new(),
                },
                ..RawInput::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let rect = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 20.0));
                let button = ui.interact(rect, Id::unique("button"), Sense::click());
                clicks += usize::from(button.clicked());
                if menu {
                    opened |= button.context_menu(|ui| drop(ui.button("menu"))).is_some();
                }
            });
            out.textures_delta.clear();
        }
        (clicks, opened)
    }

    /// A finger held on Panic All acts as it is lifted, and one held on a row opens its menu and
    /// is no click on it.
    #[test]
    fn a_finger_held_on_a_button_acts_and_on_a_row_opens_its_menu() {
        assert_eq!(finger_held(false), (1, false));
        assert_eq!(finger_held(true), (0, true));
    }

    /// The end of typing holds a press back for a pass or two, its letting go too: that counts
    /// where it is let go all the same.
    #[test]
    fn a_press_that_waits_for_typing_to_end_acts_only_when_let_go_inside() {
        let area = |top: f32| Rect::from_min_size(Pos2::new(0.0, top), vec2(100.0, 20.0));
        for (to, acts) in [(Pos2::new(90.0, 110.0), 1), (Pos2::new(90.0, 180.0), 0)] {
            let ctx = Context::default();
            super::super::typing::install(&ctx);
            ctx.add_plugin(Presses::default());
            let field = Id::unique("field");
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let from = Pos2::new(10.0, 110.0);
            let (mut text, mut clicks) = (String::new(), 0);
            for frame in 0..10 {
                let input = RawInput {
                    time: Some(f64::from(frame) / 60.0),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(200.0, 200.0))),
                    events: match frame {
                        3 => vec![
                            Event::PointerMoved(from),
                            button(from, true),
                            button(to, false),
                        ],
                        _ => Vec::new(),
                    },
                    ..RawInput::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    ui.put(area(0.0), TextEdit::singleline(&mut text).id(field));
                    if frame == 0 {
                        ui.memory_mut(|m| m.request_focus(field));
                    }
                    let on = ui.interact(area(100.0), Id::unique("button"), Sense::click());
                    clicks += usize::from(on.clicked());
                });
                out.textures_delta.clear();
            }
            assert!(!ctx.text_edit_focused());
            assert_eq!(clicks, acts, "let go at {to:?}");
        }
    }
}
