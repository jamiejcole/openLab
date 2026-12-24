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

use openlab_core::stage_link::Crowd;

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
/// How long it must need too much, draw after draw, before auditions give way by a step, and how
/// long in all before they end: after two steps they are gone as soon as the show would lose its
/// first effects ([`LASTS`]). Long enough for the draws under way at a step to be done.
const GIVES: Duration = Duration::from_millis(75);
const ENDS: Duration = Duration::from_millis(200);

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

/// How much of a cue's look is left out for the card's sake, each with those before it. The effects
/// of single pixels never are (a brightness turned down, a key and a shutter hide things): they
/// are one draw, whatever they are. Nor is a blend mode that may darken.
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
    /// It needs too much: from when the first such draw was sent to where the last one ended, had
    /// it not waited. Not as time passes: nothing may have been drawn, or been heard of.
    over: Option<(Duration, Duration)>,
    /// The same without beginning again as something goes: until every output has a draw that needs
    /// enough again, or nothing was heard of for [`LASTS`].
    crowded: Option<(Duration, Duration)>,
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
        // is done with its last), or that nothing was drawn on for a while. That is from when its
        // last draw was heard of to when the next was sent, not heard of: a slow draw is no pause.
        self.seen.retain(|key, seen| {
            let done = times.done.iter().map(|d| (d.target, d.age));
            let next = done
                .chain(times.waiting.iter().copied())
                .filter(|(target, _)| target == key)
                .map(|(_, age)| now.saturating_sub(age))
                .min();
            let quiet = next.unwrap_or(now).saturating_sub(seen.heard);
            on.iter().find(|o| o.key == *key).is_some_and(|o| {
                let most = if o.starved.is_some() { STUCK } else { LASTS };
                quiet < most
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
                let sent = now.saturating_sub(draw.age);
                let ended = Duration::try_from_secs_f64(draw.end - from)
                    .map_or(Duration::MAX, |took| sent.saturating_add(took));
                if self.share(Seen::last) <= MOST {
                    self.over = None;
                    // What an output not heard of since something went needs is not known.
                    let known = |o: &Output| o.starved.is_some() || self.seen.contains_key(&o.key);
                    if on.iter().all(known) {
                        self.crowded = None;
                    }
                    continue;
                }
                self.over = Some(match self.over {
                    Some((first, last)) => (first, last.max(ended)),
                    None => (sent, ended),
                });
                self.crowded = Some(match self.crowded {
                    Some((first, last)) if sent.saturating_sub(last) < LASTS => {
                        (first, last.max(ended))
                    }
                    _ => (sent, ended),
                });
            }
        }
    }

    fn share(&self, of: impl Fn(&Seen) -> f64) -> f64 {
        self.seen.values().map(of).sum()
    }

    /// Whether effects are to go now, and how many. A display may show nothing new for another
    /// reason (asleep, going away): effects are why only if the card still has a draw of its own,
    /// or needs too much, draw after draw.
    pub fn step(&self) -> Option<Step> {
        if self.starves(STUCK) {
            return Some(Step::All);
        }
        if !self.is_over(LASTS) {
            return None;
        }
        Some(if self.share(Seen::steady) > FAR_OVER {
            Step::Kind
        } else {
            Step::One
        })
    }

    /// Whether auditions are to give way now, and how far. The show waits for them, so sooner
    /// than anything of its own goes.
    pub fn crowd(&self) -> Option<Crowd> {
        // Each ask begins the measure again, so no more is waited for than before an ask.
        if self.starves(GIVES) {
            return Some(Crowd::Starved);
        }
        let long = (self.crowded).is_some_and(|(from, to)| to.saturating_sub(from) >= ENDS);
        (self.is_over(GIVES)).then_some(if long { Crowd::Long } else { Crowd::Short })
    }

    /// The card needs too much, draw after draw, for `by`.
    fn is_over(&self, by: Duration) -> bool {
        self.share(Seen::steady) > MOST
            && (self.over).is_some_and(|(from, to)| to.saturating_sub(from) >= by)
    }

    /// A display shows nothing new for want of the card, which has needed too much for `by`.
    fn starves(&self, by: Duration) -> bool {
        self.starved && (self.stuck || self.is_over(by))
    }

    /// Something went, or was asked to go: what the card needs is found out afresh, from the draws
    /// that follow.
    pub fn shed(&mut self, now: Duration) {
        self.seen.clear();
        self.over = None;
        self.shed = Some(now);
    }

    /// Other auditions are drawn, or none: nothing from before is theirs.
    pub fn afresh(&mut self, now: Duration) {
        self.shed(now);
        self.crowded = None;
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
            self.load.step()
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
            assert_eq!(card.load.step(), None);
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
            load.step()
        };
        assert_eq!(step(vec![], 2900), None);
        assert_eq!(step(vec![(1, ms(20))], 2900), None);
        assert_eq!(step(vec![(1, ms(950))], 900), None);
        assert_eq!(step(vec![(1, ms(1050))], 1000), Some(Step::All));
        // Another's slow frame, and a draw of a display that was unplugged.
        assert_eq!(step(vec![(2, ms(1050)), (3, ms(9000))], 1000), None);
        assert!(STARVED * 2 < crate::host::SKIP_LIMIT);
    }

    /// Old times are none once nothing was drawn for a while.
    #[test]
    fn old_times_are_forgotten() {
        let mut card = Card::new(&[1]);
        assert_eq!(card.run(&[1.2 * FRAME], 0.2), None);
        // Nothing plays for ten seconds.
        card.at += 10.0;
        assert_eq!(card.run(&[1.2 * FRAME], 0.2), None);
        assert!(card.run(&[1.2 * FRAME], 0.2).is_some());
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

    /// How a platform gives the card its draws and hears of them.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Way {
        /// Up to three draws of a display under way; the next waits for one of them, a second at
        /// most, and everything with it.
        Metal,
        /// One; the next is asked for at each frame, without waiting. Told so many frames late.
        Direct3D(u32),
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Display {
        Awake,
        /// It takes no frame.
        Asleep,
        Gone,
    }

    /// A display's draws under way: when each was sent, begins and ends.
    #[derive(Default)]
    struct Drawn {
        draws: Vec<(f64, f64, f64)>,
        /// Since when it has had no room, and since when it has been skipping.
        owed: Option<f64>,
        skips: Option<f64>,
        /// When it was last tried in vain once given up.
        tried: f64,
    }

    /// Plays `seconds` of a show on `count` displays, each draw of which needs `needs` (display,
    /// time) frames of the card: when something is to go, if ever.
    fn plays(
        way: Way,
        count: u64,
        seconds: f64,
        needs: &dyn Fn(u64, f64) -> f64,
        is: &dyn Fn(u64, f64) -> Display,
    ) -> Option<f64> {
        plays_until(way, count, seconds, needs, is, &|load| {
            load.step().is_some()
        })
    }

    /// [`plays`] until `load` says so.
    fn plays_until(
        way: Way,
        count: u64,
        seconds: f64,
        needs: &dyn Fn(u64, f64) -> f64,
        is: &dyn Fn(u64, f64) -> Display,
        says: &dyn Fn(&Load) -> bool,
    ) -> Option<f64> {
        let mut load = Load::default();
        let mut displays: Vec<Drawn> = (0..count).map(|_| Drawn::default()).collect();
        let (mut at, mut free) = (0.0f64, 0.0f64);
        let since = |from: f64, to: f64| Duration::from_secs_f64((to - from).max(0.0));
        while at < seconds {
            let late = match way {
                Way::Metal => 0.0,
                Way::Direct3D(frames) => f64::from(frames) * FRAME,
            };
            let (mut times, mut on) = (CardTimes::default(), Vec::new());
            for (key, d) in (0..).zip(&mut displays) {
                d.draws.retain(|&(sent, start, end)| {
                    let done = end + late <= at;
                    if done {
                        times.done.push(DrawTime {
                            target: key,
                            age: since(sent, at),
                            start: start + 1.0,
                            end: end + 1.0,
                        });
                    } else {
                        times.waiting.push((key, since(sent, at)));
                    }
                    !done
                });
                // The host gives a display up after three seconds.
                let up = d.skips.is_none_or(|t| at - t < 3.0);
                if is(key, at) != Display::Gone && up {
                    on.push(Output {
                        starved: d.skips.map(|t| since(t, at)),
                        ..output(key)
                    });
                }
            }
            times.done.sort_by(|a, b| a.start.total_cmp(&b.start));
            load.take(since(0.0, at), times, &on);
            if says(&load) {
                return Some(at);
            }
            let mut now = at;
            for (key, d) in (0..).zip(&mut displays) {
                let state = is(key, at);
                if state == Display::Gone {
                    (d.owed, d.skips) = (None, None);
                    continue;
                }
                // Given up, it is tried again every three seconds.
                if d.skips.is_some_and(|t| at - t >= 3.0) {
                    if at - d.tried < 3.0 {
                        continue;
                    }
                    d.tried = at;
                }
                let mut busy: Vec<f64> = (d.draws.iter().map(|d| d.2))
                    .filter(|end| *end > now)
                    .collect();
                busy.sort_by(f64::total_cmp);
                let room = match way {
                    _ if state == Display::Asleep => None,
                    Way::Metal if busy.len() < 3 => Some(now),
                    Way::Metal => busy.first().copied().filter(|end| end - now < 1.0),
                    Way::Direct3D(_) => busy.is_empty().then_some(now),
                };
                if let Some(room) = room {
                    now = room;
                    let start = now.max(free);
                    free = start + needs(key, at) * FRAME;
                    d.draws.push((now, start, free));
                    (d.owed, d.skips) = (None, None);
                } else if way == Way::Metal {
                    now += 1.0;
                    d.skips.get_or_insert(now);
                } else if now - *d.owed.get_or_insert(now) >= 0.1 {
                    d.skips.get_or_insert(now);
                }
            }
            at = (at + FRAME).max(now);
        }
        None
    }

    const WAYS: [Way; 4] = [
        Way::Metal,
        Way::Direct3D(0),
        Way::Direct3D(1),
        Way::Direct3D(2),
    ];

    /// What the card needs for all displays together, in frames: from half of one to sixty.
    fn all_needs() -> impl Iterator<Item = f64> {
        (0..=69).map(|n| 0.5 * 120f64.powf(f64::from(n) / 69.0))
    }

    /// For how long too much is needed at most before something goes: a quarter of a second and
    /// four rounds of draws of every display, and what they are told late.
    fn soon(all: f64) -> f64 {
        0.25 + (4.0 * all + 8.0) * FRAME
    }

    /// Whatever a draw takes, on one display and several, and whatever another display does
    /// beside them: too much always takes something, soon, and enough never does.
    #[test]
    fn too_much_always_goes_soon_and_enough_never_does() {
        for way in WAYS {
            for all in all_needs() {
                for count in 1..=3u64 {
                    let needs = |_, _| all / count as f64;
                    let when = plays(way, count, 20.0, &needs, &|_, _| Display::Awake);
                    let what = format!("{way:?}, {count} displays, {all} frames");
                    if all > MOST + 0.01 {
                        let when = when.unwrap_or(f64::INFINITY);
                        assert!(when <= soon(all), "{what}: {when}");
                    } else if all < MOST {
                        assert_eq!(when, None, "{what}");
                    }
                }
            }
        }
    }

    /// Auditions are told to give way before the show would, whatever a draw takes, on one display
    /// and several; never where the card can do it, nor for one slow frame.
    #[test]
    fn auditions_give_way_sooner_than_the_show() {
        let awake = |_, _| Display::Awake;
        let tells = |load: &Load| load.crowd().is_some();
        for way in WAYS {
            for all in all_needs() {
                for count in 1..=3u64 {
                    let needs = |_, _| all / count as f64;
                    let when = |says| plays_until(way, count, 20.0, &needs, &awake, says);
                    let what = format!("{way:?}, {count} displays, {all} frames");
                    let told = when(&tells);
                    if all > MOST + 0.01 {
                        let told = told.unwrap_or(f64::INFINITY);
                        assert!(
                            told <= soon(all) - 0.25 + GIVES.as_secs_f64(),
                            "{what}: {told}"
                        );
                        let show = when(&|load| load.step().is_some());
                        assert!(told <= show.unwrap(), "{what}: {told}");
                    } else if all < MOST {
                        assert_eq!(told, None, "{what}");
                    }
                }
                let slow = |_, at: f64| {
                    if (1.0..1.0 + FRAME).contains(&at) {
                        all
                    } else {
                        0.2
                    }
                };
                let told = plays_until(way, 1, 10.0, &slow, &awake, &tells);
                assert_eq!(told, None, "{way:?}, one frame of {all}");
            }
        }
    }

    /// Asked over and over, it says when that has gone on for long; and begins anew after a while
    /// of enough.
    #[test]
    fn auditions_end_only_if_it_goes_on() {
        let mut card = Card::new(&[1]);
        for _ in 0..2 {
            let mut said = Vec::new();
            for _ in 0..16 {
                card.frame(&[1.0 * FRAME]);
                if let Some(crowd) = card.load.crowd() {
                    said.push(crowd);
                    card.load.shed(card.now());
                }
            }
            assert_eq!(said, [Crowd::Short, Crowd::Short, Crowd::Long]);
            card.run(&[0.5 * FRAME], 0.5);
        }
    }

    /// Two hiccups with a while of enough between them are none that goes on.
    #[test]
    fn hiccups_apart_end_no_audition() {
        let mut card = Card::new(&[1]);
        for _ in 0..5 {
            for (frames, needs) in [(7, 1.0), (12, 0.5)] {
                for _ in 0..frames {
                    card.frame(&[needs * FRAME]);
                    if let Some(crowd) = card.load.crowd() {
                        assert_eq!(crowd, Crowd::Short);
                        card.load.shed(card.now());
                    }
                }
            }
        }
    }

    /// One display takes no frames or is gone from two seconds on, for as long as `away`: with the
    /// other alone needing too much something goes, with little nothing, asleep or awake again.
    #[test]
    fn a_display_that_sleeps_or_goes_hides_no_load_and_is_none() {
        for way in WAYS {
            for (gone, away) in [
                (Display::Asleep, 0.5),
                (Display::Asleep, 2.5),
                (Display::Asleep, 90.0),
                (Display::Gone, 1.0),
                (Display::Gone, 90.0),
            ] {
                let is = |key, at: f64| {
                    if key == 1 && (2.0..2.0 + away).contains(&at) {
                        gone
                    } else {
                        Display::Awake
                    }
                };
                for all in all_needs() {
                    let what = format!("{way:?}, {gone:?} for {away} s, {all} frames");
                    // Light, but its last frames before it went were not.
                    let late = |key, at: f64| match key {
                        1 if (1.95..2.0).contains(&at) => all.min(8.0),
                        _ => 0.3,
                    };
                    assert_eq!(plays(way, 2, 10.0, &late, &is), None, "{what}");
                    // The other's load begins as it goes.
                    let heavy = |key, at: f64| match key {
                        0 if at >= 2.0 => all,
                        _ => 0.02,
                    };
                    let when = plays(way, 2, 30.0, &heavy, &is);
                    if all > MOST + 0.01 {
                        // Metal waits a second for a display that takes nothing, at each round.
                        let waits = if way == Way::Metal {
                            4.0 * away.min(1.0)
                        } else {
                            0.0
                        };
                        let took = when.unwrap_or(f64::INFINITY) - 2.0;
                        assert!(took <= soon(all) + waits, "{what}: {took}");
                    } else if all + 0.02 < MOST {
                        assert_eq!(when, None, "{what}");
                    }
                }
            }
        }
    }

    /// One slow frame, however slow and on whichever display, takes nothing, nor does one every
    /// second; nor one beside a display that sleeps.
    #[test]
    fn one_slow_frame_never_takes_anything() {
        for way in WAYS {
            for slow in all_needs() {
                for (count, asleep) in [(1, 9), (2, 9), (3, 9), (2, 1)] {
                    for every in [90.0, 3.0] {
                        let last = std::cell::Cell::new(-1.0);
                        let needs = |key, at: f64| {
                            let turn = (at / every).floor();
                            if key == 0 && at >= 1.0 && turn > last.get() {
                                last.set(turn);
                                return slow;
                            }
                            0.2
                        };
                        let is = |key, at| {
                            if key == asleep && at >= 0.5 {
                                Display::Asleep
                            } else {
                                Display::Awake
                            }
                        };
                        let when = plays(way, count, 10.0, &needs, &is);
                        assert_eq!(
                            when, None,
                            "{way:?}, {slow} frames every {every} s, {count} displays, {asleep}"
                        );
                    }
                }
            }
        }
    }
}
