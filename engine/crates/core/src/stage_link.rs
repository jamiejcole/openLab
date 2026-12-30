// SPDX-License-Identifier: GPL-3.0-or-later

//! The link between the engine and the stage host (`openlab-stage`, the process that owns the
//! video output windows): one JSON object per line over the stage host's stdin (engine to stage
//! host) and stdout (stage host to engine). Contract: docs/protocol.md, "Stage host link".
//!
//! Both ends validate everything they read: a line that is too long, not JSON, of an unknown
//! type or outside the limits below is a [`LinkError`], never a panic. The engine treats a bad
//! line from the stage host as a warning and goes on reading.

use std::fmt;
use std::io::BufRead;

use serde::{Deserialize, Serialize};

use crate::effects::{Effect, EffectIssue, EffectKind, EffectsOf, Medium, ParamRange, ParamValue};
use crate::model::{EffectId, RouteId, StageId};
use crate::picture::{BlendMode, PictureLook};
use crate::rate_line::Glide;
use crate::video::{
    MAX_REGIONS, MAX_ROUTES, MAX_STAGES, RouteScaling, rotation_ok, route_side_ok, side_ok,
};
use crate::video_geometry::{PictureParam, PictureRamp, VideoGeometry};
use crate::video_probe::MAX_VIDEO_PIXELS;
use crate::video_text::{
    MAX_FONT_NAME_BYTES, MAX_FONT_SIZE, MAX_LINE_SPACING, MAX_TEXT_CUE_BYTES, MAX_TEXT_RUNS,
    MIN_FONT_SIZE, MIN_LINE_SPACING, TextAlign, TextStyle, Utf16Bounds, font_name_problem,
    parse_text_colour,
};
use crate::video_timing::{PictureFades, PlanPass, picture_run_ok};
use crate::video_warp::{
    MAX_WARP_POINTS, MAX_WARPED_REGIONS, WARP_UNIT, Warp, WarpKind, mesh_side, splits_ok,
};

/// The link version both ends speak; a stage host answering another version is not used.
pub const LINK_VERSION: u32 = 35;
/// Longest line either end accepts, newline excluded: enough for a `stages` set of
/// [`MAX_LINK_STAGES`] stages of [`MAX_REGIONS`] regions each whose monitor titles are all
/// [`MAX_TEXT_BYTES`] long, and [`MAX_LINK_ROUTES`] routes whose display ids and guide names are
/// too, and [`MAX_LINK_WARP_POINTS`] warp points in at most [`MAX_LINK_WARPED_REGIONS`] regions.
pub const MAX_LINE_BYTES: usize = 12 * 1024 * 1024;
/// Most displays one `displays` message lists.
pub const MAX_DISPLAYS: usize = 32;
/// The most frames a second a display may report.
pub const MAX_DISPLAY_FPS: u32 = 1000;
/// Longest display id, display name or log message, in bytes.
pub const MAX_TEXT_BYTES: usize = 512;
/// Most stages one `stages` message carries: every stage of every open workspace (at most 8).
pub const MAX_LINK_STAGES: usize = MAX_STAGES * 8;
/// Most output routes one `stages` message carries: every route of every open workspace.
pub const MAX_LINK_ROUTES: usize = MAX_ROUTES * 8;
/// Most warp points one `stages` message carries: every warp of every open workspace.
pub const MAX_LINK_WARP_POINTS: usize = MAX_WARP_POINTS * 8;
/// Most warped regions one `stages` message carries: every warped region of every open workspace.
pub const MAX_LINK_WARPED_REGIONS: usize = MAX_WARPED_REGIONS * 8;
/// Most points one probe reads.
pub const MAX_PROBE_POINTS: usize = 64;
/// Longest media file path a `load` carries, in bytes.
pub const MAX_PATH_BYTES: usize = 4096;
/// Most pictures (Video cues' runs) of the show the stage host holds at once: far more than any
/// show plays.
pub const MAX_PICTURES: usize = 256;
/// Pictures of auditions (PB-09) it holds beside them, so none takes the place of one of the show.
pub const GUEST_PICTURES: usize = 16;
/// Most font names one `check_fonts` carries.
pub const MAX_CHECK_FONTS: usize = 256;
/// Highest sample rate a `clock` may name (the engine's own limit).
pub const MAX_CLOCK_RATE: u32 = 384_000;

fn on() -> bool {
    true
}

fn is_on(effects: &bool) -> bool {
    *effects
}

/// A message from the engine to the stage host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToStage {
    /// The first message: the link version the engine speaks.
    Hello {
        version: u32,
        /// Off: the stage host is to draw without blend modes and effects (one started after
        /// a crash with them, VID-10). Absent: on.
        #[serde(default = "on", skip_serializing_if = "is_on")]
        effects: bool,
    },
    /// Every stage and output route the stage host should have, replacing the previous set.
    Stages {
        stages: Vec<StageOutput>,
        #[serde(default)]
        routes: Vec<RouteOutput>,
    },
    /// Health check, answered by `pong` with the same `seq`.
    Ping { seq: u64 },
    /// Close every window and exit.
    Quit,
    /// The stage's monitor window (it has one in the `stages` set) comes to the front, opened
    /// again if the operator closed it since.
    RaiseMonitor { stage: StageId },
    /// While `on`, the window on the display with the menu bar stands back under every app's
    /// windows (over the desktop), so the operator can see the app's question; what it draws
    /// is unchanged. Answered by `stood_back` with the same `seq` once the window is where `on`
    /// puts it.
    StandBack { on: bool, seq: u64 },
    /// The operator's app: `connected` while one is connected to the engine, with its process
    /// id when it gave one. While none is (the app quit or was force-quit), every output window
    /// is down, whatever the stages show, until one is again: no stage outlives the app. A click
    /// on a stage brings the app with `pid` forward with the keys.
    App { connected: bool, pid: Option<u32> },
    /// While `on`, a show runs (a workspace in Show Mode, or a cue running): the stage host asks the
    /// system not to slow it down, whatever covers its windows. Until told, it does not.
    ShowOn { on: bool },
    /// The engine's sample clock: `sample` is now, at `rate` samples a second. Every picture's
    /// position follows it; the stage host moves it on by its own clock between messages.
    Clock { sample: u64, rate: u32 },
    /// Opens `file` (a video, or a still with `still`) for `picture` (one Video cue run's
    /// picture, an id of the engine's) on `stage`, held at `offset` seconds and not drawn
    /// until it plays. Replaces a picture of the same id.
    Load {
        picture: u64,
        stage: StageId,
        file: String,
        still: bool,
        offset: f64,
        /// An audition's, beside the show's pictures on their own stage host: the first to go
        /// without what there is no room for.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        guest: bool,
        /// How it sits on its stage, how opaque and on which layer (VID-04).
        geometry: VideoGeometry,
        /// A Text cue's picture: with it `file` is empty and the stage host draws the text
        /// into a still of its own (CT-05).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<Box<TextPicture>>,
        /// Its blend mode and effects (VID-10): openLab's own picture effects alone
        /// ([`Effects::drawable`](crate::Effects::drawable)), in order, those switched off
        /// among them. Absent: normal and none.
        #[serde(default, skip_serializing_if = "PictureLook::is_plain")]
        look: PictureLook,
        /// A stage host said of this run that the graphics card could not keep up with its look
        /// (`effects_status`, `overloaded`): one started since leaves out from the first frame
        /// what goes first of it, and does not say so again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        shed: bool,
    },
    /// Which of these fonts (PostScript names) this machine does not have, answered by `fonts`
    /// with the same names. Asked for the fonts Text cues name.
    CheckFonts { fonts: Vec<String> },
    /// The picture's geometry, blend mode or effects changed (an edit while it is up): it is
    /// drawn so from the next frame, its run untouched. Its `effect_ramp`s go on over it while
    /// its effects are the same ones in the same order (by id and kind, whatever their values
    /// and switches); otherwise all sent before it are over, and those still wanted follow.
    Geometry {
        picture: u64,
        geometry: VideoGeometry,
        /// The whole of it, as `load`'s: absent is normal and no effects.
        #[serde(default, skip_serializing_if = "PictureLook::is_plain")]
        look: PictureLook,
    },
    /// One value of the picture's geometry moves (a Fade cue, VID-05): drawn as `ramp` says
    /// from its sample on, over the geometry's own value, until the picture goes or the next
    /// `ramp` of that value (from its own sample; before it, this one still applies).
    Ramp {
        picture: u64,
        param: PictureParam,
        ramp: PictureRamp,
    },
    /// One number of one of the picture's effects moves (a Fade cue, VID-10), as `ramp` moves a
    /// value of its geometry. `ramp` has no `turn` or `path`. One naming an effect the picture
    /// does not have does nothing.
    EffectRamp {
        picture: u64,
        effect: EffectId,
        /// The effect's kind, which says what `param` may hold.
        kind: EffectKind,
        param: String,
        ramp: PictureRamp,
    },
    /// What a playlist's crossfade leaves of the picture from sample `at` on: `rise` times `fall`,
    /// each 0 to 1, over its opacity, its fades and its stop, which go on as if it were not there.
    /// In place of every one before it that is dated then or later; before the first one's sample,
    /// that one. `rise` and `fall` have no `turn` or `path`, and may be dated before `at` (under way
    /// already) or after it.
    Cross {
        picture: u64,
        at: u64,
        rise: Box<PictureRamp>,
        fall: Box<PictureRamp>,
    },
    /// The picture plays from sample `at` (engine clock), `offset` seconds into the file then;
    /// a picture not loaded is ignored. A movie follows its `plan` (its trims, slices and loops
    /// from the top of its action), `into` seconds into the plan on `at`, held just before the
    /// end of the plan's last pass once it is over; a movie with no plan holds at `offset` (it
    /// never runs on past its range). A still ignores both. `action` is how far into its cue's
    /// action it is on `at`, which the integrated `fades` are counted in. `paced`: a movie on
    /// the video clock (QLab 5 manual p. 211): its plan moves on by its stage's display's clock,
    /// one refresh at a time, from where the engine's clock has it on `at`, and the stage host
    /// tells the engine where that takes it (`paced`, `pace_lost`). `glide`: a Fade cue moves
    /// its rate, so `into` and the time since are its own time, which the glide turns into its
    /// plan's (whose passes then play at 1). `place`: when its cue was started (a sample, then a
    /// number for those started on one), which orders the pictures of one layer, the later on
    /// top; `at` is later where its file was slow to open.
    Play {
        picture: u64,
        at: u64,
        place: (u64, u64),
        offset: f64,
        action: f64,
        plan: Vec<PlanPass>,
        into: f64,
        fades: PictureFades,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        paced: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        glide: Option<Glide>,
    },
    /// The picture holds the frame at `offset` seconds from sample `at`, `action` seconds into
    /// its cue's action (its fades held there).
    Pause {
        picture: u64,
        at: u64,
        offset: f64,
        action: f64,
    },
    /// The picture fades out over `fade` samples from sample `at` (0: gone on `at`), then goes;
    /// with `cut`, it goes on that sample if the fade is not over by then (its cue's action
    /// ends there, mid-fade).
    Stop {
        picture: u64,
        at: u64,
        fade: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cut: Option<u64>,
    },
    /// The picture is no longer seen from `fade` samples after sample `at` on (0: from `at`), having
    /// faded until then, for good: nothing sent for it later shows it again, but it plays on, and
    /// follows its stop, as if it were seen. One sent before that is over sooner stands.
    Hush { picture: u64, at: u64, fade: u64 },
    /// The picture, an audition's, goes without what reads a pixel's surroundings (its blur,
    /// sharpen, bloom and shadow) to the end of its run, for the show's sake. Not answered by
    /// `effects_status`: the engine knows.
    ShedEffects { picture: u64 },
    /// `beside`: auditions are drawn in windows by another stage host, on the same graphics card.
    /// While they are, or a `guest` is on show here, a card that cannot keep up is said as
    /// `crowded` and costs the show's pictures nothing.
    Auditions { beside: bool },
    /// Monitor windows are drawn ten times a second at most while `slow`, else at each frame.
    MonitorRate { slow: bool },
    /// The picture goes now.
    Unload { picture: u64 },
    /// Test support: draw the test card for `frame` on `stage` (a 16-bit frame-number barcode
    /// across the top tenth, then four coloured quadrants), until the stages change.
    #[cfg(feature = "test-support")]
    TestCard { stage: StageId, frame: u16 },
    /// Test support: read the stage's picture at `points` (fractions of its width and height,
    /// from the top left), answered by `probed`.
    #[cfg(feature = "test-support")]
    Probe {
        stage: StageId,
        points: Vec<[f32; 2]>,
    },
    /// Test support: read what `display` shows (every stage on it, stacked) at `points`,
    /// answered by `display_probed`.
    #[cfg(feature = "test-support")]
    ProbeDisplay {
        display: String,
        points: Vec<[f32; 2]>,
    },
    /// Test support: read what the stage's monitor window would show at a content size of
    /// `width` x `height` pixels (the stage fitted, black bars elsewhere) at `points` (fractions
    /// of the window from the top left), answered by `monitor_probed`.
    #[cfg(feature = "test-support")]
    ProbeMonitor {
        stage: StageId,
        width: u32,
        height: u32,
        points: Vec<[f32; 2]>,
    },
    /// Test support: the operator closes the stage's monitor window (its close button).
    #[cfg(feature = "test-support")]
    CloseMonitorWindow { stage: StageId },
    /// Test support: the operator does something to one of the stage's monitor windows (`window`:
    /// its place in [`FromStage::MonitorWindows`], from 0): ticks Float, presses Clone, moves or
    /// resizes it. On a stage host with real windows the window itself follows.
    #[cfg(feature = "test-support")]
    MonitorUi {
        stage: StageId,
        window: u32,
        action: MonitorUi,
    },
    /// Test support: whether the operator's app is the front application, as the stage host would
    /// read it on a Mac.
    #[cfg(feature = "test-support")]
    OperatorFront { front: bool },
    /// Test support: read the stage's monitor windows as the stage host holds them, answered by
    /// `monitor_windows`.
    #[cfg(feature = "test-support")]
    ProbeMonitorWindows { stage: StageId },
    /// Test support: stop reading and answering, as a hung stage host would.
    #[cfg(feature = "test-support")]
    Hang,
    /// Test support: a stage host on virtual displays now has these, as if displays were
    /// plugged in or unplugged.
    #[cfg(feature = "test-support")]
    SetDisplays { displays: Vec<Display> },
    /// Test support: moves the stage host's media clock on by `ms` (one started with
    /// `--media-clock-by-hand`; at most a day at a time), for the limits on pictures' opens
    /// and frames.
    #[cfg(feature = "test-support")]
    AdvanceMediaClock { ms: u64 },
    /// Test support: every virtual display with a refresh rate refreshes `refreshes` more times
    /// (a stage host started with `--display-clock-by-hand`; at most
    /// [`MAX_DISPLAY_REFRESHES`] at a time), standing in for the displays' own clocks: the test
    /// moves the engine's clock by as long as it says a refresh lasts, so a display runs fast
    /// or slow against the audio device.
    #[cfg(feature = "test-support")]
    AdvanceDisplayClock { refreshes: u32 },
}

