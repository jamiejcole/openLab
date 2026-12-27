// SPDX-License-Identifier: GPL-3.0-or-later

//! Preview / audition (CUE-05, PB-09): the operator plays a cue to listen to it, outside the
//! show. A preview has no cue state, no pre-wait, no post-wait, no continue and no effect on any
//! playhead, on double-GO protection or on the groups around the cue; its start and stop carry
//! their own variants so the binary can route them to the audition output, and Pause All /
//! Resume All pause and resume it with the show's `PauseVoice` / `ResumeVoice` for its run.

use std::collections::BTreeSet;

use crate::cue::{Cue, CueKind, FadeCurve};
use crate::model::{CueId, Workspace};
use crate::playback_rate::Playback;

use super::audition::Route;
use super::time::{SampleTime, seconds_to_samples};
use super::transport::PANIC_CURVE;
use super::types::{Action, BrokenReason, EngineWarning, PreviewIgnoredReason, RunId, StopFade};
use super::{Ctx, CueEngine};

/// Previews are numbered from here, apart from the show's runs: the show's `RunId`s are the same
/// whether or not the operator previews anything (a preview is invisible to the show), and a
/// preview's id can still be used as a voice id because it never collides with a show run's.
pub const PREVIEW_RUN_BASE: u64 = 1 << 63;

/// How long a stopped preview fades out, so the operator's headphones do not click.
pub const PREVIEW_STOP_FADE_SECONDS: f64 = 0.05;

/// Whether a cue of this kind is heard or seen in a preview, by itself and in its group's alike. A
/// Network or MIDI cue is not: its preview is a message sent out, which nothing takes back, so only
/// the operator sends it, cue by cue.
fn plays(kind: &CueKind) -> bool {
    matches!(
        kind,
        CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Text { .. }
    )
}

/// A cue being previewed.
#[derive(Clone, Copy, Debug)]
pub(super) struct Preview {
    pub run: RunId,
    /// The sample its voice (this segment of it, after a resume) starts on; nothing for it is
    /// dated earlier.
    pub started: SampleTime,
    /// Where in the cue's action the voice is on `started` (0, or where a pause left it).
    pub offset: SampleTime,
    /// Paused by Pause All on this sample (QLab check V4).
    pub paused_at: Option<SampleTime>,
    /// A Video cue's preview: its picture is not a mixer voice, so nothing reports its end; the
    /// length the binary tells (`ActionLength`) is the deadline it ends on.
    pub timed: bool,
    /// The sample a timed preview ends on, once its length is known.
    pub ends: Option<SampleTime>,
    /// It has effects that can sound on after it has ended by itself. A stop fades it to silence,
    /// and a timed one is cut on its known end, so neither leaves a tail.
    pub rings: bool,
    /// How the cue has its file play, as of the last edit its voice was given.
    pub playback: Option<Playback>,
}

/// The voice of a preview fading out in a Panic: no longer a preview (its cue can be previewed
/// afresh), but told as one until it is silent, and a second Panic during the fade still cuts it at
/// once (QLab check V6).
#[derive(Clone, Copy, Debug)]
pub(super) struct PanickedPreview {
    pub cue: CueId,
    pub run: RunId,
    pub started: SampleTime,
    /// The panic's end, where it is silent.
    pub ends: SampleTime,
    /// As [`Preview::rings`].
    pub rings: bool,
    /// Its end is not told yet: the cue still shows its mark.
    pub shown: bool,
}

impl CueEngine {
    /// Whether the cue is being previewed now (a group: while any cue its preview started is
    /// still being previewed).
    pub fn is_previewing(&self, cue: CueId) -> bool {
        self.own_preview(cue)
            || self.awake().is_some_and(|a| a.own_preview(cue))
            || (self.side.as_ref()).is_some_and(|s| s.previewed_in_show.contains(&cue))
    }

    /// Whether the cue is being previewed by this engine itself: among the show's previews, not
    /// the auditions', or the other way round.
    pub(super) fn own_preview(&self, cue: CueId) -> bool {
        self.previews.contains_key(&cue) || self.group_previews.contains_key(&cue)
    }

    /// Whether the cue shows a preview of this engine's: one, or its voice fading out in a panic.
    pub(super) fn shows_preview(&self, cue: CueId) -> bool {
        self.own_preview(cue)
            || self.panicked_groups.contains_key(&cue)
            || (self.panicked_previews.iter()).any(|p| p.shown && p.cue == cue)
    }

