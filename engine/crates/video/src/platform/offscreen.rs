// SPDX-License-Identifier: GPL-3.0-or-later

//! Test support: the stage host's offscreen command line (`--virtual-displays` and what may
//! follow it), the same on every platform.

use openlab_core::stage_link::Display;

use super::building::fault::Build;
use super::pictures;
use crate::host::Refresh;
use crate::monitor_layout::Frame;

/// `ID:WxH,ID:WxH...` displays drawn offscreen, no windows, each refreshing 60
/// times a second or as `@FPS` after its size says (`V1:1920x1080@50`; 0: no refresh rate);
/// `none`: a machine with no display.
pub fn virtual_displays(list: &str) -> Option<Vec<Display>> {
    if list == "none" {
        return Some(Vec::new());
    }
    list.split(',')
        .map(|item| {
            let (id, size) = item.split_once(':')?;
            let (size, fps) = match size.split_once('@') {
                Some((size, fps)) => (
                    size,
                    fps.parse()
                        .ok()
                        .filter(|f| *f <= openlab_core::stage_link::MAX_DISPLAY_FPS)?,
                ),
                None => (size, 60),
            };
            let (w, h) = size.split_once('x')?;
            Some(Display {
                id: id.to_owned(),
                name: format!("Virtual {id}"),
                width: w.parse().ok()?,
                height: h.parse().ok()?,
                fps,
                main: false,
            })
        })
        .collect()
}

/// A virtual display's clock: the test moves it on (`refreshes` so far), or it keeps to the
/// engine's.
pub fn display_clock(displays: &[Display], display: &str, refreshes: Option<u64>) -> Refresh {
    let fps = (displays.iter())
        .find(|d| d.id == display)
        .map_or(0, |d| d.fps);
    match refreshes {
        None => Refresh::Engine,
        Some(_) if fps == 0 => Refresh::None,
        Some(n) => Refresh::At {
            time: n as f64 / f64::from(fps),
            lead: 0.0,
        },
    }
}

/// Where the virtual displays are: side by side from the origin, the first one the main.
pub fn screen_areas(displays: &[Display]) -> Vec<Frame> {
    let mut x = 0i32;
    (displays.iter())
        .map(|d| {
            let w = i32::try_from(d.width).unwrap_or(i32::MAX);
            let h = i32::try_from(d.height).unwrap_or(i32::MAX);
            let at = x;
            x = x.saturating_add(w);
            [at, 0, w, h]
        })
        .collect()
}

/// Test support: a `--virtual-displays` list with a `*` after one display's size (`V2:1280x720*`)
/// names that display as the one with the menu bar (as `--menu-bar-display` does): the list
/// without the mark, and the display marked.
pub fn menu_bar_marked(list: &str) -> (String, Option<String>) {
    let mut marked = None;
    let items: Vec<&str> = list
        .split(',')
        .map(|item| match item.strip_suffix('*') {
            Some(plain) => {
                marked = plain.split_once(':').map(|(id, _)| id.to_owned());
                plain
            }
            None => item,
        })
        .collect();
    (items.join(","), marked)
}

/// `OPEN_MS,FRAME_MS`, the limits on a picture's open and frames, each at most
/// an hour (so a deadline counted from now never overflows).
fn media_limits(text: &str) -> Option<pictures::Limits> {
    const MOST_MS: u64 = 3_600_000;
    let ms = |t: &str| t.parse::<u64>().ok().filter(|ms| *ms <= MOST_MS);
    let (open, frame) = text.split_once(',')?;
    Some(pictures::Limits {
        open: std::time::Duration::from_millis(ms(open)?),
        frame: std::time::Duration::from_millis(ms(frame)?),
    })
}

/// Test support: what follows `--virtual-displays LIST`, in any order, each at most once.
#[derive(Debug)]
pub struct Offscreen {
    /// `--media-limits OPEN_MS,FRAME_MS`: the limits on a file a fault switch names.
    pub fault_limits: pictures::Limits,
    /// `--good-media-limits OPEN_MS,FRAME_MS`: the limits on every other file.
    pub good_limits: pictures::Limits,
    /// `--media-clock-by-hand`: the limits run on a media clock only the test moves.
    pub hand_clock: bool,
    /// `--display-clock-by-hand`: the virtual displays refresh only when the test says.
    pub display_clock: bool,
    /// `--menu-bar-display ID`: the virtual display that stands for the one with the menu bar.
    pub menu_bar: Option<String>,
    /// `--engine-silence-ms MS`: how long the engine may be silent (shipped `ENGINE_SILENCE`).
    pub engine_silence: Option<std::time::Duration>,
    /// `--effects built|held|broken`: effects and blend modes are drawn, and how building what
    /// draws them goes.
    pub effects: Option<Build>,
}

