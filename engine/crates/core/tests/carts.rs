// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Carts (CL-04): the grid, the tiles of their cues and the rules a cue entering one follows,
//! on every path that makes or changes them (commands, load, the cue engine).

mod common;

use common::*;
use openlab_core::protocol::Upsert;
use openlab_core::*;

const CART: u128 = 9;

fn cart() -> CueListId {
    list_id(CART)
}

fn tile(row: u16, column: u16) -> CartPosition {
    CartPosition { row, column }
}

fn grid(rows: u16, columns: u16) -> CartGrid {
    CartGrid { rows, columns }
}

/// A list with `list_cues` and an empty 2 x 2 cart beside it.
fn with_cart(list_cues: Vec<Cue>) -> Workspace {
    let mut ws = workspace(list_cues);
    ws.apply(Command::AddCart {
        index: 1,
        id: cart(),
        name: "Cue Cart".into(),
        grid: grid(2, 2),
    })
    .unwrap();
    ws
}

fn at_cart() -> Position {
    Position {
        list: cart(),
        parent: None,
        index: 0,
    }
}

fn at_list() -> Position {
    Position {
        list: list(),
        parent: None,
        index: 0,
    }
}

fn placed(c: Cue, row: u16, column: u16) -> Cue {
    Cue {
        cart_position: Some(tile(row, column)),
        ..c
    }
}

fn add(ws: &mut Workspace, c: Cue) -> Result<Command, CommandError> {
    ws.apply(Command::AddCue {
        at: at_cart(),
        cue: c,
        auto_number: false,
    })
}

fn tile_of(ws: &Workspace, n: u128) -> Option<CartPosition> {
    ws.find_cue(id(n)).unwrap().cart_position
}

/// Applies `command`, then its inverse, then that one's inverse: the undo puts back exactly
/// what was there and the redo exactly what the command made.
fn undo_redo_exact(ws: &mut Workspace, command: Command) {
    let before = ws.clone();
    let inverse = ws.apply(command).unwrap();
    let after = ws.clone();
    let redo = ws.apply(inverse).unwrap();
    assert_eq!(*ws, before, "undo");
    ws.apply(redo).unwrap();
    assert_eq!(*ws, after, "redo");
}

