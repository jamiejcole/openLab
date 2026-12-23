// SPDX-License-Identifier: GPL-3.0-or-later

//! Small shows for this module's unit tests.

use openlab_core::{
    Cue, CueId, CueKind, CueListId, GroupMode, NetworkPatchId, PatchId, Workspace, WorkspaceId,
};
use uuid::Uuid;

pub(super) fn id(n: u128) -> CueId {
    CueId(Uuid::from_u128(n))
}

pub(super) fn list() -> CueListId {
    CueListId(Uuid::from_u128(900))
}

pub(super) fn memo(n: u128) -> Cue {
    Cue {
        id: id(n),
        number: Some(n.to_string()),
        name: format!("cue {n}"),
        notes: String::new(),
        notes_runs: Vec::new(),
        color: openlab_core::CueColor::None,
        second_color: openlab_core::CueColor::None,
        flagged: false,
        armed: true,
        auto_load: false,
        skip_if_disarmed: false,
        pre_wait: 0.0,
        post_wait: 0.0,
        continue_mode: openlab_core::ContinueMode::DoNotContinue,
        triggers: openlab_core::Triggers {
            midi: Default::default(),
            hotkey: None,
            hotkey_enabled: true,
            wall_clock: Default::default(),
            timecode: Default::default(),
        },
        second_trigger: openlab_core::SecondTrigger::Nothing,
        second_trigger_on_release: false,
        fade_and_stop_others: Default::default(),
        duck_others: Default::default(),
        cart_position: None,
        kind: CueKind::Memo,
    }
}

pub(super) fn group(n: u128, children: Vec<Cue>) -> Cue {
    let mode = GroupMode::Timeline;
    Cue {
        kind: CueKind::Group { mode, children },
        ..memo(n)
    }
}

pub(super) fn show(cues: Vec<Cue>) -> Workspace {
    let n = Uuid::from_u128;
    let mut show = Workspace::new_empty(
        WorkspaceId(n(901)),
        list(),
        PatchId(n(902)),
        NetworkPatchId(n(903)),
    );
    show.cue_lists[0].cues = cues;
    show
}
