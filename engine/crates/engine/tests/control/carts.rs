// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Carts (CL-04) through the control loop: what each flow of the cart issue asks of the engine,
//! with real media and the offline device. A test is named after its flow and covers what the
//! engine does in it; what the apps draw is theirs.

use crate::show::*;
use crate::video_effects::{Rig, movie, video_cue};
use openlab_core::protocol::{
    ClientMessage, ErrorCode, Outcome, RuntimeChange, ServerMessage, TransportAction, Upsert,
    WireWarning,
};
use openlab_core::{
    CartGrid, CartPosition, Command, ContinueMode, Cue, CueId, CueKind, CueList, CueListId,
    CueProperty, CueState, Hotkey, Modifiers, Position, RowSize, SecondTrigger, Workspace,
    WorkspaceSetting,
};
use openlab_engine::control::offline::OfflineShow;
use serde_json::json;
use uuid::Uuid;

fn cart() -> CueListId {
    CueListId(Uuid::from_u128(950))
}

fn tile(row: u16, column: u16) -> CartPosition {
    CartPosition { row, column }
}

fn on(mut c: Cue, row: u16, column: u16) -> Cue {
    c.cart_position = Some(tile(row, column));
    c
}

/// A list holding `list_cues`, then a 4 x 4 cart holding `cart_cues`.
fn with_cart(list_cues: Vec<Cue>, cart_cues: Vec<Cue>) -> Workspace {
    let mut ws = workspace(list_cues);
    ws.cue_lists.push(CueList {
        id: cart(),
        name: "Cue Cart".into(),
        number: None,
        cues: cart_cues,
        timecode: Default::default(),
        cart: Some(CartGrid::default()),
        settings: Default::default(),
    });
    ws
}

fn tone() -> std::path::PathBuf {
    wav(&dc(48_000, 0.25))
}

fn send(s: &mut OfflineShow, command: Command) -> Vec<ServerMessage> {
    let id = s.request_id();
    s.send(ClientMessage::Command {
        id,
        command: Box::new(command),
        coalesce: None,
    })
}

fn ok(s: &mut OfflineShow, command: Command) -> Vec<ServerMessage> {
    let replies = send(s, command);
    assert_eq!(refusal(&replies), None, "{replies:?}");
    replies
}

fn undo(s: &mut OfflineShow) {
    let id = s.request_id();
    let replies = s.send(ClientMessage::Undo { id });
    assert_eq!(refusal(&replies), None, "{replies:?}");
}

/// The refusal message of a reply, if the command was refused.
fn refusal(replies: &[ServerMessage]) -> Option<String> {
    replies.iter().find_map(|m| match m {
        ServerMessage::Result {
            outcome: Outcome::Error(e),
            ..
        } => {
            assert_eq!(e.code, ErrorCode::CommandRefused, "{e:?}");
            Some(e.message.clone())
        }
        _ => None,
    })
}

fn tile_of(s: &OfflineShow, n: u128) -> Option<CartPosition> {
    s.control()
        .workspace()
        .find_cue(id(n))
        .unwrap()
        .cart_position
}

fn state(s: &OfflineShow, n: u128) -> CueState {
    s.control().engine().state(id(n))
}

fn key(name: &str) -> Hotkey {
    Hotkey {
        key: name.into(),
        modifiers: Modifiers::default(),
    }
}

fn go_on(s: &mut OfflineShow, list: CueListId) -> Vec<ServerMessage> {
    s.transport(TransportAction::Go {
        list,
        audition: false,
    })
}

