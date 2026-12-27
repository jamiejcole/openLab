// SPDX-License-Identifier: GPL-3.0-or-later

//! The pictures of auditions (PB-09): Video and Text cues tried in a window, on a stage of the show
//! or nowhere while the show runs.
//!
//! The code that carries out the show's pictures (`pictures.rs`, `picture_sound.rs`) carries out
//! these too, turned to a table of theirs ([`Place`]): while [`DocCx::turned`] lives, the engine's
//! pictures and stage host link and the doc's voices are the auditions', so that code finds nothing
//! of the show's, and nothing of an audition is in what the show's code goes through.
//!
//! Auditions in a window are drawn by a second stage host, the same program, on copies of the
//! stages with no output: a file that brings it down takes only the auditions there. It has a
//! supervisor of its own, so its crashes, pauses and effects count for it alone. It is started by
//! the first audition that needs it and ended when it was not used for [`UNUSED_LIMIT`], with the
//! last workspace that used it, and with the engine.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use openlab_core::protocol::{ErrorBody, ErrorCode, LogLevel};
use openlab_core::stage_link::{Crowd, GUEST_PICTURES, StageOutput, ToStage, link_text};
use openlab_core::{
    Action, AuditionLimit, AuditionOutput, AuditionOutputs, AuditionVideo, BrokenReason, CueId,
    CueKind, CueState, Input, LevelRamp, PREVIEW_RUN_BASE, PatchId, RunId, SampleTime, Stage,
    StageId, is_audition_run,
};

use super::auditions::MAX_AUDITIONS;
use super::pictures::{Pictures, cue_stage};
use super::stages::{Link, log_level, mask_file};
use super::voices::Effects;
use super::{Control, DocCx, DocId, Engine, Inbox};
use crate::stage::{StageEvent, StageHost, StageHostConfig, StageSet};

const _: () = assert!(MAX_AUDITIONS <= GUEST_PICTURES);

/// Pictures are opened ahead for auditions only while they and all that the show and the auditions
/// have open take no more than one part in this many of the graphics memory.
const AHEAD_PART: u64 = 4;

/// How long the stage host of the auditions is kept with nothing auditioned on it and no window
/// open: far past the restart window, so the next one owes nothing to the starts of this one.
const UNUSED_LIMIT: Duration = Duration::from_secs(300);
/// Log lines of that stage host put in the show log per second; it takes none of the show's.
const LOGS_PER_SECOND: u32 = 5;

/// How a stage host stopped, as far as an audition drawn there may be why.
#[derive(Clone, Copy, Default)]
pub(super) struct Why {
    /// It crashed.
    pub(super) crashed: bool,
    /// It hung.
    pub(super) hung: bool,
}

/// The answer to showing audition windows with no video output.
fn no_windows() -> ErrorBody {
    let why = "this openLab has no video output, so it has no audition windows";
    ErrorBody::new(ErrorCode::Unsupported, why)
}

/// Whose pictures the engine is turned to: one table each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Place {
    /// The show's, on its stage host.
    #[default]
    Show,
    /// Auditions on the show's outputs: its stage host, a table of their own.
    Outputs,
    /// Auditions in windows: their own stage host.
    Windows,
    /// Auditions shown nowhere: their times run and no stage host is told.
    Nowhere,
}

impl Place {
    pub const AUDITIONS: [Self; 3] = [Self::Outputs, Self::Windows, Self::Nowhere];

    fn of(video: AuditionVideo) -> Self {
        match video {
            AuditionVideo::Unchanged | AuditionVideo::Stage(_) => Self::Outputs,
            AuditionVideo::Window => Self::Windows,
            AuditionVideo::None => Self::Nowhere,
        }
    }
}

/// One doc's stages as they were last copied for the auditions, and what the copies were made of.
struct Copies {
    from: (Vec<Stage>, BTreeSet<StageId>, Option<PathBuf>),
    stages: Vec<StageOutput>,
}

/// The auditions' pictures and their stage host.
pub(super) struct AuditionPictures {
    /// Whose pictures `Engine::pictures` holds now.
    place: Place,
    outputs: Pictures,
    windows: Pictures,
    nowhere: Pictures,
    link: Link,
    /// The link of those shown nowhere: none.
    no_link: Link,
    /// Counts the stage host's supervisors: a word of one ended since is no one's.
    started: u64,
    /// Its supervisor starts none for now, or for good.
    paused: bool,
    copies: BTreeMap<DocId, Copies>,
    sent: Option<StageSet>,
    /// Stages whose window is open, each doc's apart: a show copied and opened beside its original
    /// has the same stage ids, and one window for both.
    open: BTreeSet<(DocId, StageId)>,
    /// Stages auditioned in a window since their workspace was opened.
    tried: HashSet<(DocId, StageId)>,
    /// Runs whose stage host stopped, for their doc's next tick; whether their start still waited.
    ended: Vec<(DocId, CueId, RunId, bool)>,
    unused_since: Option<Instant>,
    logged: (i64, u32),
    /// What stands by for an audition is to be looked at again.
    ahead_due: bool,
    /// The show's stage host knows that auditions are drawn beside it.
    told_beside: bool,
    /// The windows are drawn less often, for the show's sake.
    slow: bool,
    /// The show had every picture it wants open when that was last looked at.
    show_rested: bool,
}

