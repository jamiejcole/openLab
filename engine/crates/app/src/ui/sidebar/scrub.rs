// SPDX-License-Identifier: GPL-3.0-or-later

//! Moving a running cue by its Active Cues row, as the Mac's does. The row's width is the whole of
//! what the row counts: a press off the buttons takes hold at that place, the line follows the
//! pointer, and the cue is told once, on release.

use eframe::egui::{self, Event, PointerButton, Pos2, Rect, Ui, pos2, vec2};
use openlab_core::ScrubOf;
use openlab_core::protocol::{TransportAction, WireCueState};
use openlab_core::{Cue, CueId, CueKind, GroupMode};

use crate::client::Doc;
use crate::ui::cue_list::loop_pass;
use crate::ui::window::{Do, View};

/// The line's width.
pub const LINE: f32 = 3.0;

/// What a row counts and can be moved in: which time (`scrub`'s `of`), how long it is and how far
/// the cue is into it, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub of: ScrubOf,
    pub length: f64,
    pub at: f64,
}

impl Span {
    fn new(of: ScrubOf, at: f64, length: f64) -> Option<Self> {
        (length.is_finite() && length > 0.0 && at.is_finite()).then(|| Self {
            of,
            length,
            at: at.clamp(0.0, length),
        })
    }
}

/// What `cue`'s row can be moved in now; none for a row with no line: nothing of known length
/// counts, or the show takes no transport from here.
pub fn span(doc: &Doc, cue: &Cue) -> Option<Span> {
    let store = &doc.store;
    let waits = store.waits.get(&cue.id).copied().unwrap_or_default();
    if doc.control_refusal().is_some()
        || doc.link_down()
        || store.previews_fading.contains(&cue.id)
        || waits.pre.is_some()
    {
        return None;
    }
    match &cue.kind {
        // A live input and a timecode output play no file.
        CueKind::Mic { .. } | CueKind::Timecode { .. } => return None,
        // A group of another mode has no time that says what plays.
        CueKind::Group { mode, .. }
            if !matches!(mode, GroupMode::Timeline | GroupMode::Playlist { .. }) =>
        {
            return None;
        }
        _ => {}
    }
    let run = store.state(cue.id);
    match run.state {
        WireCueState::PreWaiting | WireCueState::Stopping => return None,
        // One its lost device left paused is not moved.
        WireCueState::Paused if run.reason.is_some() => return None,
        _ => {}
    }
    if let Some(p) = store.progress.get(&cue.id) {
        return match p.remaining {
            Some(left) => Span::new(ScrubOf::Action, p.elapsed, p.elapsed + left),
            None => loop_pass(store, cue, p)
                .and_then(|(into, length)| Span::new(ScrubOf::Pass, into, length)),
        };
    }
    let post = waits
        .post
        .filter(|_| matches!(run.state, WireCueState::PostWaiting | WireCueState::Paused))?;
    Span::new(
        ScrubOf::PostWait,
        post.elapsed,
        post.elapsed + post.remaining,
    )
}

/// A row's line held by the pointer. Kept by cue, never by row: rows move while it is held.
#[derive(Clone, Copy, Debug)]
struct Hold {
    cue: CueId,
    of: ScrubOf,
    /// Which run of the cue was pressed ([`crate::store::Store::started`]).
    run: u64,
    /// The row as it was pressed: where its time starts and how wide the whole of it is.
    left: f32,
    width: f32,
    /// Where the pointer is along the row, 0 to 1.
    fraction: f64,
}

impl Hold {
    fn follow(&mut self, at: Pos2) {
        let fraction = f64::from((at.x - self.left) / self.width);
        if fraction.is_finite() {
            self.fraction = fraction.clamp(0.0, 1.0);
        }
    }
}

