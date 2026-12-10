// SPDX-License-Identifier: GPL-3.0-or-later

//! A Network cue's message over time (CT-30; QLab 5 manual pp. 366-368): with a duration it
//! sends its message again and again at a rate, as it is (resend) or with one value (1D fade) or
//! two (2D fade) moving from a start to an end over the duration, put in place of a token in the
//! message. Pure: the cue engine dates each message on the sample clock.

use serde::{Deserialize, Serialize};

use crate::cue::{MAX_TIME, OscArg};
use crate::fade_curve::{CurveShape, CurveType, DEFAULT_CURVE_PARAMETER, ShapeEval};
use crate::network::{MessageIssue, check_message};

/// The fewest messages a second a timed Network cue sends.
pub const MIN_SEND_RATE: u32 = 1;
/// The most messages a second a timed Network cue sends.
pub const MAX_SEND_RATE: u32 = 120;
/// The rate a Network cue has until one is chosen.
pub const DEFAULT_SEND_RATE: u32 = 30;
/// The largest start or end value of a fade, either way from 0. Whole numbers this size still fit
/// an OSC integer.
pub const MAX_FADE_VALUE: f64 = 1.0e9;
/// The token a 1D fade's value replaces.
pub const VALUE_TOKEN: &str = "#v#";
/// The tokens a 2D fade's two values replace.
pub const X_TOKEN: &str = "#x#";
pub const Y_TOKEN: &str = "#y#";
/// The longest text a value takes where a token stood: a sign, ten digits, a point and six
/// decimals.
const MAX_VALUE_TEXT: usize = 18;

/// What a Network cue with a duration does over it. Without a duration it sends once whatever
/// this says (a fade then sends its end values).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetworkFadeType {
    /// The message as it is: once without a duration, again and again with one (QLab's No Fade
    /// and Resend, one setting told apart by the duration).
    #[default]
    #[serde(rename = "none")]
    None,
    /// One value moves from `fade_from` to `fade_to`, in place of [`VALUE_TOKEN`].
    #[serde(rename = "fade_1d")]
    Fade1d,
    /// Two values move together, `fade_from`/`fade_to` in place of [`X_TOKEN`] and
    /// `fade_from_y`/`fade_to_y` in place of [`Y_TOKEN`].
    #[serde(rename = "fade_2d")]
    Fade2d,
}

/// How a fade's values are written into the message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkNumberType {
    /// Whole numbers (an OSC integer), rounded.
    Integers,
    /// An OSC float, written with six decimals where the token is inside text.
    #[default]
    Floats,
}

/// A Network cue's sending over time, stored as fields of its kind; a field missing from a file
/// is its default (no duration: one message).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkSend {
    /// Seconds it sends for, 0 to [`MAX_TIME`]; 0 sends once.
    pub duration: f64,
    pub fade_type: NetworkFadeType,
    /// Messages a second, [`MIN_SEND_RATE`] to [`MAX_SEND_RATE`].
    pub fps: u32,
    pub number_type: NetworkNumberType,
    /// Where a 1D fade's value (a 2D fade's X) starts and ends, within [`MAX_FADE_VALUE`].
    pub fade_from: f64,
    pub fade_to: f64,
    /// Where a 2D fade's Y starts and ends.
    pub fade_from_y: f64,
    pub fade_to_y: f64,
    /// The shape the values follow from start (bottom left) to end (top right): straight lines
    /// through its points or a smooth curve near them.
    pub fade_curve: CurveShape,
}

impl Default for NetworkSend {
    fn default() -> Self {
        Self {
            duration: 0.0,
            fade_type: NetworkFadeType::None,
            fps: DEFAULT_SEND_RATE,
            number_type: NetworkNumberType::Floats,
            fade_from: 0.0,
            fade_to: 1.0,
            fade_from_y: 0.0,
            fade_to_y: 1.0,
            fade_curve: straight_curve(),
        }
    }
}

/// A straight line from start to end: the shape a fade has until one is drawn, and after the
/// curve is reset.
pub fn straight_curve() -> CurveShape {
    CurveShape {
        kind: CurveType::Linear,
        parameter: DEFAULT_CURVE_PARAMETER,
        points: Vec::new(),
    }
}

impl NetworkSend {
    /// Whether it sends more than once: it has a duration.
    pub fn is_timed(&self) -> bool {
        self.duration > 0.0
    }

