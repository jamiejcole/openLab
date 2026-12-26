// SPDX-License-Identifier: GPL-3.0-or-later

//! Wall-clock triggers (TRG-05) on the control thread: each wake reads the epoch clock, turns it
//! into the computer's local time with the zone's offset ([`LocalZone`]), and lets each doc's
//! [`WallClockWatch`] say which cues to start; they start as a hotkey starts them (a `start`
//! transport action: second-trigger rules, the playhead does not move). What the watch passes
//! over (a sleep, a stalled loop, the clock set) or no engine was there for (this one opened the
//! workspace after another went) is logged and listed in Warnings, never started late.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use openlab_core::protocol::{LogKind, LogLevel, RuntimeChange, WireWarning};
use openlab_core::{
    CueId, CueListId, SampleTime, WallClockJump, WallClockTrigger, WallClockWatch, WallTime,
    Weekday,
};

use super::fire::Fired;
use super::{DocCx, Engine, notice};

/// Seconds ahead of the moment it is worked out that the system zone's offset is known: a
/// daylight-saving change is met on its very second although the offset is worked out off the
/// control thread.
const AHEAD_SECS: i64 = 4;
/// How often the system zone's offsets are worked out again.
const REFRESH: Duration = Duration::from_millis(250);
/// Most cues and lists the log and the Warnings list each name one by one as not started at their
/// time (the rest are counted).
const MISSED_NAMED: usize = 20;
/// How long a time passed over stays in the Warnings list if nothing ends it before.
const MISSED_SHOWN_SECS: i64 = 86_400;
/// How long the local time may be unknown before a doc with a trigger on raises a notice (the
/// zone's first lookup takes a moment at start).
const UNKNOWN_NOTICE_SECS: i64 = 2;
/// The `source` of the wall-clock triggers' log records.
const SOURCE: &str = "wall clock";

/// Offsets of the next few UTC seconds: `offsets[i]` is the offset at `from + i`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OffsetTable {
    from: i64,
    offsets: Vec<i64>,
}

impl OffsetTable {
    /// The table for `from .. from + AHEAD_SECS` from `offset_at`; seconds it fails for are
    /// left out from the first failure on.
    pub fn work_out(from: i64, offset_at: impl Fn(i64) -> Option<i64>) -> Self {
        let offsets = (0..AHEAD_SECS)
            .map_while(|i| offset_at(from.saturating_add(i)))
            .collect();
        Self { from, offsets }
    }

    pub fn offset_at(&self, utc: i64) -> Option<i64> {
        let i = usize::try_from(utc.checked_sub(self.from)?).ok()?;
        self.offsets.get(i).copied()
    }
}

/// Where the control thread gets the zone's offset at a UTC second: the system's (worked out on
/// a thread of its own, as the zone database may be read from disk), a fixed one (the offline
/// driver, a stepped virtual device: UTC), or a test's.
#[derive(Clone)]
pub struct LocalZone(Arc<dyn Fn(i64) -> Option<i64> + Send + Sync>);

impl LocalZone {
    /// No zone: the local time is never known, so no wall-clock trigger fires (the zone's
    /// thread could not start).
    pub fn unknown() -> Self {
        Self(Arc::new(|_| None))
    }

    /// A zone this many seconds ahead of UTC, all year.
    pub fn fixed(offset: i64) -> Self {
        Self(Arc::new(move |_| Some(offset)))
    }

    pub fn new(offset_at: impl Fn(i64) -> Option<i64> + Send + Sync + 'static) -> Self {
        Self(Arc::new(offset_at))
    }

    /// The computer's zone. A thread (`openlab-localtime`) works out the offsets of the next
    /// few seconds every [`REFRESH`] and ends when the last clone of this is dropped. The
    /// control thread never waits for it: while the table is being replaced, or when it does
    /// not cover the second asked for, the offset given last is used. `None` before any.
    pub fn system() -> std::io::Result<Self> {
        let table: Arc<Mutex<OffsetTable>> = Arc::default();
        let weak = Arc::downgrade(&table);
        std::thread::Builder::new()
            .name("openlab-localtime".into())
            .spawn(move || refresh_while_wanted(&weak))?;
        let last: Mutex<Option<i64>> = Mutex::new(None);
        Ok(Self::new(move |utc| {
            let fresh = table.try_lock().ok().and_then(|t| t.offset_at(utc));
            let Ok(mut last) = last.try_lock() else {
                return fresh;
            };
            if fresh.is_some() {
                *last = fresh;
            }
            *last
        }))
    }

