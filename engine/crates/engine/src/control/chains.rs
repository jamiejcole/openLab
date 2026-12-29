// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects of playing cues (AUD-16) between the cue engine and the mixers: chains built and
//! admitted, commands sent, what rings on told to the cue engine, and effects taken out where a
//! device's shorter blocks leave no room for them. What each voice plays through is
//! `voices/chains.rs`.

use openlab_audio::{CommandKind, EffectCommand, EffectEvent, VoiceId};
use openlab_core::{CueId, SampleTime};

use super::chain_builder::BuiltChain;
use super::devices::OutputKey;
use super::voices::{ChainCommand, Effects, Env, Installed, Voices};
use super::{Control, Doc, DocCx, Engine};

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

impl Engine {
    /// [`Self::send_effects`] for auditions' voices, in the room the mixers set aside for them.
    pub(super) fn send_audition_effects(&mut self, chains: Vec<(SampleTime, EffectCommand)>) {
        for (at, command) in chains {
            let (key, at, command) = self.outputs.route_effects(at, command);
            if let Some(output) = self.outputs.get_mut(key) {
                output.mixer.send_guest_effects(vec![(at, command)]);
            }
        }
    }
}

impl Control {
    /// What the mixers say about effects, and which voices only ring. After their other events:
    /// a voice is reported over before its tail is.
    pub(super) fn route_effect_events(&mut self) {
        self.eng.ringing.clear();
        let mut faulted: Vec<VoiceId> = Vec::new();
        let mut outputs = Vec::new();
        for (key, o) in self.eng.outputs.iter_mut().enumerate() {
            while let Some(e) = o.mixer.poll_effect_event() {
                match e {
                    EffectEvent::Faulted { voice, .. } => faulted.push(voice),
                    EffectEvent::OutputFaulted { output, .. } => outputs.push((key, output)),
                    // The list below says it, also when this is lost.
                    EffectEvent::TailEnded { .. } => {}
                }
            }
            self.eng.ringing.extend(o.mixer.ringing_voices());
        }
        for (key, output) in outputs {
            self.output_faulted(key, output);
        }
        for voice in faulted {
            let Some(mut cx) = (self.eng.voice_ids.owner(voice)).and_then(|doc| self.cx_of(doc))
            else {
                continue;
            };
            let mut fx = Effects::default();
            let audition = cx.doc.auditions.knows(voice);
            cx.doc.table(audition).chain_faulted(voice, &mut fx);
            let now = cx.now();
            cx.follow_side(audition, fx, now);
        }
    }

    /// An output that plays shorter blocks than when its cues started may have no room for the
    /// effects it has. One rule for all of them: the cues started last lose theirs, until the rest
    /// fit; then those on outputs, which every cue is heard through, the last put in first.
    /// Echoes past the budget go too, the oldest first, where those that then remain do not fit. A
    /// device opened again is looked at as it opens ([`Self::refit`]); this finds one whose blocks
    /// are not as long as it said.
    pub(super) fn fit_effects(&mut self) {
        for key in 0..self.eng.outputs.len() {
            // The auditions have what the show leaves free: they go dry before it goes late.
            for audition in [false, true] {
                self.fit_effects_on(key, audition, false);
            }
        }
    }

    /// `at_once`: the size of its blocks is known to have changed.
    pub(super) fn fit_effects_on(&mut self, key: OutputKey, audition: bool, at_once: bool) {
        let Some(output) = self.eng.outputs.get(key) else {
            return;
        };
        let (budget, held) = match audition {
            false => (output.mixer.effects_budget(), output.mixer.effects_cost()),
            true => (
                output.mixer.guest_effects_budget(),
                output.mixer.guest_effects_cost(),
            ),
        };
        if held <= budget {
            for tails in [false, true] {
                self.eng.over_budget.remove(&(key, audition, tails));
            }
            return;
        }
        let rendered = output.mixer.samples_rendered();
        let mut playing: Vec<(VoiceId, u64)> = (self.docs.iter())
            .flat_map(|d| match audition {
                false => d.voices.chain_costs(),
                true => d.auditions.chain_costs(),
            })
            .filter(|(voice, _)| self.eng.outputs.output_of(*voice) == key)
            .collect();
        let outputs = if audition {
            0
        } else {
            self.eng.output_chains.cost(key)
        };
        let mut cost: u64 = playing.iter().map(|(_, c)| c).sum::<u64>() + outputs;
        // The show needs the room: no matter of one short callback.
        let shows = output.mixer.effects_playing();
        let needed = audition && shows.saturating_add(cost) > output.mixer.effects_budget();
        // Only what rings is past it: counted apart, as its looks say nothing of what plays.
        let tails = cost <= budget;
        self.eng.over_budget.remove(&(key, audition, !tails));
        // An audition's echoes give way to auditions alone, not to a show that needs the room.
        if tails && audition && !at_once {
            return;
        }
        let side = (key, audition, tails);
        let (looks, last) = self.eng.over_budget.entry(side).or_insert((0, rendered));
        if *last != rendered {
            (*looks, *last) = (*looks + 1, rendered);
        }
        if *looks < LOOKS && !needed && !at_once {
            return;
        }
        self.eng.over_budget.remove(&side);
        playing.sort_unstable_by_key(|(voice, _)| voice.0);
        while cost > budget {
            let Some((voice, takes)) = playing.pop() else {
                break;
            };
            cost -= takes;
            self.shed(voice);
        }
        if cost > budget {
            self.shed_outputs(key, budget);
        }
        // After what was just taken out, in the same mixer: what rings may fit then.
        if let Some(output) = self.eng.outputs.get_mut(key) {
            output.mixer.fit_tails(audition);
        }
    }

