// SPDX-License-Identifier: GPL-3.0-or-later

//! Rolling backups (NFR-06): file naming and which old backups to delete. Times are passed in
//! as milliseconds since the Unix epoch (UTC); listing and deleting files is the engine's job.

/// Backups kept from the last hour; older ones thin out to one per hour, then one per day.
pub const KEEP_LAST_HOUR: usize = 20;
const MS_PER_MINUTE: i64 = 60_000;
const MS_PER_HOUR: i64 = 3_600_000;

const EXTENSION: &str = ".openlab";
const MS_PER_DAY: i64 = 86_400_000;
/// 0000-01-01T00:00:00.000Z and 9999-12-31T23:59:59.999Z: the range four-digit years can name.
const MIN_MS: i64 = -62_167_219_200_000;
const MAX_MS: i64 = 253_402_300_799_999;

/// File name of a backup made at `ms`: `YYYYMMDD-HHMMSS-mmm.openlab`, UTC. Names sort in time
/// order. Times outside years 0000 to 9999 are clamped.
pub fn backup_file_name(ms: i64) -> String {
    let ms = ms.clamp(MIN_MS, MAX_MS);
    let days = ms.div_euclid(MS_PER_DAY);
    let in_day = ms.rem_euclid(MS_PER_DAY);
    let (y, m, d) = civil_from_days(days);
    let (h, min, s, milli) = (
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1000 % 60,
        in_day % 1000,
    );
    format!("{y:04}{m:02}{d:02}-{h:02}{min:02}{s:02}-{milli:03}{EXTENSION}")
}

/// The time encoded in a name made by [`backup_file_name`]; `None` for any other name.
pub fn parse_backup_name(name: &str) -> Option<i64> {
    let stem = name.strip_suffix(EXTENSION)?;
    let digits = |s: &str| -> Option<i64> {
        (s.bytes().all(|b| b.is_ascii_digit()) && !s.is_empty()).then(|| s.parse().ok())?
    };
    let (date, rest) = stem.split_once('-')?;
    let (time, milli) = rest.split_once('-')?;
    if date.len() != 8 || time.len() != 6 || milli.len() != 3 {
        return None;
    }
    let (y, m, d) = (
        digits(date.get(..4)?)?,
        digits(date.get(4..6)?)?,
        digits(date.get(6..8)?)?,
    );
    let (h, min, s) = (
        digits(time.get(..2)?)?,
        digits(time.get(2..4)?)?,
        digits(time.get(4..6)?)?,
    );
    let ms = days_from_civil(y, m, d)
        .checked_mul(MS_PER_DAY)?
        .checked_add(h * 3_600_000 + min * 60_000 + s * 1000 + digits(milli)?)?;
    // Rejects impossible dates and times (Feb 30, 25:00) by requiring an exact round trip.
    (backup_file_name(ms) == name).then_some(ms)
}

/// Which of `names` thinning after a backup at `now_ms` deletes. Of backups made in one minute
/// only the newest stays, always (QLab 5 keeps one backup per minute: manual p. 101). With
/// `by_age` (the workspace rotates its backups, manual pp. 100-101) also: of those under an hour
/// old the newest [`KEEP_LAST_HOUR`] stay; of those up to a day old the newest of each clock hour
/// stays; of older ones the newest of each UTC day. Names that are not backups (anything
/// [`parse_backup_name`] rejects) are never selected, so a user's own files in the folder are
/// safe. A backup dated after `now_ms` (a clock stepped back) counts as new. The result is oldest
/// first, without duplicates.
pub fn select_backups_to_rotate(names: &[String], now_ms: i64, by_age: bool) -> Vec<String> {
    let mut backups: Vec<(i64, &String)> = names
        .iter()
        .filter_map(|name| parse_backup_name(name).map(|ms| (ms, name)))
        .collect();
    // Newest first; names are unique per time, so sorting by time orders them.
    backups.sort_by(|a, b| b.cmp(a));
    backups.dedup();
    let mut doomed = Vec::new();
    let mut last_minute = None;
    let mut last_hour_kept = 0;
    let mut last_bucket = None;
    for (ms, name) in backups {
        let minute = ms.div_euclid(MS_PER_MINUTE);
        if last_minute == Some(minute) {
            doomed.push(name.clone());
            continue;
        }
        last_minute = Some(minute);
        if !by_age {
            continue;
        }
        let age = now_ms.saturating_sub(ms);
        let keep = if age < MS_PER_HOUR {
            last_hour_kept += 1;
            last_hour_kept <= KEEP_LAST_HOUR
        } else {
            // A bucket is a clock hour for the first day, a UTC day beyond.
            let bucket = if age < MS_PER_DAY {
                (1, ms.div_euclid(MS_PER_HOUR))
            } else {
                (2, ms.div_euclid(MS_PER_DAY))
            };
            let fresh = last_bucket != Some(bucket);
            last_bucket = Some(bucket);
            fresh
        };
        if !keep {
            doomed.push(name.clone());
        }
    }
    doomed.reverse();
    doomed
}

