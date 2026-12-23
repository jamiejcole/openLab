// SPDX-License-Identifier: GPL-3.0-or-later

//! Output patches (AUD-07) on the mixer: which mixer patch matrix (slot) each workspace patch
//! uses, its resolution against the devices present (sent to the cue engine as `PatchStatus`),
//! and the matrix gains: patch master × cue output level (mute, polarity) × crosspoint ×
//! device output level (mute), each cue output to its mapped device output at 0 dB unless a
//! crosspoint of the patch names that pair, and to every device output a crosspoint names. The mixer's own master stays at unity (the mixer is shared by every open doc; a
//! workspace has no global master).
//!
//! The mixer is shared by every open doc: slots are keyed by `(DocId,
//! PatchId)`, not by a patch's place in a list, so adding, removing or moving a patch never
//! re-routes or silences a voice already playing. A slot belongs
//! to one doc's patch at a time, so only that doc's voices can play through it. A voice keeps
//! the slot it started on; a slot whose patch is gone, or whose patch changed its output count
//! while a voice plays through it, is *retired*: it keeps the routing it had until no voice
//! uses it, then it is zeroed and freed. A closed doc's slots are zeroed and freed at once
//! ([`Patches::release_doc`]): its voices were stopped first.
//!
//! Patches resolve against the devices that play (the control loop's `playable` list: a device
//! is left out while it is away). Each device has a mixer of its own; slot numbers are shared by
//! every mixer, and a slot's gains are sent to the mixer of its patch's device. A slot follows
//! its patch to another device in place while no voice plays through it; under a playing voice
//! it is retired (the voice plays on where it started) and the patch takes a fresh slot, as for
//! a resize. Levels, mutes, polarity and crosspoints are all in the matrix: the mixer has no
//! other per-output setting.
//!
//! Each device's mixer has as many device outputs as the device has (at most 64): a slot's
//! matrix is kept at the widest output's stride, and only the columns its output's mixer has
//! are sent or count.
//!
//! A Fade cue aimed at a patch moves the patch's live levels, never the patch in the workspace:
//! the cue engine says which level goes where (`Action::PatchRamp`), and the matrix is worked
//! out with those levels in place of the saved ones ([`Patches::ramp_live`]). The gains that
//! change ramp together in the mixer on the Fade's curve. A matrix gain is a product of the
//! levels: one a Fade's levels move alone follows the Fade's curve from its start to its end
//! product, and one that another Fade still moves for longer goes in a straight line to the
//! product of their ends by the end of the longer one. Every other change of the patch (an
//! edit, a mute, a solo, a device change, a Fade held or reset) is heard at once, over the
//! de-zipper; a gain a Fade still moves is set to where it is on that sample and then carries on
//! in a straight line to its end by the end of the Fade ([`Patches::diff`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use openlab_audio::{CommandKind, Curve, FadeShape, MAX_PATCHES, PatchRamp, ramp_value};
use openlab_core::{
    DeviceInfo, MachineSettings, OutputPatch, PatchId, PatchOutput, PatchParam, PatchResolution,
    SILENCE_DB, SampleTime, Workspace, db_to_gain, resolve_patch, saved_patch_gain,
};

use super::DocId;
use super::devices::OutputKey;

/// Mixer commands for patch slots, each with the output whose mixer it is for.
pub type PatchCommands = Vec<(OutputKey, CommandKind)>;

/// What a retired mixer slot was given to: a patch, at the output count it had then, and the
/// device channels its outputs were mapped to (empty if it was not mapped).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Holder {
    patch: PatchId,
    outputs: usize,
    channels: Vec<u32>,
}

/// How the gains a change of a patch's live levels moves get there: over `frames` (0: the
/// de-zipper) on `curve`, or on a Fade cue's own `shape`.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveRamp {
    pub frames: u64,
    pub curve: Curve,
    pub shape: Option<FadeShape>,
}

impl LiveRamp {
    pub const NOW: LiveRamp = LiveRamp {
        frames: 0,
        curve: Curve::Linear,
        shape: None,
    };
}

/// One live level (a linear gain) a Fade or Reset cue gave a patch: from `from` on `start` to
/// `to` over `frames`, as the mixer moves the gains it makes ([`LiveRamp`]).
struct LiveLevel {
    from: f32,
    to: f32,
    start: SampleTime,
    frames: u64,
    curve: Curve,
    shape: Option<FadeShape>,
}

impl LiveLevel {
    fn end(&self) -> SampleTime {
        self.start.saturating_add(self.frames)
    }

    fn value(&self, at: SampleTime) -> f32 {
        if at >= self.end() {
            return self.to;
        }
        let pos = at.saturating_sub(self.start);
        match &self.shape {
            Some(shape) => shape.value(self.from, self.to, pos, self.frames),
            None => ramp_value(self.from, self.to, pos, self.frames, self.curve),
        }
    }
}

/// A patch's live levels.
#[derive(Default)]
struct Live {
    levels: BTreeMap<PatchParam, LiveLevel>,
}

impl Live {
    /// Each level where its ramp ends.
    fn ends(&self) -> BTreeMap<PatchParam, f32> {
        self.levels.iter().map(|(&p, l)| (p, l.to)).collect()
    }

    /// Each level where it is on `at`.
    fn at(&self, at: SampleTime) -> BTreeMap<PatchParam, f32> {
        self.levels.iter().map(|(&p, l)| (p, l.value(at))).collect()
    }

    fn moving(&self, at: SampleTime) -> bool {
        self.levels.values().any(|l| l.end() > at)
    }

    /// The last sample after `at` a level that gain `(output, device_output)` of the matrix is
    /// made of is still moving on; `None` when none is.
    fn moving_until(&self, output: u16, device_output: u16, at: SampleTime) -> Option<SampleTime> {
        let (o, d) = (u32::from(output), u32::from(device_output));
        [
            PatchParam::Master,
            PatchParam::Output(o),
            PatchParam::Crosspoint {
                output: o,
                device_output: d,
            },
            PatchParam::DeviceOutput(d),
        ]
        .iter()
        .filter_map(|p| self.levels.get(p).map(LiveLevel::end))
        .filter(|&end| end > at)
        .max()
    }
}