/// What a window keeps of its Active Cues rows' lines.
#[derive(Default)]
pub struct State {
    hold: Option<Hold>,
    /// The rows as last drawn.
    rows: Option<Vec<CueId>>,
    /// Where the pointer was as the rows moved under it: no line until it moves again.
    still: Option<Pos2>,
    /// The pass the list was last drawn in.
    drawn: u64,
}

impl State {
    /// Ends a hold and tells nothing: Esc, or the row no longer counting what was held.
    pub fn end(&mut self) {
        self.hold = None;
    }
}

/// The pointer of this pass, as the rows take it.
pub(super) struct Pointer {
    /// Where the main button went down in this pass.
    press: Option<Pos2>,
    /// Where it then came up, in the same pass.
    click: Option<Pos2>,
    hover: Option<Pos2>,
    /// Where the button held now went down.
    origin: Option<Pos2>,
}

/// Before the rows are drawn: the hold follows the pointer, ends, or is let go.
pub(super) fn begin(ui: &Ui, view: &mut View<'_>, active: &[CueId]) -> Pointer {
    let pass = ui.ctx().cumulative_pass_nr();
    let (press, release, hover, latest, down, origin, focused) = ui.input(|i| {
        let mut press = None;
        // The button's release before any press of this pass, and after one.
        let mut release = (None, None);
        for event in &i.events {
            if let Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                ..
            } = event
            {
                match (*pressed, press) {
                    (true, _) => press = Some(*pos),
                    (false, None) => release.0 = Some(*pos),
                    (false, Some(_)) => release.1 = Some(*pos),
                }
            }
        }
        (
            press,
            release,
            i.pointer.hover_pos(),
            i.pointer.latest_pos(),
            i.pointer.primary_down(),
            i.pointer.press_origin(),
            i.focused,
        )
    });
    let state = &mut view.win.scrub;
    // Not drawn in the pass before: the tab was away, and what was held with it.
    if pass > state.drawn + 1 {
        state.hold = None;
    }
    state.drawn = pass;
    if state.rows.as_deref() != Some(active) {
        if state.rows.is_some() {
            state.still = hover;
        }
        state.rows = Some(active.to_vec());
    }
    if state.still != hover {
        state.still = None;
    }
    // Windows gives no release to a window that lost the keys while the button was down.
    if !focused {
        state.hold = None;
    }
    check(view, active);
    if let Some(at) = release.0 {
        let_go(view, at);
    }
    let state = &mut view.win.scrub;
    if press.is_some() {
        state.hold = None;
    } else if down {
        if let (Some(hold), Some(at)) = (state.hold.as_mut(), latest) {
            hold.follow(at);
        }
    } else {
        // A release that never came: nothing is told.
        state.hold = None;
    }
    Pointer {
        press,
        click: release.1,
        hover,
        origin,
    }
}

/// After the rows are drawn: a press let go of in the pass it went down in.
pub(super) fn finish(view: &mut View<'_>, pointer: &Pointer) {
    if let Some(at) = pointer.click {
        let_go(view, at);
    }
}

/// A held row whose cue ended, stops, or counts something else now is held no longer.
fn check(view: &mut View<'_>, active: &[CueId]) {
    let Some(hold) = view.win.scrub.hold else {
        return;
    };
    let store = &view.doc.store;
    let still = active.contains(&hold.cue)
        && store.started(hold.cue) == hold.run
        && store
            .cue(hold.cue)
            .and_then(|cue| span(view.doc, cue))
            .is_some_and(|span| span.of == hold.of);
    if !still {
        view.win.scrub.hold = None;
    }
}

/// Letting go tells the cue that was pressed, once.
fn let_go(view: &mut View<'_>, at: Pos2) {
    let Some(mut hold) = view.win.scrub.hold.take() else {
        return;
    };
    hold.follow(at);
    let Some(span) = view
        .doc
        .store
        .cue(hold.cue)
        .and_then(|cue| span(view.doc, cue))
    else {
        return;
    };
    if span.of == hold.of {
        view.out.push(Do::Transport(vec![TransportAction::Scrub {
            cue: hold.cue,
            to: hold.fraction * span.length,
            of: span.of,
        }]));
    }
}