/// The most a display's clock may take a paced picture from the engine's clock within one
/// `play` (parts of one): a stage host goes back to the engine's clock beyond this plus
/// [`PACE_SLACK`], and the engine refuses a `paced` report further from where it has the
/// picture. Far beyond a working display's drift; a jump in its clock passes it.
pub const PACE_MOST_DRIFT: f64 = 0.002;

/// How far (seconds) a paced picture may be from the engine's clock beyond
/// [`PACE_MOST_DRIFT`], or go without a refresh of its display, before it goes back to the
/// engine's clock: a display that stops refreshing (asleep, unplugged unnoticed) loses its
/// picture's pace after this long.
pub const PACE_SLACK: f64 = 0.1;

/// Most refreshes one `advance_display_clock` moves on (test support).
pub const MAX_DISPLAY_REFRESHES: u32 = 100_000;

/// A Text cue's picture as the stage host draws it (CT-05): the text in one font and size, its
/// colours, alignment, width and line spacing. The picture is as wide as `width`, or as the text;
/// as tall as the lines.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextPicture {
    pub text: String,
    pub font: String,
    pub font_size: f64,
    pub text_colour: [u8; 3],
    /// Behind the text; `None`: clear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<[u8; 3]>,
    pub align: TextAlign,
    /// Pixels; `None`: as wide as the text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    pub line_spacing: f64,
    /// Parts of the text drawn apart from the rest, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<PictureRun>,
}

/// A part of a Text cue's picture drawn apart from the rest ([`crate::TextRun`]): UTF-16 units
/// `start` to `start + length`, and what in it differs from the picture's own style.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PictureRun {
    pub start: u32,
    pub length: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub underline: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colour: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<[u8; 3]>,
}

impl TextPicture {
    /// The picture a Text cue's style draws, or `None` where it cannot be one (a colour that is
    /// not `#rrggbb`, a width beyond any picture): the cue is broken or repaired before then.
    pub fn of(style: &TextStyle) -> Option<Self> {
        let width = match style.width {
            None => None,
            Some(w) if w.is_finite() && w > 0.0 && w <= f64::from(MAX_VIDEO_PIXELS) => {
                Some(w.round().max(1.0) as u32)
            }
            Some(_) => return None,
        };
        Some(Self {
            text: style.text.clone(),
            font: style.font.clone(),
            font_size: style.font_size,
            text_colour: parse_text_colour(&style.text_colour)?,
            background: match &style.background {
                None => None,
                Some(b) => Some(parse_text_colour(b)?),
            },
            align: style.align,
            width,
            line_spacing: style.line_spacing,
            runs: style
                .runs
                .iter()
                .map(|r| {
                    let colour = |c: &Option<String>| match c {
                        None => Some(None),
                        Some(c) => parse_text_colour(c).map(Some),
                    };
                    Some(PictureRun {
                        start: r.start,
                        length: r.length,
                        font: r.font.clone(),
                        font_size: r.font_size,
                        bold: r.bold,
                        italic: r.italic,
                        underline: r.underline,
                        colour: colour(&r.colour)?,
                        background: colour(&r.background)?,
                    })
                })
                .collect::<Option<_>>()?,
        })
    }

    fn is_valid(&self) -> bool {
        self.text.len() <= MAX_TEXT_CUE_BYTES
            && !self.text.contains('\0')
            && font_name_problem(&self.font).is_none()
            && self.font.len() <= MAX_FONT_NAME_BYTES
            && self.font_size.is_finite()
            && (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&self.font_size)
            && self.align != TextAlign::Invalid
            && self
                .width
                .is_none_or(|w| (1..=MAX_VIDEO_PIXELS).contains(&w))
            && self.line_spacing.is_finite()
            && (MIN_LINE_SPACING..=MAX_LINE_SPACING).contains(&self.line_spacing)
            && self.runs.len() <= MAX_TEXT_RUNS
            && self.runs.iter().all(|r| {
                r.font
                    .as_deref()
                    .is_none_or(|f| font_name_problem(f).is_none())
                    && r.font_size.is_none_or(|s| {
                        s.is_finite() && (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&s)
                    })
            })
            && Utf16Bounds::of(&self.text).fit(self.runs.iter().map(|r| (r.start, r.length)))
    }
}

/// One stage as the stage host draws it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageOutput {
    pub id: StageId,
    pub width: u32,
    pub height: u32,
    /// Its regions that are sent to a route, in the stage's order (a region on no route is not
    /// sent): each is drawn on its route's display. None: drawn nowhere but its monitor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<RegionOutput>,
    /// Black stays up over its regions while nothing plays; off, they draw nothing while nothing
    /// plays.
    pub keep_black: bool,
    /// Stacking rank among all stages, 0 at the bottom: of the stages on one display, a higher
    /// rank is drawn on top (the engine ranks them by layer, then name).
    #[serde(default)]
    pub stack: u32,
    /// The title of the stage's monitor window (a live copy of the stage, drawn whether or not
    /// the stage is shown on a display) while the operator has it open; `None`: no monitor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<String>,
    /// Where the monitor window opens and whether it floats, as this machine last had it (what the
    /// operator last did to one of the stage's monitors); `None`: a new one opens at the stage's
    /// shape, cascaded, not floating. Read when a window opens, never moves one that is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_layout: Option<MonitorLayout>,
    /// The curve of its regions' blends, in thousandths ([`crate::MIN_BLEND_GAMMA`] to
    /// [`crate::MAX_BLEND_GAMMA`]). Absent: the default.
    #[serde(default = "default_gamma_millis")]
    pub blend_gamma: u32,
    /// The absolute path of its mask image; `None`: no mask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<String>,
}

/// A blend gamma as the link carries it, in thousandths.
pub fn gamma_millis(gamma: crate::BlendGamma) -> u32 {
    (gamma.0 * 1000.0).round().clamp(0.0, f64::from(u32::MAX)) as u32
}

fn default_gamma_millis() -> u32 {
    gamma_millis(crate::BlendGamma::default())
}

fn no_blend(widths: &[u32; 4]) -> bool {
    *widths == [0; 4]
}

/// One region of a stage as the stage host draws it: a rectangle of the stage, in stage pixels
/// from its top left, that fills `route`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionOutput {
    pub route: RouteId,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Its test grid is shown over the region's place, in this shade; `None`: no grid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<GridShade>,
    /// Its blend widths in force (top, left, right, bottom, stage pixels; each at most the side
    /// it runs across): its edges fade to black across them, shared with the stage's other
    /// regions where they overlap (`crate::blend_factor`). Absent: no blend.
    #[serde(default, skip_serializing_if = "no_blend")]
    pub blend: [u32; 4],
    /// Its blend widths come from its overlaps (Auto): it fades only where another blended
    /// region covers it too. Absent: typed widths.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blend_auto: bool,
    /// How its picture (and grid) is warped on its route; `None`: unwarped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warp: Option<RegionWarp>,
}

/// A region's warp as the stage host draws it: its route's kind, its mesh splits and the points
/// that kind uses (Perspective and Linear: the nodes, `(columns + 1) * (rows + 1)`, row by row;
/// Bézier: every point of the warp), in millionths of the route from its top left.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionWarp {
    pub kind: WarpKind,
    pub columns: u8,
    pub rows: u8,
    pub points: Vec<[u32; 2]>,
}

impl RegionWarp {
    /// `warp` as a route of `kind` draws it.
    pub fn of(warp: &Warp, kind: WarpKind) -> Self {
        let points = if kind == WarpKind::Bezier {
            warp.points.clone()
        } else {
            let w = mesh_side(warp.columns);
            (0..=usize::from(warp.rows))
                .flat_map(|y| (0..=usize::from(warp.columns)).map(move |x| (x, y)))
                .filter_map(|(x, y)| warp.points.get(y * 3 * w + x * 3).copied())
                .collect()
        };
        Self {
            kind,
            columns: warp.columns,
            rows: warp.rows,
            points,
        }
    }

    /// The warp to draw, or why it cannot be drawn (the region is then drawn unwarped).
    pub fn warp(&self) -> Result<Warp, &'static str> {
        if self.kind == WarpKind::Unknown {
            return Err("an unknown warp type");
        }
        if self.kind == WarpKind::Bezier {
            let warp = Warp {
                columns: self.columns,
                rows: self.rows,
                points: self.points.clone(),
                linked: Vec::new(),
            };
            return warp.problem().map_or(Ok(warp), Err);
        }
        if !splits_ok(self.columns) || !splits_ok(self.rows) {
            return Err("mesh splits are 1, 2, 4, 8, 16 or 32");
        }
        let across = usize::from(self.columns) + 1;
        if self.points.len() != across * (usize::from(self.rows) + 1) {
            return Err("a warp has a node per mesh corner");
        }
        if self.points.iter().flatten().any(|v| *v > WARP_UNIT) {
            return Err("a warp point lies on its output route");
        }
        let w = mesh_side(self.columns);
        let mut warp = Warp {
            columns: self.columns,
            rows: self.rows,
            points: vec![[0, 0]; w * mesh_side(self.rows)],
            linked: Vec::new(),
        };
        for (i, p) in self.points.iter().enumerate() {
            let (x, y) = (i % across, i / across);
            if let Some(slot) = warp.points.get_mut(y * 3 * w + x * 3) {
                *slot = *p;
            }
        }
        warp.straighten();
        warp.problem().map_or(Ok(warp), Err)
    }
}

/// The shade of a region's grid lines: `Dark` draws them white (for a dark room), `Light` black.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridShade {
    #[default]
    Dark,
    Light,
}

/// One output route as the stage host draws it: a raster of `width` x `height` its regions fill,
/// turned clockwise by `rotation` degrees, then put on `display` by `scaling`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteOutput {
    pub id: RouteId,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub rotation: u16,
    #[serde(default)]
    pub scaling: RouteScaling,
    /// Rear projection: the route's picture is mirrored left to right on its display.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rear: bool,
    /// The display it is shown on (an id from `displays`); `None`: no display on this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    /// The part of `display` it is shown on (a splitter's output), which it treats as a whole
    /// display; `None`: the whole display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial: Option<crate::video::Partial>,
    /// Its alignment guides, drawn over everything the display shows of it; `None`: hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<RouteGuide>,
}

/// A route's alignment guides (QLab 5 manual p. 233): an outline of the route's whole raster,
/// its centre lines, marks at its corners and centre, and its name, in its colour.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteGuide {
    /// The route's name as the guides write it (`link_text`).
    pub name: String,
    pub colour: crate::GuideColour,
}

