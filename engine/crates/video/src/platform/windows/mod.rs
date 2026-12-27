// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows: output windows drawn with Direct3D 11.
//!
//! The process has no taskbar button and its windows are never activated, so it never keeps
//! the keys; if anything gives them to it, it hands them to the openLab app at once
//! (`operator`). A stage's window (`output`) covers its display's whole area over everything; on the
//! main display (the operator's, a laptop's only one) it stands back under every app's windows
//! while the app has a question up or the engine has gone silent, so the operator can see the
//! app. Exclusive full screen is never used: it takes the keys, and is lost with them.
//!
//! The windows and the drawing live on the main thread, with the [`Host`]. A reader thread
//! decodes the engine's lines and leaves each for the main loop. Every picture's file is opened
//! and decoded on a thread of its own (`media`): the main thread only uploads finished frames
//! and draws, so it always answers the engine. When the engine's pipe closes the process ends,
//! so it never outlives the engine.
//!
//! A graphics card that is lost (its driver restarted or was updated, or the card was taken
//! away) is replaced at the next draw (`Win::revive`): everything drawn with it is made again,
//! and every picture is read again where it is.

mod chain;
mod displays;
mod gpu;
mod media;
mod monitor;
mod operator;
mod output;
mod probe;
mod refresh;
mod still;
mod stream;
#[cfg(feature = "test-support")]
pub mod testmedia;
mod text;

use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use openlab_core::stage_link::{
    Display, FromStage, Line, LinkLevel, TextPicture, ToStage, read_line,
};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentThread, IDLE_PRIORITY_CLASS, SetEvent,
    SetPriorityClass, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, TerminateProcess,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT, TranslateMessage,
};

use self::displays::Found;
pub use self::gpu::Gpu;
use self::monitor::{Monitor, Monitors, frame_of};
use self::output::Output;
use crate::host::{
    EffectsEvent, Flow, Guide, Host, Layer, MonitorEvent, MonitorKey, MonitorOpen, PictureEvent,
    Platform, Presented, Refresh, write_all,
};
use crate::load::{CardTimes, target_key};
use crate::monitor_layout::Frame;
use crate::platform::first_frame;
#[cfg(feature = "test-support")]
use crate::platform::offscreen::{Offscreen, menu_bar_marked, offscreen_options, virtual_displays};
use crate::platform::pacing::{FRAME_EVERY, frame_due};
use crate::platform::paint::OnShow;
use crate::platform::pictures::{self, Shown};

#[cfg(test)]
pub use gpu::{Device, Texture};
#[cfg(test)]
pub use media::Movie as Reads;
#[cfg(test)]
pub use text::{label, missing_fonts, render};
/// The kind of test movie the shared tests play (a Windows with no media playback, a bare
/// server without its feature, fails them: the tests' runners have it).
#[cfg(test)]
pub const MOVIE_KIND: &str = "h264";

/// COM is ready in this process, for every thread that uses it and for as long as it runs.
pub fn com() -> Result<(), String> {
    static READY: OnceLock<Result<(), String>> = OnceLock::new();
    READY
        .get_or_init(|| {
            // SAFETY: a plain call; what it counts up is never counted down.
            unsafe { CoIncrementMTAUsage() }
                .map(|_| ())
                .map_err(|e| format!("Windows' components did not start ({e})"))
        })
        .clone()
}

/// Has everything else go first, on the processor and on the disk: this process makes a picture
/// that nobody in the show waits for. Refused, it goes on as it is. The process as a whole is
/// not put in the system's background mode: that also keeps its memory so small that a large
/// still would be read from the paging file over and over.
fn give_way() {
    // SAFETY: plain calls about this process and this thread, whose handles need no closing.
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}

pub fn run(args: Vec<String>) -> ExitCode {
    match args.as_slice() {
        [] => windowed(),
        [flag, path] if flag == "--probe" => {
            super::print_probe(&probe::probe(std::path::Path::new(path)))
        }
        [flag, kind, path, side @ ..] if flag == "--frame" => {
            // Made for another computer. Without a side it is this one's own app that waits for it.
            if !side.is_empty() {
                give_way();
            }
            first_frame::write::<media::Movie>(kind, path, side, end_now)
        }
        #[cfg(feature = "test-support")]
        [flag, rest @ ..] if flag == "--make-test-media" => match testmedia::make(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(why) => {
                // Test support: the test that ran it shows this when the file is not made.
                use std::io::Write;
                let _ = writeln!(std::io::stderr().lock(), "{why}");
                ExitCode::FAILURE
            }
        },
        #[cfg(feature = "test-support")]
        [flag, path] if flag == "--test-decoder" => {
            use std::io::Write;
            match testmedia::uses_hardware_decoder(path) {
                Ok(hardware) => {
                    let said = if hardware { "hardware" } else { "software" };
                    let _ = writeln!(std::io::stdout().lock(), "{said}");
                    ExitCode::SUCCESS
                }
                Err(why) => {
                    let _ = writeln!(std::io::stderr().lock(), "{why}");
                    ExitCode::FAILURE
                }
            }
        }
        #[cfg(feature = "test-support")]
        [flag, list, options @ ..] if flag == "--virtual-displays" => {
            let (list, starred) = menu_bar_marked(list);
            match (virtual_displays(&list), offscreen_options(options)) {
                (Some(displays), Some(mut options)) => {
                    options.menu_bar = options.menu_bar.or(starred);
                    if options.hand_clock {
                        pictures::fault::use_hand_clock();
                    }
                    offscreen(displays, options)
                }
                _ => ExitCode::from(super::USAGE_EXIT),
            }
        }
        _ => ExitCode::from(super::USAGE_EXIT),
    }
}

