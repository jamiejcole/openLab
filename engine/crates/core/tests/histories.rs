// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Several people edit the settings of one show and undo and redo in any order (NET-06). What is
//! asserted is told from the show alone, as the JSON of what a step changed, and not from what the
//! histories remember.

mod common;

use std::cell::Cell;
use std::collections::BTreeMap;

use common::*;
use openlab_core::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use serde_json::Value;
use uuid::Uuid;

/// Every value of the show by where it is: objects by their id, so that a move changes nothing.
type Leaves = BTreeMap<String, Value>;

fn leaves(ws: &Workspace) -> Leaves {
    fn walk(at: &str, value: Value, out: &mut Leaves) {
        match value {
            Value::Object(fields) => {
                for (name, value) in fields {
                    walk(&format!("{at}/{name}"), value, out);
                }
            }
            Value::Array(items) => {
                for (i, item) in items.into_iter().enumerate() {
                    let place = |name: &str| item.get(name).map(|v| v.to_string());
                    let name = place("id")
                        .or_else(|| {
                            Some(place("output").unwrap_or_default() + &place("device_output")?)
                        })
                        .unwrap_or_else(|| i.to_string());
                    walk(&format!("{at}/{name}"), item, out);
                }
            }
            leaf => {
                out.insert(at.to_owned(), leaf);
            }
        }
    }
    let mut out = Leaves::new();
    walk("", serde_json::to_value(ws).unwrap(), &mut out);
    // Left out of a file while all of it is as in a new show.
    let audition = serde_json::to_value(ws.settings.audition).unwrap();
    walk("/settings/audition", audition, &mut out);
    out
}

/// The places that differ, with what `before` has there.
fn changes(before: &Leaves, after: &Leaves) -> BTreeMap<String, Option<Value>> {
    (before.keys().chain(after.keys()))
        .filter(|at| before.get(*at) != after.get(*at))
        .map(|at| (at.clone(), before.get(at).cloned()))
        .collect()
}

/// Who set a value last, and when.
type Setter = Option<(usize, usize)>;

struct Taken {
    at: usize,
    /// What was there, and whose it was.
    before: BTreeMap<String, (Option<Value>, Setter)>,
}

#[derive(Default)]
struct Person {
    undo: Vec<Taken>,
    redo: Vec<Taken>,
    /// When they changed the show last.
    last: usize,
}

struct Show {
    ws: Workspace,
    histories: Histories,
    weight: Weight,
    now: usize,
    people: [Person; 3],
    /// Who set each value last, and when.
    set: BTreeMap<String, (usize, usize)>,
    made: u128,
    /// Cues sent to what is gone.
    lost: usize,
    /// The show as it is, read once for each step.
    leaves: Leaves,
}

fn editor(who: usize) -> Editor {
    (who > 0).then_some(GuestId(who as u64))
}

fn region_id(n: u128) -> RegionId {
    RegionId(Uuid::from_u128(n))
}

fn route_id(n: u128) -> RouteId {
    RouteId(Uuid::from_u128(n))
}

fn setting(setting: WorkspaceSetting) -> Command {
    Command::SetWorkspaceSetting { setting }
}

/// Every edit there is ([`Show::edit`]).
const ALL: [usize; 30] = {
    let mut all = [0; 30];
    let mut i = 0;
    while i < all.len() {
        all[i] = i;
        i += 1;
    }
    all
};

fn pick<T: Copy>(from: &[T], n: usize) -> Option<T> {
    (!from.is_empty()).then(|| from[n % from.len()])
}

impl Show {
    fn new() -> Self {
        let mut ws = workspace(vec![cue(1, audio()), cue(2, video()), cue(3, audio())]);
        ws.patches = vec![patch(1, 2), patch(2, 2)];
        ws.stages = vec![Stage::new(stage_id(1), "Stage 1", 1920, 1080)];
        assert_eq!(validate(&ws), []);
        let weight = Weight::of(&ws);
        Self {
            histories: Histories::default(),
            weight,
            now: 0,
            people: Default::default(),
            set: BTreeMap::new(),
            made: 100,
            lost: 0,
            leaves: leaves(&ws),
            ws,
        }
    }

