// SPDX-License-Identifier: GPL-3.0-or-later

//! Where typing ends: a press of the main button outside the field that has the keys ends the
//! typing there, in every window, as on the Mac. egui ends it on a click only, so a slider, a
//! graph's handle or a level dragged would leave the field with the keys: Space would type in it
//! and be no GO, and the text typed before the drag would be taken after it.
//!
//! The press waits while the field takes or gives up its text, so what is pressed works on what
//! was typed. A press on the field itself, on its own scroll bar or on an open menu ends nothing,
//! and nor does another button. The typing in another window of the app stays, as a Mac window
//! keeps its field while another is in front.

use std::collections::HashMap;

use eframe::egui::{
    Context, Event, Id, Key, Order, Plugin, PointerButton, Pos2, RawInput, Rect, SurrenderFocusOn,
    TextEdit, Ui, ViewportCommand, ViewportId, text::CCursorRange,
};

use super::actions::PASTE_PLAIN;
use super::controls;

/// The rule, put on the context by [`install`].
#[derive(Default)]
struct Typing {
    windows: HashMap<ViewportId, Typed>,
    /// What the option was before each window now drawn (one is drawn inside another).
    options: Vec<SurrenderFocusOn>,
}

/// One window's typing and the input that waits for it to end.
#[derive(Default)]
struct Typed {
    /// The field that had the keys as the window was last drawn.
    field: Option<Id>,
    /// The field's own place where that is more than its text: its frame and scroll bar.
    around: Option<(Id, Rect)>,
    /// The field whose typing the last press ended, and whether that press is still to come: the
    /// menu bar's items can go back to it.
    left: Option<(Id, bool)>,
    /// What was selected in it: egui keeps only the caret once the keys are gone.
    selected: Option<CCursorRange>,
    held: Vec<Event>,
    /// The pass the held input belongs to: a window closed and made again starts over.
    pass: u64,
    step: Step,
    /// Its keys or its pointer were in use as it was last drawn: text typed, a menu, a press.
    busy: bool,
}

/// How far a press that waits has got: a pass for each.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Step {
    /// None waits.
    #[default]
    Free,
    /// The field ends its typing, if the press is outside it.
    End(Pos2),
    /// The press itself.
    Press,
    /// What the pointer did after it: the keys that follow go where the press put them.
    Rest,
}

/// Puts the rule on the app's context; once is enough, more does nothing.
pub fn install(ctx: &Context) {
    if ctx.plugin_opt::<Typing>().is_none() {
        ctx.add_plugin(Typing::default());
    }
}

/// Whether text is typed, a menu is open or the button is down in any window of the app: what comes
/// by itself then leaves the choice of cues alone, or the next key would do something else than the
/// operator means by it.
pub fn is_busy(ctx: &Context) -> bool {
    let Some(typing) = ctx.plugin_opt::<Typing>() else {
        return false;
    };
    // A window that is gone was not drawn since.
    let open: Vec<ViewportId> = ctx.input(|i| i.raw.viewports.keys().copied().collect());
    let typing = typing.lock();
    (typing.windows.iter()).any(|(id, window)| window.busy && open.contains(id))
}

/// `rect` is `field`'s own, its frame and scroll bar too: a press there is one in the field.
pub fn own_area(ctx: &Context, field: Id, rect: Rect) {
    if ctx.memory(|m| m.has_focus(field))
        && let Some(typing) = ctx.plugin_opt::<Typing>()
    {
        let window = ctx.viewport_id();
        typing.lock().windows.entry(window).or_default().around = Some((field, rect));
    }
}

/// [`own_area`] for a field in a scroll area of its own.
pub fn own_scroll(ui: &Ui, field: Id, shown: Rect) {
    let bar = ui.spacing().scroll.allocated_width();
    own_area(ui.ctx(), field, shown.with_max_x(shown.right() + bar));
}

/// The field the open menu, or the one just chosen from, was opened from: its typing was ended by
/// the press that opened the menu, and it is still there to type in.
pub fn left_for_menu(ctx: &Context) -> Option<Id> {
    let typing = ctx.plugin_opt::<Typing>()?;
    let (left, _) = typing.lock().windows.get(&ctx.viewport_id())?.left?;
    ctx.read_response(left)
        .filter(|r| r.enabled())
        .map(|r| r.id)
}