/// A Video or Text cue's picture.
type Picture = pictures::Picture<gpu::Device>;

/// A picture, and what it is made from again once the graphics card it was drawn with is gone.
struct Held {
    picture: Picture,
    from: From,
}

impl pictures::Holds<gpu::Device> for Held {
    fn picture(&mut self) -> &mut Picture {
        &mut self.picture
    }
}

enum From {
    File { file: String, still: bool },
    Text(Box<TextPicture>),
}

/// How long a display may have no room for a frame before the host is told it is skipping.
const ROOM_WITHIN: Duration = Duration::from_millis(100);

/// How often a lost graphics card is looked for again while there is none.
const REVIVE_EVERY: Duration = Duration::from_secs(1);

/// The Windows platform: the graphics card, and the output windows (none when offscreen).
pub struct Win {
    gpu: Result<Gpu, String>,
    /// What draws effects and blend modes is wanted (`Platform::build_effects`).
    effects: bool,
    /// When the graphics card was last replaced, or looked for.
    revived_at: Option<Instant>,
    windows: Option<Windows>,
    /// Video cues' pictures, by the engine's id.
    media: HashMap<u64, Held>,
    /// What became of pictures that failed while drawn, not yet reported.
    failed: Vec<PictureEvent>,
    /// Test support: the limits on the open and frames of a file a fault switch names
    /// (`limits_of`).
    #[cfg(feature = "test-support")]
    fault_limits: pictures::Limits,
    /// Test support: the limits on every other file's open and frames (`limits_of`).
    #[cfg(feature = "test-support")]
    good_limits: pictures::Limits,
    /// The displays last read.
    found: Vec<Found>,
    /// The display whose window stands back under the app's windows (`Platform::stand_back`).
    standing_back: Option<String>,
    /// Each display's own clock, for pictures on the video clock.
    clocks: refresh::DisplayClocks,
    /// When a display's refresh last asked for a frame.
    refreshed_at: Option<Instant>,
    /// Test support: the virtual displays' refreshes so far, which only the test moves on
    /// (`--display-clock-by-hand`); `None`: the virtual displays keep to the engine's clock.
    #[cfg(feature = "test-support")]
    hand_refreshes: Option<u64>,
    /// Test support: displays that stand in for real ones, drawn offscreen only.
    #[cfg(feature = "test-support")]
    virtual_displays: Option<Vec<Display>>,
    /// Test support: the virtual display that stands for the main one
    /// (`--menu-bar-display`).
    #[cfg(feature = "test-support")]
    virtual_menu_bar: Option<String>,
    /// Test support: the next look at the graphics card finds it lost.
    #[cfg(test)]
    pretend_lost: bool,
}

#[derive(Default)]
struct Windows {
    /// One window per display with stages shown on it, by display id.
    open: HashMap<String, Output>,
    /// Where the monitor windows live, once there was one.
    monitors: Option<Monitors>,
    /// The monitor windows open.
    shown: HashMap<MonitorKey, Monitor>,
    /// Displays and computer are kept from sleeping.
    awake: bool,
}

impl Windows {
    /// While a stage covers a display, neither the displays nor the computer go to sleep and no
    /// screen saver comes up: nobody touches this computer's keys for a whole act.
    fn keep_awake(&mut self) {
        let wanted = !self.open.is_empty();
        if self.awake != wanted {
            self.awake = wanted;
            let what = if wanted {
                ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED
            } else {
                ES_CONTINUOUS
            };
            // SAFETY: a plain call for this thread, which lives as long as the process.
            unsafe { SetThreadExecutionState(what) };
        }
    }
}

impl Win {
    fn new(windows: Option<Windows>) -> Self {
        Self {
            gpu: Gpu::new(),
            effects: false,
            revived_at: None,
            windows,
            media: HashMap::new(),
            failed: Vec::new(),
            #[cfg(feature = "test-support")]
            fault_limits: pictures::LIMITS,
            #[cfg(feature = "test-support")]
            good_limits: pictures::LIMITS,
            found: Vec::new(),
            standing_back: None,
            // The display whose refreshes draw the frames asks for each.
            clocks: refresh::DisplayClocks::waking(refreshed),
            refreshed_at: None,
            #[cfg(feature = "test-support")]
            hand_refreshes: None,
            #[cfg(feature = "test-support")]
            virtual_displays: None,
            #[cfg(feature = "test-support")]
            virtual_menu_bar: None,
            #[cfg(test)]
            pretend_lost: false,
        }
    }

