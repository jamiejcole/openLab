// SPDX-License-Identifier: GPL-3.0-or-later

//! Video stages and output routes on the control thread (VID-01, VID-12): every open
//! workspace's stages with their regions, and its routes with the display each is shown on here,
//! handed to the stage host supervisor (`crate::stage`), and what the stage host says back. The stage host starts with the control loop, so its displays are known when
//! a new workspace is made; the control thread never waits on it.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use openlab_core::protocol::{
    ErrorBody, ErrorCode, LogLevel, OkBody, Outcome, RequestId, ResultData, RouteEntry,
    ServerMessage, StageEntry,
};
use openlab_core::stage_link::{
    Display, GridShade, LinkLevel, MonitorLayout, RegionOutput, RegionWarp, RouteGuide,
    RouteOutput, RouteState, StageOutput,
};
use openlab_core::{Command, CommandError, CueKind, CueState, RouteId, StageId};

use super::audition_pictures::{Place, Why};
use super::inbox::reply;
use super::pictures::PaceNews;
use super::{Control, DocCx, DocId, Engine, Inbox, ReplyTx, failed, ok};
use crate::stage::{StageEvent, StageHost, StageSet};

/// What a test probe reads: one stage's own picture, or what a display shows.
#[cfg(feature = "test-support")]
#[derive(Clone, Debug, PartialEq, Eq)]
enum ProbeTarget {
    Stage(StageId),
    Display(String),
    Monitor(StageId),
}

/// The least time between two `video_outputs` pushes to clients, so a stage host reporting
/// in a burst cannot flood them.
const PUSH_EVERY_MS: i64 = 100;

/// Most `set_stand_back` answers held for the stage host at once: past it the oldest is answered
/// early, so a client flipping it while the stage host is hung cannot grow the engine's memory.
const MAX_STAND_BACK_ANSWERS: usize = 64;

/// The longest a `set_stand_back` answer waits for the stage host to have done it: past it the
/// answer goes anyway. Under the second between the app's engine-watch asks, so a stage host
/// hung with no question up never holds an ask until the next one and makes the app take the
/// engine as silent (it would stand its black back under the frozen window, and the kill would
/// then uncover the display before the held answer reached the app).
const STAND_BACK_ANSWER_LIMIT: std::time::Duration = std::time::Duration::from_millis(500);

/// The least time between two words to the supervisor that the control thread runs: a quarter
/// of its ping period, so a running engine never misses a ping.
const ALIVE_EVERY_MS: i64 = 250;

/// Log lines from the stage host's reports put in the show log per second.
const MAX_REPORT_LINES_PER_SECOND: u32 = 20;

/// An open doc's stages, routes and routes showing guides, as the stage set was last made from
/// them.
type DocStages = (
    DocId,
    Vec<openlab_core::Stage>,
    Vec<openlab_core::OutputRoute>,
    std::collections::BTreeSet<RouteId>,
    Grids,
);

/// A doc's test grids (`set_region_grids`, `set_grid_shade`): the regions showing one and the
/// stages whose grids are drawn in the light shade.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Grids {
    pub(super) shown: std::collections::BTreeSet<openlab_core::RegionId>,
    pub(super) light: std::collections::BTreeSet<openlab_core::StageId>,
    /// Stages whose edge blends are off while any of their grids shows (`set_grid_blends`).
    pub(super) hard: std::collections::BTreeSet<openlab_core::StageId>,
}

/// The file a stage's mask names, as the link carries it: absolute, at most its path limit, no
/// control characters. One the link would refuse (it would cost the whole stage set) is not sent:
/// the stage draws unmasked.
pub(super) fn mask_file(
    mask: Option<&openlab_core::MediaRef>,
    show_dir: Option<&Path>,
) -> Option<String> {
    let path = crate::persist::media_path(mask?, show_dir)?;
    let text = path.to_str()?;
    (!text.is_empty()
        && text.len() <= openlab_core::stage_link::MAX_PATH_BYTES
        && !text.chars().any(char::is_control))
    .then(|| text.to_owned())
}

impl Grids {
    /// The shade of `stage`'s grids.
    fn shade(&self, stage: openlab_core::StageId) -> GridShade {
        if self.light.contains(&stage) {
            GridShade::Light
        } else {
            GridShade::Dark
        }
    }
}

/// The show log's level for a line of a stage host.
pub(super) fn log_level(level: LinkLevel) -> LogLevel {
    match level {
        LinkLevel::Info => LogLevel::Info,
        LinkLevel::Warn => LogLevel::Warn,
        LinkLevel::Error => LogLevel::Error,
    }
}

/// At most this many routes wait for the first display list ([`Stages::unplaced`]): more than
/// the workspaces that can be open, so only builds that never opened are dropped.
const MAX_UNPLACED: usize = 4 * super::MAX_DOCS;

/// The link to one stage host process: the show's, or the auditions' (`audition_pictures.rs`).
#[derive(Default)]
pub(super) struct Link {
    pub(super) host: Option<StageHost>,
    /// The stage host has answered `hello` and not stopped since.
    pub(super) up: bool,
    /// Its process id, from that `hello`.
    pub(super) pid: Option<u32>,
    /// What its `hello` said; `None` before the first.
    pub(super) video: Option<bool>,
    /// How much graphics memory it may use, as its `hello` said.
    pub(super) memory: Option<u64>,
    /// What becomes of blend modes and effects on it.
    pub(super) effects: super::pictures::StageEffects,
}

impl Link {
    /// The stage host that is up, or was last, has no video output.
    pub(super) fn no_video(&self) -> bool {
        self.video == Some(false)
    }
}

/// The stages and the stage host as the control thread knows them.
#[derive(Default)]
pub(super) struct Stages {
    /// The show's stage host.
    pub(super) link: Link,
    /// What was open when a stage host crashed, the show's or the auditions'.
    pub(super) suspects: super::pictures::Suspects,
    pub(super) displays: Vec<Display>,
    /// A stage host has listed its displays (an empty list too) since the engine started.
    listed: bool,
    /// Routes of new workspaces made before that list came, on no display only for want of it
    /// (workspace, route), oldest first, at most [`MAX_UNPLACED`]: the list puts each on a
    /// display ([`Control::place_unplaced`]).
    unplaced: Vec<(openlab_core::WorkspaceId, RouteId)>,
    /// Where each route is, as the stage host last said.
    states: HashMap<RouteId, RouteState>,
    /// The stage set last handed to the supervisor.
    sent: Option<StageSet>,
    /// What that set was made from: each open doc's stages and routes, [`Stages::mappings`],
    /// [`Stages::arms`] and [`Stages::monitor_changes`] then. An idle tick finds them
    /// unchanged and does no more.
    synced: Option<(Vec<DocStages>, u64, u64, u64)>,
    /// Counts changes to this machine's route display choices.
    pub(super) mappings: u64,
    /// Stages a picture has played on since their workspace opened (or the stage was added)
    /// and its last panic. Only these keep black: a stage covers its display after its first
    /// picture, never before (a new or opened workspace locks no operator out), and a panic
    /// takes the black down (QLab 5 manual p. 227: kept until the workspace panics) until a
    /// picture plays there again.
    armed: HashSet<StageId>,
    /// Counts changes to [`Stages::armed`].
    arms: u64,
    /// Stages whose monitor window the operator has open (`set_stage_monitor`): not saved,
    /// closed with their stage, their workspace or the app.
    monitors: HashSet<StageId>,
    /// Counts changes to [`Stages::monitors`].
    monitor_changes: u64,
    /// Test support: each stage's monitor windows as the stage host last answered.
    #[cfg(feature = "test-support")]
    monitor_windows: HashMap<StageId, Vec<openlab_core::stage_link::MonitorWindow>>,
    /// Why each stage's mask is not in use, as the stage host last said, and whether because
    /// its file is not there.
    mask_problems: HashMap<StageId, (String, bool)>,
    /// When the control thread last told the supervisor it runs (control clock, ms).
    alive_ms: Option<i64>,
    /// The app asked the stage on the display with the menu bar to stand back
    /// (`set_stand_back`): an alert, sheet or panel of its own is up.
    pub(super) stand_back: bool,
    /// The last `stand_back` sent to a stage host's link (its `seq`).
    stand_back_seq: u64,
    /// `set_stand_back` requests, each answered once the stage host has said it
    /// did the `stand_back` with that `seq` or a later one (or stopped), or when it has waited
    /// [`STAND_BACK_ANSWER_LIMIT`] since it was held then (the supervisor's clock), oldest first.
    stand_back_answers: Vec<(u64, RequestId, ReplyTx, std::time::Instant)>,
    /// An answer went for want of the stage host's word, and it has said none since: logged
    /// once a stretch.
    stand_back_late: bool,
    /// The operator's app as last heard (`set_app`): connected or not, and its process id.
    /// `None` until an app first connects or goes, so an engine started without one (tests, the
    /// offline driver) shows its stages as before.
    app: Option<(bool, Option<u32>)>,
    /// Something a `video_outputs` push carries changed since the last one went out.
    push_due: bool,
    /// When the last `video_outputs` went out (control clock, ms).
    last_push_ms: Option<i64>,
    /// The no-video warning went out.
    no_video_warned: bool,
    /// Log lines from the stage host's reports in the current second: (second, lines,
    /// dropped). At most [`MAX_REPORT_LINES_PER_SECOND`] a second reach the show log.
    report_lines: (i64, u32, u32),
    /// Test support: probes waiting for their answer, oldest first.
    #[cfg(feature = "test-support")]
    probes: Vec<(ProbeTarget, RequestId, ReplyTx)>,
}