/// Whether text was typed as the open menu was opened, also where the field went with its typing, as a
/// cue list's cell does: the cues are not what the caret was in.
pub fn was_typing(ctx: &Context) -> bool {
    ctx.plugin_opt::<Typing>().is_some_and(|typing| {
        let typing = typing.lock();
        let window = typing.windows.get(&ctx.viewport_id());
        window.is_some_and(|w| w.left.is_some())
    })
}

/// Gives the keys back to the field [`left_for_menu`], what was selected in it selected again, and
/// `event` with them, as if it were pressed there.
pub fn send_back(ctx: &Context, field: Id, event: Option<Event>) {
    ctx.memory_mut(|m| m.request_focus(field));
    if let Some(typing) = ctx.plugin_opt::<Typing>() {
        let window = ctx.viewport_id();
        let mut typing = typing.lock();
        let window = typing.windows.entry(window).or_default();
        window.held.extend(event);
        if let Some(range) = window.selected.take()
            && let Some(mut state) = TextEdit::load_state(ctx, field)
        {
            state.cursor.set_char_range(Some(range));
            TextEdit::store_state(ctx, field, state);
        }
    }
    ctx.request_repaint();
}

fn is_key(event: &Event) -> bool {
    matches!(
        event,
        Event::Key { .. }
            | Event::Text(_)
            | Event::Paste(_)
            | Event::Cut
            | Event::Copy
            | Event::Ime(_)
    )
}

fn is_escape(event: &Event) -> bool {
    matches!(
        event,
        Event::Key {
            key: Key::Escape,
            pressed: true,
            ..
        }
    )
}

/// Where the main button went down.
fn press(event: &Event) -> Option<Pos2> {
    match event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            ..
        } => Some(*pos),
        _ => None,
    }
}

impl Typed {
    /// The events of this pass, out of those that waited and the new ones; the rest wait.
    fn take(&mut self, new: Vec<Event>) -> Vec<Event> {
        let mut events = std::mem::take(&mut self.held);
        events.extend(new);
        // The panic never waits, and Esc gives the typing up anyway.
        if events.iter().any(is_escape) {
            self.step = Step::Free;
            return events;
        }
        let mut each = events.iter().enumerate();
        let first = each.find_map(|(i, e)| Some((i, press(e)?)));
        let mut end = None;
        let now = match (self.step, first) {
            (Step::Free | Step::Rest, Some((at, pos))) if self.field.is_some() => {
                // Keys pressed before it are still the field's.
                let before = events.iter().take(at).any(is_key);
                self.step = if before { Step::Free } else { Step::End(pos) };
                end = (!before).then_some(pos);
                at
            }
            (Step::End(_), Some((at, _))) => {
                self.step = Step::Press;
                at + 1
            }
            (Step::Press, _) => {
                self.step = Step::Rest;
                events.iter().position(is_key).unwrap_or(events.len())
            }
            _ => {
                self.step = Step::Free;
                events.len()
            }
        };
        self.held = events.split_off(now.min(events.len()));
        // The pointer is where it will press, so that the pass finds what is there.
        events.extend(end.map(Event::PointerMoved));
        events
    }

    /// Whether a press at `at` is one in the field `field`, or on a menu over it.
    fn keeps(&self, ctx: &Context, field: Id, at: Pos2) -> bool {
        let hit = ctx.viewport(|v| {
            let hits = [&v.hits.click, &v.hits.drag];
            hits.into_iter().flatten().any(|w| w.id == field)
        });
        let own = ctx.read_response(field).map(|r| r.layer_id);
        let over = ctx.layer_id_at(at);
        let around = self
            .around
            .is_some_and(|(id, rect)| id == field && rect.contains(at));
        let menu = controls::menu_shown(ctx) && over.is_some_and(|l| l.order == Order::Foreground);
        hit || (around && over == own) || (menu && over != own)
    }
}