    /// The limits on `file`'s open and frames: the fault limits for a file a fault switch
    /// names, the good ones for every other.
    #[cfg(feature = "test-support")]
    fn limits_of(&self, file: &str) -> pictures::Limits {
        if pictures::fault::named(file) {
            self.fault_limits
        } else {
            self.good_limits
        }
    }

    /// The limits on a file's open and frames: the shipped ones.
    #[cfg(not(feature = "test-support"))]
    fn limits_of(&self, _file: &str) -> pictures::Limits {
        pictures::LIMITS
    }

    /// Whether the graphics card is gone, or there was none to start with.
    fn lost(&mut self) -> bool {
        #[cfg(test)]
        if std::mem::take(&mut self.pretend_lost) {
            return true;
        }
        self.gpu
            .as_ref()
            .map_or(true, |gpu| gpu.device().lost().is_some())
    }

    /// Replaces a graphics card that is gone (looked for at most every [`REVIVE_EVERY`] while
    /// there is none): the windows draw with the new one from their next frame, and every
    /// picture is read again where it is. The host's record of them stands: each is open.
    fn revive(&mut self) {
        let recently = (self.revived_at).is_some_and(|t| t.elapsed() < REVIVE_EVERY);
        if (recently && self.gpu.is_err()) || !self.lost() {
            return;
        }
        self.revived_at = Some(Instant::now());
        if let Some(windows) = &mut self.windows {
            // A see-through window is bound to the old one for good.
            windows.open.retain(|_, w| !w.overlay);
            for w in windows.open.values_mut() {
                w.forget_chain();
            }
            for m in windows.shown.values_mut() {
                m.forget_chain();
            }
        }
        // The old one goes first: the driver may hold one more back while it lives.
        self.gpu = Err("the graphics card is gone".into());
        self.gpu = Gpu::new();
        let Ok(gpu) = &mut self.gpu else {
            return;
        };
        if self.effects {
            gpu.build_effects();
        }
        let ids: Vec<u64> = self.media.keys().copied().collect();
        for id in ids {
            let Some(held) = self.media.remove(&id) else {
                continue;
            };
            let again = match &held.from {
                From::File { file, still } => Picture::open::<media::Movie>(
                    file,
                    *still,
                    held.picture.place(),
                    self.limits_of(file),
                ),
                From::Text(spec) => text::render(spec).map(|(size, px)| Picture::drawn(size, px)),
            };
            match again {
                Ok(picture) => {
                    let picture = picture.in_place_of(&held.picture);
                    let from = held.from;
                    self.media.insert(id, Held { picture, from });
                }
                Err(why) => self.failed.push(PictureEvent::Failed(id, why)),
            }
        }
    }

    /// Draws on `display`'s window, which is opened, moved or changed for another as needed.
    fn draw_on(
        &mut self,
        display: &Display,
        layers: &[Layer],
        guides: &[Guide],
    ) -> Result<Presented, String> {
        let gpu = self.gpu.as_mut().map_err(|e| e.clone())?;
        let Some(windows) = self.windows.as_mut() else {
            // Offscreen: the stages are drawn only when a probe asks.
            return Ok(Presented::Drawn);
        };
        let area = (self.found.iter())
            .find(|f| f.display.id == display.id)
            .map(|f| f.area)
            .ok_or("the display is not connected")?;
        let size = (display.width, display.height);
        // A window with only guides to draw lies over the operator's windows, whatever they are
        // doing, and lets them (and their clicks) through between the lines: another kind of
        // window, up before the one it replaces goes.
        let overlay = layers.is_empty() && !guides.is_empty();
        let device = gpu.device().clone();
        let mut fresh = None;
        let w = match windows.open.get_mut(&display.id) {
            Some(w) if w.overlay == overlay => w,
            _ => fresh.insert(Output::open(&device, area, size, overlay)?),
        };
        w.fit(area, size)?;
        if w.chain(&device)?.has_room() {
            w.owed = None;
        } else {
            let since = *w.owed.get_or_insert_with(Instant::now);
            // Drawn at the next frame: this display is slower than the one that asks for them.
            return Ok(if since.elapsed() < ROOM_WITHIN {
                Presented::Drawn
            } else {
                Presented::Skipped
            });
        }
        let target = w.chain(&device)?.target()?;
        gpu.painter.draw_on(&display.id);
        let ahead = pictures::FRAME_AHEAD;
        let mut shown = Shown::new(&device, &mut self.media, &mut self.failed, ahead, false);
        let made = gpu.draw(&target, size, layers, guides, overlay, &mut shown);
        match made {
            // Frames still being drawn hold what it needs.
            Err(_) if gpu.painter.may_fit_next() => return Ok(Presented::Skipped),
            made => made?,
        }
        w.chain(&device)?.present(false)?;
        let back = self.standing_back.as_deref() == Some(display.id.as_str()) && !overlay;
        w.show(back);
        if let Some(w) = fresh {
            windows.open.insert(display.id.clone(), w);
        }
        windows.keep_awake();
        Ok(Presented::Drawn)
    }

