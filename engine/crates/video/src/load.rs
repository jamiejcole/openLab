// SPDX-License-Identifier: GPL-3.0-or-later

//! Whether the graphics card keeps up with what is on show, and which effects go when it does
//! not: worked out from the time it needed for each draw, with the time passed in (since any start,
//! the same for all).
//!
//! What it needs is the least of each output's last [`FRAMES`] draws, so one slow frame never
//! counts, as a share of the time between two frames, all outputs together: they share the card.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use crate::effects::Chain;

/// How many draws of an output in a row are looked at.
const FRAMES: usize = 3;
/// The most of the card's time that all outputs may need together. Under the whole of it: the
/// system draws with it too, and effects are to go before frames do.
const MOST: f64 = 0.9;
/// Past this share more than half of the frames are lost: effects then go many at a time.
const FAR_OVER: f64 = 2.0;
/// How long it must need too much, draw after draw.
const LASTS: Duration = Duration::from_millis(250);
/// How long a display may show nothing new, with the card busy, before all that may go does: a
/// third of what fails the display (`host::SKIP_LIMIT`).
pub const STARVED: Duration = Duration::from_secs(1);
/// How long the card must need too much for that to be why a display shows nothing new; and how
/// long after its last draw one that takes no frames, with none under way, is asleep.
const STUCK: Duration = Duration::from_millis(100);

/// What a target of drawing is known by from frame to frame.
pub fn target_key(target: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    target.hash(&mut hasher);
    hasher.finish()
}

/// When the graphics card worked on one draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawTime {
    /// What was drawn on ([`target_key`]).
    pub target: u64,
    /// How long ago the draw was given to the card.
    pub age: Duration,
    /// Its start and end in seconds of the card's own clock.
    pub start: f64,
    pub end: f64,
}

/// What the graphics card did since it was last asked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardTimes {
    /// The draws it finished, in the order they were given.
    pub done: Vec<DrawTime>,
    /// The draws it is still busy with: what each is on and how long ago it was given.
    pub waiting: Vec<(u64, Duration)>,
}

/// An output drawn now.
#[derive(Clone, Copy, Debug)]
pub struct Output {
    pub key: u64,
    /// The seconds between two of its frames.
    pub period: f64,
    /// For how long it has shown nothing new, if it took no frame last.
    pub starved: Option<Duration>,
}

/// How much of a cue's look is left out for the card's sake, each with those before it. The rule:
/// what goes never leaves a colour brighter, or shows what was hidden. So the effects of single
/// pixels never do (a brightness turned down, a key, a shutter): they are one draw, whatever they are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shed {
    #[default]
    Nothing,
    /// The effects that read a pixel's surroundings: by far the costliest.
    Areas,
    /// A blend mode that only brightens too ([`BlendMode::only_brightens`](crate::effects::BlendMode::only_brightens)).
    /// Drawn as Normal the cue still covers what is below it, so only a display that shows nothing
    /// new any more is a reason.
    Blend,
}

impl Shed {
    /// What goes first of `look`, whatever its values are now.
    pub fn first(look: &Chain) -> Self {
        if look.needs_room() {
            Self::Areas
        } else {
            Self::Blend
        }
    }
}

/// How much goes at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// One cue's.
    One,
    /// Every cue's that reads a pixel's surroundings.
    Kind,
    /// All that may go.
    All,
}

/// A cue as it is drawn now.
#[derive(Clone, Copy, Debug)]
pub struct Shown {
    pub picture: u64,
    /// An audition's.
    pub guest: bool,
    /// Its look less what it goes without already.
    pub look: Chain,
}

/// Which cues of `shown` (the lowest first) go without what in this step. The order is fixed: the
/// effects of a pixel's surroundings, those of auditions first, then the lowest cue's.
pub fn choose(step: Step, shown: &[Shown]) -> Vec<(u64, Shed)> {
    if step == Step::All {
        let most = |look: &Chain| {
            [Shed::Blend, Shed::Areas]
                .into_iter()
                .find(|kind| look.costs(*kind))
        };
        return (shown.iter())
            .filter_map(|c| Some((c.picture, most(&c.look)?)))
            .collect();
    }
    let mut with: Vec<&Shown> = (shown.iter())
        .filter(|c| c.look.costs(Shed::Areas))
        .collect();
    with.sort_by_key(|c| !c.guest);
    if step == Step::One {
        with.truncate(1);
    }
    with.iter().map(|c| (c.picture, Shed::Areas)).collect()
}

/// One output's last draws.
#[derive(Default)]
struct Seen {
    /// The time each took of the card, in shares of the time between two frames, newest first.
    shares: [Option<f64>; FRAMES],
    /// When the last was heard of.
    heard: Duration,
}