impl Default for AuditionPictures {
    fn default() -> Self {
        Self {
            place: Place::Show,
            outputs: Pictures::numbered(1),
            windows: Pictures::numbered(2),
            nowhere: Pictures::numbered(3),
            link: Link::default(),
            no_link: Link::default(),
            started: 0,
            paused: false,
            copies: BTreeMap::new(),
            sent: None,
            open: BTreeSet::new(),
            tried: HashSet::new(),
            ended: Vec::new(),
            unused_since: None,
            logged: (0, 0),
            ahead_due: false,
            told_beside: false,
            slow: false,
            show_rested: false,
        }
    }
}

impl AuditionPictures {
    fn table(&self, place: Place) -> Option<&Pictures> {
        match place {
            Place::Show => None,
            Place::Outputs => Some(&self.outputs),
            Place::Windows => Some(&self.windows),
            Place::Nowhere => Some(&self.nowhere),
        }
    }

    /// The place of a picture the show's stage host names.
    fn on_show_host(&self, picture: u64) -> Place {
        if self.outputs.numbers(picture) {
            Place::Outputs
        } else {
            Place::Show
        }
    }

    /// Whether an audition is drawn in a window now.
    fn seen_in_windows(&mut self) -> bool {
        let open = &self.open;
        self.link.up && (self.windows).any_seen(|doc, stage| open.contains(&(doc, stage)))
    }

    /// Something is auditioned in a window or stands by for that, or a window is open.
    fn in_use(&self) -> bool {
        !self.windows.is_empty() || !self.open.is_empty() || self.windows.has_primes()
    }

    /// Whether a start may wait for that stage host to come up.
    fn starting(&self) -> bool {
        !self.paused
    }
}

/// The engine turned to the pictures of a [`Place`]; back to the show's when dropped, however that
/// comes.
pub(super) struct TurnedEngine<'a> {
    eng: &'a mut Engine,
    place: Place,
}

impl Deref for TurnedEngine<'_> {
    type Target = Engine;
    fn deref(&self) -> &Engine {
        self.eng
    }
}

impl DerefMut for TurnedEngine<'_> {
    fn deref_mut(&mut self) -> &mut Engine {
        self.eng
    }
}

impl Drop for TurnedEngine<'_> {
    fn drop(&mut self) {
        self.eng.turn(self.place);
    }
}

/// A doc and the engine turned to the auditions' voices and the pictures of a [`Place`]. What the
/// cue engine is to hear of it goes in an `Effects`, carried out once this is dropped.
pub(super) struct Turned<'a, 'b> {
    cx: &'a mut DocCx<'b>,
    place: Place,
}

impl<'b> Deref for Turned<'_, 'b> {
    type Target = DocCx<'b>;
    fn deref(&self) -> &DocCx<'b> {
        self.cx
    }
}

impl<'b> DerefMut for Turned<'_, 'b> {
    fn deref_mut(&mut self) -> &mut DocCx<'b> {
        self.cx
    }
}

impl Drop for Turned<'_, '_> {
    fn drop(&mut self) {
        self.cx.turn(self.place);
    }
}

impl Engine {
    /// Turns the engine's pictures and stage host link from the show's to `place`'s, or back.
    fn turn(&mut self, place: Place) {
        use std::mem::swap;
        let a = &mut self.aside;
        a.place = match (a.place, place) {
            (_, Place::Show) => return,
            (Place::Show, place) => place,
            _ => Place::Show,
        };
        match place {
            Place::Show => {}
            Place::Outputs => {
                swap(&mut self.pictures, &mut a.outputs);
                // One stage host, one clock: whichever table tells it, it never goes back.
                self.pictures.share_clock(&mut a.outputs);
            }
            Place::Windows => {
                swap(&mut self.pictures, &mut a.windows);
                swap(&mut self.stages.link, &mut a.link);
            }
            Place::Nowhere => {
                swap(&mut self.pictures, &mut a.nowhere);
                swap(&mut self.stages.link, &mut a.no_link);
            }
        }
    }

