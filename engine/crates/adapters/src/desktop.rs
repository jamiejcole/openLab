// SPDX-License-Identifier: GPL-3.0-or-later

//! The pictures and the colour of this computer's desktops. Windows has one switch for the pictures of every
//! display and one colour under them (no call names a virtual desktop), and keeps each display's picture, or slide show, while they are off.
//! Every call may wait on the system: never one for a thread that draws or runs the show.

use std::io;

/// A display's desktop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Display {
    /// The system's lasting name of the display (its device path).
    pub id: String,
    /// The file of its picture is not there. Windows may show a copy of its own all the same, and does not say so.
    pub lost: bool,
}

/// What the desktops are now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub displays: Vec<Display>,
    /// The pictures are shown, not the colour alone.
    pub pictures: bool,
    /// The colour under and round them, as the system has it (`0x00BBGGRR`).
    pub colour: u32,
}

/// The one way to the desktops, so that a test can stand in for them.
pub trait Desktop: Send + Sync {
    fn state(&self) -> io::Result<State>;
    fn set_colour(&self, colour: u32) -> io::Result<()>;
    fn show_pictures(&self, on: bool) -> io::Result<()>;
}

/// This computer's; `None` on a system other than Windows.
pub fn system() -> Option<std::sync::Arc<dyn Desktop>> {
    #[cfg(windows)]
    return Some(std::sync::Arc::new(windows_desktop::System));
    #[cfg(not(windows))]
    None
}

#[cfg(windows)]
mod windows_desktop {
    use std::io;
    use std::path::Path;

    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    use windows::core::{PCWSTR, PWSTR};

    use super::{Desktop, Display, State};

    /// Far past what a computer has, and longer than any path `SPI_GETDESKWALLPAPER` gives.
    const MOST_DISPLAYS: u32 = 64;
    const PATH_UNITS: u32 = 1024;

    pub struct System;

    /// COM on this thread, for as long as this lives.
    struct Com(bool);

    impl Com {
        fn new() -> Self {
            // SAFETY: no pointer is given; the call is undone in `drop`, only if it took.
            Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
        }
    }

    impl Drop for Com {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: `CoInitializeEx` succeeded on this thread, which the value never leaves.
                unsafe { CoUninitialize() }
            }
        }
    }

    fn with<T>(act: impl FnOnce(&IDesktopWallpaper) -> windows::core::Result<T>) -> io::Result<T> {
        let _com = Com::new();
        // SAFETY: COM was started on this thread; the object is let go before `_com` ends it.
        let desktop: IDesktopWallpaper =
            unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL) }?;
        Ok(act(&desktop)?)
    }

    /// The text of a string the system made, which is freed.
    fn taken(text: PWSTR) -> String {
        if text.is_null() {
            return String::new();
        }
        // SAFETY: the call gave a string that ends in zero, and it is this program's to free, once.
        unsafe {
            let out = String::from_utf16_lossy(text.as_wide());
            CoTaskMemFree(Some(text.0 as *const _));
            out
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// Whether pictures are shown at all: with the colour alone the system names none.
    fn has_picture() -> io::Result<bool> {
        let mut path = vec![0u16; PATH_UNITS as usize];
        // SAFETY: the buffer holds the number of units the call is told, and outlives it.
        unsafe {
            SystemParametersInfoW(
                SPI_GETDESKWALLPAPER,
                PATH_UNITS,
                Some(path.as_mut_ptr().cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }?;
        Ok(path.first().is_some_and(|unit| *unit != 0))
    }

    impl Desktop for System {
        fn state(&self) -> io::Result<State> {
            let pictures = has_picture()?;
            with(|desktop| {
                let mut displays = Vec::new();
                // SAFETY: the object is alive, and every string given ends in zero and outlives its call.
                unsafe {
                    for at in 0..desktop.GetMonitorDevicePathCount()?.min(MOST_DISPLAYS) {
                        let Ok(id) = desktop.GetMonitorDevicePathAt(at).map(taken) else {
                            continue;
                        };
                        let name = wide(&id);
                        let name = PCWSTR(name.as_ptr());
                        // One that was here before and is not now is listed too, with no place.
                        let here = desktop
                            .GetMonitorRECT(name)
                            .is_ok_and(|r| r.right > r.left && r.bottom > r.top);
                        if !here {
                            continue;
                        }
                        let file = desktop.GetWallpaper(name).map(taken).unwrap_or_default();
                        let lost =
                            !file.is_empty() && matches!(Path::new(&file).try_exists(), Ok(false));
                        displays.push(Display { id, lost });
                    }
                    let colour = desktop.GetBackgroundColor()?.0;
                    Ok(State {
                        displays,
                        pictures,
                        colour,
                    })
                }
            })
        }

        fn set_colour(&self, colour: u32) -> io::Result<()> {
            // SAFETY: the object is alive; only a number is given.
            with(|desktop| unsafe { desktop.SetBackgroundColor(COLORREF(colour)) })
        }

        fn show_pictures(&self, on: bool) -> io::Result<()> {
            // SAFETY: the object is alive; only a flag is given.
            with(|desktop| unsafe { desktop.Enable(on) })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Reads only: a test never changes the desktop of the computer it runs on.
        #[test]
        fn the_desktops_are_read() {
            let state = System.state().unwrap();
            assert!(state.colour <= 0x00FF_FFFF);
            assert!(state.displays.iter().all(|d| !d.id.is_empty()));
        }
    }
}