impl Seen {
    /// What every one of the last draws needed; nothing until there were enough.
    fn steady(&self) -> f64 {
        let least = |least: Option<f64>, share: &Option<f64>| Some(least?.min((*share)?));
        (self.shares.iter())
            .fold(Some(f64::INFINITY), least)
            .unwrap_or(0.0)
    }

    fn last(&self) -> f64 {
        self.shares.first().copied().flatten().unwrap_or(0.0)
    }
}

/// How busy what is on show keeps the graphics card.
#[derive(Default)]
pub struct Load {
    seen: HashMap<u64, Seen>,
    /// Where the card's clock was at the end of the last draw.
    ended: f64,
    /// Since when it needs too much.
    over: Option<Duration>,
    /// When something last went: draws from before it tell nothing.
    shed: Option<Duration>,
    /// A display has shown nothing new for [`STARVED`].
    starved: bool,
    /// The card has been busy with a draw of such a display for as long.
    stuck: bool,
}

impl Load {
    /// Takes what the card did, `on` being the outputs drawn now.
    pub fn take(&mut self, now: Duration, times: CardTimes, on: &[Output]) {
        let waits = |key: u64, by: Duration| {
            (times.waiting.iter()).any(|(target, age)| *target == key && *age >= by)
        };
        let starved = |o: &&Output| o.starved.is_some_and(|t| t >= STARVED);
        self.starved = on.iter().any(|o| starved(&o));
        self.stuck = on.iter().filter(starved).any(|o| waits(o.key, STARVED));
        // Old times go: of an output that is gone, that sleeps (it takes no frame though the card
        // is done with its last), or that nothing was drawn on for a while.
        self.seen.retain(|key, seen| {
            let quiet = now.saturating_sub(seen.heard);
            on.iter().find(|o| o.key == *key).is_some_and(|o| {
                let most = if o.starved.is_some() { STUCK } else { LASTS };
                quiet < most || waits(*key, Duration::ZERO)
            })
        });
        if self.share(Seen::last) <= MOST {
            self.over = None;
        }
        for draw in times.done {
            if !draw.start.is_finite() || !draw.end.is_finite() || draw.end <= draw.start {
                continue;
            }
            // Two draws may overlap on the card: the time of both counts once. A clock that
            // went back is another card's.
            let from = if draw.end < self.ended {
                draw.start
            } else {
                draw.start.max(self.ended)
            };
            self.ended = draw.end;
            if (self.shed).is_some_and(|at| now.saturating_sub(draw.age) < at) {
                continue;
            }
            if let Some(output) = on.iter().find(|o| o.key == draw.target) {
                let seen = self.seen.entry(output.key).or_default();
                seen.heard = now;
                seen.shares.rotate_right(1);
                if let Some(newest) = seen.shares.first_mut() {
                    *newest = Some((draw.end - from) / output.period);
                }
            }
        }
        if self.share(Seen::last) > MOST {
            self.over.get_or_insert(now);
        } else {
            self.over = None;
        }
    }

    fn share(&self, of: impl Fn(&Seen) -> f64) -> f64 {
        self.seen.values().map(of).sum()
    }

    /// Whether effects are to go now, and how many. A display may show nothing new for another
    /// reason (asleep, going away): effects are why only if the card still has a draw of its own,
    /// or needs too much, draw after draw.
    pub fn step(&self, now: Duration) -> Option<Step> {
        let steady = self.share(Seen::steady);
        let over =
            |by: Duration| steady > MOST && self.over.is_some_and(|t| now.saturating_sub(t) >= by);
        if self.starved && (self.stuck || over(STUCK)) {
            return Some(Step::All);
        }
        if !over(LASTS) {
            return None;
        }
        Some(if steady > FAR_OVER {
            Step::Kind
        } else {
            Step::One
        })
    }