impl Plugin for Typing {
    fn debug_name(&self) -> &'static str {
        "typing"
    }

    fn input_hook(&mut self, ctx: &Context, input: &mut RawInput) {
        let Some(window) = self.windows.get_mut(&input.viewport_id) else {
            return;
        };
        if ctx.cumulative_pass_nr_for(input.viewport_id) < window.pass {
            *window = Typed::default();
        }
        input.events = window.take(std::mem::take(&mut input.events));
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let window = self.windows.entry(ctx.viewport_id()).or_default();
        // Any later press but one on a menu goes elsewhere for good.
        let pressed = ctx.input(|i| i.events.iter().find_map(press));
        if let (Some((field, coming)), Some(at)) = (window.left, pressed) {
            let over = ctx.layer_id_at(at);
            if coming {
                window.left = Some((field, false));
            } else if over.is_none_or(|l| l.order != Order::Foreground) {
                window.left = None;
            }
        }
        // Paste and Match Style: a paste, which brings no styles. Where the keyboard
        // types a character with these keys (AltGr is Ctrl and Alt), it is typed.
        let types = ctx.input(|i| i.events.iter().any(|e| matches!(e, Event::Text(_))));
        if window.field.is_some() && !types && ctx.input_mut(|i| i.consume_key(PASTE_PLAIN, Key::V))
        {
            super::format::paste_plain(ctx);
            ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
        }
        // A menu opened over the typing has the keys: none is typed, and its Esc closes it alone.
        if let Some(field) = window.field
            && controls::menu_shown(ctx)
        {
            let escaped = ctx.input_mut(|i| {
                i.events.retain(|e| match e {
                    Event::Key { pressed, .. } => !pressed || is_escape(e),
                    _ => !is_key(e),
                });
                i.events.iter().any(is_escape)
            });
            if escaped && ctx.memory(|m| m.focused().is_none()) {
                ctx.memory_mut(|m| m.request_focus(field));
            }
        }
        let field = ctx
            .text_edit_focused()
            .then(|| ctx.memory(|m| m.focused()))
            .flatten();
        if let (Step::End(at), Some(field)) = (window.step, field)
            && !window.keeps(ctx, field, at)
        {
            ctx.memory_mut(|m| m.surrender_focus(field));
            window.left = Some((field, true));
            window.selected = TextEdit::load_state(ctx, field).and_then(|s| s.cursor.char_range());
        }
        // egui would end it on a click of any button, on a menu's row too. A field that took the
        // keys since the window was drawn is not under the rule yet.
        let ruled = field.is_some() && field == window.field;
        self.options.push(ctx.options_mut(|o| {
            let now = &mut o.input_options.surrender_focus_on;
            let was = *now;
            if ruled {
                *now = SurrenderFocusOn::Never;
            }
            was
        }));
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        if let Some(was) = self.options.pop() {
            ctx.options_mut(|o| o.input_options.surrender_focus_on = was);
        }
        let window = self.windows.entry(ctx.viewport_id()).or_default();
        window.field = ctx
            .text_edit_focused()
            .then(|| ctx.memory(|m| m.focused()))
            .flatten();
        if window.field.is_some() {
            window.left = None;
        }
        window.busy = window.field.is_some()
            || eframe::egui::Popup::is_any_open(ctx)
            || ctx.input(|i| i.pointer.any_down());
        window.pass = ctx.cumulative_pass_nr();
        if !window.held.is_empty() {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use eframe::egui::{Modifiers, ViewportInfo, pos2, vec2};

    const FIELD: Pos2 = pos2(50.0, 20.0);
    const ELSEWHERE: Pos2 = pos2(150.0, 120.0);

    /// A window with a field at the top and something to drag under it, and what each saw.
    #[derive(Default)]
    struct Drawn {
        text: String,
        ended: bool,
        dragged: bool,
        escape: bool,
    }

    fn pass(ctx: &Context, window: &str, drawn: &mut Drawn, events: Vec<Event>) {
        let viewport_id = ViewportId::from_hash_of(window);
        let input = RawInput {
            viewport_id,
            viewports: std::iter::once((viewport_id, ViewportInfo::default())).collect(),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(200.0, 200.0))),
            events,
            ..RawInput::default()
        };
        let mut done = ctx.run_ui(input, |ui| {
            drawn.escape = ui.input(|i| i.key_pressed(Key::Escape));
            let id = Id::unique((window, "handle"));
            let handle = Rect::from_center_size(ELSEWHERE, vec2(60.0, 60.0));
            let under = ui.interact(handle, id, eframe::egui::Sense::drag());
            drawn.dragged = under.is_pointer_button_down_on();
            let id = Id::unique((window, "field"));
            let edit = TextEdit::singleline(&mut drawn.text).id(id);
            let field = Rect::from_center_size(FIELD, vec2(80.0, 20.0));
            drawn.ended = ui.put(field, edit).lost_focus();
        });
        done.textures_delta.clear();
    }

    fn press_at(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn click(at: Pos2) -> Vec<Event> {
        [true, false]
            .map(|down| press_at(at, PointerButton::Primary, down))
            .into()
    }

    #[test]
    fn typing_in_any_window_keeps_the_app_busy_until_it_ends_or_the_window_goes() {
        let (ctx, mut one) = typing();
        // Asked as another window is drawn, with these open.
        let busy = |open: &[&str]| {
            let info = |id: &&str| (ViewportId::from_hash_of(id), ViewportInfo::default());
            let input = RawInput {
                viewport_id: ViewportId::from_hash_of("two"),
                viewports: open.iter().map(info).collect(),
                ..RawInput::default()
            };
            let mut busy = false;
            let mut done = ctx.run_ui(input, |ui| busy = is_busy(ui.ctx()));
            done.textures_delta.clear();
            busy
        };
        assert!(busy(&["one", "two"]));
        assert!(!busy(&["two"]), "its window is gone");
        for event in click(ELSEWHERE) {
            pass(&ctx, "one", &mut one, vec![event]);
        }
        for _ in 0..3 {
            pass(&ctx, "one", &mut one, Vec::new());
        }
        assert!(!busy(&["one", "two"]), "it has ended");
    }

    /// Two windows, the caret in the first one's field.
    fn typing() -> (Context, Drawn) {
        let ctx = Context::default();
        install(&ctx);
        let mut one = Drawn::default();
        pass(&ctx, "one", &mut one, Vec::new());
        pass(&ctx, "one", &mut one, click(FIELD));
        pass(&ctx, "one", &mut one, vec![Event::Text("4".to_owned())]);
        assert_eq!(one.text, "4");
        (ctx, one)
    }

    #[test]
    fn typing_ends_a_pass_before_the_press_reaches_what_is_under_it() {
        let (ctx, mut one) = typing();
        let down = vec![
            Event::Text("0".to_owned()),
            press_at(ELSEWHERE, PointerButton::Primary, true),
        ];
        pass(&ctx, "one", &mut one, down);
        // What was typed before the press is in the field.
        assert_eq!(
            (one.text.as_str(), one.ended, one.dragged),
            ("40", false, false)
        );
        pass(&ctx, "one", &mut one, Vec::new());
        assert_eq!((one.ended, one.dragged), (true, false));
        pass(&ctx, "one", &mut one, Vec::new());
        assert!(one.dragged);
    }

    /// Each window's typing is its own, as on the Mac: a press in another ends none.
    #[test]
    fn a_press_in_another_window_leaves_the_typing_and_is_not_held_back() {
        let (ctx, mut one) = typing();
        let mut two = Drawn::default();
        pass(&ctx, "two", &mut two, Vec::new());
        let down = vec![press_at(ELSEWHERE, PointerButton::Primary, true)];
        pass(&ctx, "two", &mut two, down);
        assert!(two.dragged);
        pass(&ctx, "one", &mut one, vec![Event::Text("0".to_owned())]);
        assert_eq!((one.text.as_str(), one.ended), ("40", false));
    }

    #[test]
    fn another_button_leaves_the_typing_and_esc_never_waits() {
        let (ctx, mut one) = typing();
        for down in [true, false] {
            let right = vec![press_at(ELSEWHERE, PointerButton::Secondary, down)];
            pass(&ctx, "one", &mut one, right);
        }
        pass(&ctx, "one", &mut one, vec![Event::Text("0".to_owned())]);
        assert_eq!(one.text, "40");
        let escape = Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let press = press_at(ELSEWHERE, PointerButton::Primary, true);
        pass(&ctx, "one", &mut one, vec![press, escape]);
        assert!(one.escape);
    }

    /// A window closed as a press in it waited, then opened again, is not pressed.
    #[test]
    fn a_press_that_waited_in_a_window_since_closed_is_dropped() {
        let (ctx, mut one) = typing();
        let down = vec![press_at(ELSEWHERE, PointerButton::Primary, true)];
        pass(&ctx, "one", &mut one, down);
        let handle = ctx.plugin_opt::<Typing>().unwrap();
        let window = ViewportId::from_hash_of("one");
        assert!(!handle.lock().windows[&window].held.is_empty());
        let fresh = Context::default();
        install(&fresh);
        let moved = std::mem::take(&mut handle.lock().windows);
        fresh.plugin_opt::<Typing>().unwrap().lock().windows = moved;
        for _ in 0..3 {
            pass(&fresh, "one", &mut one, Vec::new());
            assert!(!one.dragged);
        }
    }
}
