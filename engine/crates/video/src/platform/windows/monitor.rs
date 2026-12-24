// SPDX-License-Identifier: GPL-3.0-or-later

//! Monitor windows: a live copy of one stage in an ordinary titled window the operator can
//! move, resize and close, for building video without a second display. The stage is fitted to
//! the window, black bars where the shapes differ. A strip over the picture holds a Float box
//! (the window stays above other windows; the host lowers it again while another application is
//! in front) and a clone button (another window of the same stage).
//!
//! The windows live on a thread of their own: while the operator drags or resizes one, Windows
//! keeps that thread busy until the button is let go, and the stages must go on being drawn
//! meanwhile. The main thread orders what it wants of a window and reads what became of it
//! (`Shared`), and waits for neither; it draws into the window's picture itself.
//!
//! No window of these is ever activated, so clicking, moving or resizing one never takes the
//! operator's keys from the app. A monitor never holds an output up: it is drawn after every
//! display, and skips a frame the system has no room for.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use openlab_core::stage_link::{MAX_MONITOR_COORD, MAX_MONITOR_SIDE, MonitorLayout};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, COLOR_BTNFACE, DEFAULT_GUI_FONT, DFC_BUTTON, DFCS_BUTTONCHECK, DFCS_BUTTONPUSH,
    DFCS_CHECKED, DFCS_STATE, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DrawFrameControl,
    DrawTextW, EndPaint, FillRect, GetStockObject, GetSysColorBrush, InvalidateRect, PAINTSTRUCT,
    SelectObject, SetBkMode, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, GetSystemMetrics, GetWindowRect, HWND_MESSAGE, HWND_NOTOPMOST, HWND_TOPMOST,
    IDC_ARROW, IsIconic, LoadCursorW, MA_NOACTIVATE, MINMAXINFO, MSG, PostMessageW,
    RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, WM_APP, WM_CLOSE, WM_DPICHANGED, WM_GETMINMAXINFO, WM_LBUTTONDOWN,
    WM_MOUSEACTIVATE, WM_MOVING, WM_PAINT, WM_SIZING, WM_WINDOWPOSCHANGED, WNDCLASSEXW, WS_CHILD,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::chain::Chain;
use super::gpu::Device;
use super::output::{black, instance};
use crate::host::MonitorOpen;
use crate::monitor_layout::{Frame, LEAST_SIDE, opening_size, pixels};

const WINDOW_CLASS: PCWSTR = w!("openLabMonitor");
const VIEW_CLASS: PCWSTR = w!("openLabMonitorPicture");
const CONTROL_CLASS: PCWSTR = w!("openLabMonitorControl");

/// Sent to the thread's control window: orders wait.
const ORDERS: u32 = WM_APP;

/// How far each further monitor window opens from the last, so they do not hide each other.
const CASCADE: i32 = 24;
/// The strip's height, and its Float box's and clone button's places from its right edge (left
/// and right), in points.
const STRIP: i32 = 28;
const FLOAT: (i32, i32) = (138, 74);
const CLONE: (i32, i32) = (68, 6);

/// What the main thread and the windows' thread know of one window.
#[derive(Default)]
struct Shared {
    /// The window, and the part of it the stage is drawn in; 0 before they are there and once
    /// they are gone.
    window: AtomicIsize,
    view: AtomicIsize,
    /// The picture's size in pixels: the width in the upper half.
    size: AtomicU64,
    /// It is on the taskbar only.
    minimized: AtomicBool,
    /// The operator closed it, or it could not be made.
    closed: AtomicBool,
    /// The clone button was pressed and the host not told yet.
    clone: AtomicBool,
    float: AtomicBool,
    /// Its frame on the desktop as it was last placed (`frame_of`).
    frame: Mutex<Option<Frame>>,
}

impl Shared {
    /// The window; none (which every call refuses) before it is there.
    fn window(&self) -> HWND {
        window(self.window.load(Ordering::Acquire))
    }
}

