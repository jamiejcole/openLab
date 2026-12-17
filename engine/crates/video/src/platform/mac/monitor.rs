// SPDX-License-Identifier: GPL-3.0-or-later

//! Monitor windows: a live copy of one stage in an ordinary titled window the operator can
//! move, resize and close, for building video without a second display (QLab 5 manual
//! p. 157). The stage is fitted to the window, black bars where the shapes differ.
//!
//! The window is a non-activating panel that only becomes key for a view that needs typing
//! (it has none), so clicking, moving or resizing it never activates the stage host or takes
//! the operator's keys from the app. It stays up while the app is active (a panel would
//! otherwise hide when its own app is not).
//!
//! A Float box and a clone button sit at the right of the title bar (QLab 5 manual p. 157): Float
//! keeps the window above other windows (the host lowers it again while another application is
//! in front), clone opens another window of the same stage.
//!
//! A monitor never holds an output up: it is drawn after every display, and skips a frame
//! when the window cannot be seen (minimized, covered, on another Space) or the GPU has not
//! finished its last one, so asking its layer for a drawable never waits on the window
//! server. Its layer presents without waiting for the display's refresh, so its drawables
//! come back at once.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSColor, NSControlSize, NSControlStateValueOff,
    NSControlStateValueOn, NSFloatingWindowLevel, NSImage, NSLayoutAttribute, NSNormalWindowLevel,
    NSPanel, NSTitlebarAccessoryViewController, NSView, NSWindowOcclusionState, NSWindowStyleMask,
};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_metal::{MTLCommandBuffer, MTLCommandBufferStatus, MTLPixelFormat};
use objc2_quartz_core::CAMetalLayer;
use openlab_core::stage_link::{MAX_MONITOR_COORD, MAX_MONITOR_SIDE, MonitorLayout};

use super::gpu::Gpu;
use crate::host::MonitorOpen;
#[cfg(feature = "test-support")]
use crate::monitor_layout::Frame;
use crate::monitor_layout::{LEAST_SIDE, opening_size, pixels};

/// How far each further monitor window opens from the last, so they do not hide each other.
const CASCADE: f64 = 24.0;

/// The style of a monitor window: titled, closable, resizable and minimizable, and never
/// activating the stage host.
pub fn style() -> NSWindowStyleMask {
    NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::NonactivatingPanel
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; the class has one `Cell` ivar and no
    // `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenLabMonitorTarget"]
    #[ivars = Cell<bool>]
    struct CloneTarget;

    impl CloneTarget {
        /// The clone button was pressed: told to the host at its next poll.
        #[unsafe(method(cloneMonitor:))]
        fn clone_monitor(&self, _sender: Option<&AnyObject>) {
            self.ivars().set(true);
        }
    }
);

impl CloneTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(false));
        // SAFETY: NSObject's designated initialiser on a freshly allocated instance.
        unsafe { objc2::msg_send![super(this), init] }
    }
}

/// One stage's monitor window.
pub struct Monitor {
    pub window: Retained<NSPanel>,
    layer: Retained<CAMetalLayer>,
    /// The command buffer that drew its last frame: no frame is drawn until it is done.
    last: Option<Retained<ProtocolObject<dyn MTLCommandBuffer>>>,
    float_box: Retained<NSButton>,
    /// Held for its lifetime: a button's target is not retained.
    clone_target: Retained<CloneTarget>,
    /// What the host was last told of it.
    told: Option<MonitorLayout>,
}