/// What a slot's gains are to be on a sample: each where the live levels end, and (while one of
/// them still moves) each where they are on it.
struct Want {
    end: Vec<f32>,
    now: Option<Vec<f32>>,
}

/// One doc's part of the slots.
#[derive(Default)]
struct DocSlots {
    /// The mixer slot of each workspace patch that has one (and the output count it was laid
    /// out for), stable while the patch exists.
    slots: HashMap<PatchId, (u16, usize)>,
    /// Slots a voice may still play through whose patch is gone or was resized, until no voice
    /// uses them. A removed patch's slot keeps its routing; a resized one keeps its layout but
    /// follows the patch's settings ([`Patches::retired_base`]).
    retired: BTreeMap<u16, Holder>,
    /// Workspace patches with no slot: every slot is taken.
    exhausted: Vec<PatchId>,
    /// Patch output count, for meters.
    outputs: HashMap<PatchId, usize>,
    resolutions: HashMap<PatchId, PatchResolution>,
    /// Mapped patches whose crosspoints or device-output levels name a device output their
    /// device's mixer lacks: the most device outputs they name, and how many it has.
    beyond: HashMap<PatchId, (u32, u32)>,
    /// Patches a Fade cue moved, with their live levels.
    live: HashMap<PatchId, Live>,
}

pub struct Patches {
    docs: BTreeMap<DocId, DocSlots>,
    /// Free slots, the least recently freed first (a slot is reused as late as possible).
    free: VecDeque<u16>,
    /// The slot auditions that go nowhere play through while there are any: silent, on the
    /// primary, no patch's.
    silent: Option<u16>,
    /// A slot went back to the free list since [`Self::take_freed`]: a doc waiting for one
    /// can have it.
    freed: bool,
    /// Gains sent to each output's mixer, per slot, `[cue output][device output]` row-major. A
    /// slot no gain was sent to on an output is identity there, as a mixer starts it.
    sent: HashMap<(OutputKey, u16), Vec<f32>>,
    /// The output each slot's gains are on (the device of the patch that has it).
    slot_out: Vec<OutputKey>,
    /// The same as sent, so a retired slot follows a change of its patch's levels too.
    bases: Vec<Vec<f32>>,
    /// Rows of every matrix: the mixers' cue outputs (the most a patch can have).
    cue_outputs: usize,
    /// Columns of every matrix as kept here: the most device outputs of any output's mixer.
    device_outputs: usize,
    /// Each output's mixer's device outputs, by key: the columns that exist on it.
    widths: Vec<usize>,
    /// Slots a mixer disabled after repeated faults ([`Self::quarantine`]), with that mixer's
    /// output.
    quarantined: BTreeMap<u16, OutputKey>,
    /// Slots that ever existed (the mixers' patch count).
    count: usize,
    /// The mixers' de-zipper, in frames.
    dezip: u64,
    /// Mixer commands dated later than the call that made them ([`Self::take_later`]).
    later: Vec<(SampleTime, OutputKey, CommandKind)>,
    /// Each slot with a gain set at once part way through a Fade, until the Fade's ramp of it
    /// starts again after the de-zipper: a later command for the slot waits for that.
    settling: HashMap<(OutputKey, u16), SampleTime>,
}

impl Patches {
    /// `mixer_patches` matrices of `cue_outputs` rows by `device_outputs` columns, identity as
    /// the mixer starts them, on mixers whose de-zipper is `dezip` frames.
    pub fn new(
        mixer_patches: usize,
        cue_outputs: usize,
        device_outputs: usize,
        dezip: u64,
    ) -> Self {
        let count = mixer_patches.min(MAX_PATCHES);
        Self {
            docs: BTreeMap::new(),
            free: (0..count).filter_map(|p| u16::try_from(p).ok()).collect(),
            silent: None,
            freed: false,
            sent: HashMap::new(),
            slot_out: vec![0; count],
            bases: vec![vec![0.0; cue_outputs * device_outputs]; count],
            cue_outputs,
            device_outputs,
            widths: vec![device_outputs],
            quarantined: BTreeMap::new(),
            count,
            dezip: dezip.max(1),
            later: Vec::new(),
            settling: HashMap::new(),
        }
    }

    /// The mixer commands the last calls dated after their own sample, by date, each with its
    /// output: send each on its date.
    pub fn take_later(&mut self) -> Vec<(SampleTime, PatchCommands)> {
        let mut by_date: BTreeMap<SampleTime, PatchCommands> = BTreeMap::new();
        for (at, out, kind) in self.later.drain(..) {
            by_date.entry(at).or_default().push((out, kind));
        }
        by_date.into_iter().collect()
    }

    /// Output `out`'s mixer has `width` device outputs. A wider one than any before widens
    /// every matrix kept (the columns added are silent: no output had them).
    pub fn set_width(&mut self, out: OutputKey, width: usize) {
        if self.widths.len() <= out {
            let primary = self.width(0);
            self.widths.resize(out + 1, primary);
        }
        if let Some(w) = self.widths.get_mut(out) {
            *w = width;
        }
        if width > self.device_outputs {
            let (from, to) = (self.device_outputs, width);
            let rows = self.cue_outputs;
            let widen = |m: &mut Vec<f32>| {
                let mut wide = vec![0.0; rows * to];
                for (o, row) in m.chunks(from.max(1)).enumerate().take(rows) {
                    if let Some(dst) = wide.get_mut(o * to..o * to + row.len()) {
                        dst.copy_from_slice(row);
                    }
                }
                *m = wide;
            };
            self.bases.iter_mut().for_each(widen);
            self.sent.values_mut().for_each(widen);
            self.device_outputs = width;
        }
    }

    /// Device outputs of output `out`'s mixer.
    fn width(&self, out: OutputKey) -> usize {
        self.widths
            .get(out)
            .or_else(|| self.widths.first())
            .copied()
            .unwrap_or(self.device_outputs)
            .min(self.device_outputs)
    }