/// Test support: the offscreen options, or `None` for anything unknown, malformed or repeated.
/// Without an option its shipped value stays.
pub fn offscreen_options(mut args: &[String]) -> Option<Offscreen> {
    let (mut fault, mut good, mut hand_clock, mut display_clock) = (None, None, false, false);
    let (mut menu_bar, mut engine_silence, mut effects) = (None, None, None);
    loop {
        args = match args {
            [] => {
                return Some(Offscreen {
                    fault_limits: fault.unwrap_or(pictures::LIMITS),
                    good_limits: good.unwrap_or(pictures::LIMITS),
                    hand_clock,
                    display_clock,
                    menu_bar,
                    engine_silence,
                    effects,
                });
            }
            [flag, value, rest @ ..] if flag == "--menu-bar-display" && menu_bar.is_none() => {
                menu_bar = Some(value.clone());
                rest
            }
            [flag, value, rest @ ..]
                if flag == "--engine-silence-ms" && engine_silence.is_none() =>
            {
                let ms: u64 = value
                    .parse()
                    .ok()
                    .filter(|ms| (1..=3_600_000).contains(ms))?;
                engine_silence = Some(std::time::Duration::from_millis(ms));
                rest
            }
            [flag, value, rest @ ..] if flag == "--effects" && effects.is_none() => {
                effects = Some(match value.as_str() {
                    "built" => Build::Built,
                    "held" => Build::Held,
                    "broken" => Build::Broken,
                    _ => return None,
                });
                rest
            }
            [flag, value, rest @ ..] if flag == "--media-limits" && fault.is_none() => {
                fault = Some(media_limits(value)?);
                rest
            }
            [flag, value, rest @ ..] if flag == "--good-media-limits" && good.is_none() => {
                good = Some(media_limits(value)?);
                rest
            }
            [flag, rest @ ..] if flag == "--media-clock-by-hand" && !hand_clock => {
                hand_clock = true;
                rest
            }
            [flag, rest @ ..] if flag == "--display-clock-by-hand" && !display_clock => {
                display_clock = true;
                rest
            }
            _ => return None,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_virtual_display_marked_with_a_star_has_the_menu_bar() {
        assert_eq!(
            menu_bar_marked("V1:1920x1080,V2:1280x720*"),
            ("V1:1920x1080,V2:1280x720".to_owned(), Some("V2".to_owned()))
        );
        assert_eq!(menu_bar_marked("V1:64x36"), ("V1:64x36".to_owned(), None));
    }

    #[test]
    fn virtual_displays_are_parsed_or_refused() {
        let d = virtual_displays("A:1920x1080,B:640x480").unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!((d[1].id.as_str(), d[1].width, d[1].height), ("B", 640, 480));
        assert_eq!(d[1].fps, 60);
        let d = virtual_displays("A:64x36@50,B:64x36@0").unwrap();
        assert_eq!((d[0].fps, d[1].fps), (50, 0));
        assert_eq!(virtual_displays("none"), Some(Vec::new()));
        for bad in [
            "none,A:64x36",
            "",
            "A",
            "A:1920",
            "A:x1080",
            "A:1920x",
            "A:64x36@",
            "A:64x36@x",
            "A:64x36@1001",
        ] {
            assert!(virtual_displays(bad).is_none(), "{bad}");
        }
    }

    fn options(args: &[&str]) -> Option<Offscreen> {
        offscreen_options(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn offscreen_options_are_parsed_in_any_order_or_refused() {
        let none = options(&[]).unwrap();
        assert_eq!(none.fault_limits.open, pictures::LIMITS.open);
        assert_eq!(none.good_limits.frame, pictures::LIMITS.frame);
        assert!(!none.hand_clock);
        assert!(!none.display_clock);
        assert_eq!(none.effects, None);
        let all = options(&[
            "--good-media-limits",
            "60000,30000",
            "--media-clock-by-hand",
            "--media-limits",
            "400,500",
            "--display-clock-by-hand",
            "--effects",
            "held",
        ])
        .unwrap();
        assert_eq!(all.good_limits.open.as_millis(), 60_000);
        assert_eq!(all.good_limits.frame.as_millis(), 30_000);
        assert_eq!(all.fault_limits.open.as_millis(), 400);
        assert_eq!(all.fault_limits.frame.as_millis(), 500);
        assert!(all.hand_clock);
        assert!(all.display_clock);
        assert_eq!(all.effects, Some(Build::Held));
        for bad in [
            &["--media-limits"][..],
            &["--media-limits", "400"],
            &["--good-media-limits", "x,1"],
            &["--good-media-limits", "3600001,1"],
            &["--media-limits", "1,1", "--media-limits", "2,2"],
            &["--media-clock-by-hand", "--media-clock-by-hand"],
            &["--display-clock-by-hand", "--display-clock-by-hand"],
            &["--effects", "maybe"],
            &["--effects", "built", "--effects", "held"],
            &["--other"],
        ] {
            assert!(options(bad).is_none(), "{bad:?}");
        }
    }
}