    /// An edit somebody could make by hand; `None`: there is nothing to make it on.
    fn edit(&mut self, op: usize, a: usize, b: usize) -> Option<Command> {
        let ws = &self.ws;
        self.made += 1;
        let new = self.made;
        let db = [-12.0, 0.0, 6.0, 12.0][b % 4];
        let patches: Vec<_> = ws.patches.iter().map(|p| p.id).collect();
        let stages: Vec<_> = ws.stages.iter().map(|s| s.id).collect();
        let routes: Vec<_> = ws.routes.iter().map(|r| r.id).collect();
        let regions: Vec<_> = (ws.stages.iter())
            .flat_map(|s| s.regions.iter().map(|r| (s.id, r.id)))
            .collect();
        let of_patch = |property| {
            Some(Command::SetPatchProperty {
                id: pick(&patches, a)?,
                property,
            })
        };
        let of_region = |property| {
            let (stage, id) = pick(&regions, a)?;
            Some(Command::SetRegionProperty {
                stage,
                id,
                property,
            })
        };
        let of_stage = |property| {
            Some(Command::SetStageProperty {
                id: pick(&stages, a)?,
                property,
            })
        };
        Some(match op {
            0 | 1 => {
                let keys = [
                    TransportKey::Go,
                    TransportKey::PauseAll,
                    TransportKey::ResumeAll,
                    TransportKey::LoadSelected,
                ];
                let value = ["space", "f5", "f6", "f7"].get(b).map(|key| Hotkey {
                    key: (*key).into(),
                    modifiers: Modifiers::default(),
                });
                let key = pick(&keys, a)?;
                setting(WorkspaceSetting::Hotkey { key, value })
            }
            2 => setting(WorkspaceSetting::OutputMaxDb { value: db }),
            3 => of_patch(PatchProperty::MasterDb { value: db })?,
            4 => of_patch(PatchProperty::OutputLevel {
                output: a % 3,
                value: db,
            })?,
            5 => of_patch(PatchProperty::ChannelCount { value: 1 + b % 4 })?,
            6 => of_patch(PatchProperty::Crosspoint {
                output: (a % 2) as u32,
                device_output: (b % 2) as u32,
                value: (b < 6).then_some(db),
            })?,
            7 => Command::AddPatch {
                index: a.min(patches.len()),
                patch: patch(new, 2),
            },
            8 => Command::RemovePatch {
                id: pick(&patches, a)?,
                even_if_used: false,
            },
            9 => Command::MovePatch {
                id: pick(&patches, a)?,
                index: b % patches.len(),
            },
            10 => Command::AddStage {
                index: 0,
                stage: Stage {
                    regions: vec![Region::whole(region_id(new), pick(&routes, b), 1280, 720)],
                    ..Stage::new(stage_id(new), "New", 1280, 720)
                },
            },
            11 => Command::RemoveStage {
                id: pick(&stages, a)?,
            },
            12 => of_stage(StageProperty::Size {
                width: 640 + 320 * b as u32,
                height: 720,
                regions: None,
            })?,
            13 => of_stage(StageProperty::Name {
                value: format!("Stage {b}"),
            })?,
            14 | 15 => {
                let id = pick(&stages, a)?;
                Command::AddRegion {
                    stage: id,
                    index: 0,
                    region: Region::whole(region_id(new), pick(&routes, b), 320, 240),
                }
            }
            16 => {
                let (stage, id) = pick(&regions, a)?;
                Command::RemoveRegion { stage, id }
            }
            17 => of_region(RegionProperty::Bounds {
                x: b as u32,
                y: 0,
                width: 200 + b as u32,
                height: 200,
                blend: None,
            })?,
            18 | 19 => of_region(RegionProperty::Route {
                value: pick(&routes, b).filter(|_| b < 6),
            })?,
            20 | 21 => Command::AddRoute {
                index: 0,
                route: OutputRoute::new(route_id(new), "Output", 1920, 1080),
                regions: Vec::new(),
            },
            22 | 23 => Command::RemoveRoute {
                id: pick(&routes, a)?,
            },
            24 => Command::SetRouteProperty {
                id: pick(&routes, a)?,
                property: RouteProperty::RearProjection {
                    value: b.is_multiple_of(2),
                },
            },
            25 => {
                let actions = [
                    OscControlAction::Go,
                    OscControlAction::LoadSelected,
                    OscControlAction::PanicSelected,
                ];
                setting(WorkspaceSetting::OscControl {
                    action: pick(&actions, a)?,
                    address: ["/my/a", "/my/b", "/my/c"].get(b).map(|a| (*a).to_owned()),
                })
            }
            26 => setting(WorkspaceSetting::Audition {
                row: if a.is_multiple_of(2) {
                    AuditionRow::Audio {
                        value: AuditionOutput::Patch(pick(&patches, b)?),
                    }
                } else {
                    AuditionRow::Video {
                        value: AuditionVideo::Stage(pick(&stages, b)?),
                    }
                },
            }),
            27 => {
                let mut kind = audio();
                if let CueKind::Audio { patch, .. } = &mut kind {
                    *patch = pick(&patches, a)?;
                }
                Command::SetCueProperty {
                    id: cue_id(if b.is_multiple_of(2) { 1 } else { 3 }),
                    property: CueProperty::Kind { value: kind },
                }
            }
            28 => Command::SetCueProperty {
                id: cue_id(2),
                property: CueProperty::Stage {
                    value: pick(&stages, a),
                },
            },
            _ => {
                let mut value = ws.find_cue(cue_id(1))?.kind.clone();
                if let CueKind::Audio { levels, .. } = &mut value {
                    levels.master_db = db;
                }
                Command::SetCueProperty {
                    id: cue_id(1),
                    property: CueProperty::Kind { value },
                }
            }
        })
    }