    /// Every cue that shows a preview, groups included, in id order: one that a panic is fading out
    /// too, until it is silent.
    pub fn previewing(&self) -> impl Iterator<Item = CueId> + '_ {
        let auditions = self.awake().map(Self::shown_previews).unwrap_or_default();
        let mut all = self.shown_previews();
        all.extend(auditions);
        all.into_iter()
    }

    /// Those of [`Self::previewing`] that only fade out in a panic: they can be previewed afresh.
    pub fn previews_fading(&self) -> impl Iterator<Item = CueId> + '_ {
        self.previewing().filter(|cue| !self.is_previewing(*cue))
    }

    pub(super) fn own_previews(&self) -> BTreeSet<CueId> {
        (self.previews.keys())
            .chain(self.group_previews.keys())
            .copied()
            .collect()
    }

    /// The cues of [`Self::shows_preview`].
    pub(super) fn shown_previews(&self) -> BTreeSet<CueId> {
        let mut all = self.own_previews();
        all.extend(self.panicked_groups.keys());
        all.extend(
            (self.panicked_previews.iter())
                .filter(|p| p.shown)
                .map(|p| p.cue),
        );
        all
    }

    /// The voice id of the cue's preview on the show's outputs, if it is being previewed (none
    /// for a group).
    pub fn preview_run(&self, cue: CueId) -> Option<RunId> {
        self.previews.get(&cue).map(|p| p.run)
    }

    /// Plays `cue` from its start, now. A cue that [`plays`] plays itself; a group plays every armed
    /// one inside it at once, whatever its mode (QLab check V1). A disarmed cue is refused (check V2),
    /// a cue with problems is refused as for any start, and one that is already being previewed
    /// is left alone.
    pub(super) fn preview(&mut self, cue: CueId, route: Route, cx: &mut Ctx) {
        let Some(model) = cx.ws.find_cue(cue) else {
            return cx.warn(EngineWarning::UnknownCue { cue });
        };
        let ignored = |reason| EngineWarning::PreviewIgnored { cue, reason };
        let group = match &model.kind {
            // The inspector's Send button: the message goes out once, now, as the cue's action
            // would. No preview state: nothing to stop.
            CueKind::Network {
                destination,
                address,
                args,
                send,
            } => {
                // As the cue's action would: a disarmed cue sends nothing. Only the cue's own
                // flag counts, the same check its action makes.
                if !self.is_armed(model) {
                    return cx.warn(ignored(PreviewIgnoredReason::Disarmed));
                }
                if self.refuses(cue, route, cx) {
                    return self.warn_refused(cue, route, cx);
                }
                // One message, also for a cue with a duration: its first.
                let on = cx.ws.network_message_type(*destination);
                let Ok(message) = send.single_message(on, address, args) else {
                    return cx.warn(EngineWarning::CueBroken { cue });
                };
                let action = Action::SendNetwork {
                    cue,
                    at: cx.now,
                    destination: *destination,
                    message,
                };
                return cx.out.extend(route.send(action));
            }
            // As a Network cue's Send: the MIDI cue's message once, now (a fade's first value).
            CueKind::Midi { patch, message } => {
                if !self.is_armed(model) {
                    return cx.warn(ignored(PreviewIgnoredReason::Disarmed));
                }
                if self.refuses(cue, route, cx) {
                    return self.warn_refused(cue, route, cx);
                }
                let (Some(patch), Ok(bytes)) = (patch, message.single_message()) else {
                    return cx.warn(EngineWarning::CueBroken { cue });
                };
                let action = Action::SendMidi {
                    cue,
                    at: cx.now,
                    patch: *patch,
                    bytes,
                };
                return cx.out.extend(route.send(action));
            }
            CueKind::Group { .. } => true,
            kind if plays(kind) => false,
            _ => return cx.warn(ignored(PreviewIgnoredReason::NotAudio)),
        };
        if self.is_previewing(cue) {
            return cx.warn(ignored(PreviewIgnoredReason::AlreadyPreviewing));
        }
        if !self.is_armed(model) {
            return cx.warn(ignored(PreviewIgnoredReason::Disarmed));
        }
        if !group {
            if self.refuses(cue, route, cx) {
                return self.warn_refused(cue, route, cx);
            }
            return self.start_preview(cue, route, cx);
        }
        let mut started = BTreeSet::new();
        for child in self.previewable_children(model, cx.ws) {
            // Being previewed on its own already: it stays one preview. A child with the
            // group's own id (duplicate ids) is left out above; this holds even if the cue
            // index has not yet noticed the duplicate (an unsignalled edit).
            if child == cue || self.is_previewing(child) {
                continue;
            }
            if self.refuses(child, route, cx) {
                self.warn_refused(child, route, cx);
                continue;
            }
            self.start_preview(child, route, cx);
            started.insert(child);
        }
        if started.is_empty() {
            return cx.warn(ignored(PreviewIgnoredReason::NothingToPreview));
        }
        self.group_previews.insert(cue, started);
        cx.out.push(Action::PreviewChanged {
            cue,
            active: true,
            at: cx.now,
        });
    }

    /// The cues a preview of `group` plays: every armed one inside it, at any depth,
    /// leaving out what is inside a disarmed group (the show would not start it either).
    /// Iterative, so nesting depth cannot overflow the stack.
    ///
    /// A preview is named by its id from here on (`PreviewStart`, the host's media lookup,
    /// `sync_previews`), and an id names the first cue that has it. With duplicate ids (a load
    /// error no command can make) a cue whose id names another cue first (the group itself,
    /// a Start cue, another cue that plays) is left out, so the engine never previews an id
    /// that the workspace resolves to something else.
    fn previewable_children(&self, group: &Cue, ws: &Workspace) -> Vec<CueId> {
        let duplicates = self.problems.tree().has_duplicates();
        let named = |child: &Cue| {
            !duplicates
                || ws
                    .find_cue(child.id)
                    .is_some_and(|c| std::ptr::eq(c, child))
        };
        let mut out = Vec::new();
        let mut stack: Vec<std::slice::Iter<'_, Cue>> = vec![group.children().iter()];
        while let Some(level) = stack.last_mut() {
            let Some(child) = level.next() else {
                stack.pop();
                continue;
            };
            if !self.is_armed(child) {
                continue;
            }
            match &child.kind {
                CueKind::Group { .. } => stack.push(child.children().iter()),
                kind if plays(kind) && named(child) => out.push(child.id),
                _ => {}
            }
        }
        out
    }

    fn start_preview(&mut self, cue: CueId, route: Route, cx: &mut Ctx) {
        if let (Some(side), Route::Audition(outputs)) = (&mut self.side, route) {
            side.preview_routes.insert(cue, outputs);
        }
        let run = self.new_preview_run();
        let at = cx.now;
        let timed = cx
            .ws
            .find_cue(cue)
            .is_some_and(|c| matches!(c.kind, CueKind::Video { .. } | CueKind::Text { .. }));
        let effects = cx.ws.find_cue(cue).and_then(|c| c.kind.effects());
        let rings = effects.is_some_and(|e| super::effects::any_on(e));
        let playback = cx.ws.find_cue(cue).and_then(|c| c.kind.playback());
        self.previews.insert(
            cue,
            Preview {
                run,
                started: at,
                offset: 0,
                paused_at: None,
                timed,
                ends: None,
                rings,
                playback,
            },
        );
        cx.out.push(Action::PreviewStart { cue, run, at });
        cx.out.push(Action::PreviewChanged {
            cue,
            active: true,
            at,
        });
    }

    pub(super) fn new_preview_run(&mut self) -> RunId {
        let run = RunId(PREVIEW_RUN_BASE.saturating_add(self.next_preview));
        self.next_preview = self.next_preview.saturating_add(1);
        run
    }

    /// Ends the cue's preview (all of them for `None`; for a group, every cue its preview
    /// plays): fading out briefly, or at once when `hard` or paused (a paused voice is silent).
    /// The preview is over as of now; the fade is the mixer's. One already fading out in a panic
    /// ends so too, or with the panic if that is sooner.
    pub(super) fn stop_previews(&mut self, cue: Option<CueId>, hard: bool, cx: &mut Ctx) {
        let cues: Vec<CueId> = match cue {
            Some(cue) => match self.group_previews.get(&cue) {
                Some(children) => children.iter().copied().collect(),
                None => vec![cue],
            },
            None => self.previews.keys().copied().collect(),
        };
        let fading = cue.and_then(|c| self.panicked_groups.get(&c).cloned());
        let fading = fading.unwrap_or_default();
        let frames = seconds_to_samples(PREVIEW_STOP_FADE_SECONDS, self.config.sample_rate());
        self.cut_panicked_previews(
            |p| cue.is_none_or(|c| p.cue == c || fading.contains(&p.cue)),
            if hard { 0 } else { frames },
            cx,
        );
        // What previews that ended by themselves still sound goes the same way.
        let end = (!hard && frames > 0).then(|| cx.now.saturating_add(frames));
        // A group's are its cues', which its preview lets go of as they end.
        let all = cue.is_none();
        let inside = cue.map(|c| self.inside(c, cx)).unwrap_or_default();
        self.silence_tails(
            |_, t| t.preview && (all || cues.contains(&t.cue) || inside.contains(&t.cue)),
            end,
            cx,
        );
        for cue in cues {
            let Some(preview) = self.previews.remove(&cue) else {
                continue;
            };
            let fade = (!hard && frames > 0 && preview.paused_at.is_none()).then_some(StopFade {
                frames,
                curve: FadeCurve::Linear,
            });
            self.end_preview(cue, preview, fade, cx);
        }
    }

    /// Stops the voice of a preview already taken out of `previews` and reports it ended.
    fn end_preview(&mut self, cue: CueId, preview: Preview, fade: Option<StopFade>, cx: &mut Ctx) {
        // Never before the voice's own start sample, so a stop cannot overtake its start.
        let at = cx.now.max(preview.started);
        self.end_preview_at(cue, preview, fade, at, cx);
    }

    /// The deadline of every timed (Video) preview that has come (`ends`, from its picture's
    /// length): the picture stops on that sample and the preview is over, as a show cue's
    /// action ends on its length.
    pub(super) fn end_timed_previews(&mut self, cx: &mut Ctx) {
        let due: Vec<(CueId, SampleTime)> = (self.previews.iter())
            .filter(|(_, p)| p.paused_at.is_none())
            .filter_map(|(cue, p)| Some((*cue, p.ends.filter(|e| *e <= cx.horizon)?)))
            .collect();
        for (cue, ends) in due {
            if let Some(preview) = self.previews.remove(&cue) {
                let at = ends.max(preview.started);
                self.end_preview_at(cue, preview, None, at, cx);
            }
        }
    }

    /// The earliest sample a timed preview ends on, or one a panic is fading out is silent on.
    pub(super) fn next_preview_end(&self) -> Option<SampleTime> {
        let timed = (self.previews.values())
            .filter(|p| p.paused_at.is_none())
            .filter_map(|p| p.ends);
        let fading = (self.panicked_previews.iter())
            .filter(|p| p.shown)
            .map(|p| p.ends);
        timed.chain(fading).min()
    }

    /// The binary tells a preview's length: a timed one ends that long after its (re)start.
    /// Returns whether `run` is a preview's.
    pub(super) fn preview_length(&mut self, cue: CueId, run: RunId, frames: SampleTime) -> bool {
        match self.previews.get_mut(&cue) {
            Some(p) if p.run == run => {
                if p.timed && p.paused_at.is_none() {
                    // The binary tells the whole action's length: after a pause it has the offset
                    // already behind it, as `Run::planned_end` counts.
                    p.ends = Some(p.started.saturating_add(frames.saturating_sub(p.offset)));
                }
                true
            }
            _ => false,
        }
    }

    fn end_preview_at(
        &mut self,
        cue: CueId,
        preview: Preview,
        fade: Option<StopFade>,
        at: SampleTime,
        cx: &mut Ctx,
    ) {
        cx.out.push(Action::PreviewStop {
            cue,
            run: preview.run,
            at,
            fade,
        });
        self.tell_over(cue, at, cx);
        self.preview_gone(cue, at, cx);
    }

    /// `cue`'s preview has ended: a group preview it was part of ends with the last cue it plays.
    fn preview_gone(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let mut ended = Vec::new();
        for (group, children) in &mut self.group_previews {
            if children.remove(&cue) && children.is_empty() {
                ended.push(*group);
            }
        }
        for group in ended {
            self.group_previews.remove(&group);
            self.tell_over(group, at, cx);
        }
    }

    /// Tells that a preview of `cue` ended on `at`: it is over, unless a panic still fades out the voice
    /// of one before it, which the cue shows until that is silent.
    fn tell_over(&self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        cx.out.push(if self.shows_preview(cue) {
            Action::PreviewFading { cue, at }
        } else {
            let active = false;
            Action::PreviewChanged { cue, active, at }
        });
    }

    /// The voice of `cue`'s preview that a panic was fading out is silent on `at`: its mark goes, and
    /// with the last of a group's the group's, unless they are previewed afresh.
    fn panicked_gone(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let mut ended = vec![cue];
        self.panicked_groups.retain(|group, children| {
            let last = children.remove(&cue) && children.is_empty();
            if last {
                ended.push(*group);
            }
            !last
        });
        for cue in ended {
            if !self.own_preview(cue) {
                let active = false;
                cx.out.push(Action::PreviewChanged { cue, active, at });
            }
        }
    }

    /// Tells the end of the previews a panic was fading out that are silent by the end of this call's
    /// window, or with `over` all of them.
    pub(super) fn end_panicked_previews(&mut self, over: bool, cx: &mut Ctx) {
        let mut due = Vec::new();
        for p in &mut self.panicked_previews {
            if p.shown && (over || p.ends <= cx.horizon) {
                p.shown = false;
                due.push((p.cue, if over { cx.now } else { p.ends }));
            }
        }
        for (cue, at) in due {
            self.panicked_gone(cue, at, cx);
        }
        if over {
            self.panicked_previews.clear();
        }
    }

    /// Ends the voices a panic is fading out of the previews that `of` picks: over `frames`, or by the
    /// panic's end if that is sooner (0: cut).
    pub(super) fn cut_panicked_previews(
        &mut self,
        of: impl Fn(&PanickedPreview) -> bool,
        frames: SampleTime,
        cx: &mut Ctx,
    ) {
        let (cut, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.panicked_previews)
            .into_iter()
            .partition(of);
        self.panicked_previews = kept;
        for p in cut {
            let at = cx.now.max(p.started);
            let frames = frames.min(p.ends.saturating_sub(at));
            cx.out.push(Action::PreviewStop {
                cue: p.cue,
                run: p.run,
                at,
                fade: (frames > 0).then_some(StopFade {
                    frames,
                    curve: FadeCurve::Linear,
                }),
            });
            if p.shown {
                self.panicked_gone(p.cue, at, cx);
            }
        }
    }

    /// Pause All: every playing preview pauses where it is (QLab check V4).
    pub(super) fn pause_previews(&mut self, cx: &mut Ctx) {
        let now = cx.now;
        for (&cue, preview) in &mut self.previews {
            if preview.paused_at.is_some() {
                continue;
            }
            let at = now.max(preview.started);
            preview.paused_at = Some(at);
            cx.out.push(Action::PauseVoice {
                cue,
                run: preview.run,
                at,
                offset: preview
                    .offset
                    .saturating_add(at.saturating_sub(preview.started)),
            });
        }
    }

    /// Resume All: every paused preview plays on from where it paused, with a fresh voice id
    /// (as a show cue's resume), so a late end report of the paused segment is stale.
    pub(super) fn resume_previews(&mut self, cx: &mut Ctx) {
        let now = cx.now;
        let paused: Vec<CueId> = (self.previews.iter())
            .filter(|(_, p)| p.paused_at.is_some())
            .map(|(cue, _)| *cue)
            .collect();
        for cue in paused {
            let run = self.new_preview_run();
            let Some(preview) = self.previews.get_mut(&cue) else {
                continue;
            };
            let Some(paused_at) = preview.paused_at.take() else {
                continue;
            };
            let offset = preview
                .offset
                .saturating_add(paused_at.saturating_sub(preview.started));
            let paused = preview.run;
            let at = now.max(paused_at);
            *preview = Preview {
                run,
                started: at,
                offset,
                paused_at: None,
                timed: preview.timed,
                ends: None,
                rings: preview.rings,
                playback: preview.playback,
            };
            cx.out.push(Action::ResumeVoice {
                cue,
                run,
                paused,
                at,
                offset,
            });
        }
    }

    /// Panic (QLab checks V4 and V6): a playing preview fades out with the show, ending on
    /// `end`, and keeps its mark until then; a paused one stops at once. With `end` `None` (a
    /// second Panic during the fade, or a panic time of 0) every preview stops at once, and so do
    /// the voices still fading out from the first Panic.
    pub(super) fn panic_previews(&mut self, end: Option<SampleTime>, cx: &mut Ctx) {
        let now = cx.now;
        self.cut_panicked_previews(|_| true, 0, cx);
        let Some(end) = end else {
            return self.stop_previews(None, true, cx);
        };
        let cues: Vec<CueId> = self.previews.keys().copied().collect();
        for cue in cues {
            let Some(preview) = self.previews.remove(&cue) else {
                continue;
            };
            let at = now.max(preview.started);
            if preview.paused_at.is_some() || at >= end {
                self.end_preview(cue, preview, None, cx);
                continue;
            }
            let fade = StopFade {
                frames: end - at,
                curve: PANIC_CURVE,
            };
            cx.out.push(Action::PreviewStop {
                cue,
                run: preview.run,
                at,
                fade: Some(fade),
            });
            self.panicked_previews.push(PanickedPreview {
                cue,
                run: preview.run,
                started: preview.started,
                ends: end,
                rings: preview.rings,
                shown: true,
            });
        }
        // What is left of the groups' previews fades out with them.
        self.panicked_groups = std::mem::take(&mut self.group_previews);
        for cue in self.shown_previews() {
            cx.out.push(Action::PreviewFading { cue, at: now });
        }
    }

    /// Feedback: the voice of a preview ended by itself. Returns whether `run` was a preview's.
    /// An end dated after a pause comes from carrying out the pause and is ignored, as for a show
    /// cue; one dated on the pause sample is an end (see `CueEngine::action_ended`).
    pub(super) fn preview_ended(
        &mut self,
        cue: CueId,
        run: RunId,
        at: SampleTime,
        cx: &mut Ctx,
    ) -> bool {
        if self.forget_panicked_preview(cue, run, at, cx) {
            return true;
        }
        let Some(preview) = self.previews.get(&cue).copied() else {
            return false;
        };
        if preview.run != run {
            return false;
        }
        if preview.paused_at.is_some_and(|p| at > p) {
            return true;
        }
        self.previews.remove(&cue);
        let at = at.max(preview.started);
        if preview.rings {
            self.leave_tail(cue, run, at, preview.started).preview = true;
        }
        self.tell_over(cue, at, cx);
        self.preview_gone(cue, at, cx);
        true
    }

    /// Feedback: the voice of a preview failed. Returns whether `run` was a preview's.
    pub(super) fn preview_failed(
        &mut self,
        cue: CueId,
        run: RunId,
        reason: BrokenReason,
        cx: &mut Ctx,
    ) -> bool {
        if self.forget_panicked_preview(cue, run, cx.now, cx) {
            return true;
        }
        if !matches!(self.previews.get(&cue), Some(p) if p.run == run) {
            return false;
        }
        if let Some(preview) = self.previews.remove(&cue) {
            // Freed at once, as a failed show voice is.
            self.end_preview(cue, preview, None, cx);
            cx.warn(EngineWarning::PreviewFailed { cue, reason });
        }
        true
    }

    /// Whether `run` was the voice of a preview fading out in a Panic, now forgotten: its own
    /// sound ended on `at`. What its effects still sound fades on with the panic, as a tail that a
    /// second Panic cuts.
    fn forget_panicked_preview(
        &mut self,
        cue: CueId,
        run: RunId,
        at: SampleTime,
        cx: &mut Ctx,
    ) -> bool {
        let found = (self.panicked_previews.iter()).position(|p| p.cue == cue && p.run == run);
        if let Some(i) = found {
            let p = self.panicked_previews.swap_remove(i);
            if p.rings && at < p.ends {
                let tail = self.leave_tail(cue, run, at, p.started);
                tail.preview = true;
                tail.fading = true;
                tail.ends = p.ends;
            }
            if p.shown {
                self.panicked_gone(cue, at.max(p.started), cx);
            }
        }
        found.is_some()
    }

    /// Stops previews of cues that are gone from the workspace or no longer play, and
    /// group previews whose group is gone or no longer a group (with the cues they play).
    pub(super) fn sync_previews(&mut self, cx: &mut Ctx) {
        let ws = cx.ws;
        let groups: Vec<CueId> = (self.group_previews.keys())
            .copied()
            .filter(|g| {
                !ws.find_cue(*g)
                    .is_some_and(|c| matches!(c.kind, CueKind::Group { .. }))
            })
            .collect();
        let gone: Vec<CueId> = (self.previews.keys())
            .copied()
            .filter(|cue| !ws.find_cue(*cue).is_some_and(|c| plays(&c.kind)))
            .collect();
        for group in groups {
            self.stop_previews(Some(group), true, cx);
            // A group whose cues had all ended or moved on still goes.
            if self.group_previews.remove(&group).is_some() {
                cx.out.push(Action::PreviewChanged {
                    cue: group,
                    active: false,
                    at: cx.now,
                });
            }
        }
        for cue in gone {
            self.stop_previews(Some(cue), true, cx);
        }
        // One fading out in a panic goes with its cue.
        self.cut_panicked_previews(|p| ws.find_cue(p.cue).is_none(), 0, cx);
    }
}
