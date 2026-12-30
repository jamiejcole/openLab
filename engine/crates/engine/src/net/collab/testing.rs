// SPDX-License-Identifier: GPL-3.0-or-later

//! Small shows and the hang guard for this module's unit tests.

use std::time::Duration;

use openlab_core::{
    Cue, CueId, CueKind, CueListId, GroupMode, NetworkPatchId, PatchId, Workspace, WorkspaceId,
};
use uuid::Uuid;

/// Ends a test that hangs; nothing is timed by it. As long as `tests/common`'s: the thread
/// sanitizer's process was seen to stand still for 56 s.
const HANG: Duration = Duration::from_secs(120);
/// For a limit a test is not about.
pub(super) const LONG: Duration = Duration::from_secs(3600);

pub(super) async fn guard<F: Future>(what: &str, f: F) -> F::Output {
    match tokio::time::timeout(HANG, f).await {
        Ok(out) => out,
        Err(_) => panic!("hang: {what} took longer than {HANG:?}"),
    }
}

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
        kind: CueKind::Group {
            crossfade: Default::default(),
            mode,
            children,
        },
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