    /// The matrix a mixer of output `out` starts a slot with: cue output `k` to device output
    /// `k`, on the columns it has.
    fn identity(&self, out: OutputKey) -> Vec<f32> {
        let n = self.device_outputs;
        let width = self.width(out);
        (0..self.cells())
            .map(|i| {
                if i / n == i % n && i % n < width {
                    1.0
                } else {
                    0.0
                }
            })
            .collect()
    }

    /// Gains in one matrix.
    fn cells(&self) -> usize {
        self.cue_outputs * self.device_outputs
    }

    /// The output slot `slot`'s gains are on.
    pub fn slot_output(&self, slot: u16) -> Option<OutputKey> {
        self.slot_out.get(usize::from(slot)).copied()
    }

    /// Follows doc `doc`'s patches and the devices that play (`playable`: each with its
    /// output); a patch on the system output plays on `system`, the default output device now. `busy`: the slots a voice of that doc in a mixer may still play through
    /// (`Voices::slots_in_use`; no other doc's voice can be on its slots); `now`: the sample the
    /// commands are for. Returns the mixer
    /// commands, each for its output, that bring the matrices up to date, and the patches whose
    /// resolution changed (for `Input::PatchStatus`).
    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        doc: DocId,
        ws: &Workspace,
        settings: &MachineSettings,
        playable: &[(DeviceInfo, OutputKey)],
        system: Option<&str>,
        busy: &BTreeSet<u16>,
        now: SampleTime,
    ) -> (PatchCommands, Vec<(PatchId, PatchResolution)>) {
        let devices: Vec<DeviceInfo> = playable.iter().map(|(d, _)| d.clone()).collect();
        // Nothing is dated before `now` again.
        self.settling.retain(|_, s| *s > now);
        let mut d = self.docs.remove(&doc).unwrap_or_default();
        d.live.retain(|p, _| ws.patches.iter().any(|q| q.id == *p));
        // Resolved first: a slot follows its patch's device.
        let mut resolved: HashMap<PatchId, (PatchResolution, Option<OutputKey>)> = HashMap::new();
        for patch in &ws.patches {
            let r = resolve_patch(settings, ws.id, patch, &devices, system);
            let out = match &r {
                PatchResolution::Mapped { device, .. } => playable
                    .iter()
                    .find(|(i, _)| &i.name == device)
                    .map(|&(_, k)| k),
                _ => None,
            };
            let r = match out {
                Some(k) => self.within(r, k),
                None => r,
            };
            resolved.insert(patch.id, (r, out));
        }
        let mut commands = Vec::new();
        let mut changed = Vec::new();
        let names: HashMap<OutputKey, &str> = playable
            .iter()
            .map(|(i, k)| (*k, i.name.as_str()))
            .collect();
        let mut given = self.allocate(&mut d, ws, &resolved, &names, busy, now, &mut commands);
        d.outputs.clear();
        d.beyond.clear();
        let mut seen = HashMap::new();
        for patch in &ws.patches {
            let resolution = match (d.slots.get(&patch.id), resolved.remove(&patch.id)) {
                (Some(&(slot, _)), Some((r, _))) => {
                    let width = self.width(self.slot_output(slot).unwrap_or(0));
                    let live = d.live.get(&patch.id);
                    let want = wanted(live, now, |l| Some(self.matrix(patch, l, &r, width)));
                    if let Some(want) = want {
                        self.apply(slot, want, live, now, &LiveRamp::NOW, &mut commands);
                    }
                    if matches!(r, PatchResolution::Mapped { .. })
                        && let Some(needed) = routing_beyond(patch, width)
                    {
                        let available = u32::try_from(width).unwrap_or(u32::MAX);
                        d.beyond.insert(patch.id, (needed, available));
                    }
                    r
                }
                // Every mixer slot is taken: the patch cannot play.
                _ => PatchResolution::Unmapped,
            };
            d.outputs.insert(patch.id, patch.outputs.len());
            if d.resolutions.get(&patch.id) != Some(&resolution) {
                changed.push((patch.id, resolution.clone()));
            }
            seen.insert(patch.id, resolution);
        }
        d.resolutions = seen;
        let retired: Vec<(u16, Holder)> = d.retired.iter().map(|(&s, h)| (s, h.clone())).collect();
        for (slot, holder) in retired {
            let live = d.live.get(&holder.patch);
            let want = match ws.patches.iter().find(|p| p.id == holder.patch) {
                Some(patch) => {
                    // The patch's channels are for this slot's device only while the patch
                    // plays there.
                    let here = d
                        .slots
                        .get(&patch.id)
                        .and_then(|&(s, _)| self.slot_output(s))
                        == self.slot_output(slot);
                    wanted(live, now, |l| {
                        self.retired_base(&d, slot, &holder, patch, l, here)
                    })
                }
                None => self
                    .bases
                    .get(usize::from(slot))
                    .cloned()
                    .map(|end| Want { end, now: None }),
            };
            if let Some(want) = want {
                self.apply(slot, want, live, now, &LiveRamp::NOW, &mut commands);
            }
        }
        // Slots just handed out (every slot of a doc's first sync, or one freed by another
        // patch), which nothing plays through yet, take their gains at once instead of ramping
        // from what they held before: a voice started or moved onto one on this sample is heard
        // on its own patch's outputs only.
        given.sort_unstable();
        for patch in given {
            let out = self.slot_output(patch).unwrap_or(0);
            let snap = CommandKind::SnapPatch { patch };
            // After its gains, which wait while the slot settles ([`Self::diff`]).
            match self.settling.get(&(out, patch)) {
                Some(&settled) if settled > now => self.later.push((settled, out, snap)),
                _ => commands.push((out, snap)),
            }
        }
        self.docs.insert(doc, d);
        (commands, changed)
    }

    /// A doc closed (its voices were stopped first): every slot it had, in use or retired, is
    /// zeroed and freed on `at`. Returns the mixer commands for `at` ([`Self::take_later`]: and
    /// for later).
    pub fn release_doc(&mut self, doc: DocId, at: SampleTime) -> Vec<(OutputKey, CommandKind)> {
        let mut commands = Vec::new();
        let Some(d) = self.docs.remove(&doc) else {
            return commands;
        };
        let zero = Want {
            end: vec![0.0; self.cells()],
            now: None,
        };
        let mut slots: Vec<u16> = d
            .slots
            .values()
            .map(|&(slot, _)| slot)
            .chain(d.retired.keys().copied())
            .collect();
        slots.sort_unstable();
        for slot in slots {
            self.diff(slot, &zero, None, at, &LiveRamp::NOW, &mut commands);
            if let Some(b) = self.bases.get_mut(usize::from(slot)) {
                b.fill(0.0);
            }
            self.free.push_back(slot);
            self.freed = true;
        }
        commands
    }

    /// The matrix of a slot retired by a resize while its patch still exists: the layout the
    /// playing voices started with (their first `min(old, new)` outputs) follows the patch's
    /// current master, levels, mutes, polarity and, when it is mapped, its device channels (else
    /// the channels it had when it was retired). Outputs the patch no longer has keep their last
    /// gains: nothing controls them any more, and cutting them would change what is playing.
    fn retired_base(
        &self,
        d: &DocSlots,
        slot: u16,
        holder: &Holder,
        patch: &OutputPatch,
        live: Option<&BTreeMap<PatchParam, f32>>,
        here: bool,
    ) -> Option<Vec<f32>> {
        let width = self.width(self.slot_output(slot).unwrap_or(0));
        let mut m = self.bases.get(usize::from(slot))?.clone();
        let channels: &[u32] = match d.resolutions.get(&patch.id) {
            Some(PatchResolution::Mapped { channels, .. }) if here => channels,
            _ => &holder.channels,
        };
        let rows = holder
            .outputs
            .min(patch.outputs.len())
            .min(self.cue_outputs);
        fill_routing(
            &mut m,
            self.device_outputs,
            patch,
            live,
            channels,
            rows,
            width,
        );
        Some(m)
    }

    /// Sends slot `slot` the gains `want` from `at` (`live`: its patch's live levels), the ones
    /// that change moving as [`Self::diff`] says.
    fn apply(
        &mut self,
        slot: u16,
        want: Want,
        live: Option<&Live>,
        at: SampleTime,
        ramp: &LiveRamp,
        commands: &mut Vec<(OutputKey, CommandKind)>,
    ) {
        self.diff(slot, &want, live, at, ramp, commands);
        if let Some(b) = self.bases.get_mut(usize::from(slot)) {
            *b = want.end;
        }
    }

    /// Gives every patch of the doc a slot, keeping the one it has; retires and frees the
    /// others. Returns the slots just handed out (from the free list): no voice plays through
    /// them yet.
    #[allow(clippy::too_many_arguments)]
    fn allocate(
        &mut self,
        d: &mut DocSlots,
        ws: &Workspace,
        resolved: &HashMap<PatchId, (PatchResolution, Option<OutputKey>)>,
        names: &HashMap<OutputKey, &str>,
        busy: &BTreeSet<u16>,
        now: SampleTime,
        commands: &mut Vec<(OutputKey, CommandKind)>,
    ) -> Vec<u16> {
        let live: HashMap<PatchId, usize> =
            ws.patches.iter().map(|p| (p.id, p.outputs.len())).collect();
        let target = |patch: &PatchId| resolved.get(patch).and_then(|(_, o)| *o);
        // Whether the patch is meant for another device than output `on` (a slot's), also
        // when that device cannot play yet (still opening, unusable, gone): a voice on the slot
        // must then keep the slot's routing where it is until it moves or ends.
        let elsewhere = |patch: &PatchId, on: Option<OutputKey>| {
            let meant = match resolved.get(patch).map(|(r, _)| r) {
                Some(
                    PatchResolution::Mapped { device, .. }
                    | PatchResolution::DeviceMissing { device }
                    | PatchResolution::ChannelsMissing { device, .. },
                ) => Some(device.as_str()),
                _ => None,
            };
            let on = on.and_then(|k| names.get(&k).copied());
            matches!((meant, on), (Some(m), Some(o)) if m != o)
        };
        // A slot leaves its patch when the patch is gone, or resized or moved to another device
        // while a voice plays through it (the voice keeps the layout and device it started
        // with; later starts get the new ones). With no voice on the slot the change is made in
        // place: a slot moving to another device is silenced on the one it leaves.
        let mut leaving = Vec::new();
        let mut moving = Vec::new();
        for (&patch, (slot, outputs)) in &mut d.slots {
            let here = self.slot_out.get(usize::from(*slot)).copied();
            let moved = target(&patch).is_some_and(|t| Some(t) != here) || elsewhere(&patch, here);
            match live.get(&patch) {
                Some(&n) if n == *outputs && !moved => {}
                Some(&n) if !busy.contains(slot) => {
                    *outputs = n;
                    if let Some(t) = target(&patch).filter(|_| moved) {
                        moving.push((*slot, t));
                    }
                }
                _ => leaving.push((
                    *slot,
                    Holder {
                        patch,
                        outputs: *outputs,
                        channels: match d.resolutions.get(&patch) {
                            Some(PatchResolution::Mapped { channels, .. }) => channels.clone(),
                            _ => Vec::new(),
                        },
                    },
                )),
            }
        }
        for (slot, holder) in leaving {
            d.slots.remove(&holder.patch);
            d.retired.insert(slot, holder);
        }
        let zero = Want {
            end: vec![0.0; self.cells()],
            now: None,
        };
        let mut given = Vec::new();
        for (slot, to) in moving {
            self.diff(slot, &zero, None, now, &LiveRamp::NOW, commands);
            if let Some(o) = self.slot_out.get_mut(usize::from(slot)) {
                *o = to;
            }
            // Nothing plays through it: on its new device it takes its gains at once, as a slot
            // just handed out does, so a cue started there at once is not faded in.
            given.push(slot);
        }
        // A retired slot goes back to its patch when that has the same id, size and device again
        // (an undo) and no slot; else it is zeroed and freed once no voice uses it.
        let retired: Vec<(u16, PatchId, usize)> = d
            .retired
            .iter()
            .map(|(&s, h)| (s, h.patch, h.outputs))
            .collect();
        for (slot, patch, outputs) in retired {
            let same_device = target(&patch).is_none_or(|t| self.slot_output(slot) == Some(t))
                && !elsewhere(&patch, self.slot_output(slot));
            if live.get(&patch) == Some(&outputs) && same_device && !d.slots.contains_key(&patch) {
                d.retired.remove(&slot);
                d.slots.insert(patch, (slot, outputs));
            } else if !busy.contains(&slot) {
                d.retired.remove(&slot);
                if let Some(b) = self.bases.get_mut(usize::from(slot)) {
                    b.fill(0.0);
                }
                self.free.push_back(slot);
                self.freed = true;
            }
        }
        // New patches, in list order, take the least recently freed slots.
        d.exhausted.clear();
        for patch in &ws.patches {
            if d.slots.contains_key(&patch.id) {
                continue;
            }
            match self.free.pop_front() {
                Some(slot) => {
                    // A free slot is silent on the device it was last on; it starts on its
                    // patch's device (the primary for a patch that plays nowhere).
                    if let Some(t) = target(&patch.id)
                        && let Some(o) = self.slot_out.get_mut(usize::from(slot))
                    {
                        *o = t;
                    }
                    d.slots.insert(patch.id, (slot, patch.outputs.len()));
                    given.push(slot);
                }
                None => d.exhausted.push(patch.id),
            }
        }
        // Free slots are silent (the mixer starts them as identity; a freed one is zeroed).
        let free: Vec<u16> = self.free.iter().copied().collect();
        for slot in free {
            self.diff(slot, &zero, None, now, &LiveRamp::NOW, commands);
        }
        given
    }

    /// The slot nothing is heard through ([`Self::take_silent`]).
    pub fn silent(&self) -> Option<u16> {
        self.silent
    }

    /// Takes a free slot for the auditions that go nowhere, the one the show would take last,
    /// and has it silent from `at` on; none is taken when the show has them all. Returns the
    /// mixer commands for `at`.
    pub fn take_silent(&mut self, at: SampleTime) -> PatchCommands {
        let mut commands = Vec::new();
        if self.silent.is_some() {
            return commands;
        }
        // Not one whose last patch's Fade still moves it.
        let settled = |s: &u16| !self.settling.iter().any(|((_, p), t)| p == s && *t > at);
        let Some(i) = self.free.iter().rposition(settled) else {
            return commands;
        };
        let Some(slot) = self.free.remove(i) else {
            return commands;
        };
        if let Some(out) = self.slot_out.get_mut(usize::from(slot)) {
            *out = 0;
        }
        let zero = Want {
            end: vec![0.0; self.cells()],
            now: None,
        };
        self.diff(slot, &zero, None, at, &LiveRamp::NOW, &mut commands);
        // At once: gains of the patch it had last may still be on their way down.
        commands.push((0, CommandKind::SnapPatch { patch: slot }));
        self.silent = Some(slot);
        commands
    }

    /// No audition plays through the silent slot any more: it is the show's to take again.
    pub fn free_silent(&mut self) {
        if let Some(slot) = self.silent.take() {
            self.free.push_back(slot);
            self.freed = true;
        }
    }

    /// Whether a retired slot of `doc` could be freed now that only `busy` slots are in use
    /// (the control loop then syncs again, so a patch waiting for a slot gets it).
    pub fn reclaimable(&self, doc: DocId, busy: &BTreeSet<u16>) -> bool {
        self.docs
            .get(&doc)
            .is_some_and(|d| d.retired.keys().any(|s| !busy.contains(s)))
    }

    /// Whether any slot of `doc` is retired (waiting for its last voice to end).
    pub fn has_retired(&self, doc: DocId) -> bool {
        self.docs.get(&doc).is_some_and(|d| !d.retired.is_empty())
    }

    /// Patches of `doc` that got no mixer slot: all are taken.
    pub fn exhausted(&self, doc: DocId) -> &[PatchId] {
        self.docs.get(&doc).map_or(&[], |d| d.exhausted.as_slice())
    }

    /// True once after a slot went back to the free list: the docs with exhausted patches
    /// should sync again.
    pub fn take_freed(&mut self) -> bool {
        std::mem::take(&mut self.freed)
    }

    /// Mixer slots the patches can have.
    pub fn capacity(&self) -> usize {
        self.count
    }

    /// Slots no doc has (in use or retired).
    pub fn free_slots(&self) -> usize {
        self.free.len()
    }

    /// A patch's current resolution.
    pub fn resolution(&self, doc: DocId, patch: PatchId) -> Option<&PatchResolution> {
        self.docs.get(&doc)?.resolutions.get(&patch)
    }

    /// A patch mapped to output `out`'s device, checked against the outputs that device's mixer
    /// has: a channel beyond them cannot be heard (a device with more than 64 channels, or the
    /// offline driver's one mixer for every configured device).
    fn within(&self, r: PatchResolution, out: OutputKey) -> PatchResolution {
        let width = self.width(out);
        if let PatchResolution::Mapped { device, channels } = &r {
            let needed = channels.iter().max().map_or(0, |&m| m.saturating_add(1));
            if usize::try_from(needed).map_or(true, |n| n > width) {
                return PatchResolution::ChannelsMissing {
                    device: device.clone(),
                    needed,
                    available: u32::try_from(width).unwrap_or(u32::MAX),
                };
            }
        }
        r
    }

    /// The matrix a patch should have on a mixer with `width` device outputs ([`fill_routing`]);
    /// silent when unmapped.
    fn matrix(
        &self,
        patch: &OutputPatch,
        live: Option<&BTreeMap<PatchParam, f32>>,
        r: &PatchResolution,
        width: usize,
    ) -> Vec<f32> {
        let mut m = vec![0.0; self.cells()];
        let PatchResolution::Mapped { channels, .. } = r else {
            return m;
        };
        let rows = patch.outputs.len().min(self.cue_outputs);
        fill_routing(
            &mut m,
            self.device_outputs,
            patch,
            live,
            channels,
            rows,
            width,
        );
        m
    }

    /// A Fade or Reset cue of `doc` moved levels of `patch` (`changes`: each level's new gain,
    /// `None` = its saved level again) from sample `at`: the patch's live levels follow, and
    /// its matrices (its slot and the retired ones its voices still play through) move to
    /// what they make as `ramp` says. Returns the mixer commands, to send for `at`.
    pub fn ramp_live(
        &mut self,
        doc: DocId,
        ws: &Workspace,
        patch: PatchId,
        changes: &[(PatchParam, Option<f32>)],
        at: SampleTime,
        ramp: &LiveRamp,
    ) -> PatchCommands {
        let mut commands = Vec::new();
        let Some(mut d) = self.docs.remove(&doc) else {
            return commands;
        };
        let saved = ws.patches.iter().find(|p| p.id == patch);
        let channels = match d.resolutions.get(&patch) {
            Some(PatchResolution::Mapped { channels, .. }) => Some(channels.as_slice()),
            _ => None,
        };
        let live = d.live.entry(patch).or_default();
        for &(param, gain) in changes {
            match gain {
                Some(to) => {
                    // From where the level is: on its ramp, else at its saved level.
                    let from = match live.levels.get(&param) {
                        Some(l) => l.value(at),
                        None => saved
                            .and_then(|p| saved_patch_gain(p, channels, param))
                            .unwrap_or(to),
                    };
                    live.levels.insert(
                        param,
                        LiveLevel {
                            from,
                            to,
                            start: at,
                            frames: ramp.frames,
                            curve: ramp.curve,
                            shape: ramp.shape,
                        },
                    );
                }
                None => {
                    live.levels.remove(&param);
                }
            }
        }
        if live.levels.is_empty() {
            d.live.remove(&patch);
        }
        if let Some(p) = saved {
            let live = d.live.get(&patch);
            if let (Some(&(slot, _)), Some(r)) = (d.slots.get(&patch), d.resolutions.get(&patch)) {
                let width = self.width(self.slot_output(slot).unwrap_or(0));
                if let Some(want) = wanted(live, at, |l| Some(self.matrix(p, l, r, width))) {
                    self.apply(slot, want, live, at, ramp, &mut commands);
                }
            }
            let retired: Vec<(u16, Holder)> = d
                .retired
                .iter()
                .filter(|(_, h)| h.patch == patch)
                .map(|(&s, h)| (s, h.clone()))
                .collect();
            for (slot, holder) in retired {
                let here = d.slots.get(&patch).and_then(|&(s, _)| self.slot_output(s))
                    == self.slot_output(slot);
                let want = wanted(live, at, |l| {
                    self.retired_base(&d, slot, &holder, p, l, here)
                });
                if let Some(want) = want {
                    self.apply(slot, want, live, at, ramp, &mut commands);
                }
            }
        }
        self.docs.insert(doc, d);
        commands
    }

    /// A mapped patch whose crosspoints or device-output levels name device outputs its
    /// device's mixer lacks (kept, not heard): the most device outputs they name, and how many
    /// that mixer has.
    pub fn routing_beyond(&self, doc: DocId, patch: PatchId) -> Option<(u32, u32)> {
        self.docs.get(&doc)?.beyond.get(&patch).copied()
    }

    /// Sends slot `p`, on its output, the entries of `want` that differ from what it has, from
    /// `at`. With `ramp` (frames) they move together on its curve, and a gain one of the patch's
    /// `live` levels still moves on past the ramp's end moves in a straight line to the end of
    /// that level's ramp instead. Without, each is set over the de-zipper; a gain a live level
    /// still moves is set to where it is on `at`, and after the de-zipper carries on in a straight
    /// line to its end by the end of that level's ramp: an edit (a mute, another level) is heard
    /// at once and the Fade still ends where it should.
    fn diff(
        &mut self,
        p: u16,
        want: &Want,
        live: Option<&Live>,
        at: SampleTime,
        ramp: &LiveRamp,
        commands: &mut Vec<(OutputKey, CommandKind)>,
    ) {
        let n = self.device_outputs;
        let Some(out) = self.slot_output(p) else {
            return;
        };
        let width = self.width(out);
        let identity = self.identity(out);
        let resume = at.saturating_add(self.dezip);
        let sent = self.sent.entry((out, p)).or_insert(identity);
        let mut set = Vec::new();
        let mut own = Vec::new();
        // Straight-line ramps, by the sample they end on.
        let mut lines: BTreeMap<SampleTime, Vec<(u16, u16, f32)>> = BTreeMap::new();
        let mut resumed: BTreeMap<SampleTime, Vec<(u16, u16, f32)>> = BTreeMap::new();
        for (i, (s, &w)) in sent.iter_mut().zip(&want.end).enumerate() {
            // A column the output's mixer does not have: nothing to send.
            if s.to_bits() == w.to_bits() || i % n >= width {
                continue;
            }
            let (Ok(cue_output), Ok(device_output)) = (u16::try_from(i / n), u16::try_from(i % n))
            else {
                continue;
            };
            *s = w;
            let until = live.and_then(|l| l.moving_until(cue_output, device_output, at));
            let entry = (cue_output, device_output, w);
            if ramp.frames > 0 {
                match until {
                    Some(end) if end > at.saturating_add(ramp.frames) => {
                        lines.entry(end).or_default().push(entry);
                    }
                    _ => own.push(entry),
                }
                continue;
            }
            match until {
                Some(end) if end > resume => {
                    let now = want.now.as_ref().and_then(|m| m.get(i)).copied();
                    set.push((cue_output, device_output, now.unwrap_or(w)));
                    resumed.entry(end).or_default().push(entry);
                }
                _ => set.push(entry),
            }
        }
        let mut dated: Vec<(SampleTime, CommandKind)> = Vec::new();
        for (cue_output, device_output, gain) in set {
            dated.push((
                at,
                CommandKind::SetPatchRouting {
                    patch: p,
                    cue_output,
                    device_output,
                    gain,
                },
            ));
        }
        if !own.is_empty() {
            dated.push((at, ramp_patch(p, own, ramp.frames, ramp)));
        }
        for (end, gains) in lines {
            dated.push((at, ramp_patch(p, gains, end - at, &LiveRamp::NOW)));
        }
        let resumes = !resumed.is_empty();
        for (end, gains) in resumed {
            dated.push((resume, ramp_patch(p, gains, end - resume, &LiveRamp::NOW)));
        }
        // A command dated before a gain set part way through a Fade carries on waits for it,
        // so it is not undone by that ramp (and keeps its end).
        let settled = self
            .settling
            .get(&(out, p))
            .copied()
            .filter(|&s| s > at)
            .unwrap_or(at);
        for (when, mut kind) in dated {
            let when = if when < settled {
                if let CommandKind::RampPatch(r) = &mut kind {
                    r.frames = r.frames.saturating_sub(settled - when).max(1);
                }
                settled
            } else {
                when
            };
            if when == at {
                commands.push((out, kind));
            } else {
                self.later.push((when, out, kind));
            }
        }
        if resumes {
            let last = self.settling.entry((out, p)).or_insert(resume);
            *last = (*last).max(resume);
        }
    }

    /// The retired slots of `doc` still held for `patch` (a resize under a playing voice): its
    /// voices play on through them, so its meters read them too.
    pub fn retired_slots(&self, doc: DocId, patch: PatchId) -> impl Iterator<Item = u16> + '_ {
        self.docs
            .get(&doc)
            .into_iter()
            .flat_map(|d| d.retired.iter())
            .filter(move |(_, h)| h.patch == patch)
            .map(|(&slot, _)| slot)
    }

    /// The mixer slot a cue of `doc` on `patch` starts through.
    pub fn mixer_patch(&self, doc: DocId, patch: PatchId) -> Option<u16> {
        self.docs
            .get(&doc)?
            .slots
            .get(&patch)
            .map(|&(slot, _)| slot)
    }

    /// Output count of a workspace patch.
    pub fn outputs(&self, doc: DocId, patch: PatchId) -> usize {
        self.docs
            .get(&doc)
            .and_then(|d| d.outputs.get(&patch))
            .copied()
            .unwrap_or(0)
    }

    /// Every patch's current resolution in `doc` (for `Input::Availability`).
    pub fn resolutions(&self, doc: DocId) -> Vec<(PatchId, PatchResolution)> {
        self.docs.get(&doc).map_or_else(Vec::new, |d| {
            d.resolutions.iter().map(|(p, r)| (*p, r.clone())).collect()
        })
    }

    /// Device channel of each output of a mapped patch.
    pub fn channels(&self, doc: DocId, patch: PatchId) -> Option<&[u32]> {
        match self.docs.get(&doc)?.resolutions.get(&patch)? {
            PatchResolution::Mapped { channels, .. } => Some(channels),
            _ => None,
        }
    }

    /// The doc and patch slot `slot` is given to, in use or retired (`None`: it is free).
    pub fn owner(&self, slot: u16) -> Option<(DocId, PatchId)> {
        self.docs.iter().find_map(|(&doc, d)| {
            d.slots
                .iter()
                .find(|(_, (s, _))| *s == slot)
                .map(|(&patch, _)| patch)
                .or_else(|| d.retired.get(&slot).map(|h| h.patch))
                .map(|patch| (doc, patch))
        })
    }

    /// The mixer reset slot `slot` to silence after a fault: what brings it back to the gains
    /// last sent, for the output the slot is on.
    pub fn resend(&self, slot: u16) -> Vec<(OutputKey, CommandKind)> {
        let mut commands = Vec::new();
        if let Some(out) = self.slot_output(slot) {
            self.resend_into(out, slot, &mut commands);
        }
        commands
    }

    /// Slot `slot`'s gains as last sent to output `out` (a slot never sent to there is
    /// identity, as the mixer starts it).
    fn resend_into(&self, out: OutputKey, slot: u16, commands: &mut Vec<(OutputKey, CommandKind)>) {
        let n = self.device_outputs;
        let width = self.width(out);
        let identity;
        let sent = match self.sent.get(&(out, slot)) {
            Some(s) => s,
            None => {
                identity = self.identity(out);
                &identity
            }
        };
        for (i, &gain) in sent.iter().enumerate() {
            if gain == 0.0 || i % n >= width {
                continue;
            }
            let (Ok(cue_output), Ok(device_output)) = (u16::try_from(i / n), u16::try_from(i % n))
            else {
                continue;
            };
            commands.push((
                out,
                CommandKind::SetPatchRouting {
                    patch: slot,
                    cue_output,
                    device_output,
                    gain,
                },
            ));
        }
    }

    /// Output `out`'s mixer disabled slot `slot` after repeated faults (it is silent and ignores
    /// routing there): it is never handed out again until that mixer is rebuilt. The patch that had it gets
    /// another at the doc's next sync (or none is free: it cannot play, as when the slots run
    /// out).
    pub fn quarantine(&mut self, slot: u16, out: OutputKey) {
        for d in self.docs.values_mut() {
            d.slots.retain(|_, &mut (s, _)| s != slot);
            d.retired.remove(&slot);
        }
        self.free.retain(|&s| s != slot);
        self.silent = self.silent.filter(|&s| s != slot);
        let i = usize::from(slot);
        if let Some(base) = self.bases.get_mut(i) {
            base.fill(0.0);
            self.sent.insert((out, slot), vec![0.0; self.cells()]);
            self.quarantined.insert(slot, out);
        }
    }

    /// Whether slot `slot` is quarantined ([`Self::quarantine`]).
    pub fn is_quarantined(&self, slot: u16) -> bool {
        self.quarantined.contains_key(&slot)
    }

    /// Output `out`'s mixer rebuilt its non-voice state after repeated faults (every slot
    /// silent and enabled, every device output enabled and the master at unity): the commands
    /// that bring all of it back to what was last sent. The slots it had quarantined are free
    /// again.
    pub fn rebuilt(&mut self, out: OutputKey) -> Vec<(OutputKey, CommandKind)> {
        let back: Vec<u16> = self
            .quarantined
            .iter()
            .filter(|&(_, &o)| o == out)
            .map(|(&s, _)| s)
            .collect();
        for slot in &back {
            self.quarantined.remove(slot);
        }
        if !back.is_empty() {
            self.free.extend(back);
            self.freed = true;
        }
        self.resend_all(out)
    }

    /// Every slot's gains on output `out` and its master, as last sent. Sent again to a mixer
    /// that did not reset them changes nothing.
    pub fn resend_all(&self, out: OutputKey) -> Vec<(OutputKey, CommandKind)> {
        let mut commands = Vec::new();
        for slot in (0..self.count).filter_map(|s| u16::try_from(s).ok()) {
            self.resend_into(out, slot, &mut commands);
        }
        // The mixer's master stays at unity.
        commands.push((out, CommandKind::SetMaster { gain: 1.0 }));
        commands
    }
}

