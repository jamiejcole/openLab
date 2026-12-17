// SPDX-License-Identifier: GPL-3.0-or-later

//! Output windows: one per display with something to draw, covering it whole over every app's
//! windows and the taskbar, never activated and never taking the keys. A window takes every
//! click over its stage, so none reaches an app behind it (a click hands the keys to the
//! operator's app), and hides the pointer there. One that shows only alignment guides is
//! see-through between the lines and lets clicks through.

use std::cell::Cell;
use std::sync::Once;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST,
    LWA_ALPHA, MA_NOACTIVATE, RegisterClassExW, SET_WINDOW_POS_FLAGS, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_SHOWWINDOW, SetCursor, SetLayeredWindowAttributes,
    SetWindowPos, WM_CLOSE, WM_DISPLAYCHANGE, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEACTIVATE,
    WM_RBUTTONDOWN, WM_SETCURSOR, WM_XBUTTONDOWN, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{Interface, PCWSTR, w};

use super::chain::Chain;
use super::gpu::Device;
use super::operator;

const CLASS: PCWSTR = w!("openLabStage");
const WATCHER_CLASS: PCWSTR = w!("openLabDisplays");

/// How often a window covering its display is put over every other again: the taskbar, and an
/// app that puts itself over everything, come up over it without a word.
const COVER_EVERY: Duration = Duration::from_secs(1);

thread_local! {
    /// The displays changed (or their place, size or rate) since the main loop last asked.
    static DISPLAYS_CHANGED: Cell<bool> = const { Cell::new(false) };
}

/// Whether the displays changed since this was last asked.
pub fn take_displays_changed() -> bool {
    DISPLAYS_CHANGED.with(|c| c.replace(false))
}

/// This program, as the windows of its classes name it.
pub fn instance() -> Option<HINSTANCE> {
    // SAFETY: the handle of the running program, which is never unloaded.
    unsafe { GetModuleHandleW(None) }.ok().map(HINSTANCE::from)
}

/// The black every window of the stage host has before its first frame.
pub fn black() -> HBRUSH {
    // SAFETY: a stock object, never deleted.
    HBRUSH(unsafe { GetStockObject(BLACK_BRUSH) }.0)
}

unsafe extern "system" fn output_proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        // The click is taken, and the window stays inactive.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
            operator::hand_keys();
            LRESULT(0)
        }
        WM_SETCURSOR => {
            // SAFETY: a plain call: no pointer over a stage.
            unsafe { SetCursor(None) };
            LRESULT(1)
        }
        // Only the stage host takes an output down.
        WM_CLOSE => LRESULT(0),
        // SAFETY: the message as the system gave it to this window's procedure.
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

unsafe extern "system" fn watcher_proc(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    if message == WM_DISPLAYCHANGE {
        DISPLAYS_CHANGED.with(|c| c.set(true));
    }
    // SAFETY: as above.
    unsafe { DefWindowProcW(window, message, w, l) }
}

fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let instance = instance().unwrap_or_default();
        for (name, procedure) in [
            (
                CLASS,
                output_proc as unsafe extern "system" fn(_, _, _, _) -> _,
            ),
            (WATCHER_CLASS, watcher_proc),
        ] {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                hbrBackground: black(),
                lpszClassName: name,
                ..Default::default()
            };
            // SAFETY: a whole description with literal names; a class not made fails its
            // windows' creation, which is reported.
            unsafe { RegisterClassExW(&class) };
        }
    });
}

/// A window never shown, told when the displays change (only a top-level window is).
pub fn watch_displays() -> Result<(), String> {
    register();
    // SAFETY: a window of our own class; it lives as long as the process.
    unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            WATCHER_CLASS,
            w!("openLab"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            instance(),
            None,
        )
    }
    .map(|_| ())
    .map_err(|e| format!("no window to watch the displays with: {e}"))
}

/// A window, taken down with this.
struct Window(HWND);

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: a window of this thread's, taken down once.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

/// An output window over one display. The drawing goes before the window (fields drop in
/// order).
pub struct Output {
    /// `None` once the graphics card it was made on is gone, until the next frame.
    chain: Option<Chain>,
    size: (u32, u32),
    /// What puts a see-through window's drawing on the desktop.
    _composed: Option<(IDCompositionDevice, IDCompositionTarget)>,
    window: Window,
    /// It shows only alignment guides.
    pub overlay: bool,
    area: RECT,
    shown: bool,
    /// Under every app's windows, if it was last put there.
    back: Option<bool>,
    covered_at: Instant,
    /// A frame that found no room is still to be drawn, since when.
    pub owed: Option<Instant>,
}

fn size_of_area(area: &RECT) -> (i32, i32) {
    (area.right - area.left, area.bottom - area.top)
}

