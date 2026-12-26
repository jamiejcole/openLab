// SPDX-License-Identifier: GPL-3.0-or-later

//! macOS: AppKit output windows drawn with Metal.
//!
//! The process is an accessory app (no Dock icon, no menu bar) that never keeps the keys: its
//! windows come up with `orderFrontRegardless`, are borderless and cannot become key, and if
//! anything makes it the active app (a click on a stage) it hands the keys to the openLab app at
//! once (`stage_view`). A stage's window takes every click and the pointer over it, so nothing
//! behind it sees either: the pointer is blank there, and a click brings the openLab app forward.
//! A stage's window covers its display's whole frame, joins every Space and stays out of
//! Mission Control and window cycling. It is at screen-saver level, over everything, on every display; on the one with the
//! menu bar (the operator's, a laptop's only one) it stands back just under every app's windows
//! while the app has a question up or the engine has gone silent, so the operator can see the
//! app. System full-screen mode is never used: it would need activation and a Space of its own.
//!
//! AppKit and the drawing live on the main thread, with the [`Host`]. A reader thread decodes
//! the engine's lines and hands each to the main queue. Every picture's file is opened and
//! decoded on a thread of its own (`media`): the main thread only uploads finished frames and
//! draws, so it always answers the engine. When the engine's pipe closes the process exits, so
//! it never outlives the engine.

mod displays;
mod gpu;
mod label;
mod mask;
mod media;
mod monitor;
#[cfg(feature = "test-support")]
pub use monitor::ControlsReport;
mod probe;
mod refresh;
mod stage_view;
#[cfg(feature = "test-support")]
pub mod testmedia;
mod text;

use std::cell::RefCell;
use std::collections::HashMap;
use std::process::ExitCode;

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSNormalWindowLevel,
    NSPanel, NSScreen, NSScreenSaverWindowLevel, NSWindow, NSWindowCollectionBehavior,
    NSWindowLevel, NSWindowStyleMask,
};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayChangeSummaryFlags, CGDisplayRegisterReconfigurationCallback,
    CGMainDisplayID,
};
use objc2_foundation::{NSActivityOptions, NSNumber, NSPoint, NSProcessInfo, NSRect, NSString};
use objc2_metal::{MTLCommandBuffer, MTLDrawable, MTLPixelFormat};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use openlab_core::stage_link::{Display, FromStage, LinkLevel, ToStage};

use self::displays::Found;
pub use self::gpu::Gpu;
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
use openlab_core::stage_link::{Line, read_line};