    pub fn offset_at(&self, utc: i64) -> Option<i64> {
        (self.0)(utc)
    }
}

impl std::fmt::Debug for LocalZone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LocalZone")
    }
}

fn refresh_while_wanted(table: &Weak<Mutex<OffsetTable>>) {
    loop {
        let utc = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_secs()).ok())
            .unwrap_or(0);
        let fresh = OffsetTable::work_out(utc, crate::platform::local_time::utc_offset_at);
        let Some(table) = table.upgrade() else {
            return;
        };
        if let Ok(mut t) = table.lock() {
            *t = fresh;
        }
        drop(table);
        std::thread::sleep(REFRESH);
    }
}

impl Engine {
    /// Notes the local time now in whole seconds since 1970-01-01 local, once per wake
    /// ([`super::Control::tick`]); `None` while the zone is not known.
    pub(super) fn read_local_time(&mut self) {
        let utc = self.config.clock.now_ms().div_euclid(1000);
        if self.local_time.0 != Some(utc) {
            let local = self
                .config
                .local_zone
                .offset_at(utc)
                .and_then(|o| utc.checked_add(o));
            self.local_time = (Some(utc), local);
        }
    }
}

/// What starts itself at a time of day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Missed {
    Cue(CueId),
    List(CueListId),
}

/// A time of day that passed without starting its cue or list, as the Warnings list shows it: until
/// it is started, its trigger is changed or a day has passed since it was told.
#[derive(Clone, Debug)]
pub(super) struct MissedTime {
    what: Missed,
    /// The local second it was due, and the one it was told.
    due: i64,
    told: i64,
    trigger: WallClockTrigger,
    why: &'static str,
}

const NOT_FOLLOWED: &str = "its time passed while the clock was not followed (asleep, held up, \
                            set, or skipped by a time change)";
const NO_ENGINE: &str = "its time passed while the engine was being replaced";