impl Output {
    /// A window over `area` of the desktop, drawn at `size` pixels, not shown before its first
    /// frame (so the desktop never flashes through it).
    pub fn open(
        device: &Device,
        area: RECT,
        size: (u32, u32),
        overlay: bool,
    ) -> Result<Self, String> {
        register();
        let mut style = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        if overlay {
            style |= WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP;
        }
        let (w, h) = size_of_area(&area);
        // SAFETY: a window of our own class.
        let window = unsafe {
            CreateWindowExW(
                style,
                CLASS,
                w!("openLab"),
                WS_POPUP,
                area.left,
                area.top,
                w,
                h,
                None,
                None,
                instance(),
                None,
            )
        }
        .map(Window)
        .map_err(|e| format!("no window on the display: {e}"))?;
        let (chain, composed) = if overlay {
            let (chain, content) = Chain::see_through(device, size)?;
            let failed = |e| format!("no see-through window on the display: {e}");
            // SAFETY: plain calls on live objects; the window is ours, and the device and the
            // target are kept with it.
            let composed = unsafe {
                SetLayeredWindowAttributes(window.0, COLORREF(0), u8::MAX, LWA_ALPHA)
                    .map_err(failed)?;
                let dxgi: IDXGIDevice = device.d3d().cast().map_err(failed)?;
                let composer: IDCompositionDevice =
                    DCompositionCreateDevice(&dxgi).map_err(failed)?;
                let target = composer
                    .CreateTargetForHwnd(window.0, true)
                    .map_err(failed)?;
                let visual = composer.CreateVisual().map_err(failed)?;
                visual.SetContent(&content).map_err(failed)?;
                target.SetRoot(&visual).map_err(failed)?;
                composer.Commit().map_err(failed)?;
                (composer, target)
            };
            (chain, Some(composed))
        } else {
            (Chain::on(device, window.0, size)?, None)
        };
        Ok(Self {
            chain: Some(chain),
            size,
            _composed: composed,
            window,
            overlay,
            area,
            shown: false,
            back: None,
            covered_at: Instant::now(),
            owed: None,
        })
    }

    /// Over `area` of the desktop, drawn at `size` pixels, from now on.
    pub fn fit(&mut self, area: RECT, size: (u32, u32)) -> Result<(), String> {
        if self.area != area {
            self.area = area;
            let (w, h) = size_of_area(&area);
            self.position(
                None,
                (area.left, area.top, w, h),
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            self.back = None;
        }
        self.size = size;
        match &mut self.chain {
            Some(chain) => chain.fit(size),
            None => Ok(()),
        }
    }

    /// What its next frame is drawn through.
    pub fn chain(&mut self, device: &Device) -> Result<&mut Chain, String> {
        match &mut self.chain {
            Some(chain) => Ok(chain),
            none => Ok(none.insert(Chain::on(device, self.window.0, self.size)?)),
        }
    }

    /// Its drawing is let go: the graphics card it was made on is gone. The window stays, so
    /// the desktop does not show meanwhile.
    pub fn forget_chain(&mut self) {
        self.chain = None;
    }

    fn position(
        &self,
        after: Option<HWND>,
        (x, y, w, h): (i32, i32, i32, i32),
        flags: SET_WINDOW_POS_FLAGS,
    ) {
        // SAFETY: a plain call on a live window of this thread's.
        unsafe {
            let _ = SetWindowPos(self.window.0, after, x, y, w, h, flags);
        }
    }

    /// Over every app's windows and the taskbar; or (`back`: a question of the app's is up, or
    /// the engine has gone silent) under every window, still over the desktop, so the operator
    /// sees the app while what the stage draws is unchanged. One that covers is put on top
    /// again now and then.
    pub fn level(&mut self, back: bool) {
        let again = !back && self.covered_at.elapsed() >= COVER_EVERY;
        if self.shown && (self.back != Some(back) || again) {
            self.place(back, SET_WINDOW_POS_FLAGS(0));
        }
    }

    /// Shown at its level, once its first frame is drawn, without being activated.
    pub fn show(&mut self, back: bool) {
        if !self.shown {
            self.shown = true;
            self.place(back, SWP_SHOWWINDOW);
        }
    }

    fn place(&mut self, back: bool, how: SET_WINDOW_POS_FLAGS) {
        let still = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOMOVE | SWP_NOSIZE;
        if back {
            self.position(Some(HWND_NOTOPMOST), (0, 0, 0, 0), still);
            self.position(Some(HWND_BOTTOM), (0, 0, 0, 0), still | how);
        } else {
            self.position(Some(HWND_TOPMOST), (0, 0, 0, 0), still | how);
        }
        self.back = Some(back);
        self.covered_at = Instant::now();
    }

    #[cfg(test)]
    pub fn handle(&self) -> HWND {
        self.window.0
    }
}