    /// A value it may not hold is put right; each field put right is returned for a warning.
    /// A time out of range goes to its nearest end (not finite: 0), a rate to its nearest end,
    /// a value to its nearest end (not finite: 0), a curve that is not a valid straight or
    /// custom shape to a straight line.
    pub fn repair(&mut self) -> Vec<&'static str> {
        let mut fixed = Vec::new();
        if !(0.0..=MAX_TIME).contains(&self.duration) {
            self.duration = if self.duration.is_finite() {
                self.duration.clamp(0.0, MAX_TIME)
            } else {
                0.0
            };
            fixed.push("duration");
        }
        if !(MIN_SEND_RATE..=MAX_SEND_RATE).contains(&self.fps) {
            self.fps = self.fps.clamp(MIN_SEND_RATE, MAX_SEND_RATE);
            fixed.push("fps");
        }
        for (field, value) in [
            ("fade_from", &mut self.fade_from),
            ("fade_to", &mut self.fade_to),
            ("fade_from_y", &mut self.fade_from_y),
            ("fade_to_y", &mut self.fade_to_y),
        ] {
            if !(-MAX_FADE_VALUE..=MAX_FADE_VALUE).contains(value) {
                *value = if value.is_finite() {
                    value.clamp(-MAX_FADE_VALUE, MAX_FADE_VALUE)
                } else {
                    0.0
                };
                fixed.push(field);
            }
        }
        let shape_ok = matches!(self.fade_curve.kind, CurveType::Linear | CurveType::Custom)
            && self.fade_curve.is_valid();
        if !shape_ok {
            self.fade_curve = straight_curve();
            fixed.push("fade_curve");
        }
        fixed
    }

    /// The tokens a fade needs in its message, each with the index of the value it stands for.
    fn tokens(&self) -> &'static [(&'static str, usize)] {
        match self.fade_type {
            NetworkFadeType::None => &[],
            NetworkFadeType::Fade1d => &[(VALUE_TOKEN, 0)],
            NetworkFadeType::Fade2d => &[(X_TOKEN, 0), (Y_TOKEN, 1)],
        }
    }

    /// Checks the message the cue would send, as [`check_message`] does, with every token in it
    /// grown to the longest value it can stand for; and that a fade's message has each token it
    /// needs (in the address or an argument).
    pub fn check(&self, address: &str, args: &[OscArg]) -> Result<(), MessageIssue> {
        let tokens = self.tokens();
        for (token, _) in tokens {
            let in_args = args
                .iter()
                .any(|a| matches!(a, OscArg::String { value } if value.contains(token)));
            if !address.contains(token) && !in_args {
                return Err(match self.fade_type {
                    NetworkFadeType::Fade2d => MessageIssue::NoPointTokens,
                    _ => MessageIssue::NoValueToken,
                });
            }
        }
        if tokens.is_empty() {
            return check_message(address, args);
        }
        // The longest text a value can take, in every place a token stands.
        let widest = "9".repeat(MAX_VALUE_TEXT);
        let grow = |text: &str| {
            tokens
                .iter()
                .fold(text.to_owned(), |t, (token, _)| t.replace(token, &widest))
        };
        let args: Vec<OscArg> = args
            .iter()
            .map(|a| match a {
                OscArg::String { value } if tokens.iter().any(|(t, _)| value == t) => {
                    OscArg::Float { value: 0.0 }
                }
                OscArg::String { value } => OscArg::String { value: grow(value) },
                other => other.clone(),
            })
            .collect();
        check_message(&grow(address), &args)
    }

    /// The values at `share` of the way from start (0) to end (1) along `curve`.
    pub fn values_at(&self, curve: &ShapeEval, share: f64) -> [f64; 2] {
        let p = curve.progress(true, share);
        let along = |from: f64, to: f64| from + (to - from) * p;
        [
            along(self.fade_from, self.fade_to),
            along(self.fade_from_y, self.fade_to_y),
        ]
    }

    /// The message with `values` put in place of the fade's tokens: an argument that is a token
    /// alone becomes the number (an integer or float, as `number_type` says); a token inside text
    /// (the address, a longer string) becomes the number written out. The message as it is when
    /// the cue does not fade.
    pub fn fill(&self, address: &str, args: &[OscArg], values: [f64; 2]) -> (String, Vec<OscArg>) {
        let tokens = self.tokens();
        if tokens.is_empty() {
            return (address.to_owned(), args.to_vec());
        }
        let value = |index: usize| values.get(index).copied().unwrap_or(0.0);
        let text = |text: &str| {
            tokens.iter().fold(text.to_owned(), |t, (token, index)| {
                if t.contains(token) {
                    t.replace(token, &self.number_text(value(*index)))
                } else {
                    t
                }
            })
        };
        let args = args
            .iter()
            .map(|a| match a {
                OscArg::String { value: s } => match tokens.iter().find(|(t, _)| s == t) {
                    Some((_, index)) => self.number_arg(value(*index)),
                    None => OscArg::String { value: text(s) },
                },
                other => other.clone(),
            })
            .collect();
        (text(address), args)
    }

    /// The message as sent `share` of the way through the duration (0 start, 1 end).
    pub fn message_at(
        &self,
        address: &str,
        args: &[OscArg],
        curve: &ShapeEval,
        share: f64,
    ) -> (String, Vec<OscArg>) {
        self.fill(address, args, self.values_at(curve, share))
    }

    /// The one message a cue without a duration sends, also what Send sends now: a fade's at its
    /// start when the cue has a duration, at its end when it has none (a fade over no time is
    /// over at once).
    pub fn single_message(&self, address: &str, args: &[OscArg]) -> (String, Vec<OscArg>) {
        let share = if self.is_timed() { 0.0 } else { 1.0 };
        self.message_at(address, args, &send_curve(&self.fade_curve), share)
    }

    fn whole(value: f64) -> i32 {
        let v = value.round();
        if v.is_nan() {
            0
        } else {
            // Saturating: in range for every value a fade may hold.
            v.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
        }
    }

    fn number_arg(&self, value: f64) -> OscArg {
        match self.number_type {
            NetworkNumberType::Integers => OscArg::Int {
                value: Self::whole(value),
            },
            NetworkNumberType::Floats => OscArg::Float {
                value: if value.is_finite() { value as f32 } else { 0.0 },
            },
        }
    }

    fn number_text(&self, value: f64) -> String {
        match self.number_type {
            NetworkNumberType::Integers => Self::whole(value).to_string(),
            NetworkNumberType::Floats if value.is_finite() => format!("{value:.6}"),
            NetworkNumberType::Floats => "0.000000".to_owned(),
        }
    }
}

