// SPDX-License-Identifier: GPL-3.0-or-later

//! The equaliser: ten second-order stages in a row (see [`Svf`]) and an output level. A stage that
//! is off or flat is skipped, so an equaliser with nothing on changes no bit of its input.

use super::filter::{
    BUTTERWORTH, OUT, Shape, Svf, bell, faded, flush_states, gain, high_pass, high_shelf, low_pass,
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
    /// The stages that do something on this tick, a bit for each, and those of them that are only
    /// ringing out ([`Svf::is_idle`]).
    on: u16,
    idle: u16,
    /// Each channel's [`STAGES`] states.
    states: Vec<[f64; 2]>,
}

impl Eq {
    pub(super) fn new(rate: f64, channels: usize, params: &Params) -> Result<Self, BuildError> {
        let mut stages = [Svf::new(OUT); STAGES];
        for (stage, shape) in stages.iter_mut().zip(shapes(params, rate)) {
            *stage = Svf::new(shape);
        }
        let mut eq = Eq {
            rate,
            stages,
            output: Lines::new([gain(params.value(OUTPUT))]),
            on: 0,
            idle: 0,
            states: filled(channels * STAGES, [0.0; 2])?,
        };
        eq.sort();
        Ok(eq)
    }

    pub(super) fn aim(&mut self, params: &Params) {
        for (stage, shape) in self.stages.iter_mut().zip(shapes(params, self.rate)) {
            stage.aim(shape);
        }
        self.output.aim([gain(params.value(OUTPUT))]);
        self.sort();
    }

    /// Notes which stages have something to do. One that is out holds nothing.
    fn sort(&mut self) {
        (self.on, self.idle) = (0, 0);
        for (i, stage) in self.stages.iter().enumerate() {
            if stage.is_out() {
                let states = self.states.iter_mut().skip(i).step_by(STAGES);
                states.for_each(|state| *state = [0.0; 2]);
                continue;
            }
            self.on |= 1 << i;
            self.idle |= u16::from(stage.is_idle()) << i;
        }
    }

    pub(super) fn jump(&mut self, params: &Params) {
        for (stage, shape) in self.stages.iter_mut().zip(shapes(params, self.rate)) {
            *stage = Svf::new(shape);
        }
        self.output = Lines::new([gain(params.value(OUTPUT))]);
        self.sort();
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
        // What rang out in every channel has nothing to do either; in the others it changes nothing.
        let (mut on, mut idle) = (self.on, self.idle);
        while idle != 0 {
            let i = idle.trailing_zeros() as usize;
            idle &= idle - 1;
            let mut states = self.states.iter().skip(i).step_by(STAGES);
            if states.all(|state| *state == [0.0; 2]) {
                on &= !(1 << i);
            }
        }
        if on == 0 && self.output.rests_at([1.0]) {
            return;
        }
        // The arrays it works in are as long as the part, near enough.
        match frames {
            0..=8 => self.run::<8>(block, frames, on),
            9..=32 => self.run::<32>(block, frames, on),
            _ => self.run::<TICK_FRAMES>(block, frames, on),
        }
    }

    fn run<const N: usize>(&mut self, block: &mut [Channel], frames: usize, on: u16) {
        let mut levels = [0.0; N];
        for level in levels.iter_mut().take(frames) {
            [*level] = self.output.next();
        }
        let pairs = block.len().div_ceil(2);
        for (i, channels) in block.chunks_mut(2).enumerate() {
            // Every channel starts from the same stages; the last ones move them on.
            let (at, last) = (i * 2 * STAGES, i + 1 == pairs);
            match channels {
                [a, b] => self.run_channels([a, b], frames, on, &levels, at, last),
                [a] => self.run_channels([a], frames, on, &levels, at, last),
                _ => {}
            }
        }
    }

    /// `C` channels, whose states are from `at` on.
    fn run_channels<const C: usize, const N: usize>(
        &mut self,
        mut channels: [&mut Channel; C],
        frames: usize,
        mut on: u16,
        levels: &[f64; N],
        at: usize,
        last: bool,
    ) {
        let mut wide = [[0.0f64; C]; N];
        let x = wide.get_mut(..frames).unwrap_or_default();
        for (c, channel) in channels.iter().enumerate() {
            for (x, s) in x.iter_mut().zip(channel.iter()) {
                if let Some(x) = x.get_mut(c) {
                    *x = f64::from(flush(*s));
                }
            }
        }
        let none = Svf::new(OUT);
        let mut states = self
            .states
            .get_mut(at..)
            .unwrap_or_default()
            .chunks_mut(STAGES);
        let mut states: [&mut [[f64; 2]]; C] =
            std::array::from_fn(|_| states.next().unwrap_or_default());
        while on != 0 {
            let i = on.trailing_zeros() as usize;
            on &= on - 1;
            // An odd one out goes with one that does nothing (16).
            let j = on.trailing_zeros() as usize;
            on &= on.wrapping_sub(1);
            let stage = |i: usize| self.stages.get(i).unwrap_or(&none);
            let mut held = [[[0.0; C]; 2]; 2];
            for (i, held) in [i, j].into_iter().zip(&mut held) {
                for (c, states) in states.iter().enumerate() {
                    let state = states.get(i).copied().unwrap_or_default();
                    set_channel(held, c, state);
                }
            }
            let after = Svf::run_two([stage(i), stage(j)], x, &mut held);
            for (i, held) in [i, j].into_iter().zip(held) {
                for (c, states) in states.iter_mut().enumerate() {
                    if let Some(state) = states.get_mut(i) {
                        *state = held.map(|held| held.get(c).copied().unwrap_or(0.0));
                    }
                }
            }
            for (i, after) in [i, j].into_iter().zip(after).filter(|_| last) {
                if let Some(stage) = self.stages.get_mut(i) {
                    stage.go_to(after);
                }
            }
        }
        for (c, channel) in channels.iter_mut().enumerate() {
            for ((s, x), level) in channel.iter_mut().zip(&*x).zip(levels) {
                *s = flush((x.get(c).copied().unwrap_or(0.0) * level) as f32);
            }
        }
    }
}

/// Puts channel `c`'s `state` in its place among those of `C` channels.
fn set_channel<const C: usize>(held: &mut [[f64; C]; 2], c: usize, state: [f64; 2]) {
    for (held, state) in held.iter_mut().zip(state) {
        if let Some(held) = held.get_mut(c) {
            *held = state;
        }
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
