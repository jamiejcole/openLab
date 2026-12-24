// SPDX-License-Identifier: GPL-3.0-or-later

//! The workspace's volume limits (PB-11) applied to the levels it holds. A level set by any
//! command is put within the limits first (QLab 5 limits levels set by fades, scripts and OSC
//! as well as by the faders); changing a limit puts the levels already there within it, as the
//! commands [`Workspace::limit_clamps`] returns, so each is one undoable edit and each reaches
//! clients as an ordinary change of that cue or patch. A file's levels are put within them on
//! load (`validate.rs`), so the model always holds levels within the limits, except a Fade
//! re-aimed from a Group or a cue list, whose values were changes in dB; the cue engine ends that within them.

use std::collections::HashSet;

use crate::command::{Command, CueProperty};
use crate::command_model::PatchProperty;
use crate::cue::{Cue, CueKind, LevelLimits};
use crate::model::{CueId, CueList, DeviceOutputLevel, Target, Workspace};
use crate::tree::{descendants, walk_mut};

/// Whether a Fade aimed at `target` holds levels; aimed at one of `groups` ([`relative_targets`]) it
/// holds changes in dB.
pub(crate) fn fade_holds_levels(target: Option<CueId>, groups: &HashSet<CueId>) -> bool {
    target.is_none_or(|t| !groups.contains(&t))
}

/// The ids of all a Fade fades relatively (`Target::holds_cues`): every list, and every Group in
/// them or among `new` cues, at any depth.
pub(crate) fn relative_targets(lists: &[CueList], new: &[Cue]) -> HashSet<CueId> {
    let mut out: HashSet<CueId> = lists.iter().map(|l| l.id.as_target()).collect();
    let cues = lists.iter().flat_map(|l| descendants(&l.cues));
    for cue in cues.chain(descendants(new)) {
        // A cue comes before a list of the same id.
        if Target::Cue(cue).holds_cues() {
            out.insert(cue.id);
        } else {
            out.remove(&cue.id);
        }
    }
    out
}

impl Workspace {
    /// Whether `kind` holds levels the limits apply to. A Fade aimed at a Group or a
    /// list holds changes in dB, which the limits do not apply to (the cue engine limits what the group ends at).
    fn limits_apply_to_fades(&self, kind: &CueKind) -> bool {
        let CueKind::Fade { target, .. } = kind else {
            return true;
        };
        !target
            .and_then(|id| self.target(id))
            .is_some_and(Target::holds_cues)
    }

    /// Puts the levels of `kind`, a new value for a cue of this workspace, within its limits.
    pub(crate) fn clamp_kind(&self, kind: &mut CueKind) {
        let fades = self.limits_apply_to_fades(kind);
        kind.clamp_levels(self.settings.limits(), fades);
        normalize_timecode(kind);
    }

    /// Puts the levels of cues about to be added within the limits. A Fade may be aimed at a Group
    /// of the workspace or among the new cues.
    pub(crate) fn clamp_new_cues(&self, cues: &mut [Cue]) {
        // Only a Fade aimed at a cue asks which cues are Groups, so adding other cues reads none
        // of the show (a drop of many files adds them one by one).
        let mut groups = HashSet::new();
        if descendants(cues).any(|c| {
            matches!(
                c.kind,
                CueKind::Fade {
                    target: Some(_),
                    ..
                }
            )
        }) {
            groups = relative_targets(&self.cue_lists, cues);
        }
        let limits = self.settings.limits();
        walk_mut(cues, &mut |cue| {
            let fades = match &cue.kind {
                CueKind::Fade { target, .. } => fade_holds_levels(*target, &groups),
                _ => true,
            };
            cue.kind.clamp_levels(limits, fades);
            normalize_timecode(&mut cue.kind);
        });
    }

    /// The commands that put every level of the workspace within `limits`: Audio cues and Fade
    /// cues aimed at something other than a Group or a list, and the patches' masters, outputs,
    /// crosspoints and device outputs.
    pub fn limit_clamps(&self, limits: LevelLimits) -> Vec<Command> {
        let mut out = Vec::new();
        for patch in &self.patches {
            let id = patch.id;
            if limits.limit(patch.master_db) != patch.master_db {
                out.push(Command::SetPatchProperty {
                    id,
                    property: PatchProperty::MasterDb {
                        value: limits.limit(patch.master_db),
                    },
                });
            }
            for (output, o) in patch.outputs.iter().enumerate() {
                if limits.limit(o.level_db) != o.level_db {
                    out.push(Command::SetPatchProperty {
                        id,
                        property: PatchProperty::OutputLevel {
                            output,
                            value: limits.limit(o.level_db),
                        },
                    });
                }
            }
            // Each list as one command, however many of its entries move: a dense matrix is
            // 8,192 crosspoints, and one command per cell would cost a patch check each.
            let mut crosspoints = patch.crosspoints.clone();
            crosspoints
                .iter_mut()
                .for_each(|c| c.db = limits.limit(c.db));
            if crosspoints != patch.crosspoints {
                out.push(Command::SetPatchProperty {
                    id,
                    property: PatchProperty::Crosspoints { value: crosspoints },
                });
            }
            // A device output the limit puts back at 0 dB, unmuted, leaves the list, as an edit
            // to it does.
            let device_outputs: Vec<_> = patch
                .device_outputs
                .iter()
                .filter_map(|d| {
                    let level_db = limits.limit(d.level_db);
                    let moved = DeviceOutputLevel {
                        level_db,
                        ..d.clone()
                    };
                    (level_db == d.level_db || !moved.is_default()).then_some(moved)
                })
                .collect();
            if device_outputs != patch.device_outputs {
                out.push(Command::SetPatchProperty {
                    id,
                    property: PatchProperty::DeviceOutputs {
                        value: device_outputs,
                    },
                });
            }
        }
        for (kind, template) in &self.settings.cue_templates {
            let mut cue = template.clone();
            if cue
                .kind
                .clamp_levels(limits, self.limits_apply_to_fades(&cue.kind))
            {
                out.push(Command::SetCueTemplate {
                    kind: kind.clone(),
                    template: Some(Box::new(cue)),
                });
            }
        }
        for cue in self.cues() {
            // Not a clone of every group (and its subtree).
            if !matches!(
                cue.kind,
                CueKind::Audio { .. }
                    | CueKind::Mic { .. }
                    | CueKind::Video { .. }
                    | CueKind::Fade { .. }
            ) {
                continue;
            }
            let mut kind = cue.kind.clone();
            if kind.clamp_levels(limits, self.limits_apply_to_fades(&kind)) {
                out.push(Command::SetCueProperty {
                    id: cue.id,
                    property: CueProperty::Kind { value: kind },
                });
            }
        }
        out
    }
}

/// A Timecode cue keeps its frame indices across a rate change, within the new rate's day; an
/// end at its start is stored as none. An end before the start is still refused.
fn normalize_timecode(kind: &mut CueKind) {
    if let CueKind::Timecode {
        rate,
        start_frame,
        end_frame,
        ..
    } = kind
    {
        crate::timecode::normalize_frames(*rate, start_frame, end_frame);
    }
}