/// What the main thread wants of a window; a window's are carried out in order, so whatever
/// follows its opening finds it there.
enum Order {
    Open(Arc<Shared>, String, (u32, u32), i32, MonitorOpen),
    Title(Arc<Shared>, String),
    Above(Arc<Shared>, bool),
    Raise(Arc<Shared>),
    Close(Arc<Shared>),
}

/// The thread the monitor windows live on; started with the first window.
pub struct Monitors {
    orders: Sender<Order>,
    /// The window its orders are announced to.
    control: isize,
}

impl Monitors {
    pub fn start() -> Result<Self, String> {
        let (orders, waiting) = channel();
        let (ready, started) = channel();
        std::thread::Builder::new()
            .name("openlab-stage-monitors".into())
            .spawn(move || live(waiting, &ready))
            .map_err(|e| format!("no thread for monitor windows ({e})"))?;
        let control = (started.recv())
            .ok()
            .filter(|control| *control != 0)
            .ok_or("the monitor windows' thread did not start")?;
        Ok(Self { orders, control })
    }

    fn order(&self, order: Order) {
        if self.orders.send(order).is_ok() {
            // SAFETY: a message to a window of ours, posted: nothing waits for its thread.
            unsafe {
                let _ = PostMessageW(Some(window(self.control)), ORDERS, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// A window for a stage of `stage` pixels titled `title`: at its frame, or at the stage's
    /// shape `opened` steps down from the centre of the main display when it has none.
    pub fn open(
        &self,
        title: &str,
        stage: (u32, u32),
        opened: usize,
        open: &MonitorOpen,
    ) -> Monitor {
        let shared = Arc::new(Shared::default());
        shared.float.store(open.float, Ordering::Release);
        let step = i32::try_from(opened.min(64)).unwrap_or(0) * CASCADE;
        self.order(Order::Open(
            Arc::clone(&shared),
            title.to_owned(),
            stage,
            step,
            *open,
        ));
        Monitor {
            shared,
            chain: None,
            title: title.to_owned(),
            above: open.above,
            told: None,
        }
    }

    /// Brings the window to the front, without the keys.
    pub fn raise(&self, m: &Monitor) {
        self.order(Order::Raise(Arc::clone(&m.shared)));
    }

    pub fn close(&self, mut m: Monitor) {
        // What draws in the window goes before it.
        m.chain = None;
        // One closed before its window was made takes itself down as it opens.
        m.shared.closed.store(true, Ordering::Release);
        self.order(Order::Close(m.shared));
    }

    /// Above other windows or among them.
    pub fn set_above(&self, m: &mut Monitor, above: bool) {
        if m.above != above {
            m.above = above;
            self.order(Order::Above(Arc::clone(&m.shared), above));
        }
    }

    pub fn set_title(&self, m: &mut Monitor, title: &str) {
        if m.title != title {
            title.clone_into(&mut m.title);
            self.order(Order::Title(Arc::clone(&m.shared), title.to_owned()));
        }
    }
}

/// One stage's monitor window, as the main thread draws it.
pub struct Monitor {
    shared: Arc<Shared>,
    chain: Option<Chain>,
    title: String,
    above: bool,
    /// What the host was last told of it.
    told: Option<MonitorLayout>,
}

impl Monitor {
    /// What its next frame is drawn through, fitted to the window now, or `None` when a frame
    /// drawn now would not be seen or would have to wait.
    pub fn chain(&mut self, device: &Device) -> Result<Option<&mut Chain>, String> {
        let view = self.shared.view.load(Ordering::Acquire);
        if view == 0 || self.closed() || self.shared.minimized.load(Ordering::Acquire) {
            return Ok(None);
        }
        let size = self.size();
        let chain = match &mut self.chain {
            Some(chain) => chain,
            none => match Chain::on(device, window(view), size) {
                Ok(chain) => none.insert(chain),
                // The operator closed it meanwhile.
                Err(_) if self.shared.closed.load(Ordering::Acquire) => return Ok(None),
                Err(why) => return Err(why),
            },
        };
        if !chain.has_room() {
            return Ok(None);
        }
        chain.fit(size)?;
        Ok(Some(chain))
    }

    /// The pixels its next frame is drawn at.
    pub fn size(&self) -> (u32, u32) {
        let size = self.shared.size.load(Ordering::Acquire);
        // At one pixel a point: the window's size is in pixels already.
        let (w, h) = pixels(
            (f64::from((size >> 32) as u32), f64::from(size as u32)),
            1.0,
        );
        (w as u32, h as u32)
    }

    /// Its drawing is let go: the graphics card it was made on is gone.
    pub fn forget_chain(&mut self) {
        self.chain = None;
    }

    /// The operator closed it.
    pub fn closed(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire)
    }

    /// The clone button was pressed since this was last asked.
    pub fn clone_pressed(&self) -> bool {
        self.shared.clone.swap(false, Ordering::AcqRel)
    }

    /// Its Float box and frame if the host was not told them yet (told once for a window as it
    /// is first placed).
    pub fn changed(&mut self) -> Option<MonitorLayout> {
        let [x, y, w, h] = (*self
            .shared
            .frame
            .lock()
            .unwrap_or_else(PoisonError::into_inner))?;
        let side = |v: i32| u32::try_from(v).unwrap_or(1).clamp(1, MAX_MONITOR_SIDE);
        let now = MonitorLayout {
            float: self.shared.float.load(Ordering::Acquire),
            x: x.clamp(-MAX_MONITOR_COORD, MAX_MONITOR_COORD),
            y: y.clamp(-MAX_MONITOR_COORD, MAX_MONITOR_COORD),
            width: side(w),
            height: side(h),
        };
        if self.told == Some(now) {
            return None;
        }
        self.told = Some(now);
        Some(now)
    }
}

fn window(handle: isize) -> HWND {
    HWND(handle as *mut std::ffi::c_void)
}

/// The main display's height, which a frame's place is told from.
fn main_height() -> i32 {
    // SAFETY: a plain query.
    unsafe { GetSystemMetrics(SM_CYSCREEN) }
}

/// A place on the desktop as the stage link tells a frame: x, y (its bottom left corner, up
/// from the bottom of the main display), width, height.
pub fn frame_of(area: &RECT, main_height: i32) -> Frame {
    [
        area.left,
        main_height.saturating_sub(area.bottom),
        area.right.saturating_sub(area.left),
        area.bottom.saturating_sub(area.top),
    ]
}

/// The left and top of the window a frame stands for.
fn corner_of([x, y, _, h]: Frame, main_height: i32) -> (i32, i32) {
    (x, main_height.saturating_sub(y).saturating_sub(h))
}

/// `points` at a window's scale of `dpi` dots an inch.
fn scaled(points: i32, dpi: u32) -> i32 {
    points.saturating_mul(i32::try_from(dpi).unwrap_or(96)) / 96
}

// ---- The windows' own thread.

thread_local! {
    static WAITING: RefCell<Option<Receiver<Order>>> = const { RefCell::new(None) };
    static OPEN: RefCell<Vec<(isize, Arc<Shared>)>> = const { RefCell::new(Vec::new()) };
}

/// The thread: its windows' messages until the process ends.
fn live(waiting: Receiver<Order>, ready: &Sender<isize>) {
    WAITING.with(|w| *w.borrow_mut() = Some(waiting));
    register();
    // SAFETY: a window of our own class that only takes messages.
    let control = unsafe {
        CreateWindowExW(
            Default::default(),
            CONTROL_CLASS,
            w!("openLab"),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            instance(),
            None,
        )
    };
    let Ok(control) = control else {
        let _ = ready.send(0);
        return;
    };
    let _ = ready.send(control.0 as isize);
    let mut message = MSG::default();
    // SAFETY: this thread's own messages, taken and passed on to its windows.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn register() {
    // SAFETY: a system cursor.
    let arrow = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
    for (name, procedure) in [
        (
            WINDOW_CLASS,
            window_proc as unsafe extern "system" fn(_, _, _, _) -> _,
        ),
        (VIEW_CLASS, view_proc),
        (CONTROL_CLASS, control_proc),
    ] {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(procedure),
            hInstance: instance().unwrap_or_default(),
            hCursor: arrow,
            hbrBackground: black(),
            lpszClassName: name,
            ..Default::default()
        };
        // SAFETY: a whole description with literal names; a class not made fails its windows'
        // creation, which is told as a window closed.
        unsafe { RegisterClassExW(&class) };
    }
}

/// A picture's window: every message as the system handles it (a click passes to the window it
/// is in, which takes it).
unsafe extern "system" fn view_proc(view: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the message as the system gave it to this window's procedure.
    unsafe { DefWindowProcW(view, message, w, l) }
}

unsafe extern "system" fn control_proc(
    control: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    if message == ORDERS {
        // Taken one at a time: carrying one out sends messages to this thread's windows.
        while let Some(order) =
            WAITING.with(|w| w.borrow().as_ref().and_then(|w| w.try_recv().ok()))
        {
            carry_out(order);
        }
        return LRESULT(0);
    }
    // SAFETY: the message as the system gave it to this window's procedure.
    unsafe { DefWindowProcW(control, message, w, l) }
}

fn carry_out(order: Order) {
    let still = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
    // SAFETY: plain calls on windows of this thread's; one gone meanwhile makes them fail.
    unsafe {
        match order {
            Order::Open(shared, title, stage, step, open) => {
                if let Err(_gone) = build(&shared, &title, stage, step, &open) {
                    shared.closed.store(true, Ordering::Release);
                }
            }
            Order::Title(shared, title) => {
                let _ = SetWindowTextW(shared.window(), &HSTRING::from(title));
            }
            Order::Above(shared, above) => {
                let after = if above { HWND_TOPMOST } else { HWND_NOTOPMOST };
                let _ = SetWindowPos(shared.window(), Some(after), 0, 0, 0, 0, still);
            }
            Order::Raise(shared) => {
                let w = shared.window();
                if IsIconic(w).as_bool() {
                    let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
                }
                // Over the other apps' windows: the system lets a background process do that
                // only by way of the windows that stay on top.
                let float = shared.float.load(Ordering::Acquire);
                let _ = SetWindowPos(w, Some(HWND_TOPMOST), 0, 0, 0, 0, still);
                if !float {
                    let _ = SetWindowPos(w, Some(HWND_NOTOPMOST), 0, 0, 0, 0, still);
                }
            }
            Order::Close(shared) => {
                let _ = DestroyWindow(shared.window());
                OPEN.with(|o| {
                    o.borrow_mut()
                        .retain(|(_, open)| !Arc::ptr_eq(open, &shared))
                });
            }
        }
    }
}

fn build(
    shared: &Arc<Shared>,
    title: &str,
    stage: (u32, u32),
    step: i32,
    open: &MonitorOpen,
) -> windows::core::Result<()> {
    if shared.closed.load(Ordering::Acquire) {
        return Ok(());
    }
    let (style, ex_style) = (WS_OVERLAPPEDWINDOW, WS_EX_NOACTIVATE | WS_EX_APPWINDOW);
    // SAFETY: windows of our own classes, made and placed on this thread; every out parameter
    // is a local.
    unsafe {
        let made = CreateWindowExW(
            ex_style,
            WINDOW_CLASS,
            &HSTRING::from(title),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            None,
            None,
            instance(),
            None,
        )?;
        let view = CreateWindowExW(
            Default::default(),
            VIEW_CLASS,
            w!(""),
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            0,
            0,
            Some(made),
            None,
            instance(),
            None,
        );
        let view = match view {
            Ok(view) => view,
            Err(e) => {
                let _ = DestroyWindow(made);
                return Err(e);
            }
        };
        OPEN.with(|o| o.borrow_mut().push((made.0 as isize, Arc::clone(shared))));
        shared.view.store(view.0 as isize, Ordering::Release);
        let (x, y, w, h) = match open.frame {
            Some(frame) => {
                let (x, y) = corner_of(frame, main_height());
                (x, y, frame[2], frame[3])
            }
            None => {
                let dpi = GetDpiForWindow(made);
                let (w, h) = opening_size(stage);
                let mut outer = RECT {
                    left: 0,
                    top: 0,
                    right: scaled(w.round() as i32, dpi),
                    bottom: scaled(h.round() as i32 + STRIP, dpi),
                };
                AdjustWindowRectExForDpi(&mut outer, style, false, ex_style, dpi)?;
                let (w, h) = (outer.right - outer.left, outer.bottom - outer.top);
                let step = scaled(step, dpi);
                (
                    (GetSystemMetrics(SM_CXSCREEN) - w) / 2 + step,
                    (main_height() - h) / 2 + step,
                    w,
                    h,
                )
            }
        };
        let after = if open.above {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        // Told as there only once it is placed: the first frame told is where it opened.
        SetWindowPos(
            made,
            Some(after),
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )?;
        placed(made, shared);
        shared.window.store(made.0 as isize, Ordering::Release);
    }
    Ok(())
}

fn shared_of(w: HWND) -> Option<Arc<Shared>> {
    OPEN.with(|o| {
        (o.borrow().iter())
            .find(|(open, _)| *open == w.0 as isize)
            .map(|(_, shared)| Arc::clone(shared))
    })
}

/// The window was moved or resized: its picture fills it under the strip, and the main thread
/// is told.
fn placed(w: HWND, shared: &Shared) {
    let (mut outer, mut inner) = (RECT::default(), RECT::default());
    // SAFETY: plain calls on a window of this thread's and its child, with locals to fill.
    unsafe {
        let minimized = IsIconic(w).as_bool();
        shared.minimized.store(minimized, Ordering::Release);
        if minimized || GetWindowRect(w, &mut outer).is_err() {
            return;
        }
        if GetClientRect(w, &mut inner).is_err() {
            return;
        }
        let strip = scaled(STRIP, GetDpiForWindow(w));
        let (width, height) = (inner.right.max(1), (inner.bottom - strip).max(1));
        let view = window(shared.view.load(Ordering::Acquire));
        let _ = SetWindowPos(
            view,
            None,
            0,
            strip,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
        shared.size.store(
            (u64::from(width.unsigned_abs()) << 32) | u64::from(height.unsigned_abs()),
            Ordering::Release,
        );
        let _ = InvalidateRect(Some(w), None, true);
    }
    *shared.frame.lock().unwrap_or_else(PoisonError::into_inner) =
        Some(frame_of(&outer, main_height()));
}

/// A control's place in a strip `width` pixels wide at `dpi`.
fn control((from, to): (i32, i32), width: i32, dpi: u32) -> RECT {
    RECT {
        left: width - scaled(from, dpi),
        top: scaled(4, dpi),
        right: width - scaled(to, dpi),
        bottom: scaled(STRIP - 4, dpi),
    }
}

unsafe extern "system" fn window_proc(
    w: HWND,
    message: u32,
    wide: WPARAM,
    long: LPARAM,
) -> LRESULT {
    let Some(shared) = shared_of(w) else {
        // SAFETY: the message as the system gave it to this window's procedure.
        return unsafe { DefWindowProcW(w, message, wide, long) };
    };
    // SAFETY: plain calls on a window of this thread's; each message's parameters are read as
    // the system documents them for that message, and only while it is handled.
    unsafe {
        match message {
            // The click is taken, and the window stays inactive.
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_LBUTTONDOWN => {
                let at = POINT {
                    x: i32::from(long.0 as i16),
                    y: i32::from((long.0 >> 16) as i16),
                };
                pressed(w, &shared, at);
                return LRESULT(0);
            }
            // An inactive window is only moved once the button is let go: moved along here.
            WM_MOVING | WM_SIZING => {
                let to = &*(long.0 as *const RECT);
                let _ = SetWindowPos(
                    w,
                    None,
                    to.left,
                    to.top,
                    to.right - to.left,
                    to.bottom - to.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                return LRESULT(1);
            }
            WM_WINDOWPOSCHANGED => {
                placed(w, &shared);
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                let to = &*(long.0 as *const RECT);
                let _ = SetWindowPos(
                    w,
                    None,
                    to.left,
                    to.top,
                    to.right - to.left,
                    to.bottom - to.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                return LRESULT(0);
            }
            WM_GETMINMAXINFO => {
                let dpi = GetDpiForWindow(w);
                let mut least = RECT {
                    left: 0,
                    top: 0,
                    right: scaled(LEAST_SIDE.max(FLOAT.0 + 6), dpi),
                    bottom: scaled(LEAST_SIDE + STRIP, dpi),
                };
                let _ = AdjustWindowRectExForDpi(
                    &mut least,
                    WS_OVERLAPPEDWINDOW,
                    false,
                    WS_EX_NOACTIVATE,
                    dpi,
                );
                (*(long.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                    x: least.right - least.left,
                    y: least.bottom - least.top,
                };
                return LRESULT(0);
            }
            WM_PAINT => {
                paint(w, shared.float.load(Ordering::Acquire));
                return LRESULT(0);
            }
            WM_CLOSE => {
                // The main thread lets go of its drawing and then orders the window down.
                shared.closed.store(true, Ordering::Release);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(w, message, wide, long)
    }
}

/// The strip was clicked at `at`.
fn pressed(w: HWND, shared: &Shared, at: POINT) {
    let mut inner = RECT::default();
    // SAFETY: plain calls on a window of this thread's.
    let dpi = unsafe {
        if GetClientRect(w, &mut inner).is_err() {
            return;
        }
        GetDpiForWindow(w)
    };
    let on = |place: (i32, i32)| {
        let r = control(place, inner.right, dpi);
        (r.left..r.right).contains(&at.x) && (r.top..r.bottom).contains(&at.y)
    };
    if on(FLOAT) {
        shared.float.fetch_xor(true, Ordering::AcqRel);
    } else if on(CLONE) {
        shared.clone.store(true, Ordering::Release);
    }
    // SAFETY: as above.
    unsafe {
        let _ = InvalidateRect(Some(w), None, true);
    }
}

/// Draws the strip: the Float box and the clone button.
fn paint(w: HWND, float: bool) {
    let (mut held, mut inner) = (PAINTSTRUCT::default(), RECT::default());
    // SAFETY: a paint begun and ended on a window of this thread's, with system brushes and
    // fonts (never deleted) and text and places alive for their calls.
    unsafe {
        let to = BeginPaint(w, &mut held);
        let _ = GetClientRect(w, &mut inner);
        let dpi = GetDpiForWindow(w);
        let strip = RECT {
            bottom: scaled(STRIP, dpi),
            ..inner
        };
        FillRect(to, &strip, GetSysColorBrush(COLOR_BTNFACE));
        SelectObject(to, GetStockObject(DEFAULT_GUI_FONT));
        SetBkMode(to, TRANSPARENT);
        let float_place = control(FLOAT, inner.right, dpi);
        let side = scaled(14, dpi);
        let top = (float_place.top + float_place.bottom - side) / 2;
        let mut tick = RECT {
            left: float_place.left,
            top,
            right: float_place.left + side,
            bottom: top + side,
        };
        let checked = if float { DFCS_CHECKED } else { DFCS_STATE(0) };
        let _ = DrawFrameControl(to, &mut tick, DFC_BUTTON, DFCS_BUTTONCHECK | checked);
        let mut words = RECT {
            left: tick.right + scaled(5, dpi),
            ..float_place
        };
        let mut text: Vec<u16> = "Float".encode_utf16().collect();
        DrawTextW(
            to,
            &mut text,
            &mut words,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        let mut button = control(CLONE, inner.right, dpi);
        let _ = DrawFrameControl(to, &mut button, DFC_BUTTON, DFCS_BUTTONPUSH);
        let mut text: Vec<u16> = "Clone".encode_utf16().collect();
        DrawTextW(
            to,
            &mut text,
            &mut button,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        let _ = EndPaint(w, &held);
    }
}

/// Test support: what the operator does to a window.
#[cfg(feature = "test-support")]
impl Monitors {
    /// Clicks the Float box if it is not as `float` says.
    pub fn set_float(&self, m: &Monitor, float: bool) {
        if m.shared.float.load(Ordering::Acquire) != float {
            self.click(m, FLOAT);
        }
    }

    /// Clicks the middle of a control of the strip.
    fn click(&self, m: &Monitor, place: (i32, i32)) {
        let mut inner = RECT::default();
        let w = m.shared.window();
        // SAFETY: plain calls on a window of ours; the click is posted as the system posts one.
        unsafe {
            let _ = GetClientRect(w, &mut inner);
            let r = control(place, inner.right, GetDpiForWindow(w));
            let at = ((r.top + r.bottom) / 2) << 16 | ((r.left + r.right) / 2);
            let _ = PostMessageW(Some(w), WM_LBUTTONDOWN, WPARAM(0), LPARAM(at as isize));
        }
    }

    pub fn set_frame(&self, m: &Monitor, frame: Frame) {
        let (x, y) = corner_of(frame, main_height());
        // SAFETY: a plain call on a window of ours.
        unsafe {
            let _ = SetWindowPos(
                m.shared.window(),
                None,
                x,
                y,
                frame[2],
                frame[3],
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};

    /// Waits (a bounded while) until the windows' own thread has done what was asked.
    fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..1000 {
            if done() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("{what} never happened");
    }

    /// A monitor window opens at its stage's shape with its title, without taking the keys; its
    /// Float box and clone button answer a click, a move is told once, and closing it says so.
    #[test]
    fn a_monitor_window_opens_moves_floats_clones_and_closes() {
        // SAFETY: a plain query.
        let keys = unsafe { GetForegroundWindow() };
        let monitors = Monitors::start().unwrap();
        let open = MonitorOpen {
            float: false,
            above: false,
            frame: None,
        };
        let mut m = monitors.open("Stage 1", (1920, 1080), 0, &open);
        until("the window opening", || !m.shared.window().is_invalid());
        let mut title = [0u16; 32];
        // SAFETY: a plain query of a live window into a local.
        let n = unsafe { GetWindowTextW(m.shared.window(), &mut title) };
        assert_eq!(String::from_utf16_lossy(&title[..n as usize]), "Stage 1");
        // SAFETY: a plain query.
        assert_eq!(unsafe { GetForegroundWindow() }, keys);
        let size = m.shared.size.load(Ordering::Acquire);
        let (w, h) = ((size >> 32) as f64, f64::from(size as u32));
        assert!((w / h - 16.0 / 9.0).abs() < 0.02, "{w} x {h}");
        assert!(!m.changed().unwrap().float);
        assert_eq!(m.changed(), None, "told once");

        monitors.set_float(&m, true);
        until("the tick", || m.changed().is_some_and(|l| l.float));
        monitors.click(&m, CLONE);
        until("the clone button", || m.clone_pressed());
        assert!(!m.clone_pressed(), "taken once");

        monitors.set_frame(&m, [40, 60, 500, 400]);
        until("the move", || {
            m.changed()
                .is_some_and(|l| (l.x, l.y, l.width, l.height) == (40, 60, 500, 400))
        });
        // SAFETY: what the window's close box sends, to a live window.
        unsafe {
            let w = Some(m.shared.window());
            PostMessageW(w, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        until("the close", || m.closed());
        monitors.close(m);
    }

    /// A frame crosses the link with its bottom left corner up from the main display's bottom,
    /// and comes back to the same place.
    #[test]
    fn a_frame_is_told_up_from_the_bottom_of_the_main_display() {
        let area = RECT {
            left: 100,
            top: 50,
            right: 740,
            bottom: 450,
        };
        let frame = frame_of(&area, 1080);
        assert_eq!(frame, [100, 630, 640, 400]);
        assert_eq!(corner_of(frame, 1080), (100, 50));
    }
}