/// A message from the stage host to the engine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromStage {
    /// The answer to `hello`. `video` is false where this build has no video output (Windows
    /// for now): the stage host then only answers pings.
    Hello {
        version: u32,
        pid: u32,
        video: bool,
        /// It draws blend modes and effects (VID-10), and was not asked to leave them out.
        /// Absent: no; it is then sent none.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        effects: bool,
        /// How many bytes of graphics memory the system lets it use without a loss of speed.
        /// Absent: it cannot tell, or it draws without a graphics card. The engine then opens no
        /// picture ahead for auditions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        memory: Option<u64>,
    },
    /// The connected displays, sent right after `hello` (an empty list too) and again on every
    /// change.
    Displays {
        displays: Vec<Display>,
    },
    /// Where an output route is now, sent whenever that changes.
    RouteStatus {
        route: RouteId,
        state: RouteState,
    },
    Pong {
        seq: u64,
    },
    /// The answer to `stand_back` with that `seq`: the window on the display with the menu bar
    /// stands back or covers as it asked (or there is none).
    StoodBack {
        seq: u64,
    },
    /// Something the stage host wants in the show log.
    Log {
        level: LinkLevel,
        message: String,
    },
    /// A picture's file is open and it can be drawn (its `load` is done). The engine does not
    /// send a load again to a stage host that started after one died with it still opening.
    PictureOpened {
        picture: u64,
        /// Which file a movie's open found at its path (none: a still or a text, or a volume
        /// that does not tell its files apart).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<FileId>,
    },
    /// Whether pictures can be drawn with their blend modes and effects (VID-10): of the whole
    /// stage host (no `picture`), or of one picture. A stage host whose `hello` has `effects`
    /// says `drawn` or `unavailable` of itself once it has built what draws them, and a crash
    /// before that counts as the building's; after that, sent when it changes. `overloaded` is
    /// always of one picture, once for each.
    EffectsStatus {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picture: Option<u64>,
        state: EffectsState,
        /// Why, for the log and the operator.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The graphics card cannot keep up while auditions are drawn, here or beside
    /// (`auditions`): the engine has them give way by one step, and this is said again if that
    /// was not enough.
    Crowded {
        crowd: Crowd,
    },
    /// The answer to `check_fonts`: of the names asked, the ones this machine does not have.
    Fonts {
        checked: Vec<String>,
        missing: Vec<String>,
    },
    /// A paced picture (`play` with `paced`) is `into` seconds into its plan on the engine's
    /// sample `at`, by its display's clock, playing the `play` dated `from`: sent when that has
    /// moved half a millisecond or more from where the engine's clock alone would put it since
    /// that `play`.
    Paced {
        picture: u64,
        from: u64,
        at: u64,
        into: f64,
    },
    /// A paced picture's display is gone or gives no refresh clock: from `into` seconds into its
    /// plan (the `play` dated `from`) on sample `at` it follows the engine's clock, and says so.
    PaceLost {
        picture: u64,
        from: u64,
        at: u64,
        into: f64,
        reason: String,
    },
    /// A picture could not be opened, decoded or drawn: it is gone from its stage.
    PictureFailed {
        picture: u64,
        reason: String,
    },
    /// The operator closed the stage's monitor window: it stays closed until the engine asks
    /// for it again.
    MonitorClosed {
        stage: StageId,
    },
    /// The stage's mask as the stage host now has it: `problem` says why the file named could
    /// not be used (the stage then draws unmasked, or with the last mask read while its file is
    /// gone); `None`: it is in use. `missing`: the problem is that the file is not there.
    /// Sent when that changes.
    MaskStatus {
        stage: StageId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        problem: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        missing: bool,
    },
    /// Test support: the answer to `probe`: the frame number read from the barcode, if the
    /// stage shows one, and the colour (RGBA, 0-255) at each point asked for.
    #[cfg(feature = "test-support")]
    Probed {
        stage: StageId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<u16>,
        colours: Vec<[u8; 4]>,
    },
    /// Test support: the answer to `probe_display`, as `probed` is to `probe`.
    #[cfg(feature = "test-support")]
    DisplayProbed {
        display: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<u16>,
        colours: Vec<[u8; 4]>,
    },
    /// The operator moved or resized a monitor window of the stage, or ticked its Float box: the
    /// window's layout now, for the engine to keep with this machine's settings. Sent when it
    /// changed, at most every [`MONITOR_REPORT_MS`].
    MonitorLayout {
        stage: StageId,
        layout: MonitorLayout,
    },
    /// Test support: the answer to `probe_monitor_windows`: the stage's monitor windows in the
    /// order they were opened.
    #[cfg(feature = "test-support")]
    MonitorWindows {
        stage: StageId,
        windows: Vec<MonitorWindow>,
    },
    /// Test support: the answer to `probe_monitor`, as `probed` is to `probe`; no colours when
    /// the stage has no monitor window open.
    #[cfg(feature = "test-support")]
    MonitorProbed {
        stage: StageId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<u16>,
        colours: Vec<[u8; 4]>,
    },
}

/// Which file an open found, to tell whether two opens of one path (the engine's for a movie's
/// sound, the stage host's for its picture) found one file: its volume and number there. Windows
/// gives no number without a call of its own: its times and length tell files apart there, so
/// one written to in between counts as another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileId(pub u64, pub u64, pub u64);

impl FileId {
    /// The file `about` was read from; `None` where the system does not tell.
    pub fn of(about: &std::fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        let id = {
            use std::os::unix::fs::MetadataExt;
            (about.ino() != 0).then(|| Self(about.dev(), about.ino(), 0))
        };
        #[cfg(windows)]
        let id = {
            use std::os::windows::fs::MetadataExt;
            Some(Self(
                about.creation_time(),
                about.last_write_time(),
                about.file_size(),
            ))
        };
        #[cfg(not(any(unix, windows)))]
        let id = {
            let _ = about;
            None
        };
        id
    }
}

/// The least time between two `monitor_layout` reports of a window being moved or resized, so a
/// drag is one report as it settles, not one for every pixel.
pub const MONITOR_REPORT_MS: u64 = 250;
/// Largest side of a remembered monitor window, in points.
pub const MAX_MONITOR_SIDE: u32 = 16_384;
/// Largest distance a remembered monitor window's corner may be from the origin, in points.
pub const MAX_MONITOR_COORD: i32 = 1_000_000;

/// A monitor window's float option and frame in whole screen points (the origin the system's
/// own: the bottom left of the main display, y up).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorLayout {
    pub float: bool,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl MonitorLayout {
    /// Whether the size is at least one point and at most [`MAX_MONITOR_SIDE`] and the corner
    /// is within [`MAX_MONITOR_COORD`] of the origin.
    pub fn ok(&self) -> bool {
        let side = |v: u32| (1..=MAX_MONITOR_SIDE).contains(&v);
        let at = |v: i32| (-MAX_MONITOR_COORD..=MAX_MONITOR_COORD).contains(&v);
        side(self.width) && side(self.height) && at(self.x) && at(self.y)
    }
}

/// What the operator does to a monitor window (test support: [`ToStage::MonitorUi`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum MonitorUi {
    /// Presses the clone button: another window of the same stage opens.
    Clone,
    /// Ticks or clears the Float box.
    Float { on: bool },
    /// Moves and resizes the window to this frame.
    Frame {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    /// Closes the window.
    Close,
}

/// One monitor window as the stage host holds it (test support: [`FromStage::MonitorWindows`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorWindow {
    /// Its Float box.
    pub float: bool,
    /// Whether it is drawn above other windows now: Float is on and the operator's app is the
    /// front application.
    pub above: bool,
    /// Its frame (x, y, width, height); `None` before the stage host has placed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<[i32; 4]>,
}

/// A display the stage host can show a stage on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Display {
    /// Stable across restarts and reconnection (on macOS the display's UUID, on
    /// Windows its monitor's device path).
    pub id: String,
    pub name: String,
    /// Pixel size (not points: QLab shows pixels, p. 212).
    pub width: u32,
    pub height: u32,
    /// The display's refresh rate in frames a second (its fastest mode, as the system names it),
    /// 0 when the stage host does not know it.
    #[serde(default)]
    pub fps: u32,
    /// The main display (the one with the menu bar): a new workspace's route goes there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub main: bool,
}

/// How badly the graphics card fails to keep up while auditions are drawn (`crowded`), and so how
/// far they give way for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Crowd {
    /// For a moment so far: they are drawn at less cost, if they can be.
    Short,
    /// For as long as costs a cue of the show its effects: they end, if they cannot be.
    Long,
    /// A display has shown nothing new for a second: they end at once.
    Starved,
}

/// How blend modes and effects are drawn (`effects_status`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectsState {
    /// As the cues have them (again).
    Drawn,
    /// They cannot be built or held here: pictures are drawn plain.
    Unavailable,
    /// The graphics card cannot keep up: some or all of the picture's are left out until it goes.
    /// Its effects of single pixels (colour, key, shutter) never are.
    Overloaded,
}

/// Where an output route is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RouteState {
    /// Up on `display`.
    Shown { display: String },
    /// Up on `display` with only its alignment guides drawn (no black, no picture): the display's
    /// window is see-through, so the app's pointer and windows stay as they are under it.
    GuidesOnly { display: String },
    /// Nothing is drawn on it: no region on it keeps black and nothing plays there (or no app
    /// is connected).
    Hidden,
    /// It has no display on this machine.
    NoDisplay,
    /// Its display is not connected.
    DisplayMissing { display: String },
    /// It cannot be shown (the reason is for the log and the operator).
    Failed { reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkLevel {
    Info,
    Warn,
    Error,
}

/// Why a line was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkError {
    TooLong {
        bytes: usize,
    },
    /// Not valid JSON, or not a message this end knows.
    Unreadable(String),
    /// A message of a known type whose values are outside the link's limits.
    Invalid(&'static str),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LinkError::TooLong { bytes } => {
                write!(f, "line of {bytes} bytes; the limit is {MAX_LINE_BYTES}")
            }
            LinkError::Unreadable(e) => write!(f, "unreadable message ({e})"),
            LinkError::Invalid(why) => write!(f, "invalid message: {why}"),
        }
    }
}

impl std::error::Error for LinkError {}

/// One message as one line, newline included.
pub fn encode<T: Serialize>(message: &T) -> Result<String, LinkError> {
    let mut line =
        serde_json::to_string(message).map_err(|e| LinkError::Unreadable(e.to_string()))?;
    if line.len() > MAX_LINE_BYTES {
        return Err(LinkError::TooLong { bytes: line.len() });
    }
    line.push('\n');
    Ok(line)
}

fn parse<'a, T: Deserialize<'a>>(line: &'a [u8]) -> Result<T, LinkError> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.len() > MAX_LINE_BYTES {
        return Err(LinkError::TooLong { bytes: line.len() });
    }
    serde_json::from_slice(line).map_err(|e| LinkError::Unreadable(e.to_string()))
}

/// Reads a line the engine sent (the stage host's side).
pub fn decode_to_stage(line: &[u8]) -> Result<ToStage, LinkError> {
    let mut message: ToStage = parse(line)?;
    settle_to_stage(&mut message)?;
    check_to_stage(&message)?;
    Ok(message)
}

/// Reads a line the stage host sent (the engine's side).
pub fn decode_from_stage(line: &[u8]) -> Result<FromStage, LinkError> {
    let message: FromStage = parse(line)?;
    check_from_stage(&message)?;
    Ok(message)
}

fn text_ok(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_TEXT_BYTES && !text.chars().any(char::is_control)
}

/// `text` (a stage's name, say) as the link takes a title: control characters as spaces, cut
/// to [`MAX_TEXT_BYTES`] on a character boundary, `fallback` when nothing is left. A title the
/// link refuses would cost the whole stage set its line.
pub fn link_text(text: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_TEXT_BYTES));
    for c in text.chars().map(|c| if c.is_control() { ' ' } else { c }) {
        if out.len() + c.len_utf8() > MAX_TEXT_BYTES {
            break;
        }
        out.push(c);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        fallback.chars().take(MAX_TEXT_BYTES / 4).collect()
    } else {
        trimmed.to_owned()
    }
}

/// Log text may be empty; it is otherwise held to the same limits as names.
fn message_ok(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES && !text.chars().any(|c| c.is_control() && c != '\n')
}

fn check_displays(displays: &[Display]) -> Result<(), LinkError> {
    if displays.len() > MAX_DISPLAYS {
        return Err(LinkError::Invalid("too many displays"));
    }
    for d in displays {
        if !text_ok(&d.id) || !text_ok(&d.name) {
            return Err(LinkError::Invalid("bad display id or name"));
        }
        if !side_ok(d.width) || !side_ok(d.height) {
            return Err(LinkError::Invalid("display size out of range"));
        }
        if d.fps > MAX_DISPLAY_FPS {
            return Err(LinkError::Invalid("display refresh rate out of range"));
        }
    }
    Ok(())
}

#[cfg(feature = "test-support")]
fn check_points(points: &[[f32; 2]]) -> Result<(), LinkError> {
    if points.is_empty() || points.len() > MAX_PROBE_POINTS {
        return Err(LinkError::Invalid("wrong number of probe points"));
    }
    if points
        .iter()
        .flatten()
        .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
    {
        return Err(LinkError::Invalid("probe point outside the stage"));
    }
    Ok(())
}

/// A position in a file, in seconds: finite, 0 to 24 h.
fn offset_ok(offset: f64) -> bool {
    offset.is_finite() && (0.0..=crate::MAX_TIME).contains(&offset)
}

/// Puts the numbers of a look's effects and of an effect's ramp within their ranges; refuses a
/// look that is otherwise not what the engine sends (an unknown blend mode or effect, a sound's
/// effect, too many, a repeated id, a value of the wrong type).
fn settle_to_stage(message: &mut ToStage) -> Result<(), LinkError> {
    match message {
        ToStage::Load { look, .. } | ToStage::Geometry { look, .. } => {
            // Before `repair`, which puts a default where there was no number.
            let worded =
                (look.picture_effects.iter())
                    .flat_map(Effect::params)
                    .any(|(spec, value)| match (&spec.range, value) {
                        (ParamRange::Switch { .. }, ParamValue::Switch(_)) => false,
                        (ParamRange::Switch { .. }, _) | (_, ParamValue::Switch(_)) => true,
                        (_, ParamValue::Number(v)) => v.is_nan(),
                    });
            let refused = (look.picture_effects)
                .repair(EffectsOf::Cue, Medium::Picture)
                .iter()
                .any(|issue| !matches!(issue, EffectIssue::Param { .. }));
            if worded || refused || look.blend_mode == BlendMode::Invalid {
                return Err(LinkError::Invalid("bad blend mode or effects"));
            }
        }
        ToStage::EffectRamp {
            kind, param, ramp, ..
        } => {
            if let Some((min, max)) = effect_range(*kind, param) {
                ramp.from = ramp.from.clamp(min, max);
                ramp.to = ramp.to.clamp(min, max);
            }
        }
        _ => {}
    }
    Ok(())
}