    /// Turns to the pictures of `place` until dropped.
    pub(super) fn turned(&mut self, place: Place) -> TurnedEngine<'_> {
        self.turn(place);
        TurnedEngine { eng: self, place }
    }

    /// Whose pictures the engine is turned to.
    pub(super) fn place(&self) -> Place {
        self.aside.place
    }

    /// The place whose table has `picture`, which the show's stage host names.
    pub(super) fn place_on_show_host(&self, picture: u64) -> Place {
        self.aside.on_show_host(picture)
    }

    /// Whether a start may wait for a stage host that is not up yet: the auditions' is started for
    /// them, and its supervisor says so if it cannot be.
    pub(super) fn stage_host_starting(&self) -> bool {
        self.place() == Place::Windows
            && self.stages.link.host.is_some()
            && !self.stages.link.up
            && self.aside.starting()
    }

    /// Whether nothing can be shown in a window now, asked while turned to them: their supervisor
    /// starts no stage host, or the one that is up has no video.
    pub(super) fn windows_unusable(&self) -> bool {
        self.aside.paused || self.stages.link.no_video()
    }

    // ----- the stage host of the auditions -----

    fn audition_host_config(&self) -> Option<StageHostConfig> {
        #[cfg(feature = "test-support")]
        if self.config.audition_host.is_some() {
            return self.config.audition_host.clone();
        }
        self.config.stage_host.clone()
    }

    /// Starts the stage host of the auditions if it is not there. `false`: there is no video
    /// output, or the supervisor starts none for now.
    fn start_audition_host(&mut self) -> bool {
        if self.aside.link.host.is_some() {
            return !self.aside.paused && !self.aside.link.no_video();
        }
        let Some(mut config) = self.audition_host_config() else {
            return false;
        };
        // One before it crashed over them: off for as long as the engine runs.
        config.effects = !self.aside.link.effects.crashed;
        self.aside.started = self.aside.started.wrapping_add(1);
        let (inbox, started) = (self.inbox.clone(), self.aside.started);
        let events: crate::stage::EventSink = std::sync::Arc::new(move |e| {
            let _ = inbox.send(Inbox::AuditionStage(started, e));
        });
        match StageHost::start(config, events) {
            Ok(host) => {
                if let Some((connected, pid)) = self.stages.app() {
                    host.set_app(connected, pid);
                }
                host.set_show_on(self.awake);
                self.aside.link.host = Some(host);
                true
            }
            Err(e) => {
                let text = format!("could not start the auditions' video output supervisor ({e})");
                self.log(LogLevel::Error, text);
                false
            }
        }
    }

    /// Ends the stage host of the auditions; the next audition in a window starts another.
    fn end_audition_host(&mut self) {
        let crashed = self.aside.link.effects.crashed;
        self.aside.link = Link::default();
        self.aside.windows.forget_primes();
        self.aside.link.effects.crashed = crashed;
        self.aside.paused = false;
        self.aside.copies.clear();
        self.aside.sent = None;
        self.aside.unused_since = None;
    }

    /// Hands it the copies of every doc's stages if they changed.
    fn send_audition_stages(&mut self) {
        let mut set = StageSet::default();
        for stage in self.aside.copies.values().flat_map(|c| &c.stages) {
            // A show copied and opened beside its original has the same ids: the first keeps them,
            // and the window is there while it is open for either.
            match set.stages.iter_mut().find(|s| s.id == stage.id) {
                Some(first) if first.monitor.is_none() => first.monitor.clone_from(&stage.monitor),
                Some(_) => {}
                None => set.stages.push(stage.clone()),
            }
        }
        if self.aside.sent.as_ref() == Some(&set) {
            return;
        }
        if let Some(host) = &self.aside.link.host {
            host.set_stages(set.clone());
            self.aside.sent = Some(set);
        }
    }

    /// The engine's part of a wake for the pictures of auditions: their clocks, those that are
    /// over, and the end of a stage host not used for long.
    pub(super) fn audition_pictures_tick(&mut self) {
        for place in Place::AUDITIONS {
            if self.aside.table(place).is_none_or(Pictures::is_empty) {
                continue;
            }
            let mut on = self.turned(place);
            on.prune_pictures();
            on.picture_clock(false);
        }
        self.guests_on_show_host();
        self.say_auditions_beside();
        if self.aside.link.host.is_none() {
            return;
        }
        if self.aside.in_use() {
            self.aside.unused_since = None;
            return;
        }
        let Some(now) = self.audition_host_config().map(|c| c.clock.now()) else {
            return;
        };
        let since = *self.aside.unused_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= UNUSED_LIMIT {
            self.end_audition_host();
        }
    }

    /// The control thread runs ([`StageHost::alive`]).
    pub(super) fn audition_host_alive(&self) {
        if let Some(host) = &self.aside.link.host {
            host.alive();
        }
    }

    /// The operator's app came or went (`set_app`): with it go the windows.
    pub(super) fn audition_host_app(&mut self, connected: bool, pid: Option<u32>) {
        if let Some(host) = &self.aside.link.host {
            host.set_app(connected, pid);
        }
    }

    /// Tells every stage host whether a show runs; one started later is told as it starts.
    pub(super) fn tell_stage_hosts_show_on(&self, on: bool) {
        for link in [&self.stages.link, &self.aside.link] {
            if let Some(host) = &link.host {
                host.set_show_on(on);
            }
        }
    }

    /// A doc closed: its auditions' pictures and windows go, and with the last of them the stage
    /// host.
    pub(super) fn drop_audition_pictures(&mut self, doc: DocId) {
        for place in Place::AUDITIONS {
            self.turned(place).drop_doc_pictures(doc);
        }
        self.aside.ended.retain(|(d, ..)| *d != doc);
        self.aside.tried.retain(|(d, _)| *d != doc);
        self.aside.open.retain(|(d, _)| *d != doc);
        self.aside.copies.remove(&doc);
        if self.aside.in_use() {
            self.send_audition_stages();
        } else if self.aside.link.host.is_some() {
            self.end_audition_host();
        }
    }

    /// The stage host the auditions of `place` are drawn on stopped: they end, and none is sent to
    /// the next one; `why` counts against the files of theirs that may be why (`suspect_auditions`).
    /// To be called before the show's own are told of the stop.
    pub(super) fn lose_audition_pictures(&mut self, place: Place, why: Why) {
        let link = match place {
            Place::Windows => &self.aside.link,
            _ => &self.stages.link,
        };
        let effects = link.effects.drawn();
        let mut lost = self.turned(place).pictures.lose_all(effects);
        if place == Place::Windows {
            lost.open.extend(self.aside.windows.lose_primes());
            self.aside.ahead_due = true;
        }
        self.aside.ended.extend(std::mem::take(&mut lost.runs));
        if why.crashed || why.hung {
            let shared = place == Place::Outputs && self.pictures.may_stop_host(effects);
            self.suspect_auditions(lost, why, shared);
        }
        if place == Place::Outputs {
            self.guests_on_show_host();
        }
    }

    /// Tells the supervisor of the show's stage host whether an audition drawn there may be why it
    /// stops, if it does: that takes none of the show's restarts.
    fn guests_on_show_host(&self) {
        if let Some(host) = &self.stages.link.host {
            host.set_guests(self.aside.outputs.may_crash());
        }
    }

    /// Tells the show's stage host whether auditions are drawn in windows, on the same graphics
    /// card. Without any, the windows are drawn as often as ever again.
    fn say_auditions_beside(&mut self) {
        let beside = self.aside.seen_in_windows();
        if self.stages.link.up && self.aside.told_beside != beside {
            self.aside.told_beside = beside;
            self.picture(ToStage::Auditions { beside });
        }
        if !beside {
            self.slow_windows(false);
        }
    }

    /// A new stage host of the show knows of no audition.
    pub(super) fn show_host_started(&mut self) {
        self.aside.told_beside = false;
    }

    /// Has the audition windows drawn less often, or as ever; `false`: they are already.
    fn slow_windows(&mut self, slow: bool) -> bool {
        if self.aside.slow == slow {
            return false;
        }
        self.aside.slow = slow;
        let on = self.turned(Place::Windows);
        on.picture(ToStage::MonitorRate { slow });
        true
    }

    /// The auditions seen on the show's outputs or in windows go without what is costly to draw of
    /// their effects. `false`: none had any left.
    fn shed_auditions(&mut self) -> bool {
        let mut any = false;
        for place in [Place::Outputs, Place::Windows] {
            let open = self.aside.open.clone();
            let mut on = self.turned(place);
            if !on.stages.link.up || !on.stages.link.effects.drawn() {
                continue;
            }
            let seen = |doc, stage| place == Place::Outputs || open.contains(&(doc, stage));
            for picture in on.pictures.shed_seen(seen) {
                on.picture(ToStage::ShedEffects { picture });
                any = true;
            }
        }
        any
    }

    /// What stands by for an audition may be another picture now.
    pub(super) fn audition_ahead_due(&mut self) {
        self.aside.ahead_due = true;
    }

    /// Pictures opened ahead for auditions, and of those the ones open (tests).
    pub(super) fn audition_primes_up(&self) -> (usize, usize) {
        self.aside.windows.primes_up()
    }

    /// The graphics memory there is for the picture opened ahead for an audition of `doc`, what
    /// stands by for it now apart: none unless there is plenty, nor where nobody can tell.
    fn room_ahead(&self, doc: DocId) -> u64 {
        let part = self.stages.link.memory.unwrap_or(0) / AHEAD_PART;
        let tables = [&self.pictures, &self.aside.outputs, &self.aside.windows];
        let all: u64 = tables.iter().map(|t| t.bytes()).sum();
        part.saturating_sub(all.saturating_sub(self.aside.windows.primed_bytes(doc)))
    }

    /// Whether `doc` has `stage`'s window open.
    pub(super) fn audition_window(&self, doc: DocId, stage: StageId) -> bool {
        self.aside.open.contains(&(doc, stage))
    }

    /// A log line of what the auditions' stage host reported: at most [`LOGS_PER_SECOND`], none of
    /// them out of the show's.
    pub(super) fn audition_line(&mut self, level: LogLevel, message: &str) {
        let second = self.config.clock.now_ms().div_euclid(1000);
        let logged = &mut self.aside.logged;
        if logged.0 != second {
            *logged = (second, 0);
        }
        logged.1 = logged.1.saturating_add(1);
        if logged.1 <= LOGS_PER_SECOND {
            self.log(level, format!("audition windows: {message}"));
        }
    }

    /// `doc`'s pictures of auditions that have played, as [`Engine::picture_progress`].
    pub(super) fn audition_progress(
        &self,
        doc: DocId,
        rendered: SampleTime,
    ) -> Vec<(CueId, f64, Option<f64>, Option<f64>)> {
        let rate = self.rate.get();
        (Place::AUDITIONS.into_iter())
            .filter_map(|place| self.aside.table(place))
            .flat_map(|t| t.progress(doc, rendered, rate))
            .collect()
    }

    /// Starts of auditions waiting for their picture's open, not paused (tests).
    pub(super) fn audition_pictures_waiting(&self) -> usize {
        (Place::AUDITIONS.into_iter())
            .filter_map(|place| self.aside.table(place))
            .map(Pictures::waiting)
            .sum()
    }
}

