// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::panic, clippy::print_stdout, dead_code)]

//! How every wall-clock gate is judged and printed (the engine's `perf.rs` and `soak.rs`, and
//! `cpu_budget.rs`). It prints its best, median and worst sample, the limit, what the requirement asks
//! if the limit is tighter than that, and how much of the limit is left by the sample it goes by.
//! While the best is over the limit, a gate can take more samples ([`Gates::sample_again`]; a ratio
//! or several gates measured together: [`Gates::again_while`]). All gates are printed before any
//! fails.

use std::time::Duration;

/// What a gate's samples count. All but [`Unit::Speed`] are better the lower they are.
#[derive(Clone, Copy, PartialEq)]
enum Unit {
    /// Seconds.
    Time,
    /// Parts of the time a block lasts.
    Block,
    /// Times another measurement.
    Times,
    /// Times real time: better the higher.
    Speed,
}

impl Unit {
    fn text(self, n: f64) -> String {
        match self {
            Self::Time if n.is_finite() => format!("{:.2?}", Duration::from_secs_f64(n)),
            Self::Time => "none".into(),
            Self::Block => format!("{:.0} % of a block", n * 100.0),
            Self::Times => format!("{n:.2}x"),
            Self::Speed => format!("{n:.1}x real time"),
        }
    }
}

/// A limit, and the sample held against it: the best one, as what else a machine does only adds
/// time, unless [`Self::by_worst`].
#[derive(Clone, Copy)]
pub struct Gate {
    unit: Unit,
    limit: f64,
    asked: Option<f64>,
    worst: bool,
}

impl Gate {
    const fn new(unit: Unit, limit: f64) -> Self {
        let (asked, worst) = (None, false);
        Self {
            unit,
            limit,
            asked,
            worst,
        }
    }

    /// Under `limit`.
    pub fn time(limit: Duration) -> Self {
        Self::new(Unit::Time, limit.as_secs_f64())
    }

    /// Under the time the block lasts.
    pub const fn block() -> Self {
        Self::new(Unit::Block, 1.0)
    }

    /// Under `limit` times another measurement.
    pub const fn times(limit: f64) -> Self {
        Self::new(Unit::Times, limit)
    }

    /// Over `least` times real time.
    pub const fn speed(least: f64) -> Self {
        Self::new(Unit::Speed, least)
    }

    /// The requirement is `asked`, of which the limit is a part: printed with it.
    pub fn of(mut self, asked: Duration) -> Self {
        self.asked = Some(asked.as_secs_f64());
        self
    }

    /// Goes by the worst sample: what is timed is heard each time it happens.
    pub fn by_worst(mut self) -> Self {
        self.worst = true;
        self
    }

    /// Whether more samples could bring these under the limit: over it, by the best.
    pub fn over(&self, samples: &[f64]) -> bool {
        !self.worst && !self.line("", samples).1
    }

    /// [`Self::over`] for a [`Gate::time`].
    pub fn over_time(&self, samples: &[Duration]) -> bool {
        self.over(&seconds(samples))
    }

    /// The line printed for `samples`, and whether they pass.
    pub fn line(&self, what: &str, samples: &[f64]) -> (String, bool) {
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        if self.unit == Unit::Speed {
            sorted.reverse();
        }
        self.line_of(what, summary(&sorted), samples.len())
    }

    /// [`Self::line`] for the best, median and worst of `count` samples.
    fn line_of(&self, what: &str, [best, median, worst]: [f64; 3], count: usize) -> (String, bool) {
        let text = |n| self.unit.text(n);
        let (figure, name) = if self.worst {
            (worst, "worst")
        } else {
            (best, "best")
        };
        let used = if self.unit == Unit::Speed {
            self.limit / figure
        } else {
            figure / self.limit
        };
        let asked = self.asked.map_or(String::new(), |asked| {
            format!(
                " ({:.0} % of the {} asked)",
                self.limit / asked * 100.0,
                text(asked)
            )
        });
        let line = format!(
            "{what}: best {}, median {}, worst {} of {count}; limit {}{asked}; {:.0} % left by the {name}",
            text(best),
            text(median),
            text(worst),
            text(self.limit),
            (1.0 - used) * 100.0
        );
        // With no samples the figure is not a number, and nothing is under a limit.
        (line, used < 1.0)
    }
}

/// The best, median and worst of samples sorted from the best on.
fn summary(sorted: &[f64]) -> [f64; 3] {
    let at = |i: usize| sorted.get(i).copied().unwrap_or(f64::NAN);
    [
        at(0),
        at(sorted.len() / 2),
        at(sorted.len().saturating_sub(1)),
    ]
}