    /// Every open output window at its level: over everything, or standing back.
    fn keep_levels(&mut self) {
        if let Some(windows) = &mut self.windows {
            for (id, w) in &mut windows.open {
                let back = self.standing_back.as_deref() == Some(id.as_str()) && !w.overlay;
                w.level(back);
            }
        }
    }

    fn draw_monitor(&mut self, key: MonitorKey, layer: &Layer) -> Result<(), String> {
        let gpu = self.gpu.as_mut().map_err(|e| e.clone())?;
        let Some(m) = self.windows.as_mut().and_then(|w| w.shown.get_mut(&key)) else {
            return Ok(());
        };
        let device = gpu.device().clone();
        // No room now, or nobody would see it: a frame skipped, never a monitor closed.
        let Some(chain) = m.chain(&device)? else {
            return Ok(());
        };
        let (target, size) = (chain.target()?, chain.size());
        gpu.painter.draw_on(key);
        // The frame the displays show at the next refresh.
        let ahead = pictures::FRAME_AHEAD;
        let mut shown = Shown::new(&device, &mut self.media, &mut self.failed, ahead, false);
        let made = gpu.draw(
            &target,
            size,
            std::slice::from_ref(layer),
            &[],
            false,
            &mut shown,
        );
        match made {
            Err(_) if gpu.painter.may_fit_next() => return Ok(()),
            made => made?,
        }
        chain.present(true)
    }

    /// A display found no room for its last frame, which is to be drawn yet.
    fn owes(&self) -> bool {
        (self.windows.iter())
            .flat_map(|w| w.open.values())
            .any(|w| w.owed.is_some())
    }
}

impl Platform for Win {
    fn video(&self) -> bool {
        true
    }

    fn displays(&mut self) -> Vec<Display> {
        #[cfg(feature = "test-support")]
        if let Some(v) = &self.virtual_displays {
            return v.clone();
        }
        let was = std::mem::replace(&mut self.found, displays::active());
        // A display gone or changed loses its clock; one is made for it when a picture is next
        // paced by it.
        let same: Vec<&str> = (self.found.iter())
            .filter(|f| was.contains(f))
            .map(|f| f.display.id.as_str())
            .collect();
        self.clocks.keep(&same);
        self.found.iter().map(|f| f.display.clone()).collect()
    }

    fn present(
        &mut self,
        display: &Display,
        layers: &[Layer],
        guides: &[Guide],
    ) -> Result<Presented, String> {
        self.revive();
        match self.draw_on(display, layers, guides) {
            // Drawn again at the next poll, with the card that replaces it.
            Err(_) if self.gpu.is_ok() && self.lost() => Ok(Presented::Skipped),
            drawn => drawn,
        }
    }

    fn close(&mut self, display: &str) {
        if let Some(w) = &mut self.windows {
            w.open.remove(display);
            w.keep_awake();
        }
    }

    fn mask_decoder(&self) -> Option<crate::mask::Decoder> {
        Some(still::mask)
    }

    #[cfg(feature = "test-support")]
    fn probe(
        &mut self,
        size: (u32, u32),
        layers: &[Layer],
        guides: &[Guide],
        points: &[[f32; 2]],
    ) -> Result<Vec<[u8; 4]>, String> {
        self.revive();
        let gpu = self.gpu.as_mut().map_err(|e| e.clone())?;
        let device = gpu.device().clone();
        // Offscreen, a probe shows the frame at the clock exactly: it waits (within the
        // limits) for each picture's decode thread. Never on real displays.
        let mut shown = Shown::new(&device, &mut self.media, &mut self.failed, 0.0, true);
        gpu.probe(size, layers, guides, points, &mut shown)
    }

    #[cfg(feature = "test-support")]
    fn advance_media_clock(&mut self, ms: u64) {
        pictures::fault::advance(ms);
    }

    fn display_clock(&mut self, display: &str) -> Refresh {
        #[cfg(feature = "test-support")]
        if let Some(v) = &self.virtual_displays {
            return super::offscreen::display_clock(v, display, self.hand_refreshes);
        }
        match self.found.iter().find(|f| f.display.id == display) {
            Some(f) => self.clocks.read(f),
            None => Refresh::None,
        }
    }

    fn pace_by(&mut self, displays: &[&str], drives: bool) {
        // Offscreen there are no clocks: the frames are drawn as the tests ask.
        if self.windows.is_some() {
            self.clocks.pace_by(displays, drives);
        }
    }

    #[cfg(feature = "test-support")]
    fn advance_display_clock(&mut self, refreshes: u32) {
        if let Some(n) = &mut self.hand_refreshes {
            *n = n.saturating_add(u64::from(refreshes));
        }
    }

