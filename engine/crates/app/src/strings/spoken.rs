// SPDX-License-Identifier: GPL-3.0-or-later

//! What a screen reader says of the cue list, a cart and GO, and the few notices it is told.

/// What a row or tile says of its cue after its title, state and marks.
pub fn details(row: &str, details: &[String]) -> String {
    if details.is_empty() {
        row.to_owned()
    } else {
        format!("{row}; {}", details.join(", "))
    }
}

pub const DISARMED: &str = ", disarmed";
pub const SKIPPED: &str = ", disarmed and skipped";
pub const FLAGGED: &str = ", flagged";
pub const FLAGGED_INSIDE: &str = ", a cue inside is flagged";
pub const NO_FILE: &str = "no file";
pub const NO_TARGET: &str = "no target";

pub fn file(name: &str) -> String {
    format!("file {name}")
}

pub fn target(name: &str) -> String {
    format!("target {name}")
}

/// How deep in groups a row is; the list's own rows are at level 1, which is not said.
pub fn level(level: u16) -> String {
    format!("level {level}")
}

pub fn pre_wait(seconds: f64) -> String {
    format!("pre-wait {}", time(seconds))
}

pub fn duration(seconds: f64) -> String {
    format!("duration {}", time(seconds))
}

pub fn post_wait(seconds: f64) -> String {
    format!("post-wait {}", time(seconds))
}

/// A time in words, to the hundredth as the list draws it: "1 minute 2.5 seconds".
pub fn time(seconds: f64) -> String {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let hundredths = (seconds.clamp(0.0, 1e12) * 100.0).round() as u64;
    let (whole, part) = (hundredths / 100, hundredths % 100);
    let unit = |n: u64, one: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {one}s")),
    };
    let left = match (whole % 60, part) {
        (s, 0) => unit(s, "second"),
        (s, p) if p % 10 == 0 => Some(format!("{s}.{} seconds", p / 10)),
        (s, p) => Some(format!("{s}.{p:02} seconds")),
    };
    let parts = [
        unit(whole / 3600, "hour"),
        unit(whole / 60 % 60, "minute"),
        left,
    ];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    if parts.is_empty() {
        "0 seconds".to_owned()
    } else {
        parts.join(" ")
    }
}

pub fn cues_of(list: &str) -> String {
    format!("Cues of {list}")
}

pub fn tiles_of(cart: &str) -> String {
    format!("Tiles of {cart}")
}

/// The GO button, with what it fires.
pub fn go(go: &str, cue: &str) -> String {
    format!("{go}: {cue}")
}

/// A time column's header, which switches between the time gone and the time left.
pub fn header(column: &str, does: &str) -> String {
    format!("{column}: {does}")
}

// Notices

pub const SHOW_MODE_ON: &str = "Show Mode on";
pub const SHOW_MODE_OFF: &str = "Show Mode off";

pub fn broken(cue: &str, why: Option<&str>) -> String {
    match why {
        Some(why) => format!("Cue broken: {cue}. {why}"),
        None => format!("Cue broken: {cue}"),
    }
}

pub fn many_broken(count: usize) -> String {
    format!("{count} cues broken")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_said_in_words_without_its_zeros() {
        for (seconds, said) in [
            (0.0, "0 seconds"),
            (1.0, "1 second"),
            (2.5, "2.5 seconds"),
            (0.05, "0.05 seconds"),
            (60.0, "1 minute"),
            (3723.25, "1 hour 2 minutes 3.25 seconds"),
            (59.999, "1 minute"),
        ] {
            assert_eq!(time(seconds), said);
        }
    }
}