/// The range of number `param` of a picture's effect of `kind`; `None`: it has no such number,
/// so no `effect_ramp` may name it.
pub fn effect_range(kind: EffectKind, param: &str) -> Option<(f64, f64)> {
    let spec = (kind.medium() == Medium::Picture)
        .then(|| kind.params().iter().find(|spec| spec.key == param))??;
    match spec.range {
        ParamRange::Number { min, max, .. } => Some((min, max)),
        ParamRange::Switch { .. } | ParamRange::Choice { .. } => None,
    }
}

fn check_to_stage(message: &ToStage) -> Result<(), LinkError> {
    match message {
        ToStage::EffectRamp {
            kind, param, ramp, ..
        } if effect_range(*kind, param).is_none()
            || ramp.turn.is_some()
            || ramp.path.is_some()
            || !ramp.from.is_finite()
            || !ramp.to.is_finite() =>
        {
            Err(LinkError::Invalid("bad effect ramp"))
        }
        ToStage::Clock { rate, .. } if *rate == 0 || *rate > MAX_CLOCK_RATE => {
            Err(LinkError::Invalid("clock rate out of range"))
        }
        // A text picture has no file; a file picture has one.
        ToStage::Load {
            file,
            offset,
            text: None,
            ..
        } if file.is_empty()
            || file.len() > MAX_PATH_BYTES
            || file.chars().any(char::is_control)
            || !offset_ok(*offset) =>
        {
            Err(LinkError::Invalid("bad picture file or offset"))
        }
        ToStage::Load {
            file,
            offset,
            text: Some(text),
            ..
        } if !file.is_empty() || !offset_ok(*offset) || !text.is_valid() => {
            Err(LinkError::Invalid("bad text picture"))
        }
        ToStage::CheckFonts { fonts }
            if fonts.len() > MAX_CHECK_FONTS
                || fonts.iter().any(|f| font_name_problem(f).is_some()) =>
        {
            Err(LinkError::Invalid("bad font names"))
        }
        ToStage::Load { geometry, .. } | ToStage::Geometry { geometry, .. }
            if !geometry.is_valid() =>
        {
            Err(LinkError::Invalid("picture geometry out of range"))
        }
        ToStage::Ramp { param, ramp, .. } if !ramp.ok(*param) => {
            Err(LinkError::Invalid("picture value out of range"))
        }
        ToStage::Cross { rise, fall, .. }
            if [rise, fall]
                .iter()
                .any(|r| !r.ok(PictureParam::Opacity) || r.turn.is_some() || r.path.is_some()) =>
        {
            Err(LinkError::Invalid("bad crossfade"))
        }
        ToStage::Play { offset, .. } | ToStage::Pause { offset, .. } if !offset_ok(*offset) => {
            Err(LinkError::Invalid("picture offset out of range"))
        }
        ToStage::Play {
            action,
            plan,
            fades,
            into,
            glide,
            ..
        } if !picture_run_ok(plan, *action, fades)
            || !offset_ok(*into)
            || glide.as_ref().is_some_and(|g| !g.ok()) =>
        {
            Err(LinkError::Invalid("picture plan or fades out of range"))
        }
        ToStage::Pause { action, .. } if !offset_ok(*action) => {
            Err(LinkError::Invalid("picture action time out of range"))
        }
        ToStage::Stages { stages, routes } => check_stages(stages, routes),
        #[cfg(feature = "test-support")]
        ToStage::ProbeMonitor {
            width,
            height,
            points,
            ..
        } => {
            if !side_ok(*width) || !side_ok(*height) {
                return Err(LinkError::Invalid("monitor size out of range"));
            }
            check_points(points)
        }
        #[cfg(feature = "test-support")]
        ToStage::MonitorUi {
            action:
                MonitorUi::Frame {
                    x,
                    y,
                    width,
                    height,
                },
            ..
        } if !(MonitorLayout {
            float: false,
            x: *x,
            y: *y,
            width: *width,
            height: *height,
        })
        .ok() =>
        {
            Err(LinkError::Invalid("monitor frame out of range"))
        }
        #[cfg(feature = "test-support")]
        ToStage::SetDisplays { displays } => check_displays(displays),
        #[cfg(feature = "test-support")]
        ToStage::AdvanceMediaClock { ms } if *ms > 86_400_000 => {
            Err(LinkError::Invalid("media clock step out of range"))
        }
        #[cfg(feature = "test-support")]
        ToStage::AdvanceDisplayClock { refreshes } if *refreshes > MAX_DISPLAY_REFRESHES => {
            Err(LinkError::Invalid("display clock step out of range"))
        }
        #[cfg(feature = "test-support")]
        ToStage::ProbeDisplay { display, points } => {
            if !text_ok(display) {
                return Err(LinkError::Invalid("bad display id"));
            }
            check_points(points)
        }
        #[cfg(feature = "test-support")]
        ToStage::Probe { points, .. } => check_points(points),
        _ => Ok(()),
    }
}

fn check_stages(stages: &[StageOutput], routes: &[RouteOutput]) -> Result<(), LinkError> {
    if stages.len() > MAX_LINK_STAGES {
        return Err(LinkError::Invalid("too many stages"));
    }
    if routes.len() > MAX_LINK_ROUTES {
        return Err(LinkError::Invalid("too many output routes"));
    }
    let mut ids: Vec<RouteId> = routes.iter().map(|r| r.id).collect();
    ids.sort();
    if ids.windows(2).any(|w| w.first() == w.get(1)) {
        return Err(LinkError::Invalid("an output route twice"));
    }
    for route in routes {
        if !route_side_ok(route.width) || !route_side_ok(route.height) {
            return Err(LinkError::Invalid("output route size out of range"));
        }
        if !rotation_ok(route.rotation) {
            return Err(LinkError::Invalid("output route rotation out of range"));
        }
        if route.display.as_deref().is_some_and(|d| !text_ok(d)) {
            return Err(LinkError::Invalid("bad display id"));
        }
        if route.guide.as_ref().is_some_and(|g| !text_ok(&g.name)) {
            return Err(LinkError::Invalid("bad guide name"));
        }
        if route
            .partial
            .as_ref()
            .is_some_and(|p| p.problem().is_some())
        {
            return Err(LinkError::Invalid("bad part of a display"));
        }
    }
    // A warp of the wrong shape is drawn unwarped by the stage host with a warning; only the
    // whole set's size is held here.
    let mut warp_points = 0usize;
    let mut warped = 0usize;
    for stage in stages {
        if !side_ok(stage.width) || !side_ok(stage.height) {
            return Err(LinkError::Invalid("stage size out of range"));
        }
        if stage.monitor.as_deref().is_some_and(|t| !text_ok(t)) {
            return Err(LinkError::Invalid("bad monitor title"));
        }
        if stage.monitor_layout.as_ref().is_some_and(|l| !l.ok()) {
            return Err(LinkError::Invalid("monitor layout out of range"));
        }
        if stage.regions.len() > MAX_REGIONS {
            return Err(LinkError::Invalid("too many regions"));
        }
        let gamma = f64::from(stage.blend_gamma) / 1000.0;
        if !crate::BlendGamma(gamma).ok() {
            return Err(LinkError::Invalid("blend gamma out of range"));
        }
        if stage.mask.as_deref().is_some_and(|m| {
            m.is_empty() || m.len() > MAX_PATH_BYTES || m.chars().any(char::is_control)
        }) {
            return Err(LinkError::Invalid("bad mask path"));
        }
        for r in &stage.regions {
            warp_points = warp_points.saturating_add(r.warp.as_ref().map_or(0, |w| w.points.len()));
            if warp_points > MAX_LINK_WARP_POINTS {
                return Err(LinkError::Invalid("too many warp points"));
            }
            warped += usize::from(r.warp.is_some());
            if warped > MAX_LINK_WARPED_REGIONS {
                return Err(LinkError::Invalid("too many warped regions"));
            }
            let inside = r.width >= 1
                && r.height >= 1
                && r.x.checked_add(r.width).is_some_and(|e| e <= stage.width)
                && r.y.checked_add(r.height).is_some_and(|e| e <= stage.height);
            if !inside {
                return Err(LinkError::Invalid("region outside its stage"));
            }
            let [top, left, right, bottom] = r.blend;
            if left > r.width || right > r.width || top > r.height || bottom > r.height {
                return Err(LinkError::Invalid("edge blend wider than its region"));
            }
            if ids.binary_search(&r.route).is_err() {
                return Err(LinkError::Invalid("region on an output route not sent"));
            }
        }
    }
    Ok(())
}

fn check_from_stage(message: &FromStage) -> Result<(), LinkError> {
    match message {
        FromStage::Displays { displays } => check_displays(displays),
        FromStage::RouteStatus { state, .. } => match state {
            RouteState::Shown { display }
            | RouteState::GuidesOnly { display }
            | RouteState::DisplayMissing { display }
                if !text_ok(display) =>
            {
                Err(LinkError::Invalid("bad display id"))
            }
            RouteState::Failed { reason } if !message_ok(reason) => {
                Err(LinkError::Invalid("bad reason"))
            }
            _ => Ok(()),
        },
        FromStage::EffectsStatus {
            picture: None,
            state: EffectsState::Overloaded,
            ..
        } => Err(LinkError::Invalid("an overload of no picture")),
        FromStage::EffectsStatus {
            reason: Some(why), ..
        } if !message_ok(why) => Err(LinkError::Invalid("bad effects reason")),
        FromStage::Log { message, .. } if !message_ok(message) => {
            Err(LinkError::Invalid("bad log message"))
        }
        FromStage::MonitorLayout { layout, .. } if !layout.ok() => {
            Err(LinkError::Invalid("monitor layout out of range"))
        }
        FromStage::MaskStatus {
            problem: Some(why), ..
        } if !message_ok(why) => Err(LinkError::Invalid("bad mask problem")),
        FromStage::Fonts { checked, missing }
            if checked.len() > MAX_CHECK_FONTS
                || missing.len() > MAX_CHECK_FONTS
                || checked
                    .iter()
                    .chain(missing)
                    .any(|f| font_name_problem(f).is_some()) =>
        {
            Err(LinkError::Invalid("bad font names"))
        }
        FromStage::PictureFailed { reason, .. } if !text_ok(reason) => {
            Err(LinkError::Invalid("bad picture failure reason"))
        }
        FromStage::Paced { into, .. } if !offset_ok(*into) => {
            Err(LinkError::Invalid("paced picture position out of range"))
        }
        FromStage::PaceLost { into, reason, .. } if !offset_ok(*into) || !text_ok(reason) => {
            Err(LinkError::Invalid("bad lost pace"))
        }
        #[cfg(feature = "test-support")]
        FromStage::Probed { colours, .. } if colours.len() > MAX_PROBE_POINTS => {
            Err(LinkError::Invalid("too many probe colours"))
        }
        #[cfg(feature = "test-support")]
        FromStage::DisplayProbed {
            display, colours, ..
        } if colours.len() > MAX_PROBE_POINTS || !text_ok(display) => {
            Err(LinkError::Invalid("bad display probe"))
        }
        #[cfg(feature = "test-support")]
        FromStage::MonitorProbed { colours, .. } if colours.len() > MAX_PROBE_POINTS => {
            Err(LinkError::Invalid("too many probe colours"))
        }
        _ => Ok(()),
    }
}

/// What [`read_line`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    /// A line, in the buffer.
    Read,
    /// The end of input, nothing read.
    End,
    /// A line longer than [`MAX_LINE_BYTES`], skipped to its end.
    TooLong(usize),
}