    /// Something went: what the card needs is found out afresh, from the draws that follow.
    pub fn shed(&mut self, now: Duration) {
        self.seen.clear();
        self.over = None;
        self.shed = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::{BlendMode, Effect};

    /// Seconds between two frames.
    const FRAME: f64 = 1.0 / 60.0;

    fn output(key: u64) -> Output {
        Output {
            key,
            period: FRAME,
            starved: None,
        }
    }

    /// A graphics card that is given a frame every 60th of a second, or as soon as it is done with
    /// the one before.
    struct Card {
        load: Load,
        /// Seconds so far.
        at: f64,
        outputs: Vec<u64>,
    }

    impl Card {
        fn new(outputs: &[u64]) -> Self {
            Self {
                load: Load::default(),
                at: 0.0,
                outputs: outputs.to_vec(),
            }
        }

        fn now(&self) -> Duration {
            Duration::from_secs_f64(self.at)
        }

        /// A frame that needs so many seconds for each output; what is to go after it.
        fn frame(&mut self, needs: &[f64]) -> Option<Step> {
            let sent = self.at;
            let mut end = self.at;
            self.at = (self.at + FRAME).max(self.at + needs.iter().sum::<f64>());
            let age = Duration::from_secs_f64(self.at - sent);
            let done = (self.outputs.iter().zip(needs))
                .map(|(target, needs)| {
                    let start = end;
                    end += needs;
                    DrawTime {
                        target: *target,
                        age,
                        start,
                        end,
                    }
                })
                .collect();
            let on: Vec<_> = self.outputs.iter().map(|o| output(*o)).collect();
            let waiting = Vec::new();
            self.load.take(self.now(), CardTimes { done, waiting }, &on);
            self.load.step(self.now())
        }

        /// Frames alike for at most `seconds`: when something is to go, and how much.
        fn run(&mut self, needs: &[f64], seconds: f64) -> Option<(f64, Step)> {
            let from = self.at;
            while self.at - from < seconds {
                if let Some(step) = self.frame(needs) {
                    return Some((self.at - from, step));
                }
            }
            None
        }
    }

    #[test]
    fn a_card_that_keeps_up_loses_nothing_and_neither_does_one_slow_frame() {
        let mut card = Card::new(&[1]);
        assert_eq!(card.run(&[0.8 * FRAME], 10.0), None);
        // One after the other, but never as many in a row as are looked at.
        for _ in 0..20 {
            assert_eq!(card.frame(&[0.9]), None);
            assert_eq!(card.run(&[0.5 * FRAME], 0.1), None);
        }
        // Slow for a moment, and well again.
        assert_eq!(card.run(&[1.2 * FRAME], 0.2), None);
        assert_eq!(card.run(&[0.5 * FRAME], 10.0), None);
    }

    #[test]
    fn a_slow_card_loses_one_cues_effects_at_a_time_and_a_far_too_slow_one_many() {
        let mut card = Card::new(&[1]);
        let (after, step) = card.run(&[1.2 * FRAME], 3.0).unwrap();
        assert_eq!(step, Step::One);
        assert!((0.25..0.35).contains(&after), "{after}");
        // Found out afresh from there: what was given to the card before tells nothing.
        card.at += FRAME;
        card.load.shed(card.now());
        let old = DrawTime {
            target: 1,
            age: Duration::from_millis(1),
            start: card.at,
            end: card.at + 1.0,
        };
        let done = vec![old; FRAMES];
        let times = CardTimes {
            done,
            waiting: Vec::new(),
        };
        card.load.take(card.now(), times, &[output(1)]);
        assert_eq!(card.load.share(Seen::last), 0.0);
        card.at += 1.0;
        assert_eq!(card.run(&[0.7 * FRAME], 10.0), None);
        let (after, step) = card.run(&[1.0 * FRAME], 3.0).unwrap();
        assert_eq!(step, Step::One);
        assert!((0.25..0.35).contains(&after), "{after}");

        let mut card = Card::new(&[1]);
        let (after, step) = card.run(&[4.0 * FRAME], 3.0).unwrap();
        assert_eq!(step, Step::Kind);
        assert!(after < 0.5, "{after}");
    }

    #[test]
    fn outputs_share_the_card_and_a_slow_frame_of_one_is_none_of_the_others() {
        let mut card = Card::new(&[1, 2, 3]);
        assert_eq!(card.run(&[0.28 * FRAME; 3], 10.0), None);
        assert_eq!(card.frame(&[0.9, 0.28 * FRAME, 0.28 * FRAME]), None);
        // The first output draws nothing for a while: its slow frame stays its last.
        let on: Vec<_> = [1, 2, 3].map(output).to_vec();
        for _ in 0..60 {
            let (age, start) = (Duration::from_secs_f64(FRAME), card.at);
            card.at += FRAME;
            let done = vec![DrawTime {
                target: 2,
                age,
                start,
                end: start + 0.28 * FRAME,
            }];
            let waiting = Vec::new();
            card.load.take(card.now(), CardTimes { done, waiting }, &on);
            assert_eq!(card.load.step(card.now()), None);
        }
        assert_eq!(card.run(&[0.28 * FRAME; 3], 1.0), None);
        let (_, step) = card.run(&[0.4 * FRAME; 3], 3.0).unwrap();
        assert_eq!(step, Step::One, "too much together alone");
        // With an output gone, what it needed is too.
        let mut two = Card::new(&[1, 2]);
        assert_eq!(two.run(&[0.6 * FRAME; 2], 0.2), None);
        two.outputs.pop();
        assert_eq!(two.run(&[0.6 * FRAME], 10.0), None);
    }

    /// The card's clock: overlapping draws count once, one that starts again (another card's) is
    /// followed, and what is no time is none.
    #[test]
    fn times_are_read_by_the_cards_own_clock() {
        let (now, age) = (Duration::from_secs(5), Duration::ZERO);
        let on = [Output {
            period: 1.0,
            ..output(1)
        }];
        let mut load = Load::default();
        let mut share = |start: f64, end: f64| {
            let done = vec![DrawTime {
                target: 1,
                age,
                start,
                end,
            }];
            let waiting = Vec::new();
            load.take(now, CardTimes { done, waiting }, &on);
            load.share(Seen::last)
        };
        assert_eq!(share(10.0, 10.5), 0.5);
        assert_eq!(share(10.25, 10.75), 0.25);
        for (start, end) in [
            (0.0, 0.0),
            (12.0, 11.0),
            (f64::NAN, 1.0),
            (1.0, f64::INFINITY),
        ] {
            assert_eq!(share(start, end), 0.25);
        }
        assert_eq!(share(1.0, 1.125), 0.125);
    }

    /// A display that shows nothing new loses all its cues' effects after a second if the card is
    /// busy with it yet, and none if it is not: it is asleep then, or going away.
    #[test]
    fn a_starved_display_loses_everything_in_time_only_if_the_card_is_busy() {
        let now = Duration::from_secs(5);
        let ms = Duration::from_millis;
        let step = |waiting: Vec<(u64, Duration)>, starved: u64| {
            let mut load = Load::default();
            let first = Output {
                starved: Some(ms(starved)),
                ..output(1)
            };
            let done = Vec::new();
            load.take(now, CardTimes { done, waiting }, &[first, output(2)]);
            load.step(now)
        };
        assert_eq!(step(vec![], 2900), None);
        assert_eq!(step(vec![(1, ms(20))], 2900), None);
        assert_eq!(step(vec![(1, ms(950))], 900), None);
        assert_eq!(step(vec![(1, ms(1050))], 1000), Some(Step::All));
        // Another's slow frame, and a draw of a display that was unplugged.
        assert_eq!(step(vec![(2, ms(1050)), (3, ms(9000))], 1000), None);
        assert!(STARVED * 2 < crate::host::SKIP_LIMIT);
    }

    /// Old times are none: not of a display that sleeps now, nor after nothing was drawn.
    #[test]
    fn old_times_are_forgotten() {
        let mut card = Card::new(&[1]);
        assert_eq!(card.run(&[1.2 * FRAME], 0.2), None);
        // Nothing plays for ten seconds.
        card.at += 10.0;
        assert_eq!(card.run(&[1.2 * FRAME], 0.2), None);
        assert!(card.run(&[1.2 * FRAME], 0.2).is_some());
        // Asleep after slow frames, the card idle; then one still busy with its last.
        for (busy, goes) in [(false, None), (true, Some(Step::One))] {
            let mut card = Card::new(&[1]);
            assert_eq!(card.run(&[1.2 * FRAME], 0.2), None);
            card.at += 0.15;
            let on = Output {
                starved: Some(Duration::from_millis(150)),
                ..output(1)
            };
            let times = CardTimes {
                done: Vec::new(),
                waiting: if busy {
                    vec![(1, Duration::from_millis(150))]
                } else {
                    Vec::new()
                },
            };
            card.load.take(card.now(), times, &[on]);
            assert_eq!(card.load.step(card.now()), goes);
        }
    }

    #[test]
    fn effects_go_in_one_order_and_those_of_single_pixels_never() {
        let blur = Effect::Blur {
            shape: crate::effects::BlurShape::Gaussian,
            radius: 9.0,
        };
        let colour = Effect::Exposure { stops: 1.0 };
        let cue = |picture, guest, effects: &[Effect], mode| Shown {
            picture,
            guest,
            look: Chain::new(effects, mode),
        };
        let mut shown = [
            cue(1, false, &[colour], BlendMode::Normal),
            cue(2, false, &[colour], BlendMode::Add),
            cue(3, false, &[blur, colour], BlendMode::Multiply),
            cue(4, false, &[blur], BlendMode::Add),
            cue(5, true, &[blur, colour], BlendMode::Normal),
        ];
        let (areas, blend) = (Shed::Areas, Shed::Blend);
        assert_eq!(choose(Step::Kind, &shown), [5, 3, 4].map(|p| (p, areas)));
        assert_eq!(
            choose(Step::All, &shown),
            [(2, blend), (3, areas), (4, blend), (5, areas)]
        );
        let mut order = Vec::new();
        while let [(picture, shed)] = choose(Step::One, &shown)[..] {
            order.push((picture, shed));
            let cue = shown.iter_mut().find(|c| c.picture == picture).unwrap();
            cue.look = cue.look.shed(shed);
        }
        assert_eq!(order, [(5, areas), (3, areas), (4, areas)]);
        // A blend mode goes only with everything.
        assert_eq!(choose(Step::All, &shown), [(2, blend), (4, blend)]);
        assert_eq!(shown[2].look, Chain::new(&[colour], BlendMode::Multiply));
    }
}
