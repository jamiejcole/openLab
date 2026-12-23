// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects of playing cues (AUD-16) between the cue engine and the mixers: chains built and
//! admitted, commands sent, what rings on told to the cue engine, and effects taken out where a
//! device's shorter blocks leave no room for them. What each voice plays through is
//! `voices/chains.rs`.

use openlab_audio::{CommandKind, EffectCommand, EffectEvent, VoiceId};
use openlab_core::{CueId, SampleTime};

use super::chain_builder::BuiltChain;
use super::devices::OutputKey;
use super::voices::{ChainCommand, Effects, Env, Installed};
use super::{Control, DocCx, Engine};

/// So many looks in a row at an output that played on must find its effects over its budget
/// before any is taken out: a host may ask for a short callback now and then.
const LOOKS: u32 = 4;

type Notices = Vec<(&'static str, String, Option<CueId>)>;

impl Engine {
    /// Sends `command`, dated in master time, to the mixer its voice plays in.
    pub(super) fn send_effects(&mut self, at: SampleTime, command: EffectCommand) {
        let (key, at, command) = self.outputs.route_effects(at, command);
        if let Some(output) = self.outputs.get_mut(key) {
            output.mixer.send_effects(at, command);
        }
    }
}

impl Control {
    /// What the mixers say about effects, and which voices only ring. After their other events:
    /// a voice is reported over before its tail is.
    pub(super) fn route_effect_events(&mut self) {
        self.eng.ringing.clear();
        let mut faulted: Vec<VoiceId> = Vec::new();
        for o in self.eng.outputs.iter_mut() {
            while let Some(e) = o.mixer.poll_effect_event() {
                match e {
                    EffectEvent::Faulted { voice, .. } => faulted.push(voice),
                    // The list below says it, also when this is lost.
                    EffectEvent::TailEnded { .. } => {}
                }
            }
            self.eng.ringing.extend(o.mixer.ringing_voices());
        }
        for voice in faulted {
            let Some(mut cx) = (self.eng.voice_ids.owner(voice)).and_then(|doc| self.cx_of(doc))
            else {
                continue;
            };
            let mut fx = Effects::default();
            cx.doc.voices.chain_faulted(voice, &mut fx);
            let now = cx.now();
            cx.follow(fx, now);
        }
    }

    /// An output that plays shorter blocks than when its cues started (its device was opened again
    /// with another buffer) may have no room for the effects that play: the latest started lose
    /// theirs, until the rest fit.
    pub(super) fn fit_effects(&mut self) {
        for key in 0..self.eng.outputs.len() {
            let Some(output) = self.eng.outputs.get(key) else {
                continue;
            };
            let budget = output.mixer.effects_budget();
            if output.mixer.effects_cost() <= budget {
                self.eng.over_budget.remove(&key);
                continue;
            }
            let rendered = output.mixer.samples_rendered();
            let mut playing: Vec<(VoiceId, u64)> = (self.docs.iter())
                .flat_map(|d| d.voices.chain_costs())
                .filter(|(voice, _)| self.eng.outputs.output_of(*voice) == key)
                .collect();
            let mut cost: u64 = playing.iter().map(|(_, c)| c).sum();
            if cost <= budget {
                self.eng.over_budget.remove(&key);
                continue;
            }
            let (looks, last) = self.eng.over_budget.entry(key).or_insert((0, rendered));
            if *last != rendered {
                (*looks, *last) = (*looks + 1, rendered);
            }
            if *looks < LOOKS {
                continue;
            }
            self.eng.over_budget.remove(&key);
            playing.sort_unstable_by_key(|(voice, _)| voice.0);
            while cost > budget {
                let Some((voice, takes)) = playing.pop() else {
                    break;
                };
                cost -= takes;
                self.shed(voice);
            }
        }
    }

    fn shed(&mut self, voice: VoiceId) {
        let owner = self.eng.voice_ids.owner(voice);
        let Some(mut cx) = owner.and_then(|doc| self.cx_of(doc)) else {
            return;
        };
        let now = cx.now();
        let mut fx = Effects::default();
        cx.doc.voices.shed_chain(voice, now, &mut fx);
        cx.follow(fx, now);
    }
}

impl DocCx<'_> {
    /// `chains` as the mixers take them, in their order: a chain is admitted by the mixer its
    /// voice plays in, and goes with the voice's start if that is among `commands`; one there is
    /// no room for is dropped, which `notices` say. What the chains that go in were not built
    /// with follows them.
    pub(super) fn place_chains(
        &mut self,
        commands: &mut [(SampleTime, CommandKind)],
        chains: Vec<(SampleTime, ChainCommand)>,
        notices: &mut Notices,
    ) -> Vec<(SampleTime, EffectCommand)> {
        let mut out = Vec::with_capacity(chains.len());
        for (at, command) in chains {
            let mut fx = Effects::default();
            match command {
                ChainCommand::Release { voice, fade } => {
                    out.push((at, EffectCommand::Release { voice, fade }));
                }
                ChainCommand::Install {
                    voice,
                    chain,
                    replaces,
                } => {
                    let start = commands.iter_mut().find_map(|(_, c)| match c {
                        CommandKind::StartVoice(s) if s.voice == voice => Some(s),
                        _ => None,
                    });
                    let Some(chain) = chain else {
                        let effects = None;
                        out.push((at, EffectCommand::Replace { voice, effects }));
                        self.doc
                            .voices
                            .chain_installed(voice, Installed::Out, &mut fx);
                        continue;
                    };
                    let key: OutputKey = match &start {
                        Some(s) => self.eng.patches.slot_output(s.patch).unwrap_or(0),
                        None => self.eng.outputs.output_of(voice),
                    };
                    let admitted = (self.eng.outputs.get_mut(key))
                        .map(|o| o.mixer.admit_effects(*chain, replaces));
                    let admitted = match admitted {
                        Some(Ok(admitted)) => admitted,
                        refused => {
                            let why = refused.and_then(Result::err);
                            let why = Installed::Refused(why);
                            if (self.doc.voices).chain_installed(voice, why, &mut fx) {
                                let effects = None;
                                out.push((at, EffectCommand::Replace { voice, effects }));
                            }
                            notices.append(&mut fx.notices);
                            continue;
                        }
                    };
                    let what = Installed::In(admitted.cost(), admitted.state());
                    match start {
                        Some(s) => s.effects = Some(admitted),
                        None => {
                            let effects = Some(admitted);
                            out.push((at, EffectCommand::Replace { voice, effects }));
                        }
                    }
                    (self.doc.voices).chain_installed(voice, what, &mut fx);
                    self.settle_chain(voice, at, &mut out);
                }
                ChainCommand::Settle { voice } => self.settle_chain(voice, at, &mut out),
                ChainCommand::Set {
                    voice,
                    effect,
                    param,
                    value,
                } => {
                    let told = Some((param, value));
                    if let Some(effect) = self.doc.voices.chain_place(voice, effect, told, None) {
                        let value = openlab_audio::EffectParam {
                            effect,
                            param,
                            value,
                        };
                        set(voice, at, vec![value], &mut out);
                    }
                }
                ChainCommand::SetOn { voice, effect, on } => {
                    if let Some(effect) = self.doc.voices.chain_place(voice, effect, None, Some(on))
                    {
                        out.push((at, EffectCommand::SetOn { voice, effect, on }));
                    }
                }
            }
        }
        out
    }

    fn settle_chain(
        &mut self,
        voice: VoiceId,
        at: SampleTime,
        out: &mut Vec<(SampleTime, EffectCommand)>,
    ) {
        let (values, ticks) = self.doc.voices.chain_unsettled(voice, at);
        if !values.is_empty() {
            set(voice, at, values, out);
        }
        for (effect, on) in ticks {
            out.push((at, EffectCommand::SetOn { voice, effect, on }));
        }
    }

    /// Asks for the chains voices and primed cues need and nobody builds yet.
    pub(super) fn order_chains(&mut self) {
        let now = self.now();
        let ticket = &mut self.eng.chain_ticket;
        let orders = self.doc.voices.order_chains(now, || {
            *ticket += 1;
            *ticket
        });
        for order in orders {
            self.eng.chains.order(self.doc.id, order);
        }
    }

    pub(super) fn chain_built(&mut self, ticket: u64, chain: BuiltChain) {
        let now = self.now();
        let mut fx = Effects::default();
        self.doc.voices.chain_built(ticket, chain, now, &mut fx);
        self.follow(fx, now);
    }

    /// The values Fade cues move, on their way, and the cues that go on without the effects they
    /// waited for (each tick; see `Voices::step_effects` and `Voices::late_chains`).
    pub(super) fn step_effects(&mut self, now: SampleTime, fx: &mut Effects) {
        let floor = self.stop_floor();
        let env = Env {
            doc: self.doc.id,
            ws: self.doc.model.ws(),
            media: &self.doc.media,
            streamer: &mut self.eng.streamer,
            patches: &self.eng.patches,
            inputs: &self.eng.inputs.table,
            ids: &mut self.eng.voice_ids,
            rate: self.eng.rate,
            rates: self.eng.outputs.rates(),
            cue_outputs: self.eng.cue_outputs,
            now,
            window: self.eng.block,
            floor,
        };
        self.doc.voices.step_effects(&env, fx);
        self.doc.voices.late_chains(now, fx);
    }

    /// Tells the cue engine which cues' effects sound on after them, and which no longer do.
    pub(super) fn tails(&mut self, now: SampleTime) {
        let rendered = self.eng.rendered();
        let model = &self.doc.model;
        let news = self.doc.voices.tails(
            |run| model.engine().lets_ring(run),
            &|cue, run| model.holds_run(cue, run),
            rendered,
            self.eng.rate,
        );
        for input in news {
            self.feed(input, now);
        }
    }
}

/// Values of `voice`'s effects, in one command with those sent just before for the same sample.
fn set(
    voice: VoiceId,
    at: SampleTime,
    values: Vec<openlab_audio::EffectParam>,
    out: &mut Vec<(SampleTime, EffectCommand)>,
) {
    if let Some((
        t,
        EffectCommand::Set {
            voice: v,
            values: all,
        },
    )) = out.last_mut()
        && (*t, *v) == (at, voice)
    {
        let mut more = std::mem::take(all).into_vec();
        more.extend(values);
        *all = more.into_boxed_slice();
        return;
    }
    let values = values.into_boxed_slice();
    out.push((at, EffectCommand::Set { voice, values }));
}
