// SPDX-License-Identifier: GPL-3.0-or-later

//! openLab's icon on every window: the title bar's and the taskbar's.
//!
//! The toolkit puts its own icon on the first window unless it is given one, gives the others
//! only the small one, and scales the one picture it was given to every size. So each window is
//! made by [`builder`], which carries openLab's artwork, and on Windows [`keep`] then gives each
//! window the artwork made for the sizes its own monitor draws (16 and 32 pixels, 24 and 48 at
//! 150 %).

use std::sync::Arc;

use eframe::egui::{Color32, ColorImage, IconData, ViewportBuilder};

/// The program's own icon file, which holds the artwork drawn at several sizes.
const ICO: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../windows/openLab.ico"
));

/// The size a window is made with; [`keep`] puts the exact ones in its place.
const MADE_WITH: usize = 64;

/// What every window of the app is built from.
pub fn builder() -> ViewportBuilder {
    ViewportBuilder::default().with_icon(icon())
}

/// The icon a window is made with, decoded once.
fn icon() -> Arc<IconData> {
    static ICON: std::sync::OnceLock<Arc<IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let Some(image) = artwork(MADE_WITH) else {
            crate::applog::log("the window icon could not be read");
            return Arc::default();
        };
        let [width, height] = image.resolution();
        Arc::new(IconData {
            rgba: image
                .pixels()
                .iter()
                .flat_map(Color32::to_srgba_unmultiplied)
                .collect(),
            width: width as u32,
            height: height as u32,
        })
    })
    .clone()
}

/// The artwork `size` pixels square: the file's own drawing of that size, else one at least twice
/// as large brought down, which keeps its edges cleaner than one just over the size would.
fn artwork(size: usize) -> Option<ColorImage> {
    let mut drawings = drawings(ICO);
    drawings.sort_by_key(|(width, _)| *width);
    let (_, bytes) = drawings
        .iter()
        .find(|(width, _)| *width == size)
        .or_else(|| drawings.iter().find(|(width, _)| *width >= size * 2))
        .or_else(|| drawings.last())?;
    let image = super::about::decode(bytes)?;
    if image.resolution() == [size, size] {
        return Some(image);
    }
    reduced(&image, size)
}

/// The PNG drawings of an icon file, each with its width.
fn drawings(ico: &[u8]) -> Vec<(usize, &[u8])> {
    let word = |at: usize| Some(u32::from_le_bytes(*ico.get(at..)?.first_chunk()?) as usize);
    let count = ico.get(4).copied().map_or(0, usize::from);
    (0..count)
        .filter_map(|i| {
            let entry = 6 + 16 * i;
            // A width of 0 is 256.
            let width = match ico.get(entry).copied()? {
                0 => 256,
                w => usize::from(w),
            };
            let (length, start) = (word(entry + 8)?, word(entry + 12)?);
            Some((width, ico.get(start..start.checked_add(length)?)?))
        })
        .collect()
}

/// `image` at `size` pixels square, each pixel the mean of what it covers.
fn reduced(image: &ColorImage, size: usize) -> Option<ColorImage> {
    let [width, height] = image.resolution();
    if size == 0 || width == 0 || height == 0 {
        return None;
    }
    let mut pixels = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            // Lengths in parts of a drawn pixel, so all of this is whole numbers.
            let (mut sum, mut whole) = ([0_u64; 4], 0_u64);
            for (sy, tall) in covered(y, size, height) {
                for (sx, wide) in covered(x, size, width) {
                    let part = (tall * wide) as u64;
                    let colour = image.pixels().get(sy * width + sx)?.to_array();
                    for (total, channel) in sum.iter_mut().zip(colour) {
                        *total += part * u64::from(channel);
                    }
                    whole += part;
                }
            }
            let [r, g, b, a] = sum.map(|s| ((s + whole / 2) / whole.max(1)).min(255) as u8);
            pixels.push(Color32::from_rgba_premultiplied(r, g, b, a));
        }
    }
    Some(ColorImage::new([size, size], pixels))
}