// Howard Hinnant's civil-date algorithms (public domain), on days since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn names_encode_utc_time() {
        assert_eq!(backup_file_name(0), "19700101-000000-000.openlab");
        assert_eq!(
            backup_file_name(1_700_000_000_123),
            "20231114-221320-123.openlab"
        );
        // Leap day and a pre-epoch time.
        assert_eq!(
            backup_file_name(951_782_400_000),
            "20000229-000000-000.openlab"
        );
        assert_eq!(backup_file_name(-1), "19691231-235959-999.openlab");
    }

    #[test]
    fn out_of_range_times_clamp() {
        assert_eq!(backup_file_name(i64::MAX), "99991231-235959-999.openlab");
        assert_eq!(backup_file_name(i64::MIN), "00000101-000000-000.openlab");
    }

    #[test]
    fn name_round_trip() {
        for ms in [
            0,
            1,
            999,
            86_399_999,
            1_700_000_000_123,
            -1,
            -86_400_000,
            MAX_MS,
            MIN_MS,
        ] {
            assert_eq!(parse_backup_name(&backup_file_name(ms)), Some(ms), "{ms}");
        }
    }

    #[test]
    fn foreign_names_do_not_parse() {
        for name in [
            "",
            ".openlab",
            "notes.txt",
            "20231114-221320-123.OPENLAB",
            "20231114-221320-123.openlab.tmp",
            "20231114-221320-12.openlab",
            "20231114-221320.openlab",
            "2023111-4221320-123.openlab",
            "20230230-000000-000.openlab",
            "20231314-000000-000.openlab",
            "20231114-250000-000.openlab",
            "20231114-006000-000.openlab",
            "+0231114-221320-123.openlab",
            "２０２３１１１４-221320-123.openlab",
            "Backup of Show.openlab",
            "20231114-221320-123 copy.openlab",
        ] {
            assert_eq!(parse_backup_name(name), None, "{name:?}");
        }
    }

    const MIN: i64 = 60_000;
    const HOUR: i64 = 3_600_000;
    const DAY: i64 = 86_400_000;

    #[test]
    fn the_newest_twenty_of_the_last_hour_stay() {
        let now = 10 * DAY;
        // 30 backups, one every 100 s: the last 50 minutes.
        let all: Vec<String> = (0..30)
            .map(|i| backup_file_name(now - i * 100_000))
            .collect();
        let doomed = select_backups_to_rotate(&all, now, true);
        assert_eq!(doomed.len(), 10);
        // The ten oldest go, oldest first.
        let mut expect: Vec<String> = all[20..].to_vec();
        expect.reverse();
        assert_eq!(doomed, expect);
        // Input order does not matter.
        let mut shuffled = all.clone();
        shuffled.reverse();
        assert_eq!(select_backups_to_rotate(&shuffled, now, true), doomed);
    }

    #[test]
    fn older_backups_thin_to_one_per_hour_then_one_per_day() {
        let now = 10 * DAY + 12 * HOUR + 30 * MIN;
        let at = |age: i64| backup_file_name(now - age);
        // Same clock hour, 2 h ago: the newest stays.
        let hour_a = [
            at(2 * HOUR + 31 * MIN),
            at(2 * HOUR + 40 * MIN),
            at(2 * HOUR + 50 * MIN),
        ];
        // Another hour.
        let hour_b = [at(5 * HOUR + 31 * MIN), at(5 * HOUR + 45 * MIN)];
        // Two days ago, three backups on the same UTC day, and one on the day before.
        let day_a = [
            at(2 * DAY + HOUR),
            at(2 * DAY + 3 * HOUR),
            at(2 * DAY + 5 * HOUR),
        ];
        let day_b = [at(3 * DAY + HOUR)];
        let all: Vec<String> = [&hour_a[..], &hour_b[..], &day_a[..], &day_b[..]].concat();
        let doomed = select_backups_to_rotate(&all, now, true);
        let kept: Vec<&String> = all.iter().filter(|n| !doomed.contains(n)).collect();
        assert_eq!(kept.len(), 4, "kept {kept:?}");
        // The newest of each bucket: index 0 has the smallest age.
        assert!(kept.contains(&&hour_a[0]) && kept.contains(&&hour_b[0]));
        assert!(kept.contains(&&day_a[0]) && kept.contains(&&day_b[0]));
    }

    #[test]
    fn two_backups_in_one_minute_leave_the_later_one() {
        let now = 5 * DAY;
        let early = backup_file_name(now - 10_000);
        let late = backup_file_name(now - 2_000);
        let doomed = select_backups_to_rotate(&[early.clone(), late], now, true);
        assert_eq!(doomed, vec![early]);
    }

    #[test]
    fn without_rotation_only_the_minute_rule_deletes() {
        let now = 5 * DAY;
        // Two in one minute, and 30 more a minute apart: past the twenty of the last hour.
        let early = backup_file_name(now - 10_000);
        let mut all = vec![early.clone(), backup_file_name(now - 2_000)];
        all.extend((1..=30).map(|i| backup_file_name(now - i * MIN - 30_000)));
        assert_eq!(select_backups_to_rotate(&all, now, false), vec![early]);
        assert_eq!(select_backups_to_rotate(&all, now, true).len(), 12);
    }

    #[test]
    fn a_backup_from_the_future_counts_as_new() {
        let now = 5 * DAY;
        let future = backup_file_name(now + 3 * HOUR);
        let past = backup_file_name(now - 10 * MIN);
        assert!(select_backups_to_rotate(&[future, past], now, true).is_empty());
    }

    #[test]
    fn odd_names_are_left_alone() {
        let now = 9 * DAY;
        let mut list = names(&["readme.txt", ".DS_Store", "ünï.openlab", "x.openlab.tmp"]);
        list.extend((0..3).map(|i| backup_file_name(now - i * 2 * MIN)));
        list.push(backup_file_name(now)); // repeated
        assert!(select_backups_to_rotate(&list, now, true).is_empty());
        assert!(select_backups_to_rotate(&[], now, true).is_empty());
    }
}