impl Control {
    /// The graphics card cannot keep up with the show and the auditions drawn beside it. They give
    /// way, one step each time: their costly effects, how often their windows are drawn, then they
    /// end. Nothing of the show goes while one is left (`Host::relieve`).
    pub(super) fn auditions_give_way(&mut self, crowd: Crowd) {
        if crowd != Crowd::Starved
            && (self.eng.shed_auditions()
                || self.eng.aside.seen_in_windows() && self.eng.slow_windows(true))
        {
            return;
        }
        // What is over for a moment may be well again by itself.
        if crowd != Crowd::Short {
            self.each_doc(|cx| cx.end_crowding_auditions());
            self.eng.say_auditions_beside();
        }
    }

    /// What the supervisor of the auditions' stage host numbered `started` reported.
    pub(super) fn audition_stage_event(&mut self, started: u64, event: StageEvent) {
        if self.eng.aside.link.host.is_none() || started != self.eng.aside.started {
            return;
        }
        match event {
            StageEvent::Started {
                pid,
                video,
                effects,
                // The show's says it for both: they are on one graphics card.
                memory: _,
            } => {
                self.eng.aside.ahead_due = true;
                self.eng.aside.slow = false;
                let link = &mut self.eng.aside.link;
                (link.up, link.pid, link.video) = (true, Some(pid), Some(video));
                link.effects.started(effects);
                self.eng.aside.paused = false;
                let text = format!("the auditions' video output started (stage host {pid})");
                self.eng.log(LogLevel::Info, text);
                if video {
                    // Those begun while it started.
                    self.eng.turned(Place::Windows).resend_pictures();
                } else {
                    // Nobody would see them: they end, as one started now is refused.
                    let text = "this computer's openLab has no video output for audition windows";
                    self.eng.log(LogLevel::Warn, text.to_owned());
                    (self.eng).lose_audition_pictures(Place::Windows, Why::default());
                    self.close_audition_windows();
                }
            }
            StageEvent::Stopped {
                reason,
                restarting,
                crashed,
                effects_off,
                hung,
                by_guest: _,
            } => {
                let link = &mut self.eng.aside.link;
                (link.up, link.pid) = (false, None);
                link.effects.crashed |= effects_off;
                self.eng.aside.paused = !restarting;
                // Effects taken off for it are off for the next one: a hang of theirs is dealt with.
                let hung = hung && !effects_off;
                (self.eng).lose_audition_pictures(Place::Windows, Why { crashed, hung });
                // One barred for it is not kept open ahead for the show.
                self.reprime();
                let text = format!(
                    "the auditions' video output stopped: {reason}; the show's is not touched"
                );
                self.eng.log(LogLevel::Warn, text);
            }
            StageEvent::PictureOpened { picture, file } => {
                (self.eng.turned(Place::Windows)).picture_opened(picture, file);
                self.eng.aside.ahead_due = true;
            }
            StageEvent::PictureFailed { picture, reason } => {
                let mut on = self.eng.turned(Place::Windows);
                on.picture_let_go();
                if !on.prime_failed(picture, &reason) {
                    on.picture_failed(picture, reason);
                }
                drop(on);
                self.eng.aside.ahead_due = true;
            }
            StageEvent::Effects {
                picture,
                state,
                reason,
            } => {
                let mut on = self.eng.turned(Place::Windows);
                on.effects_status(picture, state, reason);
            }
            // The operator closed a window: what plays there plays on unseen.
            StageEvent::MonitorClosed { stage } => {
                let was = self.eng.aside.open.len();
                self.eng.aside.open.retain(|(_, s)| *s != stage);
                if self.eng.aside.open.len() < was {
                    self.eng.stages.push_outputs();
                    self.each_doc(|cx| cx.sync_audition_stages());
                }
            }
            StageEvent::Log { level, message } => {
                self.eng.audition_line(log_level(level), &message);
            }
            // It has no output, paces nothing and is told of no auditions beside it, and its
            // windows open afresh each time; the show's stage host answers for fonts and masks.
            StageEvent::Displays(_)
            | StageEvent::Status { .. }
            | StageEvent::StoodBack { .. }
            | StageEvent::Fonts { .. }
            | StageEvent::Paced { .. }
            | StageEvent::PaceLost { .. }
            | StageEvent::MonitorLayout { .. }
            | StageEvent::Crowded(_)
            | StageEvent::MaskStatus { .. } => {}
            #[cfg(feature = "test-support")]
            StageEvent::Probed { frame, .. } => {
                let shown = frame.map_or("none".to_owned(), |f| f.to_string());
                let text = format!("audition window shows frame {shown}");
                self.eng.log(LogLevel::Info, text);
            }
            #[cfg(feature = "test-support")]
            StageEvent::MonitorWindows { .. } => {}
        }
    }

