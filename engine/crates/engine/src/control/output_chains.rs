// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects on the outputs of patches (AUD-16): one chain for all that plays through a cue
//! output or a device output of a patch, or a pair of them, on the mixer of the patch's device.
//!
//! What each output should have follows from the workspace and the slots its patches have, looked at
//! with every [`DocCx::sync_patches`]: so an edit, an undo, a paste, another device or another
//! size all end here. A chain is built on the thread that builds those of cues; until it is there
//! the output plays as it did. A value or a tick goes to the chain that plays.
//!
//! A chain holds its share of its mixer's budget as long as the output has it. One there is no room
//! for is not put in, and the workspace's warnings say so while that is so; it is tried again when
//! there is room as the patches are next looked at.
//!
//! A slot that voices left with its patch changed or gone rings out as one with voices on it does
//! ([`DocCx::busy_slots`]).

use std::collections::{BTreeMap, BTreeSet};

use openlab_audio::{CommandKind, Fade, OutputCommand, OutputPlace, OutputSide};
use openlab_core::protocol::{RuntimeChange, WireWarning};
use openlab_core::{Input, OutputPatch, PatchId, SampleTime};

use super::chain_builder::{BuiltChain, Order};
use super::devices::OutputKey;
use super::patches::{Laid, Plays, is_heard};
use super::voices::{EFFECT_FAULT, EFFECTS_FAILED, EFFECTS_OVER_BUDGET, Rack};
use super::{Control, DocCx, DocId, Engine, notice};

/// An output of a slot on one device's mixer.
type Place = (OutputKey, OutputPlace);

/// Why an output plays without its effects, or without the last change to them.
#[derive(Clone, Debug, PartialEq)]
enum Trouble {
    /// They take this much of the budget, which was not free.
    NoRoom(u64),
    Failed(String),
    Fault,
}

struct Entry {
    doc: DocId,
    patch: PatchId,
    effects: openlab_core::Effects,
    rack: Box<Rack>,
    trouble: Option<Trouble>,
    /// Counts up: which came last.
    since: u64,
    /// The output is to have none, or in another pairing: it goes when what takes its place is
    /// there.
    leaving: bool,
}

#[derive(Default)]
pub(super) struct OutputChains {
    entries: BTreeMap<Place, Entry>,
    count: u64,
}

impl OutputChains {
    /// The chains on output `key`, which came first to last, and what each costs.
    fn costs(&self, key: OutputKey) -> Vec<(Place, u64)> {
        let mut all: Vec<(u64, Place, u64)> = (self.entries.iter())
            .filter(|((k, _), e)| *k == key && e.rack.cost() > 0)
            .map(|(place, e)| (e.since, *place, e.rack.cost()))
            .collect();
        all.sort_unstable_by_key(|(since, ..)| *since);
        all.into_iter().map(|(_, place, c)| (place, c)).collect()
    }

    #[cfg(feature = "test-support")]
    pub(super) fn first_of(&self, patch: PatchId) -> Option<Place> {
        let mut of = self.entries.iter().filter(|(_, e)| e.patch == patch);
        of.next().map(|(place, _)| *place)
    }

    pub(super) fn cost(&self, key: OutputKey) -> u64 {
        self.costs(key).iter().map(|(_, c)| c).sum()
    }
}

/// The outputs a chain's place covers.
fn covers(place: &OutputPlace) -> (bool, std::ops::Range<u16>) {
    let (device, first) = match place.side {
        OutputSide::Cue(o) => (false, o),
        OutputSide::Device(d) => (true, d),
    };
    (device, first..first.saturating_add(place.channels()))
}

fn overlap(a: &Place, b: &Place) -> bool {
    let ((on_device, x), (other_on_device, y)) = (covers(&a.1), covers(&b.1));
    let same = (a.0, a.1.patch, on_device) == (b.0, b.1.patch, other_on_device);
    same && x.start < y.end && y.start < x.end
}