#[test]
fn create_a_cart_from_the_sidebar_makes_an_empty_four_by_four_cart() {
    let mut ws = workspace(vec![]);
    let command: Command = serde_json::from_str(&format!(
        r#"{{"type":"add_cart","index":1,"id":"{}","name":"Cue Cart"}}"#,
        cart().0
    ))
    .unwrap();
    let inverse = ws.apply(command.clone()).unwrap();
    let made = &ws.cue_lists[1];
    assert_eq!(made.cart, Some(grid(4, 4)));
    assert!(made.cues.is_empty() && made.is_cart());
    assert_eq!(inverse, Command::RemoveCueList { id: cart() });
    // Its upsert carries the grid.
    let (upserts, _) = model_changes(&ws, &command.footprint());
    assert!(upserts.iter().any(|u| matches!(
        u,
        Upsert::CueList { id, cart: Some(g), .. } if *id == cart() && *g == grid(4, 4)
    )));
    // Sizes out of 1 to 15 are refused.
    for bad in [grid(0, 4), grid(4, 16)] {
        let refused = ws.apply(Command::AddCart {
            index: 0,
            id: list_id(77),
            name: "X".into(),
            grid: bad,
        });
        assert!(
            matches!(refused, Err(CommandError::InvalidValue(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn add_a_cue_to_a_tile_keeps_the_tile_asked_for_or_takes_the_first_free_one() {
    let mut ws = with_cart(vec![]);
    add(&mut ws, placed(memo(2), 2, 1)).unwrap();
    add(&mut ws, memo(3)).unwrap();
    // The tile asked for is taken: the next free one.
    add(&mut ws, placed(memo(4), 2, 1)).unwrap();
    // Off the grid: the next free one.
    add(&mut ws, placed(memo(5), 9, 9)).unwrap();
    assert_eq!(tile_of(&ws, 2), Some(tile(2, 1)));
    assert_eq!(tile_of(&ws, 3), Some(tile(1, 1)));
    assert_eq!(tile_of(&ws, 4), Some(tile(1, 2)));
    assert_eq!(tile_of(&ws, 5), Some(tile(2, 2)));
    // Full: refused, nothing added.
    let before = ws.clone();
    assert_eq!(add(&mut ws, memo(6)), Err(CommandError::CartFull(cart())));
    assert_eq!(ws, before);
    assert!(validate(&ws).is_empty());
}

#[test]
fn several_cues_added_in_one_step_take_tiles_in_turn() {
    let mut ws = with_cart(vec![]);
    let adds = (2..5)
        .map(|n| Command::AddCue {
            at: Position {
                index: (n - 2) as usize,
                ..at_cart()
            },
            cue: memo(n),
            auto_number: false,
        })
        .collect();
    ws.apply(Command::Transaction { commands: adds }).unwrap();
    assert_eq!(tile_of(&ws, 2), Some(tile(1, 1)));
    assert_eq!(tile_of(&ws, 3), Some(tile(1, 2)));
    assert_eq!(tile_of(&ws, 4), Some(tile(2, 1)));
    let paste = Command::Paste {
        at: at_cart(),
        cues: vec![memo(5), memo(6)],
    };
    // One tile left for two cues: refused whole.
    let before = ws.clone();
    assert_eq!(ws.apply(paste), Err(CommandError::CartFull(cart())));
    assert_eq!(ws, before);
}

#[test]
fn rules_for_what_a_cart_holds_hold_on_add_paste_and_move() {
    let child = memo(3);
    let mut ws = with_cart(vec![cue(2, group(vec![child]))]);
    let g = cue(4, group(vec![]));
    assert_eq!(
        add(&mut ws, g.clone()),
        Err(CommandError::GroupInCart(id(4)))
    );
    assert_eq!(
        ws.apply(Command::Paste {
            at: at_cart(),
            cues: vec![memo(5), g],
        }),
        Err(CommandError::GroupInCart(id(4)))
    );
    assert_eq!(
        ws.apply(Command::ReparentCue {
            id: id(2),
            to: at_cart(),
        }),
        Err(CommandError::GroupInCart(id(2)))
    );
    // A clipboard holding a group pasted into the cart is refused too.
    let clip = prepare_paste(&ws, &[ws.cue_lists[0].cues[0].clone()], || id(50)).unwrap();
    assert!(matches!(
        ws.apply(Command::Paste {
            at: at_cart(),
            cues: clip,
        }),
        Err(CommandError::GroupInCart(_))
    ));
    assert!(ws.cue_lists[1].cues.is_empty());
    // The group's child may go, on its own.
    ws.apply(Command::ReparentCue {
        id: id(3),
        to: at_cart(),
    })
    .unwrap();
    assert_eq!(tile_of(&ws, 3), Some(tile(1, 1)));
}

#[test]
fn a_cue_moved_into_a_cart_lands_as_do_not_continue_and_undo_restores_it() {
    let mut ws = with_cart(vec![
        timed(memo(2), 0.0, 1.0, ContinueMode::AutoContinue),
        memo(3),
    ]);
    undo_redo_exact(
        &mut ws,
        Command::ReparentCue {
            id: id(2),
            to: at_cart(),
        },
    );
    ws.apply(Command::ReparentCue {
        id: id(2),
        to: at_cart(),
    })
    .unwrap();
    let moved = ws.find_cue(id(2)).unwrap();
    assert_eq!(moved.continue_mode, ContinueMode::DoNotContinue);
    assert_eq!(moved.cart_position, Some(tile(1, 1)));
    // Added or pasted with a continue mode: cleared the same way.
    let follow = timed(memo(4), 0.0, 0.0, ContinueMode::AutoFollow);
    add(&mut ws, follow.clone()).unwrap();
    ws.apply(Command::Paste {
        at: at_cart(),
        cues: vec![Cue {
            id: id(5),
            ..follow
        }],
    })
    .unwrap();
    for n in [4, 5] {
        assert_eq!(
            ws.find_cue(id(n)).unwrap().continue_mode,
            ContinueMode::DoNotContinue
        );
    }
    assert!(validate(&ws).is_empty());
}

#[test]
fn a_cue_leaving_a_cart_keeps_no_tile_and_undo_puts_it_back_on_its_own() {
    let mut ws = with_cart(vec![]);
    add(&mut ws, placed(memo(2), 2, 2)).unwrap();
    add(&mut ws, placed(memo(3), 1, 1)).unwrap();
    undo_redo_exact(
        &mut ws,
        Command::ReparentCue {
            id: id(2),
            to: at_list(),
        },
    );
    ws.apply(Command::ReparentCue {
        id: id(2),
        to: at_list(),
    })
    .unwrap();
    assert_eq!(tile_of(&ws, 2), None);
    // Pasted into a list, a copy from a cart has no tile either.
    ws.apply(Command::Paste {
        at: at_list(),
        cues: vec![placed(memo(4), 1, 2)],
    })
    .unwrap();
    assert_eq!(tile_of(&ws, 4), None);
    assert!(validate(&ws).is_empty());
}

#[test]
fn a_cart_cue_cannot_be_set_to_continue_alone_or_in_a_batch() {
    let mut ws = with_cart(vec![memo(2)]);
    add(&mut ws, memo(3)).unwrap();
    let continue_ = |value| CueProperty::ContinueMode { value };
    assert_eq!(
        ws.apply(Command::SetCueProperty {
            id: id(3),
            property: continue_(ContinueMode::AutoFollow),
        }),
        Err(CommandError::ContinueInCart(id(3)))
    );
    let before = ws.clone();
    assert!(
        ws.apply(Command::BatchSet {
            ids: vec![id(2), id(3)],
            property: continue_(ContinueMode::AutoContinue),
        })
        .is_err()
    );
    assert_eq!(ws, before);
    // "Do not continue" is no change, not a refusal.
    ws.apply(Command::SetCueProperty {
        id: id(3),
        property: continue_(ContinueMode::DoNotContinue),
    })
    .unwrap();
}

#[test]
fn move_copy_paste_and_delete_tiles() {
    let mut ws = with_cart(vec![]);
    for (n, (row, column)) in [(2, (1, 1)), (3, (1, 2)), (4, (2, 1))] {
        add(&mut ws, placed(memo(n), row, column)).unwrap();
    }
    // A drag to an empty tile moves the cue.
    undo_redo_exact(
        &mut ws,
        Command::MoveCartCue {
            id: id(2),
            to: tile(2, 2),
        },
    );
    ws.apply(Command::MoveCartCue {
        id: id(2),
        to: tile(2, 2),
    })
    .unwrap();
    assert_eq!(tile_of(&ws, 2), Some(tile(2, 2)));
    // An occupied tile is refused: no swap, no loss.
    let before = ws.clone();
    assert_eq!(
        ws.apply(Command::MoveCartCue {
            id: id(2),
            to: tile(1, 2),
        }),
        Err(CommandError::CartTileTaken(id(3)))
    );
    assert!(matches!(
        ws.apply(Command::MoveCartCue {
            id: id(2),
            to: tile(3, 1),
        }),
        Err(CommandError::InvalidValue(_))
    ));
    assert_eq!(ws, before);
    // Its own tile: no change.
    assert_eq!(
        ws.apply(Command::MoveCartCue {
            id: id(2),
            to: tile(2, 2),
        }),
        Ok(Command::Transaction { commands: vec![] })
    );
    // Swap, and its undo.
    undo_redo_exact(&mut ws, Command::SwapCartCues { a: id(2), b: id(3) });
    assert_eq!(tile_of(&ws, 2), Some(tile(1, 2)));
    assert_eq!(tile_of(&ws, 3), Some(tile(2, 2)));
    // Delete, and Undo restores place, number and state.
    undo_redo_exact(&mut ws, Command::RemoveCue { id: id(4) });
    // A cue not on a cart's tile has nothing to move.
    let mut ws = with_cart(vec![memo(7)]);
    assert_eq!(
        ws.apply(Command::MoveCartCue {
            id: id(7),
            to: tile(1, 1),
        }),
        Err(CommandError::NotInCart(id(7)))
    );
}

#[test]
fn cart_inspector_grid_size_holds_its_limits_and_never_cuts_a_cue() {
    let mut ws = with_cart(vec![]);
    add(&mut ws, placed(memo(2), 2, 2)).unwrap();
    for bad in [grid(0, 2), grid(2, 0), grid(16, 2), grid(2, 16)] {
        assert!(matches!(
            ws.apply(Command::SetCartGrid {
                id: cart(),
                grid: bad,
            }),
            Err(CommandError::InvalidValue(_))
        ));
    }
    let before = ws.clone();
    assert_eq!(
        ws.apply(Command::SetCartGrid {
            id: cart(),
            grid: grid(1, 15),
        }),
        Err(CommandError::CartTooSmall {
            cue: id(2),
            label: "memo cue with no number or name".into(),
        })
    );
    assert_eq!(ws, before);
    undo_redo_exact(
        &mut ws,
        Command::SetCartGrid {
            id: cart(),
            grid: grid(15, 15),
        },
    );
    ws.apply(Command::MoveCartCue {
        id: id(2),
        to: tile(1, 1),
    })
    .unwrap();
    ws.apply(Command::SetCartGrid {
        id: cart(),
        grid: grid(1, 1),
    })
    .unwrap();
    assert_eq!(ws.cue_lists[1].cart, Some(grid(1, 1)));
    // A list is not a cart.
    assert_eq!(
        ws.apply(Command::SetCartGrid {
            id: list(),
            grid: grid(2, 2),
        }),
        Err(CommandError::NotACart(list()))
    );
    // Steps of one gesture (a stepper held down) are one undo step.
    let mut history = History::new();
    for g in [grid(2, 2), grid(3, 3), grid(4, 5)] {
        history
            .execute_coalescing(
                &mut ws,
                Command::SetCartGrid {
                    id: cart(),
                    grid: g,
                },
                Some("grid"),
            )
            .unwrap();
    }
    history.undo(&mut ws).unwrap();
    assert_eq!(ws.cue_lists[1].cart, Some(grid(1, 1)));
    assert!(!history.can_undo());
}

#[test]
fn a_refused_grid_names_the_cue_by_its_number_and_name_in_a_whole_sentence() {
    let mut ws = with_cart(vec![]);
    let named = Cue {
        number: Some("16".into()),
        name: "Applause".into(),
        ..memo(2)
    };
    add(&mut ws, placed(named, 2, 2)).unwrap();
    let refusal = ws
        .apply(Command::SetCartGrid {
            id: cart(),
            grid: grid(1, 2),
        })
        .unwrap_err();
    assert_eq!(
        refusal.to_string(),
        "the cart's grid would leave cue 16 “Applause” off it. Move or delete that cue first."
    );
    assert!(!refusal.to_string().contains(&id(2).to_string()), "no id");
    // Only a number, or only a name.
    ws.find_cue_mut(id(2)).unwrap().name.clear();
    let refusal = ws.apply(Command::SetCartGrid {
        id: cart(),
        grid: grid(1, 2),
    });
    assert!(matches!(refusal, Err(CommandError::CartTooSmall { label, .. }) if label == "cue 16"));
    ws.find_cue_mut(id(2)).unwrap().number = None;
    ws.find_cue_mut(id(2)).unwrap().name = "Applause".into();
    let refusal = ws.apply(Command::SetCartGrid {
        id: cart(),
        grid: grid(1, 2),
    });
    assert!(
        matches!(refusal, Err(CommandError::CartTooSmall { label, .. }) if label == "cue “Applause”")
    );
}

#[test]
fn deleting_a_cart_with_cues_is_one_undo_step_and_the_last_list_stays() {
    let mut ws = with_cart(vec![memo(2)]);
    add(&mut ws, placed(memo(3), 2, 1)).unwrap();
    ws.apply(Command::SetCueListNumber {
        id: cart(),
        number: Some("C".into()),
    })
    .unwrap();
    let with = ws.clone();
    // The only list that is not a cart is never removed, a cart beside it or not, and the
    // refusal says why when a cart is there too.
    let refused = ws.apply(Command::RemoveCueList { id: list() });
    assert_eq!(refused, Err(CommandError::LastCueList(list())));
    let text = refused.unwrap_err().to_string();
    assert!(
        text.ends_with("is the last list that is not a cart"),
        "{text}"
    );
    undo_redo_exact(&mut ws, Command::RemoveCueList { id: cart() });
    assert!(ws.cue_lists.iter().all(|l| !l.is_cart()));
    assert!(ws.find_cue(id(3)).is_none());
    let mut ws2 = with;
    let back = ws2.apply(Command::RemoveCueList { id: cart() }).unwrap();
    ws2.apply(back).unwrap();
    assert_eq!(ws2.cue_lists[1].cart, Some(grid(2, 2)));
    assert_eq!(tile_of(&ws2, 3), Some(tile(2, 1)));
    assert_eq!(ws2.cue_lists[1].number.as_deref(), Some("C"));
    assert_eq!(
        ws.apply(Command::RemoveCueList { id: list() }),
        Err(CommandError::LastCueList(list()))
    );
}

#[test]
fn a_cart_file_with_bad_sizes_tiles_and_modes_loads_repaired_with_warnings() {
    let mut ws = workspace(vec![
        placed(memo(2), 1, 1),
        cue(3, group(vec![placed(memo(4), 1, 1)])),
    ]);
    ws.cue_lists.push(CueList {
        id: cart(),
        name: "Cart".into(),
        number: None,
        cues: vec![
            placed(memo(5), 1, 1),
            // The same tile as cue 5.
            placed(memo(6), 1, 1),
            // Off the grid once clamped.
            placed(memo(7), 40, 1),
            // No tile, and a continue mode.
            timed(memo(8), 0.0, 0.0, ContinueMode::AutoFollow),
        ],
        timecode: Default::default(),
        cart: Some(grid(0, 99)),
        settings: Default::default(),
    });
    let loaded = load_show(&show_text(&ws)).unwrap();
    let fields: Vec<_> = loaded
        .warnings
        .iter()
        .filter_map(|w| match w.kind {
            IssueKind::InvalidValue { field } => Some((w.cue_id, field)),
            _ => None,
        })
        .collect();
    for expected in [
        (Some(id(2)), "cart_position"),
        (Some(id(4)), "cart_position"),
        (None, "cart.rows"),
        (None, "cart.columns"),
        (Some(id(6)), "cart_position"),
        (Some(id(7)), "cart_position"),
        (Some(id(8)), "cart_position"),
        (Some(id(8)), "continue_mode"),
    ] {
        assert!(fields.contains(&expected), "{expected:?} in {fields:?}");
    }
    let got = loaded.workspace;
    let c = &got.cue_lists[1];
    assert_eq!(c.cart, Some(grid(1, 15)));
    let tiles: Vec<_> = c.cues.iter().map(|q| q.cart_position).collect();
    assert_eq!(
        tiles,
        [
            Some(tile(1, 1)),
            Some(tile(1, 2)),
            Some(tile(1, 3)),
            Some(tile(1, 4))
        ]
    );
    assert_eq!(c.cues[3].continue_mode, ContinueMode::DoNotContinue);
    assert_eq!(got.find_cue(id(2)).unwrap().cart_position, None);
    assert_eq!(got.find_cue(id(4)).unwrap().cart_position, None);
    // What loaded is valid as it stands, and saves and loads back the same.
    assert!(validate(&got).is_empty());
    let again = load_show(&save_show(&got).unwrap()).unwrap();
    assert!(again.warnings.is_empty());
    assert_eq!(again.workspace, got);
}

#[test]
fn a_cart_too_small_for_its_cues_grows_rows_first() {
    let mut ws = workspace(vec![]);
    ws.cue_lists.push(CueList {
        id: cart(),
        name: "Cart".into(),
        number: None,
        cues: (2..20).map(memo).collect(),
        timecode: Default::default(),
        cart: Some(grid(1, 1)),
        settings: Default::default(),
    });
    let got = load_show(&show_text(&ws)).unwrap().workspace;
    assert_eq!(got.cue_lists[1].cart, Some(grid(15, 2)));
    assert!(validate(&got).is_empty());
}

#[test]
fn a_cart_holding_a_group_or_too_many_cues_opens_as_a_cue_list() {
    for cues in [
        vec![placed(memo(2), 1, 1), cue(3, group(vec![memo(4)]))],
        (2..(2 + MAX_CART_CUES as u128 + 1)).map(memo).collect(),
    ] {
        let count = cues.len();
        let mut ws = workspace(vec![]);
        ws.cue_lists.push(CueList {
            id: cart(),
            name: "Cart".into(),
            number: None,
            cues,
            timecode: Default::default(),
            cart: Some(grid(15, 15)),
            settings: Default::default(),
        });
        let loaded = load_show(&show_text(&ws)).unwrap();
        assert!(
            loaded
                .warnings
                .iter()
                .any(|w| w.kind == IssueKind::CartOpenedAsList { list: cart() })
        );
        let list = &loaded.workspace.cue_lists[1];
        assert_eq!(list.cart, None);
        assert_eq!(list.cues.len(), count);
        assert!(list.cues.iter().all(|c| c.cart_position.is_none()));
        assert!(validate(&loaded.workspace).is_empty());
    }
}

#[test]
fn osc_and_show_file_round_trip_keeps_the_grid_and_tiles() {
    let mut ws = with_cart(vec![]);
    ws.apply(Command::SetCartGrid {
        id: cart(),
        grid: grid(3, 5),
    })
    .unwrap();
    add(&mut ws, placed(memo(2), 3, 5)).unwrap();
    ws.apply(Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::CartTileSize {
            value: RowSize::Large,
        },
    })
    .unwrap();
    let text = save_show(&ws).unwrap();
    let loaded = load_show(&text).unwrap();
    assert!(loaded.warnings.is_empty());
    assert_eq!(loaded.workspace, ws);
    assert!(text.contains("\"cart_tile_size\": \"large\""));
}

// ----- The cue engine -------------------------------------------------------------------------

fn cart_rig(cues: Vec<Cue>) -> Rig {
    let mut ws = workspace(vec![memo(1)]);
    ws.cue_lists.push(CueList {
        id: cart(),
        name: "Cart".into(),
        number: None,
        cues,
        timecode: Default::default(),
        cart: Some(grid(4, 4)),
        settings: Default::default(),
    });
    Rig::on(ws, EngineConfig::new(RATE, 0, 1).unwrap())
}

#[test]
fn a_cart_has_no_playhead_and_go_on_it_starts_nothing() {
    let mut rig = cart_rig(vec![placed(wait(2, 10.0), 1, 1)]);
    assert_eq!(rig.engine.playhead(cart()), None);
    assert_eq!(rig.engine.playhead(list()), Some(id(1)));
    let out = rig.at(10, Input::Go { list: cart() });
    assert!(out.iter().any(|a| matches!(
        a,
        Action::GoIgnored {
            list,
            reason: GoIgnoredReason::NoCue
        } if *list == cart()
    )));
    assert_eq!(rig.state(2), CueState::Idle);
    assert!(
        !out.iter()
            .any(|a| matches!(a, Action::PlayheadChanged { list, .. } if *list == cart()))
    );
}

#[test]
fn fire_a_tile_by_click_starts_it_and_a_second_click_follows_its_setting() {
    let mut rig = cart_rig(vec![
        placed(wait(2, 10.0), 1, 1),
        placed(wait(3, 10.0), 1, 2),
    ]);
    rig.start(10, 2);
    assert_eq!(rig.state(2), CueState::Running);
    assert_eq!(rig.state(3), CueState::Idle);
    // Nothing by default: still running from its first start.
    let out = rig.start(20, 2);
    assert!(
        warnings(&out)
            .iter()
            .any(|w| matches!(w, EngineWarning::TriggerIgnored { .. }))
    );
    assert_eq!(rig.state(2), CueState::Running);
    // The list's playhead is where it was.
    assert_eq!(rig.engine.playhead(list()), Some(id(1)));
}