    #[cfg(feature = "test-support")]
    fn set_virtual_displays(&mut self, displays: Vec<Display>) -> bool {
        match &mut self.virtual_displays {
            Some(v) => {
                *v = displays;
                true
            }
            None => false,
        }
    }

    fn open_picture(
        &mut self,
        picture: u64,
        file: &str,
        still: bool,
        offset: f64,
        guest: bool,
    ) -> Result<(), String> {
        self.gpu.as_ref().map_err(|e| e.clone())?;
        let source = Picture::open::<media::Movie>(file, still, offset, self.limits_of(file))?;
        let from = From::File {
            file: file.to_owned(),
            still,
        };
        self.media.insert(
            picture,
            Held {
                picture: source.of_guest(guest),
                from,
            },
        );
        Ok(())
    }

    fn open_text(&mut self, picture: u64, spec: &TextPicture, guest: bool) -> Result<(), String> {
        self.gpu.as_ref().map_err(|e| e.clone())?;
        let (size, pixels) = text::render(spec)?;
        self.media.insert(
            picture,
            Held {
                picture: Picture::drawn(size, pixels).of_guest(guest),
                from: From::Text(Box::new(spec.clone())),
            },
        );
        Ok(())
    }

    fn missing_fonts(&mut self, fonts: &[String]) -> Vec<String> {
        text::missing_fonts(fonts)
    }

    fn close_picture(&mut self, picture: u64) {
        self.media.remove(&picture);
    }

    fn graphics_memory(&self) -> Option<u64> {
        self.gpu.as_ref().ok()?.device().memory()
    }

    fn draws_effects(&self) -> bool {
        self.gpu.as_ref().is_ok_and(Gpu::draws_effects)
    }

    fn build_effects(&mut self) -> Result<(), String> {
        // Built again for each graphics card in another's place (`revive`).
        self.effects = true;
        self.gpu.as_mut().map_err(|e| e.clone())?.build_effects();
        Ok(())
    }

    fn take_effects_events(&mut self) -> Vec<EffectsEvent> {
        (self.gpu.as_mut()).map_or_else(|_| Vec::new(), Gpu::take_effects_events)
    }

    fn take_card_times(&mut self) -> CardTimes {
        (self.gpu.as_mut()).map_or_else(|_| CardTimes::default(), |g| g.painter.take_times())
    }

    fn take_picture_events(&mut self) -> Vec<PictureEvent> {
        let mut events = std::mem::take(&mut self.failed);
        // One that is over is let go: its decode thread ends (or, stuck, is left to end by
        // itself).
        self.media.retain(|id, held| {
            let (became, over) = held.picture.events(*id);
            events.extend(became);
            !over
        });
        events
    }

    fn live(&self) -> bool {
        self.windows.is_some()
    }

    fn prepare(&mut self, displays: &[(&Display, &[Layer])], monitors: &[(MonitorKey, &Layer)]) {
        self.revive();
        let (Ok(gpu), Some(windows)) = (&mut self.gpu, &self.windows) else {
            return;
        };
        let mut on: Vec<OnShow<'_>> = (displays.iter())
            .map(|(d, layers)| (target_key(&d.id), (d.width, d.height), *layers))
            .collect();
        for (key, layer) in monitors {
            if let Some(m) = windows.shown.get(key) {
                on.push((target_key(key), m.size(), std::slice::from_ref(*layer)));
            }
        }
        let device = gpu.device().clone();
        let mut shown = Shown::new(&device, &mut self.media, &mut self.failed, 0.0, false);
        gpu.prepare(&on, &mut shown);
    }

    fn present_monitor(
        &mut self,
        key: MonitorKey,
        title: &str,
        layer: &Layer,
        open: &MonitorOpen,
    ) -> Result<(), String> {
        self.revive();
        let Some(windows) = self.windows.as_mut() else {
            // Offscreen: drawn only when a probe asks.
            return Ok(());
        };
        let monitors = match &windows.monitors {
            Some(monitors) => monitors,
            None => windows.monitors.insert(Monitors::start()?),
        };
        let opened = windows.shown.len();
        let m = (windows.shown.entry(key))
            .or_insert_with(|| monitors.open(title, (layer.width, layer.height), opened, open));
        monitors.set_title(m, title);
        match self.draw_monitor(key, layer) {
            Err(_) if self.lost() => Ok(()),
            drawn => drawn,
        }
    }

    fn raise_monitor(&mut self, key: MonitorKey) {
        if let Some(w) = &self.windows
            && let (Some(monitors), Some(m)) = (&w.monitors, w.shown.get(&key))
        {
            monitors.raise(m);
        }
    }

    fn close_monitor(&mut self, key: MonitorKey) {
        if let Some(w) = &mut self.windows
            && let (Some(monitors), Some(m)) = (&w.monitors, w.shown.remove(&key))
        {
            monitors.close(m);
        }
    }

    fn set_monitor_above(&mut self, key: MonitorKey, above: bool) {
        if let Some(w) = &mut self.windows
            && let (Some(monitors), Some(m)) = (&w.monitors, w.shown.get_mut(&key))
        {
            monitors.set_above(m, above);
        }
    }