/// Rows `0..rows` of matrix `m` (`[cue output][device output]`, `n` columns) for `patch`:
/// cue output `o` reaches its mapped device output `channels[o]` at 0 dB unless a crosspoint
/// names that pair, and each device output a crosspoint names at the crosspoint's level; each
/// times the cue output's gain ([`output_gain`]) and the device output's (its level; muted: 0).
/// Device outputs from `width` on stay silent: that mixer does not have them.
fn fill_routing(
    m: &mut [f32],
    n: usize,
    patch: &OutputPatch,
    live: Option<&BTreeMap<PatchParam, f32>>,
    channels: &[u32],
    rows: usize,
    width: usize,
) {
    // A level a Fade cue moved is at its live gain; the rest are at their saved levels.
    let level = |param: PatchParam, saved: f64| {
        live.and_then(|l| l.get(&param))
            .copied()
            .unwrap_or_else(|| db_to_gain(saved))
    };
    let master = level(PatchParam::Master, patch.master_db);
    let width = width.min(n);
    // A soloed device output silences the patch's others; a muted one stays silent soloed or not.
    let any_solo = patch.device_outputs.iter().any(|d| d.solo);
    let device_gain = |d: u32| {
        let setting = patch.device_output(d);
        if setting.mute || (any_solo && !setting.solo) {
            0.0
        } else {
            level(PatchParam::DeviceOutput(d), setting.level_db)
        }
    };
    let output_gain = |o: u32, out: &PatchOutput| {
        output_gain(master, out, level(PatchParam::Output(o), out.level_db))
    };
    for o in 0..rows {
        let Some(row) = m.get_mut(o * n..(o + 1) * n) else {
            continue;
        };
        row.fill(0.0);
        let (Some(out), Some(&ch), Ok(index)) =
            (patch.outputs.get(o), channels.get(o), u32::try_from(o))
        else {
            continue;
        };
        let Ok(d) = usize::try_from(ch) else { continue };
        if d < width
            && patch.crosspoint(index, ch).is_none()
            && let Some(g) = row.get_mut(d)
        {
            *g = output_gain(index, out) * device_gain(ch);
        }
    }
    let listed = patch
        .crosspoints
        .iter()
        .map(|c| (c.output, c.device_output, db_to_gain(c.db)));
    // A crosspoint a Fade cue moved, listed or not, is at its live gain (set after the saved).
    let moved = live.into_iter().flatten().filter_map(|(p, &g)| match *p {
        PatchParam::Crosspoint {
            output,
            device_output,
        } => Some((output, device_output, g)),
        _ => None,
    });
    for (output, device_output, xp) in listed.chain(moved) {
        let (Ok(o), Ok(d)) = (usize::try_from(output), usize::try_from(device_output)) else {
            continue;
        };
        if o >= rows || d >= width {
            continue;
        }
        let (Some(out), Some(g)) = (patch.outputs.get(o), m.get_mut(o * n + d)) else {
            continue;
        };
        *g = output_gain(output, out) * xp * device_gain(device_output);
    }
}