/// What the outputs of `patch` are to have on slot `laid`.
fn wanted<'a>(
    patch: &'a OutputPatch,
    laid: &Laid,
) -> Vec<(OutputPlace, &'a openlab_core::Effects)> {
    let mut all = Vec::new();
    let count = laid.outputs.min(patch.outputs.len());
    let cues = patch.outputs.iter().enumerate().take(count);
    let devices = patch.device_outputs.iter().filter_map(|d| {
        let output = usize::try_from(d.device_output).ok()?;
        (output < laid.width).then_some((output, &d.chain))
    });
    let sides = [
        (
            count,
            cues.map(|(o, out)| (o, &out.chain)).collect::<Vec<_>>(),
        ),
        (laid.width, devices.collect()),
    ];
    for (device, (count, chains)) in sides.into_iter().enumerate() {
        // The second of a pair has its own effects kept and not used.
        let mut paired = None;
        for (output, chain) in chains {
            if paired == Some(output) {
                continue;
            }
            // The last there is plays alone: a device may have fewer than the show was made for.
            let pair = chain.channels == 2 && output + 1 < count;
            paired = pair.then_some(output + 1);
            let Ok(o) = u16::try_from(output) else {
                continue;
            };
            let side = if device == 0 {
                OutputSide::Cue(o)
            } else {
                OutputSide::Device(o)
            };
            let place = OutputPlace {
                patch: laid.slot,
                side,
                pair,
            };
            if is_heard(chain) {
                all.push((place, &chain.effects));
            }
        }
    }
    all
}

impl Engine {
    /// Sends `command`, dated in master time, to output `key`'s mixer.
    pub(super) fn send_outputs(&mut self, key: OutputKey, at: SampleTime, command: OutputCommand) {
        let at = self.outputs.date_on(key, at);
        if let Some(output) = self.outputs.get_mut(key) {
            output.mixer.send_outputs(at, command);
        }
    }

    fn take_out(&mut self, (key, output): Place, at: SampleTime) {
        let effects = None;
        self.send_outputs(key, at, OutputCommand::Replace { output, effects });
    }

    /// Doc `doc` closed: its outputs have no effects any more.
    pub(super) fn drop_output_chains(&mut self, doc: DocId, at: SampleTime) {
        let entries = &self.output_chains.entries;
        let gone: Vec<Place> = (entries.iter())
            .filter(|(_, e)| e.doc == doc)
            .map(|(p, _)| *p)
            .collect();
        for place in gone {
            self.output_chains.entries.remove(&place);
            self.take_out(place, at);
        }
    }

    /// What rings in the effects on output `key`'s outputs is cut: its device went, or is closed. As
    /// soon as its mixer plays again, before anything of it is heard.
    pub(super) fn cut_output_chains(&mut self, key: OutputKey) {
        if self.output_chains.costs(key).is_empty() {
            return;
        }
        let now = self.rendered();
        let fade = Fade::NONE;
        self.send_on(
            now,
            vec![(
                key,
                CommandKind::SilenceOutputs {
                    patch: None,
                    show: None,
                    fade,
                },
            )],
        );
    }
}

impl Control {
    /// Output `key`'s device was opened, or opened again, with buffers of a size of its own: what its
    /// effects may cost goes by that from now on. Those of cues and of outputs that no longer fit go
    /// at once; those of outputs that had no room are tried again.
    pub(super) fn refit(&mut self, key: OutputKey) {
        if let Some(output) = self.eng.outputs.get_mut(key) {
            let block = output.block().and_then(|b| u32::try_from(b).ok());
            output.mixer.expect_blocks(block.unwrap_or(0));
        }
        self.fit_effects_on(key, false, true);
        self.fit_effects_on(key, true, true);
        self.each_doc(|cx| {
            let now = cx.now();
            cx.sync_output_chains(now);
        });
    }