    /// While always audition is on, the picture an audition GO reaches next is open on the
    /// auditions' stage host, one a doc, so its window shows it at once.
    ///
    /// The show comes first. Nothing stands by while a picture of the show opens, waits or is on
    /// trial, while a doc has cues to open ahead, or without plenty of graphics memory: what does is
    /// let go on that wake, and opened again once the show rests.
    pub(super) fn open_ahead_for_auditions(&mut self) {
        let on = self.docs.iter().any(|d| d.always_audition);
        if !on && !self.eng.aside.windows.has_primes() {
            return;
        }
        let rested = self.eng.show_at_rest() && !self.docs.iter().any(|d| d.primes_dirty);
        let changed = std::mem::replace(&mut self.eng.aside.show_rested, rested) != rested;
        if !changed && !self.eng.aside.ahead_due {
            return;
        }
        // An audition's own picture opens before one that may be wanted.
        if rested && !self.eng.aside.windows.settled() {
            self.eng.aside.ahead_due = true;
            return;
        }
        self.eng.aside.ahead_due = false;
        self.each_doc(|cx| cx.open_ahead_for_audition(rested));
    }

    /// Every audition window closes: the app is gone.
    pub(super) fn close_audition_windows(&mut self) {
        if !std::mem::take(&mut self.eng.aside.open).is_empty() {
            self.eng.stages.push_outputs();
            self.each_doc(|cx| cx.sync_audition_stages());
        }
    }

    /// The auditions' stage host's process id, once it has answered `hello`.
    pub fn audition_host_pid(&self) -> Option<u32> {
        self.eng.aside.link.pid
    }

    /// The auditions' stage host stopped too often and is not started for now.
    pub fn audition_host_paused(&self) -> bool {
        self.eng.aside.paused
    }

    /// Whether the audition window of `stage` is open, as the engine keeps it.
    pub fn audition_window_open(&self, stage: StageId) -> bool {
        self.eng.aside.open.iter().any(|(_, s)| *s == stage)
    }

    /// Pictures of auditions up, wherever they are shown, every doc's.
    pub fn audition_pictures(&self) -> usize {
        (Place::AUDITIONS.into_iter())
            .filter_map(|place| self.eng.aside.table(place))
            .map(Pictures::up)
            .sum()
    }