/// A monitor window for a stage of `stage` pixels titled `title`, built but not yet ordered
/// front: it opens as `open` says (at its frame, or at the stage's shape `opened` steps down
/// from the centre of the main screen when it has none).
pub fn build(
    mtm: MainThreadMarker,
    title: &str,
    stage: (u32, u32),
    opened: usize,
    open: &MonitorOpen,
    gpu: &Gpu,
) -> Result<Monitor, String> {
    let (window, float_box, _clone, clone_target) = panel_parts(mtm, title, stage);
    match open.frame {
        Some([x, y, w, h]) => window.setFrame_display(
            NSRect::new(
                NSPoint::new(f64::from(x), f64::from(y)),
                NSSize::new(f64::from(w), f64::from(h)),
            ),
            false,
        ),
        None => {
            window.center();
            if opened > 0 {
                let step = CASCADE * opened as f64;
                let frame = window.frame();
                window.setFrameOrigin(NSPoint::new(frame.origin.x + step, frame.origin.y - step));
            }
        }
    }
    float_box.setState(if open.float {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    window.setLevel(level_for(open.above));
    let layer = CAMetalLayer::new();
    layer.setDevice(Some(gpu.device()));
    layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    layer.setFramebufferOnly(true);
    layer.setDisplaySyncEnabled(false);
    let view = window
        .contentView()
        .ok_or("the monitor window has no content view")?;
    view.setLayer(Some(&layer));
    view.setWantsLayer(true);
    Ok(Monitor {
        window,
        layer,
        last: None,
        float_box,
        clone_target,
        told: None,
    })
}

/// The window level of a monitor: above other windows, or among them.
fn level_for(above: bool) -> isize {
    if above {
        NSFloatingWindowLevel
    } else {
        NSNormalWindowLevel
    }
}

/// The panel of a monitor window, not ordered front.
#[cfg(any(test, feature = "test-support"))]
pub fn panel(mtm: MainThreadMarker, title: &str, stage: (u32, u32)) -> Retained<NSPanel> {
    panel_parts(mtm, title, stage).0
}

/// The panel of a monitor window with its Float box and clone target, not ordered front.
fn panel_parts(
    mtm: MainThreadMarker,
    title: &str,
    stage: (u32, u32),
) -> (
    Retained<NSPanel>,
    Retained<NSButton>,
    Retained<NSButton>,
    Retained<CloneTarget>,
) {
    let (w, h) = opening_size(stage);
    let content = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h));
    let window = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc::<NSPanel>(),
        content,
        style(),
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: the window is released by our `Retained`, not by AppKit on close.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str(title));
    window.setBecomesKeyOnlyIfNeeded(true);
    window.setHidesOnDeactivate(false);
    window.setFloatingPanel(false);
    window.setContentMinSize(NSSize::new(f64::from(LEAST_SIDE), f64::from(LEAST_SIDE)));
    window.setBackgroundColor(Some(&NSColor::blackColor()));
    let target = CloneTarget::new(mtm);
    let (float_box, clone) = add_title_bar_controls(mtm, &window, &target);
    (window, float_box, clone, target)
}

/// The Float box and the clone button at the right of the title bar; the box is returned.
fn add_title_bar_controls(
    mtm: MainThreadMarker,
    window: &NSPanel,
    target: &CloneTarget,
) -> (Retained<NSButton>, Retained<NSButton>) {
    let target: &AnyObject = target;
    // SAFETY: the checkbox and button take a target and a selector the target answers
    // (`cloneMonitor:`; the checkbox has no action), and the target outlives them (held by the
    // `Monitor`).
    let (float_box, clone) = unsafe {
        let float_box = NSButton::checkboxWithTitle_target_action(
            &NSString::from_str("Float"),
            None,
            None,
            mtm,
        );
        float_box.setControlSize(NSControlSize::Small);
        let symbol = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("plus.square.on.square"),
            Some(&NSString::from_str("Clone")),
        );
        let clone = match symbol {
            Some(image) => NSButton::buttonWithImage_target_action(
                &image,
                Some(target),
                Some(sel!(cloneMonitor:)),
                mtm,
            ),
            None => NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Clone"),
                Some(target),
                Some(sel!(cloneMonitor:)),
                mtm,
            ),
        };
        clone.setToolTip(Some(&NSString::from_str("Clone")));
        (float_box, clone)
    };
    float_box.setFrame(NSRect::new(NSPoint::new(0.0, 2.0), NSSize::new(58.0, 18.0)));
    clone.setFrame(NSRect::new(
        NSPoint::new(62.0, 0.0),
        NSSize::new(30.0, 22.0),
    ));
    let holder = NSView::initWithFrame(
        mtm.alloc::<NSView>(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(96.0, 22.0)),
    );
    holder.addSubview(&float_box);
    holder.addSubview(&clone);
    let accessory = NSTitlebarAccessoryViewController::new(mtm);
    accessory.setLayoutAttribute(NSLayoutAttribute::Right);
    accessory.setView(&holder);
    window.addTitlebarAccessoryViewController(&accessory);
    (float_box, clone)
}

/// Test support: the controls of a monitor window as built, and what clicking them does.
#[cfg(feature = "test-support")]
pub struct ControlsReport {
    pub float_title: String,
    pub float_starts_off: bool,
    pub float_on_after_a_click: bool,
    pub clone_title_or_tip: String,
    /// The clone button's click reached its target once, and the press is taken once.
    pub clone_press_seen_once: bool,
    pub above_level: isize,
    pub among_level: isize,
    pub window_level_after_above: isize,
    pub window_level_after_among: isize,
}