    /// Notes what `who` changed; the places, what was there and whose it was. A value that `back`
    /// puts back is again whose it was then.
    fn note(
        &mut self,
        who: usize,
        back: Option<&Taken>,
    ) -> BTreeMap<String, (Option<Value>, Setter)> {
        let after = leaves(&self.ws);
        let mut changed = BTreeMap::new();
        for (at, was) in changes(&self.leaves, &after) {
            let setter = match back.and_then(|b| b.before.get(&at)) {
                Some((value, setter)) if value.as_ref() == after.get(&at) => *setter,
                _ => Some((who, self.now)),
            };
            let old = match setter {
                Some(setter) => self.set.insert(at.clone(), setter),
                None => self.set.remove(&at),
            };
            changed.insert(at, (was, old));
        }
        self.leaves = after;
        changed
    }

    fn make(&mut self, who: usize, command: Command) {
        let paths = MediaPaths {
            show_dir: None,
            style: PathStyle::Posix,
        };
        let command = command
            .prepare(&self.ws, &paths, &mut || cue_id(0))
            .unwrap();
        let steps = self.histories.of(editor(who)).undo_len();
        self.now += 1;
        let by = EditBy {
            who: editor(who),
            shared: true,
            cost: EditCost::default(),
        };
        let done =
            (self.histories).execute_within(by, &mut self.ws, command, None, &mut self.weight);
        let made = self.note(who, None);
        self.lost = self.dangling();
        // A new order too, which is no value here.
        if done == Ok(true) {
            self.people[who].last = self.now;
        }
        assert!(done.is_ok() || made.is_empty(), "refused, and changed");
        if self.histories.of(editor(who)).undo_len() > steps {
            self.people[who].undo.push(Taken {
                at: self.now,
                before: made,
            });
            self.people[who].redo.clear();
        }
    }

    /// `who` undoes or redoes: what came of it.
    fn step(&mut self, who: usize, undo: bool) -> Option<Stepped> {
        let person = &mut self.people[who];
        let step = if undo {
            person.undo.pop()
        } else {
            person.redo.pop()
        };
        let done = (self.histories)
            .step_within(editor(who), &mut self.ws, undo, &mut self.weight)
            .unwrap();
        assert_eq!(done.stepped, step.is_some());
        let lost = self.lost;
        self.lost = self.dangling();
        let step = step?;
        self.now += 1;
        let after = leaves(&self.ws);
        let changed = changes(&self.leaves, &after);
        let what = format!("person {who}, undo {undo}: {done:?}, changed {changed:#?}");

        // Nobody else's later value or object is lost.
        for at in changed.keys() {
            if let Some((by, when)) = self.set.get(at) {
                assert!(*by == who || *when < step.at, "{at} was set since; {what}");
            }
        }
        let alone = (0..3).all(|p| p == who || self.people[p].last < step.at);
        if alone {
            assert_eq!((&done.refused, done.left_out), (&None, 0), "{what}");
        } else {
            assert!(self.lost <= lost, "a cue is sent to what is gone; {what}");
        }
        if done.refused.is_some() {
            assert!(changed.is_empty(), "half of a refused step; {what}");
        } else if done.left_out == 0 {
            // What the person did is back as it was, a level within the limits there are now.
            let limits = self.ws.settings.limits();
            for (at, (was, _)) in &step.before {
                let theirs = (self.set.get(at)).is_some_and(|(by, t)| *by != who && *t > step.at);
                let level = |v: Option<&Value>| {
                    // A trim of 0 dB is left out of a file.
                    let none = at.ends_with("trim_db").then_some(0.0);
                    (v.and_then(Value::as_f64).or(none))
                        .filter(|_| !alone && at.ends_with("db"))
                        .map(|db| limits.limit(db))
                };
                let (now, was) = (after.get(at), was.as_ref());
                assert!(
                    theirs || now == was || level(now).is_some_and(|l| level(was) == Some(l)),
                    "{at}: {now:?}, was {was:?}; {what}"
                );
            }
        }
        let reverse = self.note(who, Some(&step));
        let (undos, redos) = {
            let of = self.histories.of(editor(who));
            (of.undo_len(), of.redo_len())
        };
        if done.changed {
            let person = &mut self.people[who];
            person.last = self.now;
            let to = if undo {
                &mut person.redo
            } else {
                &mut person.undo
            };
            to.push(Taken {
                at: self.now,
                before: reverse,
            });
        }
        let person = &self.people[who];
        assert_eq!((undos, redos), (person.undo.len(), person.redo.len()));
        Some(done)
    }

