// SPDX-License-Identifier: GPL-3.0-or-later

//! A Network cue's message over time (CT-30; QLab 5 manual pp. 366-369): with a duration it
//! sends its message again and again at a rate, as it is (resend) or with one value (1D fade) or
//! two (2D fade) moving from a start to an end over the duration, put in place of a token in the
//! message. Pure: the cue engine dates each message on the sample clock. All of that is for a
//! patch that sends OSC: on a text or hex patch the cue sends its text once, so what depends on
//! the duration here asks for the patch's type.

use serde::{Deserialize, Serialize};

use crate::cue::{MAX_TIME, OscArg};
use crate::fade_curve::{CurveShape, CurveType, DEFAULT_CURVE_PARAMETER, ShapeEval};
use crate::fade_path::{NetworkPath, PathTrack};
use crate::network::{MessageIssue, check_message};
use crate::network_text::{
    MAX_NETWORK_TEXT_BYTES, NetworkMessage, NetworkMessageType, NetworkTextProblem, hex_bytes,
    text_bytes,
};

/// The fewest messages a second a timed Network cue sends.
pub const MIN_SEND_RATE: u32 = 1;
/// The most messages a second a timed Network cue sends.
pub const MAX_SEND_RATE: u32 = 120;
/// The rate a Network cue has until one is chosen.
pub const DEFAULT_SEND_RATE: u32 = 30;
/// The largest start or end value of a 1D fade, either way from 0. Whole numbers this size still fit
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
    /// Two values move along `path`, evenly by its length: x in place of [`X_TOKEN`] and y in
    /// place of [`Y_TOKEN`].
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
    /// Where a 1D fade's value starts and ends, within [`MAX_FADE_VALUE`].
    pub fade_from: f64,
    pub fade_to: f64,
    /// The shape a 1D fade's value follows from start (bottom left) to end (top right):
    /// straight lines through its points or a smooth curve near them.
    pub fade_curve: CurveShape,
    /// What a 2D fade follows.
    pub path: NetworkPath,
    /// What the cue sends on a text or hex patch, as typed, at most [`MAX_NETWORK_TEXT_BYTES`].
    /// Kept beside the OSC message, so changing the patch's type and back loses neither.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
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
            fade_curve: straight_curve(),
            path: NetworkPath::default(),
            text: String::new(),
        }
    }
}

/// What a cue's values follow, ready to read.
#[derive(Clone, Debug)]
pub enum SendTrack {
    /// A 1D fade's curve (also for a cue that does not fade, which has no value).
    Curve(ShapeEval),
    /// A 2D fade's path.
    Path(PathTrack),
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
    /// Seconds it sends for on a patch of type `on`: none on a text or hex patch, whatever is
    /// stored.
    pub fn length(&self, on: NetworkMessageType) -> f64 {
        if on.is_osc() { self.duration } else { 0.0 }
    }

    /// Whether it sends more than once on a patch of type `on`: it has a duration there.
    pub fn is_timed(&self, on: NetworkMessageType) -> bool {
        self.length(on) > 0.0
    }

    /// Whether it sends until it is stopped: a 2D fade with a duration round a looping path.
    pub fn loops(&self, on: NetworkMessageType) -> bool {
        self.is_timed(on)
            && self.fade_type == NetworkFadeType::Fade2d
            && self.path.looped
            && self.path.followable()
    }

    /// Whether it is a 2D fade with no path to follow yet.
    pub fn path_too_short(&self) -> bool {
        self.fade_type == NetworkFadeType::Fade2d && !self.path.followable()
    }

    /// A value it may not hold is put right; each field put right is returned for a warning.
    /// A time out of range goes to its nearest end (not finite: 0), a rate to its nearest end,
    /// a value to its nearest end (not finite: 0), a curve that is not a valid straight or
    /// custom shape to a straight line, a path as [`NetworkPath::repair`] says.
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
        fixed.extend(self.path.repair());
        if self.text.len() > MAX_NETWORK_TEXT_BYTES {
            let end = self.text.floor_char_boundary(MAX_NETWORK_TEXT_BYTES);
            self.text.truncate(end);
            fixed.push("message_text");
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

    /// What its values follow, for [`Self::values_at`].
    pub fn track(&self) -> SendTrack {
        match self.fade_type {
            NetworkFadeType::Fade2d => SendTrack::Path(self.path.track()),
            NetworkFadeType::None | NetworkFadeType::Fade1d => {
                SendTrack::Curve(send_curve(&self.fade_curve))
            }
        }
    }

    /// The values at `share` of the way from start (0) to end (1) along `track`: a 1D fade's
    /// one (first), or a 2D fade's x and y.
    pub fn values_at(&self, track: &SendTrack, share: f64) -> [f64; 2] {
        match track {
            SendTrack::Curve(curve) => {
                let p = curve.progress(true, share);
                [self.fade_from + (self.fade_to - self.fade_from) * p, 0.0]
            }
            SendTrack::Path(path) => path.at(share),
        }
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
        track: &SendTrack,
        share: f64,
    ) -> (String, Vec<OscArg>) {
        self.fill(address, args, self.values_at(track, share))
    }

    /// The one message a cue sends at once on a patch of type `on`, also what Send sends now, or
    /// why it cannot. OSC: a fade's at its start when the cue has a duration, at its end when it
    /// has none (a fade over no time is over at once); whether it can be sent is
    /// [`Self::check`]'s question. Text and hex: the bytes typed.
    pub fn single_message(
        &self,
        on: NetworkMessageType,
        address: &str,
        args: &[OscArg],
    ) -> Result<NetworkMessage, NetworkTextProblem> {
        let bytes = |bytes, hex| NetworkMessage::Bytes { bytes, hex };
        match on {
            NetworkMessageType::Osc => {
                let share = if self.is_timed(on) { 0.0 } else { 1.0 };
                let (address, args) = self.message_at(address, args, &self.track(), share);
                Ok(NetworkMessage::Osc { address, args })
            }
            NetworkMessageType::Text => text_bytes(&self.text).map(|b| bytes(b, false)),
            NetworkMessageType::Hex => hex_bytes(&self.text).map(|b| bytes(b, true)),
        }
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
            path: NetworkPath {
                width: 0.0,
                ..NetworkPath::default()
            },
            ..NetworkSend::default()
        };
        let fixed = send.repair();
        assert_eq!(
            fixed,
            [
                "duration",
                "fps",
                "fade_from",
                "fade_to",
                "fade_curve",
                "path.width"
            ]
        );
        assert_eq!(send.duration, 0.0);
        assert_eq!(send.fps, MAX_SEND_RATE);
        assert_eq!(send.fade_from, 0.0);
        assert_eq!(send.fade_to, -MAX_FADE_VALUE);
        assert_eq!(send.fade_curve, straight_curve());
        assert_eq!(send.path.width, 1.0);
        assert!(send.repair().is_empty());
        send.fps = 0;
        assert_eq!(send.repair(), ["fps"]);
        assert_eq!(send.fps, MIN_SEND_RATE);
    }
}