impl Stages {
    /// The operator's app as last heard: connected or not, and its process id.
    pub(super) fn app(&self) -> Option<(bool, Option<u32>)> {
        self.app
    }

    /// Something `video_outputs` carries changed.
    pub(super) fn push_outputs(&mut self) {
        self.push_due = true;
    }
}

impl Engine {
    /// Starts the stage host supervisor if the engine has one configured and it is not running.
    pub(super) fn start_stage_host(&mut self) {
        if self.stages.link.host.is_some() {
            return;
        }
        let Some(config) = self.config.stage_host.clone() else {
            return;
        };
        let inbox = self.inbox.clone();
        let events: crate::stage::EventSink = std::sync::Arc::new(move |e| {
            let _ = inbox.send(Inbox::Stage(e));
        });
        match StageHost::start(config, events) {
            Ok(host) => {
                host.set_show_on(self.awake);
                self.stages.link.host = Some(host);
            }
            Err(e) => self.log(
                LogLevel::Error,
                format!("could not start the video output supervisor ({e}); stages are not shown"),
            ),
        }
    }

    /// A new workspace's video outputs: one route for every connected display ("Output 1" on
    /// the main one, then "Output 2" and on for the others in the order they are listed), each
    /// sized as its display and shown on it on this machine, and one stage, "Stage 1", of the
    /// main display's size with one region covering it sent to Output 1. With no display listed
    /// one route, 1920 x 1080 on no display: for good when this machine has none (the stage
    /// host's first list, right after its `hello`, is then empty), until that first list when
    /// it has not come yet ([`Control::place_unplaced`]).
    pub(super) fn add_default_outputs(&mut self, ws: &mut openlab_core::Workspace) {
        let mut displays: Vec<_> = self.stages.displays.clone();
        // The main display first; the sort is stable, so the others keep their listed order.
        displays.sort_by_key(|d| !d.main);
        displays.truncate(openlab_core::MAX_ROUTES);
        let (width, height) = displays
            .first()
            .map_or((1920, 1080), |d| (d.width, d.height));
        let mut first = None;
        let mut chosen = Vec::new();
        for (n, display) in std::iter::once(None)
            .filter(|_| displays.is_empty())
            .chain(displays.iter().map(Some))
            .enumerate()
        {
            let (w, h) = display.map_or((width, height), |d| (d.width, d.height));
            let mut route = openlab_core::OutputRoute::new(
                RouteId(super::docs::random_id()),
                format!("Output {}", n + 1),
                w,
                h,
            );
            route.guide_colour = Some(openlab_core::next_guide_colour(&ws.routes));
            if let Some(display) = display {
                chosen.push((
                    route.id,
                    openlab_core::DisplayChoice {
                        display: display.id.clone(),
                        name: display.name.clone(),
                        width: display.width,
                        height: display.height,
                        partial: None,
                    },
                ));
            }
            first.get_or_insert(route.id);
            ws.routes.push(route);
        }
        let mut stage = openlab_core::Stage::new(
            StageId(super::docs::random_id()),
            "Stage 1".to_string(),
            width,
            height,
        );
        stage.regions.push(openlab_core::Region::whole(
            openlab_core::RegionId(super::docs::random_id()),
            first,
            stage.width,
            stage.height,
        ));
        for (route, choice) in chosen {
            // A refusal cannot happen for a display the link accepted; the route then has no
            // display, which is shown as such.
            let _ = self
                .config
                .machine
                .set_route_display(ws.id, route, Some(choice));
        }
        if !displays.is_empty() {
            self.stages.mappings = self.stages.mappings.wrapping_add(1);
            self.save_machine();
        } else if !self.stages.listed
            && self.config.stage_host.is_some()
            && let Some(route) = first
        {
            // Seconds after launch on a slow machine the stage host may not have listed its
            // displays yet: Output 1 gets the main one when the list comes, or its Video cues
            // would run unseen until the operator chose a display by hand.
            if self.stages.unplaced.len() >= MAX_UNPLACED {
                self.stages.unplaced.remove(0);
            }
            self.stages.unplaced.push((ws.id, route));
        }
        ws.stages.push(stage);
    }

    /// A log line from the stage host's reports (states, displays, its own log): at most
    /// [`MAX_REPORT_LINES_PER_SECOND`] a second, the rest counted and said once the second
    /// is over, so a stage host cannot flood the log or the clients.
    pub(super) fn report_line(&mut self, level: LogLevel, message: String) {
        self.flush_report_lines();
        let (_, lines, dropped) = self.stages.report_lines;
        if lines >= MAX_REPORT_LINES_PER_SECOND {
            self.stages.report_lines.2 = dropped.saturating_add(1);
            return;
        }
        self.stages.report_lines.1 += 1;
        self.log(level, message);
    }

    /// Starts a new second of report budget once the clock has left the last one, saying how
    /// many lines that second dropped. Called every tick too, so a burst followed by quiet
    /// still says what it dropped.
    pub(super) fn flush_report_lines(&mut self) {
        let second = self.config.clock.now_ms().div_euclid(1000);
        let (current, _, dropped) = self.stages.report_lines;
        if second == current {
            return;
        }
        self.stages.report_lines = (second, 0, 0);
        if dropped > 0 {
            self.log(
                LogLevel::Warn,
                format!("{dropped} more video output reports were not logged"),
            );
        }
    }

    /// A panic of the workspace these stages belong to: each one's black goes down once its
    /// pictures have faded, until a picture plays on it again.
    pub(super) fn release_stages(&mut self, stages: impl IntoIterator<Item = StageId>) {
        let mut changed = false;
        for id in stages {
            changed |= self.stages.armed.remove(&id);
        }
        if changed {
            self.stages.arms = self.stages.arms.wrapping_add(1);
        }
    }

    /// Workspace `workspace` closed: a display list coming later leaves its routes alone (a
    /// saved copy opened again is a workspace opened from a file).
    pub(super) fn forget_unplaced(&mut self, workspace: openlab_core::WorkspaceId) {
        self.stages.unplaced.retain(|&(w, _)| w != workspace);
    }

    /// A picture plays on `stage`: its black (if it keeps black) stays up between cues from now.
    pub(super) fn arm_stage(&mut self, stage: StageId) {
        if self.stages.armed.insert(stage) {
            self.stages.arms = self.stages.arms.wrapping_add(1);
        }
    }

    /// Whether `stage` keeps black now: it does, and a picture has played on it since its
    /// workspace opened and last panicked.
    fn keeps_black(&self, stage: &openlab_core::Stage) -> bool {
        stage.keep_black && self.stages.armed.contains(&stage.id)
    }

    /// `set_stand_back`: told to the stage host now, and again to each one that starts. The
    /// app's request (`answer`) is answered only once the stage host has done it: the app raises
    /// its own black on that display only then, so its black is never over the stage's picture
    /// (#795). That holds for one that changes nothing too: the app's engine watch asks it every
    /// second, and its answer after a hung engine recovers must not come before a stage host
    /// standing back for that silence covers again. At once when no stage host is up to wait for;
    /// at most [`STAND_BACK_ANSWER_LIMIT`] late when it does not answer (`answer_late_stand_backs`).
    pub(super) fn set_stand_back(&mut self, on: bool, answer: Option<(RequestId, ReplyTx)>) {
        self.stages.stand_back = on;
        let held_at = self.stage_clock_now();
        let s = &mut self.stages;
        s.stand_back_seq = s.stand_back_seq.wrapping_add(1);
        let seq = s.stand_back_seq;
        let sent = match &s.link.host {
            Some(host) => {
                host.picture(openlab_core::stage_link::ToStage::StandBack { on, seq });
                s.link.up
            }
            None => false,
        };
        if let Some((id, to)) = answer {
            match held_at {
                Some(at) if sent => {
                    if s.stand_back_answers.len() >= MAX_STAND_BACK_ANSWERS {
                        let (_, id, to, _) = s.stand_back_answers.remove(0);
                        reply(&to, ok(id, None));
                    }
                    s.stand_back_answers.push((seq, id, to, at));
                }
                _ => reply(&to, ok(id, None)),
            }
        }
    }

    /// The stage host supervisor's clock now (monotonic; a test moves it by hand), if video
    /// output is configured.
    fn stage_clock_now(&self) -> Option<std::time::Instant> {
        self.config.stage_host.as_ref().map(|h| h.clock.now())
    }

    /// Each tick: every `set_stand_back` answer held [`STAND_BACK_ANSWER_LIMIT`] or longer goes
    /// now, the stage host's word or not. A stage host that hangs is killed only after its
    /// ping's answer time (seconds); meanwhile the app must not take the engine as silent.
    pub(super) fn answer_late_stand_backs(&mut self) {
        if self.stages.stand_back_answers.is_empty() {
            return;
        }
        let Some(now) = self.stage_clock_now() else {
            return;
        };
        let s = &mut self.stages;
        let late = (s.stand_back_answers.iter())
            .take_while(|(.., at)| now.saturating_duration_since(*at) >= STAND_BACK_ANSWER_LIMIT)
            .count();
        if late == 0 {
            return;
        }
        for (_, id, to, _) in s.stand_back_answers.drain(..late) {
            reply(&to, ok(id, None));
        }
        if !std::mem::replace(&mut s.stand_back_late, true) {
            self.log(
                LogLevel::Warn,
                format!(
                    "the video output has not said it moved its window on the menu bar's \
                     display within {} ms; answered without it",
                    STAND_BACK_ANSWER_LIMIT.as_millis()
                ),
            );
        }
    }