/// `curve` ready to follow; a shape that is not valid (load and edits never leave one) is
/// followed as a straight line.
pub fn send_curve(curve: &CurveShape) -> ShapeEval {
    if curve.is_valid() {
        ShapeEval::rising(curve)
    } else {
        ShapeEval::rising(&straight_curve())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fade(kind: NetworkFadeType) -> NetworkSend {
        NetworkSend {
            duration: 10.0,
            fade_type: kind,
            ..NetworkSend::default()
        }
    }

    #[test]
    fn a_token_alone_becomes_a_number_and_inside_text_its_digits() {
        let mut send = fade(NetworkFadeType::Fade1d);
        let args = vec![
            OscArg::String {
                value: "#v#".into(),
            },
            OscArg::String {
                value: "at #v#".into(),
            },
            OscArg::Int { value: 3 },
        ];
        let (address, filled) = send.fill("/ch/#v#/on", &args, [0.25, 0.0]);
        assert_eq!(address, "/ch/0.250000/on");
        assert_eq!(
            filled,
            vec![
                OscArg::Float { value: 0.25 },
                OscArg::String {
                    value: "at 0.250000".into()
                },
                OscArg::Int { value: 3 },
            ]
        );
        send.number_type = NetworkNumberType::Integers;
        let (address, filled) = send.fill("/ch/#v#/on", &args, [2.5, 0.0]);
        assert_eq!(address, "/ch/3/on");
        assert_eq!(filled.first(), Some(&OscArg::Int { value: 3 }));
    }

    #[test]
    fn a_fade_without_its_token_is_a_message_problem() {
        let one = fade(NetworkFadeType::Fade1d);
        assert_eq!(one.check("/x", &[]), Err(MessageIssue::NoValueToken));
        assert_eq!(one.check("/x/#v#", &[]), Ok(()));
        let two = fade(NetworkFadeType::Fade2d);
        let x = vec![OscArg::String {
            value: "#x#".into(),
        }];
        assert_eq!(two.check("/xy", &x), Err(MessageIssue::NoPointTokens));
        let xy = vec![
            OscArg::String {
                value: "#x#".into(),
            },
            OscArg::String {
                value: "#y#".into(),
            },
        ];
        assert_eq!(two.check("/xy", &xy), Ok(()));
        // Resend sends the message as typed: a token is only text there.
        assert_eq!(fade(NetworkFadeType::None).check("/x", &[]), Ok(()));
    }

    #[test]
    fn a_message_that_grows_too_long_with_its_values_is_a_problem() {
        // An address one token short of the limit is fine as typed but not once filled.
        let pad = "a".repeat(crate::network::MAX_OSC_ADDRESS_BYTES - 4);
        let address = format!("/{pad}#v#");
        assert_eq!(
            fade(NetworkFadeType::Fade1d).check(&address, &[]),
            Err(MessageIssue::AddressTooLong)
        );
    }

    #[test]
    fn repair_puts_every_field_in_range() {
        let mut send = NetworkSend {
            duration: f64::NAN,
            fps: 500,
            fade_from: f64::INFINITY,
            fade_to: -1.0e12,
            fade_curve: CurveShape::default(),
            ..NetworkSend::default()
        };
        let fixed = send.repair();
        assert_eq!(
            fixed,
            ["duration", "fps", "fade_from", "fade_to", "fade_curve"]
        );
        assert_eq!(send.duration, 0.0);
        assert_eq!(send.fps, MAX_SEND_RATE);
        assert_eq!(send.fade_from, 0.0);
        assert_eq!(send.fade_to, -MAX_FADE_VALUE);
        assert_eq!(send.fade_curve, straight_curve());
        assert!(send.repair().is_empty());
        send.fps = 0;
        assert_eq!(send.repair(), ["fps"]);
        assert_eq!(send.fps, MIN_SEND_RATE);
    }
}