    /// Test support: sends `message` to the auditions' stage host as the engine does a picture's.
    #[cfg(feature = "test-support")]
    pub fn send_audition_picture(&self, message: openlab_core::stage_link::ToStage) {
        if let Some(host) = &self.eng.aside.link.host {
            host.picture(message);
        }
    }

    /// Test support: the auditions' stage host stops answering ([`Control::hang_stage_host`]).
    #[cfg(feature = "test-support")]
    pub fn hang_audition_host(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        match &self.eng.aside.link.host {
            Some(host) => host.send_queued(openlab_core::stage_link::ToStage::Hang),
            None => std::sync::Arc::default(),
        }
    }

    /// Test support: its supervisor looks at its clock again (a test moved it by hand).
    #[cfg(feature = "test-support")]
    pub fn wake_audition_supervisor(&self) {
        if let Some(host) = &self.eng.aside.link.host {
            host.wake();
        }
    }
}

impl<'b> DocCx<'b> {
    fn turn(&mut self, place: Place) {
        if place != Place::Show {
            self.eng.turn(place);
            std::mem::swap(&mut self.doc.voices, &mut self.doc.auditions);
        }
    }

    /// Turns the engine and this doc to the auditions of `place` until dropped.
    pub(super) fn turned(&mut self, place: Place) -> Turned<'_, 'b> {
        self.turn(place);
        Turned { cx: self, place }
    }

    /// Where run `run`'s picture is, if it is an audition's and has one (or waits for its probe).
    fn place_of(&self, run: RunId) -> Option<Place> {
        let doc = self.doc.id;
        (Place::AUDITIONS.into_iter())
            .find(|p| (self.eng.aside.table(*p)).is_some_and(|t| t.holds(doc, run)))
    }

    /// Whether run `run` of an audition has a picture, or waits for the probe of its file.
    pub(super) fn picture_of_audition(&self, run: RunId) -> bool {
        self.place_of(run).is_some()
    }

    /// Where the picture of `cue`'s audition is.
    pub(super) fn place_of_cue(&self, cue: CueId) -> Option<Place> {
        let doc = self.doc.id;
        (Place::AUDITIONS.into_iter())
            .find(|p| (self.eng.aside.table(*p)).is_some_and(|t| t.shows(doc, cue)))
    }

    /// Whether run `run` of an auditioned Video cue has sound.
    pub(super) fn audition_sounds(&self, cue: CueId, run: RunId) -> bool {
        let doc = self.doc.id;
        let file = (Place::AUDITIONS.into_iter())
            .filter_map(|p| self.eng.aside.table(p))
            .find_map(|t| t.file_of(doc, run));
        match file {
            Some(file) => !file.sound.is_empty(),
            None => self.sound_info(cue).is_some(),
        }
    }