    /// The stage host did every `stand_back` up to `seq` (`None`: it stopped, so none is left
    /// to wait for): their requests are answered.
    fn stood_back(&mut self, seq: Option<u64>) {
        if seq.is_some() {
            self.stages.stand_back_late = false;
        }
        let answers = &mut self.stages.stand_back_answers;
        let done = seq.map_or(answers.len(), |seq| {
            answers.iter().take_while(|(need, ..)| *need <= seq).count()
        });
        for (_, id, to, _) in answers.drain(..done) {
            reply(&to, ok(id, None));
        }
    }

    /// An app connected (`connected`, with its process id if it gave one) or the last one went:
    /// told to the stage host supervisor, which tells the stage host now and each one that starts
    /// (before its stages). While no app is connected every stage's window is down (the cues play
    /// on unseen), so no stage outlives the app.
    pub(super) fn set_app(&mut self, connected: bool, pid: Option<u32>) {
        let was = self.stages.app.replace((connected, pid));
        if was.map(|(c, _)| c) != Some(connected) {
            self.log(
                LogLevel::Info,
                if connected {
                    "the app is connected: the stages are shown".to_owned()
                } else {
                    "the app is gone: the stages are taken down until it is back; cues play on"
                        .to_owned()
                },
            );
        }
        self.start_stage_host();
        if let Some(host) = &self.stages.link.host {
            host.set_app(connected, pid);
        }
        self.audition_host_app(connected, pid);
    }

    /// Whether the stages are down for want of an app (`set_app`).
    fn app_gone(&self) -> bool {
        self.stages.app.is_some_and(|(connected, _)| !connected)
    }

    /// Each tick: tells the supervisor the control thread runs, at most every
    /// [`ALIVE_EVERY_MS`], so its pings (and so the stage host's) stop when this thread hangs.
    pub(super) fn stages_alive(&mut self) {
        let now = self.config.clock.now_ms();
        if self
            .stages
            .alive_ms
            .is_some_and(|last| now >= last && now - last < ALIVE_EVERY_MS)
        {
            return;
        }
        if let Some(host) = &self.stages.link.host {
            host.alive();
            self.stages.alive_ms = Some(now);
        }
        self.audition_host_alive();
    }

    /// The stage host supervisor, if video output runs.
    pub(super) fn stages_host(&self) -> Option<&StageHost> {
        self.stages.link.host.as_ref()
    }

    /// The stage host has been told about every stage and has said where each one is.
    pub(super) fn stages_settled(&self) -> bool {
        let s = &self.stages;
        #[cfg(feature = "test-support")]
        if !s.probes.is_empty() {
            return false;
        }
        if !s.stand_back_answers.is_empty() {
            return false;
        }
        match &s.sent {
            None => true,
            Some(sent) => s.link.up && sent.routes.iter().all(|o| s.states.contains_key(&o.id)),
        }
    }
}

impl Control {
    /// An open ahead answered (or the stage host stopped or started): one is asked at a time
    /// across every doc, so every doc's next priming pass may open its next.
    pub(super) fn reprime(&mut self) {
        for d in &mut self.docs {
            d.primes_dirty = true;
        }
    }

    /// Hands the stage host every open workspace's stages and routes, each route with the display
    /// this machine shows it on, when that set changed. Called every tick; cheap when nothing
    /// changed.
    pub(super) fn sync_stages(&mut self) {
        let unchanged =
            self.eng
                .stages
                .synced
                .as_ref()
                .is_some_and(|(docs, mappings, arms, monitors)| {
                    *mappings == self.eng.stages.mappings
                        && *arms == self.eng.stages.arms
                        && *monitors == self.eng.stages.monitor_changes
                        && docs.len() == self.docs.len()
                        && docs.iter().zip(&self.docs).all(
                            |((id, stages, routes, guides, grids), d)| {
                                *id == d.id
                                    && *stages == d.model.ws().stages
                                    && *routes == d.model.ws().routes
                                    && *guides == d.guides
                                    && *grids == d.grids
                            },
                        )
                });
        if unchanged {
            return;
        }
        // A route's guide colour is in `video_outputs` too, shown or not, so an edit to a doc's
        // routes or stages pushes even when the stage host's set stays the same. A doc opened
        // or closed alone does not: an opened doc's connections get theirs when they bind, and
        // the other docs' pushes would carry nothing new.
        let edited = self.eng.stages.synced.as_ref().is_some_and(|(docs, ..)| {
            docs.iter().any(|(id, stages, routes, guides, grids)| {
                self.docs.iter().any(|d| {
                    d.id == *id
                        && (*stages != d.model.ws().stages
                            || *routes != d.model.ws().routes
                            || *guides != d.guides
                            || *grids != d.grids)
                })
            })
        });
        self.eng.stages.push_due |= edited;
        self.eng.stages.synced = Some((
            self.docs
                .iter()
                .map(|d| {
                    let ws = d.model.ws();
                    (
                        d.id,
                        ws.stages.clone(),
                        ws.routes.clone(),
                        d.guides.clone(),
                        d.grids.clone(),
                    )
                })
                .collect(),
            self.eng.stages.mappings,
            self.eng.stages.arms,
            self.eng.stages.monitor_changes,
        ));
        let mut set = StageSet::default();
        for doc in &self.docs {
            let ws = doc.model.ws();
            for route in &ws.routes {
                // A show copied in Finder and opened beside its original has the same route ids:
                // the first open keeps each such route, so the set is still sent, not refused.
                if set.routes.iter().any(|r| r.id == route.id) {
                    continue;
                }
                set.routes.push(RouteOutput {
                    id: route.id,
                    width: route.width,
                    height: route.height,
                    rotation: route.rotation,
                    scaling: route.scaling,
                    rear: route.rear_projection,
                    display: self
                        .eng
                        .config
                        .machine
                        .route_display(ws.id, route.id)
                        .map(|m| m.display.clone()),
                    partial: self
                        .eng
                        .config
                        .machine
                        .route_display(ws.id, route.id)
                        .and_then(|m| m.partial),
                    guide: doc.guides.contains(&route.id).then(|| RouteGuide {
                        // The guides name the display they are on, as the display calls itself
                        // now (else as it was when chosen), never the route.
                        name: openlab_core::stage_link::link_text(
                            self.eng
                                .config
                                .machine
                                .route_display(ws.id, route.id)
                                .map(|m| {
                                    self.eng
                                        .stages
                                        .displays
                                        .iter()
                                        .find(|d| d.id == m.display)
                                        .map_or(m.name.as_str(), |d| d.name.as_str())
                                })
                                .unwrap_or_default(),
                            "Display",
                        ),
                        colour: route.shown_guide_colour(),
                    }),
                });
            }
            let show_dir = doc.show_path.as_deref().and_then(Path::parent);
            for stage in &ws.stages {
                let routed = |r: &openlab_core::Region| {
                    r.route
                        .is_some_and(|id| ws.routes.iter().any(|x| x.id == id))
                };
                // Grids drawn with hard edges (the editor's switch) while any of them shows.
                let hard = doc.grids.hard.contains(&stage.id)
                    && stage
                        .regions
                        .iter()
                        .any(|r| doc.grids.shown.contains(&r.id));
                let blends = openlab_core::blend_widths(&stage.regions, routed);
                set.stages.push(StageOutput {
                    id: stage.id,
                    width: stage.width,
                    height: stage.height,
                    // Only regions sent to a route of this workspace are drawn.
                    regions: stage
                        .regions
                        .iter()
                        .zip(&blends)
                        .filter_map(|(r, blend)| {
                            let route =
                                r.route.filter(|id| ws.routes.iter().any(|x| x.id == *id))?;
                            let kind = ws.routes.iter().find(|x| x.id == route)?.warp;
                            Some(RegionOutput {
                                route,
                                x: r.x,
                                y: r.y,
                                width: r.width,
                                height: r.height,
                                grid: doc
                                    .grids
                                    .shown
                                    .contains(&r.id)
                                    .then(|| doc.grids.shade(stage.id)),
                                blend: if hard { [0; 4] } else { *blend },
                                blend_auto: r.blend.auto,
                                warp: r.warp.as_ref().map(|w| RegionWarp::of(w, kind)),
                            })
                        })
                        .collect(),
                    keep_black: self.eng.keeps_black(stage),
                    stack: 0,
                    monitor: self
                        .eng
                        .stages
                        .monitors
                        .contains(&stage.id)
                        .then(|| openlab_core::stage_link::link_text(&stage.name, "Stage")),
                    // Only read by a window as it opens: a layout reported while one is open
                    // does not count as a change of the stage's monitor.
                    monitor_layout: self
                        .eng
                        .stages
                        .monitors
                        .contains(&stage.id)
                        .then(|| self.eng.config.machine.monitor_layout(ws.id, stage.id))
                        .flatten(),
                    blend_gamma: openlab_core::stage_link::gamma_millis(stage.blend_gamma),
                    mask: mask_file(stage.mask.as_ref(), show_dir),
                });
            }
        }
        // A closed workspace's or a removed stage's played picture is forgotten, so the set
        // stays within the stages open, and the workspace opened again starts with none.
        let outputs = &set.stages;
        self.eng
            .stages
            .armed
            .retain(|id| outputs.iter().any(|o| o.id == *id));
        // Likewise a monitor: it goes with its stage.
        self.eng
            .stages
            .monitors
            .retain(|id| outputs.iter().any(|o| o.id == *id));
        // Ranked across every open workspace: two workspaces' stages may share a display.
        let rank: HashMap<StageId, u32> =
            openlab_core::stack_order(self.docs.iter().flat_map(|d| d.model.ws().stages.iter()))
                .into_iter()
                .zip(0u32..)
                .collect();
        for output in &mut set.stages {
            output.stack = rank.get(&output.id).copied().unwrap_or(0);
        }
        if self.eng.stages.sent.as_ref() == Some(&set)
            || (self.eng.stages.sent.is_none() && set.stages.is_empty() && set.routes.is_empty())
        {
            return;
        }
        self.eng.start_stage_host();
        if let Some(host) = &self.eng.stages.link.host {
            host.set_stages(set.clone());
        }
        // A route whose output, or the regions drawn on it, are new or changed waits for the
        // stage host's word on it again (a monitor opened or closed changes no route).
        let sent = self.eng.stages.sent.take().unwrap_or_default();
        let drawn = |set: &StageSet, id: RouteId| {
            let route = set.routes.iter().find(|o| o.id == id)?.clone();
            let regions: Vec<(StageId, bool, u32, RegionOutput)> = (set.stages.iter())
                .flat_map(|s| {
                    s.regions
                        .iter()
                        .filter(|r| r.route == id)
                        .map(move |r| (s.id, s.keep_black, s.stack, r.clone()))
                })
                .collect();
            Some((route, regions))
        };
        self.eng
            .stages
            .states
            .retain(|id, _| drawn(&set, *id) == drawn(&sent, *id));
        self.eng.stages.sent = Some(set);
        self.eng.stages.push_due = true;
    }