/// Most samples taken again for one gate, and the wait before each: some seconds in all, as what else a
/// machine does comes in bursts.
const AGAIN: usize = 12;
const PAUSE: Duration = Duration::from_millis(500);
/// Most of them in a whole run, however many of its gates are over: some minutes.
const AGAIN_IN_ALL: usize = 100;
/// Most time they may take in a whole run, the last one begun under it: one sample can be seconds.
const AGAIN_TIME: Duration = Duration::from_secs(360);

/// The gates judged so far.
pub struct Gates {
    failed: Vec<String>,
    /// What is left of [`AGAIN_IN_ALL`].
    spare: usize,
    /// What has gone of [`AGAIN_TIME`].
    spent: Duration,
    pause: Duration,
}

impl Default for Gates {
    fn default() -> Self {
        Self::new(AGAIN_IN_ALL, PAUSE)
    }
}

impl Gates {
    /// With other bounds than the usual ones, for a test of this.
    pub fn new(spare: usize, pause: Duration) -> Self {
        Self {
            failed: Vec::new(),
            spare,
            spent: Duration::ZERO,
            pause,
        }
    }

    /// While the best of `samples` is over the limit of `gate`, takes another with `sample`: other load
    /// makes a sample slower, never quicker, so one under the limit shows what the code itself
    /// takes. Code that is too slow every time stays over; code that is over only in some samples
    /// can pass. A gate that goes by the worst sample is left as it is.
    pub fn sample_again(
        &mut self,
        gate: Gate,
        samples: &mut Vec<f64>,
        mut sample: impl FnMut() -> f64,
    ) {
        let over = |samples: &Vec<f64>| gate.over(samples);
        self.again_while(samples, over, |samples| samples.push(sample()));
    }

    /// [`Self::sample_again`] for whatever `samples` holds: `more` adds to it while `over` says that
    /// a gate of it is over, and is to measure from the same state each time.
    pub fn again_while<S>(
        &mut self,
        samples: &mut S,
        over: impl Fn(&S) -> bool,
        mut more: impl FnMut(&mut S),
    ) {
        for _ in 0..AGAIN {
            if !over(samples) || self.spare == 0 || self.spent >= AGAIN_TIME {
                return;
            }
            self.spare -= 1;
            let began = std::time::Instant::now();
            std::thread::sleep(self.pause);
            more(samples);
            self.spent += began.elapsed();
        }
    }

    /// [`Self::again_while`] for gates of which one is a ratio: once over, all the rounds are taken
    /// before it is judged. A burst of load on the smaller side alone makes a ratio look better than
    /// the code is, so the first round that brings it under proves nothing; the bests of many do.
    pub fn again_in_full<S>(
        &mut self,
        samples: &mut S,
        over: impl Fn(&S) -> bool,
        more: impl FnMut(&mut S),
    ) {
        if over(samples) {
            self.again_while(samples, |_| true, more);
        }
    }

    /// Prints how `samples` stand against `gate`.
    pub fn judge(&mut self, what: &str, gate: Gate, samples: &[f64]) {
        self.note(gate.line(what, samples));
    }

    /// [`Self::judge`] for a [`Gate::time`].
    pub fn judge_time(&mut self, what: &str, gate: Gate, samples: &[Duration]) {
        self.judge(what, gate, &seconds(samples));
    }

    /// Holds the best of `samples` under `limit` times the best of `base` ([`times_line`]).
    pub fn judge_times(&mut self, what: &str, limit: f64, samples: &[Duration], base: &[Duration]) {
        self.note(times_line(what, limit, samples, base));
    }

    fn note(&mut self, (line, passed): (String, bool)) {
        println!("{}{line}", if passed { "" } else { "OVER: " });
        if !passed {
            self.failed.push(line);
        }
    }

    /// Fails with every gate that was over its limit.
    pub fn finish(self) {
        assert!(self.failed.is_empty(), "over the limit: {:#?}", self.failed);
    }
}

/// Whether [`Gates::judge_times`] would find these over.
pub fn times_over(limit: f64, samples: &[Duration], base: &[Duration]) -> bool {
    !times_line("", limit, samples, base).1
}

/// The best of `samples` against `limit` times the best of `base`, as what else the machine does can
/// fall on either. The median and worst printed are the medians' and the worsts' likewise.
fn times_line(what: &str, limit: f64, samples: &[Duration], base: &[Duration]) -> (String, bool) {
    let of = |samples| {
        let mut sorted = seconds(samples);
        sorted.sort_by(f64::total_cmp);
        summary(&sorted)
    };
    let ([a, b, c], [x, y, z]) = (of(samples), of(base));
    Gate::times(limit).line_of(what, [a / x, b / y, c / z], samples.len())
}

fn seconds(samples: &[Duration]) -> Vec<f64> {
    samples.iter().map(Duration::as_secs_f64).collect()
}
