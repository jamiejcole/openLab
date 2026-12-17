// SPDX-License-Identifier: GPL-3.0-or-later

//! The displays as the stage link names them: by the monitor's device path (stable across
//! restarts and reconnection to the same output, unlike Windows' display numbers), with their
//! name, pixel size, place on the desktop and refresh rate.

use std::collections::HashMap;

use openlab_core::stage_link::{Display, MAX_DISPLAY_FPS, MAX_DISPLAYS, MAX_TEXT_BYTES};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::{BOOL, PCWSTR};

/// A connected display: what Windows calls it now, where it is, and what the stage link says
/// about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// Windows' name for it until the next change (`\\.\DISPLAY1`).
    pub device: String,
    /// Its place on the desktop, in pixels.
    pub area: RECT,
    /// The part of it the taskbar leaves free.
    pub work: RECT,
    pub primary: bool,
    /// Refreshes a second, 0 where not known.
    pub rate: f64,
    pub display: Display,
}

/// What the display configuration says of a monitor, beyond its place.
struct About {
    id: String,
    name: String,
    rate: f64,
}

/// The displays connected now, the primary one first.
pub fn active() -> Vec<Found> {
    let about = configuration();
    let mut found = Vec::new();
    for (device, info) in monitors() {
        let area = info.rcMonitor;
        let side = |from: i32, to: i32| u32::try_from(i64::from(to) - i64::from(from)).ok();
        let (Some(width), Some(height)) =
            (side(area.left, area.right), side(area.top, area.bottom))
        else {
            continue;
        };
        if !openlab_core::side_ok(width) || !openlab_core::side_ok(height) {
            continue;
        }
        let about = about.get(&device);
        let number = device.trim_start_matches(|c: char| !c.is_ascii_digit());
        let rate = about.map_or_else(|| mode_rate(&device), |a| a.rate);
        let display = Display {
            id: about
                .map(|a| a.id.clone())
                .filter(|id| !id.is_empty() && id.len() <= MAX_TEXT_BYTES)
                .unwrap_or_else(|| device.clone()),
            name: about
                .map(|a| truncate(a.name.clone(), MAX_TEXT_BYTES))
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| format!("Display {number}")),
            width,
            height,
            fps: (rate.round() as u32).min(MAX_DISPLAY_FPS),
            main: false,
        };
        let primary = info.dwFlags & MONITORINFOF_PRIMARY != 0;
        found.push(Found {
            device,
            area,
            work: info.rcWork,
            primary,
            rate,
            display,
        });
    }
    found.sort_by_key(|f| !f.primary);
    found.truncate(MAX_DISPLAYS);
    found
}

/// Text Windows filled a fixed buffer with, without what may not cross the link.
fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(buffer.get(..end).unwrap_or_default())
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

fn truncate(mut text: String, max: usize) -> String {
    while text.len() > max {
        text.pop();
    }
    text
}

/// Every monitor of the desktop: its device's name and its place.
fn monitors() -> Vec<(String, MONITORINFO)> {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `found` is the vector `monitors` passed, alive and used by nothing else for
        // the enumeration; the information is the extended one its size says.
        unsafe {
            if GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()).as_bool() {
                let found = &mut *(found.0 as *mut Vec<(String, MONITORINFO)>);
                found.push((text(&info.szDevice), info.monitorInfo));
            }
        }
        TRUE
    }
    let mut found: Vec<(String, MONITORINFO)> = Vec::new();
    // SAFETY: the enumeration is over before the call returns; its callback takes the vector.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut found as isize));
    }
    found
}

/// The refresh rate of `device`'s mode, where the display configuration does not say.
fn mode_rate(device: &str) -> f64 {
    let wide: Vec<u16> = device.encode_utf16().chain([0]).collect();
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: a null-terminated name and a mode of the size it says, both alive for the call.
    let read =
        unsafe { EnumDisplaySettingsW(PCWSTR(wide.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) };
    // 0 and 1 stand for the hardware's default rate.
    if read.as_bool() && mode.dmDisplayFrequency > 1 {
        f64::from(mode.dmDisplayFrequency)
    } else {
        0.0
    }
}

/// What the display configuration says of each display, by its device's name; empty where
/// Windows does not say (a remote session).
fn configuration() -> HashMap<String, About> {
    let mut out = HashMap::new();
    for path in paths() {
        let source = &path.sourceInfo;
        let mut view = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: source.adapterId,
                id: source.id,
            },
            ..Default::default()
        };
        let target = &path.targetInfo;
        let mut monitor = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: target.adapterId,
                id: target.id,
            },
            ..Default::default()
        };
        // SAFETY: each packet's header gives its kind and its whole size, as the call requires.
        let read = unsafe {
            DisplayConfigGetDeviceInfo(&mut view.header) == 0
                && DisplayConfigGetDeviceInfo(&mut monitor.header) == 0
        };
        if !read {
            continue;
        }
        let refresh = target.refreshRate;
        let rate = if refresh.Denominator == 0 {
            0.0
        } else {
            f64::from(refresh.Numerator) / f64::from(refresh.Denominator)
        };
        // Monitors mirroring each other are one display: the first names it.
        out.entry(text(&view.viewGdiDeviceName))
            .or_insert_with(|| About {
                id: text(&monitor.monitorDevicePath),
                name: text(&monitor.monitorFriendlyDeviceName),
                rate,
            });
    }
    out
}

/// The display configuration's paths from a desktop to a monitor.
fn paths() -> Vec<DISPLAYCONFIG_PATH_INFO> {
    // The configuration may grow between the two calls: asked again, a few times.
    for _ in 0..4 {
        let (mut paths, mut modes) = (0u32, 0u32);
        // SAFETY: both counts are locals alive for the call.
        let sized =
            unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) };
        if sized != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        // SAFETY: the buffers hold as many entries as the counts beside them say; no topology
        // is asked for, as this query requires.
        let read = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut paths,
                path.as_mut_ptr(),
                &mut modes,
                mode.as_mut_ptr(),
                None,
            )
        };
        if read == ERROR_SUCCESS {
            path.truncate(paths as usize);
            return path;
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every display has an id, a name and a pixel size within the link's limits (the engine
    /// refuses anything else), the primary one is first, and no two share an id. Reads the
    /// displays only; opens no window.
    #[test]
    fn active_displays_are_listed_within_the_link_limits() {
        let found = active();
        for f in &found {
            let d = &f.display;
            assert!(!d.id.is_empty() && d.id.len() <= MAX_TEXT_BYTES, "{d:?}");
            assert!(!d.name.is_empty() && d.name.len() <= MAX_TEXT_BYTES);
            assert!(openlab_core::side_ok(d.width) && openlab_core::side_ok(d.height));
            assert!(d.fps <= MAX_DISPLAY_FPS);
            assert_eq!(found.iter().filter(|o| o.display.id == d.id).count(), 1);
        }
        // A machine running tests has a display, a CI runner a virtual one.
        assert!(found.first().is_some_and(|f| f.primary), "{found:?}");
    }

    #[test]
    fn names_lose_what_may_not_cross_the_link() {
        let mut buffer = [0u16; 8];
        for (to, from) in buffer.iter_mut().zip("A\u{7}B".encode_utf16()) {
            *to = from;
        }
        assert_eq!(text(&buffer), "AB");
        assert_eq!(truncate("é".repeat(400), 512), "é".repeat(256));
    }
}