/// Flow "Create a cart from the sidebar": a new cart is 4 x 4 and empty, clients are told of it
/// as a list with a grid, it has no playhead, and GO on it starts nothing.
#[test]
fn create_a_cart_from_the_sidebar() {
    let mut s = show(workspace(vec![cue(1, CueKind::Memo)]));
    let command: Command = serde_json::from_value(serde_json::json!({
        "type": "add_cart", "index": 1, "id": cart(), "name": "Cue Cart",
    }))
    .unwrap();
    ok(&mut s, command);
    let replies = s.take_outbound();
    let told = replies.iter().any(|m| match m {
        ServerMessage::ModelChanged { upserts, .. } => upserts.iter().any(|u| {
            matches!(u, Upsert::CueList { id, name, cart: Some(g), .. }
                if *id == cart() && name == "Cue Cart" && *g == CartGrid { rows: 4, columns: 4 })
        }),
        _ => false,
    });
    assert!(told, "{replies:?}");
    let ws = s.control().workspace();
    assert!(ws.cue_lists[1].is_cart() && ws.cue_lists[1].cues.is_empty());
    assert_eq!(s.control().engine().playhead(cart()), None);
    // The list's playhead is where it was; GO on the cart is ignored, with no cue.
    assert_eq!(s.control().engine().playhead(list_id()), Some(id(1)));
    go_on(&mut s, cart());
    s.run(BLOCK);
    let out = s.take_outbound();
    assert!(
        warnings(&out)
            .iter()
            .any(|w| matches!(w, WireWarning::GoIgnored { .. })),
        "{out:?}"
    );
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// Flow "Add a cue to a tile": a cue added at a tile lands there; one added with no tile, or
/// at a taken one, takes the first free tile; an Audio cue for a dropped file is an Audio cue
/// like any other.
#[test]
fn add_a_cue_to_a_tile() {
    let path = tone();
    let mut s = show(with_cart(vec![cue(1, CueKind::Memo)], vec![]));
    let at = Position {
        list: cart(),
        parent: None,
        index: 0,
    };
    let add = |c: Cue| Command::AddCue {
        at: at.clone(),
        cue: c,
        auto_number: false,
    };
    ok(&mut s, add(on(audio(2, &path, 0), 3, 4)));
    ok(&mut s, add(cue(3, CueKind::Memo)));
    ok(&mut s, add(on(cue(4, CueKind::Memo), 3, 4)));
    assert_eq!(tile_of(&s, 2), Some(tile(3, 4)));
    assert_eq!(tile_of(&s, 3), Some(tile(1, 1)));
    assert_eq!(tile_of(&s, 4), Some(tile(1, 2)));
    s.transport(TransportAction::Start {
        cue: id(2),
        audition: false,
    });
    s.run(BLOCK);
    assert_eq!(state(&s, 2), CueState::Running);
}

/// Flow "Fire a tile by click": the tile's cue starts and plays, the other tiles and the list
/// are left alone, a second start does what the cue's second trigger says (nothing by default,
/// a stop when set), and a broken cue in a cart is broken with its reason.
#[test]
fn fire_a_tile_by_click() {
    let path = tone();
    let mut stop_twice = on(audio(3, &path, 0), 1, 2);
    stop_twice.second_trigger = SecondTrigger::Stop;
    let mut broken = on(audio(4, &path, 0), 1, 3);
    if let CueKind::Audio { patch, .. } = &mut broken.kind {
        *patch = openlab_core::PatchId(Uuid::from_u128(999));
    }
    let mut s = show(with_cart(
        vec![cue(1, CueKind::Memo)],
        vec![on(audio(2, &path, 0), 1, 1), stop_twice, broken],
    ));
    let at = start(&mut s, 2) as usize;
    s.run(1000);
    assert_eq!(state(&s, 2), CueState::Running);
    assert_eq!(state(&s, 3), CueState::Idle);
    assert_eq!(s.control().engine().playhead(list_id()), Some(id(1)));
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    // Again while it plays: nothing by default.
    s.take_outbound();
    s.transport(TransportAction::Start {
        cue: id(2),
        audition: false,
    });
    s.run(BLOCK);
    let out = s.take_outbound();
    assert!(
        warnings(&out)
            .iter()
            .any(|w| matches!(w, WireWarning::TriggerIgnored { .. })),
        "{out:?}"
    );
    assert_eq!(state(&s, 2), CueState::Running);
    assert_eq!(s.control().live_voices(), 1);
    // A cue set to stop on a second trigger stops.
    start(&mut s, 3);
    s.run(BLOCK);
    assert_eq!(state(&s, 3), CueState::Running);
    start(&mut s, 3);
    run_until_idle(&mut s, id(3), 48_000);
    // A broken cue is broken and says why (the reason its tooltip gives); a start plays nothing.
    let voices = s.control().live_voices();
    s.transport(TransportAction::Start {
        cue: id(4),
        audition: false,
    });
    s.run(BLOCK);
    assert_eq!(state(&s, 4), CueState::Broken);
    assert_eq!(s.control().live_voices(), voices);
    let snapshot = s.control().snapshot();
    assert!(
        snapshot
            .problems
            .iter()
            .any(|p| p.cue == id(4) && !p.problems.is_empty()),
        "{:?}",
        snapshot.problems
    );
}

/// Flow "Fire by key, Preview, and Space": a start (the GO key on a selected tile) and a preview
/// play the cart's cue and move no playhead; its hotkey fires it whichever list is active, and
/// in Show Mode its tiles still fire.
#[test]
fn fire_by_key_preview_and_space() {
    let path = tone();
    let mut hot = on(audio(3, &path, 0), 1, 2);
    hot.triggers.hotkey = Some(key("h"));
    let mut s = show(with_cart(
        vec![cue(1, CueKind::Memo)],
        vec![on(audio(2, &path, 0), 1, 1), hot],
    ));
    // A preview plays the cue outside the show: a voice, no cue state, no playhead move.
    let at = s.now() as usize;
    s.transport(TransportAction::Preview {
        cue: id(2),
        audition: false,
    });
    s.run(1000);
    assert_eq!(s.control().live_voices(), 1);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    assert_eq!(state(&s, 2), CueState::Idle);
    assert_eq!(s.control().engine().playhead(list_id()), Some(id(1)));
    s.transport(TransportAction::StopPreview { cue: None });
    s.run(1000);
    assert_eq!(s.control().live_voices(), 0);
    // The list is the active one; the cart's hotkey still fires its cue.
    go_on(&mut s, list_id());
    s.hotkey(&key("h"));
    s.run(BLOCK);
    assert_eq!(state(&s, 3), CueState::Running);
    s.transport(TransportAction::HardStop { cue: id(3) });
    run_until_idle(&mut s, id(3), 48_000);
    // In Show Mode the tiles still fire.
    let rid = s.request_id();
    s.send(ClientMessage::Request {
        id: rid,
        request: openlab_core::protocol::Request::SetShowMode { on: true },
    });
    start(&mut s, 2);
    s.run(BLOCK);
    assert_eq!(state(&s, 2), CueState::Running);
}

/// Flow "Second trigger on release": with the option on, pressing the hotkey (or the tile) starts
/// the cue and releasing it does the second trigger (here a stop); with it off, releasing does
/// nothing.
#[test]
fn second_trigger_on_release() {
    let path = tone();
    let mut held = on(audio(2, &path, 0), 1, 1);
    held.triggers.hotkey = Some(key("a"));
    held.second_trigger = SecondTrigger::Stop;
    held.second_trigger_on_release = true;
    let mut plain = on(audio(3, &path, 1), 1, 2);
    plain.triggers.hotkey = Some(key("b"));
    plain.second_trigger = SecondTrigger::Stop;
    let mut s = show(with_cart(vec![cue(1, CueKind::Memo)], vec![held, plain]));
    s.hotkey(&key("a"));
    s.run(BLOCK);
    assert_eq!(state(&s, 2), CueState::Running);
    s.hotkey_up(&key("a"));
    run_until_idle(&mut s, id(2), 48_000);
    // Held on the tile itself: the press is a start, the release the second trigger.
    start(&mut s, 2);
    s.run(BLOCK);
    assert_eq!(state(&s, 2), CueState::Running);
    s.transport(TransportAction::TriggerReleased { cue: id(2) });
    run_until_idle(&mut s, id(2), 48_000);
    s.hotkey(&key("b"));
    s.run(BLOCK);
    s.hotkey_up(&key("b"));
    s.run(BLOCK);
    assert_eq!(state(&s, 3), CueState::Running);
}

/// Flow "Move, copy, paste and delete tiles": a move to an empty tile moves the cue, one to a
/// taken tile is refused with nothing changed, a paste goes to the tile asked for or the first
/// free one, a delete removes, and each undo puts back the place, number and state.
#[test]
fn move_copy_paste_and_delete_tiles() {
    let mut s = show(with_cart(
        vec![cue(1, CueKind::Memo)],
        vec![
            on(cue(2, CueKind::Memo), 1, 1),
            on(cue(3, CueKind::Memo), 1, 2),
            on(cue(4, CueKind::Memo), 2, 1),
        ],
    ));
    let before = s.control().workspace().clone();
    ok(
        &mut s,
        Command::MoveCartCue {
            id: id(2),
            to: tile(4, 4),
        },
    );
    assert_eq!(tile_of(&s, 2), Some(tile(4, 4)));
    let taken = s.control().workspace().clone();
    let refused = send(
        &mut s,
        Command::MoveCartCue {
            id: id(2),
            to: tile(1, 2),
        },
    );
    assert!(refusal(&refused).is_some(), "{refused:?}");
    assert_eq!(s.control().workspace(), &taken);
    undo(&mut s);
    assert_eq!(s.control().workspace(), &before);
    // Copy cue 3 and paste: once at an empty tile, once with no tile (the first free one).
    let source = s.control().workspace().find_cue(id(3)).unwrap().clone();
    let mut fresh = 100;
    let mut copies = openlab_core::prepare_paste(s.control().workspace(), &[source], || {
        fresh += 1;
        CueId(Uuid::from_u128(fresh))
    })
    .unwrap();
    copies[0].cart_position = Some(tile(3, 3));
    let at = Position {
        list: cart(),
        parent: None,
        index: 3,
    };
    ok(
        &mut s,
        Command::Paste {
            at: at.clone(),
            cues: copies.clone(),
        },
    );
    let pasted = copies[0].id;
    let find = |s: &OfflineShow, id: CueId| s.control().workspace().find_cue(id).cloned();
    assert_eq!(find(&s, pasted).unwrap().cart_position, Some(tile(3, 3)));
    undo(&mut s);
    assert!(find(&s, pasted).is_none());
    copies[0].cart_position = None;
    ok(&mut s, Command::Paste { at, cues: copies });
    assert_eq!(find(&s, pasted).unwrap().cart_position, Some(tile(1, 3)));
    undo(&mut s);
    // Delete, and undo restores place, number and state.
    ok(&mut s, Command::RemoveCue { id: id(4) });
    assert!(find(&s, id(4)).is_none());
    undo(&mut s);
    assert_eq!(s.control().workspace(), &before);
}

/// Flow "Cart inspector: grid size": the grid takes 1 to 15 each way and nothing else, a grid
/// that would cut a cue's tile is refused and the old one kept, and a saved show comes back
/// with its grid; a file with a bad size opens repaired and its cues still fire.
#[test]
fn cart_inspector_grid_size() {
    let mut s = show(with_cart(
        vec![cue(1, CueKind::Memo)],
        vec![on(cue(2, CueKind::Memo), 2, 3)],
    ));
    let grid = |rows, columns| Command::SetCartGrid {
        id: cart(),
        grid: CartGrid { rows, columns },
    };
    let grid_now = |s: &OfflineShow| s.control().workspace().cue_lists[1].cart;
    for (rows, columns) in [(0, 4), (4, 0), (16, 4), (4, 16)] {
        assert!(refusal(&send(&mut s, grid(rows, columns))).is_some());
    }
    let cut = refusal(&send(&mut s, grid(1, 15))).unwrap();
    assert!(cut.contains("cart"), "{cut}");
    assert_eq!(grid_now(&s), Some(CartGrid::default()));
    ok(&mut s, grid(15, 15));
    ok(&mut s, grid(2, 3));
    assert_eq!(
        grid_now(&s),
        Some(CartGrid {
            rows: 2,
            columns: 3
        })
    );
    // Saved and opened again: the same grid and tile.
    let text = openlab_core::save_show(s.control().workspace()).unwrap();
    let loaded = openlab_core::load_show(&text).unwrap();
    assert!(loaded.warnings.is_empty());
    let s = show(loaded.workspace);
    assert_eq!(
        grid_now(&s),
        Some(CartGrid {
            rows: 2,
            columns: 3
        })
    );
    assert_eq!(tile_of(&s, 2), Some(tile(2, 3)));
    // A file with a bad size: opened repaired, with a warning.
    let text = text.replace(r#""rows": 2"#, r#""rows": 99"#);
    let loaded = openlab_core::load_show(&text).unwrap();
    assert!(!loaded.warnings.is_empty());
    let mut s = show(loaded.workspace);
    assert_eq!(
        grid_now(&s),
        Some(CartGrid {
            rows: 15,
            columns: 3
        })
    );
    start(&mut s, 2);
    assert_eq!(state(&s, 2), CueState::Idle, "a Memo is done at once");
}

/// Flow "Cart inspector: basics and triggers": a cart's number and name are set as a list's; a
/// cue pasted from a list with a continue mode lands as "do not continue", and a cart's cue
/// cannot be set to continue.
#[test]
fn cart_inspector_basics_and_triggers() {
    let mut follow = cue(2, CueKind::Memo);
    follow.continue_mode = ContinueMode::AutoFollow;
    let mut s = show(with_cart(
        vec![cue(1, CueKind::Memo), follow.clone()],
        vec![],
    ));
    ok(
        &mut s,
        Command::SetCueListNumber {
            id: cart(),
            number: Some("C1".into()),
        },
    );
    ok(
        &mut s,
        Command::RenameCueList {
            id: cart(),
            name: "Sound effects".into(),
        },
    );
    let mut copy = follow;
    copy.id = id(20);
    copy.number = Some("20".into());
    ok(
        &mut s,
        Command::Paste {
            at: Position {
                list: cart(),
                parent: None,
                index: 0,
            },
            cues: vec![copy],
        },
    );
    let pasted = s.control().workspace().find_cue(id(20)).unwrap();
    assert_eq!(pasted.continue_mode, ContinueMode::DoNotContinue);
    let refused = send(
        &mut s,
        Command::SetCueProperty {
            id: id(20),
            property: CueProperty::ContinueMode {
                value: ContinueMode::AutoContinue,
            },
        },
    );
    assert!(refusal(&refused).is_some());
    let list = &s.control().workspace().cue_lists[1];
    assert_eq!(
        (list.number.as_deref(), list.name.as_str()),
        (Some("C1"), "Sound effects")
    );
}

/// Flow "Rules for what a cart holds": a Group cue is refused on a cart, a cue moved in with
/// auto-continue lands as "do not continue", and a Start cue in a cart aimed at a list's cue
/// runs that cue and its sequence.
#[test]
fn rules_for_what_a_cart_holds() {
    let path = tone();
    let mut first = audio(1, &path, 0);
    first.continue_mode = ContinueMode::AutoContinue;
    let second = audio(2, &path, 1);
    let mut moving = cue(5, CueKind::Memo);
    moving.continue_mode = ContinueMode::AutoContinue;
    let group = cue(
        6,
        CueKind::Group {
            crossfade: Default::default(),
            mode: openlab_core::GroupMode::Timeline,
            children: vec![],
        },
    );
    let mut s = show(with_cart(
        vec![first, second, moving, group],
        vec![on(
            cue(
                3,
                CueKind::Start {
                    target: Some(id(1)),
                },
            ),
            1,
            1,
        )],
    ));
    let into_cart = |n| Command::ReparentCue {
        id: id(n),
        to: Position {
            list: cart(),
            parent: None,
            index: 1,
        },
    };
    assert!(refusal(&send(&mut s, into_cart(6))).is_some());
    ok(&mut s, into_cart(5));
    let moved = s.control().workspace().find_cue(id(5)).unwrap();
    assert_eq!(moved.continue_mode, ContinueMode::DoNotContinue);
    assert!(moved.cart_position.is_some());
    start(&mut s, 3);
    s.run(BLOCK);
    assert_eq!(state(&s, 1), CueState::Running);
    assert_eq!(state(&s, 2), CueState::Running, "the sequence ran on");
}

/// Flow "Switch and organise carts and lists": a cart with cues is deleted and undo brings it
/// back with its cues; carts reorder as lists do; a hotkey of a cue in a cart that is not shown
/// fires; Stop and Start cues in a list reach a cart's cue.
#[test]
fn switch_and_organise_carts_and_lists() {
    let path = tone();
    let mut hot = on(audio(3, &path, 0), 2, 2);
    hot.triggers.hotkey = Some(key("j"));
    let mut s = show(with_cart(
        vec![
            cue(
                1,
                CueKind::Start {
                    target: Some(id(3)),
                },
            ),
            cue(
                2,
                CueKind::Stop {
                    target: Some(id(3)),
                },
            ),
        ],
        vec![hot],
    ));
    let before = s.control().workspace().clone();
    ok(&mut s, Command::RemoveCueList { id: cart() });
    assert!(s.control().workspace().find_cue(id(3)).is_none());
    undo(&mut s);
    assert_eq!(s.control().workspace(), &before);
    ok(
        &mut s,
        Command::MoveCueList {
            id: cart(),
            index: 0,
        },
    );
    assert_eq!(s.control().workspace().cue_lists[0].id, cart());
    // The last list that is not a cart stays.
    assert!(refusal(&send(&mut s, Command::RemoveCueList { id: list_id() })).is_some());
    s.hotkey(&key("j"));
    s.run(BLOCK);
    assert_eq!(state(&s, 3), CueState::Running);
    start(&mut s, 2);
    run_until_idle(&mut s, id(3), 48_000);
    start(&mut s, 1);
    s.run(BLOCK);
    assert_eq!(state(&s, 3), CueState::Running);
}

/// Flow "Tile size, scrolling and narrow window": the tile size is a workspace setting, saved
/// with the show.
#[test]
fn tile_size_scrolling_and_narrow_window() {
    let mut s = show(with_cart(vec![cue(1, CueKind::Memo)], vec![]));
    for size in [
        RowSize::Small,
        RowSize::Large,
        RowSize::Medium,
        RowSize::Large,
    ] {
        ok(
            &mut s,
            Command::SetWorkspaceSetting {
                setting: WorkspaceSetting::CartTileSize { value: size },
            },
        );
        assert_eq!(s.control().workspace().settings.cart_tile_size, size);
    }
    let text = openlab_core::save_show(s.control().workspace()).unwrap();
    let ws = openlab_core::load_show(&text).unwrap().workspace;
    assert_eq!(ws.settings.cart_tile_size, RowSize::Large);
}

/// Flow "Playing and looping cues in a cart": Pause All, Resume All, Stop All, Panic and
/// Reset All reach a cart's cues as they do a list's.
#[test]
fn playing_and_looping_cues_in_a_cart() {
    let path = tone();
    let mut s = show(with_cart(
        vec![audio(1, &path, 0)],
        vec![on(audio(2, &path, 1), 1, 1)],
    ));
    let both = |s: &OfflineShow| (state(s, 1), state(s, 2));
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(BLOCK);
    assert_eq!(both(&s), (CueState::Running, CueState::Running));
    s.transport(TransportAction::PauseAll);
    s.run(BLOCK);
    assert_eq!(both(&s), (CueState::Paused, CueState::Paused));
    s.transport(TransportAction::ResumeAll);
    s.run(BLOCK);
    assert_eq!(both(&s), (CueState::Running, CueState::Running));
    s.transport(TransportAction::StopAll);
    run_until_idle(&mut s, id(2), 48_000);
    run_until_idle(&mut s, id(1), 48_000);
    start(&mut s, 2);
    s.run(BLOCK);
    s.panic_all();
    run_until_idle(&mut s, id(2), 48_000);
    start(&mut s, 2);
    s.run(BLOCK);
    s.transport(TransportAction::ResetAll);
    run_until_idle(&mut s, id(2), 48_000);
    s.run(4800);
    assert_eq!(s.control().live_voices(), 0);
    // Reset All leaves the cart without a playhead.
    assert_eq!(s.control().engine().playhead(cart()), None);
}

/// Flow "Playing and looping cues in a cart", with a movie on the tile: its picture and its sound
/// play, hold and go on together, it ends with its movie, and set to loop it plays on past its
/// length until it is stopped.
#[test]
fn a_movie_on_a_tile_plays_pauses_and_loops() {
    let mut rig = Rig::new(vec![], true);
    rig.command(Command::AddCart {
        index: 1,
        id: cart(),
        name: "Cue Cart".into(),
        grid: CartGrid::default(),
    });
    // One second of movie, sounding for its first half.
    rig.command(Command::AddCue {
        at: Position {
            list: cart(),
            parent: None,
            index: 0,
        },
        cue: on(video_cue(1, &movie(), json!([])), 2, 3),
        auto_number: false,
    });
    rig.s.settle_media();
    let second = u64::from(RATE);
    let sounds = |rig: &Rig| {
        let heard = rig.s.channel(0);
        first_nonzero(&heard[heard.len() - 400..]).is_some()
    };
    let one = id(1);

    let at = start(&mut rig.s, 1);
    rig.s.run(1600);
    assert_eq!(rig.state(1), CueState::Running);
    assert!(sounds(&rig));
    rig.s.transport(TransportAction::Pause { cue: one });
    let paused = rig.s.now();
    rig.s.run(second * 2);
    assert_eq!(rig.state(1), CueState::Paused);
    assert!(!sounds(&rig));
    rig.s.transport(TransportAction::Resume { cue: one });
    let resumed = rig.s.now();
    rig.s.run(1600);
    assert_eq!(rig.state(1), CueState::Running);
    assert!(sounds(&rig));
    let into = paused - at;
    let told = rig.plays_and_pauses();
    assert_eq!(told, [[(at, 0), (paused, into), (resumed, into)]]);
    let ended = run_until_idle(&mut rig.s, one, second);
    assert!(
        ended.abs_diff(resumed + second - into) <= 2 * BLOCK,
        "{ended}"
    );

    let forever = json!({ "last_slice_play_count": 0 });
    let value = forever.as_object().cloned().unwrap();
    rig.edit(1, CueProperty::KindFields { value });
    start(&mut rig.s, 1);
    // A quarter into its third pass, which sounds as the first did.
    rig.s.run(second * 9 / 4);
    assert_eq!(rig.state(1), CueState::Running);
    assert!(sounds(&rig));
    rig.s.transport(TransportAction::Pause { cue: one });
    rig.s.run(second);
    assert!(!sounds(&rig));
    rig.s.transport(TransportAction::Resume { cue: one });
    rig.s.run(1600);
    assert_eq!(rig.state(1), CueState::Running);
    assert!(sounds(&rig), "on in the pass it was paused in");
    rig.s.transport(TransportAction::HardStop { cue: one });
    rig.s.run(second);
    assert_eq!(rig.state(1), CueState::Idle);
    assert!(!sounds(&rig));
    assert_eq!(rig.s.control().pictures_live(), 0);
}

/// A cart's cues have no playhead to be primed near, so they are kept primed for themselves (as
/// a cue with a hotkey is): a tile click plays from the prime, not from a cold open of the file.
#[test]
fn a_carts_cues_are_kept_primed_so_a_tile_plays_from_the_prime() {
    let path = tone();
    let mut s = show(with_cart(
        vec![cue(1, CueKind::Memo)],
        vec![on(audio(2, &path, 0), 1, 1)],
    ));
    s.run(BLOCK * 40);
    assert_eq!(s.control().primed(), vec![id(2)]);
    let hits = s.control().prime_hits();
    start(&mut s, 2);
    s.run(BLOCK * 4);
    assert_eq!(
        s.control().prime_hits(),
        hits + 1,
        "the tile played from its prime"
    );
}

fn second() -> CueListId {
    CueListId(Uuid::from_u128(951))
}

/// A main list of Wait cues 1 and 2 and a second list of 11 and 12, its own hotkey F5.
fn with_keyed_list() -> Workspace {
    let long = |n| cue(n, CueKind::Wait { duration: 60.0 });
    let mut ws = workspace(vec![long(1), long(2)]);
    let mut list = CueList {
        id: second(),
        name: "Effects".into(),
        number: None,
        cues: vec![long(11), long(12)],
        timecode: Default::default(),
        cart: None,
        settings: Default::default(),
    };
    list.settings.triggers.hotkey = Some(key("f5"));
    list.settings.triggers.hotkey_enabled = true;
    ws.cue_lists.push(list);
    ws
}

/// A list's hotkey is a GO on it, in Edit Mode and in Show Mode; clients are told the playhead
/// moved by a trigger; the MIDI and OSC GO stay on the list they acted on.
#[test]
fn a_lists_hotkey_is_a_go_on_it_and_the_active_list_stays() {
    let mut s = show(with_keyed_list());
    s.take_outbound();
    s.hotkey(&key("f5"));
    assert_eq!(state(&s, 11), CueState::Running);
    assert_eq!(state(&s, 1), CueState::Idle);
    let moved = s.take_outbound().iter().any(|m| match m {
        ServerMessage::Runtime { changes, .. } => changes.iter().any(|c| {
            matches!(c, RuntimeChange::Playhead { list, cue, active: false, .. }
                if *list == second() && *cue == Some(id(12)))
        }),
        _ => false,
    });
    assert!(moved, "the move is told as a trigger's");
    let rid = s.request_id();
    s.send(ClientMessage::Request {
        id: rid,
        request: openlab_core::protocol::Request::SetShowMode { on: true },
    });
    s.hotkey(&key("f5"));
    assert_eq!(state(&s, 12), CueState::Running);
}

/// One key on a list and on a cue of it is one thing to that cue: the press that stops the list does
/// not start the cue again.
#[test]
fn one_key_on_a_list_and_on_its_cue_starts_each_once() {
    let mut ws = with_keyed_list();
    ws.cue_lists[1].settings.second_trigger = SecondTrigger::Stop;
    let cue = &mut ws.cue_lists[1].cues[0];
    cue.triggers.hotkey = Some(key("f5"));
    cue.triggers.hotkey_enabled = true;
    let mut s = show(ws);
    s.hotkey(&key("f5"));
    assert_eq!(state(&s, 11), CueState::Running);
    assert_eq!(state(&s, 12), CueState::Idle);
    s.run(BLOCK);
    s.hotkey(&key("f5"));
    assert_eq!(state(&s, 11), CueState::Idle, "stopped and left so");
}

/// A deleted list's key starts nothing; undone, it starts the list again.
#[test]
fn a_deleted_lists_hotkey_starts_nothing_until_an_undo_brings_it_back() {
    let mut s = show(with_keyed_list());
    ok(&mut s, Command::RemoveCueList { id: second() });
    s.hotkey(&key("f5"));
    assert!(s.control().is_idle());
    undo(&mut s);
    s.hotkey(&key("f5"));
    assert_eq!(state(&s, 11), CueState::Running);
}

/// A cart's hotkey loads its cues (QLab 5 manual p. 137); a disarmed cart's does nothing and the
/// show log says why.
#[test]
fn a_carts_hotkey_loads_its_cues_and_a_disarmed_ones_is_logged() {
    let long = |n| cue(n, CueKind::Wait { duration: 60.0 });
    let mut ws = with_cart(vec![long(1)], vec![on(long(11), 1, 1), on(long(12), 1, 2)]);
    let mut set = ws.cue_lists[1].settings.triggers.clone();
    set.hotkey = Some(key("f5"));
    set.hotkey_enabled = true;
    ws.cue_lists[1].settings.armed = false;
    let mut s = show(ws);
    let property = CueProperty::Triggers { value: set };
    ok(
        &mut s,
        Command::SetCueListProperty {
            id: cart(),
            property,
        },
    );
    s.hotkey(&key("f5"));
    assert_eq!(state(&s, 11), CueState::Idle);
    let log = s.control().show_log().tail(5);
    assert!(
        log.iter().any(|e| e.message.contains("is disarmed")),
        "{log:?}"
    );
    let property = CueProperty::Armed { value: true };
    ok(
        &mut s,
        Command::SetCueListProperty {
            id: cart(),
            property,
        },
    );
    s.hotkey(&key("f5"));
    assert_eq!(state(&s, 11), CueState::Loaded);
    assert_eq!(state(&s, 12), CueState::Loaded);
}

/// A list's hotkey starts the cue standing by through its effects from its first sample, as a GO
/// does, and with Hard Stop as its second trigger leaves nothing of them ringing.
#[test]
fn a_lists_hotkey_plays_a_cue_through_its_effects_and_hard_stops_them() {
    let mut ws = with_keyed_list();
    let echoing = |n| {
        let long = wav(&vec![0.25f32; 40_000]);
        with_effects(audio(n, &long, 0), &[echo(1, 1600, 0.0), trim(2, -6.0)])
    };
    ws.cue_lists[1].cues = vec![echoing(11), echoing(12)];
    ws.cue_lists[1].settings.second_trigger = SecondTrigger::HardStop;
    let mut s = show(ws);
    // Its chain is built ahead, though the list is not the active one.
    s.run(BLOCK * 40);
    let from = s.now() as usize;
    s.hotkey(&key("f5"));
    s.run(4000);
    let one = s.channel(0);
    // The dry sound, then its echo with it, both 6 dB down.
    let half = openlab_core::db_to_gain(-6.0);
    assert_level(&one[from + 400..from + 1400], 0.25 * half, 0.01, "dry part");
    assert_level(&one[from + 2400..from + 3800], 0.5 * half, 0.01, "echo");
    s.hotkey(&key("f5"));
    s.run(BLOCK * 6);
    let quiet = s.now() as usize;
    s.run(3000);
    assert_eq!(state(&s, 11), CueState::Idle);
    assert!(s.channel(0)[quiet..].iter().all(|x| *x == 0.0), "cut");
    assert!(notices(&s.take_outbound(), id(11)).is_empty());
}

/// A cart's hotkey loads cues with effects and their chains: a tile started then is heard through
/// them at once.
#[test]
fn a_cart_loaded_by_its_hotkey_plays_its_tiles_through_their_effects() {
    let long = wav(&vec![0.25f32; 40_000]);
    let tile = |n| with_effects(audio(n, &long, 0), &[trim(2, -12.0)]);
    let mut ws = with_cart(vec![], vec![on(tile(11), 1, 1), on(tile(12), 1, 2)]);
    let triggers = &mut ws.cue_lists[1].settings.triggers;
    triggers.hotkey = Some(key("f5"));
    triggers.hotkey_enabled = true;
    let mut s = show(ws);
    s.hotkey(&key("f5"));
    s.run(BLOCK * 10);
    assert_eq!(state(&s, 12), CueState::Loaded);
    let from = start(&mut s, 12) as usize;
    s.run(800);
    let quieter = 0.25 * openlab_core::db_to_gain(-12.0);
    assert_level(&s.channel(0)[from + 100..], quieter, 0.005, "its effect");
}

/// A key shared by a list and the cue standing by in it, whose second trigger is Stop, starts the
/// cue once and does not stop it; two such lists that fade out the others both play.
#[test]
fn one_press_never_starts_and_stops_the_same_cue() {
    let mut ws = with_keyed_list();
    let mut third = ws.cue_lists[1].clone();
    third.id = CueListId(Uuid::from_u128(952));
    third.cues = vec![cue(21, CueKind::Wait { duration: 60.0 })];
    ws.cue_lists.push(third);
    for list in &mut ws.cue_lists[1..] {
        list.settings.fade_and_stop_others.enabled = true;
        list.settings.fade_and_stop_others.duration = 0.0;
        let standing = &mut list.cues[0];
        standing.triggers.hotkey = Some(key("f5"));
        standing.triggers.hotkey_enabled = true;
        standing.second_trigger = SecondTrigger::Stop;
    }
    let mut s = show(ws);
    s.hotkey(&key("f5"));
    assert_eq!(state(&s, 11), CueState::Running);
    assert_eq!(state(&s, 21), CueState::Running);
}

/// A Stop cue and its idle target on one key: the target starts, as nothing in the press started it.
#[test]
fn a_stop_cue_and_its_idle_target_on_one_key_start_the_target() {
    let target = Some(id(2));
    let mut stop = cue(1, CueKind::Wait { duration: 1.0 });
    stop.kind =
        serde_json::from_value(serde_json::json!({ "type": "stop", "target": target })).unwrap();
    let mut cues = vec![stop, cue(2, CueKind::Wait { duration: 60.0 })];
    for c in &mut cues {
        c.triggers.hotkey = Some(key("f5"));
        c.triggers.hotkey_enabled = true;
    }
    let mut s = show(workspace(cues));
    s.hotkey(&key("f5"));
    assert_eq!(state(&s, 2), CueState::Running);
}

/// A loaded cue on the key of one that fades and stops the others is unloaded by it and starts.
#[test]
fn a_loaded_cue_sharing_a_key_with_a_fade_and_stop_others_cue_starts() {
    let mut cues = [1, 2].map(|n| cue(n, CueKind::Wait { duration: 60.0 }));
    for c in &mut cues {
        c.triggers.hotkey = Some(key("f5"));
        c.triggers.hotkey_enabled = true;
    }
    cues[0].fade_and_stop_others.enabled = true;
    let mut s = show(workspace(cues.to_vec()));
    s.transport(TransportAction::Load {
        cue: id(2),
        at: 0.0,
    });
    s.hotkey(&key("f5"));
    assert_eq!(state(&s, 2), CueState::Running);
}