/// Reads one line (without its newline) into `buf` from either end's pipe, never holding more
/// than [`MAX_LINE_BYTES`] of it: a longer line is skipped to its newline and reported. A last
/// line without a newline counts.
pub fn read_line(input: &mut impl BufRead, buf: &mut Vec<u8>) -> std::io::Result<Line> {
    let mut total = 0usize;
    let mut saw_any = false;
    loop {
        // A read a signal interrupted has read nothing: read again (the link is not over).
        let chunk = match input.fill_buf() {
            Ok(chunk) => chunk,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok(match (saw_any, total > MAX_LINE_BYTES) {
                (false, _) => Line::End,
                (true, true) => Line::TooLong(total),
                (true, false) => Line::Read,
            });
        }
        saw_any = true;
        let (part, done) = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => (chunk.get(..i).unwrap_or_default(), Some(i + 1)),
            None => (chunk, None),
        };
        total = total.saturating_add(part.len());
        if total <= MAX_LINE_BYTES {
            buf.extend_from_slice(part);
        } else {
            buf.clear();
        }
        let used = done.unwrap_or(chunk.len());
        input.consume(used);
        if done.is_some() {
            return Ok(if total > MAX_LINE_BYTES {
                Line::TooLong(total)
            } else {
                Line::Read
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text picture and a font check are refused when they are out of the limits, on either
    /// end of the link, whatever a hostile or broken peer sends.
    #[test]
    fn a_bad_text_picture_or_font_check_is_refused() {
        let good = TextPicture::of(&TextStyle::default()).unwrap();
        let load = |text: TextPicture, file: &str| ToStage::Load {
            look: Default::default(),
            picture: 1,
            stage: StageId(uuid::Uuid::from_u128(1)),
            file: file.into(),
            still: true,
            offset: 0.0,
            geometry: VideoGeometry::default(),
            text: Some(Box::new(text)),
            guest: false,
            shed: false,
        };
        assert!(decode_to_stage(encode(&load(good.clone(), "")).unwrap().as_bytes()).is_ok());
        let bad = [
            load(good.clone(), "/a/file.png"),
            load(
                TextPicture {
                    font_size: 5000.0,
                    ..good.clone()
                },
                "",
            ),
            load(
                TextPicture {
                    width: Some(0),
                    ..good.clone()
                },
                "",
            ),
            load(
                TextPicture {
                    width: Some(MAX_VIDEO_PIXELS + 1),
                    ..good.clone()
                },
                "",
            ),
            load(
                TextPicture {
                    line_spacing: f64::NAN,
                    ..good.clone()
                },
                "",
            ),
            load(
                TextPicture {
                    text: "x".repeat(MAX_TEXT_CUE_BYTES + 1),
                    ..good.clone()
                },
                "",
            ),
            load(
                TextPicture {
                    font: String::new(),
                    ..good.clone()
                },
                "",
            ),
            ToStage::CheckFonts {
                fonts: vec!["a".into(); MAX_CHECK_FONTS + 1],
            },
            ToStage::CheckFonts {
                fonts: vec!["bad\nname".into()],
            },
        ];
        for m in bad {
            let line = encode(&m).unwrap();
            assert!(decode_to_stage(line.as_bytes()).is_err(), "{m:?}");
        }
        // An alignment that is none of ours is read, then refused.
        let line = encode(&load(good, "")).unwrap().replace("centre", "bogus");
        assert!(decode_to_stage(line.as_bytes()).is_err());
        let too_many = FromStage::Fonts {
            checked: Vec::new(),
            missing: vec!["a".into(); MAX_CHECK_FONTS + 1],
        };
        assert!(decode_from_stage(encode(&too_many).unwrap().as_bytes()).is_err());
        // A style that cannot be a picture (a width past any picture) makes none.
        let wide = TextStyle {
            width: Some(1e7),
            ..TextStyle::default()
        };
        assert!(TextPicture::of(&wide).is_none());
    }

    /// A Text cue's styled parts reach the stage host with their colours as bytes; a part past
    /// the text, inside a character, overlapping, too many or out of its limits is refused at the
    /// stage host's end of the link.
    #[test]
    fn a_text_pictures_styled_parts_cross_the_link_and_bad_ones_are_refused() {
        let style = TextStyle {
            text: "Hi \u{1F3AD}".into(),
            runs: vec![crate::TextRun {
                start: 3,
                length: 2,
                font: Some("Menlo-Regular".into()),
                colour: Some("#ff0000".into()),
                underline: true,
                ..crate::TextRun::default()
            }],
            ..TextStyle::default()
        };
        let good = TextPicture::of(&style).unwrap();
        assert_eq!(good.runs[0].colour, Some([255, 0, 0]));
        assert_eq!(good.runs[0].font.as_deref(), Some("Menlo-Regular"));
        let load = |text: TextPicture| ToStage::Load {
            look: Default::default(),
            picture: 1,
            stage: StageId(uuid::Uuid::from_u128(1)),
            file: String::new(),
            still: true,
            offset: 0.0,
            geometry: VideoGeometry::default(),
            text: Some(Box::new(text)),
            guest: false,
            shed: false,
        };
        let line = encode(&load(good.clone())).unwrap();
        assert_eq!(
            decode_to_stage(line.as_bytes()).unwrap(),
            load(good.clone())
        );
        let part = |start, length| PictureRun {
            start,
            length,
            underline: true,
            ..PictureRun::default()
        };
        let long = TextPicture {
            text: "x".repeat(MAX_TEXT_RUNS + 1),
            runs: (0..=MAX_TEXT_RUNS as u32).map(|i| part(i, 1)).collect(),
            ..good.clone()
        };
        for runs in [
            vec![part(3, 9)],
            vec![part(4, 1)],
            vec![part(0, 0)],
            vec![part(0, 2), part(1, 1)],
            vec![PictureRun {
                font_size: Some(0.0),
                ..part(0, 1)
            }],
            vec![PictureRun {
                font: Some(String::new()),
                ..part(0, 1)
            }],
        ]
        .into_iter()
        .map(|runs| TextPicture {
            runs,
            ..good.clone()
        })
        .chain([long])
        {
            let line = encode(&load(runs.clone())).unwrap();
            assert!(decode_to_stage(line.as_bytes()).is_err(), "{:?}", runs.runs);
        }
    }
    use uuid::Uuid;

    /// A pipe read that a signal interrupts is read again: the line comes through whole and
    /// the link is not taken to be over.
    #[test]
    fn a_read_a_signal_interrupts_is_read_again() {
        struct Interrupted<'a> {
            left: u32,
            data: &'a [u8],
        }
        impl std::io::Read for Interrupted<'_> {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.left > 0 {
                    self.left -= 1;
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                let n = out.len().min(self.data.len()).min(3);
                out[..n].copy_from_slice(&self.data[..n]);
                self.data = &self.data[n..];
                Ok(n)
            }
        }
        let mut input = std::io::BufReader::new(Interrupted {
            left: 2,
            data: b"{\"a\":1}\n",
        });
        let mut line = Vec::new();
        assert!(matches!(read_line(&mut input, &mut line), Ok(Line::Read)));
        assert_eq!(line, b"{\"a\":1}");
        line.clear();
        assert!(matches!(read_line(&mut input, &mut line), Ok(Line::End)));
    }

    fn stage(n: u128) -> StageId {
        StageId(Uuid::from_u128(n))
    }

    fn route(n: u128) -> RouteId {
        RouteId(Uuid::from_u128(n))
    }

    fn route_out(n: u128, display: Option<&str>) -> RouteOutput {
        RouteOutput {
            id: route(n),
            width: 1920,
            height: 1080,
            rotation: 0,
            scaling: RouteScaling::Fill,
            rear: false,
            display: display.map(str::to_owned),
            partial: None,
            guide: None,
        }
    }

    fn region_out(n: u128, x: u32, width: u32) -> RegionOutput {
        RegionOutput {
            blend: [0; 4],
            blend_auto: false,
            route: route(n),
            x,
            y: 0,
            width,
            height: 1080,
            grid: None,
            warp: None,
        }
    }

    /// VID-09 over the link: a blend wider than its region, a gamma out of range and a mask path
    /// the link cannot carry are refused whole; good ones (and a mask status) round-trip.
    #[test]
    fn blends_gamma_and_masks_out_of_range_are_refused() {
        let set = |blend: [u32; 4], gamma: u32, mask: Option<String>| ToStage::Stages {
            stages: vec![StageOutput {
                blend_gamma: gamma,
                mask,
                id: stage(1),
                width: 3400,
                height: 1080,
                regions: vec![RegionOutput {
                    blend,
                    ..region_out(1, 0, 1920)
                }],
                keep_black: true,
                stack: 0,
                monitor: None,
                monitor_layout: None,
            }],
            routes: vec![route_out(1, None)],
        };
        let good = set([0, 0, 440, 0], 800, Some("/m/oval.png".into()));
        let line = encode(&good).unwrap();
        assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), good);
        for bad in [
            set([0, 1921, 0, 0], 800, None),
            set([1081, 0, 0, 0], 800, None),
            set([0; 4], 99, None),
            set([0; 4], 5001, None),
            set([0; 4], 800, Some(String::new())),
            set([0; 4], 800, Some("a\nb".into())),
            set([0; 4], 800, Some("/".repeat(MAX_PATH_BYTES + 1))),
        ] {
            let line = encode(&bad).unwrap();
            assert!(decode_to_stage(line.as_bytes()).is_err(), "{line}");
        }
        let status = FromStage::MaskStatus {
            stage: stage(1),
            problem: Some("the file is missing".into()),
            missing: true,
        };
        let line = encode(&status).unwrap();
        assert_eq!(decode_from_stage(line.as_bytes()).unwrap(), status);
        let line = line.replace("missing", "missing\\u0007");
        assert!(decode_from_stage(line.as_bytes()).is_err());
    }

    #[test]
    fn messages_survive_a_round_trip_as_one_line() {
        let to = [
            ToStage::Hello {
                version: LINK_VERSION,
                effects: true,
            },
            ToStage::Stages {
                stages: vec![StageOutput {
                    blend_gamma: default_gamma_millis(),
                    mask: None,
                    id: stage(1),
                    width: 3840,
                    height: 1080,
                    regions: vec![region_out(1, 0, 1920), region_out(2, 1920, 1920)],
                    keep_black: true,
                    stack: 3,
                    monitor: Some("Stage 1".into()),
                    monitor_layout: None,
                }],
                routes: vec![
                    route_out(1, Some("D1")),
                    RouteOutput {
                        rotation: 270,
                        scaling: RouteScaling::Centre,
                        rear: false,
                        guide: Some(RouteGuide {
                            name: "Projector \u{e9}".into(),
                            colour: crate::GuideColour([0, 200, 255]),
                        }),
                        ..route_out(2, None)
                    },
                ],
            },
            ToStage::Ping { seq: 7 },
            ToStage::Quit,
            ToStage::RaiseMonitor { stage: stage(1) },
            ToStage::StandBack { on: true, seq: 3 },
            ToStage::App {
                connected: true,
                pid: Some(501),
            },
            ToStage::App {
                connected: false,
                pid: None,
            },
            ToStage::ShowOn { on: true },
            ToStage::Load {
                look: Default::default(),
                picture: 4,
                stage: stage(1),
                file: "/show/a.mov".into(),
                still: false,
                offset: 1.5,
                geometry: VideoGeometry::default(),
                text: None,
                guest: true,
                shed: true,
            },
            ToStage::Load {
                look: Default::default(),
                picture: 5,
                stage: stage(1),
                file: String::new(),
                still: true,
                offset: 0.0,
                geometry: VideoGeometry::default(),
                text: Some(Box::new(TextPicture::of(&TextStyle::default()).unwrap())),
                guest: false,
                shed: false,
            },
            ToStage::CheckFonts {
                fonts: vec!["Helvetica-Bold".into(), "Zapfino".into()],
            },
            ToStage::Geometry {
                look: Default::default(),
                picture: 4,
                geometry: VideoGeometry {
                    fill_stage: false,
                    orientation: crate::Orientation::about_axis(crate::Axis::Y, -30.0),
                    opacity: 0.25,
                    layer: 0,
                    smooth: false,
                    ..VideoGeometry::default()
                },
            },
            ToStage::Stop {
                picture: 4,
                at: 100,
                fade: 50,
                cut: None,
            },
            ToStage::Stop {
                picture: 4,
                at: 100,
                fade: 50,
                cut: Some(120),
            },
            ToStage::Hush {
                picture: 4,
                at: 100,
                fade: 50,
            },
            ToStage::ShedEffects { picture: 4 },
            ToStage::Auditions { beside: true },
            ToStage::MonitorRate { slow: true },
        ];
        for m in to {
            let line = encode(&m).unwrap();
            assert_eq!(line.matches('\n').count(), 1);
            assert!(line.ends_with('\n'));
            assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), m);
        }
        // A stop with no cut is written without one, as before the cut existed.
        let plain = br#"{"type":"stop","picture":4,"at":100,"fade":50}"#;
        assert!(matches!(
            decode_to_stage(plain),
            Ok(ToStage::Stop { cut: None, .. })
        ));
        let from = [
            FromStage::Hello {
                version: 1,
                pid: 42,
                video: true,
                effects: true,
                memory: Some(4 << 30),
            },
            FromStage::Displays {
                displays: vec![Display {
                    id: "D1".into(),
                    name: "Projector".into(),
                    width: 3840,
                    height: 2160,
                    fps: 60,
                    main: true,
                }],
            },
            FromStage::RouteStatus {
                route: route(1),
                state: RouteState::DisplayMissing {
                    display: "D1".into(),
                },
            },
            FromStage::Pong { seq: 7 },
            FromStage::StoodBack { seq: 3 },
            FromStage::PictureOpened {
                picture: 3,
                file: None,
            },
            FromStage::PictureOpened {
                picture: 4,
                file: Some(FileId(1, u64::MAX, 0)),
            },
            FromStage::Fonts {
                checked: vec!["Helvetica-Bold".into(), "Zapfino".into()],
                missing: vec!["Zapfino".into()],
            },
            FromStage::MonitorClosed { stage: stage(1) },
            FromStage::Crowded {
                crowd: Crowd::Short,
            },
            FromStage::Crowded { crowd: Crowd::Long },
            FromStage::Crowded {
                crowd: Crowd::Starved,
            },
            FromStage::PictureFailed {
                picture: 3,
                reason: "the file is damaged".into(),
            },
            FromStage::Log {
                level: LinkLevel::Warn,
                message: "display changed".into(),
            },
        ];
        for m in from {
            let line = encode(&m).unwrap();
            assert_eq!(decode_from_stage(line.as_bytes()).unwrap(), m);
        }
    }

    /// The largest stage set the link allows (every stage with every region and the longest
    /// monitor title, every route with the longest display id) fits in one line and reads back.
    #[test]
    fn the_largest_stage_set_fits_one_line() {
        let routes: Vec<RouteOutput> = (0..MAX_LINK_ROUTES as u128)
            .map(|n| RouteOutput {
                width: crate::MAX_ROUTE_PIXELS,
                height: crate::MAX_ROUTE_PIXELS,
                rotation: 270,
                scaling: RouteScaling::Stretch,
                rear: false,
                guide: Some(RouteGuide {
                    name: "g".repeat(MAX_TEXT_BYTES),
                    colour: crate::GuideColour([255, 255, 255]),
                }),
                ..route_out(u128::MAX - n, Some(&"d".repeat(MAX_TEXT_BYTES)))
            })
            .collect();
        let stages: Vec<StageOutput> = (0..MAX_LINK_STAGES as u128)
            .map(|n| StageOutput {
                blend_gamma: 5000,
                mask: Some("/".repeat(MAX_PATH_BYTES)),
                id: stage(n),
                width: crate::MAX_STAGE_PIXELS,
                height: crate::MAX_STAGE_PIXELS,
                regions: (0..MAX_REGIONS as u128)
                    .map(|r| RegionOutput {
                        blend: [1; 4],
                        blend_auto: false,
                        route: route(u128::MAX - r),
                        x: crate::MAX_STAGE_PIXELS - 1,
                        y: crate::MAX_STAGE_PIXELS - 1,
                        width: 1,
                        height: 1,
                        grid: Some(GridShade::Light),
                        warp: None,
                    })
                    .collect(),
                keep_black: true,
                stack: u32::MAX,
                monitor: Some("m".repeat(MAX_TEXT_BYTES)),
                monitor_layout: None,
            })
            .collect();
        // And as many warp points as the link carries, every coordinate at its longest.
        let mut stages = stages;
        let finest = RegionWarp {
            kind: WarpKind::Bezier,
            columns: 32,
            rows: 32,
            points: vec![[WARP_UNIT, WARP_UNIT]; mesh_side(32) * mesh_side(32)],
        };
        let mut left = MAX_LINK_WARP_POINTS;
        for region in stages.iter_mut().flat_map(|s| s.regions.iter_mut()) {
            if left < finest.points.len() {
                break;
            }
            left -= finest.points.len();
            region.warp = Some(finest.clone());
        }
        let message = ToStage::Stages { stages, routes };
        let line = encode(&message).unwrap();
        assert!(line.len() <= MAX_LINE_BYTES + 1, "{} bytes", line.len());
        assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), message);
    }

    /// A `stages` set of `regions` regions in one stage, each carrying `warp`.
    fn warped_set(warp: RegionWarp, regions: usize) -> ToStage {
        ToStage::Stages {
            stages: vec![StageOutput {
                blend_gamma: openlab_core::stage_link::gamma_millis(
                    openlab_core::BlendGamma::default(),
                ),
                mask: None,
                id: stage(1),
                width: 1920,
                height: 1080,
                regions: (0..regions)
                    .map(|_| RegionOutput {
                        blend: [0; 4],
                        blend_auto: false,
                        route: route(1),
                        x: 0,
                        y: 0,
                        width: 1920,
                        height: 1080,
                        grid: None,
                        warp: Some(warp.clone()),
                    })
                    .collect(),
                keep_black: true,
                stack: 0,
                monitor: None,
                monitor_layout: None,
            }],
            routes: vec![route_out(1, None)],
        }
    }

    /// VID-08: a region's warp crosses the link as its route draws it (the nodes for Perspective
    /// and Linear, every point for Bézier) and reads back as the same warp; one of the wrong
    /// shape still reads (the stage host draws that region unwarped).
    #[test]
    fn a_regions_warp_crosses_the_link() {
        let mut warp = Warp::identity(2, 4);
        warp.points[3] = [500_000, 100_000];
        warp.straighten();
        for kind in [WarpKind::Perspective, WarpKind::Linear, WarpKind::Bezier] {
            let link = RegionWarp::of(&warp, kind);
            assert_eq!(link.warp(), Ok(warp.clone()), "{kind:?}");
        }
        assert_eq!(RegionWarp::of(&warp, WarpKind::Linear).points.len(), 3 * 5);
        let damaged = RegionWarp {
            columns: 3,
            ..RegionWarp::of(&warp, WarpKind::Linear)
        };
        let line = encode(&warped_set(damaged, 1)).unwrap();
        assert!(decode_to_stage(line.as_bytes()).is_ok());
    }

    /// VID-08: more warp points than the link carries refuse the line. Apart from the round
    /// trip above because the size alone is too slow under Miri (see `MIRI_SKIP` in the
    /// Makefile).
    #[test]
    fn too_many_warp_points_are_refused() {
        let huge = RegionWarp {
            kind: WarpKind::Bezier,
            columns: 1,
            rows: 1,
            points: vec![[0, 0]; MAX_LINK_WARP_POINTS / 2 + 1],
        };
        let line = encode(&warped_set(huge, 2)).unwrap();
        assert!(matches!(
            decode_to_stage(line.as_bytes()),
            Err(LinkError::Invalid("too many warp points"))
        ));
    }

    /// VID-08: a `stages` set carries at most `MAX_LINK_WARPED_REGIONS` warped regions, however
    /// few points each has; one more refuses the line.
    #[test]
    fn more_warped_regions_than_the_link_carries_are_refused() {
        let mut pin = Warp::identity(1, 1);
        pin.points[3] = [800_000, 150_000];
        pin.straighten();
        let set = |warped: usize| ToStage::Stages {
            stages: (0..warped.div_ceil(MAX_REGIONS))
                .map(|s| StageOutput {
                    id: stage(s as u128 + 1),
                    width: 1920,
                    height: 1080,
                    regions: (0..MAX_REGIONS.min(warped - s * MAX_REGIONS))
                        .map(|_| RegionOutput {
                            route: route(1),
                            x: 0,
                            y: 0,
                            width: 1920,
                            height: 1080,
                            grid: None,
                            warp: Some(RegionWarp::of(&pin, WarpKind::Perspective)),
                            blend: [0; 4],
                            blend_auto: false,
                        })
                        .collect(),
                    keep_black: true,
                    stack: 0,
                    monitor: None,
                    monitor_layout: None,
                    blend_gamma: default_gamma_millis(),
                    mask: None,
                })
                .collect(),
            routes: vec![route_out(1, None)],
        };
        let line = encode(&set(MAX_LINK_WARPED_REGIONS)).unwrap();
        assert!(decode_to_stage(line.as_bytes()).is_ok());
        let line = encode(&set(MAX_LINK_WARPED_REGIONS + 1)).unwrap();
        assert!(matches!(
            decode_to_stage(line.as_bytes()),
            Err(LinkError::Invalid("too many warped regions"))
        ));
    }

    /// A picture value's ramp (VID-05) reads back; one with an end outside the value's range,
    /// or not a number, is refused.
    #[test]
    fn a_picture_ramp_reads_back_and_one_out_of_range_is_refused() {
        let ramp = |param, from, to| ToStage::Ramp {
            picture: 3,
            param,
            ramp: PictureRamp {
                from,
                to,
                at: 48_000,
                frames: 144_000,
                curve: crate::FadeCurve::SCurve.into(),
                turn: None,
                path: None,
            },
        };
        let good = ramp(PictureParam::TranslationX, -300.5, 1200.0);
        let line = encode(&good).unwrap();
        assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), good);
        // A turn reads back with its rotation ramp.
        let mut turned = ramp(PictureParam::Rotation, 0.0, 150.0);
        if let ToStage::Ramp { ramp, .. } = &mut turned {
            ramp.turn = Some(crate::Turn {
                base: crate::Orientation::about_axis(crate::Axis::X, 20.0),
                axis: [0.0, 1.0, 0.0],
            });
        }
        let line = encode(&turned).unwrap();
        assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), turned);
        let mut bad_turn = turned.clone();
        if let ToStage::Ramp { ramp, .. } = &mut bad_turn {
            ramp.turn = Some(crate::Turn {
                base: crate::Orientation::UPRIGHT,
                axis: [0.0, 2.0, 0.0],
            });
        }
        // A path reads back with its ramp; one that does not hold together is refused.
        let mut along = ramp(PictureParam::TranslationX, 0.0, 300.0);
        if let ToStage::Ramp { ramp, .. } = &mut along {
            ramp.path = Some(crate::PathRamp::new(
                vec![[0.0, 0.0], [300.0, 0.0], [300.0, 100.0]],
                true,
                false,
                0,
                48_000,
                0.0,
                0.25,
            ));
        }
        let line = encode(&along).unwrap();
        assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), along);
        let mut bad_path = along.clone();
        if let ToStage::Ramp { ramp, .. } = &mut bad_path {
            ramp.path = Some(crate::PathRamp::new(
                vec![[0.0, 0.0]],
                false,
                false,
                0,
                48_000,
                0.0,
                0.0,
            ));
        }
        for bad in [
            bad_path,
            ramp(PictureParam::Opacity, 1.0, 1.01),
            ramp(PictureParam::Rotation, 100_001.0, 0.0),
            ramp(PictureParam::ScaleY, 1.0, -101.0),
            bad_turn,
        ] {
            let line = serde_json::to_string(&bad).unwrap();
            assert!(matches!(
                decode_to_stage(line.as_bytes()),
                Err(LinkError::Invalid(_))
            ));
        }
        for line in [
            r#"{"type":"ramp","picture":1,"param":"opacity","ramp":{"from":1,"to":null,"at":0,"frames":0,"curve":"linear"}}"#,
            r#"{"type":"ramp","picture":1,"param":"crop","ramp":{"from":1,"to":1,"at":0,"frames":0,"curve":"linear"}}"#,
            r#"{"type":"ramp","picture":1,"param":"opacity","ramp":{"from":1,"to":1,"at":-1,"frames":0,"curve":"linear"}}"#,
            r#"{"type":"ramp","picture":1,"param":"scale_x","ramp":{"from":1e999,"to":1,"at":0,"frames":0,"curve":"linear"}}"#,
        ] {
            assert!(decode_to_stage(line.as_bytes()).is_err(), "{line}");
        }
    }

    /// A playlist's crossfade of a picture reads back, its curves too; one past nothing or full, or
    /// with what only a Fade's ramp has, is refused.
    #[test]
    fn a_pictures_crossfade_reads_back_and_one_out_of_range_is_refused() {
        let point = crate::CurvePoint { t: 0.4, v: 0.7 };
        let curve = crate::FadeCueCurve {
            rising: crate::CurveShape {
                kind: crate::CurveType::Custom,
                points: vec![point],
                ..Default::default()
            },
            ..Default::default()
        };
        let good = PictureRamp {
            from: 0.0,
            frames: 144_000,
            curve: crate::RampCurve::of_fade(&curve, crate::AudioDomain::Linear, -60.0),
            ..PictureRamp::held(1.0, 48_000)
        };
        let cross = |rise: &PictureRamp, fall: PictureRamp| ToStage::Cross {
            picture: 3,
            at: 50_000,
            rise: Box::new(rise.clone()),
            fall: Box::new(fall),
        };
        let whole = cross(&good, PictureRamp::held(0.25, 0));
        let line = encode(&whole).unwrap();
        assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), whole);
        let turn = Some(crate::Turn {
            base: crate::Orientation::UPRIGHT,
            axis: [0.0, 1.0, 0.0],
        });
        let path = crate::PathRamp::new(vec![[0.0; 2], [1.0; 2]], false, false, 0, 9, 0.0, 0.0);
        let held = PictureRamp::held(1.0, 0);
        for bad in [
            PictureRamp::held(1.01, 0),
            PictureRamp::held(-0.01, 0),
            PictureRamp {
                turn,
                ..held.clone()
            },
            PictureRamp {
                path: Some(path),
                ..held.clone()
            },
        ] {
            for bad in [cross(&good, bad.clone()), cross(&bad, held.clone())] {
                let line = serde_json::to_string(&bad).unwrap();
                assert!(matches!(
                    decode_to_stage(line.as_bytes()),
                    Err(LinkError::Invalid("bad crossfade"))
                ));
            }
        }
    }

    /// Geometry out of range is refused on the link as everywhere else (VID-04).
    #[test]
    fn picture_geometry_out_of_range_is_refused() {
        let bad = |geometry| ToStage::Geometry {
            look: Default::default(),
            picture: 1,
            geometry,
        };
        for geometry in [
            VideoGeometry {
                opacity: 1.5,
                ..VideoGeometry::default()
            },
            VideoGeometry {
                layer: 1001,
                ..VideoGeometry::default()
            },
            VideoGeometry {
                scale: crate::Pair { x: 1e6, y: 1.0 },
                ..VideoGeometry::default()
            },
        ] {
            let line = serde_json::to_string(&bad(geometry)).unwrap();
            assert!(matches!(
                decode_to_stage(line.as_bytes()),
                Err(LinkError::Invalid(_))
            ));
        }
        let load = concat!(
            r#"{"type":"load","picture":1,"stage":"00000000-0000-0000-0000-000000000001","#,
            r#""file":"/a.mov","still":false,"offset":0,"geometry":{"opacity":-1}}"#
        );
        assert!(matches!(
            decode_to_stage(load.as_bytes()),
            Err(LinkError::Invalid(_))
        ));
    }

    /// A play with a plan and fades reads back; one out of the link's limits is refused (VID-07),
    /// and the largest plan fits one line.
    #[test]
    fn a_picture_plan_reads_back_and_one_out_of_range_is_refused() {
        let fade = crate::FadeSpec {
            duration: 0.5,
            curve: crate::FadeCurve::SCurve,
        };
        let play = |plan: Vec<PlanPass>, action: f64, end: Option<f64>| ToStage::Play {
            picture: 2,
            at: 480,
            place: (480, 0),
            offset: 1.0,
            action,
            plan,
            into: action,
            fades: PictureFades {
                fade_in: fade,
                fade_out: fade,
                end,
                file: None,
            },
            paced: false,
            glide: None,
        };
        let pass = |from, length, plays| PlanPass {
            from,
            length,
            plays,
            speed: 1.0,
        };
        let good = play(vec![pass(1.0, 2.0, 0), pass(3.0, 1.0, 1)], 0.25, None);
        let line = encode(&good).unwrap();
        assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), good);
        let pause = ToStage::Pause {
            picture: 2,
            at: 9,
            offset: 1.5,
            action: 3.0,
        };
        assert_eq!(
            decode_to_stage(encode(&pause).unwrap().as_bytes()).unwrap(),
            pause
        );
        let largest = play(
            vec![pass(crate::MAX_TIME / 3.0, 1.0 / 3.0, u32::MAX); crate::MAX_PLAN_PASSES],
            crate::MAX_TIME / 7.0,
            Some(crate::MAX_TIME / 9.0),
        );
        let line = encode(&largest).unwrap();
        assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), largest);
        // A movie's fades in its file read back; ones outside the file's limits are refused.
        let in_file = |from| {
            let mut p = play(vec![pass(0.0, 4.0, 1)], 1.0, Some(4.0));
            if let ToStage::Play { fades, .. } = &mut p {
                fades.file = Some(crate::FileFades { from, to: 4.0 });
            }
            p
        };
        let good = in_file(0.5);
        assert_eq!(
            decode_to_stage(encode(&good).unwrap().as_bytes()).unwrap(),
            good
        );
        // A Fade cue's rate glide reads back; one out of range is refused.
        let glided = |lasts| {
            let mut p = play(vec![pass(0.0, 4.0, 1)], 1.0, Some(4.0));
            if let ToStage::Play { glide, .. } = &mut p {
                *glide = Some(crate::Glide {
                    own: 1.0,
                    plan: 1.0,
                    from: 1.0,
                    to: 2.0,
                    lasts,
                    curve: crate::fade_curve::RampCurve::LINEAR,
                });
            }
            p
        };
        let good = glided(3.0);
        let line = encode(&good).unwrap();
        assert!(line.contains("\"glide\""), "{line}");
        assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), good);
        assert!(!encode(&in_file(0.5)).unwrap().contains("glide"));
        for bad in [
            play(vec![pass(-1.0, 2.0, 1)], 0.0, None),
            play(vec![pass(0.0, 0.0, 1)], 0.0, None),
            play(vec![pass(0.0, 1.0, 1)], -0.5, None),
            play(vec![pass(0.0, 1.0, 1)], 0.0, Some(1e12)),
            play(
                vec![pass(0.0, 1.0, 1); crate::MAX_PLAN_PASSES + 1],
                0.0,
                None,
            ),
            ToStage::Pause {
                picture: 2,
                at: 9,
                offset: 1.5,
                action: f64::MAX,
            },
            ToStage::Play {
                picture: 2,
                at: 9,
                place: (9, 0),
                offset: 1.5,
                action: 0.0,
                plan: vec![pass(0.0, 1.0, 1)],
                into: -1.0,
                fades: PictureFades::NONE,
                paced: false,
                glide: None,
            },
            in_file(-0.1),
            in_file(1e12),
            glided(-1.0),
            glided(1e12),
        ] {
            let line = encode(&bad).unwrap();
            assert!(
                matches!(decode_to_stage(line.as_bytes()), Err(LinkError::Invalid(_))),
                "{bad:?}"
            );
        }
        // NaN is not JSON: a line carrying one in a plan is unreadable, never accepted.
        let nan = r#"{"type":"play","picture":1,"at":0,"offset":0,"action":0,"into":0,"plan":[{"from":NaN,"length":1,"plays":1}],"fades":{"fade_in":{"duration":0,"curve":"linear"},"fade_out":{"duration":0,"curve":"linear"},"end":null}}"#;
        assert!(decode_to_stage(nan.as_bytes()).is_err());
    }

    #[test]
    fn bad_lines_are_refused_never_panicked_on() {
        let long = vec![b' '; MAX_LINE_BYTES + 1];
        assert!(matches!(
            decode_from_stage(&long),
            Err(LinkError::TooLong { .. })
        ));
        for bad in [
            &b""[..],
            b"not json",
            b"{\"type\":\"nope\"}",
            b"{\"type\":\"pong\"}",
            b"{\"type\":\"pong\",\"seq\":-1}",
            b"[1,2,3]",
            b"\xff\xfe",
        ] {
            assert!(
                matches!(decode_from_stage(bad), Err(LinkError::Unreadable(_))),
                "{bad:?}"
            );
            assert!(decode_to_stage(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn values_outside_the_limits_are_refused() {
        let display = |id: &str, name: &str, w: u32| {
            format!(
                r#"{{"type":"displays","displays":[{{"id":"{id}","name":"{name}","width":{w},"height":1080}}]}}"#
            )
        };
        assert!(decode_from_stage(display("D", "N", 1920).as_bytes()).is_ok());
        // A refresh rate is optional (0: unknown) and at most MAX_DISPLAY_FPS.
        let with_fps = |fps: u32| {
            format!(
                r#"{{"type":"displays","displays":[{{"id":"D","name":"N","width":1,"height":1,"fps":{fps}}}]}}"#
            )
        };
        assert!(decode_from_stage(with_fps(MAX_DISPLAY_FPS).as_bytes()).is_ok());
        assert_eq!(
            decode_from_stage(with_fps(MAX_DISPLAY_FPS + 1).as_bytes()),
            Err(LinkError::Invalid("display refresh rate out of range"))
        );
        for bad in [
            display("", "N", 1920),
            display("D", "", 1920),
            display("D", "N", 0),
            display("D", "N", 16_385),
            display("D\\u0007", "N", 1920),
            display(&"x".repeat(MAX_TEXT_BYTES + 1), "N", 1920),
        ] {
            assert!(
                matches!(
                    decode_from_stage(bad.as_bytes()),
                    Err(LinkError::Invalid(_))
                ),
                "{bad}"
            );
        }
        let many: Vec<Display> = (0..=MAX_DISPLAYS)
            .map(|i| Display {
                id: format!("D{i}"),
                name: "N".into(),
                width: 1,
                height: 1,
                fps: 0,
                main: false,
            })
            .collect();
        let line = encode(&FromStage::Displays { displays: many }).unwrap();
        assert_eq!(
            decode_from_stage(line.as_bytes()),
            Err(LinkError::Invalid("too many displays"))
        );
        let big = ToStage::Stages {
            stages: vec![StageOutput {
                blend_gamma: default_gamma_millis(),
                mask: None,
                id: stage(1),
                width: 0,
                height: 1080,
                regions: Vec::new(),
                keep_black: true,
                stack: 0,
                monitor: None,
                monitor_layout: None,
            }],
            routes: Vec::new(),
        };
        let line = encode(&big).unwrap();
        assert_eq!(
            decode_to_stage(line.as_bytes()),
            Err(LinkError::Invalid("stage size out of range"))
        );
        for title in ["", "a\u{7}b", &"t".repeat(MAX_TEXT_BYTES + 1)] {
            let titled = ToStage::Stages {
                stages: vec![StageOutput {
                    blend_gamma: default_gamma_millis(),
                    mask: None,
                    id: stage(1),
                    width: 1920,
                    height: 1080,
                    regions: Vec::new(),
                    keep_black: false,
                    stack: 0,
                    monitor: Some(title.to_owned()),
                    monitor_layout: None,
                }],
                routes: Vec::new(),
            };
            let line = encode(&titled).unwrap();
            assert_eq!(
                decode_to_stage(line.as_bytes()),
                Err(LinkError::Invalid("bad monitor title")),
                "{title:?}"
            );
        }
        let log = r#"{"type":"log","level":"warn","message":"a\u0000b"}"#;
        assert!(decode_from_stage(log.as_bytes()).is_err());
    }

    /// A monitor's remembered layout reads back, and one out of range is refused on every
    /// path it can arrive by (the stage set, the test-support move), never reaching a window.
    #[test]
    fn a_monitor_layout_is_checked_where_it_is_read() {
        let layout = |width: u32, x: i32| MonitorLayout {
            float: true,
            x,
            y: -40,
            width,
            height: 360,
        };
        let set = |l: MonitorLayout| ToStage::Stages {
            stages: vec![StageOutput {
                blend_gamma: default_gamma_millis(),
                mask: None,
                id: stage(1),
                width: 1920,
                height: 1080,
                regions: Vec::new(),
                keep_black: false,
                stack: 0,
                monitor: Some("Stage 1".into()),
                monitor_layout: Some(l),
            }],
            routes: Vec::new(),
        };
        let good = set(layout(640, -1200));
        assert_eq!(
            decode_to_stage(encode(&good).unwrap().as_bytes()).unwrap(),
            good
        );
        for bad in [
            layout(0, 0),
            layout(MAX_MONITOR_SIDE + 1, 0),
            layout(640, MAX_MONITOR_COORD + 1),
            layout(640, i32::MIN),
        ] {
            assert_eq!(
                decode_to_stage(encode(&set(bad)).unwrap().as_bytes()),
                Err(LinkError::Invalid("monitor layout out of range")),
                "{bad:?}"
            );
        }
        // The stage host's own report is held to the same range.
        let said = |l: MonitorLayout| FromStage::MonitorLayout {
            stage: stage(1),
            layout: l,
        };
        let line = encode(&said(layout(640, 5))).unwrap();
        assert_eq!(
            decode_from_stage(line.as_bytes()).unwrap(),
            said(layout(640, 5))
        );
        let line = encode(&said(layout(0, 5))).unwrap();
        assert!(decode_from_stage(line.as_bytes()).is_err());
        #[cfg(feature = "test-support")]
        {
            let frame = |width: u32| ToStage::MonitorUi {
                stage: stage(1),
                window: 0,
                action: MonitorUi::Frame {
                    x: 10,
                    y: 10,
                    width,
                    height: 90,
                },
            };
            let line = encode(&frame(640)).unwrap();
            assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), frame(640));
            assert!(decode_to_stage(encode(&frame(0)).unwrap().as_bytes()).is_err());
        }
    }

    /// Routes and regions are checked as they are read: sizes, rotations, display ids, region
    /// bounds and counts, a region on a route the set lacks, a route twice.
    #[test]
    fn routes_and_regions_out_of_range_are_refused() {
        let set = |regions: Vec<RegionOutput>, routes: Vec<RouteOutput>| ToStage::Stages {
            stages: vec![StageOutput {
                blend_gamma: default_gamma_millis(),
                mask: None,
                id: stage(1),
                width: 1920,
                height: 1080,
                regions,
                keep_black: true,
                stack: 0,
                monitor: None,
                monitor_layout: None,
            }],
            routes,
        };
        let refused = |m: ToStage| {
            let line = encode(&m).unwrap();
            decode_to_stage(line.as_bytes())
        };
        assert!(refused(set(vec![region_out(1, 0, 1920)], vec![route_out(1, None)])).is_ok());
        let cases = [
            (
                set(
                    vec![],
                    vec![RouteOutput {
                        width: 0,
                        ..route_out(1, None)
                    }],
                ),
                "output route size out of range",
            ),
            (
                set(
                    vec![],
                    vec![RouteOutput {
                        height: crate::MAX_ROUTE_PIXELS + 1,
                        ..route_out(1, None)
                    }],
                ),
                "output route size out of range",
            ),
            (
                set(
                    vec![],
                    vec![RouteOutput {
                        rotation: 45,
                        ..route_out(1, None)
                    }],
                ),
                "output route rotation out of range",
            ),
            (
                set(vec![], vec![route_out(1, Some("D\u{7}"))]),
                "bad display id",
            ),
            (
                set(vec![], vec![route_out(1, None), route_out(1, None)]),
                "an output route twice",
            ),
            (
                set(
                    vec![],
                    vec![RouteOutput {
                        guide: Some(RouteGuide {
                            name: "Out\u{7}".into(),
                            colour: crate::GuideColour([0, 200, 255]),
                        }),
                        ..route_out(1, None)
                    }],
                ),
                "bad guide name",
            ),
            (
                set(
                    vec![],
                    vec![RouteOutput {
                        partial: Some(crate::Partial {
                            columns: 2,
                            rows: 1,
                            index: 2,
                        }),
                        ..route_out(1, Some("D"))
                    }],
                ),
                "bad part of a display",
            ),
            (
                set(
                    vec![],
                    vec![RouteOutput {
                        partial: Some(crate::Partial {
                            columns: 1,
                            rows: 1,
                            index: 0,
                        }),
                        ..route_out(1, Some("D"))
                    }],
                ),
                "bad part of a display",
            ),
            (
                set(
                    vec![],
                    vec![RouteOutput {
                        guide: Some(RouteGuide {
                            name: String::new(),
                            colour: crate::GuideColour([0, 200, 255]),
                        }),
                        ..route_out(1, None)
                    }],
                ),
                "bad guide name",
            ),
            (
                set(vec![region_out(1, 1, 1920)], vec![route_out(1, None)]),
                "region outside its stage",
            ),
            (
                set(vec![region_out(1, 0, 0)], vec![route_out(1, None)]),
                "region outside its stage",
            ),
            (
                set(vec![region_out(1, u32::MAX, 2)], vec![route_out(1, None)]),
                "region outside its stage",
            ),
            (
                set(vec![region_out(2, 0, 1920)], vec![route_out(1, None)]),
                "region on an output route not sent",
            ),
            (
                set(
                    vec![region_out(1, 0, 1920); MAX_REGIONS + 1],
                    vec![route_out(1, None)],
                ),
                "too many regions",
            ),
            (
                set(
                    vec![],
                    (0..=MAX_LINK_ROUTES as u128)
                        .map(|n| route_out(n, None))
                        .collect(),
                ),
                "too many output routes",
            ),
        ];
        for (message, why) in cases {
            assert_eq!(refused(message), Err(LinkError::Invalid(why)), "{why}");
        }
        let status = r#"{"type":"route_status","route":"00000000-0000-0000-0000-000000000001","state":{"state":"shown","display":"a\u0007"}}"#;
        assert_eq!(
            decode_from_stage(status.as_bytes()),
            Err(LinkError::Invalid("bad display id"))
        );
        let guides = status.replace("shown", "guides_only");
        assert_eq!(
            decode_from_stage(guides.as_bytes()),
            Err(LinkError::Invalid("bad display id"))
        );
    }

    /// Any stage name becomes a title the link takes: control characters go, a long name is cut
    /// on a character boundary, an empty one takes the fallback.
    #[test]
    fn any_name_becomes_a_title_the_link_takes() {
        let ok = |t: &str| text_ok(t);
        assert_eq!(link_text("Stage 1", "Stage"), "Stage 1");
        assert_eq!(link_text("a\tb\nc", "Stage"), "a b c");
        assert_eq!(link_text("  \u{7} ", "Stage"), "Stage");
        let long = "é".repeat(MAX_TEXT_BYTES);
        let cut = link_text(&long, "Stage");
        assert!(ok(&cut) && cut.len() == MAX_TEXT_BYTES, "{}", cut.len());
        assert!(ok(&link_text(
            &format!("{}x", "y".repeat(MAX_TEXT_BYTES)),
            "S"
        )));
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn probes_are_checked_both_ways() {
        let probe = |points: &str| {
            format!(
                r#"{{"type":"probe","stage":"{}","points":{points}}}"#,
                stage(1)
            )
        };
        assert!(decode_to_stage(probe("[[0.5,0.5]]").as_bytes()).is_ok());
        for bad in ["[]", "[[1.5,0.5]]", "[[-0.1,0.5]]"] {
            assert!(decode_to_stage(probe(bad).as_bytes()).is_err(), "{bad}");
        }
        let colours = vec![[0u8; 4]; MAX_PROBE_POINTS + 1];
        let line = encode(&FromStage::Probed {
            stage: stage(1),
            frame: None,
            colours: colours.clone(),
        })
        .unwrap();
        assert!(decode_from_stage(line.as_bytes()).is_err());
        let line = encode(&FromStage::MonitorProbed {
            stage: stage(1),
            frame: None,
            colours,
        })
        .unwrap();
        assert!(decode_from_stage(line.as_bytes()).is_err());
        let monitor = |w: u32, points: Vec<[f32; 2]>| ToStage::ProbeMonitor {
            stage: stage(1),
            width: w,
            height: 300,
            points,
        };
        let good = monitor(400, vec![[0.5, 0.5]]);
        assert_eq!(
            decode_to_stage(encode(&good).unwrap().as_bytes()).unwrap(),
            good
        );
        for bad in [monitor(0, vec![[0.5, 0.5]]), monitor(400, vec![[2.0, 0.5]])] {
            assert!(decode_to_stage(encode(&bad).unwrap().as_bytes()).is_err());
        }
    }

    /// A paced play, a picture's paced position and a lost pace read back; a position out of
    /// range, an empty or control-laden reason are refused.
    #[test]
    fn paced_plays_and_their_reports_read_back_and_bad_ones_are_refused() {
        let play = ToStage::Play {
            picture: 4,
            at: 100,
            place: (100, 0),
            offset: 1.0,
            action: 1.0,
            plan: Vec::new(),
            into: 1.0,
            fades: PictureFades::NONE,
            paced: true,
            glide: None,
        };
        let line = encode(&play).unwrap();
        assert!(line.contains("\"paced\":true"), "{line}");
        assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), play);
        let mut plain = play.clone();
        if let ToStage::Play { paced, .. } = &mut plain {
            *paced = false;
        }
        assert!(!encode(&plain).unwrap().contains("paced"));
        let good = [
            FromStage::Paced {
                picture: 4,
                from: 100,
                at: 480,
                into: 0.25,
            },
            FromStage::PaceLost {
                picture: 4,
                from: 100,
                at: 480,
                into: 0.25,
                reason: "its display was unplugged".into(),
            },
        ];
        for m in good {
            assert_eq!(
                decode_from_stage(encode(&m).unwrap().as_bytes()).unwrap(),
                m
            );
        }
        let bad = [
            FromStage::Paced {
                picture: 4,
                from: 100,
                at: 480,
                into: -1.0,
            },
            FromStage::Paced {
                picture: 4,
                from: 100,
                at: 480,
                into: crate::MAX_TIME * 2.0,
            },
            FromStage::PaceLost {
                picture: 4,
                from: 0,
                at: 0,
                into: 0.0,
                reason: String::new(),
            },
            FromStage::PaceLost {
                picture: 4,
                from: 0,
                at: 0,
                into: 0.0,
                reason: "a\u{7}b".into(),
            },
        ];
        for m in bad {
            assert!(
                decode_from_stage(encode(&m).unwrap().as_bytes()).is_err(),
                "{m:?}"
            );
        }
        for line in [
            r#"{"type":"paced","picture":1,"from":0,"at":2,"into":"x"}"#,
            r#"{"type":"paced","picture":1,"from":0,"at":-2,"into":1.0}"#,
            r#"{"type":"paced","picture":1,"at":2,"into":1.0}"#,
        ] {
            assert!(decode_from_stage(line.as_bytes()).is_err(), "{line}");
        }
    }

    /// Test support: a display clock step reads back; one past the limit is refused.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_display_clock_step_is_bounded() {
        let step = ToStage::AdvanceDisplayClock { refreshes: 60 };
        assert_eq!(
            decode_to_stage(encode(&step).unwrap().as_bytes()).unwrap(),
            step
        );
        let far = ToStage::AdvanceDisplayClock {
            refreshes: MAX_DISPLAY_REFRESHES + 1,
        };
        assert!(decode_to_stage(encode(&far).unwrap().as_bytes()).is_err());
    }

    /// Test support: a media clock step reads back; one over a day is refused.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_media_clock_step_is_bounded() {
        let step = ToStage::AdvanceMediaClock { ms: 500 };
        assert_eq!(
            decode_to_stage(encode(&step).unwrap().as_bytes()).unwrap(),
            step
        );
        let far = ToStage::AdvanceMediaClock { ms: 86_400_001 };
        assert!(decode_to_stage(encode(&far).unwrap().as_bytes()).is_err());
    }

    /// A picture's blend mode and effects cross the link; numbers out of range are clamped, and
    /// anything else the engine would not send is refused (VID-10).
    #[test]
    fn blend_modes_and_effects_cross_the_link_and_bad_ones_are_refused() {
        let id = "00000000-0000-0000-0000-000000000001";
        let effect = |kind: &str| format!(r#"{{"id":"{id}","on":false,"kind":"{kind}"}}"#);
        let geometry = serde_json::to_string(&VideoGeometry::default()).unwrap();
        let line = |look: &str| {
            format!(r#"{{"type":"geometry","picture":1,"geometry":{geometry},"look":{look}}}"#)
        };
        let look = |mode: &str, effects: &str| {
            line(&format!(
                r#"{{"blend_mode":"{mode}","picture_effects":[{effects}]}}"#
            ))
        };
        let good = look("hard_mix", &effect("key"));
        let read = decode_to_stage(good.as_bytes()).unwrap();
        let ToStage::Geometry { look: sent, .. } = &read else {
            panic!("{read:?}");
        };
        assert_eq!(sent.blend_mode, BlendMode::HardMix);
        assert_eq!(sent.picture_effects.len(), 1);
        assert_eq!(
            decode_to_stage(encode(&read).unwrap().as_bytes()).unwrap(),
            read
        );

        let far = format!(r#"{{"id":"{id}","kind":"gamma","params":{{"power":1e9}}}}"#);
        let read = decode_to_stage(look("add", &far).as_bytes()).unwrap();
        let ToStage::Geometry { look: sent, .. } = &read else {
            panic!("{read:?}");
        };
        assert_eq!(
            sent.picture_effects[0].param("power"),
            Some(crate::effects::ParamValue::Number(10.0))
        );

        let worded = |kind: &str, params: &str| {
            format!(r#"{{"id":"{id}","kind":"{kind}","params":{params}}}"#)
        };
        let nine: Vec<String> = (1..=9)
            .map(|n| effect("key").replace("000000000001", &format!("{n:012}")))
            .collect();
        for bad in [
            look("glow", ""),
            look("add", &effect("eq")),
            look("add", &effect("kaleidoscope")),
            look("add", &format!("{0},{0}", effect("key"))),
            look("add", &nine.join(",")),
            look("add", &worded("colour", r#"{"brightness":"loud"}"#)),
            look("add", &worded("invert", r#"{"min":true}"#)),
            look("add", &worded("tint", r#"{"mode":"sepia"}"#)),
        ] {
            assert!(decode_to_stage(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    /// An effect's ramp names a number of its kind, between values it may hold; the stage host's
    /// `effects_status` reads back.
    #[test]
    fn effect_ramps_and_effects_status_are_bounded() {
        let ramp = |kind, param: &str, to| ToStage::EffectRamp {
            picture: 1,
            effect: EffectId(uuid::Uuid::from_u128(1)),
            kind,
            param: param.into(),
            ramp: PictureRamp {
                to,
                ..PictureRamp::held(0.0, 5)
            },
        };
        let read = |m: &ToStage| decode_to_stage(encode(m).unwrap().as_bytes());
        let good = ramp(EffectKind::Colour, "hue", -180.0);
        assert_eq!(read(&good).unwrap(), good);
        // Out of range is clamped, so a Fade's move is not lost; what is no number is refused.
        let far = ramp(EffectKind::Colour, "hue", 181.0);
        assert_eq!(read(&far).unwrap(), ramp(EffectKind::Colour, "hue", 180.0));
        let worded = encode(&good).unwrap().replace("-180.0", "\"far\"");
        assert!(decode_to_stage(worded.as_bytes()).is_err(), "{worded}");
        for bad in [
            ramp(EffectKind::Colour, "stops", 0.0),
            ramp(EffectKind::Tint, "mode", 1.0),
            ramp(EffectKind::Reverb, "mix", 1.0),
        ] {
            assert!(read(&bad).is_err(), "{bad:?}");
        }
        let status = FromStage::EffectsStatus {
            picture: Some(1),
            state: EffectsState::Unavailable,
            reason: Some("no memory".into()),
        };
        let line = encode(&status).unwrap();
        assert_eq!(decode_from_stage(line.as_bytes()).unwrap(), status);
        let long = line.replace("no memory", &"x".repeat(MAX_TEXT_BYTES + 1));
        assert!(decode_from_stage(long.as_bytes()).is_err());
        let overload = |picture| FromStage::EffectsStatus {
            picture,
            state: EffectsState::Overloaded,
            reason: None,
        };
        let read = |m: &FromStage| decode_from_stage(encode(m).unwrap().as_bytes());
        assert_eq!(read(&overload(Some(1))).unwrap(), overload(Some(1)));
        assert!(read(&overload(None)).is_err(), "always of one picture");
    }

    /// `hello` has blend modes and effects on unless it says otherwise, and says nothing when on.
    #[test]
    fn hello_starts_a_stage_host_with_effects_unless_it_says_not() {
        let hello = |effects| ToStage::Hello {
            version: LINK_VERSION,
            effects,
        };
        for effects in [true, false] {
            let line = encode(&hello(effects)).unwrap();
            assert_eq!(line.contains("effects"), !effects, "{line}");
            assert_eq!(decode_to_stage(line.as_bytes()).unwrap(), hello(effects));
        }
    }

    /// A stage host that says nothing of effects in its `hello` draws none.
    #[test]
    fn a_stage_host_draws_effects_only_if_its_hello_says_so() {
        let line = br#"{"type":"hello","version":26,"pid":1,"video":true}"#;
        assert!(matches!(
            decode_from_stage(line),
            Ok(FromStage::Hello { effects: false, .. })
        ));
    }
}