    /// Sends each open workspace's connections a `video_outputs` when something it carries
    /// changed, at most once per [`PUSH_EVERY_MS`]. Called every tick.
    pub(super) fn push_video_outputs(&mut self) {
        if !self.eng.stages.push_due {
            return;
        }
        let now = self.eng.config.clock.now_ms();
        if self
            .eng
            .stages
            .last_push_ms
            .is_some_and(|last| now >= last && now - last < PUSH_EVERY_MS)
        {
            return;
        }
        let mut all_sent = true;
        for doc in &self.docs {
            let message = self.video_outputs(doc);
            all_sent &= self.eng.out.send_state(Some(doc.id), message);
        }
        if all_sent {
            self.eng.stages.push_due = false;
            self.eng.stages.last_push_ms = Some(now);
        }
    }

    /// Sends `doc`'s connections its `video_outputs` now, whatever the gap since the last push:
    /// after a snapshot of it (a connection binding), whose client must have it. The pushes'
    /// spacing and what is due for other docs are left as they are. If the outbound channel is
    /// full, the push is made at the next tick instead.
    pub(super) fn push_doc_video_outputs(&mut self, doc: DocId) {
        let Some(d) = self.docs.iter().find(|d| d.id == doc) else {
            return;
        };
        let message = self.video_outputs(d);
        if !self.eng.out.send_state(Some(doc), message) {
            self.eng.stages.push_due = true;
            self.eng.stages.last_push_ms = None;
        }
    }

    /// `doc`'s `video_outputs`: this machine's displays, where each of its routes is, and its
    /// stages' black and monitors.
    fn video_outputs(&self, doc: &super::Doc) -> ServerMessage {
        ServerMessage::VideoOutputs {
            displays: self.eng.stages.displays.clone(),
            video: self.eng.stages.link.video,
            routes: self.route_entries(doc),
            stages: self.stage_entries(doc),
        }
    }

    /// Each of `doc`'s routes: its display on this machine and where the stage host says it is.
    fn route_entries(&self, doc: &super::Doc) -> Vec<RouteEntry> {
        let ws = doc.model.ws();
        ws.routes
            .iter()
            .map(|r| RouteEntry {
                route: r.id,
                mapping: self.eng.config.machine.route_display(ws.id, r.id).cloned(),
                state: self.eng.stages.states.get(&r.id).cloned(),
                guides: doc.guides.contains(&r.id),
                guide_colour: Some(r.shown_guide_colour()),
            })
            .collect()
    }

    /// Each of `doc`'s stages: whether its black is down and its monitor open.
    fn stage_entries(&self, doc: &super::Doc) -> Vec<StageEntry> {
        doc.model
            .ws()
            .stages
            .iter()
            .map(|s| {
                let problem =
                    (s.mask.as_ref()).and_then(|_| self.eng.stages.mask_problems.get(&s.id));
                StageEntry {
                    stage: s.id,
                    // Whether or not it keeps black now: a stage whose keep-black is ticked again
                    // after a panic took its black down keeps it down until its next picture, and the
                    // app must not put its own black up meanwhile.
                    panicked: !self.eng.stages.armed.contains(&s.id),
                    monitor: self.eng.stages.monitors.contains(&s.id),
                    audition_window: self.eng.audition_window(doc.id, s.id),
                    grids: s
                        .regions
                        .iter()
                        .map(|r| r.id)
                        .filter(|id| doc.grids.shown.contains(id))
                        .collect(),
                    grid_shade: doc.grids.shade(s.id),
                    grid_blends_off: doc.grids.hard.contains(&s.id),
                    mask_problem: problem.map(|(why, _)| why.clone()),
                    mask_missing: problem.is_some_and(|(_, missing)| *missing),
                }
            })
            .collect()
    }