    /// All that validation and the edits by hand hold to.
    fn check(&self) {
        let ws = &self.ws;
        let mut issues = validate(ws);
        // What can be done by hand too, and the cue says so: a stage it is sent to is removed, or
        // outputs of its patch are.
        issues.retain(|i| {
            !matches!(
                i.kind,
                IssueKind::StageMissing { .. } | IssueKind::UnpatchedOutputs { .. }
            )
        });
        assert_eq!(issues, []);
        assert_eq!(ws.limit_clamps(ws.settings.limits()), []);
        let keys = ws.settings.hotkeys.slots();
        let mut keys: Vec<_> = keys.iter().filter_map(|(_, k)| k.as_ref()).collect();
        let all = keys.len();
        keys.sort_by(|a, b| a.key.cmp(&b.key));
        keys.dedup();
        assert_eq!(keys.len(), all, "one key does two things");
        let mut copy = ws.clone();
        for row in ws.settings.audition.rows() {
            let again = WorkspaceSetting::Audition { row };
            assert!(copy.apply(setting(again)).is_ok(), "{row:?}");
        }
        for region in ws.stages.iter().flat_map(|s| &s.regions) {
            assert!(
                region
                    .route
                    .is_none_or(|id| ws.routes.iter().any(|r| r.id == id))
            );
        }
    }

    /// Cues sent to a patch or stage that is not there.
    fn dangling(&self) -> usize {
        let ws = &self.ws;
        let lost = |cue: &&Cue| match &cue.kind {
            CueKind::Audio { patch, .. } => ws.patches.iter().all(|p| p.id != *patch),
            CueKind::Video { stage, .. } => {
                stage.is_some_and(|id| ws.stages.iter().all(|s| s.id != id))
            }
            _ => false,
        };
        ws.cues().filter(lost).count()
    }
}

/// A person's undo is an edit made now: the show stays one that could be made by hand, nobody else
/// loses anything, and who works beside others gets back what they did.
#[test]
fn any_order_of_edits_undos_and_redos_by_three_people_keeps_the_show_sound() {
    let config = Config {
        cases: prop_cases(160),
        failure_persistence: None,
        ..Config::default()
    };
    let rng = TestRng::deterministic_rng(RngAlgorithm::ChaCha);
    let ops = prop::collection::vec((0..3usize, 0..60usize, 0..8usize, 0..8usize), 1..50);
    // Each show is about one thing, so that people get in each other's way; the last about all.
    let themes: [&[usize]; 7] = [
        &[0, 25],
        &[2, 3, 4, 5, 6, 29],
        &[2, 29],
        &[12, 14, 18, 22, 20],
        &[7, 8, 9, 3, 26, 27],
        &[10, 11, 12, 14, 16, 17, 18, 20, 22, 26, 28],
        &ALL,
    ];
    // So that a rule that never applies, or always, is seen.
    let (done, refused, left_out) = (Cell::new(0), Cell::new(0), Cell::new(0));
    let run = TestRunner::new_with_rng(config, rng).run(&(0..themes.len(), ops), |(theme, ops)| {
        let mut show = Show::new();
        for (who, op, a, b) in ops {
            if op < 35 {
                let theme = themes[theme];
                if let Some(command) = show.edit(theme[op % theme.len()], a, b) {
                    show.make(who, command);
                }
            } else {
                if let Some(out) = show.step(who, op < 50) {
                    let kind = match (&out.refused, out.left_out) {
                        (Some(_), _) => &refused,
                        (None, 0) => &done,
                        _ => &left_out,
                    };
                    kind.set(kind.get() + 1);
                }
            }
            show.check();
        }
        Ok(())
    });
    if let Err(failure) = run {
        panic!("{failure}");
    }
    for (what, count) in [
        ("done", &done),
        ("refused", &refused),
        ("left out", &left_out),
    ] {
        assert!(count.get() >= 10, "{what}: {}", count.get());
    }
}
