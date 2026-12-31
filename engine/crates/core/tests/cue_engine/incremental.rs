// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The incremental static-problem bookkeeping: an engine told only an edit's footprint
//! (`model_changed_cues`) behaves exactly like one that rebuilds everything (`model_changed`),
//! at a cost that follows the edit. The random-sequence version of this is
//! `commands_prop::incremental_problems_equal_a_full_rebuild`; these are the named cases,
//! above all the dependencies between cues (a problem on one cue caused by an edit to another).

use crate::common::*;
use crate::heap::allocated;
use openlab_core::protocol::CueShownTimes;
use openlab_core::*;
use proptest::prelude::*;
use std::collections::BTreeMap;

fn sound(n: u128, file: &str) -> Cue {
    let mut c = cue(n, audio());
    if let CueKind::Audio { media, .. } = &mut c.kind {
        *media = Some(MediaRef::new(file));
    }
    c
}

/// Two engines on one workspace: `inc` is told footprints, `full` rebuilds everything. Every
/// call is checked to give both the same actions and `inc` to equal a from-scratch rebuild.
struct Twin {
    ws: Workspace,
    history: History,
    inc: CueEngine,
    full: CueEngine,
    now: SampleTime,
    /// The shown lengths as a client holds them, from the changes alone.
    shown: BTreeMap<CueId, CueShownTimes>,
}

impl Twin {
    fn new(cues: Vec<Cue>) -> Self {
        let config = EngineConfig::new(RATE, 0, 1).unwrap();
        let mut twin = Self {
            ws: workspace(cues),
            history: History::new(),
            inc: CueEngine::new(config),
            full: CueEngine::new(config),
            now: 0,
            shown: BTreeMap::new(),
        };
        twin.input(Input::Tick);
        twin
    }

    fn input(&mut self, input: Input) -> Vec<Action> {
        self.now += 10;
        let a = self.inc.handle(&self.ws, input.clone(), self.now);
        let b = self.full.handle(&self.ws, input, self.now);
        assert_eq!(a, b, "the same actions as a full rebuild");
        assert_eq!(self.inc.unsignalled_model_changes(), 0);
        self.inc.verify_problem_cache(&self.ws).unwrap();
        for times in self.inc.take_shown_times(&self.ws) {
            if times.length.is_none() && times.post_wait.is_none() {
                self.shown.remove(&times.cue);
            } else {
                self.shown.insert(times.cue, times);
            }
        }
        let kept = self.inc.shown_times();
        assert_eq!(self.shown.values().cloned().collect::<Vec<_>>(), kept);
        let afresh = self.inc.shown_times_afresh(&self.ws);
        assert_eq!(kept, afresh, "as worked out from nothing");
        assert_eq!(self.inc.broken_cues(), self.full.broken_cues());
        for list in &self.ws.cue_lists {
            assert_eq!(self.inc.playhead(list.id), self.full.playhead(list.id));
        }
        a
    }

    /// `input` at sample `at` (not before the last call).
    fn at(&mut self, at: SampleTime, input: Input) -> Vec<Action> {
        self.now = at.max(self.now + 10) - 10;
        self.input(input)
    }

    fn signal(&mut self, footprint: &Footprint) -> Vec<Action> {
        self.inc.model_changed_cues(footprint);
        self.full.model_changed();
        self.input(Input::Tick)
    }

    fn edit(&mut self, command: Command) -> Vec<Action> {
        let footprint = command.footprint();
        self.history.execute(&mut self.ws, command).unwrap();
        self.signal(&footprint)
    }

    /// An edit signalled without a call: the next one adds its footprint to this one's.
    fn edit_uncalled(&mut self, command: Command) {
        let footprint = command.footprint();
        self.history.execute(&mut self.ws, command).unwrap();
        self.inc.model_changed_cues(&footprint);
        self.full.model_changed();
    }

    fn playhead(&self) -> Option<CueId> {
        self.inc.playhead(list_id(1))
    }

    fn undo(&mut self) -> Vec<Action> {
        let footprint = self.history.peek_undo().unwrap().footprint();
        assert!(self.history.undo(&mut self.ws).unwrap());
        self.signal(&footprint)
    }

    fn problems(&self, n: u128) -> Vec<CueProblem> {
        self.inc.problems(id(n)).to_vec()
    }
}

fn set(n: u128, property: CueProperty) -> Command {
    Command::SetCueProperty {
        id: id(n),
        property,
    }
}

fn problem_cues(actions: &[Action]) -> Vec<CueId> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::ProblemsChanged { cue, .. } => Some(*cue),
            _ => None,
        })
        .collect()
}

#[test]
fn editing_a_target_refreshes_the_cue_that_points_at_it() {
    // Cue 1 fades cue 2; cue 3 stops cue 2. Neither is in any edit's footprint below.
    let stop = CueKind::Stop {
        target: Some(id(2)),
    };
    let mut twin = Twin::new(vec![
        cue(1, fade(2)),
        sound(2, "media/a.wav"),
        cue(3, stop),
        cue(4, CueKind::Memo),
    ]);
    assert!(twin.problems(1).is_empty());

    // The target becomes a memo: a fade cannot target it, a stop can.
    let actions = twin.edit(set(
        2,
        CueProperty::Kind {
            value: CueKind::Memo,
        },
    ));
    assert_eq!(
        twin.problems(1),
        vec![CueProblem::TargetWrongKind { target: id(2) }]
    );
    assert!(twin.problems(3).is_empty());
    assert_eq!(problem_cues(&actions), vec![id(1)]);

    // The target goes away: both now point at nothing.
    let actions = twin.edit(Command::RemoveCue { id: id(2) });
    assert_eq!(
        twin.problems(1),
        vec![CueProblem::TargetMissing { target: id(2) }]
    );
    assert_eq!(
        twin.problems(3),
        vec![CueProblem::TargetMissing { target: id(2) }]
    );
    assert_eq!(problem_cues(&actions), vec![id(1), id(3)]);

    // Undo puts it back (as the memo): the stop is fine again, the fade still is not.
    twin.undo();
    assert!(twin.problems(3).is_empty());
    assert_eq!(
        twin.problems(1),
        vec![CueProblem::TargetWrongKind { target: id(2) }]
    );
    // And back to audio.
    twin.undo();
    assert!(twin.problems(1).is_empty());
    assert!(twin.problems(3).is_empty());

    // A cue added with the id a broken cue points at repairs it.
    let mut twin = Twin::new(vec![cue(1, fade(9)), cue(4, CueKind::Memo)]);
    assert_eq!(
        twin.problems(1),
        vec![CueProblem::TargetMissing { target: id(9) }]
    );
    twin.edit(Command::AddCue {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 1,
        },
        cue: sound(9, "media/a.wav"),
        auto_number: false,
    });
    assert!(twin.problems(1).is_empty());
}