    /// The effects on output `key`'s outputs go, the last put in first, until they cost at most
    /// `room`.
    pub(super) fn shed_outputs(&mut self, key: OutputKey, room: u64) {
        let mut chains = self.eng.output_chains.costs(key);
        let mut cost: u64 = chains.iter().map(|(_, c)| c).sum();
        while cost > room {
            let Some((place, takes)) = chains.pop() else {
                return;
            };
            cost -= takes;
            self.output_lost(place, Trouble::NoRoom(takes));
        }
    }

    /// The mixer took out the effects of `place`, which failed.
    pub(super) fn output_faulted(&mut self, key: OutputKey, place: OutputPlace) {
        self.output_lost((key, place), Trouble::Fault);
    }

    fn output_lost(&mut self, place: Place, trouble: Trouble) {
        let Some(entry) = self.eng.output_chains.entries.get_mut(&place) else {
            return;
        };
        entry.rack.taken_out();
        let doc = entry.doc;
        let now = self.eng.now();
        // After a fault too: another chain may have been on its way.
        self.eng.take_out(place, now);
        if let Some(mut cx) = self.cx_of(doc) {
            cx.output_trouble(place, trouble);
        }
    }
}

impl DocCx<'_> {
    /// The slots something of this doc may still be heard through: a voice in the mixer, or the
    /// effects on their outputs.
    pub(super) fn busy_slots(&self) -> BTreeSet<u16> {
        let mut busy = self.doc.voices.slots_in_use();
        for (key, output) in self.eng.outputs.iter().filter(|(_, o)| o.is_up()) {
            let sounding = output.mixer.sounding_patches();
            if sounding == 0 {
                continue;
            }
            let on_it = |s: &u16| {
                sounding.checked_shr(u32::from(*s)).unwrap_or(0) & 1 == 1
                    && self.eng.patches.slot_output(*s) == Some(key)
            };
            let laid = self.eng.patches.laid(self.doc.id);
            busy.extend(laid.iter().map(|l| l.slot).filter(on_it));
        }
        busy
    }

    /// Whether the effects on some output of this doc sound.
    pub(super) fn outputs_sound(&self) -> bool {
        let any = |o: &super::outputs::Output| o.is_up() && o.mixer.sounding_patches() != 0;
        self.eng.outputs.iter().any(|(_, o)| any(o))
            && self.busy_slots().len() > self.doc.voices.slots_in_use().len()
    }

    /// Brings the effects on outputs in line with the patches and their slots.
    pub(super) fn sync_output_chains(&mut self, now: SampleTime) {
        let doc = self.doc.id;
        let ws = self.doc.model.ws();
        let dressed = |p: &OutputPatch| {
            let mut chains = (p.outputs.iter().map(|o| &o.chain))
                .chain(p.device_outputs.iter().map(|d| &d.chain));
            chains.any(is_heard)
        };
        let entries = &self.eng.output_chains.entries;
        if !entries.values().any(|e| e.doc == doc) && !ws.patches.iter().any(dressed) {
            return;
        }
        let laid = self.eng.patches.laid(doc);
        let mut want: BTreeMap<Place, (PatchId, &openlab_core::Effects)> = BTreeMap::new();
        // Slots of patches that are gone keep what they have until their last sound is over, and those
        // whose device is away until it is back.
        let mut left: BTreeSet<(OutputKey, u16)> = BTreeSet::new();
        for slot in laid.iter().filter(|l| l.plays != Plays::Nowhere) {
            if slot.plays == Plays::Away {
                left.insert((slot.out, slot.slot));
                continue;
            }
            match ws.patches.iter().find(|p| p.id == slot.patch) {
                Some(patch) => want.extend(
                    (wanted(patch, slot).into_iter())
                        .map(|(place, effects)| ((slot.out, place), (patch.id, effects))),
                ),
                None => {
                    left.insert((slot.out, slot.slot));
                }
            }
        }
        let here: BTreeSet<(OutputKey, u16)> = laid.iter().map(|l| (l.out, l.slot)).collect();
        let chains = &mut self.eng.output_chains;
        let mut gone = Vec::new();
        for (place, entry) in chains.entries.iter_mut().filter(|(_, e)| e.doc == doc) {
            let slot = (place.0, place.1.patch);
            if !here.contains(&slot) {
                gone.push(*place);
            } else if !left.contains(&slot) {
                let now_of = want.get(place).map(|(patch, _)| *patch);
                entry.leaving = now_of != Some(entry.patch);
            }
        }
        for place in gone {
            self.eng.output_chains.entries.remove(&place);
            self.eng.take_out(place, now);
        }
        let mut changed = false;
        for (place, (patch, effects)) in want {
            let chains = &mut self.eng.output_chains;
            match chains.entries.get_mut(&place) {
                Some(entry) if entry.patch == patch => {
                    if entry.effects != *effects {
                        entry.effects = effects.clone();
                        entry.rack.relist(effects);
                        changed |= entry.trouble.take().is_some();
                    }
                }
                _ => {
                    let Some(rack) = Rack::of(effects) else {
                        continue;
                    };
                    chains.count += 1;
                    let entry = Entry {
                        doc,
                        patch,
                        effects: effects.clone(),
                        rack,
                        trouble: None,
                        since: chains.count,
                        leaving: false,
                    };
                    chains.entries.insert(place, entry);
                }
            }
        }
        changed |= self.retry_output_chains();
        self.doc.warnings_dirty |= changed;
        self.order_output_chains(now);
        self.settle_output_chains(now);
    }

    /// Effects there was no room for are tried again where there is now.
    fn retry_output_chains(&mut self) -> bool {
        let doc = self.doc.id;
        let mut changed = false;
        let mut taken: BTreeMap<OutputKey, u64> = BTreeMap::new();
        for ((key, _), entry) in &mut self.eng.output_chains.entries {
            let Some(Trouble::NoRoom(cost)) = entry.trouble else {
                continue;
            };
            let Some(output) = self.eng.outputs.get(*key).filter(|_| entry.doc == doc) else {
                continue;
            };
            let mixer = &output.mixer;
            let used = taken.entry(*key).or_insert_with(|| mixer.effects_playing());
            let after = used.saturating_add(cost).saturating_sub(entry.rack.cost());
            if after <= mixer.effects_budget() {
                *used = after;
                entry.trouble = None;
                entry.rack.retry();
                changed = true;
            }
        }
        changed
    }

    /// Asks for the chains that are missing.
    fn order_output_chains(&mut self, now: SampleTime) {
        let doc = self.doc.id;
        let mut jobs = Vec::new();
        for ((key, place), entry) in &mut self.eng.output_chains.entries {
            if entry.doc != doc || entry.leaving {
                continue;
            }
            let rate = self.eng.outputs.rate_of(*key);
            entry.rack.play_at((rate, place.channels()));
            if entry.rack.wants_chain() {
                self.eng.chain_ticket += 1;
                jobs.extend(entry.rack.order(self.eng.chain_ticket, now, true));
            }
        }
        for job in jobs {
            self.eng.chains.order(doc, Order::Build(job));
        }
    }

    /// Tells the chains that play what they have not been told, and takes out those that leave and
    /// wait for nothing.
    fn settle_output_chains(&mut self, now: SampleTime) {
        let doc = self.doc.id;
        let entries = &mut self.eng.output_chains.entries;
        let mut commands: Vec<(OutputKey, OutputCommand)> = Vec::new();
        for ((key, output), entry) in entries.iter_mut().filter(|(_, e)| e.doc == doc) {
            let output = *output;
            // While others are being built, those that play stay as they are: the new values may be
            // meant for the new order.
            if entry.leaving || entry.rack.is_ordered() {
                continue;
            }
            let (values, ticks) = entry.rack.unsettled(now);
            if !values.is_empty() {
                let values = values.into_boxed_slice();
                commands.push((*key, OutputCommand::Set { output, values }));
            }
            for (effect, on) in ticks {
                commands.push((*key, OutputCommand::SetOn { output, effect, on }));
            }
        }
        let awaited: Vec<Place> = (entries.iter())
            .filter(|(_, e)| !e.leaving && e.rack.is_ordered())
            .map(|(p, _)| *p)
            .collect();
        let over: Vec<Place> = (entries.iter())
            .filter(|(p, e)| e.doc == doc && e.leaving && !awaited.iter().any(|a| overlap(a, p)))
            .map(|(p, _)| *p)
            .collect();
        for (key, command) in commands {
            self.eng.send_outputs(key, now, command);
        }
        for place in over {
            self.eng.output_chains.entries.remove(&place);
            self.eng.take_out(place, now);
        }
    }

    /// The chain of `ticket`, if it was asked for an output, is there. Gives it back if not.
    pub(super) fn output_chain_built(
        &mut self,
        ticket: u64,
        chain: BuiltChain,
    ) -> Option<BuiltChain> {
        let waits = |e: &Entry| e.rack.waits_for(ticket);
        let entries = &mut self.eng.output_chains.entries;
        let Some(place) = entries.iter().find(|(_, e)| waits(e)).map(|(p, _)| *p) else {
            return Some(chain);
        };
        let now = self.now();
        let trouble = self.install_output(place, chain, now);
        if let Some(trouble) = trouble {
            self.output_trouble(place, trouble);
        }
        self.settle_output_chains(now);
        None
    }

    fn install_output(
        &mut self,
        place: Place,
        chain: BuiltChain,
        now: SampleTime,
    ) -> Option<Trouble> {
        let entries = &mut self.eng.output_chains.entries;
        // It takes the place of its own, and of one in another pairing.
        let mut entry = entries.remove(&place)?;
        let built = entry.rack.built(chain.0);
        let before = (entries.iter()).filter(|(p, e)| e.leaving && overlap(p, &place));
        let replaces = before.clone().map(|(_, e)| e.rack.cost()).sum::<u64>() + entry.rack.cost();
        let others = entries.keys().filter(|(k, _)| *k == place.0).count();
        let format = (self.eng.outputs.rate_of(place.0), place.1.channels());
        let chain = (entry.rack).take_over(format, before.map(|(_, e)| &*e.rack).next());
        let trouble = match (built, chain) {
            (Err(why), _) => Some(Trouble::Failed(why)),
            // Its device has another rate since: asked for again as the patches are next looked at.
            (Ok(()), None) => None,
            (Ok(()), Some(chain)) => {
                let cost = chain.cost();
                let admitted = (self.eng.outputs.get_mut(place.0))
                    .filter(|_| others < openlab_audio::MAX_OUTPUT_CHAINS)
                    .and_then(|o| o.mixer.admit_effects(*chain, replaces).ok());
                entry
                    .rack
                    .installed(admitted.as_ref().map(|a| (a.cost(), a.state())));
                match admitted {
                    Some(effects) => {
                        let (output, effects) = (place.1, Some(effects));
                        let command = OutputCommand::Replace { output, effects };
                        self.eng.send_outputs(place.0, now, command);
                        None
                    }
                    None => Some(Trouble::NoRoom(cost)),
                }
            }
        };
        self.eng.output_chains.entries.insert(place, entry);
        trouble
    }

    /// Notes and tells that `place` plays without its effects.
    fn output_trouble(&mut self, place: Place, trouble: Trouble) {
        let entries = &mut self.eng.output_chains.entries;
        let Some(entry) = entries.get_mut(&place).filter(|e| !e.leaving) else {
            return;
        };
        entry.trouble = Some(trouble);
        self.doc.warnings_dirty = true;
        if let Some(warning) = self.trouble_of(&place) {
            let changes = vec![RuntimeChange::Warning { warning }];
            self.observe_changes(&changes);
            self.runtime(changes);
        }
    }

    fn trouble_of(&self, place: &Place) -> Option<WireWarning> {
        let entry = self.eng.output_chains.entries.get(place)?;
        let patches = &self.doc.model.ws().patches;
        let name = &patches.iter().find(|p| p.id == entry.patch)?.name;
        let (what, first) = match place.1.side {
            OutputSide::Cue(o) => ("cue output", u32::from(o) + 1),
            OutputSide::Device(d) => ("device output", u32::from(d) + 1),
        };
        let where_ = if place.1.pair {
            format!("{what}s {first} and {} of patch \"{name}\"", first + 1)
        } else {
            format!("{what} {first} of patch \"{name}\"")
        };
        let (code, text) = match entry.trouble.as_ref()? {
            Trouble::NoRoom(_) if entry.rack.cost() > 0 => (
                EFFECTS_OVER_BUDGET,
                format!("too many effects at once: the change to those on {where_} is not heard"),
            ),
            Trouble::NoRoom(_) => (
                EFFECTS_OVER_BUDGET,
                format!("too many effects at once: {where_} plays without its effects"),
            ),
            Trouble::Failed(why) => (
                EFFECTS_FAILED,
                format!("{where_} plays without its effects: {why}"),
            ),
            Trouble::Fault => (
                EFFECT_FAULT,
                format!("the effects on {where_} failed: it plays on without them"),
            ),
        };
        let mut warning = notice(code, text, None);
        if let WireWarning::Notice { patch, .. } = &mut warning {
            *patch = Some(entry.patch);
        }
        Some(warning)
    }

    /// The outputs that play without their effects.
    pub(super) fn output_chain_warnings(&self, list: &mut Vec<WireWarning>) {
        let mut seen = BTreeSet::new();
        for (place, entry) in &self.eng.output_chains.entries {
            // A slot voices still leave has the same trouble as the patch's own.
            if entry.doc == self.doc.id
                && !entry.leaving
                && entry.trouble.is_some()
                && seen.insert((entry.patch, place.1.side))
            {
                list.extend(self.trouble_of(place));
            }
        }
    }

    /// `input` was carried out: one that silences all that rings of cues silences the effects on the
    /// outputs too, over the panic's fade if it began one.
    pub(super) fn silence_with(&mut self, silences: Option<bool>, now: SampleTime) {
        let Some(fades) = silences else { return };
        let end = (self.doc.model.engine().panic_end()).filter(|e| fades && *e > now);
        let fade = end.map_or(Fade::NONE, |e| {
            Fade::new(e - now, openlab_audio::Curve::Linear)
        });
        self.silence_outputs(fade, now);
    }

    /// Silences the effects on the outputs of this doc's patches over `fade`.
    pub(super) fn silence_outputs(&mut self, fade: Fade, now: SampleTime) {
        let entries = &self.eng.output_chains.entries;
        let slots: BTreeSet<(OutputKey, u16)> = (entries.iter())
            .filter(|(_, e)| e.doc == self.doc.id)
            .map(|((key, place), _)| (*key, place.patch))
            .collect();
        let show = Some(self.doc.id.0);
        let commands = (slots.into_iter())
            .map(|(key, slot)| {
                let patch = Some(slot);
                (key, CommandKind::SilenceOutputs { patch, show, fade })
            })
            .collect();
        self.eng.send_on(now, commands);
    }
}

/// [`silences`], of a stop that waited.
pub(super) fn silences_after(action: &openlab_core::protocol::TransportAction) -> Option<bool> {
    super::transport::transport_input(action.clone()).and_then(|input| silences(&input))
}

/// Whether `input` leaves nothing ringing: `Some(true)` for one that may do it with a fade.
pub(super) fn silences(input: &Input) -> Option<bool> {
    match input {
        Input::Panic { .. } => Some(true),
        Input::HardStopAll | Input::ResetAll => Some(false),
        _ => None,
    }
}
