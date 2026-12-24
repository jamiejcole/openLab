// SPDX-License-Identifier: GPL-3.0-or-later

//! The equaliser: ten second-order stages in a row (see [`Svf`]) and an output level. A stage that
//! is off or flat is skipped, so an equaliser with nothing on changes no bit of its input.

use super::filter::{
    BUTTERWORTH, Shape, Svf, bell, faded, flush_states, gain, high_pass, high_shelf, low_pass,
    low_shelf,
};
use super::params::{ParamSpec, Params};
use super::smoothing::{Channel, Lines, TICK_FRAMES, flush};
use super::{BuildError, filled};

const fn freq(name: &'static str, default: f32) -> ParamSpec {
    ParamSpec::ratio(name, 20.0, 20_000.0, default)
}

const fn cut(name: &'static str, default: f32) -> ParamSpec {
    ParamSpec::cut(name, 20.0, 20_000.0, default)
}

const fn level(name: &'static str) -> ParamSpec {
    ParamSpec::even(name, -24.0, 24.0, 0.0)
}

const fn q(name: &'static str) -> ParamSpec {
    ParamSpec::ratio(name, 0.1, 18.0, 1.0)
}

pub(super) const PARAMS: [ParamSpec; 29] = [
    ParamSpec::switch("high_pass.on"),
    cut("high_pass.freq", 80.0),
    ParamSpec::ends("high_pass.slope", 12.0, 24.0),
    ParamSpec::switch("low_shelf.on"),
    freq("low_shelf.freq", 100.0),
    level("low_shelf.gain"),
    ParamSpec::switch("band_1.on"),
    freq("band_1.freq", 200.0),
    level("band_1.gain"),
    q("band_1.q"),
    ParamSpec::switch("band_2.on"),
    freq("band_2.freq", 800.0),
    level("band_2.gain"),
    q("band_2.q"),
    ParamSpec::switch("band_3.on"),
    freq("band_3.freq", 2_500.0),
    level("band_3.gain"),
    q("band_3.q"),
    ParamSpec::switch("band_4.on"),
    freq("band_4.freq", 6_000.0),
    level("band_4.gain"),
    q("band_4.q"),
    ParamSpec::switch("high_shelf.on"),
    freq("high_shelf.freq", 8_000.0),
    level("high_shelf.gain"),
    ParamSpec::switch("low_pass.on"),
    cut("low_pass.freq", 12_000.0),
    ParamSpec::ends("low_pass.slope", 12.0, 24.0),
    level("output"),
];

// Where each group starts in [`PARAMS`].
const HIGH_PASS: usize = 0;
const LOW_SHELF: usize = 3;
const BANDS: [usize; 4] = [6, 10, 14, 18];
const HIGH_SHELF: usize = 22;
const LOW_PASS: usize = 25;
const OUTPUT: usize = 28;

const STAGES: usize = 10;

pub(super) struct Eq {
    rate: f64,
    stages: [Svf; STAGES],
    output: Lines<1>,
    /// Each channel's [`STAGES`] states.
    states: Vec<[f64; 2]>,
}

impl Eq {
    pub(super) fn new(rate: f64, channels: usize, params: &Params) -> Result<Self, BuildError> {
        let mut stages = [Svf::new([1.0, 1.0, 1.0, 1.0, 0.0, 0.0]); STAGES];
        for (stage, shape) in stages.iter_mut().zip(shapes(params, rate)) {
            *stage = Svf::new(shape);
        }
        Ok(Eq {
            rate,
            stages,
            output: Lines::new([gain(params.value(OUTPUT))]),
            states: filled(channels * STAGES, [0.0; 2])?,
        })
    }

    pub(super) fn aim(&mut self, params: &Params) {
        for (stage, shape) in self.stages.iter_mut().zip(shapes(params, self.rate)) {
            stage.aim(shape);
        }
        self.output.aim([gain(params.value(OUTPUT))]);
    }

    pub(super) fn clear(&mut self) {
        self.states.fill([0.0; 2]);
    }

    /// Puts a fault in the first stage of the first channel.
    #[cfg(test)]
    pub(super) fn poison(&mut self) {
        self.states[0] = [f64::NAN; 2];
    }

    pub(super) fn tick(&mut self) {
        flush_states(&mut self.states);
    }

    pub(super) fn process(&mut self, block: &mut [Channel], frames: usize) {
        let level = !self.output.rests_at([1.0]);
        let mut flat = !level;
        for states in self.states.as_chunks_mut::<STAGES>().0 {
            for (stage, state) in self.stages.iter().zip(states) {
                if stage.is_out() {
                    *state = [0.0; 2];
                }
                flat &= stage.is_flat(state);
            }
        }
        if flat {
            return;
        }
        let (mut stages, mut output) = (self.stages, self.output);
        for (channel, states) in block
            .iter_mut()
            .zip(self.states.as_chunks_mut::<STAGES>().0)
        {
            let mut wide = [0.0f64; TICK_FRAMES];
            let Some(x) = wide.get_mut(..frames) else {
                return;
            };
            for (x, s) in x.iter_mut().zip(channel.iter()) {
                *x = f64::from(flush(*s));
            }
            for ((stage, after), state) in self.stages.iter().zip(&mut stages).zip(states) {
                if !stage.is_flat(state) {
                    *after = stage.run(x, state);
                }
            }
            output = self.output;
            for (s, x) in channel.iter_mut().zip(x.iter()) {
                let [g] = output.next();
                *s = flush((*x * g) as f32);
            }
        }
        self.stages = stages;
        self.output = output;
    }
}

/// The ten stages as the parameters have them now. The gentler slope is one Butterworth stage; the
/// steeper is the two of a fourth-order Butterworth filter, and a change of slope glides between them.
fn shapes(p: &Params, rate: f64) -> [Shape; STAGES] {
    let cut = |at: usize, filter: fn(f64, f64, f64) -> Shape| {
        let (on, freq) = (p.value(at), p.value(at + 1));
        let steep = (p.value(at + 2) - 12.0) / 12.0;
        let k = 1.0 / BUTTERWORTH + (FOURTH_ORDER_K[0] - 1.0 / BUTTERWORTH) * steep;
        [
            faded(filter(freq, 1.0 / k, rate), on),
            faded(filter(freq, 1.0 / FOURTH_ORDER_K[1], rate), on * steep),
        ]
    };
    let band = |at: usize| {
        let shape = bell(p.value(at + 1), p.value(at + 3), p.value(at + 2), rate);
        faded(shape, p.value(at))
    };
    let shelf = |at: usize, filter: fn(f64, f64, f64) -> Shape| {
        faded(filter(p.value(at + 1), p.value(at + 2), rate), p.value(at))
    };
    let [high_1, high_2] = cut(HIGH_PASS, high_pass);
    let [low_1, low_2] = cut(LOW_PASS, low_pass);
    let [b1, b2, b3, b4] = BANDS.map(band);
    [
        high_1,
        high_2,
        shelf(LOW_SHELF, low_shelf),
        b1,
        b2,
        b3,
        b4,
        shelf(HIGH_SHELF, high_shelf),
        low_1,
        low_2,
    ]
}

/// `1 / Q` of a fourth-order Butterworth filter's two stages: `2·cos(π/8)` and `2·sin(π/8)`.
const FOURTH_ORDER_K: [f64; 2] = [1.847_759_065_022_573_5, 0.765_366_864_730_179_5];