/// Has everything else go first, on the processor and on the disk: this process makes a picture
/// that nobody in the show waits for. Refused, it goes on as it is.
fn give_way() {
    const PRIO_DARWIN_PROCESS: i32 = 4;
    const PRIO_DARWIN_BG: i32 = 0x1000;
    unsafe extern "C" {
        fn setpriority(which: i32, who: u32, priority: i32) -> i32;
    }
    // SAFETY: a plain call of the C library with the system's own constants; 0 is this process.
    let _ = unsafe { setpriority(PRIO_DARWIN_PROCESS, 0, PRIO_DARWIN_BG) };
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

#[cfg(test)]
pub use gpu::{Device, Texture};
#[cfg(test)]
pub use media::Movie as Reads;
#[cfg(test)]
pub use {
    label::label,
    text::{missing_fonts, render},
};
/// The kind of test movie the shared tests play.
#[cfg(test)]
pub const MOVIE_KIND: &str = "h264";

/// The Mac platform: the GPU, and the output windows (none when offscreen).
pub struct Mac {
    gpu: Result<Gpu, String>,
    windows: Option<Windows>,
    /// Video cues' pictures, by the engine's id.
    media: HashMap<u64, Picture>,
    /// What became of pictures that failed while drawn, not yet reported.
    failed: Vec<PictureEvent>,
    /// Test support: the limits on the open and frames of a file a fault switch names
    /// (`limits_of`).
    #[cfg(feature = "test-support")]
    fault_limits: pictures::Limits,
    /// Test support: the limits on every other file's open and frames (`limits_of`).
    #[cfg(feature = "test-support")]
    good_limits: pictures::Limits,
    /// The displays last read, with their CoreGraphics ids.
    found: Vec<Found>,
    /// The display whose window stands back under the app's windows (`Platform::stand_back`).
    standing_back: Option<String>,
    /// Held while a show runs (`Platform::set_show_on`); the system drops it with the process.
    show_on: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    /// Each display's own clock, for pictures on the video clock.
    clocks: refresh::DisplayClocks,
    /// When a display's refresh last asked for a frame.
    refreshed_at: Option<std::time::Instant>,
    /// Test support: the virtual displays' refreshes so far, which only the test moves on
    /// (`--display-clock-by-hand`); `None`: the virtual displays keep to the engine's clock.
    #[cfg(feature = "test-support")]
    hand_refreshes: Option<u64>,
    /// Test support: displays that stand in for real ones, drawn offscreen only.
    #[cfg(feature = "test-support")]
    virtual_displays: Option<Vec<Display>>,
    /// Test support: the virtual display that stands for the one with the menu bar
    /// (`--menu-bar-display`).
    #[cfg(feature = "test-support")]
    virtual_menu_bar: Option<String>,
}

struct Windows {
    mtm: MainThreadMarker,
    /// One window per display with stages shown on it, by display id.
    open: HashMap<String, DisplayWindow>,
    /// The monitor windows open.
    monitors: HashMap<MonitorKey, monitor::Monitor>,
}

struct DisplayWindow {
    window: Retained<NSWindow>,
    layer: Retained<CAMetalLayer>,
    /// It shows only alignment guides: see-through between the lines, never taking a click,
    /// above every window and never standing back (`overlay_level`).
    overlay: bool,
}

impl Platform for Mac {
    fn video(&self) -> bool {
        true
    }

    fn displays(&mut self) -> Vec<Display> {
        #[cfg(feature = "test-support")]
        if let Some(v) = &self.virtual_displays {
            return v.clone();
        }
        let mtm = self.windows.as_ref().map(|w| w.mtm);
        let was = std::mem::take(&mut self.found);
        self.found = displays::active(|cg| {
            mtm.and_then(|mtm| screen_of(mtm, cg)).map(|s| {
                (
                    s.localizedName().to_string(),
                    u32::try_from(s.maximumFramesPerSecond()).unwrap_or(0),
                )
            })
        });
        // A display gone or changed (another mode, or another CoreGraphics id) loses its link;
        // one is made for it when a picture is next paced by it.
        let same: Vec<&str> = (self.found.iter())
            .filter(|f| was.iter().any(|w| w.cg == f.cg && w.display == f.display))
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
        let gpu = self.gpu.as_mut().map_err(|e| e.clone())?;
        let Some(windows) = self.windows.as_mut() else {
            // Offscreen: the stages are drawn only when a probe asks.
            return Ok(Presented::Drawn);
        };
        let cg = self
            .found
            .iter()
            .find(|f| f.display.id == display.id)
            .map(|f| f.cg)
            .ok_or("the display is not connected")?;
        let screen = screen_of(windows.mtm, cg).ok_or("the display has no screen")?;
        let frame = screen.frame();
        if !windows.open.contains_key(&display.id) {
            let window = open_window(windows.mtm, frame, gpu)?;
            windows.open.insert(display.id.clone(), window);
        }
        let w = windows.open.get_mut(&display.id).ok_or("window lost")?;
        w.window.setFrame_display(frame, false);
        // A window with only guides to draw lies over the operator's windows, whatever they are
        // doing, and lets them (and their clicks) through between the lines.
        let overlay = layers.is_empty() && !guides.is_empty();
        if w.overlay != overlay {
            w.overlay = overlay;
            w.window.setOpaque(!overlay);
            w.window.setIgnoresMouseEvents(overlay);
            let colour = if overlay {
                NSColor::clearColor()
            } else {
                NSColor::blackColor()
            };
            w.window.setBackgroundColor(Some(&colour));
            w.layer.setOpaque(!overlay);
        }
        let level =
            level_for(self.standing_back.as_deref() == Some(display.id.as_str()) && !w.overlay);
        if w.window.level() != level {
            w.window.setLevel(level);
        }
        w.layer.setDrawableSize(CGSize::new(
            f64::from(display.width),
            f64::from(display.height),
        ));
        order_front(&w.window);
        // No drawable in time (the GPU under load): this frame is skipped, the window kept.
        let Some(drawable) = w.layer.nextDrawable() else {
            return Ok(Presented::Skipped);
        };
        let device = gpu.device().clone();
        let ahead = pictures::FRAME_AHEAD;
        let mut shown = Shown::new(&device, &mut self.media, &mut self.failed, ahead, false);
        gpu.painter.draw_on(&display.id);
        let made = gpu.draw(&drawable.texture(), layers, guides, overlay, &mut shown);
        let cb = match made {
            // Frames still being drawn hold what it needs.
            Err(_) if gpu.painter.may_fit_next() => return Ok(Presented::Skipped),
            made => made?,
        };
        for picture in shown.drawn {
            if let Some(p) = self.media.get_mut(&picture) {
                p.drawn_with(cb.clone());
            }
        }
        gpu.painter.sent(cb.clone());
        let d: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
        cb.presentDrawable(d);
        cb.commit();
        Ok(Presented::Drawn)
    }

    fn mask_decoder(&self) -> Option<crate::mask::Decoder> {
        Some(mask::decode)
    }

    fn close(&mut self, display: &str) {
        if let Some(w) = self.windows.as_mut().and_then(|w| w.open.remove(display)) {
            w.window.close();
        }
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
            Some(f) => self.clocks.read(display, f.cg),
            None => Refresh::None,
        }
    }

    fn pace_by(&mut self, displays: &[&str], drives: bool) {
        // Offscreen there are no links: the frames are drawn as the tests ask.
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

    #[cfg(feature = "test-support")]
    fn probe(
        &mut self,
        size: (u32, u32),
        layers: &[Layer],
        guides: &[Guide],
        points: &[[f32; 2]],
    ) -> Result<Vec<[u8; 4]>, String> {
        let gpu = self.gpu.as_mut().map_err(|e| e.clone())?;
        let device = gpu.device().clone();
        // Offscreen, a probe shows the frame at the clock exactly: it waits (within the
        // limits) for each picture's decode thread. Never on real displays.
        let began = std::time::Instant::now();
        let mut shown = Shown::new(&device, &mut self.media, &mut self.failed, 0.0, true);
        let drawn = gpu.probe(size, layers, guides, points, &mut shown);
        // The main thread answers no ping while a probe draws, so a long one can get this
        // process stopped as hung before its answer is sent: said on the error output at once,
        // which the engine logs as it reads it.
        let took = began.elapsed();
        if drawn.is_err() || took >= SLOW_PROBE {
            use std::io::Write;
            let how = drawn.as_ref().err().map_or("drawn", String::as_str);
            let _ = writeln!(
                std::io::stderr().lock(),
                "probe took {} ms: {how}",
                took.as_millis()
            );
        }
        drawn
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
        self.media.insert(picture, source.of_guest(guest));
        Ok(())
    }

    fn open_text(
        &mut self,
        picture: u64,
        spec: &openlab_core::stage_link::TextPicture,
        guest: bool,
    ) -> Result<(), String> {
        self.gpu.as_ref().map_err(|e| e.clone())?;
        let (size, pixels) = text::render(spec)?;
        let source = Picture::drawn(size, pixels).of_guest(guest);
        self.media.insert(picture, source);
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
        self.gpu.is_ok()
    }

    fn build_effects(&mut self) -> Result<(), String> {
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
        self.media.retain(|id, picture| {
            let (became, over) = picture.events(*id);
            events.extend(became);
            !over
        });
        events
    }

    fn live(&self) -> bool {
        self.windows.is_some()
    }

    fn prepare(&mut self, displays: &[(&Display, &[Layer])], monitors: &[(MonitorKey, &Layer)]) {
        let (Ok(gpu), Some(windows)) = (&mut self.gpu, &self.windows) else {
            return;
        };
        let mut on: Vec<OnShow<'_>> = (displays.iter())
            .map(|(d, layers)| (target_key(&d.id), (d.width, d.height), *layers))
            .collect();
        for (key, layer) in monitors {
            if let Some(m) = windows.monitors.get(key) {
                m.fit();
                let size = m.layer().drawableSize();
                let size = (size.width as u32, size.height as u32);
                on.push((target_key(key), size, std::slice::from_ref(*layer)));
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
        let gpu = self.gpu.as_mut().map_err(|e| e.clone())?;
        let Some(windows) = self.windows.as_mut() else {
            // Offscreen: drawn only when a probe asks.
            return Ok(());
        };
        if !windows.monitors.contains_key(&key) {
            let opened = windows.monitors.len();
            let m = monitor::build(
                windows.mtm,
                title,
                (layer.width, layer.height),
                opened,
                open,
                gpu,
            )?;
            order_front(&m.window);
            windows.monitors.insert(key, m);
        }
        let m = windows.monitors.get_mut(&key).ok_or("monitor lost")?;
        m.set_title(title);
        if !m.ready() {
            return Ok(());
        }
        m.fit();
        // A drawable not there now is a frame skipped, never a monitor closed.
        let Some(drawable) = m.layer().nextDrawable() else {
            return Ok(());
        };
        let device = gpu.device().clone();
        let ahead = pictures::FRAME_AHEAD;
        let mut shown = Shown::new(&device, &mut self.media, &mut self.failed, ahead, false);
        gpu.painter.draw_on(key);
        let made = gpu.draw(
            &drawable.texture(),
            std::slice::from_ref(layer),
            &[],
            false,
            &mut shown,
        );
        let cb = match made {
            Err(_) if gpu.painter.may_fit_next() => return Ok(()),
            made => made?,
        };
        for picture in shown.drawn {
            if let Some(p) = self.media.get_mut(&picture) {
                p.drawn_with(cb.clone());
            }
        }
        gpu.painter.sent(cb.clone());
        m.drawn_with(&cb);
        let d: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
        cb.presentDrawable(d);
        cb.commit();
        Ok(())
    }

    fn raise_monitor(&mut self, key: MonitorKey) {
        if let Some(m) = self.windows.as_ref().and_then(|w| w.monitors.get(&key)) {
            if m.window.isMiniaturized() {
                m.window.deminiaturize(None);
            }
            order_front(&m.window);
        }
    }

    fn close_monitor(&mut self, key: MonitorKey) {
        if let Some(m) = self.windows.as_mut().and_then(|w| w.monitors.remove(&key)) {
            m.window.close();
        }
    }

    fn set_monitor_above(&mut self, key: MonitorKey, above: bool) {
        if let Some(m) = self.windows.as_ref().and_then(|w| w.monitors.get(&key)) {
            m.set_above(above);
        }
    }

    fn operator_front(&self) -> bool {
        stage_view::operator_front()
    }

    fn screen_areas(&self) -> Vec<Frame> {
        #[cfg(feature = "test-support")]
        if let Some(virtuals) = &self.virtual_displays {
            return super::offscreen::screen_areas(virtuals);
        }
        let Some(windows) = &self.windows else {
            return Vec::new();
        };
        NSScreen::screens(windows.mtm)
            .iter()
            .map(|s| {
                let f = s.visibleFrame();
                [
                    f.origin.x.round() as i32,
                    f.origin.y.round() as i32,
                    f.size.width.round() as i32,
                    f.size.height.round() as i32,
                ]
            })
            .collect()
    }

    #[cfg(feature = "test-support")]
    fn set_monitor_float(&mut self, key: MonitorKey, float: bool) {
        if let Some(m) = self.windows.as_ref().and_then(|w| w.monitors.get(&key)) {
            m.set_float(float);
        }
    }

    #[cfg(feature = "test-support")]
    fn set_monitor_frame(&mut self, key: MonitorKey, frame: Frame) {
        if let Some(m) = self.windows.as_ref().and_then(|w| w.monitors.get(&key)) {
            m.set_frame(frame);
        }
    }

    fn stand_back(&mut self, display: Option<&str>) {
        self.standing_back = display.map(str::to_owned);
        // Every open window takes its level now, whether or not it is presented this poll (a
        // display starved of drawables is not): the engine is told it is done right after.
        if let Some(windows) = &self.windows {
            for (id, w) in &windows.open {
                let level =
                    level_for(self.standing_back.as_deref() == Some(id.as_str()) && !w.overlay);
                if w.window.level() != level {
                    w.window.setLevel(level);
                }
            }
        }
    }

    /// An activity against App Nap. Computer sleep is not its business: the engine holds that off.
    fn set_show_on(&mut self, on: bool) -> Result<(), String> {
        let process = NSProcessInfo::processInfo();
        if on && self.show_on.is_none() {
            let options = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep
                | NSActivityOptions::LatencyCritical;
            let reason = NSString::from_str("openLab: a show is running");
            self.show_on = Some(process.beginActivityWithOptions_reason(options, &reason));
        } else if !on && let Some(held) = self.show_on.take() {
            // SAFETY: what `beginActivityWithOptions:reason:` gave back, ended once.
            unsafe { process.endActivity(&held) };
        }
        Ok(())
    }

    fn set_operator(&mut self, pid: Option<u32>) {
        stage_view::set_operator(pid);
    }

    fn keep_keys_with_operator(&mut self) {
        if let Some(windows) = &self.windows {
            stage_view::keep_keys_with_operator(windows.mtm);
        }
    }

    fn menu_bar_display(&self) -> Option<String> {
        #[cfg(feature = "test-support")]
        if self.virtual_displays.is_some() {
            return self.virtual_menu_bar.clone();
        }
        let main = CGMainDisplayID();
        (self.found.iter())
            .find(|f| f.cg == main)
            .map(|f| f.display.id.clone())
    }

    fn take_monitor_events(&mut self) -> Vec<MonitorEvent> {
        let Some(windows) = self.windows.as_mut() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        let mut closed = Vec::new();
        for (key, m) in &mut windows.monitors {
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
            windows.monitors.remove(&key);
        }
        events
    }
}

impl Mac {
    /// Test support: the limits on `file`'s open and frames the test gave (each the shipped one
    /// unless given): shorter for the files whose names ask for a fault, so a hung test file
    /// fails quickly, and longer for every other file, so a good file is never failed by a slow
    /// machine (a CI virtual machine whose media framework stalls for seconds).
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
}

/// A borderless, never-key window covering `frame`, with a Metal layer.
fn open_window(mtm: MainThreadMarker, frame: NSRect, gpu: &Gpu) -> Result<DisplayWindow, String> {
    let window = output_window(mtm, frame);
    let layer = CAMetalLayer::new();
    layer.setDevice(Some(gpu.device()));
    layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    layer.setFramebufferOnly(true);
    let view = window
        .contentView()
        .ok_or("the window has no content view")?;
    view.setLayer(Some(&layer));
    view.setWantsLayer(true);
    Ok(DisplayWindow {
        window,
        layer,
        overlay: false,
    })
}

/// The collection behaviour of an output window: on every Space, staying put in Mission
/// Control, out of window cycling, beside full-screen apps.
fn output_behaviour() -> NSWindowCollectionBehavior {
    NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::Stationary
        | NSWindowCollectionBehavior::IgnoresCycle
        | NSWindowCollectionBehavior::FullScreenAuxiliary
}

/// An output window covering `frame`, not yet ordered front: borderless (so it can never
/// become key or main), at screen-saver level, without a shadow, black. It is a non-activating
/// panel: a click on it is delivered without making the stage host the active app, so the
/// operator's app (active or not) is not deactivated and drawn inactive for a moment, which
/// flashed its windows. Its content is a [`stage_view::StageView`]: every click and the pointer
/// over it stay with it.
fn output_window(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSWindow> {
    // The non-activating style is given at creation: AppKit ignores it when set afterwards.
    let window = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc::<NSPanel>(),
        frame,
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    )
    .into_super();
    // SAFETY: the window is released by our `Retained`, not by AppKit on close.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setLevel(NSScreenSaverWindowLevel);
    window.setCollectionBehavior(output_behaviour());
    // Clicks on a stage never reach an app behind it.
    window.setIgnoresMouseEvents(false);
    window.setHasShadow(false);
    window.setBackgroundColor(Some(&NSColor::blackColor()));
    let view = stage_view::StageView::new(mtm, NSRect::new(NSPoint::new(0.0, 0.0), frame.size));
    window.setContentView(Some(&view));
    window
}

/// An output window's level: screen-saver, over every app's windows, the menu bar and the Dock;
/// or, standing back (a question of the app's is up, or the engine has gone silent), just under
/// every app's normal windows, still over the desktop and its icons, so the operator sees the app
/// while what the stage draws is unchanged.
fn level_for(standing_back: bool) -> NSWindowLevel {
    if standing_back {
        NSNormalWindowLevel - 1
    } else {
        NSScreenSaverWindowLevel
    }
}

/// Orders an output window front, without making it key or activating the stage host.
fn order_front(window: &NSWindow) {
    #[cfg(feature = "test-support")]
    {
        ORDERED_FRONT_AT.with(|l| l.borrow_mut().push(window.level()));
        if NEVER_ORDER_FRONT.with(std::cell::Cell::get) {
            return;
        }
    }
    window.orderFrontRegardless();
}

#[cfg(feature = "test-support")]
thread_local! {
    /// Test support: the level of each output window as it was ordered front.
    static ORDERED_FRONT_AT: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
    /// Test support: set, output windows are presented but never really ordered front, so a
    /// test shows nothing on the machine's displays even when it fails.
    static NEVER_ORDER_FRONT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test support: a stage presented through the shipped `present` on the display with the menu
/// bar (the operator's, a laptop's only one), never ordered front: covering, then standing back
/// (`Platform::stand_back`, as for an app's question or a silent engine), then covering again.
#[cfg(feature = "test-support")]
pub struct Presentation {
    /// The window's level each time it was ordered front.
    pub ordered_front_at: Vec<isize>,
    /// Its level after each of the three presents: covering, standing back, covering again.
    pub levels: [isize; 3],
    /// Its level right after each change, before the next present: standing back, covering
    /// again.
    pub at_once: [isize; 2],
    /// Its frame after the first present is the screen's whole frame.
    pub frame_is_the_screens: bool,
    /// That frame holds all of the screen's visible frame, and more where the menu bar and the
    /// Dock take room on this screen (`visible_is_smaller`).
    pub holds_the_visible_frame: bool,
    pub visible_is_smaller: bool,
    /// A window with alignment guides only (#887), presented while the app has a question up:
    /// `[level, ignores clicks, opaque]`. It stays over every window and lets clicks and the
    /// windows behind through.
    pub guides_only_standing_back: Option<(isize, bool, bool)>,
    /// The same window once a stage is drawn on it too: `[level, ignores clicks, opaque]`:
    /// it stands back for the question as a stage does, and takes clicks.
    pub guides_over_a_stage_standing_back: Option<(isize, bool, bool)>,
}

/// Test support: see [`Presentation`]. `None` without a GPU or a display with the menu bar.
#[cfg(feature = "test-support")]
fn presented_on_main(mtm: MainThreadMarker) -> Option<Presentation> {
    let mut mac = Mac {
        gpu: Gpu::new(),
        windows: Some(Windows {
            mtm,
            open: HashMap::new(),
            monitors: HashMap::new(),
        }),
        media: HashMap::new(),
        failed: Vec::new(),
        fault_limits: pictures::LIMITS,
        good_limits: pictures::LIMITS,
        found: Vec::new(),
        standing_back: None,
        show_on: None,
        clocks: refresh::DisplayClocks::default(),
        refreshed_at: None,
        #[cfg(feature = "test-support")]
        hand_refreshes: None,
        virtual_displays: None,
        virtual_menu_bar: None,
    };
    mac.displays();
    let main = CGMainDisplayID();
    let display = mac.found.iter().find(|f| f.cg == main)?.display.clone();
    let screen = screen_of(mtm, main)?;
    let (whole, visible) = (screen.frame(), screen.visibleFrame());
    NEVER_ORDER_FRONT.with(|n| n.set(true));
    ORDERED_FRONT_AT.with(|l| l.borrow_mut().clear());
    let window = |mac: &Mac| {
        (mac.windows.as_ref())
            .and_then(|w| w.open.get(&display.id))
            .map(|w| (w.window.level(), w.window.frame()))
    };
    // A drawable may not come for a window never on screen; the order front comes before it.
    let _ = mac.present(&display, &[], &[]);
    let covering = window(&mac);
    mac.stand_back(Some(&display.id));
    let back_at_once = window(&mac);
    let _ = mac.present(&display, &[], &[]);
    let standing_back = window(&mac);
    mac.stand_back(None);
    let covering_at_once = window(&mac);
    let _ = mac.present(&display, &[], &[]);
    let covering_again = window(&mac);
    mac.close(&display.id);
    NEVER_ORDER_FRONT.with(|n| n.set(false));
    let ordered_front_at = ORDERED_FRONT_AT.with(|l| std::mem::take(&mut *l.borrow_mut()));
    // Guides alone, then guides over a stage's black, each with the app's question up.
    let guide = Guide {
        route: openlab_core::RouteId(Default::default()),
        name: "Built-in Display".into(),
        colour: [0, 200, 255],
        place: crate::host::Placement::whole(1920, 1080),
    };
    let layer = Layer {
        guest: false,
        blend: Default::default(),
        mask: None,
        stage: openlab_core::StageId(Default::default()),
        width: 1920,
        height: 1080,
        place: crate::host::Placement::whole(1920, 1080),
        picture: crate::host::Picture::Black,
        cues: Vec::new(),
        grid: None,
        warp: None,
    };
    NEVER_ORDER_FRONT.with(|n| n.set(true));
    let state = |mac: &Mac| {
        (mac.windows.as_ref())
            .and_then(|w| w.open.get(&display.id))
            .map(|w| {
                (
                    w.window.level(),
                    w.window.ignoresMouseEvents(),
                    w.window.isOpaque(),
                )
            })
    };
    mac.stand_back(Some(&display.id));
    let _ = mac.present(&display, &[], std::slice::from_ref(&guide));
    let guides_only_standing_back = state(&mac);
    let _ = mac.present(
        &display,
        std::slice::from_ref(&layer),
        std::slice::from_ref(&guide),
    );
    let guides_over_a_stage_standing_back = state(&mac);
    mac.close(&display.id);
    NEVER_ORDER_FRONT.with(|n| n.set(false));
    ORDERED_FRONT_AT.with(|l| l.borrow_mut().clear());
    let (level, got) = covering?;
    let same = |a: NSRect, b: NSRect| {
        a.origin.x == b.origin.x
            && a.origin.y == b.origin.y
            && a.size.width == b.size.width
            && a.size.height == b.size.height
    };
    Some(Presentation {
        ordered_front_at,
        levels: [level, standing_back?.0, covering_again?.0],
        at_once: [back_at_once?.0, covering_at_once?.0],
        frame_is_the_screens: same(got, whole),
        holds_the_visible_frame: got.origin.x <= visible.origin.x
            && got.origin.y <= visible.origin.y
            && got.origin.x + got.size.width >= visible.origin.x + visible.size.width
            && got.origin.y + got.size.height >= visible.origin.y + visible.size.height,
        visible_is_smaller: !same(visible, whole),
        guides_only_standing_back,
        guides_over_a_stage_standing_back,
    })
}

/// Test support: what an output window built for the main screen's frame is, read back from
/// AppKit. The window is never ordered front, so nothing appears on any display.
#[cfg(feature = "test-support")]
pub struct WindowReport {
    pub level: isize,
    pub screen_saver_level: isize,
    pub normal_level: isize,
    /// A stage presented on the menu bar's display through the shipped path (never really
    /// ordered front).
    pub presented_on_main: Option<Presentation>,
    pub menu_bar_level: isize,
    pub behaviour_as_built: bool,
    pub ignores_mouse: bool,
    /// Its content takes a click even while the stage host is not active.
    pub accepts_first_mouse: bool,
    /// Clicks (left, right, other button) sent to it through AppKit, each landing on the stage
    /// and handing the keys to the operator's app (counted; no app is really activated).
    pub clicks_handed_over: u32,
    /// The point clicked is the stage's own view, not something behind.
    pub click_lands_on_stage: bool,
    pub can_become_key: bool,
    pub can_become_main: bool,
    pub has_shadow: bool,
    pub borderless: bool,
    /// A click on it never makes the stage host the active app.
    pub non_activating: bool,
    pub frame_is_the_screens: bool,
    pub visible: bool,
    /// A monitor window built for a 1920 x 1080 stage titled "Stage 1", never ordered front.
    pub monitor: MonitorReport,
}

/// Test support: a monitor window as AppKit holds it.
#[cfg(feature = "test-support")]
pub struct MonitorReport {
    pub title: String,
    pub titled: bool,
    pub closable: bool,
    pub resizable: bool,
    /// Clicking it never activates the stage host.
    pub non_activating: bool,
    /// It becomes key only for a view that takes typing (it has none).
    pub key_only_if_needed: bool,
    pub hides_on_deactivate: bool,
    pub floating: bool,
    pub level: isize,
    pub content: (f64, f64),
    pub visible: bool,
    /// The Float box and clone button at the right of its title bar, clicked.
    pub controls: ControlsReport,
}

/// Test support: builds an output window on the main thread for the main screen's frame and
/// reads its properties back; `None` off the main thread or without a screen.
#[cfg(feature = "test-support")]
pub fn window_report() -> Option<WindowReport> {
    let mtm = MainThreadMarker::new()?;
    let screen = NSScreen::mainScreen(mtm)?;
    let frame = screen.frame();
    let window = output_window(mtm, frame);
    let got = window.frame();
    let level = window.level();
    let report = WindowReport {
        level,
        screen_saver_level: NSScreenSaverWindowLevel,
        normal_level: NSNormalWindowLevel,
        presented_on_main: presented_on_main(mtm),
        menu_bar_level: objc2_app_kit::NSMainMenuWindowLevel,
        behaviour_as_built: window.collectionBehavior() == output_behaviour(),
        ignores_mouse: window.ignoresMouseEvents(),
        accepts_first_mouse: window
            .contentView()
            .is_some_and(|v| v.acceptsFirstMouse(None)),
        click_lands_on_stage: window.contentView().is_some_and(|v| {
            let hit = v.hitTest(NSPoint::new(
                frame.size.width / 2.0,
                frame.size.height / 2.0,
            ));
            hit.is_some_and(|h| std::ptr::eq(&*h, &*v))
        }),
        clicks_handed_over: clicks_handed_over(&window),
        can_become_key: window.canBecomeKeyWindow(),
        can_become_main: window.canBecomeMainWindow(),
        has_shadow: window.hasShadow(),
        borderless: window.styleMask() & !NSWindowStyleMask::NonactivatingPanel
            == NSWindowStyleMask::Borderless,
        non_activating: window
            .styleMask()
            .contains(NSWindowStyleMask::NonactivatingPanel),
        frame_is_the_screens: got.origin.x == frame.origin.x
            && got.origin.y == frame.origin.y
            && got.size.width == frame.size.width
            && got.size.height == frame.size.height,
        visible: window.isVisible(),
        monitor: monitor_report(mtm),
    };
    window.close();
    Some(report)
}

/// Test support: a left, a right and an other-button click at the middle of `window`, each given
/// to the view AppKit's hit test finds there (a window never ordered front takes no events from
/// `sendEvent`): how many handed the keys to the operator's app (counted only: nothing is
/// activated).
#[cfg(feature = "test-support")]
fn clicks_handed_over(window: &NSWindow) -> u32 {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
    stage_view::take_handovers(true);
    let size = window.frame().size;
    let at = NSPoint::new(size.width / 2.0, size.height / 2.0);
    let Some(hit) = window.contentView().and_then(|v| v.hitTest(at)) else {
        return stage_view::take_handovers(false);
    };
    for kind in [
        NSEventType::LeftMouseDown,
        NSEventType::RightMouseDown,
        NSEventType::OtherMouseDown,
    ] {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            at,
            NSEventModifierFlags::empty(),
            0.0,
            window.windowNumber(),
            None,
            0,
            1,
            1.0,
        );
        match (kind, event) {
            (NSEventType::LeftMouseDown, Some(e)) => hit.mouseDown(&e),
            (NSEventType::RightMouseDown, Some(e)) => hit.rightMouseDown(&e),
            (_, Some(e)) => hit.otherMouseDown(&e),
            (_, None) => {}
        }
    }
    stage_view::take_handovers(false)
}

/// Test support: a monitor window built as the stage host builds one, read back, never
/// ordered front.
#[cfg(feature = "test-support")]
fn monitor_report(mtm: MainThreadMarker) -> MonitorReport {
    let panel = monitor::panel(mtm, "Stage 1", (1920, 1080));
    let style = panel.styleMask();
    let content = panel.contentRectForFrameRect(panel.frame()).size;
    let report = MonitorReport {
        title: panel.title().to_string(),
        titled: style.contains(NSWindowStyleMask::Titled),
        closable: style.contains(NSWindowStyleMask::Closable),
        resizable: style.contains(NSWindowStyleMask::Resizable),
        non_activating: style.contains(NSWindowStyleMask::NonactivatingPanel),
        key_only_if_needed: panel.becomesKeyOnlyIfNeeded(),
        hides_on_deactivate: panel.hidesOnDeactivate(),
        floating: panel.isFloatingPanel(),
        level: panel.level(),
        content: (content.width, content.height),
        visible: panel.isVisible(),
        controls: monitor::controls_report(mtm),
    };
    panel.close();
    report
}

/// Ends the process at once, from any thread: no exit handlers and no stdio flush, so a hung
/// main thread holding a lock cannot keep the stage host alive after the engine is gone.
fn end_now() -> ! {
    unsafe extern "C" {
        fn _exit(status: std::ffi::c_int) -> !;
    }
    // SAFETY: `_exit` is the C library's, declared with its C signature; it takes a status and
    // never returns, and nothing is left to clean up that the kernel does not (windows go with
    // the process). Covered by the test of the stage host ending when its input closes.
    unsafe { _exit(0) }
}

/// The AppKit screen of CoreGraphics display `cg`.
fn screen_of(mtm: MainThreadMarker, cg: CGDirectDisplayID) -> Option<Retained<NSScreen>> {
    let key = NSString::from_str("NSScreenNumber");
    NSScreen::screens(mtm).iter().find(|screen| {
        screen
            .deviceDescription()
            .objectForKey(&key)
            .and_then(|n| n.downcast::<NSNumber>().ok())
            .is_some_and(|n| n.unsignedIntValue() == cg)
    })
}

thread_local! {
    /// The windowed host, on the main thread only.
    static HOST: RefCell<Option<Host<Mac>>> = const { RefCell::new(None) };
}

fn windowed() -> ExitCode {
    let Some(mtm) = MainThreadMarker::new() else {
        return ExitCode::FAILURE;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let platform = Mac {
        gpu: Gpu::new(),
        windows: Some(Windows {
            mtm,
            open: HashMap::new(),
            monitors: HashMap::new(),
        }),
        media: HashMap::new(),
        failed: Vec::new(),
        #[cfg(feature = "test-support")]
        fault_limits: pictures::LIMITS,
        #[cfg(feature = "test-support")]
        good_limits: pictures::LIMITS,
        found: Vec::new(),
        standing_back: None,
        show_on: None,
        // The display whose refreshes draw the frames asks for each.
        clocks: refresh::DisplayClocks::waking(refreshed),
        refreshed_at: None,
        #[cfg(feature = "test-support")]
        hand_refreshes: None,
        #[cfg(feature = "test-support")]
        virtual_displays: None,
        #[cfg(feature = "test-support")]
        virtual_menu_bar: None,
    };
    HOST.with(|h| *h.borrow_mut() = Some(Host::new(platform)));
    // SAFETY: a plain function with no user data; it only queues work on the main thread.
    unsafe {
        CGDisplayRegisterReconfigurationCallback(Some(reconfigured), std::ptr::null_mut());
    }
    if std::thread::Builder::new()
        .name("openlab-stage-reader".into())
        .spawn(read_engine)
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    if std::thread::Builder::new()
        .name("openlab-stage-frames".into())
        .spawn(frames)
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    app.run();
    ExitCode::SUCCESS
}

/// Reads the engine's lines and hands each to the main thread; the end of input ends the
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
            Ok(message) => queue_for_main(message),
            Err(warning) => send(vec![FromStage::Log {
                level: LinkLevel::Warn,
                message: warning,
            }]),
        }
    }
}

/// Test support: a probe drawn for at least this long (a fifth of the engine's answer time for
/// a ping) is said on the error output with how long it took.
#[cfg(feature = "test-support")]
const SLOW_PROBE: std::time::Duration = std::time::Duration::from_secs(1);

/// One redraw queued on the main thread at a time.
static REDRAW_QUEUED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A display's refresh asked for a frame since the main thread last took one.
static REFRESHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The timer: asks the main thread to report what became of pictures' files and to draw playing
/// pictures again, about 60 times a second.
fn frames() {
    loop {
        std::thread::sleep(FRAME_EVERY);
        queue_frame();
    }
}

/// On the display link's thread, at each refresh of the display whose refreshes draw the
/// frames (pictures on the video clock are paced by it): asks for the frame shown at the next
/// refresh. Never waits.
fn refreshed() {
    REFRESHED.store(true, std::sync::atomic::Ordering::Release);
    queue_frame();
}

/// Queues a frame on the main thread, never behind one not yet done (a slow draw skips frames).
fn queue_frame() {
    use std::sync::atomic::Ordering;
    if !REDRAW_QUEUED.swap(true, Ordering::AcqRel) {
        DispatchQueue::main().exec_async(frame_on_main);
    }
}

fn frame_on_main() {
    use std::sync::atomic::Ordering;
    REDRAW_QUEUED.store(false, Ordering::Release);
    let by_refresh = REFRESHED.swap(false, Ordering::AcqRel);
    let mut out = Vec::new();
    HOST.with(|h| {
        if let Some(host) = h.borrow_mut().as_mut() {
            let drew = host.poll(&mut out);
            let mac = host.platform_mut();
            let now = std::time::Instant::now();
            if by_refresh {
                mac.refreshed_at = Some(now);
            }
            let since = mac.refreshed_at.map(|t| now.saturating_duration_since(t));
            let due = frame_due(by_refresh, mac.clocks.driving(), since);
            if !drew && host.playing() && due {
                host.redraw(&mut out);
            }
        }
    });
    send(out);
}

/// Lines read and not yet handled on the main thread.
static INBOX: std::sync::Mutex<Vec<ToStage>> = std::sync::Mutex::new(Vec::new());

/// Queues `message` for the main thread, with one task to handle the queue at a time: the
/// lines read while it waits (one GO's plays and stops come together) are handled together and
/// drawn once, so they change on one frame.
fn queue_for_main(message: ToStage) {
    let first = match INBOX.lock() {
        Ok(mut inbox) => {
            inbox.push(message);
            inbox.len() == 1
        }
        // A panic on the main thread while it held the queue: nothing more can be drawn.
        Err(_) => end_now(),
    };
    if first {
        DispatchQueue::main().exec_async(on_main);
    }
}

fn on_main() {
    let messages = match INBOX.lock() {
        Ok(mut inbox) => std::mem::take(&mut *inbox),
        Err(_) => end_now(),
    };
    let mut out = Vec::new();
    let flow = HOST.with(|h| {
        let mut h = h.borrow_mut();
        let host = h.as_mut()?;
        let mut flow = Flow::Continue;
        for message in messages {
            flow = host.step(Some(message), &mut out);
            if flow != Flow::Continue {
                break;
            }
        }
        host.draw_due(&mut out);
        Some(flow)
    });
    send(out);
    if flow == Some(Flow::Quit) {
        std::process::exit(0);
    }
}

fn send(mut answers: Vec<FromStage>) {
    if write_all(&mut std::io::stdout().lock(), &mut answers).is_err() {
        // The engine is gone.
        end_now();
    }
}

unsafe extern "C-unwind" fn reconfigured(
    _display: CGDirectDisplayID,
    flags: CGDisplayChangeSummaryFlags,
    _user: *mut std::ffi::c_void,
) {
    if flags.contains(CGDisplayChangeSummaryFlags::BeginConfigurationFlag) {
        return;
    }
    DispatchQueue::main().exec_async(read_displays_again);
    // AppKit's screen list may not have caught up when the first read runs (a display just
    // plugged back in would stay missing until the next display event), so read once more
    // a moment later; a read that finds nothing new changes and reports nothing.
    if let Ok(later) = dispatch2::DispatchTime::try_from(SECOND_DISPLAY_READ) {
        let _ = DispatchQueue::main().after(later, read_displays_again);
    }
}

/// How long after a display change the displays are read a second time.
const SECOND_DISPLAY_READ: std::time::Duration = std::time::Duration::from_millis(500);

fn read_displays_again() {
    let mut out = Vec::new();
    HOST.with(|h| {
        if let Some(host) = h.borrow_mut().as_mut() {
            host.displays_changed(&mut out);
        }
    });
    send(out);
}

/// Test support: the host on the main thread with no windows, its stages drawn offscreen for
/// probes. A `hang` stops answering but still ends with the engine's pipe.
#[cfg(feature = "test-support")]
fn offscreen(displays: Vec<Display>, options: Offscreen) -> ExitCode {
    let mut host = Host::new(Mac {
        gpu: Gpu::new(),
        windows: None,
        media: HashMap::new(),
        failed: Vec::new(),
        fault_limits: options.fault_limits,
        good_limits: options.good_limits,
        found: Vec::new(),
        standing_back: None,
        show_on: None,
        clocks: refresh::DisplayClocks::default(),
        refreshed_at: None,
        hand_refreshes: options.display_clock.then_some(0),
        virtual_displays: Some(displays),
        virtual_menu_bar: options.menu_bar,
    });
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

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;

    fn ms(ms: u64) -> std::time::Duration {
        std::time::Duration::from_millis(ms)
    }

    /// One that draws nothing.
    fn idle() -> Mac {
        Mac {
            gpu: Err("no GPU needed".into()),
            windows: None,
            media: HashMap::new(),
            failed: Vec::new(),
            fault_limits: pictures::Limits {
                open: ms(1),
                frame: ms(2),
            },
            good_limits: pictures::Limits {
                open: ms(3),
                frame: ms(4),
            },
            found: Vec::new(),
            standing_back: None,
            show_on: None,
            clocks: refresh::DisplayClocks::default(),
            refreshed_at: None,
            hand_refreshes: None,
            virtual_displays: None,
            virtual_menu_bar: None,
        }
    }

    /// Held once however often it is asked, and let go once.
    #[test]
    fn a_show_that_runs_holds_one_activity_until_it_ends() {
        let mut mac = idle();
        for on in [true, true, false, false, true] {
            assert_eq!(mac.set_show_on(on), Ok(()));
            assert_eq!(mac.show_on.is_some(), on);
        }
    }

    /// A file a fault switch names gets the fault limits, every other file the good ones.
    #[test]
    fn fault_files_and_good_files_get_their_own_limits() {
        let mac = idle();
        let fault = mac.limits_of("/shows/openlab-test-hang-open.mov");
        assert_eq!((fault.open, fault.frame), (ms(1), ms(2)));
        let good = mac.limits_of("/shows/clip.mov");
        assert_eq!((good.open, good.frame), (ms(3), ms(4)));
    }
}