    /// What the stage host supervisor reported.
    pub(super) fn stage_event(&mut self, event: StageEvent) {
        let reported = !matches!(event, StageEvent::Log { .. });
        self.eng.stages.push_due |= reported;
        match event {
            StageEvent::Started {
                pid,
                video,
                effects,
                memory,
            } => {
                let s = &mut self.eng.stages;
                s.link.memory = memory;
                s.link.up = true;
                s.link.pid = Some(pid);
                s.link.video = Some(video);
                s.link.effects.started(effects);
                s.states.clear();
                self.eng.log(
                    LogLevel::Info,
                    format!("video output started (stage host {pid})"),
                );
                if !video && !std::mem::replace(&mut self.eng.stages.no_video_warned, true) {
                    self.eng.log(
                        LogLevel::Warn,
                        "this computer's openLab has no video output: stages are not shown"
                            .to_owned(),
                    );
                }
                // A new stage host (after a crash too) shows the pictures that are up, and is
                // sent the pictures opened ahead again, and stands back if the app asks.
                self.eng.resend_pictures();
                self.eng.turned(Place::Outputs).resend_pictures();
                self.eng.show_host_started();
                self.fonts_host_started();
                if self.eng.stages.stand_back {
                    self.eng.set_stand_back(true, None);
                }
                self.eng.primes_host_started();
                self.reprime();
            }
            StageEvent::Crowded(crowd) => self.auditions_give_way(crowd),
            StageEvent::Displays(displays) => {
                let unplaced = if std::mem::replace(&mut self.eng.stages.listed, true) {
                    Vec::new()
                } else {
                    std::mem::take(&mut self.eng.stages.unplaced)
                };
                self.displays_listed(displays);
                self.place_unplaced(unplaced);
            }
            StageEvent::Status { route, state } => {
                // Only routes the stage host was given are kept, so the map stays bounded by
                // the routes that exist.
                let known = self
                    .eng
                    .stages
                    .sent
                    .as_ref()
                    .is_some_and(|s| s.routes.iter().any(|o| o.id == route));
                if !known {
                    return;
                }
                if let Some((level, message)) = self.route_state_message(route, &state) {
                    self.eng.report_line(level, message);
                }
                self.eng.stages.states.insert(route, state);
            }
            StageEvent::Stopped {
                reason,
                restarting,
                crashed,
                effects_off,
                hung,
                by_guest,
            } => {
                let s = &mut self.eng.stages;
                s.link.effects.crashed |= effects_off;
                s.link.up = false;
                s.link.pid = None;
                s.states.clear();
                // Its windows are gone with it: nothing of it is over the app's black now.
                self.eng.stood_back(None);
                // Auditions drawn on it end: one of them may be why, and none is tried again.
                // A crash put down to them is no picture's of the show.
                let why = Why {
                    crashed: crashed && by_guest,
                    hung: hung && by_guest,
                };
                self.eng.lose_audition_pictures(Place::Outputs, why);
                let crashed = crashed && !by_guest;
                self.eng.pictures_host_stopped(crashed);
                self.reprime();
                let reason = if effects_off {
                    format!(
                        "{reason}; blend modes and video effects are not drawn until openLab is \
                         restarted"
                    )
                } else {
                    reason
                };
                if restarting {
                    self.eng.log(
                        LogLevel::Warn,
                        format!("video output stopped: {reason}; restarting it"),
                    );
                } else {
                    self.eng.log(
                        LogLevel::Error,
                        format!("video output stopped: {reason}; stages are not shown"),
                    );
                }
                #[cfg(feature = "test-support")]
                for (_, id, to) in std::mem::take(&mut self.eng.stages.probes) {
                    reply(
                        &to,
                        failed(
                            id,
                            ErrorBody::new(ErrorCode::Internal, "video output stopped"),
                        ),
                    );
                }
            }
            StageEvent::MonitorClosed { stage } => {
                if self.eng.stages.monitors.remove(&stage) {
                    self.eng.stages.monitor_changes =
                        self.eng.stages.monitor_changes.wrapping_add(1);
                    let name = self.stage_name(stage);
                    self.eng.log(
                        LogLevel::Info,
                        format!("the monitor of stage '{name}' was closed"),
                    );
                    self.sync_stages();
                }
            }
            StageEvent::MonitorLayout { stage, layout } => self.monitor_layout(stage, layout),
            #[cfg(feature = "test-support")]
            StageEvent::MonitorWindows { stage, windows } => {
                self.eng.stages.monitor_windows.insert(stage, windows);
            }
            StageEvent::MaskStatus {
                stage,
                problem,
                missing,
            } => self.mask_status(stage, problem, missing),
            StageEvent::StoodBack { seq } => self.eng.stood_back(Some(seq)),
            StageEvent::PictureOpened { picture, file } => {
                let place = self.eng.place_on_show_host(picture);
                if self.eng.turned(place).picture_opened(picture, file) {
                    self.reprime();
                }
            }
            StageEvent::Effects {
                picture,
                state,
                reason,
            } => {
                let place = picture.map_or(Place::Show, |p| self.eng.place_on_show_host(p));
                (self.eng.turned(place)).effects_status(picture, state, reason);
            }
            StageEvent::Fonts { checked, missing } => self.fonts_answered(&checked, &missing),
            StageEvent::Paced {
                picture,
                from,
                at,
                into,
            } => (self.eng.turned(self.eng.place_on_show_host(picture)))
                .picture_paced(picture, PaceNews::At { from, at, into }),
            StageEvent::PaceLost {
                picture,
                from,
                at,
                into,
                reason,
            } => (self.eng.turned(self.eng.place_on_show_host(picture))).picture_paced(
                picture,
                PaceNews::Lost {
                    from,
                    at,
                    into,
                    reason,
                },
            ),
            StageEvent::PictureFailed { picture, reason } => {
                let place = self.eng.place_on_show_host(picture);
                let mut on = self.eng.turned(place);
                on.picture_let_go();
                if on.prime_failed(picture, &reason) {
                    drop(on);
                    self.reprime();
                } else {
                    on.picture_failed(picture, reason);
                }
            }
            StageEvent::Log { level, message } => {
                let level = log_level(level);
                self.eng.report_line(level, message);
            }
            #[cfg(feature = "test-support")]
            StageEvent::Probed {
                target,
                frame,
                colours,
            } => {
                let target = match target {
                    crate::stage::Probed::Stage(stage) => ProbeTarget::Stage(stage),
                    crate::stage::Probed::Display(display) => ProbeTarget::Display(display),
                    crate::stage::Probed::Monitor(stage) => ProbeTarget::Monitor(stage),
                };
                let probes = &mut self.eng.stages.probes;
                if let Some(i) = probes.iter().position(|(s, ..)| *s == target) {
                    let (_, id, to) = probes.remove(i);
                    reply(
                        &to,
                        ServerMessage::Result {
                            id,
                            outcome: Outcome::Ok(OkBody {
                                revision: None,
                                data: Some(ResultData::StageProbe { frame, colours }),
                            }),
                        },
                    );
                }
            }
        }
    }