    fn operator_front(&self) -> bool {
        operator::in_front()
    }

    fn screen_areas(&self) -> Vec<Frame> {
        #[cfg(feature = "test-support")]
        if let Some(virtuals) = &self.virtual_displays {
            return super::offscreen::screen_areas(virtuals);
        }
        // The main display is the first, and its top is the desktop's 0.
        let main = self.found.first().map_or(0, |f| f.area.bottom);
        (self.found.iter())
            .map(|f| frame_of(&f.work, main))
            .collect()
    }

    #[cfg(feature = "test-support")]
    fn set_monitor_float(&mut self, key: MonitorKey, float: bool) {
        if let Some(w) = &self.windows
            && let (Some(monitors), Some(m)) = (&w.monitors, w.shown.get(&key))
        {
            monitors.set_float(m, float);
        }
    }

    #[cfg(feature = "test-support")]
    fn set_monitor_frame(&mut self, key: MonitorKey, frame: Frame) {
        if let Some(w) = &self.windows
            && let (Some(monitors), Some(m)) = (&w.monitors, w.shown.get(&key))
        {
            monitors.set_frame(m, frame);
        }
    }

    fn stand_back(&mut self, display: Option<&str>) {
        self.standing_back = display.map(str::to_owned);
        // Every open window takes its level now, whether or not it is presented this poll (a
        // display with no room is not): the engine is told it is done right after.
        self.keep_levels();
    }

    fn set_show_on(&mut self, on: bool) -> Result<(), String> {
        openlab_adapters::leave_power_throttling(on).map_err(|e| e.to_string())
    }

    fn set_operator(&mut self, pid: Option<u32>) {
        operator::set(pid);
    }

    fn keep_keys_with_operator(&mut self) {
        if self.windows.is_some() {
            operator::keep_keys();
        }
        // From every poll too: a stage showing black is not presented again.
        self.keep_levels();
    }

    fn menu_bar_display(&self) -> Option<String> {
        #[cfg(feature = "test-support")]
        if self.virtual_displays.is_some() {
            return self.virtual_menu_bar.clone();
        }
        (self.found.iter())
            .find(|f| f.primary)
            .map(|f| f.display.id.clone())
    }

    fn take_monitor_events(&mut self) -> Vec<MonitorEvent> {
        let Some(windows) = self.windows.as_mut() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        let mut closed = Vec::new();
        for (key, m) in &mut windows.shown {
            if m.closed() {
                closed.push(*key);
                events.push(MonitorEvent::Closed(*key));
                continue;
            }
            if m.clone_pressed() {
                events.push(MonitorEvent::Clone(*key));
            }
            if let Some(layout) = m.changed() {
                events.push(MonitorEvent::Layout(*key, layout));
            }
        }
        for key in closed {
            self.close_monitor(key);
        }
        events
    }
}

/// Ends the process at once, from any thread: no clean-up runs, so a hung main thread holding a
/// lock cannot keep the stage host alive after the engine is gone.
fn end_now() -> ! {
    // SAFETY: this process ending itself; nothing is left to clean up that the system does not
    // (windows go with the process).
    unsafe {
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    }
    // Not reached: the call above does not come back for the process itself.
    std::process::abort()
}

/// The event the main loop waits for beside its windows' messages, 0 before it is there.
static WAKE: AtomicIsize = AtomicIsize::new(0);

/// The timer asked for a frame.
static TIMER: AtomicBool = AtomicBool::new(false);

/// A display's refresh asked for a frame since the main loop last took one.
static REFRESHED: AtomicBool = AtomicBool::new(false);

/// Lines read and not yet handled by the main loop.
static INBOX: Mutex<Vec<ToStage>> = Mutex::new(Vec::new());

/// Has the main loop look at what there is to do. Never waits.
fn wake() {
    let event = WAKE.load(Ordering::Acquire);
    if event != 0 {
        // SAFETY: the main loop's event, never closed.
        unsafe {
            let _ = SetEvent(HANDLE(event as *mut std::ffi::c_void));
        }
    }
}

/// The timer: asks the main loop to report what became of pictures' files and to draw playing
/// pictures again, about 60 times a second.
fn frames() {
    loop {
        std::thread::sleep(FRAME_EVERY);
        TIMER.store(true, Ordering::Release);
        wake();
    }
}

/// On a display's clock's thread, at each refresh of the display whose refreshes draw the
/// frames (pictures on the video clock are paced by it): asks for the frame shown at the next
/// refresh. Never waits.
fn refreshed() {
    REFRESHED.store(true, Ordering::Release);
    wake();
}