/// Test support: builds the window of a monitor, clicks its controls and reads what happened.
#[cfg(feature = "test-support")]
pub fn controls_report(mtm: MainThreadMarker) -> ControlsReport {
    let (window, float_box, clone, target) = panel_parts(mtm, "Stage 1", (1920, 1080));
    let float_title = float_box.title().to_string();
    let float_starts_off = float_box.state() == NSControlStateValueOff;
    // SAFETY: `performClick:` on a button of ours with no sender; it sends the button's action.
    unsafe { float_box.performClick(None) };
    let float_on_after_a_click = float_box.state() == NSControlStateValueOn;
    let first = target.ivars().replace(false);
    // SAFETY: as above; its action is `cloneMonitor:` on `target`.
    unsafe { clone.performClick(None) };
    let pressed = target.ivars().replace(false);
    let again = target.ivars().replace(false);
    let clone_title_or_tip = clone.toolTip().map(|t| t.to_string()).unwrap_or_default();
    window.setLevel(level_for(true));
    let window_level_after_above = window.level();
    window.setLevel(level_for(false));
    let window_level_after_among = window.level();
    window.close();
    ControlsReport {
        float_title,
        float_starts_off,
        float_on_after_a_click,
        clone_title_or_tip,
        clone_press_seen_once: !first && pressed && !again,
        above_level: level_for(true),
        among_level: level_for(false),
        window_level_after_above,
        window_level_after_among,
    }
}

impl Monitor {
    /// Whether a frame drawn now would be seen and can be drawn without waiting: the window is
    /// on screen and not covered, and the GPU is done with the last frame.
    pub fn ready(&self) -> bool {
        let seen = self
            .window
            .occlusionState()
            .contains(NSWindowOcclusionState::Visible);
        let done = self.last.as_ref().is_none_or(|cb| {
            matches!(
                cb.status(),
                MTLCommandBufferStatus::Completed | MTLCommandBufferStatus::Error
            )
        });
        seen && done
    }

    /// Fits the layer's drawing to the window's content now (the operator may have resized
    /// it, or moved it to a display of another scale).
    pub fn fit(&self) {
        let Some(view) = self.window.contentView() else {
            return;
        };
        let size = view.frame().size;
        let (w, h) = pixels((size.width, size.height), self.window.backingScaleFactor());
        let now = self.layer.drawableSize();
        if now.width != w || now.height != h {
            self.layer.setDrawableSize(CGSize::new(w, h));
        }
    }

    pub fn layer(&self) -> &CAMetalLayer {
        &self.layer
    }

    /// The frame drawn last was drawn by `cb`.
    pub fn drawn_with(&mut self, cb: &Retained<ProtocolObject<dyn MTLCommandBuffer>>) {
        self.last = Some(cb.clone());
    }

    /// The operator closed it (its close button): it is no longer on screen and not
    /// minimized.
    pub fn closed(&self) -> bool {
        !self.window.isVisible() && !self.window.isMiniaturized()
    }

    /// The window as the operator has it: its Float box and its frame.
    pub fn layout(&self) -> MonitorLayout {
        let f = self.window.frame();
        let point = |v: f64| {
            let max = f64::from(MAX_MONITOR_COORD);
            // A NaN is 0.
            if v.is_nan() {
                0
            } else {
                v.round().clamp(-max, max) as i32
            }
        };
        let side = |v: f64| {
            if v.is_nan() {
                1
            } else {
                v.round().clamp(1.0, f64::from(MAX_MONITOR_SIDE)) as u32
            }
        };
        MonitorLayout {
            float: self.float_box.state() == NSControlStateValueOn,
            x: point(f.origin.x),
            y: point(f.origin.y),
            width: side(f.size.width),
            height: side(f.size.height),
        }
    }

    /// Its layout if the host was not told it yet (told once for a window as it is first
    /// placed), as the host's event for it.
    pub fn changed(&mut self) -> Option<MonitorLayout> {
        let now = self.layout();
        if self.told == Some(now) {
            return None;
        }
        self.told = Some(now);
        Some(now)
    }

    /// The clone button was pressed since this was last asked.
    pub fn clone_pressed(&self) -> bool {
        self.clone_target.ivars().replace(false)
    }

    /// Above other windows or among them.
    pub fn set_above(&self, above: bool) {
        let level = level_for(above);
        if self.window.level() != level {
            self.window.setLevel(level);
        }
    }

    /// Test support: ticks or clears the Float box as the operator's click would.
    #[cfg(feature = "test-support")]
    pub fn set_float(&self, float: bool) {
        self.float_box.setState(if float {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
    }

    /// Test support: moves and resizes the window as the operator would.
    #[cfg(feature = "test-support")]
    pub fn set_frame(&self, [x, y, w, h]: Frame) {
        self.window.setFrame_display(
            NSRect::new(
                NSPoint::new(f64::from(x), f64::from(y)),
                NSSize::new(f64::from(w), f64::from(h)),
            ),
            false,
        );
    }

    pub fn set_title(&self, title: &str) {
        let title = NSString::from_str(title);
        if self.window.title() != title {
            self.window.setTitle(&title);
        }
    }
}