    /// The stage host's display list (`displays`): kept, and logged when it changed.
    fn displays_listed(&mut self, displays: Vec<Display>) {
        if displays == self.eng.stages.displays {
            return;
        }
        let names: Vec<String> = displays
            .iter()
            .map(|d| format!("{} ({}x{})", d.name, d.width, d.height))
            .collect();
        let text = if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        };
        self.eng.stages.displays = displays;
        // A guide names its display: the stage set is made again with the new names.
        self.eng.stages.mappings = self.eng.stages.mappings.wrapping_add(1);
        self.eng
            .report_line(LogLevel::Info, format!("displays: {text}"));
    }

    /// The first display list came: each route a new workspace left on no display for want of
    /// it goes on the main display (else the first listed), the display a workspace made now
    /// would give its Output 1. A route whose display was chosen meanwhile (no display too: the
    /// choice drops it from `unplaced`), or that its open workspace no longer has, is left as it
    /// is. Only this machine's choice changes, as at the workspace's making: no undo step, and
    /// the show file is unchanged. An empty first list (a machine with no display) leaves every
    /// route on none for good: a display plugged in later places none of them.
    fn place_unplaced(&mut self, unplaced: Vec<(openlab_core::WorkspaceId, RouteId)>) {
        let displays = &self.eng.stages.displays;
        let Some(main) = displays
            .iter()
            .find(|d| d.main)
            .or_else(|| displays.first())
            .cloned()
        else {
            return;
        };
        let mut placed = false;
        for (workspace, route) in unplaced {
            let open = self.docs.iter().find(|d| d.model.ws().id == workspace);
            let name = match open.map(|d| d.model.ws().routes.iter().find(|r| r.id == route)) {
                Some(None) => continue,
                Some(Some(r)) => r.name.clone(),
                // Its doc is still being built: the choice is there when it opens.
                None => "Output 1".to_owned(),
            };
            let machine = &mut self.eng.config.machine;
            if machine.route_display(workspace, route).is_some() {
                continue;
            }
            let choice = openlab_core::DisplayChoice {
                display: main.id.clone(),
                name: main.name.clone(),
                width: main.width,
                height: main.height,
                partial: None,
            };
            match machine.set_route_display(workspace, route, Some(choice)) {
                Ok(()) => {
                    placed = true;
                    self.eng.log(
                        LogLevel::Info,
                        format!(
                            "output route '{name}' shown on {} on this machine",
                            main.name
                        ),
                    );
                }
                Err(why) => self.eng.log(
                    LogLevel::Warn,
                    format!("output route '{name}' was not put on {}: {why}", main.name),
                ),
            }
        }
        if placed {
            self.eng.stages.mappings = self.eng.stages.mappings.wrapping_add(1);
            self.eng.save_machine();
        }
    }

    /// The log line for a route reaching `state`: a warning when it cannot be seen.
    fn route_state_message(
        &self,
        route: RouteId,
        state: &RouteState,
    ) -> Option<(LogLevel, String)> {
        if self.eng.stages.states.get(&route) == Some(state) {
            return None;
        }
        let name = self.route_name(route);
        let display_name = |id: &str| {
            self.eng
                .stages
                .displays
                .iter()
                .find(|d| d.id == id)
                .map_or_else(|| id.to_owned(), |d| d.name.clone())
        };
        Some(match state {
            RouteState::Shown { display } => (
                LogLevel::Info,
                format!(
                    "output route '{name}' is shown on {}",
                    display_name(display)
                ),
            ),
            RouteState::GuidesOnly { display } => (
                LogLevel::Info,
                format!(
                    "output route '{name}' shows its guides on {}",
                    display_name(display)
                ),
            ),
            RouteState::Hidden if self.eng.app_gone() => (
                LogLevel::Info,
                format!("output route '{name}' is down while the app is gone"),
            ),
            RouteState::Hidden => (
                LogLevel::Info,
                format!("output route '{name}' shows nothing while nothing plays on it"),
            ),
            RouteState::NoDisplay => (
                LogLevel::Warn,
                format!("output route '{name}' has no display on this computer"),
            ),
            RouteState::DisplayMissing { display } => {
                let named = self
                    .docs
                    .iter()
                    .filter_map(|d| {
                        self.eng
                            .config
                            .machine
                            .route_display(d.model.ws().id, route)
                    })
                    .find(|m| &m.display == display)
                    .map_or_else(|| display.clone(), |m| m.name.clone());
                (
                    LogLevel::Warn,
                    format!("output route '{name}': its display {named} is not connected"),
                )
            }
            RouteState::Failed { reason } => (
                LogLevel::Warn,
                format!("output route '{name}' cannot be shown: {reason}"),
            ),
        })
    }

    /// The name of `route` in whichever open workspace has it (its id if none does).
    fn route_name(&self, route: RouteId) -> String {
        self.docs
            .iter()
            .flat_map(|d| d.model.ws().routes.iter())
            .find(|r| r.id == route)
            .map_or_else(|| route.to_string(), |r| r.name.clone())
    }

    /// The name of `stage` in whichever open workspace has it (its id if none does).
    fn stage_name(&self, stage: StageId) -> String {
        self.docs
            .iter()
            .flat_map(|d| d.model.ws().stages.iter())
            .find(|s| s.id == stage)
            .map_or_else(|| stage.to_string(), |s| s.name.clone())
    }

    /// The operator moved or resized a monitor window of `stage` or ticked its Float box: kept in
    /// this machine's settings, so the next window of that stage in that workspace opens the same.
    /// The stage host reads it only as a window opens, so the set it holds is not resent for it.
    fn monitor_layout(&mut self, stage: StageId, layout: MonitorLayout) {
        let Some(workspace) = self
            .docs
            .iter()
            .find(|d| d.model.ws().stages.iter().any(|s| s.id == stage))
            .map(|d| d.model.ws().id)
        else {
            return;
        };
        if self.eng.config.machine.monitor_layout(workspace, stage) == Some(layout) {
            return;
        }
        match self
            .eng
            .config
            .machine
            .set_monitor_layout(workspace, stage, layout)
        {
            Ok(()) => self.eng.save_machine(),
            Err(why) => self.eng.log(
                LogLevel::Warn,
                format!("a monitor position was not kept: {why}"),
            ),
        }
    }

    /// `set_stage_monitor`, for doc `doc`: opens (or brings to the front) or closes the stage's
    /// monitor window, a live copy of the stage the stage host draws in a window of its own.
    pub(super) fn set_stage_monitor(
        &mut self,
        doc: DocId,
        id: RequestId,
        stage: StageId,
        open: bool,
        to: &ReplyTx,
    ) {
        let Some(d) = self.docs.iter().find(|d| d.id == doc) else {
            return reply(
                to,
                failed(
                    id,
                    ErrorBody::new(ErrorCode::NoWorkspace, "no such workspace"),
                ),
            );
        };
        if !d.model.ws().stages.iter().any(|s| s.id == stage) {
            return reply(
                to,
                failed(id, ErrorBody::new(ErrorCode::NotFound, "no such stage")),
            );
        }
        let changed = if open {
            self.eng.stages.monitors.insert(stage)
        } else {
            self.eng.stages.monitors.remove(&stage)
        };
        if changed {
            self.eng.stages.monitor_changes = self.eng.stages.monitor_changes.wrapping_add(1);
            // The stage host gets the new set at once, not at the next tick.
            self.sync_stages();
        } else if open && let Some(host) = &self.eng.stages.link.host {
            host.raise_monitor(stage);
        }
        reply(to, ok(id, None));
    }

    /// `set_route_guides`, for doc `doc`: shows or hides the guides of `routes`, all or none (a
    /// route the doc lacks refuses the whole ask). Not saved and no undo step; Show Mode allows
    /// it.
    pub(super) fn set_route_guides(
        &mut self,
        doc: DocId,
        id: RequestId,
        routes: &[RouteId],
        show: bool,
        to: &ReplyTx,
    ) {
        let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) else {
            return reply(
                to,
                failed(
                    id,
                    ErrorBody::new(ErrorCode::NoWorkspace, "no such workspace"),
                ),
            );
        };
        if routes.len() > openlab_core::MAX_ROUTES {
            return reply(
                to,
                failed(
                    id,
                    ErrorBody::new(
                        ErrorCode::BadRequest,
                        "more output routes than a workspace has",
                    ),
                ),
            );
        }
        let ws = d.model.ws();
        if !routes.iter().all(|r| ws.routes.iter().any(|x| x.id == *r)) {
            return reply(
                to,
                failed(
                    id,
                    ErrorBody::new(ErrorCode::NotFound, "no such output route"),
                ),
            );
        }
        let before = d.guides.len();
        let mut changed = false;
        for route in routes {
            changed |= if show {
                d.guides.insert(*route)
            } else {
                d.guides.remove(route)
            };
        }
        if changed {
            let (now, word) = (d.guides.len(), if show { "shown" } else { "hidden" });
            self.eng.log(
                LogLevel::Info,
                format!(
                    "alignment guides {word} on {} output route(s)",
                    now.abs_diff(before)
                ),
            );
            // The stage host gets the new set at once, not at the next tick.
            self.sync_stages();
        }
        reply(to, ok(id, None));
    }

    /// `set_region_grids`, for doc `doc`: shows or hides the test grid of `regions` of `stage`
    /// (a stage or region the doc lacks refuses the whole ask). Not saved and no undo step; Show
    /// Mode allows it.
    pub(super) fn set_region_grids(
        &mut self,
        doc: DocId,
        id: RequestId,
        stage: openlab_core::StageId,
        regions: &[openlab_core::RegionId],
        show: bool,
        to: &ReplyTx,
    ) {
        let refuse = |code, text: &str| failed(id, ErrorBody::new(code, text));
        let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) else {
            return reply(to, refuse(ErrorCode::NoWorkspace, "no such workspace"));
        };
        if regions.len() > openlab_core::MAX_REGIONS {
            return reply(
                to,
                refuse(ErrorCode::BadRequest, "more regions than a stage has"),
            );
        }
        let Some(of) = d.model.ws().stages.iter().find(|s| s.id == stage) else {
            return reply(to, refuse(ErrorCode::NotFound, "no such stage"));
        };
        if !regions
            .iter()
            .all(|r| of.regions.iter().any(|x| x.id == *r))
        {
            return reply(to, refuse(ErrorCode::NotFound, "no such region"));
        }
        let mut changed = false;
        for region in regions {
            changed |= if show {
                d.grids.shown.insert(*region)
            } else {
                d.grids.shown.remove(region)
            };
        }
        if changed {
            let word = if show { "shown" } else { "hidden" };
            self.eng.log(
                LogLevel::Info,
                format!("test grid {word} on {} region(s)", regions.len()),
            );
            self.sync_stages();
        }
        reply(to, ok(id, None));
    }

    /// `set_grid_shade`, for doc `doc`: the shade of `stage`'s grids.
    pub(super) fn set_grid_shade(
        &mut self,
        doc: DocId,
        id: RequestId,
        stage: openlab_core::StageId,
        shade: GridShade,
        to: &ReplyTx,
    ) {
        let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) else {
            return reply(
                to,
                failed(
                    id,
                    ErrorBody::new(ErrorCode::NoWorkspace, "no such workspace"),
                ),
            );
        };
        if !d.model.ws().stages.iter().any(|s| s.id == stage) {
            return reply(
                to,
                failed(id, ErrorBody::new(ErrorCode::NotFound, "no such stage")),
            );
        }
        let changed = match shade {
            GridShade::Light => d.grids.light.insert(stage),
            GridShade::Dark => d.grids.light.remove(&stage),
        };
        if changed {
            self.sync_stages();
        }
        reply(to, ok(id, None));
    }

    /// The stage host's word on `stage`'s mask: a problem is a warning in the show log naming
    /// the stage (the stage draws unmasked, or with its last mask while the file is gone), its
    /// end an info line; both reach clients in `video_outputs`.
    fn mask_status(&mut self, stage: StageId, problem: Option<String>, missing: bool) {
        let name = self.stage_name(stage);
        match problem {
            Some(why) => {
                let now = (why, missing);
                if self.eng.stages.mask_problems.get(&stage) != Some(&now) {
                    self.eng.log(
                        LogLevel::Warn,
                        format!("the mask of stage '{name}' cannot be used: {}", now.0),
                    );
                    self.eng.stages.mask_problems.insert(stage, now);
                    self.eng.stages.push_due = true;
                }
            }
            None => {
                if self.eng.stages.mask_problems.remove(&stage).is_some() {
                    self.eng.log(
                        LogLevel::Info,
                        format!("the mask of stage '{name}' is in use"),
                    );
                    self.eng.stages.push_due = true;
                }
            }
        }
    }

    /// `set_grid_blends`, for doc `doc`: whether `stage`'s blends stay on while a grid shows.
    pub(super) fn set_grid_blends(
        &mut self,
        doc: DocId,
        id: RequestId,
        stage: openlab_core::StageId,
        blends: bool,
        to: &ReplyTx,
    ) {
        let Some(d) = self.docs.iter_mut().find(|d| d.id == doc) else {
            return reply(
                to,
                failed(
                    id,
                    ErrorBody::new(ErrorCode::NoWorkspace, "no such workspace"),
                ),
            );
        };
        if !d.model.ws().stages.iter().any(|s| s.id == stage) {
            return reply(
                to,
                failed(id, ErrorBody::new(ErrorCode::NotFound, "no such stage")),
            );
        }
        let changed = if blends {
            d.grids.hard.remove(&stage)
        } else {
            d.grids.hard.insert(stage)
        };
        if changed {
            self.sync_stages();
        }
        reply(to, ok(id, None));
    }

    /// Every monitor window closes (the app is gone); the stages' output is untouched.
    pub(super) fn close_monitors(&mut self) {
        if self.eng.stages.monitors.is_empty() {
            return;
        }
        self.eng.stages.monitors.clear();
        self.eng.stages.monitor_changes = self.eng.stages.monitor_changes.wrapping_add(1);
        self.eng.log(
            LogLevel::Info,
            "the app is gone: its monitor windows are closed; the stages play on".to_owned(),
        );
        self.sync_stages();
    }

    /// `list_displays` (app-scope): the displays as the stage host last listed them. Starts the
    /// stage host if it is not running, so a later ask finds them.
    pub(super) fn list_displays(&mut self, id: RequestId, to: &ReplyTx) {
        self.eng.start_stage_host();
        reply(
            to,
            ServerMessage::Result {
                id,
                outcome: Outcome::Ok(OkBody {
                    revision: None,
                    data: Some(ResultData::Displays {
                        displays: self.eng.stages.displays.clone(),
                        video: self.eng.stages.link.video,
                    }),
                }),
            },
        );
    }

    /// `list_route_displays`, for doc `doc`.
    pub(super) fn list_route_displays(&mut self, doc: DocId, id: RequestId, to: &ReplyTx) {
        let Some(d) = self.docs.iter().find(|d| d.id == doc) else {
            return reply(
                to,
                failed(
                    id,
                    ErrorBody::new(ErrorCode::NoWorkspace, "no such workspace"),
                ),
            );
        };
        let (routes, stages) = (self.route_entries(d), self.stage_entries(d));
        reply(
            to,
            ServerMessage::Result {
                id,
                outcome: Outcome::Ok(OkBody {
                    revision: None,
                    data: Some(ResultData::RouteDisplays { routes, stages }),
                }),
            },
        );
    }

    /// `set_route_display`, for doc `doc`: the display must be one the stage host lists now.
    /// Not an undo step: the choice belongs to this machine.
    pub(super) fn set_route_display(
        &mut self,
        doc: DocId,
        id: RequestId,
        route: RouteId,
        display: Option<String>,
        partial: Option<openlab_core::Partial>,
        to: &ReplyTx,
    ) {
        let outcome = self.apply_route_display(doc, route, display, partial);
        reply(
            to,
            match outcome {
                Ok(()) => ok(id, None),
                Err(error) => failed(id, error),
            },
        );
    }

    fn apply_route_display(
        &mut self,
        doc: DocId,
        route: RouteId,
        display: Option<String>,
        partial: Option<openlab_core::Partial>,
    ) -> Result<(), ErrorBody> {
        if let Some(why) = partial.as_ref().and_then(openlab_core::Partial::problem) {
            return Err(ErrorBody::new(ErrorCode::BadRequest, why));
        }
        let d = self
            .docs
            .iter()
            .find(|d| d.id == doc)
            .ok_or_else(|| ErrorBody::new(ErrorCode::NoWorkspace, "no such workspace"))?;
        let ws = d.model.ws();
        let workspace = ws.id;
        let name = ws
            .routes
            .iter()
            .find(|r| r.id == route)
            .map(|r| r.name.clone())
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "no such output route"))?;
        let choice = match display {
            None => None,
            Some(display) => {
                let found = self
                    .eng
                    .stages
                    .displays
                    .iter()
                    .find(|d| d.id == display)
                    .ok_or_else(|| {
                        ErrorBody::new(ErrorCode::NotFound, format!("no display {display}"))
                    })?;
                Some(openlab_core::DisplayChoice {
                    display: found.id.clone(),
                    name: found.name.clone(),
                    width: found.width,
                    height: found.height,
                    partial,
                })
            }
        };
        self.store_choice(workspace, route, &name, choice)
    }

    /// `store_route_display`: a display choice made on another machine, kept whether or not this
    /// machine lists the display (the route is then `display_missing`).
    pub(super) fn store_route_display(
        &mut self,
        doc: DocId,
        id: RequestId,
        route: RouteId,
        choice: openlab_core::DisplayChoice,
        to: &ReplyTx,
    ) {
        let outcome = (|| {
            let ws = self
                .docs
                .iter()
                .find(|d| d.id == doc)
                .ok_or_else(|| ErrorBody::new(ErrorCode::NoWorkspace, "no such workspace"))?
                .model
                .ws();
            let workspace = ws.id;
            let name = ws
                .routes
                .iter()
                .find(|r| r.id == route)
                .map(|r| r.name.clone())
                .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "no such output route"))?;
            self.store_choice(workspace, route, &name, Some(choice))
        })();
        reply(
            to,
            match outcome {
                Ok(()) => ok(id, None),
                Err(error) => failed(id, error),
            },
        );
    }

    fn store_choice(
        &mut self,
        workspace: openlab_core::WorkspaceId,
        route: RouteId,
        name: &str,
        choice: Option<openlab_core::DisplayChoice>,
    ) -> Result<(), ErrorBody> {
        self.eng.require_saveable()?;
        let message = match &choice {
            Some(m) if m.partial.is_some() => format!(
                "output route '{name}' shown on a part of {} on this machine",
                m.name
            ),
            Some(m) => format!("output route '{name}' shown on {} on this machine", m.name),
            None => format!("output route '{name}' has no display on this machine"),
        };
        self.eng
            .config
            .machine
            .set_route_display(workspace, route, choice)
            .map_err(|why| ErrorBody::new(ErrorCode::BadRequest, why))?;
        // The operator's choice stands when the first display list comes.
        self.eng
            .stages
            .unplaced
            .retain(|&entry| entry != (workspace, route));
        self.eng.stages.mappings = self.eng.stages.mappings.wrapping_add(1);
        self.eng.save_machine();
        self.eng.log(LogLevel::Info, message);
        // The stage host gets the new set at once, not at the next tick.
        self.sync_stages();
        Ok(())
    }

    /// Test support: `stage_test_card` and `stage_probe` for doc `doc`'s `stage`.
    #[cfg(feature = "test-support")]
    pub(super) fn stage_test_request(
        &mut self,
        doc: DocId,
        id: RequestId,
        stage: StageId,
        probe: Option<Vec<[f32; 2]>>,
        frame: u16,
        to: &ReplyTx,
    ) {
        use openlab_core::stage_link::ToStage;
        let known = self
            .docs
            .iter()
            .find(|d| d.id == doc)
            .is_some_and(|d| d.model.ws().stages.iter().any(|s| s.id == stage));
        let host = self
            .eng
            .stages
            .link
            .host
            .as_ref()
            .filter(|_| self.eng.stages.link.up);
        match (known, host) {
            (false, _) => reply(
                to,
                failed(id, ErrorBody::new(ErrorCode::NotFound, "no such stage")),
            ),
            (true, None) => reply(
                to,
                failed(
                    id,
                    ErrorBody::new(ErrorCode::Unsupported, "video output is not running"),
                ),
            ),
            (true, Some(_)) => match probe {
                Some(points) => {
                    // Drawn at the engine's clock now.
                    self.eng.picture_clock_now();
                    if let Some(host) = self.eng.stages_host() {
                        host.send(ToStage::Probe { stage, points });
                    }
                    self.eng
                        .stages
                        .probes
                        .push((ProbeTarget::Stage(stage), id, to.clone()));
                }
                None => {
                    if let Some(host) = self.eng.stages_host() {
                        host.send(ToStage::TestCard { stage, frame });
                    }
                    // A picture shown on the stage, as a cue's is: its black stays up after.
                    self.eng.arm_stage(stage);
                    reply(to, ok(id, None));
                }
            },
        }
    }

    /// Test support: `display_probe`: reads what `display` shows (every stage on it, stacked).
    #[cfg(feature = "test-support")]
    pub(super) fn display_probe(
        &mut self,
        id: RequestId,
        display: String,
        points: Vec<[f32; 2]>,
        to: &ReplyTx,
    ) {
        use openlab_core::stage_link::ToStage;
        match self
            .eng
            .stages
            .link
            .host
            .as_ref()
            .filter(|_| self.eng.stages.link.up)
        {
            None => reply(
                to,
                failed(
                    id,
                    ErrorBody::new(ErrorCode::Unsupported, "video output is not running"),
                ),
            ),
            Some(_) => {
                self.eng.picture_clock_now();
                if let Some(host) = self.eng.stages_host() {
                    host.send(ToStage::ProbeDisplay {
                        display: display.clone(),
                        points,
                    });
                }
                self.eng
                    .stages
                    .probes
                    .push((ProbeTarget::Display(display), id, to.clone()));
            }
        }
    }

    /// Test support: `monitor_probe`: reads what `stage`'s monitor window shows at a content size
    /// of `size`.
    #[cfg(feature = "test-support")]
    pub(super) fn monitor_probe(
        &mut self,
        doc: DocId,
        id: RequestId,
        stage: StageId,
        (width, height): (u32, u32),
        points: Vec<[f32; 2]>,
        to: &ReplyTx,
    ) {
        use openlab_core::stage_link::ToStage;
        let known = self
            .docs
            .iter()
            .find(|d| d.id == doc)
            .is_some_and(|d| d.model.ws().stages.iter().any(|s| s.id == stage));
        if !known {
            return reply(
                to,
                failed(id, ErrorBody::new(ErrorCode::NotFound, "no such stage")),
            );
        }
        if self.eng.stages.link.host.is_none() || !self.eng.stages.link.up {
            return reply(
                to,
                failed(
                    id,
                    ErrorBody::new(ErrorCode::Unsupported, "video output is not running"),
                ),
            );
        }
        self.eng.picture_clock_now();
        if let Some(host) = self.eng.stages_host() {
            host.send(ToStage::ProbeMonitor {
                stage,
                width,
                height,
                points,
            });
        }
        self.eng
            .stages
            .probes
            .push((ProbeTarget::Monitor(stage), id, to.clone()));
    }

    /// Test support: the operator does `action` to window `window` of `stage`'s monitor on the stage
    /// host (its Float box, clone button, or moving, resizing or closing it).
    #[cfg(feature = "test-support")]
    pub fn monitor_ui(
        &self,
        stage: StageId,
        window: u32,
        action: openlab_core::stage_link::MonitorUi,
    ) {
        if let Some(host) = &self.eng.stages.link.host {
            host.send(openlab_core::stage_link::ToStage::MonitorUi {
                stage,
                window,
                action,
            });
        }
    }

    /// Test support: tells the stage host whether the operator's app is the front application.
    #[cfg(feature = "test-support")]
    pub fn operator_front(&self, front: bool) {
        if let Some(host) = &self.eng.stages.link.host {
            host.send(openlab_core::stage_link::ToStage::OperatorFront { front });
        }
    }

    /// Test support: asks the stage host for `stage`'s monitor windows; `monitor_windows` reads
    /// the answer once it has come.
    #[cfg(feature = "test-support")]
    pub fn probe_monitor_windows(&mut self, stage: StageId) {
        self.eng.stages.monitor_windows.remove(&stage);
        if let Some(host) = &self.eng.stages.link.host {
            host.send(openlab_core::stage_link::ToStage::ProbeMonitorWindows { stage });
        }
    }

    /// Test support: the stage host's answer to the last `probe_monitor_windows` of `stage`.
    #[cfg(feature = "test-support")]
    pub fn monitor_windows(
        &self,
        stage: StageId,
    ) -> Option<Vec<openlab_core::stage_link::MonitorWindow>> {
        self.eng.stages.monitor_windows.get(&stage).cloned()
    }

    /// Test support: this machine's settings as the engine holds them (what settings.json has).
    #[cfg(feature = "test-support")]
    pub fn machine_settings(&self) -> &openlab_core::MachineSettings {
        &self.eng.config.machine
    }

    /// Test support: where `stage`'s monitor window is kept in this machine's settings.
    #[cfg(feature = "test-support")]
    pub fn saved_monitor_layout(&self, stage: StageId) -> Option<MonitorLayout> {
        let ws = self
            .docs
            .iter()
            .find(|d| d.model.ws().stages.iter().any(|s| s.id == stage))?
            .model
            .ws()
            .id;
        self.eng.config.machine.monitor_layout(ws, stage)
    }

    /// Test support: the operator closes `stage`'s monitor window on the stage host (its close
    /// button).
    #[cfg(feature = "test-support")]
    pub fn close_monitor_window(&self, stage: StageId) {
        if let Some(host) = &self.eng.stages.link.host {
            host.send(openlab_core::stage_link::ToStage::CloseMonitorWindow { stage });
        }
    }

    /// Test support: makes the running stage host stop answering, as a hung one would. The flag
    /// is set once the hang is queued for it: a ping the supervisor sends after that goes
    /// unanswered, one it sent before may still be answered.
    #[cfg(feature = "test-support")]
    pub fn hang_stage_host(&mut self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        match &self.eng.stages.link.host {
            Some(host) => host.send_queued(openlab_core::stage_link::ToStage::Hang),
            None => std::sync::Arc::default(),
        }
    }

    /// Test support: sends `message` to the running stage host as the engine sends a Video
    /// cue's picture message (dropped while none has answered `hello`).
    #[cfg(feature = "test-support")]
    pub fn send_stage_picture(&self, message: openlab_core::stage_link::ToStage) {
        if let Some(host) = &self.eng.stages.link.host {
            host.picture(message);
        }
    }

    /// Test support: sends `message` to the running stage host as it is; the flag is set once
    /// it is queued for it, after every message sent before it.
    #[cfg(feature = "test-support")]
    pub fn send_stage_host_queued(
        &self,
        message: openlab_core::stage_link::ToStage,
    ) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        match &self.eng.stages.link.host {
            Some(host) => host.send_queued(message),
            None => std::sync::Arc::default(),
        }
    }

    /// Test support: the offline driver's output latency from now on
    /// (`ControlConfig::output_latency`), as a device's that changed.
    #[cfg(feature = "test-support")]
    pub fn set_output_latency(&mut self, latency: Option<std::time::Duration>) {
        self.eng.config.output_latency = latency;
    }

    /// Test support: moves the stage host's media clock on by `ms` (one started with
    /// `--media-clock-by-hand`).
    #[cfg(feature = "test-support")]
    pub fn advance_stage_media_clock(&self, ms: u64) {
        if let Some(host) = &self.eng.stages.link.host {
            host.send(openlab_core::stage_link::ToStage::AdvanceMediaClock { ms });
        }
    }

    /// Test support: the stage host is told the clock now, then its virtual displays refresh
    /// `refreshes` more times (one started with `--display-clock-by-hand`): the display clocks
    /// a test moves against the engine's.
    #[cfg(feature = "test-support")]
    pub fn advance_display_clock(&mut self, refreshes: u32) {
        self.eng.picture_clock_now();
        if let Some(host) = &self.eng.stages.link.host {
            host.send(openlab_core::stage_link::ToStage::AdvanceDisplayClock { refreshes });
        }
    }

    /// Test support: a report as from a broken or hostile stage host on cue `cue`'s paced
    /// picture: on the sample rendered last, `off` seconds from where the engine has it, of
    /// the play the engine sent (`stale`: of the one before it), a loss if `lost`.
    #[cfg(feature = "test-support")]
    pub fn fake_pace_report(
        &mut self,
        cue: openlab_core::CueId,
        off: f64,
        stale: bool,
        lost: bool,
    ) {
        let at = self.eng.rendered();
        self.eng.fake_pace_report(cue, at, off, stale, lost);
    }

    /// Test support: the stage host supervisor looks at its clock again (a test moved it by
    /// hand).
    #[cfg(feature = "test-support")]
    pub fn wake_stage_supervisor(&self) {
        if let Some(host) = &self.eng.stages.link.host {
            host.wake();
        }
    }

    /// Test support: a stage host on virtual displays now has `displays`, as if displays were
    /// plugged in or unplugged.
    #[cfg(feature = "test-support")]
    pub fn set_virtual_displays(&mut self, displays: Vec<Display>) {
        if let Some(host) = &self.eng.stages.link.host {
            host.send(openlab_core::stage_link::ToStage::SetDisplays { displays });
        }
    }

    /// Whether the stage host has been told every stage and said where each one is, with no
    /// probe waiting (tests and the offline driver).
    pub fn stages_settled(&self) -> bool {
        self.eng.stages_settled()
    }

    /// Where the stage host last said `route` is.
    pub fn route_state(&self, route: RouteId) -> Option<&RouteState> {
        self.eng.stages.states.get(&route)
    }

    /// The name the guides of `route` were last sent to the stage host with (the display's);
    /// `None` while they are hidden or the route was not sent.
    pub fn sent_guide_name(&self, route: RouteId) -> Option<&str> {
        let set = self.eng.stages.sent.as_ref()?;
        let guide = set.routes.iter().find(|r| r.id == route)?.guide.as_ref()?;
        Some(guide.name.as_str())
    }

    /// Whether `stage`'s monitor window is open, as the engine keeps it.
    pub fn monitor_open(&self, stage: StageId) -> bool {
        self.eng.stages.monitors.contains(&stage)
    }

    /// How many `set_stand_back` answers wait for the stage host (bounded).
    pub fn stand_back_answers_held(&self) -> usize {
        self.eng.stages.stand_back_answers.len()
    }

    /// How many routes the engine holds a state for (bounded by the routes it sent).
    pub fn stage_states_known(&self) -> usize {
        self.eng.stages.states.len()
    }

    /// The displays the stage host last listed.
    pub fn displays(&self) -> &[Display] {
        &self.eng.stages.displays
    }

    /// The running stage host's process id, once it has answered `hello`.
    pub fn stage_host_pid(&self) -> Option<u32> {
        self.eng.stages.link.pid.filter(|_| self.eng.stages.link.up)
    }
}