/// A row as the pointer may take it.
pub(super) struct Row<'a> {
    pub cue: &'a Cue,
    /// The row's time runs across it.
    pub cell: Rect,
    /// Its buttons: a press on one is the button's.
    pub buttons: [Rect; 2],
    pub response: &'a egui::Response,
    /// Where the list's scroll bar is, over the rows' right edge.
    pub bar_from: Option<f32>,
}

/// Where `row`'s line stands, 0 to 1, and whether it is held there; none: no line. A press on the
/// row takes hold.
pub(super) fn line(
    ui: &Ui,
    view: &mut View<'_>,
    pointer: &Pointer,
    row: &Row<'_>,
    span: Option<Span>,
) -> Option<(f64, bool)> {
    let span = span?;
    let id = row.cue.id;
    if let Some(at) = pointer.press
        && row.cell.contains(at)
        && row.buttons.iter().all(|b| !b.contains(at))
        && row.bar_from.is_none_or(|x| at.x < x)
        && row.response.contains_pointer()
        && row.cell.width() > 0.0
        && !view.win.asking
        && !egui::Popup::is_any_open(ui.ctx())
    {
        let mut hold = Hold {
            cue: id,
            of: span.of,
            run: view.doc.store.started(id),
            left: row.cell.left(),
            width: row.cell.width(),
            fraction: 0.0,
        };
        hold.follow(at);
        view.win.scrub.hold = Some(hold);
    }
    let state = &view.win.scrub;
    if let Some(hold) = state.hold {
        // One row is held: the pointer's being over another draws nothing there.
        return (hold.cue == id).then_some((hold.fraction, true));
    }
    let over = row.response.contains_pointer()
        && pointer.hover.is_some_and(|p| row.cell.contains(p))
        // Nothing dragged draws a line in passing: a press on one of the row's own buttons
        // leaves it.
        && pointer.origin.is_none_or(|p| row.buttons.iter().any(|b| b.contains(p)))
        && state.still.is_none();
    over.then(|| (span.at / span.length, false))
}

/// The line on its row: whole at both ends, as high as the row.
pub(super) fn place(cell: Rect, fraction: f64) -> Rect {
    #[allow(clippy::cast_possible_truncation)]
    let at = cell.left() + fraction.clamp(0.0, 1.0) as f32 * cell.width() - LINE / 2.0;
    let x = at.min(cell.right() - LINE).max(cell.left());
    Rect::from_min_size(pos2(x, cell.top()), vec2(LINE, cell.height()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_that_is_no_number_or_no_length_gives_no_line() {
        for length in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(Span::new(ScrubOf::Action, 1.0, length), None, "{length}");
        }
        assert_eq!(Span::new(ScrubOf::Action, f64::NAN, 10.0), None);
        let past = Span::new(ScrubOf::Action, f64::MAX, 10.0).map(|s| s.at);
        assert_eq!(past, Some(10.0));
    }

    #[test]
    fn a_row_of_no_width_moves_nothing_and_the_line_stays_on_its_row() {
        let mut hold = Hold {
            cue: CueId(uuid::Uuid::nil()),
            of: ScrubOf::Action,
            run: 0,
            left: 10.0,
            width: 0.0,
            fraction: 0.5,
        };
        hold.follow(pos2(10.0, 0.0));
        assert!((hold.fraction - 0.5).abs() < f64::EPSILON);
        hold.follow(pos2(20.0, 0.0));
        assert!((0.0..=1.0).contains(&hold.fraction));
        let cell = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 64.0));
        assert!((place(cell, 1.0).right() - 200.0).abs() < f32::EPSILON);
        assert!(place(cell, 0.0).left().abs() < f32::EPSILON);
    }
}