/// What a slot of a patch with `live` levels is to have on `at`, `matrix` making its gains
/// from levels (`None`: all saved).
fn wanted(
    live: Option<&Live>,
    at: SampleTime,
    matrix: impl Fn(Option<&BTreeMap<PatchParam, f32>>) -> Option<Vec<f32>>,
) -> Option<Want> {
    let end = matrix(live.map(Live::ends).as_ref())?;
    let now = match live {
        Some(l) if l.moving(at) => matrix(Some(&l.at(at))),
        _ => None,
    };
    Some(Want { end, now })
}

/// A ramp of slot `patch`'s `gains` over `frames`, on `ramp`'s curve.
fn ramp_patch(
    patch: u16,
    gains: Vec<(u16, u16, f32)>,
    frames: u64,
    ramp: &LiveRamp,
) -> CommandKind {
    CommandKind::RampPatch(Box::new(PatchRamp {
        patch,
        gains: gains.into_boxed_slice(),
        frames,
        curve: ramp.curve,
        shape: ramp.shape,
    }))
}

/// The most device outputs `patch` names past the first `width` (one past the highest), counting
/// crosspoints that route a cue output the patch has and every device-output level; `None` when
/// all are within.
fn routing_beyond(patch: &OutputPatch, width: usize) -> Option<u32> {
    let routed = patch.crosspoints.iter().filter(|c| {
        c.db > SILENCE_DB && usize::try_from(c.output).is_ok_and(|o| o < patch.outputs.len())
    });
    routed
        .map(|c| c.device_output)
        .chain(patch.device_outputs.iter().map(|d| d.device_output))
        .filter(|&d| usize::try_from(d).map_or(true, |d| d >= width))
        .max()
        .map(|d| d.saturating_add(1))
}

/// One patch output's gain: patch master × its level `level` (muted: 0; polarity: negative).
fn output_gain(master: f32, out: &PatchOutput, level: f32) -> f32 {
    let g = if out.mute { 0.0 } else { master * level };
    if out.polarity_inverted { -g } else { g }
}

#[cfg(test)]
mod tests;