    /// Has `act` do something to the picture of run `run`, wherever it is shown.
    pub(super) fn at_run(&mut self, run: RunId, act: impl FnOnce(&mut DocCx<'b>)) {
        if !is_audition_run(run) {
            act(self);
        } else if let Some(place) = self.place_of(run) {
            act(&mut self.turned(place));
        }
    }

    /// Has `act` do something to this doc's auditions of each place that has any, and carries out
    /// what comes of it.
    pub(super) fn each_audition_place(
        &mut self,
        now: SampleTime,
        mut act: impl FnMut(&mut DocCx<'b>, &mut Effects),
    ) {
        for place in Place::AUDITIONS {
            if self.has_auditions_at(place) {
                let mut fx = Effects::default();
                act(&mut self.turned(place), &mut fx);
                self.follow_auditions(fx, now);
            }
        }
    }

    /// Whether `place` has pictures of this doc, or a sequence that began with one.
    fn has_auditions_at(&self, place: Place) -> bool {
        let gates = self.doc.auditions.gated_groups();
        (self.eng.aside.table(place)).is_some_and(|t| t.concerns(self.doc.id, &gates))
    }

    /// Whether this doc has a picture of an audition up, or waiting for its probe.
    pub(super) fn auditions_pictures(&self) -> bool {
        Place::AUDITIONS
            .into_iter()
            .any(|p| self.has_auditions_at(p))
    }

    /// How many of this doc's auditions there are, pictures and sounds together.
    pub(super) fn audition_count(&self) -> usize {
        let doc = self.doc.id;
        let silent = (Place::AUDITIONS.into_iter())
            .filter_map(|p| self.eng.aside.table(p))
            .flat_map(|t| t.runs(doc))
            .filter(|run| !self.doc.auditions.holds(*run))
            .count();
        self.doc.auditions.live().saturating_add(silent)
    }

    /// Whether a picture of an audition of `cue` is up.
    pub(super) fn has_audition_picture(&self, cue: CueId) -> bool {
        let doc = self.doc.id;
        (Place::AUDITIONS.into_iter())
            .filter_map(|p| self.eng.aside.table(p))
            .any(|t| t.shows(doc, cue))
    }

    /// The cues whose auditions wait for their file's probe.
    pub(super) fn held_audition_cues(&self) -> Vec<CueId> {
        let doc = self.doc.id;
        (Place::AUDITIONS.into_iter())
            .filter_map(|p| self.eng.aside.table(p))
            .flat_map(|t| t.held_cues(doc))
            .collect()
    }

    /// The place of the picture `action`, an audition's on `outputs`, is about; `None`: it is about
    /// none.
    pub(super) fn picture_place(
        &self,
        action: &Action,
        cue: CueId,
        run: RunId,
        outputs: &AuditionOutputs,
    ) -> Option<Place> {
        // A sound moves to another device on its own (`relocate_picture`).
        if matches!(action, Action::RelocateVoice { .. }) {
            return None;
        }
        self.place_of(run).or_else(|| {
            let kind = &self.cue(cue)?.kind;
            matches!(kind, CueKind::Video { .. } | CueKind::Text { .. })
                .then(|| Place::of(outputs.video))
        })
    }

    // ----- what the picture code asks, answered for the side the engine is turned to -----

    /// The state of `cue`.
    pub(super) fn side_state(&self, cue: CueId) -> CueState {
        let engine = self.doc.model.engine();
        match self.eng.place() {
            Place::Show => engine.state(cue),
            _ => engine.audition_state(cue),
        }
    }

    /// The run of `cue`, a preview's apart.
    pub(super) fn side_run_of(&self, cue: CueId) -> Option<RunId> {
        let engine = self.doc.model.engine();
        match self.eng.place() {
            Place::Show => engine.run_of(cue),
            _ => (engine.audition_runs())
                .find(|(c, run, _)| *c == cue && run.0 < PREVIEW_RUN_BASE)
                .map(|(_, run, _)| run),
        }
    }

    /// Where Fades have `cue`'s values on `at`.
    pub(super) fn side_fade_ramps(&self, cue: CueId, at: SampleTime) -> Vec<LevelRamp> {
        let engine = self.doc.model.engine();
        match self.eng.place() {
            Place::Show => engine.fade_ramps(cue, at),
            _ => engine.audition_fade_ramps(cue, at),
        }
    }

    /// The stage `cue`'s picture goes on: its own, or the one its audition names.
    pub(super) fn shown_on(&self, cue: CueId) -> Option<StageId> {
        let own = self.cue(cue).and_then(|c| cue_stage(&c.kind));
        let place = self.eng.place();
        if place == Place::Show {
            return own;
        }
        let engine = self.doc.model.engine();
        let video = (engine.audition_runs())
            .filter(|(c, _, outputs)| *c == cue && Place::of(outputs.video) == place)
            .map(|(_, _, outputs)| outputs.video)
            .last();
        match video {
            Some(AuditionVideo::Stage(stage)) => Some(stage),
            // Shown nowhere, it needs none.
            Some(AuditionVideo::None) => own.or(Some(StageId(uuid::Uuid::nil()))),
            Some(AuditionVideo::Unchanged | AuditionVideo::Window) | None => own,
        }
    }

    /// Where the sound of run `run` of a movie goes.
    pub(super) fn sound_outlet(&self, run: RunId) -> AuditionOutput<PatchId> {
        if self.eng.place() == Place::Show {
            return AuditionOutput::Unchanged;
        }
        (self.doc.model.engine().audition_runs())
            .find(|(_, r, _)| *r == run)
            .map_or(AuditionOutput::None, |(_, _, outputs)| outputs.audio)
    }

    // ----- windows -----

    /// Before an audition of `cue` in a window: its stage host started, the stages copied and, once
    /// it `plays`, the window of its stage open. `false`: there is none to open.
    pub(super) fn ready_window(&mut self, cue: CueId, plays: bool) -> bool {
        let own = self.cue(cue).and_then(|c| cue_stage(&c.kind));
        let Some(stage) = own.filter(|_| self.eng.start_audition_host()) else {
            return false;
        };
        if plays {
            self.eng.aside.tried.insert((self.doc.id, stage));
            if self.eng.aside.open.insert((self.doc.id, stage)) {
                self.eng.stages.push_outputs();
            }
        }
        self.sync_audition_stages();
        true
    }

    /// `set_audition_windows`: the windows of the stages this doc auditioned on, or of all its
    /// stages (`every`, or before the first), open (one open comes to the front), or those open close.
    pub(super) fn set_audition_windows(
        &mut self,
        open: bool,
        every: bool,
    ) -> Result<(), ErrorBody> {
        let doc = self.doc.id;
        let aside = &self.eng.aside;
        let all = every || !aside.tried.iter().any(|(d, _)| *d == doc);
        let stages: Vec<StageId> = (self.doc.model.ws().stages.iter())
            .map(|s| s.id)
            .filter(|s| {
                aside.open.contains(&(doc, *s))
                    || (open && (all || aside.tried.contains(&(doc, *s))))
            })
            .collect();
        if open && self.eng.audition_host_config().is_none() {
            return Err(no_windows());
        }
        if open
            && !stages.is_empty()
            && !self.eng.start_audition_host()
            && self.eng.aside.link.no_video()
        {
            return Err(no_windows());
        }
        for stage in stages {
            let changed = if open {
                self.eng.aside.open.insert((doc, stage))
            } else {
                self.eng.aside.open.remove(&(doc, stage))
            };
            if changed {
                self.eng.stages.push_outputs();
            } else if open && let Some(host) = &self.eng.aside.link.host {
                host.raise_monitor(stage);
            }
        }
        self.sync_audition_stages();
        Ok(())
    }

    /// Keeps the next picture for an audition GO open on the auditions' stage host if one `may`
    /// stand by and this doc auditions in windows; lets go of any other.
    fn open_ahead_for_audition(&mut self, may: bool) {
        let video = self.doc.model.ws().settings.audition.video;
        let near = if may && self.doc.always_audition && video == AuditionVideo::Window {
            self.next_pictures()
        } else {
            Vec::new()
        };
        let room = self.eng.room_ahead(self.doc.id);
        let next = self
            .turned(Place::Windows)
            .next_audition_picture(&near, room);
        let next = next.filter(|_| self.eng.start_audition_host());
        if next.is_some() {
            self.sync_audition_stages();
        }
        // One that is not up yet says so when it is, and is asked then.
        if self.eng.aside.link.up {
            self.turned(Place::Windows).prime_pictures(next.as_slice());
        }
    }

    /// Hands the auditions' stage host, while there is one, this doc's stages as they are now: each
    /// with no output of its own, and a window while it is open.
    pub(super) fn sync_audition_stages(&mut self) {
        if self.eng.aside.link.host.is_none() {
            return;
        }
        let ws = self.doc.model.ws();
        let dir = self.doc.show_path.as_deref().and_then(Path::parent);
        let old = self.eng.aside.copies.get(&self.doc.id);
        let doc = self.doc.id;
        let open = &self.eng.aside.open;
        let is_open = |s: &&Stage| open.contains(&(doc, s.id));
        if old.is_some_and(|c| {
            c.from.0 == ws.stages
                && c.from.2.as_deref() == dir
                && c.from.1.len() == ws.stages.iter().filter(is_open).count()
                && c.from.1.iter().all(|s| open.contains(&(doc, *s)))
        }) {
            return;
        }
        // A window goes with its stage.
        let gone: Vec<StageId> = (old.iter().flat_map(|c| &c.from.1))
            .filter(|id| !ws.stages.iter().any(|s| s.id == **id))
            .copied()
            .collect();
        let stages = (ws.stages.iter())
            .map(|stage| StageOutput {
                id: stage.id,
                width: stage.width,
                height: stage.height,
                regions: Vec::new(),
                keep_black: false,
                stack: 0,
                monitor: is_open(&stage).then(|| link_text(&stage.name, "Stage")),
                monitor_layout: None,
                blend_gamma: openlab_core::stage_link::gamma_millis(stage.blend_gamma),
                mask: mask_file(stage.mask.as_ref(), dir),
            })
            .collect();
        let opened = ws.stages.iter().filter(is_open).map(|s| s.id).collect();
        let from = (ws.stages.clone(), opened, dir.map(Path::to_path_buf));
        let copies = Copies { from, stages };
        self.eng.aside.copies.insert(self.doc.id, copies);
        for stage in gone {
            self.eng.aside.open.remove(&(doc, stage));
        }
        self.eng.send_audition_stages();
    }

    // ----- each tick and each edit -----

    /// The auditions whose picture failed, or whose stage host stopped, end.
    pub(super) fn end_failed_audition_pictures(&mut self, now: SampleTime) {
        for place in Place::AUDITIONS {
            let doc = self.doc.id;
            if (self.eng.aside.table(place)).is_none_or(|t| !t.has_failed(doc)) {
                continue;
            }
            let failures = self.turned(place).picture_failures();
            for fx in failures {
                self.follow_auditions(fx, now);
            }
        }
        let doc = self.doc.id;
        let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.eng.aside.ended)
            .into_iter()
            .partition(|(d, ..)| *d == doc);
        self.eng.aside.ended = others;
        for (_, cue, run, waited) in mine {
            let reason = BrokenReason::DecodeFailed;
            let failed = if waited {
                Input::StartFailed { cue, run, reason }
            } else {
                Input::ActionFailed { cue, run, reason }
            };
            self.feed(failed, now);
        }
    }

    /// The auditions of this doc with a picture on the show's outputs or in a window end, those
    /// too that wait to start one: nothing of them starts later. One that only sounds, or whose
    /// window the operator closed, goes on.
    fn end_crowding_auditions(&mut self) {
        let now = self.now();
        let engine = self.doc.model.engine();
        let mut runs: Vec<(CueId, RunId)> = Vec::new();
        for (cue, run, outputs) in engine.audition_runs() {
            // By the picture it has, whatever its cue was edited to since; by the cue before that.
            let shows = matches!(self.place_of(run), Some(Place::Outputs | Place::Windows))
                || (self.cue(cue)).is_some_and(|c| cue_stage(&c.kind).is_some());
            // Only loaded, it shows nothing and starts nothing.
            let runs_now = run.0 >= PREVIEW_RUN_BASE || engine.audition_state(cue).is_active();
            if shows && runs_now && Place::of(outputs.video) != Place::Nowhere {
                runs.push((cue, run));
            }
        }
        let aside = &mut self.eng.aside;
        let open = &aside.open;
        let is_open = |doc, stage| open.contains(&(doc, stage));
        runs.retain(|(_, run)| !aside.windows.is_unseen(*run, is_open));
        for (cue, run) in runs {
            let why = AuditionLimit::Card;
            self.feed(Input::AuditionRefused { cue, run, why }, now);
        }
    }

    /// After an edit: the pictures of auditions are drawn as their cues are now, where they are;
    /// one whose stage was deleted ends.
    pub(super) fn follow_audition_looks(&mut self) {
        for place in Place::AUDITIONS {
            if !self.has_auditions_at(place) {
                continue;
            }
            let ws = self.doc.model.ws();
            let gone = match (place, self.eng.aside.table(place)) {
                (Place::Nowhere, _) | (_, None) => Vec::new(),
                (_, Some(t)) => t.off_stage(self.doc.id, &ws.stages),
            };
            let mut on = self.turned(place);
            for picture in gone {
                on.eng
                    .fail_and_unload(picture, "its stage was deleted".to_owned());
            }
            on.follow_picture_geometry();
        }
        self.sync_audition_stages();
    }
}