impl DocCx<'_> {
    /// The cues whose wall-clock time this wake reached start; what the clock passed over is
    /// logged and listed in Warnings. While the local time is not known no
    /// trigger fires, the first time known after is a fresh start (nothing caught up), and a
    /// doc with a trigger on raises a notice once the time has been unknown
    /// [`UNKNOWN_NOTICE_SECS`].
    pub(super) fn wall_clock_triggers(&mut self, now: SampleTime) {
        let (utc, local) = self.eng.local_time;
        let Some(utc) = utc else { return };
        let Some(local) = local else {
            self.wall_clock_unknown(utc);
            return;
        };
        if self
            .doc
            .wall_clock_unknown
            .take()
            .is_some_and(|(_, noted)| noted)
        {
            self.record(
                LogKind::Trigger,
                LogLevel::Info,
                "the computer's local time is known again: time-of-day triggers are on".to_owned(),
                None,
                Some(SOURCE.to_owned()),
            );
        }
        let at = WallTime { utc, local };
        let watched = self.doc.wall_clock_watched.take();
        let step = {
            let ws = self.doc.model.ws();
            match watched {
                Some(watched) => self.doc.wall_clock.take_over(ws, watched, at),
                None => self.doc.wall_clock.advance(ws, at),
            }
        };
        let missed = step.missed.len() + step.missed_lists.len();
        if let Some(jump) = step.jump {
            self.log_jump(&jump, missed);
        }
        if missed > 0 {
            let why = if watched.is_some() {
                self.log_no_engine(missed);
                NO_ENGINE
            } else {
                NOT_FOLLOWED
            };
            let lists = step.missed_lists.iter().map(|&(l, d)| (Missed::List(l), d));
            let cues = step.missed.iter().map(|&(c, d)| (Missed::Cue(c), d));
            self.note_missed(lists.chain(cues).collect(), local, why);
        }
        let old = |m: &MissedTime| local.saturating_sub(m.told) >= MISSED_SHOWN_SECS;
        if self.doc.missed_times.iter().any(old) {
            self.doc.missed_times.retain(|m| !old(m));
            self.doc.warnings_dirty = true;
        }
        if step.start_lists.is_empty() && step.start.is_empty() {
            return;
        }
        let event = Fired {
            lists: step.start_lists,
            cues: step.start,
            ..Fired::default()
        };
        self.fire_with(
            event,
            now,
            |cx, list| cx.wall_clock_starts_list(list, local),
            |cx, cue| cx.wall_clock_starts(cue, local),
        );
    }

    /// No local time this wake: the watch starts afresh when one comes, and a doc with a
    /// trigger on hears of it once it has lasted.
    fn wall_clock_unknown(&mut self, utc: i64) {
        self.doc.wall_clock = WallClockWatch::new();
        let (since, noted) = *self.doc.wall_clock_unknown.get_or_insert((utc, false));
        let lasted = utc.saturating_sub(since) >= UNKNOWN_NOTICE_SECS;
        if noted || !lasted || !self.any_wall_clock_on() {
            return;
        }
        self.doc.wall_clock_unknown = Some((since, true));
        let message = "the computer's local time cannot be read: time-of-day triggers are off \
                       until it can"
            .to_owned();
        self.record(
            LogKind::Trigger,
            LogLevel::Error,
            message.clone(),
            None,
            Some(SOURCE.to_owned()),
        );
        let changes = vec![RuntimeChange::Warning {
            warning: notice("wall_clock_unknown", message, None),
        }];
        self.observe_changes(&changes);
        self.runtime(changes);
    }

    /// Times of day that passed without starting what they start: a warning in the log for each of the
    /// first, and all of them for the Warnings list.
    fn note_missed(&mut self, missed: Vec<(Missed, i64)>, told: i64, why: &'static str) {
        for &(what, due) in missed.iter().take(MISSED_NAMED) {
            let cue = match what {
                Missed::Cue(cue) => Some(cue),
                Missed::List(_) => None,
            };
            let message = self.missed_text(what, due, why);
            self.record(
                LogKind::Trigger,
                LogLevel::Warn,
                message,
                cue,
                Some(SOURCE.to_owned()),
            );
        }
        let again: HashSet<Missed> = missed.iter().map(|(what, _)| *what).collect();
        self.doc.missed_times.retain(|m| !again.contains(&m.what));
        for (what, due) in missed {
            if let Some(trigger) = self.time_of_day(what).cloned() {
                self.doc.missed_times.push(MissedTime {
                    what,
                    due,
                    told,
                    trigger,
                    why,
                });
            }
        }
        self.doc.warnings_dirty = true;
    }

    /// The trigger of `what`; `None` once it is gone from the workspace.
    fn time_of_day(&self, what: Missed) -> Option<&WallClockTrigger> {
        let ws = self.doc.model.ws();
        match what {
            Missed::Cue(cue) => (self.doc.media.index().locate(ws, cue))
                .or_else(|| ws.find_cue(cue))
                .map(|c| &c.triggers.wall_clock),
            Missed::List(list) => (ws.cue_lists.iter())
                .find(|l| l.id == list)
                .map(|l| &l.settings.triggers.wall_clock),
        }
    }

    /// When it was due comes first: a long name is what a notice cut to its length loses.
    fn missed_text(&self, what: Missed, due: i64, why: &str) -> String {
        let label = match what {
            Missed::Cue(cue) => self.cue_label(cue),
            Missed::List(list) => self.list_label(list),
        };
        let day = Weekday::of_day(due.div_euclid(86_400));
        format!(
            "due at {} on {day:?}, {label} was not started: {why}",
            clock_text(due)
        )
    }

    /// The times of day passed over that nothing has made up for yet.
    pub(super) fn missed_time_warnings(&mut self, list: &mut Vec<WireWarning>) {
        let mut missed = std::mem::take(&mut self.doc.missed_times);
        missed.retain(|m| self.time_of_day(m.what) == Some(&m.trigger));
        for m in missed.iter().take(MISSED_NAMED) {
            let cue = match m.what {
                Missed::Cue(cue) => Some(cue),
                Missed::List(_) => None,
            };
            let text = self.missed_text(m.what, m.due, m.why);
            list.push(notice("wall_clock_missed", text, cue));
        }
        let more = missed.len().saturating_sub(MISSED_NAMED);
        if more > 0 {
            list.push(notice(
                "wall_clock_missed_more",
                format!("{more} more cue(s) or list(s) were not started at their time of day"),
                None,
            ));
        }
        self.doc.missed_times = missed;
    }

    /// `what` is started, by whatever: that its time of day did not is news no more.
    pub(super) fn missed_time_made_up(&mut self, what: Missed) {
        let before = self.doc.missed_times.len();
        self.doc.missed_times.retain(|m| m.what != what);
        self.doc.warnings_dirty |= self.doc.missed_times.len() != before;
    }

    fn log_no_engine(&mut self, missed: usize) {
        self.record(
            LogKind::Trigger,
            LogLevel::Warn,
            format!(
                "{missed} time-of-day trigger(s) fell due while the engine was being replaced: \
                 they are not started late"
            ),
            None,
            Some(SOURCE.to_owned()),
        );
    }

    fn wall_clock_starts_list(&mut self, list: CueListId, local: i64) {
        let message = format!(
            "wall clock {}: {}",
            clock_text(local),
            self.list_label(list)
        );
        self.record(
            LogKind::Trigger,
            LogLevel::Info,
            message,
            None,
            Some(SOURCE.to_owned()),
        );
    }

    /// Whether any cue or list of the doc has its wall-clock trigger on.
    fn any_wall_clock_on(&self) -> bool {
        let ws = self.doc.model.ws();
        ws.cues().any(|c| c.triggers.wall_clock.enabled)
            || (ws.cue_lists.iter()).any(|l| l.settings.triggers.wall_clock.enabled)
    }

    fn wall_clock_starts(&mut self, cue: CueId, local: i64) {
        let label = self.cue_label(cue);
        let at = clock_text(local);
        let (armed, broken) = (
            self.doc.model.ws().find_cue(cue).is_some_and(|c| c.armed),
            {
                let engine = self.doc.model.engine();
                engine.broken_reason(cue).is_some()
                    || engine.problems(cue).iter().any(|p| !p.lets_play())
            },
        );
        let (level, message) = if broken {
            (
                LogLevel::Warn,
                format!("wall clock {at}: {label} is broken; its action does not run"),
            )
        } else if !armed {
            (
                LogLevel::Warn,
                format!("wall clock {at}: {label} is disarmed; its action does not run"),
            )
        } else {
            (LogLevel::Info, format!("wall clock {at}: {label}"))
        };
        self.record(
            LogKind::Trigger,
            level,
            message,
            Some(cue),
            Some(SOURCE.to_owned()),
        );
    }

    /// A step in which the local clock did not move with real time, logged only when the
    /// workspace has a wall-clock trigger on (a computer waking from sleep is no news
    /// otherwise).
    fn log_jump(&mut self, jump: &WallClockJump, missed: usize) {
        if missed == 0 && !self.any_wall_clock_on() {
            return;
        }
        let (from, to) = (clock_text(jump.from), clock_text(jump.to));
        let what = if jump.to < jump.from {
            "went back"
        } else {
            "moved on"
        };
        let level = if missed == 0 {
            LogLevel::Info
        } else {
            LogLevel::Warn
        };
        self.record(
            LogKind::Trigger,
            level,
            format!(
                "the computer's clock {what} from {from} to {to} in {} real second(s); {missed} \
                 time-of-day trigger(s) passed over are not started late",
                jump.real
            ),
            None,
            Some(SOURCE.to_owned()),
        );
    }
}

/// `HH:MM:SS` of a local second.
fn clock_text(local: i64) -> String {
    let s = local.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_covers_the_seconds_it_was_worked_out_for_only() {
        let t = OffsetTable::work_out(100, |utc| Some(if utc >= 102 { 3600 } else { 0 }));
        assert_eq!(t.offset_at(99), None);
        assert_eq!(t.offset_at(100), Some(0));
        assert_eq!(t.offset_at(102), Some(3600));
        assert_eq!(t.offset_at(100 + AHEAD_SECS), None);
        assert_eq!(t.offset_at(i64::MIN), None);
        let failing = OffsetTable::work_out(100, |utc| (utc < 101).then_some(60));
        assert_eq!(failing.offset_at(100), Some(60));
        assert_eq!(failing.offset_at(101), None);
        assert_eq!(failing.offset_at(102), None);
    }

    #[test]
    fn clock_text_is_the_time_of_day() {
        assert_eq!(clock_text(0), "00:00:00");
        assert_eq!(clock_text(86_400 + 19 * 3600 + 25 * 60 + 7), "19:25:07");
        assert_eq!(clock_text(-1), "23:59:59");
    }
}
