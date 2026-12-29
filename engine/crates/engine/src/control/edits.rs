// SPDX-License-Identifier: GPL-3.0-or-later

//! After an edit to the model: the revision, the cue engine's and mixer's view of the change,
//! and a transaction whose rollback failed (an edit nobody can undo).

use openlab_core::protocol::{LogLevel, RuntimeChange, ServerMessage, WireWarning};
use openlab_core::{
    Command, CommandError, CueId, EditBy, EditCost, Editor, Footprint, Input, MAX_GUEST_EDIT,
    SampleTime, Stepped, edit_cost, model_changes, model_changes_indexed,
};

use super::DocCx;
use super::voices::{Effects, Env};

impl DocCx<'_> {
    /// Who makes `command`, and beside whom.
    pub(super) fn edit_by(&self, who: Editor, command: &Command) -> EditBy {
        EditBy {
            who,
            shared: self.eng.shared_with_editors(self.doc.id, who),
            cost: who.map_or_else(EditCost::default, |_| {
                edit_cost(command, self.doc.model.ws(), MAX_GUEST_EDIT)
            }),
        }
    }

    /// An undo or redo that could not do all its step says: somebody else has changed or removed
    /// the rest.
    pub(super) fn tell_left_out(&mut self, undo: bool, done: &Stepped) {
        let what = if undo { "undo" } else { "redo" };
        let mut told = Vec::new();
        if done.left_out > 0 {
            let some = if done.changed { "part of it" } else { "it" };
            told.push((
                format!(
                    "{what}: {some} was left out, as what it is about was changed, removed or put to use since"
                ),
                None,
            ));
        }
        for (cues, why) in [
            (
                &done.unnumbered,
                "came back without its number, which another cue has now",
            ),
            (
                &done.misplaced,
                "came back at the end of the list, as its place is gone",
            ),
        ] {
            if let Some(cue) = cues.first() {
                let label = self.cue_label(*cue);
                let more = match cues.len() - 1 {
                    0 => String::new(),
                    more => format!(" ({more} more did too)"),
                };
                told.push((format!("{what}: {label} {why}{more}"), Some(*cue)));
            }
        }
        let changes: Vec<RuntimeChange> = (told.into_iter())
            .map(|(message, cue)| RuntimeChange::Warning {
                warning: WireWarning::notice("undo_left_out", message, cue),
            })
            .collect();
        if !changes.is_empty() {
            self.observe_changes(&changes);
            self.runtime(changes);
        }
    }

    /// A command, undo or redo changed the workspace.
    pub(super) fn edited(&mut self, now: SampleTime, footprint: &Footprint) {
        // A route that went takes its guides with it, so its undo brings it back without them.
        let routes = &self.doc.model.ws().routes;
        self.doc
            .guides
            .retain(|id| routes.iter().any(|r| r.id == *id));
        // The same for a region or stage that went, and its grid.
        let stages = &self.doc.model.ws().stages;
        self.doc
            .grids
            .shown
            .retain(|id| stages.iter().any(|s| s.regions.iter().any(|r| r.id == *id)));
        self.doc
            .grids
            .light
            .retain(|id| stages.iter().any(|s| s.id == *id));
        let inputs = self.model_changed(footprint);
        self.document();
        for input in inputs {
            self.feed(input, now);
        }
        // The cue engine first carries out what is due by now and commits its window: a message
        // is handled before the block's tick, so an end it already counts as committed would
        // otherwise look still ahead, and the voice would be moved past an action the engine
        // then ends on its old end.
        self.feed(Input::Tick, now);
        self.follow_end_times(now, footprint);
        // Follow the edit at once: a deleted running cue stops now, not at the next deadline.
        self.feed(Input::Tick, now);
    }

    /// An end time edited while its cue plays is heard at once: the voices and pictures of the
    /// edited cues end at their new end, and the cue engine is told each run's new length.
    fn follow_end_times(&mut self, now: SampleTime, footprint: &Footprint) {
        if footprint.edited.is_empty() {
            return;
        }
        let mut fx = Effects::default();
        let mut rates = Vec::new();
        for &cue in &footprint.edited {
            rates.extend(self.hand_back_for_end(cue, &mut fx));
        }
        {
            let floor = self.stop_floor();
            let engine = self.doc.model.engine();
            let runs = |cue, run| engine.runs_action(cue, run);
            let mut env = Env {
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
            for &cue in &footprint.edited {
                self.doc
                    .voices
                    .follow_end_time(cue, &runs, &mut env, &mut fx);
            }
        }
        for &cue in &footprint.edited {
            self.follow_picture_end(cue, now, &mut fx);
        }
        self.ask_rates_again(&rates, &mut fx);
        self.follow(fx, now);
        self.follow_plans(now, footprint.edited.iter().copied().collect());
        self.follow_audition_ends(now, &footprint.edited.iter().copied().collect());
    }

    /// Slice markers or play counts edited while their cue plays are heard at once: each
    /// voice of `cues` that plays an older plan of them is replaced in step by one playing the
    /// new plan from where its sound is (`Voices::follow_plan`), and a Video cue's picture
    /// takes the new plan from where it is, its sound with it (`follow_picture_plan`). After
    /// the end times, so a run the edit ends already is planned from what is left of it.
    pub(super) fn follow_plans(&mut self, now: SampleTime, cues: Vec<CueId>) {
        if cues.is_empty() {
            return;
        }
        let mut fx = Effects::default();
        {
            let floor = self.stop_floor();
            let engine = self.doc.model.engine();
            let runs = |cue, run| engine.runs_action(cue, run);
            let mut env = Env {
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
            for &cue in &cues {
                self.doc.voices.follow_plan(cue, &runs, &mut env, &mut fx);
            }
        }
        // A Video cue's picture follows them, and hands its sound the plan it follows.
        for &cue in &cues {
            self.follow_picture_plan(cue, now, &mut fx);
        }
        self.follow(fx, now);
    }

    /// A refused command that is not "nothing changed": a transaction's rollback failed
    /// (`CommandError::RollbackFailed`, only a wrong inverse can cause it), so the workspace is
    /// valid but partly changed and history is cleared. It counts as an edit nobody can undo:
    /// logged as an error, revision bumped (dirty), the cue engine and catalog resynced, and
    /// every client sent the whole model, as for a model it cannot patch from a diff. Any other
    /// refusal does nothing here.
    pub(super) fn partly_changed(&mut self, now: SampleTime, error: &CommandError) {
        if !matches!(error, CommandError::RollbackFailed { .. }) {
            return;
        }
        self.log(
            LogLevel::Error,
            format!("workspace partly changed: {error}"),
        );
        // The cue engine was told by the edit's guard (`WorkspaceEdit::ended`).
        self.doc.revision += 1;
        // Not `reset`: the files are the same, so their probe results stay (a cue started
        // meanwhile must not find them pending).
        self.doc.media.sync(self.doc.model.ws());
        self.follow_picture_geometry();
        self.follow_audition_looks();
        let inputs = self.sync_workspace(false);
        self.document();
        for input in inputs {
            self.feed(input, now);
        }
        self.resend_snapshot();
        self.feed(Input::Tick, now);
    }

    /// Signals a workspace change to the clients (one `model_changed` for `footprint`'s cues)
    /// and follows it on the audio side; the cue engine was told by the edit itself
    /// (`DocModel::edit`). Returns the inputs that must follow (patch resolutions).
    /// An Arm/Disarm change (`SetArmed`) goes through here too: it is saved with the show, so it
    /// makes the document dirty (as in QLab 5), but it is not an undo step.
    pub(super) fn model_changed(&mut self, footprint: &Footprint) -> Vec<Input> {
        self.doc.revision += 1;
        // The catalog's cue index follows the edit first; the changes are read through it, at
        // the cost of the edit's cues. The walk is the fallback.
        self.doc.media.sync_cues(self.doc.model.ws(), footprint);
        self.follow_picture_geometry();
        self.follow_audition_looks();
        self.touch_fonts(
            footprint
                .added
                .iter()
                .chain(&footprint.edited)
                .chain(&footprint.moved)
                .copied(),
        );
        let (upserts, deletes) =
            model_changes_indexed(self.doc.model.ws(), footprint, self.doc.media.index())
                .unwrap_or_else(|| {
                    self.doc.model_change_walks += 1;
                    model_changes(self.doc.model.ws(), footprint)
                });
        self.eng.out.send(
            Some(self.doc.id),
            ServerMessage::ModelChanged {
                revision: self.doc.revision,
                upserts,
                deletes,
            },
        );
        self.sync_workspace(false)
    }

    /// Brings patches and primes in line with the workspace (the media catalog is followed by
    /// the caller: whole for a newly opened workspace, from the footprint for an edit). `all`
    /// reports every patch resolution (a newly opened workspace), else only changes.
    pub(super) fn sync_workspace(&mut self, all: bool) -> Vec<Input> {
        self.doc.primes_dirty = true;
        // Only on this doc's own opening and edits (undo and redo included): a device event
        // syncing every doc must not refit a mapping another doc of the same workspace id has
        // just fitted to its own count.
        self.fit_mappings_to_patches();
        let mut inputs = self.sync_patches(all);
        let now = self.now();
        self.doc.net.sync(&self.doc.model.ws().network_patches, now);
        // A workspace opening learns which MIDI devices are here (none listed yet: all are).
        if all && let Some(devices) = self.eng.midi.listed_outputs() {
            inputs.push(Input::MidiOutputs { devices });
        }
        inputs
    }

    /// Resolves the patches against the playable devices and brings the mixer's matrices up to
    /// date. Returns the
    /// `Availability` for the patches whose resolution changed (`all`: every patch).
    pub(super) fn sync_patches(&mut self, all: bool) -> Vec<Input> {
        self.map_unmapped_patches();
        // A slot belongs to one doc's patch at a time, so only this doc's voices can be on its
        // slots: its own slots in use are all that hold a retired one back.
        let busy = self.busy_slots();
        let now = self.now();
        let (cmds, changed) = self.eng.patches.sync(
            self.doc.id,
            self.doc.model.ws(),
            &self.eng.config.machine,
            &self.eng.playable,
            self.eng.system_output().as_deref(),
            &busy,
            now,
        );
        // An audition on a slot that is another's now, or no one's, is cut before that slot is
        // routed: the slots are the show's to give, as without auditions.
        let cut = self.cut_displaced_auditions(now);
        // One batch per device (split only past the queue's size), so a limit change moves
        // every patch on the same sample.
        self.eng.send_on(now, cmds);
        for (when, later) in self.eng.patches.take_later() {
            self.eng.send_on(when, later);
        }
        self.sync_output_chains(now);
        // A mapping may name a device that is not open yet.
        self.eng.outputs_dirty = true;
        // After the routing: a voice whose cue now names another patch follows it (#293).
        let moves = self.doc.voices.follow_patches(
            self.doc.id,
            self.doc.model.ws(),
            &self.eng.patches,
            self.doc.model.engine(),
            now,
        );
        if !moves.is_empty() {
            self.send_commands(moves);
        }
        self.follow_audition_patches(now);
        self.doc.warnings_dirty = true;
        let patches = if all {
            self.eng.patches.resolutions(self.doc.id)
        } else {
            changed
        };
        let mut inputs = cut;
        if !patches.is_empty() {
            inputs.push(Input::Availability {
                media: Vec::new(),
                patches,
            });
        }
        // A voice whose patch now plays on another device follows it there.
        inputs.extend(self.follow_devices(now));
        inputs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::ControlConfig;
    use crate::control::tests::{memo_show, memo_workspace, uuid_zero};
    use openlab_core::protocol::{ClientMessage, ErrorCode, LogKind, Outcome};
    use openlab_core::{Command, CueId, CueState};

    fn rollback_failed() -> CommandError {
        CommandError::RollbackFailed {
            index: 2,
            source: Box::new(CommandError::Internal),
            rollback: Box::new(CommandError::InvalidValue("inverse")),
        }
    }

    /// A transaction whose rollback failed left the workspace partly changed: that is an edit
    /// (error logged, revision, dirty, cue engine told, clients sent the whole model) that
    /// nobody can undo. The partial change is simulated by editing behind the history.
    #[test]
    fn a_failed_rollback_is_treated_as_an_edit() {
        let mut s = memo_show();
        let cue = CueId(uuid_zero());
        s.transport(openlab_core::protocol::TransportAction::Start {
            cue,
            audition: false,
        });
        assert_eq!(s.control().engine().state(cue), CueState::PreWaiting);
        let revision = s.control().revision();
        s.take_outbound();
        // What the failed transaction did before it stopped, with history cleared as core does.
        let c = s.control_mut();
        c.docs[0]
            .model
            .edit()
            .apply(Command::RemoveCue { id: cue })
            .unwrap();
        c.docs[0].history.clear();
        let now = s.now();
        s.control_mut()
            .first_cx()
            .partly_changed(now, &rollback_failed());

        let c = s.control_mut();
        assert_eq!(c.revision(), revision + 1);
        assert!(c.docs[0].revision != c.docs[0].saved_revision);
        assert!(!c.docs[0].history.of(None).can_undo() && !c.docs[0].history.of(None).can_redo());
        assert_eq!(c.engine().unsignalled_model_changes(), 0);
        assert_ne!(c.engine().state(cue), CueState::PreWaiting);
        let (entries, ..) = c.eng.log_tail(None);
        assert!(entries.iter().any(|e| e.level == LogLevel::Error
            && e.kind == LogKind::Engine
            && e.message.contains("command 2")
            && e.message.contains("partly changed")
            && e.message.contains("inverse")));
        let out = s.take_outbound();
        let snapshot = out.iter().find_map(|m| match m {
            ServerMessage::Snapshot { snapshot } => Some(snapshot),
            _ => None,
        });
        let snapshot = snapshot.expect("clients get the whole model");
        assert_eq!(snapshot.revision, revision + 1);
        assert_eq!(&snapshot.workspace, s.control().workspace());
        assert!(out.iter().any(|m| matches!(
            m,
            ServerMessage::Document { document } if document.dirty && !document.can_undo
        )));
    }

    /// Every other refusal changed nothing: no revision, no snapshot.
    #[test]
    fn a_plain_refusal_changes_nothing() {
        let mut s = memo_show();
        let revision = s.control().revision();
        s.take_outbound();
        let now = s.now();
        s.control_mut()
            .first_cx()
            .partly_changed(now, &CommandError::Internal);
        assert_eq!(s.control().revision(), revision);
        assert_eq!(
            s.control().docs[0].revision,
            s.control().docs[0].saved_revision
        );
        assert!(s.take_outbound().is_empty());
    }

    fn two_cue_show() -> crate::control::offline::OfflineShow {
        let mut ws = memo_workspace(10.0);
        let mut second = ws.cue_lists[0].cues[0].clone();
        second.id = CueId(uuid::Uuid::from_u128(1));
        ws.cue_lists[0].cues.push(second);
        let mixer = openlab_audio::MixerConfig {
            sample_rate: 8000,
            output_channels: 2,
            cue_outputs: openlab_audio::MAX_CUE_OUTPUTS,
            max_block_frames: 64,
            max_voices: 8,
            max_voice_channels: 2,
            patches: 1,
            lookahead_ms: 500,
        };
        crate::control::offline::OfflineShow::new(ws, mixer, ControlConfig::new(8000, 64)).unwrap()
    }

    fn rename_both(a: &str, b: &str) -> Command {
        let rename = |n: u128, value: &str| Command::SetCueProperty {
            id: CueId(uuid::Uuid::from_u128(n)),
            property: openlab_core::CueProperty::Name {
                value: value.into(),
            },
        };
        Command::Transaction {
            commands: vec![rename(0, a), rename(1, b)],
        }
    }

    fn send_ok(s: &mut crate::control::offline::OfflineShow, message: ClientMessage) {
        let replies = s.send(message);
        assert!(replies.iter().any(|m| matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        )));
    }

    /// The reply and the broadcasts of a request whose rollback failed: `command_refused` that
    /// says so, after the whole model.
    fn assert_partly_changed(
        s: &mut crate::control::offline::OfflineShow,
        replies: &[ServerMessage],
        before: u64,
    ) {
        let error = replies.iter().find_map(|m| match m {
            ServerMessage::Result {
                outcome: Outcome::Error(e),
                ..
            } => Some(e),
            _ => None,
        });
        let error = error.unwrap_or_else(|| panic!("a refusal: {replies:?}"));
        assert_eq!(error.code, ErrorCode::CommandRefused);
        assert!(error.message.contains("partly changed"));
        let c = s.control_mut();
        assert_eq!(c.revision(), before + 1);
        assert!(c.docs[0].revision != c.docs[0].saved_revision);
        assert!(!c.docs[0].history.of(None).can_undo() && !c.docs[0].history.of(None).can_redo());
        assert_eq!(c.engine().unsignalled_model_changes(), 0);
        let (entries, ..) = c.eng.log_tail(None);
        assert!(
            entries
                .iter()
                .any(|e| e.level == LogLevel::Error && e.message.contains("partly changed"))
        );
        let out = s.take_outbound();
        let snapshot = out.iter().find_map(|m| match m {
            ServerMessage::Snapshot { snapshot } => Some(snapshot),
            _ => None,
        });
        let snapshot = snapshot.expect("clients get the whole model");
        assert_eq!(&snapshot.workspace, s.control().workspace());
        assert!(!snapshot.document.can_undo);
    }

    #[test]
    fn a_command_whose_rollback_fails_is_an_unundoable_edit() {
        let mut s = two_cue_show();
        let before = s.control().revision();
        let syncs = s.control().engine().model_syncs();
        s.take_outbound();
        openlab_core::fault::inject(0, 1, true);
        let id = s.request_id();
        let replies = s.send(ClientMessage::Command {
            id,
            command: Box::new(rename_both("a", "b")),
            coalesce: None,
        });
        assert_partly_changed(&mut s, &replies, before);
        // The workspace's write guard told the engine (no signal by hand), in every build.
        assert!(s.control().engine().model_syncs() > syncs);
        // The first rename stayed; the second never ran.
        let names: Vec<_> = s.control().workspace().cue_lists[0]
            .cues
            .iter()
            .map(|c| c.name.clone())
            .collect();
        assert_eq!(names, ["a", ""]);
    }

    #[test]
    fn an_undo_whose_rollback_fails_is_an_unundoable_edit() {
        let mut s = two_cue_show();
        let id = s.request_id();
        send_ok(
            &mut s,
            ClientMessage::Command {
                id,
                command: Box::new(rename_both("a", "b")),
                coalesce: None,
            },
        );
        // Behind the history's back: the undo step now refuses at its second command, and its
        // rollback is wrong.
        let c = s.control_mut();
        c.docs[0]
            .model
            .edit()
            .apply(Command::RemoveCue {
                id: CueId(uuid_zero()),
            })
            .unwrap();
        let before = c.revision();
        s.take_outbound();
        openlab_core::fault::inject(0, usize::MAX, true);
        let id = s.request_id();
        let replies = s.send(ClientMessage::Undo { id });
        assert_partly_changed(&mut s, &replies, before);
    }

    #[test]
    fn a_redo_whose_rollback_fails_is_an_unundoable_edit() {
        let mut s = two_cue_show();
        let id = s.request_id();
        send_ok(
            &mut s,
            ClientMessage::Command {
                id,
                command: Box::new(rename_both("a", "b")),
                coalesce: None,
            },
        );
        let id = s.request_id();
        send_ok(&mut s, ClientMessage::Undo { id });
        let c = s.control_mut();
        c.docs[0]
            .model
            .edit()
            .apply(Command::RemoveCue {
                id: CueId(uuid::Uuid::from_u128(1)),
            })
            .unwrap();
        let before = c.revision();
        s.take_outbound();
        openlab_core::fault::inject(0, usize::MAX, true);
        let id = s.request_id();
        let replies = s.send(ClientMessage::Redo { id });
        assert_partly_changed(&mut s, &replies, before);
    }
}