#[test]
fn a_group_gone_or_added_refreshes_the_cues_that_target_its_descendants() {
    // The descendants are not in the footprint (a group's footprint names the group only).
    let inner = sound(12, "media/a.wav");
    let group = cue(10, group(vec![cue(11, CueKind::Memo), inner]));
    let mut twin = Twin::new(vec![cue(1, fade(12)), group]);
    assert!(twin.problems(1).is_empty());
    twin.edit(Command::RemoveCue { id: id(10) });
    assert_eq!(
        twin.problems(1),
        vec![CueProblem::TargetMissing { target: id(12) }]
    );
    twin.undo();
    assert!(twin.problems(1).is_empty());
}

#[test]
fn a_move_refreshes_nothing_but_keeps_the_groups_warnings_right() {
    // Cue 12 is broken (media missing) and in group 10; group 20 is empty.
    let mut twin = Twin::new(vec![
        cue(
            10,
            group(vec![cue(11, CueKind::Memo), sound(12, "media/x.wav")]),
        ),
        cue(20, group(vec![cue(21, CueKind::Memo)])),
        cue(
            30,
            group(vec![cue(31, group(vec![cue(32, CueKind::Memo)]))]),
        ),
    ]);
    twin.input(Input::MediaStatus {
        media: MediaRef::new("media/x.wav"),
        status: MediaStatus::Missing,
    });
    assert!(twin.inc.has_broken_descendant(id(10)));
    assert!(!twin.inc.has_broken_descendant(id(20)));

    let to = |parent, index| Position {
        list: list_id(1),
        parent,
        index,
    };
    // Into the other group: the warning moves with it.
    let actions = twin.edit(Command::ReparentCue {
        id: id(12),
        to: to(Some(id(20)), 0),
    });
    assert!(!twin.inc.has_broken_descendant(id(10)));
    assert!(twin.inc.has_broken_descendant(id(20)));
    assert!(actions.contains(&Action::GroupWarningChanged {
        group: id(10),
        warning: false
    }));
    assert!(actions.contains(&Action::GroupWarningChanged {
        group: id(20),
        warning: true
    }));
    // The group holding the broken cue moves into a nested one: every group above warns.
    twin.edit(Command::ReparentCue {
        id: id(20),
        to: to(Some(id(31)), 0),
    });
    assert!(twin.inc.has_broken_descendant(id(30)));
    assert!(twin.inc.has_broken_descendant(id(31)));
    assert!(twin.inc.has_broken_descendant(id(20)));
    // Removing the outer group takes the warnings with it, once.
    let actions = twin.edit(Command::RemoveCue { id: id(30) });
    for group in [30, 31, 20] {
        assert!(!twin.inc.has_broken_descendant(id(group)));
        assert!(actions.contains(&Action::GroupWarningChanged {
            group: id(group),
            warning: false
        }));
    }
    // And undoing it brings them all back.
    twin.undo();
    for group in [30, 31, 20] {
        assert!(twin.inc.has_broken_descendant(id(group)));
    }
}

#[test]
fn a_transaction_that_adds_edits_moves_and_removes_is_followed() {
    let mut twin = Twin::new(vec![
        cue(1, fade(2)),
        cue(2, group(vec![sound(3, "media/a.wav")])),
        cue(4, CueKind::Memo),
    ]);
    let at = |parent, index| Position {
        list: list_id(1),
        parent,
        index,
    };
    twin.edit(Command::Transaction {
        commands: vec![
            Command::AddCue {
                at: at(None, 0),
                cue: cue(5, group(vec![])),
                auto_number: false,
            },
            Command::ReparentCue {
                id: id(3),
                to: at(Some(id(5)), 0),
            },
            // The fade's target group is now empty and then removed.
            Command::RemoveCue { id: id(2) },
            Command::AddCue {
                at: at(Some(id(5)), 1),
                cue: sound(6, "media/missing.wav"),
                auto_number: false,
            },
            set(
                6,
                CueProperty::Name {
                    value: "six".into(),
                },
            ),
        ],
    });
    assert_eq!(
        twin.problems(1),
        vec![CueProblem::TargetMissing { target: id(2) }]
    );
    twin.input(Input::MediaStatus {
        media: MediaRef::new("media/missing.wav"),
        status: MediaStatus::Missing,
    });
    assert!(twin.inc.has_broken_descendant(id(5)));
    twin.undo();
    assert!(twin.problems(1).is_empty());
    assert!(!twin.inc.has_broken_descendant(id(5)));
}