/// Reads the engine's lines and leaves each for the main loop; the end of input ends the
/// process.
fn read_engine() {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        let message = match read_line(&mut input, &mut line) {
            Ok(Line::End) | Err(_) => end_now(),
            Ok(Line::TooLong(bytes)) => {
                Err(format!("ignored a line of {bytes} bytes from the engine"))
            }
            Ok(Line::Read) => openlab_core::stage_link::decode_to_stage(&line)
                .map_err(|e| format!("ignored a message from the engine: {e}")),
        };
        match message {
            Ok(message) => {
                INBOX
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(message);
                wake();
            }
            Err(warning) => send(vec![FromStage::Log {
                level: LinkLevel::Warn,
                message: warning,
            }]),
        }
    }
}

fn send(mut answers: Vec<FromStage>) {
    if write_all(&mut std::io::stdout().lock(), &mut answers).is_err() {
        // The engine is gone.
        end_now();
    }
}

/// How long after a display change the displays are read a second time: the first read may
/// come while Windows is still putting the desktop together. A read that finds nothing new
/// changes and reports nothing.
const SECOND_DISPLAY_READ: Duration = Duration::from_millis(500);

fn windowed() -> ExitCode {
    // Pixels as they are, on displays of any scale.
    // SAFETY: a plain call before any window is made.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    // SAFETY: an event of this process's own, reset as it is waited for, never closed.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        return ExitCode::FAILURE;
    };
    WAKE.store(event.0 as isize, Ordering::Release);
    let started = |name: &str, run: fn()| {
        std::thread::Builder::new()
            .name(name.into())
            .spawn(run)
            .is_ok()
    };
    let watched = output::watch_displays();
    let mut host = Host::new(Win::new(Some(Windows::default())));
    if let Err(why) = watched {
        send(vec![FromStage::Log {
            level: LinkLevel::Warn,
            message: format!("displays plugged in later are not seen: {why}"),
        }]);
    }
    if !started("openlab-stage-reader", read_engine) || !started("openlab-stage-frames", frames) {
        return ExitCode::FAILURE;
    }
    let mut read_again: Option<Instant> = None;
    loop {
        // SAFETY: the event above and this thread's own messages. The timer's thread ends every
        // wait within a frame.
        unsafe {
            MsgWaitForMultipleObjectsEx(Some(&[event]), 1000, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        let mut out = Vec::new();
        let now = Instant::now();
        let changed = output::take_displays_changed();
        let again = read_again.is_some_and(|at| now >= at);
        if changed || again {
            read_again = changed.then(|| now + SECOND_DISPLAY_READ);
            host.displays_changed(&mut out);
        }
        // The lines read while a frame was drawn (one GO's plays and stops come together) are
        // handled together and drawn once, so they change on one frame.
        let messages = std::mem::take(&mut *INBOX.lock().unwrap_or_else(PoisonError::into_inner));
        if !messages.is_empty() {
            for message in messages {
                if host.step(Some(message), &mut out) != Flow::Continue {
                    send(out);
                    return ExitCode::SUCCESS;
                }
            }
            host.draw_due(&mut out);
            // Before the frame: the engine has `hello` before anything is built after it.
            send(std::mem::take(&mut out));
        }
        let by_refresh = REFRESHED.swap(false, Ordering::AcqRel);
        if TIMER.swap(false, Ordering::AcqRel) || by_refresh {
            frame(&mut host, by_refresh, &mut out);
        }
        send(out);
    }
}

fn frame(host: &mut Host<Win>, by_refresh: bool, out: &mut Vec<FromStage>) {
    let drew = host.poll(out);
    let win = host.platform_mut();
    let now = Instant::now();
    if by_refresh {
        win.refreshed_at = Some(now);
    }
    let since = (win.refreshed_at).map(|t| now.saturating_duration_since(t));
    let due = frame_due(by_refresh, win.clocks.driving(), since);
    let owes = win.owes();
    if !drew && (host.playing() || owes) && due {
        host.redraw(out);
    }
}

/// Test support: the host on the main thread with no windows, its stages drawn offscreen for
/// probes. A `hang` stops answering but still ends with the engine's pipe.
#[cfg(feature = "test-support")]
fn offscreen(displays: Vec<Display>, options: Offscreen) -> ExitCode {
    let mut win = Win::new(None);
    win.fault_limits = options.fault_limits;
    win.good_limits = options.good_limits;
    win.hand_refreshes = options.display_clock.then_some(0);
    win.virtual_displays = Some(displays);
    win.virtual_menu_bar = options.menu_bar;
    let mut host = Host::new(win);
    if let Some(limit) = options.engine_silence {
        host.set_engine_silence(limit);
    }
    if let Some(build) = options.effects {
        super::building::fault::set(build);
    }
    crate::host::serve(
        std::io::BufReader::new(std::io::stdin()),
        &mut std::io::stdout().lock(),
        |m, out| host.step(m, out),
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, GetWindowRect, IsWindowVisible,
        WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    };

    use super::*;
    use crate::card;
    use crate::host::{CuePicture, Placement};
    use openlab_core::VideoGeometry;

    fn black(d: &Display) -> Layer {
        Layer {
            guest: false,
            stage: openlab_core::StageId(uuid::Uuid::from_u128(1)),
            width: d.width,
            height: d.height,
            picture: crate::host::Picture::Black,
            cues: Vec::new(),
            place: Placement::whole(d.width, d.height),
            grid: None,
            blend: None,
            mask: None,
            warp: None,
        }
    }

    /// The window's extended style and place, if it can be seen.
    fn seen(w: HWND) -> Option<(u32, RECT)> {
        let mut area = RECT::default();
        // SAFETY: plain queries of a live window into a local.
        unsafe {
            GetWindowRect(w, &mut area).unwrap();
            (IsWindowVisible(w).as_bool()).then(|| (GetWindowLongW(w, GWL_EXSTYLE) as u32, area))
        }
    }

    /// A stage covers its whole display over everything without taking the keys, goes under the
    /// app's windows while it stands back, is replaced by a see-through window that lets clicks
    /// through for guides alone, and goes when closed.
    #[test]
    fn a_stage_covers_its_display_and_never_takes_the_keys() {
        let mut win = Win::new(Some(Windows::default()));
        let displays = win.displays();
        let d = displays
            .first()
            .expect("no display on this machine")
            .clone();
        assert_eq!(win.menu_bar_display(), Some(d.id.clone()), "{displays:?}");
        assert!(win.screen_areas()[0][2] > 0);
        // SAFETY: a plain query.
        let keys = unsafe { GetForegroundWindow() };
        let layers = [black(&d)];
        assert_eq!(win.present(&d, &layers, &[]), Ok(Presented::Drawn));
        let window = win.windows.as_ref().unwrap().open[&d.id].handle();
        let (style, area) = seen(window).expect("the window is not up");
        assert_ne!(style & WS_EX_TOPMOST.0, 0);
        assert_ne!(style & WS_EX_NOACTIVATE.0, 0);
        assert_eq!(style & WS_EX_TRANSPARENT.0, 0, "it takes the clicks");
        assert_eq!(area, win.found[0].area);
        // SAFETY: a plain query.
        assert_eq!(unsafe { GetForegroundWindow() }, keys);

        win.stand_back(Some(&d.id));
        assert_eq!(seen(window).unwrap().0 & WS_EX_TOPMOST.0, 0);
        win.stand_back(None);
        assert_ne!(seen(window).unwrap().0 & WS_EX_TOPMOST.0, 0);

        let guide = Guide {
            route: openlab_core::RouteId(uuid::Uuid::from_u128(1)),
            name: "Output 1".into(),
            colour: [255, 0, 255],
            place: Placement::whole(d.width, d.height),
        };
        assert_eq!(win.present(&d, &[], &[guide]), Ok(Presented::Drawn));
        let through = win.windows.as_ref().unwrap().open[&d.id].handle();
        assert_ne!(seen(through).unwrap().0 & WS_EX_TRANSPARENT.0, 0);
        win.close(&d.id);
        assert!(win.windows.unwrap().open.is_empty());
    }

    /// A graphics card that is lost mid-show is replaced: a movie, a still and a text are drawn
    /// again where they are, and the host is told of nothing.
    #[test]
    fn a_lost_graphics_card_is_replaced_and_every_picture_drawn_again_where_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        let (movie, still) = (path("clip.mov"), path("card.png"));
        testmedia::make(&["hap".into(), movie.clone(), "50".into(), "25".into()]).unwrap();
        testmedia::make(&["png".into(), still.clone()]).unwrap();
        let mut win = Win::new(None);
        win.open_picture(1, &movie, false, 0.0, false).unwrap();
        win.open_picture(2, &still, true, 0.0, false).unwrap();
        let cue = |picture, position| CuePicture {
            picture,
            position,
            left: f64::INFINITY,
            speed: 1.0,
            next: None,
            held: false,
            last: false,
            pass: 0,
            opacity: 1.0,
            at_refresh: false,
            look: Default::default(),
            geometry: VideoGeometry::default(),
            guest: false,
        };
        let size = (card::WIDTH as u32, card::HEIGHT as u32);
        let display = Display {
            id: "V".into(),
            name: "V".into(),
            width: size.0,
            height: size.1,
            fps: 60,
            main: true,
        };
        let frame = |win: &mut Win, picture, position| {
            let mut layer = black(&display);
            layer.cues = vec![cue(picture, position)];
            let cells = win.probe(size, &[layer], &[], &card::barcode_points());
            card::read_frame(&cells.unwrap())
        };
        assert_eq!(frame(&mut win, 1, 1.01), Some(25));
        assert_eq!(frame(&mut win, 2, 0.0), Some(0));
        let mut opened = win.take_picture_events();
        opened.sort_by_key(|e| format!("{e:?}"));
        assert!(
            matches!(
                opened.as_slice(),
                [PictureEvent::Opened(1, Some(_)), PictureEvent::Opened(2, _)]
            ),
            "{opened:?}"
        );

        win.pretend_lost = true;
        assert_eq!(frame(&mut win, 1, 1.05), Some(26));
        assert_eq!(frame(&mut win, 2, 0.0), Some(0));
        assert_eq!(win.take_picture_events(), []);
    }
}