impl DocCx<'_> {
    /// Why `command` (a step of it, for a transaction, an undo or a redo) may not run now: it
    /// removes a stage that a cue is using (loaded, waiting, playing, paused or stopping on
    /// it). Its picture would otherwise vanish from the audience mid-cue. `None`: it may run.
    pub(super) fn stage_removal_refused(&self, command: &Command) -> Option<CommandError> {
        match command {
            Command::RemoveStage { id } => self.stage_user(*id),
            Command::Transaction { commands } => {
                commands.iter().find_map(|c| self.stage_removal_refused(c))
            }
            _ => None,
        }
    }

    /// The refusal naming the first cue using `stage`, if one does: an active Video cue aimed
    /// at it, or a cue whose picture is up on it (a cue aimed elsewhere since its load keeps its
    /// picture on the stage it loaded on).
    fn stage_user(&self, stage: StageId) -> Option<CommandError> {
        let ws = self.doc.model.ws();
        let engine = self.doc.model.engine();
        let drawn = self.eng.cue_with_picture_on(self.doc.id, stage);
        let cue = ws.cues().find(|cue| {
            Some(cue.id) == drawn
                || matches!(&cue.kind, CueKind::Video { stage: Some(s), .. } | CueKind::Text { stage: Some(s), .. } if *s == stage)
                    && matches!(
                        engine.state(cue.id),
                        CueState::Loaded
                            | CueState::PreWaiting
                            | CueState::Running
                            | CueState::Paused
                            | CueState::Fading
                            | CueState::Stopping
                    )
        })?;
        let name = ws
            .stages
            .iter()
            .find(|s| s.id == stage)
            .map_or_else(String::new, |s| s.name.clone());
        let label = match &cue.number {
            Some(n) if !n.is_empty() => n.clone(),
            _ => openlab_core::display_name(cue).into_owned(),
        };
        Some(CommandError::StageInUse {
            stage: name,
            cue: label,
        })
    }
}