fn broken_ids(twin: &Twin) -> Vec<CueId> {
    twin.inc
        .broken_cues()
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

#[test]
fn a_group_removed_and_added_again_under_its_id_is_followed_with_its_new_children() {
    // Group 10 { fade 11 without a target }, memo 1.
    let mut twin = Twin::new(vec![
        cue(10, group(vec![cue(11, fade(99))])),
        cue(1, CueKind::Memo),
    ]);
    assert_eq!(broken_ids(&twin), vec![id(11)]);
    let at = Position {
        list: list_id(1),
        parent: None,
        index: 0,
    };
    twin.edit(Command::Transaction {
        commands: vec![
            Command::RemoveCue { id: id(10) },
            Command::AddCue {
                at: at.clone(),
                cue: cue(10, group(vec![cue(12, fade(98))])),
                auto_number: false,
            },
        ],
    });
    // The old child is no longer broken, the new one is.
    assert_eq!(broken_ids(&twin), vec![id(12)]);
    // Undo puts the old group back: the same shape again.
    twin.undo();
    assert_eq!(broken_ids(&twin), vec![id(11)]);
    // The group becomes a plain cue under the same id: its child is gone with it.
    twin.edit(Command::Transaction {
        commands: vec![
            Command::RemoveCue { id: id(10) },
            Command::AddCue {
                at,
                cue: cue(10, CueKind::Memo),
                auto_number: false,
            },
        ],
    });
    assert!(broken_ids(&twin).is_empty());
}

fn readd(twin: &mut Twin, new: Cue) {
    twin.edit(Command::Transaction {
        commands: vec![
            Command::RemoveCue { id: new.id },
            Command::AddCue {
                at: Position {
                    list: list_id(1),
                    parent: None,
                    index: 0,
                },
                cue: new,
                auto_number: false,
            },
        ],
    });
}

#[test]
fn a_re_added_group_with_a_nested_group_is_new_all_the_way_down() {
    // Group 10 { group 11 { fade 12 without a target } }; the same ids come back with a
    // different fade below.
    let mut twin = Twin::new(vec![
        cue(10, group(vec![cue(11, group(vec![cue(12, fade(99))]))])),
        cue(1, CueKind::Memo),
    ]);
    assert_eq!(broken_ids(&twin), vec![id(12)]);
    readd(
        &mut twin,
        cue(10, group(vec![cue(11, group(vec![cue(13, fade(98))]))])),
    );
    assert_eq!(broken_ids(&twin), vec![id(13)]);
    twin.undo();
    assert_eq!(broken_ids(&twin), vec![id(12)]);
}

#[test]
fn a_re_added_group_whose_child_keeps_its_id_but_not_its_content_is_followed() {
    // Fade 11 targets audio cue 1; the group comes back with fade 11 aimed at a missing cue.
    let mut twin = Twin::new(vec![
        cue(10, group(vec![cue(11, fade(1))])),
        sound(1, "media/a.wav"),
    ]);
    assert!(broken_ids(&twin).is_empty());
    readd(&mut twin, cue(10, group(vec![cue(11, fade(98))])));
    assert_eq!(broken_ids(&twin), vec![id(11)]);
    assert_eq!(
        twin.problems(11),
        vec![CueProblem::TargetMissing { target: id(98) }]
    );
    twin.undo();
    assert!(broken_ids(&twin).is_empty());
}

/// Group 10 { group 11 { fade 12 aimed at a missing cue } }, broken; then group 10 comes back
/// with a memo under id 12 instead.
fn readd_with_a_fixed_child() -> (Twin, Command) {
    let twin = Twin::new(vec![
        cue(10, group(vec![cue(11, group(vec![cue(12, fade(98))]))])),
        cue(1, CueKind::Memo),
    ]);
    assert_eq!(broken_ids(&twin), vec![id(12)]);
    let readd = Command::Transaction {
        commands: vec![
            Command::RemoveCue { id: id(10) },
            Command::AddCue {
                at: Position {
                    list: list_id(1),
                    parent: None,
                    index: 0,
                },
                cue: cue(
                    10,
                    group(vec![cue(11, group(vec![cue(12, CueKind::Memo)]))]),
                ),
                auto_number: false,
            },
        ],
    };
    (twin, readd)
}

fn move_11_to_the_top() -> Command {
    Command::ReparentCue {
        id: id(11),
        to: Position {
            list: list_id(1),
            parent: None,
            index: 0,
        },
    }
}

#[test]
fn a_cue_moved_out_of_a_re_added_group_before_the_call_keeps_its_new_content() {
    // The shrunk case of the visits property: an undo re-adds a group and the next edit moves
    // part of it out before the engine is called, so the re-added subtree no longer holds it.
    let (mut twin, readd) = readd_with_a_fixed_child();
    twin.edit_uncalled(readd);
    twin.edit_uncalled(move_11_to_the_top());
    twin.input(Input::Tick);
    assert!(broken_ids(&twin).is_empty());
    assert!(twin.problems(12).is_empty());
}

#[test]
fn a_cue_moved_out_of_a_re_added_group_in_one_transaction_keeps_its_new_content() {
    let (mut twin, readd) = readd_with_a_fixed_child();
    let Command::Transaction { mut commands } = readd else {
        panic!("a transaction")
    };
    commands.push(move_11_to_the_top());
    twin.edit(Command::Transaction { commands });
    assert!(broken_ids(&twin).is_empty());
}

#[test]
fn an_edit_costs_what_it_touched() {
    // 2,000 audio cues, and a fade on cue 1,500.
    let mut cues: Vec<Cue> = (0..2000)
        .map(|i| sound(100 + i, &format!("media/f{i}.wav")))
        .collect();
    cues.push(cue(5000, fade(1500)));
    let mut twin = Twin::new(cues);
    let passes = (twin.inc.whole_show_passes(), twin.full.whole_show_passes());
    // A playhead on a cue the edits below move.
    twin.input(Input::SetPlayhead {
        list: list_id(1),
        cue: Some(id(300)),
    });
    let checks = |twin: &Twin| twin.inc.problem_checks();
    let at = |index| Position {
        list: list_id(1),
        parent: None,
        index,
    };

    let before = checks(&twin);
    twin.edit(set(150, CueProperty::Name { value: "a".into() }));
    assert_eq!(checks(&twin), before + 1, "a rename: that cue");

    let before = checks(&twin);
    twin.edit(Command::BatchSet {
        ids: vec![id(200), id(201), id(202)],
        property: CueProperty::Notes {
            value: "n".into(),
            runs: Vec::new(),
        },
    });
    assert_eq!(checks(&twin), before + 3, "a batch of three: those");

    let before = checks(&twin);
    twin.edit(set(1500, CueProperty::Name { value: "t".into() }));
    assert_eq!(checks(&twin), before + 2, "a target: it and the fade on it");

    let before = checks(&twin);
    twin.edit(Command::MoveCue {
        id: id(300),
        index: 1000,
    });
    assert_eq!(checks(&twin), before + 1, "a move: that cue");

    let before = checks(&twin);
    twin.edit(Command::AddCue {
        at: at(10),
        cue: sound(9000, "media/new.wav"),
        auto_number: false,
    });
    assert_eq!(checks(&twin), before + 1, "an add: the new cue");

    let before = checks(&twin);
    twin.edit(Command::RemoveCue { id: id(400) });
    assert_eq!(checks(&twin), before + 1, "a removal: the removed cue");

    let before = checks(&twin);
    twin.edit(Command::RemoveCue { id: id(1500) });
    assert_eq!(
        checks(&twin),
        before + 2,
        "a removed target: it and the fade"
    );
    assert_eq!(
        twin.problems(5000),
        vec![CueProblem::TargetMissing { target: id(1500) }]
    );
    assert_eq!(twin.inc.model_syncs(), twin.full.model_syncs());
    // The playhead and the cues present were followed without
    // walking the show (the full rebuild walks it on every edit).
    // (300 was moved to after 1,100.)
    twin.edit(Command::RemoveCue { id: id(300) });
    assert_eq!(twin.playhead(), Some(id(1101)));
    assert_eq!(twin.inc.whole_show_passes(), passes.0);
    assert!(twin.full.whole_show_passes() >= passes.1 + 9);
}

// ----- playheads and group visits followed from footprints -----

use ContinueMode::{AutoContinue as AC, AutoFollow as AF};

fn timed(mut c: Cue, mode: ContinueMode) -> Cue {
    c.continue_mode = mode;
    c
}

fn grp(n: u128, mode: GroupMode, children: Vec<Cue>) -> Cue {
    cue(
        n,
        CueKind::Group {
            crossfade: Default::default(),
            mode,
            children,
        },
    )
}

fn at(parent: Option<u128>, index: usize) -> Position {
    Position {
        list: list_id(1),
        parent: parent.map(id),
        index,
    }
}

fn set_playhead(twin: &mut Twin, n: u128) {
    twin.input(Input::SetPlayhead {
        list: list_id(1),
        cue: Some(id(n)),
    });
}

fn go(twin: &mut Twin, t: SampleTime) -> Vec<Action> {
    twin.at(t, Input::Go { list: list_id(1) })
}

#[test]
fn a_deleted_playhead_cue_gives_way_to_the_first_cue_after_it_that_is_left() {
    // 1, G2 { 3, 4 }, 5, 6, 7 with the playhead on 3: G2 and 5 go in one edit, so the cues
    // right after 3 are all gone with it and 6 is the first left.
    let mut twin = Twin::new(vec![
        memo(1),
        grp(2, GroupMode::Timeline, vec![memo(3), memo(4)]),
        memo(5),
        memo(6),
        memo(7),
    ]);
    set_playhead(&mut twin, 3);
    twin.edit(Command::Transaction {
        commands: vec![
            Command::RemoveCue { id: id(2) },
            Command::RemoveCue { id: id(5) },
        ],
    });
    assert_eq!(twin.playhead(), Some(id(6)));
    // Undo brings them back; the playhead stays where it is.
    twin.undo();
    assert_eq!(twin.playhead(), Some(id(6)));
    // The last cue deleted under the playhead: past the end.
    set_playhead(&mut twin, 7);
    twin.edit(Command::RemoveCue { id: id(7) });
    assert_eq!(twin.playhead(), None);
}

#[test]
fn a_deleted_playhead_cue_whose_next_cue_moved_lands_on_it_where_it_went() {
    // 1, 2, 3, 4 with the playhead on 2: 2 removed and 3 moved to the end in one edit. 3 is
    // still in the list, so it is the first cue after 2 that is left (wherever it is now).
    let mut twin = Twin::new(vec![memo(1), memo(2), memo(3), memo(4)]);
    set_playhead(&mut twin, 2);
    twin.edit(Command::Transaction {
        commands: vec![
            Command::RemoveCue { id: id(2) },
            Command::MoveCue {
                id: id(3),
                index: 2,
            },
        ],
    });
    assert_eq!(twin.playhead(), Some(id(3)));
}

#[test]
fn a_playhead_cue_moved_to_another_list_leaves_the_playhead_on_the_next_cue() {
    let mut twin = Twin::new(vec![memo(1), memo(2), memo(3)]);
    twin.ws.cue_lists.push(CueList {
        number: None,
        id: list_id(2),
        name: "B".into(),
        cues: vec![memo(10)],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    // A new list is not a command: a full model change.
    twin.inc.model_changed();
    twin.full.model_changed();
    twin.input(Input::Tick);
    set_playhead(&mut twin, 2);
    twin.edit(Command::ReparentCue {
        id: id(2),
        to: Position {
            list: list_id(2),
            parent: None,
            index: 0,
        },
    });
    assert_eq!(twin.playhead(), Some(id(3)));
    assert_eq!(twin.inc.playhead(list_id(2)), Some(id(10)));
    // And back, onto the other list's playhead cue's place: neither playhead moves.
    twin.undo();
    assert_eq!(twin.playhead(), Some(id(3)));
    assert_eq!(twin.inc.playhead(list_id(2)), Some(id(10)));
}

#[test]
fn a_playhead_cue_removed_and_added_again_under_its_id_keeps_the_playhead() {
    // Added again elsewhere in its list (a transaction or its undo does this): still in the
    // list, so the playhead stays on it.
    let mut twin = Twin::new(vec![memo(1), memo(2), memo(3)]);
    set_playhead(&mut twin, 2);
    twin.edit(Command::Transaction {
        commands: vec![
            Command::RemoveCue { id: id(2) },
            Command::AddCue {
                at: at(None, 2),
                cue: memo(2),
                auto_number: false,
            },
        ],
    });
    assert_eq!(twin.playhead(), Some(id(2)));
    // Its group added again without it: the cue after the old group is next.
    let mut twin = Twin::new(vec![
        grp(1, GroupMode::Timeline, vec![memo(2), memo(3)]),
        memo(4),
    ]);
    set_playhead(&mut twin, 2);
    twin.edit(Command::Transaction {
        commands: vec![
            Command::RemoveCue { id: id(1) },
            Command::AddCue {
                at: at(None, 0),
                cue: grp(1, GroupMode::Timeline, vec![memo(5)]),
                auto_number: false,
            },
        ],
    });
    // In the old order 3 came next (gone with the group), then 4.
    assert_eq!(twin.playhead(), Some(id(4)));
}

#[test]
fn an_empty_list_that_gains_cues_stands_on_its_first_and_past_the_end_stays() {
    let mut twin = Twin::new(vec![]);
    assert_eq!(twin.playhead(), None);
    twin.edit(Command::AddCue {
        at: at(None, 0),
        cue: grp(1, GroupMode::Timeline, vec![memo(2)]),
        auto_number: false,
    });
    assert_eq!(twin.playhead(), Some(id(1)));
    // Past the end of a list that has cues: an added cue does not move it.
    twin.input(Input::SetPlayhead {
        list: list_id(1),
        cue: None,
    });
    twin.edit(Command::AddCue {
        at: at(None, 1),
        cue: memo(3),
        auto_number: false,
    });
    assert_eq!(twin.playhead(), None);
}

#[test]
fn edits_added_up_before_a_call_are_followed_as_one() {
    // Two removals signalled before the engine is called: the playhead cue and the cue after
    // it. The engine adds up the footprints and lands where a full rebuild does.
    let mut twin = Twin::new(vec![memo(1), memo(2), memo(3), memo(4)]);
    set_playhead(&mut twin, 2);
    twin.edit_uncalled(Command::RemoveCue { id: id(2) });
    twin.edit_uncalled(Command::RemoveCue { id: id(3) });
    twin.input(Input::Tick);
    assert_eq!(twin.playhead(), Some(id(4)));
}

#[test]
fn deleting_the_standby_cue_inside_a_group_keeps_the_visit() {
    // Followed from the footprint: the playhead moves to 12, still inside the group
    // whose auto-follow has played 2, so GO from 12 passes over 2.
    let g = timed(
        grp(
            1,
            GroupMode::StartFirstAndEnter,
            vec![wait(10, 1.0), memo(11), memo(12)],
        ),
        AF,
    );
    let mut twin = Twin::new(vec![g, memo(2), memo(3)]);
    go(&mut twin, 100);
    assert_eq!(twin.playhead(), Some(id(11)));
    twin.at(1200, Input::Tick);
    twin.edit(Command::RemoveCue { id: id(11) });
    assert_eq!(twin.playhead(), Some(id(12)));
    go(&mut twin, 1400);
    assert_eq!(twin.playhead(), Some(id(3)));
}

#[test]
fn a_standby_cue_dragged_into_a_group_enters_it_afresh() {
    // Followed from the footprint: the playlist ran (and played 2 by its
    // auto-follow), then the standby cue is dragged into it. A fresh visit: the group does not
    // run in it, so GO from 12 stands on 2.
    let p = timed(
        grp(
            1,
            GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            vec![wait(10, 1.0), wait(11, 1.0)],
        ),
        AF,
    );
    let mut twin = Twin::new(vec![p, memo(2), memo(3), wait(12, 1.0)]);
    go(&mut twin, 100);
    twin.at(1200, Input::Tick);
    twin.at(2300, Input::Tick);
    set_playhead(&mut twin, 12);
    twin.edit(Command::ReparentCue {
        id: id(12),
        to: at(Some(1), 2),
    });
    assert_eq!(twin.playhead(), Some(id(12)));
    go(&mut twin, 2600);
    assert_eq!(twin.playhead(), Some(id(2)));
}

#[test]
fn a_cue_moved_into_the_group_just_before_it_enters_it() {
    // Followed from the footprint: [G [10], 12, 2, 3] → [G [10, 12], 2, 3] keeps
    // every cue's place in the order, but the playhead on 12 is now inside G: a fresh visit,
    // G's continue does not fire, so GO from 12 stands on 2.
    let g = timed(grp(1, GroupMode::Timeline, vec![memo(10)]), AC);
    let mut twin = Twin::new(vec![g, memo(12), memo(2), memo(3)]);
    go(&mut twin, 100);
    set_playhead(&mut twin, 12);
    twin.edit(Command::ReparentCue {
        id: id(12),
        to: at(Some(1), 1),
    });
    go(&mut twin, 300);
    assert_eq!(twin.playhead(), Some(id(2)));
}

#[test]
fn a_footprint_that_misses_a_cue_is_counted_and_the_next_signal_catches_up() {
    // The contract: the footprint names every cue the edit changed. One that does not is
    // counted by the edit cross-check (and by a cue about to be refused), once; the cross-check
    // repairs nothing, so the problems stay as they were until the next signal.
    let mut ws = workspace(vec![cue(1, fade(2)), sound(2, "media/a.wav")]);
    let mut engine = CueEngine::new(EngineConfig::new(RATE, 0, 1).unwrap());
    engine.set_edit_cross_check(true);
    engine.handle(&ws, Input::Tick, 0);
    ws.cue_lists[0].cues[1].kind = CueKind::Memo;
    engine.model_changed_cues(&Footprint::edited([id(7)]));
    engine.handle(&ws, Input::Tick, 10);
    engine.handle(&ws, Input::Tick, 20);
    assert_eq!(engine.unsignalled_model_changes(), 1);
    assert!(engine.problems(id(1)).is_empty());
    engine.model_changed();
    engine.handle(&ws, Input::Tick, 30);
    engine.verify_problem_cache(&ws).unwrap();
    assert_eq!(
        engine.problems(id(1)),
        [CueProblem::TargetWrongKind { target: id(2) }]
    );
    assert_eq!(engine.unsignalled_model_changes(), 1);
}

#[test]
fn a_changed_patch_set_or_cue_list_set_rebuilds_everything() {
    let mut ws = workspace(vec![sound(1, "media/a.wav")]);
    let mut engine = CueEngine::new(EngineConfig::new(RATE, 0, 1).unwrap());
    engine.handle(&ws, Input::Tick, 0);
    assert!(engine.problems(id(1)).is_empty());
    // Patches are not in any footprint: the engine notices and rebuilds.
    ws.patches.clear();
    engine.model_changed_cues(&Footprint::default());
    engine.handle(&ws, Input::Tick, 10);
    assert_eq!(
        engine.problems(id(1)),
        [CueProblem::PatchMissing { patch: patch_id(1) }]
    );
    engine.verify_problem_cache(&ws).unwrap();
    assert_eq!(engine.unsignalled_model_changes(), 0);
    // A new cue list likewise.
    ws.cue_lists.push(CueList {
        number: None,
        id: list_id(2),
        name: "B".into(),
        cues: vec![sound(2, "media/a.wav")],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    });
    engine.model_changed_cues(&Footprint::default());
    engine.handle(&ws, Input::Tick, 20);
    engine.verify_problem_cache(&ws).unwrap();
    assert_eq!(engine.unsignalled_model_changes(), 0);
    assert_eq!(
        engine.problems(id(2)),
        [CueProblem::PatchMissing { patch: patch_id(1) }]
    );
}

#[test]
fn an_unsignalled_edit_that_moves_cues_is_caught_up_at_the_next_structural_edit_or_go() {
    // Not signalling an edit is the caller's breach. Debug builds catch it at once on an
    // unsignalled call and count it; release builds catch a top-level delete like this one at
    // once too (the outline check, `shape.rs`), and an edit inside a group only at the next
    // signalled structural edit or a GO, which resyncs a playhead whose cue is gone. A
    // signalled edit is trusted in both builds, so the structural case below runs the same
    // code in each.
    let config = EngineConfig::new(RATE, 0, 1).unwrap();
    let setup = || {
        let mut ws = workspace(vec![memo(1), memo(2), memo(3)]);
        let mut engine = CueEngine::new(config);
        engine.handle(&ws, Input::Tick, 0);
        engine.handle(
            &ws,
            Input::SetPlayhead {
                list: list_id(1),
                cue: Some(id(2)),
            },
            10,
        );
        ws.cue_lists[0].cues.remove(1);
        (ws, engine)
    };
    let started = |actions: &[Action], cue| {
        actions
            .iter()
            .any(|a| matches!(a, Action::StateChanged { cue: c, .. } if *c == cue))
    };
    let ignored = |actions: &[Action]| {
        actions
            .iter()
            .any(|a| matches!(a, Action::GoIgnored { .. }))
    };

    // The next signalled structural edit: the playhead lands where the full rebuild puts it,
    // on the cue that followed the deleted one, and a GO starts that cue.
    let (mut ws, mut engine) = setup();
    let added = memo(4);
    ws.cue_lists[0].cues.push(added.clone());
    engine.model_changed_cues(&Footprint {
        added: [added.id].into(),
        ..Footprint::default()
    });
    engine.handle(&ws, Input::Tick, 30);
    assert_eq!(engine.playhead(list_id(1)), Some(id(3)));
    let actions = engine.handle(&ws, Input::Go { list: list_id(1) }, 40);
    assert!(!ignored(&actions));
    assert!(started(&actions, id(3)));
    assert_eq!(engine.playhead(list_id(1)), Some(id(4)));

    // A plain tick catches it at once and counts it, in both builds.
    let (ws, mut engine) = setup();
    engine.handle(&ws, Input::Tick, 20);
    assert_eq!(engine.unsignalled_model_changes(), 1);
    assert_eq!(engine.playhead(list_id(1)), Some(id(3)));

    // A GO resyncs and starts the next surviving cue.
    let (ws, mut engine) = setup();
    let actions = engine.handle(&ws, Input::Go { list: list_id(1) }, 20);
    assert!(!ignored(&actions));
    assert!(started(&actions, id(3)));
}

// ----- the playlists' next children followed from footprints -----

fn marked(actions: &[Action]) -> Vec<(CueId, Option<CueId>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::PlaylistNextChanged { group, next } => Some((*group, *next)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_playlists_next_child_follows_moves_mode_changes_arming_and_removals() {
    let list = |loop_| GroupMode::Playlist {
        loop_,
        shuffle: false,
    };
    // G1 { 2, 3, G4 { 5, 6 } } with G1 and G4 playlists.
    let mut twin = Twin::new(vec![grp(
        1,
        list(false),
        vec![memo(2), memo(3), grp(4, list(true), vec![memo(5), memo(6)])],
    )]);
    assert_eq!(twin.inc.next_in_playlist(id(1)), Some(id(2)));
    assert_eq!(twin.inc.next_in_playlist(id(4)), Some(id(5)));
    let moved = twin.edit(Command::MoveCue {
        id: id(3),
        index: 0,
    });
    assert_eq!(marked(&moved), vec![(id(1), Some(id(3)))]);
    // Moved out of its group: the group's next child is its other one.
    let out = twin.edit(Command::ReparentCue {
        id: id(5),
        to: at(None, 1),
    });
    assert_eq!(marked(&out), vec![(id(4), Some(id(6)))]);
    let mut skipped = set(3, CueProperty::SkipIfDisarmed { value: true });
    twin.edit(skipped);
    skipped = set(3, CueProperty::Armed { value: false });
    assert_eq!(marked(&twin.edit(skipped)), vec![(id(1), Some(id(2)))]);
    let timeline = twin.edit(set(
        1,
        CueProperty::GroupMode {
            value: GroupMode::Timeline,
        },
    ));
    assert_eq!(marked(&timeline), vec![(id(1), None)]);
    // The nested playlist goes with the group around it.
    let gone = twin.edit(Command::RemoveCue { id: id(1) });
    assert_eq!(marked(&gone), vec![(id(4), None)]);
    assert_eq!(twin.inc.playlist_marks().count(), 0);
    // Undone: both groups are back, G1 as a Timeline group.
    assert_eq!(marked(&twin.undo()), vec![(id(4), Some(id(6)))]);
}

/// A show of thousands of cues is mostly at rest and mostly sound. What a snapshot asks of the
/// engine, and what stops, pauses and resumes everything, allocates for the cues that run or have a
/// problem and not for each cue of the show.
#[test]
fn what_is_at_rest_and_sound_costs_no_allocation() {
    let cues = (1..=2_000).map(|n| wait(n, 100.0)).collect();
    let mut rig = Rig::new(cues);
    let bytes_of = |rig: &Rig| {
        let states = allocated(|| rig.engine.cue_states().count());
        let broken = allocated(|| rig.engine.broken_cues().len());
        let groups = allocated(|| rig.engine.groups_with_problems().len());
        assert_eq!((states.0, broken.0, groups.0), (1, 0, 0));
        states.2 + broken.2 + groups.2
    };
    rig.start(10, 2_000);
    let bytes = bytes_of(&rig);
    assert!(bytes < 1_000, "{bytes} bytes for a snapshot's questions");

    let stop_all = Input::StopAll;
    let steps = [Input::PauseAll, Input::ResumeAll, Input::PANIC, stop_all];
    for (at, input) in (100..).step_by(100).zip(steps) {
        // A debug build checks the whole model on every call: a tick costs that and nothing else.
        let tick = allocated(|| rig.tick(at)).1;
        let what = format!("{input:?}");
        let blocks = allocated(|| rig.at(at + 10, input)).1;
        assert!(
            blocks < tick + 100,
            "{what}: {blocks} blocks, a tick {tick}"
        );
        if what == "Panic" {
            rig.start(at + 20, 2_000);
        }
    }
}

/// A cue of a Timeline group set to continue is marked by whatever edit makes it so and cleared by
/// whatever ends it, undo included, with the group's mark.
#[test]
fn a_continue_in_a_timeline_group_follows_every_edit_that_makes_or_ends_it() {
    let vain = || vec![CueProblem::ContinueInTimeline];
    let on = ContinueMode::AutoContinue;
    let follows = |n: u128| timed(memo(n), AF);
    let mode = |value| set(1, CueProperty::GroupMode { value });
    let mut twin = Twin::new(vec![
        grp(1, GroupMode::Timeline, vec![memo(10), memo(11)]),
        follows(2),
        grp(3, GroupMode::StartFirstAndGoToNext, vec![follows(30)]),
    ]);
    let marked = |twin: &Twin, cues: &[u128], groups: &[u128]| {
        let found: Vec<CueId> = twin.inc.broken_cues().iter().map(|(c, _)| *c).collect();
        assert_eq!(found, cues.iter().map(|n| id(*n)).collect::<Vec<_>>());
        let around: Vec<CueId> = groups.iter().map(|n| id(*n)).collect();
        assert_eq!(twin.inc.groups_with_problems(), around);
        for n in cues {
            assert_eq!(twin.problems(*n), vain(), "{n}");
        }
    };
    marked(&twin, &[], &[]);

    // The cue's own mode, set and undone, and set on two at once.
    twin.edit(set(10, CueProperty::ContinueMode { value: on }));
    marked(&twin, &[10], &[1]);
    twin.undo();
    marked(&twin, &[], &[]);
    twin.edit(Command::BatchSet {
        ids: vec![id(10), id(11)],
        property: CueProperty::ContinueMode { value: on },
    });
    marked(&twin, &[10, 11], &[1]);

    // The group's mode: only the group is in the footprint.
    twin.edit(mode(GroupMode::StartFirstAndGoToNext));
    marked(&twin, &[], &[]);
    twin.edit(mode(GroupMode::Timeline));
    marked(&twin, &[10, 11], &[1]);
    twin.undo();
    marked(&twin, &[], &[]);
    twin.undo();
    twin.undo();
    marked(&twin, &[], &[]);

    // Dragged in, on, out and back by undo.
    twin.edit(Command::ReparentCue {
        id: id(2),
        to: at(Some(1), 0),
    });
    marked(&twin, &[2], &[1]);
    twin.edit(Command::MoveCue {
        id: id(2),
        index: 2,
    });
    marked(&twin, &[2], &[1]);
    twin.edit(Command::ReparentCue {
        id: id(2),
        to: at(Some(3), 0),
    });
    marked(&twin, &[], &[]);
    twin.undo();
    marked(&twin, &[2], &[1]);
    // A whole group moved in is marked for its own continue only, and what is in it is not.
    twin.edit(Command::ReparentCue {
        id: id(3),
        to: at(Some(1), 0),
    });
    marked(&twin, &[2], &[1]);
    twin.edit(set(3, CueProperty::ContinueMode { value: on }));
    marked(&twin, &[3, 2], &[1]);

    // Pasted, removed and undone.
    let copied = twin.ws.find_cue(id(1)).unwrap().clone();
    let mut next = 100;
    let cues = prepare_paste(&twin.ws, &[copied], || {
        next += 1;
        id(next)
    })
    .unwrap();
    twin.edit(Command::Paste {
        at: at(None, 1),
        cues,
    });
    assert_eq!(twin.inc.broken_cues().len(), 4);
    assert_eq!(twin.inc.groups_with_problems().len(), 2);
    twin.undo();
    marked(&twin, &[3, 2], &[1]);
    twin.edit(Command::RemoveCue { id: id(1) });
    marked(&twin, &[], &[]);
    twin.undo();
    marked(&twin, &[3, 2], &[1]);
}

/// What an edit of a big Timeline group costs: its own look, and the cues in it only when it
/// becomes one or is one no more, and of them only those that continue.
#[test]
fn an_edit_of_a_big_timeline_group_looks_at_the_cues_in_it_only_for_its_mode() {
    let children = (1..=10_000)
        .map(|n| {
            let continues = n % 100 == 0;
            timed(
                memo(n),
                if continues {
                    AC
                } else {
                    ContinueMode::DoNotContinue
                },
            )
        })
        .collect();
    let mut twin = Twin::new(vec![grp(20_000, GroupMode::Timeline, children)]);
    assert_eq!(twin.inc.broken_cues().len(), 100);
    let mut cost = |property| {
        let before = twin.inc.problem_checks();
        twin.edit(set(20_000, property));
        let checks = twin.inc.problem_checks() - before;
        (checks, twin.inc.broken_cues().len())
    };
    assert_eq!(cost(CueProperty::Name { value: "a".into() }), (1, 100));
    let first = GroupMode::StartFirstAndEnter;
    assert_eq!(cost(CueProperty::GroupMode { value: first }), (101, 0));
    let timeline = GroupMode::Timeline;
    assert_eq!(cost(CueProperty::GroupMode { value: timeline }), (101, 100));
    let before = twin.inc.problem_checks();
    twin.edit(set(7, CueProperty::Name { value: "b".into() }));
    assert_eq!(twin.inc.problem_checks(), before + 1);
}

#[test]
fn shown_lengths_are_worked_out_once_for_each_group_they_touch() {
    let playlist = GroupMode::Playlist {
        loop_: false,
        shuffle: false,
    };
    let inner = grp(2, playlist, (10..60).map(|n| sound(n, "a.wav")).collect());
    let mut twin = Twin::new(vec![
        grp(1, GroupMode::Timeline, vec![inner]),
        grp(3, GroupMode::Timeline, vec![wait(4, 1.0)]),
    ]);
    // Counted around `inc`'s own `take_shown_times`, without `Twin::input`'s full recompute.
    let worked = |twin: &mut Twin, input: Input| {
        let before = twin.inc.shown_groups_worked_out();
        twin.inc.handle(&twin.ws, input, twin.now);
        twin.inc.take_shown_times(&twin.ws);
        twin.inc.shown_groups_worked_out() - before
    };
    // A file's length: the groups around its cue only.
    let lengths = vec![(id(10), Some(700))];
    assert_eq!(worked(&mut twin, Input::CueLengths { lengths }), 2);
    assert_eq!(worked(&mut twin, Input::Tick), 0);
    // One edit of all fifty children: each group once.
    let commands: Vec<Command> = (10..60)
        .map(|n| set(n, CueProperty::PreWait { value: 1.0 }))
        .collect();
    let command = Command::Transaction { commands };
    let footprint = command.footprint();
    twin.history.execute(&mut twin.ws, command).unwrap();
    twin.inc.model_changed_cues(&footprint);
    assert_eq!(worked(&mut twin, Input::Tick), 2);
}

/// One thing done to a show: which of its cues and a second one, and what.
#[derive(Clone, Debug)]
struct Done {
    what: u8,
    a: u16,
    b: u16,
    n: u8,
}

fn done() -> impl Strategy<Value = Done> {
    (0u8..13, any::<u16>(), any::<u16>(), 0u8..8).prop_map(|(what, a, b, n)| Done { what, a, b, n })
}

fn a_new_cue(next: &mut u128, n: u8) -> Cue {
    let mut id = || {
        *next += 1;
        *next
    };
    match n {
        0 => wait(id(), 2.0),
        1 => memo(id()),
        2 | 3 => sound(id(), "a.wav"),
        4 => grp(id(), GroupMode::Timeline, vec![wait(id(), 1.0)]),
        5 => grp(
            id(),
            GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            vec![
                sound(id(), "b.wav"),
                grp(id(), GroupMode::Timeline, vec![wait(id(), 3.0)]),
            ],
        ),
        6 => grp(id(), GroupMode::StartRandom, vec![wait(id(), 1.0)]),
        _ => grp(id(), GroupMode::Timeline, Vec::new()),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(prop_cases(192)))]

    /// Whatever is edited, undone, redone, moved or deleted, and whenever files' lengths
    /// arrive or cues are disarmed and armed by cues, the kept shown lengths equal all of them worked out again (`Twin::input`).
    #[test]
    fn kept_shown_lengths_equal_a_full_recompute(
        steps in prop::collection::vec((done(), any::<bool>()), 1..40),
    ) {
        let mut next = 100;
        let cues = (0..8).map(|n| a_new_cue(&mut next, n)).collect();
        let mut twin = Twin::new(cues);
        for (step, call) in steps {
            let ids: Vec<CueId> = twin.ws.cues().map(|c| c.id).collect();
            let groups: Vec<CueId> = (twin.ws.cues())
                .filter(|c| matches!(c.kind, CueKind::Group { .. }))
                .map(|c| c.id)
                .collect();
            let pick = |of: &[CueId], n: u16| of.get(usize::from(n) % of.len().max(1)).copied();
            let (cue, other) = (pick(&ids, step.a), pick(&ids, step.b));
            let parent = pick(&groups, step.b).filter(|_| step.n != 0);
            let at = Position {
                list: list_id(1),
                parent,
                index: 0,
            };
            let set = |property| cue.map(|id| Command::SetCueProperty { id, property });
            let value = f64::from(step.n);
            let command = match step.what {
                0 => Some(Command::AddCue {
                    at,
                    cue: a_new_cue(&mut next, step.n),
                    auto_number: false,
                }),
                1 => cue.map(|id| Command::RemoveCue { id }),
                2 => cue.map(|id| Command::ReparentCue { id, to: at }),
                3 => set(CueProperty::PreWait { value }),
                4 => set(CueProperty::Armed {
                    value: step.n % 2 == 0,
                }),
                5 => set(CueProperty::GroupMode {
                    value: match step.n % 4 {
                        0 => GroupMode::Timeline,
                        1 => GroupMode::StartRandom,
                        n => GroupMode::Playlist {
                            loop_: n == 3,
                            shuffle: false,
                        },
                    },
                }),
                6 => {
                    let crossfade = PlaylistCrossfade {
                        on: step.n % 2 == 0,
                        duration: value,
                        ..Default::default()
                    };
                    set(CueProperty::Crossfade { value: crossfade })
                }
                _ => None,
            };
            match step.what {
                7 | 8 => {
                    let peeked = match step.what {
                        7 => twin.history.peek_undo(),
                        _ => twin.history.peek_redo(),
                    };
                    let Some(footprint) = peeked.map(|c| c.footprint()) else {
                        continue;
                    };
                    let changed = match step.what {
                        7 => twin.history.undo(&mut twin.ws),
                        _ => twin.history.redo(&mut twin.ws),
                    };
                    assert!(changed.unwrap());
                    twin.inc.model_changed_cues(&footprint);
                    twin.full.model_changed();
                }
                9 | 10 => {
                    let Some(cue) = other else { continue };
                    let frames = (step.n > 0).then(|| u64::from(step.n) * 700);
                    let lengths = vec![(cue, frames)];
                    twin.input(match step.what {
                        9 => Input::CueLengths { lengths },
                        _ => Input::CuePassLengths { lengths },
                    });
                }
                // A Disarm or Arm cue run; what it changes is then written into the model, as
                // the binary does.
                11 | 12 => {
                    let Some(target) = other else { continue };
                    next += 1;
                    let target = Some(target);
                    let kind = match step.what {
                        11 => CueKind::Disarm { target },
                        _ => CueKind::Arm { target },
                    };
                    twin.edit(Command::AddCue {
                        at: Position {
                            list: list_id(1),
                            parent: None,
                            index: 0,
                        },
                        cue: crate::common::cue(next, kind),
                        auto_number: false,
                    });
                    let said = twin.input(Input::Start { cue: id(next) });
                    for action in said {
                        if let Action::SetArmed { cue, armed } = action {
                            twin.edit(Command::SetCueProperty {
                                id: cue,
                                property: CueProperty::Armed { value: armed },
                            });
                        }
                    }
                }
                _ => {
                    let Some(command) = command else { continue };
                    let footprint = command.footprint();
                    if twin.history.execute(&mut twin.ws, command).is_err() {
                        continue;
                    }
                    twin.inc.model_changed_cues(&footprint);
                    twin.full.model_changed();
                }
            }
            // Or the next step's edit comes in before the engine is called.
            if call {
                twin.input(Input::Tick);
            }
        }
        twin.input(Input::Tick);
    }
}

#[test]
fn a_group_added_back_with_changed_inner_groups_shows_their_new_lengths() {
    let nested = |seconds| {
        grp(
            10,
            GroupMode::Timeline,
            vec![grp(11, GroupMode::Timeline, vec![wait(12, seconds)])],
        )
    };
    let mut twin = Twin::new(vec![nested(1.0), memo(1)]);
    readd(&mut twin, nested(5.0));
    assert_eq!(twin.shown[&id(10)].length, Some(5.0));
    twin.undo();
    assert_eq!(twin.shown[&id(10)].length, Some(1.0));
}