    fn shed(&mut self, voice: VoiceId) {
        let owner = self.eng.voice_ids.owner(voice);
        let Some(mut cx) = owner.and_then(|doc| self.cx_of(doc)) else {
            return;
        };
        let now = cx.now();
        let mut fx = Effects::default();
        let audition = cx.doc.auditions.knows(voice);
        cx.doc.table(audition).shed_chain(voice, now, &mut fx);
        cx.follow_side(audition, fx, now);
    }
}

impl Doc {
    /// The voices of the show, or of the auditions.
    fn table(&mut self, audition: bool) -> &mut Voices {
        if audition {
            &mut self.auditions
        } else {
            &mut self.voices
        }
    }
}

impl DocCx<'_> {
    /// `chains` as the mixers take them, in their order: a chain is admitted by the mixer its
    /// voice plays in, and goes with the voice's start if that is among `commands`; one there is
    /// no room for is dropped, which `notices` say. What the chains that go in were not built
    /// with follows them. `audition`: they are of the auditions' voices, with room of their own.
    pub(super) fn place_chains(
        &mut self,
        audition: bool,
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
                        (self.doc.table(audition)).chain_installed(voice, Installed::Out, &mut fx);
                        continue;
                    };
                    let key: OutputKey = match &start {
                        Some(s) => self.eng.patches.slot_output(s.patch).unwrap_or(0),
                        None => self.eng.outputs.output_of(voice),
                    };
                    let admitted = (self.eng.outputs.get_mut(key)).map(|o| match audition {
                        false => o.mixer.admit_effects(*chain, replaces),
                        true => o.mixer.admit_guest_effects(*chain, replaces),
                    });
                    let admitted = match admitted {
                        Some(Ok(admitted)) => admitted,
                        refused => {
                            let why = refused.and_then(Result::err);
                            let why = Installed::Refused(why);
                            if (self.doc.table(audition)).chain_installed(voice, why, &mut fx) {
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
                    (self.doc.table(audition)).chain_installed(voice, what, &mut fx);
                    self.settle_chain(audition, voice, at, &mut out);
                }
                ChainCommand::Settle { voice } => self.settle_chain(audition, voice, at, &mut out),
                ChainCommand::Set {
                    voice,
                    effect,
                    param,
                    value,
                } => {
                    let told = Some((param, value));
                    if let Some(effect) = self
                        .doc
                        .table(audition)
                        .chain_place(voice, effect, told, None)
                    {
                        let value = openlab_audio::EffectParam {
                            effect,
                            param,
                            value,
                        };
                        set(voice, at, vec![value], &mut out);
                    }
                }
                ChainCommand::SetOn { voice, effect, on } => {
                    if let Some(effect) =
                        self.doc
                            .table(audition)
                            .chain_place(voice, effect, None, Some(on))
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
        audition: bool,
        voice: VoiceId,
        at: SampleTime,
        out: &mut Vec<(SampleTime, EffectCommand)>,
    ) {
        let (values, ticks) = self.doc.table(audition).chain_unsettled(voice, at);
        if !values.is_empty() {
            set(voice, at, values, out);
        }
        for (effect, on) in ticks {
            out.push((at, EffectCommand::SetOn { voice, effect, on }));
        }
    }

    /// Asks for the chains voices and primed cues need and nobody builds yet.
    pub(super) fn order_chains(&mut self, audition: bool) {
        let now = self.now();
        let ticket = &mut self.eng.chain_ticket;
        let orders = self.doc.table(audition).order_chains(now, || {
            *ticket += 1;
            *ticket
        });
        for order in orders {
            self.eng.chains.order(self.doc.id, order);
        }
    }

    pub(super) fn chain_built(&mut self, ticket: u64, chain: BuiltChain) {
        let Some(chain) = self.output_chain_built(ticket, chain) else {
            return;
        };
        let now = self.now();
        let mut fx = Effects::default();
        let audition = self.doc.auditions.waits_for_chain(ticket);
        (self.doc.table(audition)).chain_built(ticket, chain, now, &mut fx);
        self.follow_side(audition, fx, now);
    }

    /// [`Self::follow`] for what one side's voices did.
    fn follow_side(&mut self, audition: bool, fx: Effects, now: SampleTime) {
        match audition {
            false => self.follow(fx, now),
            true => self.follow_auditions(fx, now),
        }
    }

    /// The values Fade cues move, on their way, and the cues that go on without the effects they
    /// waited for (each tick; see `Voices::step_effects` and `Voices::late_chains`).
    pub(super) fn step_effects(&mut self, now: SampleTime, fx: &mut Effects) {
        let floor = self.stop_floor();
        let env = Env {
            doc: self.doc.id,
            ws: self.doc.model.ws(),
            engine: self.doc.model.engine(),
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
        let mut news = Vec::new();
        for voices in [&mut self.doc.voices, &mut self.doc.auditions] {
            news.extend(voices.tails(
                |run| model.engine().lets_ring(run),
                &|cue, run| model.holds_run(cue, run),
                rendered,
                self.eng.rate,
            ));
        }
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