/// The pixels of `from` that pixel `at` of `to` covers, each with how much of it.
fn covered(at: usize, to: usize, from: usize) -> impl Iterator<Item = (usize, usize)> {
    let (start, end) = (at * from, (at + 1) * from);
    (start / to..end.div_ceil(to)).map(move |s| (s, end.min((s + 1) * to) - start.max(s * to)))
}

/// Gives each window of this thread openLab's icon at the sizes its monitor draws. Called after
/// the windows are drawn: it changes only a window that is new, that moved to a monitor of
/// another scale, or whose icon the toolkit set again.
pub fn keep() {
    #[cfg(windows)]
    system::keep();
}

/// What is wrong with the icons of this thread's windows, for the installed app's own check.
/// `None` when each has openLab's (and off Windows, where a window has none).
pub fn fault() -> Option<String> {
    #[cfg(windows)]
    return system::fault();
    #[cfg(not(windows))]
    None
}

/// `image` as the system reads an icon from memory: a bitmap header of twice the height, the
/// pixels from the bottom row up, then a mask of one bit a pixel (unused: the pixels have alpha).
#[cfg(any(windows, test))]
fn resource(image: &ColorImage) -> Vec<u8> {
    let [width, height] = image.resolution();
    let mask = width.div_ceil(32) * 4 * height;
    let mut out = Vec::with_capacity(40 + width * height * 4 + mask);
    out.extend(40_u32.to_le_bytes());
    out.extend((width as i32).to_le_bytes());
    out.extend((height as i32 * 2).to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(32_u16.to_le_bytes());
    out.extend([0; 24]);
    for row in image.pixels().chunks(width.max(1)).rev() {
        for pixel in row {
            let [r, g, b, a] = pixel.to_srgba_unmultiplied();
            out.extend([b, g, r, a]);
        }
    }
    out.resize(out.len() + mask, 0);
    out
}

#[cfg(windows)]
mod system {
    use std::cell::RefCell;
    use std::ffi::c_void;

    type Hwnd = *mut c_void;

    const WM_GETICON: u32 = 0x7F;
    const WM_SETICON: u32 = 0x80;
    /// The version every icon resource names.
    const ICON_VERSION: u32 = 0x0003_0000;
    /// Which icon, and its width at 96 dots an inch: the title bar's, then the taskbar's.
    const KINDS: [(usize, u32); 2] = [(0, 16), (1, 32)];
    /// The class the toolkit gives its windows; a dialog of the system's has another.
    const CLASS: &str = "Window Class";

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumThreadWindows(
            thread: u32,
            each: unsafe extern "system" fn(Hwnd, isize) -> i32,
            data: isize,
        ) -> i32;
        fn GetClassNameW(window: Hwnd, name: *mut u16, room: i32) -> i32;
        fn SendMessageW(window: Hwnd, message: u32, w: usize, l: isize) -> isize;
        fn CreateIconFromResourceEx(
            bits: *const u8,
            size: u32,
            icon: i32,
            version: u32,
            width: i32,
            height: i32,
            flags: u32,
        ) -> *mut c_void;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    thread_local! {
        /// The icons made so far, by width; 0 for one that could not be made. A handful of sizes,
        /// kept as long as the app: a window may still show one.
        static MADE: RefCell<Vec<(u32, isize)>> = const { RefCell::new(Vec::new()) };
    }

    pub fn keep() {
        for window in windows() {
            for (kind, icon) in wanted(window) {
                if icon != 0 && shown(window, kind) != icon {
                    // SAFETY: a window of this thread found just now, and an icon that lives as
                    // long as the app.
                    unsafe { SendMessageW(window, WM_SETICON, kind, icon) };
                }
            }
        }
    }

    pub fn fault() -> Option<String> {
        let windows = windows();
        if windows.is_empty() {
            return Some("no window of the app's was found to look at its icon".into());
        }
        let bad = |w: &Hwnd| {
            wanted(*w)
                .iter()
                .any(|(kind, icon)| *icon == 0 || shown(*w, *kind) != *icon)
        };
        let count = windows.iter().filter(|w| bad(w)).count();
        (count > 0).then(|| format!("{count} windows do not show openLab's icon"))
    }

    fn shown(window: Hwnd, kind: usize) -> isize {
        // SAFETY: a window of this thread found just now; the message only reads.
        unsafe { SendMessageW(window, WM_GETICON, kind, 0) }
    }

    /// The icons `window` should have on the monitor it is on.
    fn wanted(window: Hwnd) -> [(usize, isize); 2] {
        let dots = dots_per_inch(window);
        KINDS.map(|(kind, width)| (kind, icon((width * dots + 48) / 96)))
    }

    /// The icon `size` pixels wide, made the first time it is asked for.
    pub fn icon(size: u32) -> isize {
        let made = MADE.with_borrow(|m| m.iter().find(|(s, _)| *s == size).map(|(_, i)| *i));
        made.unwrap_or_else(|| {
            let icon = make(size);
            if icon == 0 {
                crate::applog::log(&format!("no window icon of {size} pixels could be made"));
            }
            MADE.with_borrow_mut(|m| m.push((size, icon)));
            icon
        })
    }

    fn make(size: u32) -> isize {
        let Some(image) = super::artwork(size as usize) else {
            return 0;
        };
        let bits = super::resource(&image);
        // SAFETY: the bytes are a whole icon image of this size and only read during the call.
        let icon = unsafe {
            CreateIconFromResourceEx(
                bits.as_ptr(),
                bits.len() as u32,
                1,
                ICON_VERSION,
                size as i32,
                size as i32,
                0,
            )
        };
        icon as isize
    }

    /// The toolkit's windows on this thread, which draws them all.
    fn windows() -> Vec<Hwnd> {
        unsafe extern "system" fn each(window: Hwnd, found: isize) -> i32 {
            // SAFETY: `found` is the vector below, borrowed by nothing else during the call.
            let found = unsafe { &mut *(found as *mut Vec<Hwnd>) };
            found.push(window);
            1
        }
        let mut found: Vec<Hwnd> = Vec::new();
        // SAFETY: the callback only adds to `found`, which outlives the call.
        unsafe { EnumThreadWindows(GetCurrentThreadId(), each, (&raw mut found) as isize) };
        found.retain(|w| class(*w) == CLASS);
        found
    }

    fn class(window: Hwnd) -> String {
        let mut name = [0_u16; 64];
        // SAFETY: the buffer is as long as the call is told.
        let length = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) };
        let length = usize::try_from(length).unwrap_or(0);
        String::from_utf16_lossy(name.get(..length).unwrap_or_default())
    }

    /// The scale of the window's monitor, 96 being 100 %. The call is looked up, not linked: the
    /// first Windows 10 has none, and a program that links it would not start there.
    fn dots_per_inch(window: Hwnd) -> u32 {
        type Call = unsafe extern "system" fn(Hwnd) -> u32;
        static CALL: std::sync::OnceLock<Option<Call>> = std::sync::OnceLock::new();
        let call = CALL.get_or_init(|| {
            let user32: Vec<u16> = "user32.dll\0".encode_utf16().collect();
            // SAFETY: both names end in a zero; user32 is loaded for as long as the app runs.
            let found = unsafe {
                GetProcAddress(
                    GetModuleHandleW(user32.as_ptr()),
                    c"GetDpiForWindow".as_ptr().cast(),
                )
            };
            // SAFETY: a call of that name has this signature; none found is `None`.
            unsafe { std::mem::transmute::<*mut c_void, Option<Call>>(found) }
        });
        // SAFETY: a window of this thread found just now.
        let dots = call.map_or(0, |call| unsafe { call(window) });
        if (48..=960).contains(&dots) { dots } else { 96 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every size a title bar or the taskbar draws is openLab's artwork: the file's own drawing
    /// where it has one, else one brought down that keeps its clear corners and its colours.
    #[test]
    fn the_icon_is_openlabs_at_every_size_a_window_shows() {
        let own: Vec<usize> = drawings(ICO).iter().map(|(w, _)| *w).collect();
        assert_eq!(own, [16, 32, 48, 64, 128, 256]);
        let mean = |image: &ColorImage| {
            let mut sum = [0.0_f64; 4];
            for p in image.pixels() {
                for (s, c) in sum.iter_mut().zip(p.to_array()) {
                    *s += f64::from(c) / image.pixels().len() as f64;
                }
            }
            sum
        };
        let whole = mean(&artwork(256).unwrap());
        for size in [16, 20, 24, 28, 32, 40, 48, 64, 96] {
            let image = artwork(size).unwrap();
            assert_eq!(image.resolution(), [size, size]);
            for (is, should) in mean(&image).iter().zip(whole) {
                assert!((is - should).abs() < 12.0, "{size}: {is} for {should}");
            }
            assert!(image.pixels()[0].a() < 64, "{size}: a clear corner");
        }
    }

    /// Each pixel brought down is the mean of just what it covers.
    #[test]
    fn a_reduced_picture_covers_every_pixel_once() {
        let grey = |v| Color32::from_rgba_premultiplied(v, v, v, 255);
        let image = ColorImage::new([4, 4], (0..16).map(|i| grey(i * 10)).collect());
        let half = reduced(&image, 2).unwrap();
        assert_eq!(half.pixels(), [25, 45, 105, 125].map(grey));
        for (to, from) in [(3, 4), (20, 48), (28, 64)] {
            let total: usize = (0..to)
                .flat_map(|x| covered(x, to, from))
                .map(|c| c.1)
                .sum();
            assert_eq!(total, to * from);
        }
        assert!(reduced(&image, 0).is_none());
    }

    /// A damaged icon file is no picture, never a panic.
    #[test]
    fn a_cut_icon_file_is_read_without_harm() {
        for end in 0..120 {
            assert!(drawings(&ICO[..end]).len() <= 6);
        }
    }

    /// Every window the app makes comes from [`builder`], or it shows the toolkit's own icon.
    #[test]
    fn no_window_is_built_without_the_icon() {
        let icon = builder().icon.unwrap();
        assert_eq!((icon.width, icon.height), (64, 64));
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);

        let mut folders = vec![std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src"
        ))];
        let mut makers = Vec::new();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if std::fs::read_to_string(&path)
                    .is_ok_and(|text| text.contains(concat!("ViewportBuilder", "::")))
                {
                    makers.push(path.file_name().unwrap().to_owned());
                }
            }
        }
        assert_eq!(
            makers,
            ["window_icon.rs"],
            "windows built without `builder`"
        );
    }

    /// The bytes the system makes an icon from: its header, then blue first from the bottom row.
    #[test]
    fn the_icon_resource_is_laid_out_as_the_system_reads_it() {
        let red = Color32::from_rgb(200, 1, 2);
        let blue = Color32::from_rgb(3, 4, 250);
        let out = resource(&ColorImage::new([1, 2], vec![red, blue]));
        assert_eq!(out.len(), 40 + 2 * 4 + 2 * 4);
        assert_eq!(
            out[..16],
            [40, 0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0, 1, 0, 32, 0]
        );
        assert_eq!(out[40..48], [250, 4, 3, 255, 2, 1, 200, 255]);
    }

    #[cfg(windows)]
    #[test]
    fn the_system_makes_an_icon_of_every_size() {
        for size in [16, 20, 24, 32, 40, 48, 64] {
            assert_ne!(system::icon(size), 0, "{size}");
        }
    }
}
