// SPDX-License-Identifier: GPL-3.0-or-later

//! Times as the app shows and takes them.

use openlab_core::MAX_TIME;

fn whole(x: f64) -> u64 {
    // In range: shown times are clamped far below u64.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        x.clamp(0.0, 1e12) as u64
    }
}

fn text(units: u64, per_second: u64) -> String {
    let s = units / per_second;
    let (h, m, sec, part) = (s / 3600, s / 60 % 60, s % 60, units % per_second);
    let head = if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m:02}:{sec:02}")
    };
    if per_second == 100 {
        format!("{head}.{part:02}")
    } else {
        format!("{head}.{part:03}")
    }
}

/// A time in an inspector field: milliseconds, so it gives back exactly what it shows.
pub fn precise(seconds: f64) -> String {
    text(whole(seconds * 1000.0 + 0.5), 1000)
}

/// A time in a list or on a counter: hundredths, so its width does not flicker.
pub fn running(seconds: f64) -> String {
    text(whole(seconds * 100.0 + 0.5), 100)
}

/// Seconds from `s.sss`, `m:ss.sss` or `h:mm:ss.sss`, to the millisecond. `None` for anything else:
/// a sign, an exponent, a minutes or seconds part of 60 or more, over 24 hours.
pub fn parse(typed: &str) -> Option<f64> {
    let parts: Vec<&str> = typed.trim().split(':').collect();
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let seconds = |p: &str| -> Option<f64> {
        let ok = match p.split_once('.') {
            Some((a, b)) => digits(a) && digits(b),
            None => digits(p),
        };
        ok.then(|| p.parse().ok()).flatten()
    };
    let whole = |p: &str| digits(p).then(|| p.parse::<f64>().ok()).flatten();
    let total = match parts.as_slice() {
        [s] => seconds(s)?,
        [m, s] => whole(m)? * 60.0 + seconds(s).filter(|s| *s < 60.0)?,
        [h, m, s] => {
            whole(h)? * 3600.0
                + whole(m).filter(|m| *m < 60.0)? * 60.0
                + seconds(s).filter(|s| *s < 60.0)?
        }
        _ => return None,
    };
    let total = (total * 1000.0).round() / 1000.0;
    (total <= MAX_TIME).then_some(total)
}

/// [`parse`] with an optional leading minus: counted back from a cue's end.
pub fn parse_signed(typed: &str) -> Option<f64> {
    match typed.trim().strip_prefix('-') {
        Some(rest) => parse(rest).map(|s| if s == 0.0 { 0.0 } else { -s }),
        None => parse(typed),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_as_they_are_shown_and_nonsense_is_refused() {
        assert_eq!(precise(3661.5), "1:01:01.500");
        assert_eq!(running(5.0), "00:05.00");
        assert_eq!(parse("1:01:01.500"), Some(3661.5));
        assert_eq!(parse(" 90 "), Some(90.0));
        assert_eq!(parse_signed("-0:05"), Some(-5.0));
        for bad in [
            "", "-1", "1e3", "1:60", "nan", "1:2:3:4", "1.2.3", "25:00:00",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(running(f64::NAN), "00:00.00");
    }
}
