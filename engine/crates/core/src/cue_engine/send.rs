// SPDX-License-Identifier: GPL-3.0-or-later

//! A Network cue with a duration (CT-30; QLab 5 manual pp. 366-368): in its action it sends its
//! message at its rate, each message dated on the sample clock, as it is (resend) or with its
//! fade's values put in. The messages are deadlines of its run, so a pause stops them and the
//! countdown together, a resume carries on from the same message, and a stop or panic ends them.

use crate::cue::{CueKind, OscArg};
use crate::fade_curve::ShapeEval;
use crate::model::{CueId, NetworkPatchId};
use crate::network_send::{NetworkSend, send_curve};

use super::run::{Phase, Slot};
use super::time::SampleTime;
use super::types::Action;
use super::{Ctx, CueEngine};

/// What a Network cue sends over its duration and which message is next. Taken from the model
/// at its action start: an edit while it runs applies from its next run.
#[derive(Clone, Debug)]
pub(super) struct NetRun {
    destination: NetworkPatchId,
    address: String,
    args: Vec<OscArg>,
    send: NetworkSend,
    curve: ShapeEval,
    /// The action's length, samples.
    length: SampleTime,
    /// Samples a second.
    rate: u64,
    /// The next message's number (0: on the action's start); past `last` every one is sent.
    pub frame: u64,
    /// The last message's number: it goes out on the action's end, with the fade's end values.
    last: u64,
}

impl NetRun {
    /// The run of `kind` (a Network cue) over an action `length` samples long at `rate`, its
    /// first message the first one at or after `offset` samples into the action (a load to time).
    pub fn new(kind: &CueKind, length: SampleTime, rate: u64, offset: SampleTime) -> Option<Self> {
        let CueKind::Network {
            destination,
            address,
            args,
            send,
        } = kind
        else {
            return None;
        };
        let fps = u128::from(send.fps.max(1));
        let rate = rate.max(1);
        // The first message at or past the end: ceil(length · fps / rate).
        let last = (u128::from(length) * fps).div_ceil(u128::from(rate));
        let mut run = Self {
            destination: *destination,
            address: address.clone(),
            args: args.clone(),
            send: (**send).clone(),
            curve: send_curve(&send.fade_curve),
            length,
            rate,
            frame: 0,
            last: u64::try_from(last).unwrap_or(u64::MAX),
        };
        let first = (u128::from(offset) * fps / u128::from(rate)).min(last);
        run.frame = u64::try_from(first).unwrap_or(u64::MAX);
        // Rounding may leave it one short of the offset; two steps cover it.
        for _ in 0..2 {
            if run.frame < run.last && run.offset(run.frame) < offset {
                run.frame += 1;
            }
        }
        Some(run)
    }

    /// Samples into the action message `k` goes out on: `k / fps` seconds, rounded to the
    /// nearest sample, the last on the action's end.
    fn offset(&self, k: u64) -> SampleTime {
        let fps = u128::from(self.send.fps.max(1));
        let at = (u128::from(k) * u128::from(self.rate) * 2 + fps) / (2 * fps);
        u64::try_from(at).unwrap_or(u64::MAX).min(self.length)
    }

    /// The sample message `k` is due on, for an action started on `start` that began `skipped`
    /// samples in; `None` once every message is sent.
    pub fn due(&self, k: u64, start: SampleTime, skipped: SampleTime) -> Option<SampleTime> {
        (k <= self.last).then(|| start.saturating_add(self.offset(k).saturating_sub(skipped)))
    }
}

impl CueEngine {
    /// Sends the next message of a Network cue sending over its duration (due on or before the
    /// horizon). Messages already late (dated before now), all but the last of them, are passed
    /// over: a held-up call sends the latest late value once rather than a burst of old ones.
    pub(super) fn send_next(&mut self, cue: CueId, cx: &mut Ctx) {
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        let Phase::Action { start, .. } = run.phase else {
            return;
        };
        let skipped = run.action_offset;
        let Some(net) = run.net.as_mut() else {
            return;
        };
        let late = |net: &NetRun, j: u64| net.due(j, start, skipped).is_some_and(|d| d < cx.now);
        let mut k = net.frame;
        if k < net.last && late(net, k + 1) {
            // The last late message, found from the time passed and set right by a step or two
            // (a long hold-up must not cost a step per message it missed).
            let passed = cx.now.saturating_sub(start).saturating_add(skipped);
            let guess = u128::from(passed) * u128::from(net.send.fps.max(1)) / u128::from(net.rate);
            k = u64::try_from(guess)
                .unwrap_or(u64::MAX)
                .clamp(k + 1, net.last);
            while k > net.frame + 1 && !late(net, k) {
                k -= 1;
            }
            while k < net.last && late(net, k + 1) {
                k += 1;
            }
        }
        let Some(at) = net.due(k, start, skipped) else {
            return;
        };
        net.frame = k.saturating_add(1);
        let share = if net.length == 0 {
            1.0
        } else {
            net.offset(k) as f64 / net.length as f64
        };
        let (address, args) = net
            .send
            .message_at(&net.address, &net.args, &net.curve, share);
        cx.out.push(Action::SendOsc {
            cue,
            at,
            destination: net.destination,
            address,
            args,
        });
    }
}
