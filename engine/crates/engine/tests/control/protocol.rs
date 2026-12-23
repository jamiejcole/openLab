// SPDX-License-Identifier: GPL-3.0-or-later

//! Client messages through the control loop's inbox: transport, commands, undo/redo, requests,
//! and what goes out (docs/protocol.md).

use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, ErrorCode, Outcome, Request, RequestId, ResultData, RuntimeChange,
    ServerMessage, TransportAction,
};
use openlab_core::{Command, CueKind, CueProperty, CueState, Position};
use openlab_engine::control::{
    Control, Inbox, OUTBOUND_CAPACITY, REPORT_HZ, outbound_channel, reply_channel, runner,
};

#[allow(clippy::panic)]
fn result(replies: &[ServerMessage]) -> &Outcome {
    match replies.last() {
        Some(ServerMessage::Result { outcome, .. }) => outcome,
        other => panic!("no result: {other:?}"),
    }
}

#[allow(clippy::panic)]
fn revision(replies: &[ServerMessage]) -> Option<u64> {
    match result(replies) {
        Outcome::Ok(ok) => ok.revision,
        Outcome::Error(e) => panic!("{e:?}"),
    }
}

#[test]
fn commands_undo_and_redo_signal_the_engine() {
    let path = wav(&dc(4000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0), audio(2, &path, 1)]));
    s.take_outbound();
    let id1 = s.request_id();
    let rename = Command::SetCueProperty {
        id: id(1),
        property: CueProperty::Name {
            value: "renamed".into(),
        },
    };
    let r = s.send(ClientMessage::Command {
        id: id1,
        command: Box::new(rename),
        coalesce: None,
    });
    assert_eq!(revision(&r), Some(1));
    let id2 = s.request_id();
    assert_eq!(revision(&s.send(ClientMessage::Undo { id: id2 })), Some(2));
    let id3 = s.request_id();
    assert_eq!(revision(&s.send(ClientMessage::Redo { id: id3 })), Some(3));
    let id4 = s.request_id();
    // Nothing left to redo: ok, no revision.
    assert_eq!(revision(&s.send(ClientMessage::Redo { id: id4 })), None);
    assert_eq!(
        s.control().workspace().find_cue(id(1)).unwrap().name,
        "renamed"
    );
    let msgs = s.take_outbound();
    let revisions: Vec<u64> = msgs
        .iter()
        .filter_map(|m| match m {
            ServerMessage::ModelChanged { revision, .. } => Some(*revision),
            _ => None,
        })
        .collect();
    assert_eq!(revisions, vec![1, 2, 3]);
    assert!(msgs.iter().any(
        |m| matches!(m, ServerMessage::Document { document } if document.dirty && document.can_undo)
    ));
    for m in &msgs {
        check_wire(m);
    }
    // Every change was signalled before the engine's next call.
    assert_eq!(s.control().engine().unsignalled_model_changes(), 0);
}

/// NET-06: this engine does not share shows yet: every request about it is refused with a reason
/// the app can act on, wherever it comes from, and changes nothing.
#[test]
fn collaboration_requests_are_refused_until_the_engine_can_share_a_show() {
    let path = wav(&dc(4000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.take_outbound();
    let machine = s.control().machine().clone();
    let key = openlab_core::CollabKey::from_hash([1; 32]);
    for request in [
        Request::Collaboration,
        Request::SetSharing { on: true },
        Request::SetGuestRights {
            key: key.clone(),
            rights: openlab_core::CollabRights::ALL,
        },
        Request::ForgetGuest { key: key.clone() },
        Request::JoinShow {
            address: "192.0.2.10".into(),
            code: None,
            workspace: None,
        },
        Request::ListHosts,
        Request::ForgetHost { key },
    ] {
        let id = s.request_id();
        let replies = s.send(ClientMessage::Request {
            id,
            request: request.clone(),
        });
        assert_eq!(replies.len(), 1, "{request:?}");
        let Outcome::Error(e) = result(&replies) else {
            panic!("{request:?} was accepted");
        };
        assert_eq!(e.code, ErrorCode::Unsupported, "{request:?}");
        assert!(e.message.contains("cannot share a show"), "{}", e.message);
    }
    assert_eq!(s.control().machine(), &machine);
    assert!(!s.take_outbound().iter().any(|m| matches!(
        m,
        ServerMessage::Collaboration { .. }
            | ServerMessage::RemoteShow { .. }
            | ServerMessage::Document { .. }
            | ServerMessage::ModelChanged { .. }
    )));
}

#[test]
fn deleting_a_running_cue_stops_it_at_once() {
    let path = wav(&dc(8000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    go(&mut s);
    s.run(500);
    let id1 = s.request_id();
    let r = s.send(ClientMessage::Command {
        id: id1,
        command: Box::new(Command::RemoveCue { id: id(1) }),
        coalesce: None,
    });
    assert_eq!(revision(&r), Some(1));
    let cut = s.now() as usize;
    s.run(BLOCK * 4);
    assert!(s.channel(0)[cut..].iter().all(|&v| v == 0.0));
    assert_eq!(s.control().live_voices(), 0);
    assert_eq!(s.control().engine().unsignalled_model_changes(), 0);
    assert!(warnings(&s.take_outbound()).is_empty());
}

#[test]
fn an_added_cue_is_probed_and_plays() {
    let path = wav(&dc(300, 0.5));
    let mut s = show(workspace(vec![]));
    let id1 = s.request_id();
    let r = s.send(ClientMessage::Command {
        id: id1,
        command: Box::new(Command::AddCue {
            at: Position {
                list: list_id(),
                parent: None,
                index: 0,
            },
            cue: audio(1, &path, 0),
            auto_number: false,
        }),
        coalesce: None,
    });
    assert_eq!(revision(&r), Some(1));
    s.settle_media();
    assert_eq!(s.control().probes_pending(), 0);
    let at = go(&mut s) as usize;
    s.run(1000);
    assert_eq!(first_nonzero(&s.channel(0)), Some(at));
    assert_eq!(s.control().engine().unsignalled_model_changes(), 0);
}

/// #676: a snapshot's `video_outputs` goes out with the snapshot, before anything handled after
/// it in the same wake. A client's first GO taken in before the loop ticks must not put its
/// broadcasts ahead of the push, or the order a client sees depends on how quickly it spoke.
#[test]
fn a_snapshot_pushes_its_video_outputs_before_a_go_taken_in_the_same_wake() {
    let path = wav(&dc(4000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.settle_media();
    s.tick();
    s.take_outbound();
    let id1 = s.request_id();
    s.send(ClientMessage::Request {
        id: id1,
        request: Request::Snapshot,
    });
    go(&mut s);
    s.tick();
    let out = s.take_outbound();
    let pushes: Vec<usize> = (out.iter().enumerate())
        .filter(|(_, m)| matches!(m, ServerMessage::VideoOutputs { .. }))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(pushes, [0], "one push, first: {out:?}");
    assert!(
        out.iter()
            .any(|m| matches!(m, ServerMessage::Runtime { .. })),
        "the GO's runtime: {out:?}"
    );
}

#[test]
fn a_refused_command_changes_nothing() {
    let mut s = show(workspace(vec![]));
    let id1 = s.request_id();
    let r = s.send(ClientMessage::Command {
        id: id1,
        command: Box::new(Command::RemoveCue { id: id(42) }),
        coalesce: None,
    });
    assert!(matches!(result(&r), Outcome::Error(e) if e.code == ErrorCode::CommandRefused));
    assert_eq!(s.control().revision(), 0);
}

#[test]
fn a_disarm_cue_changes_the_model_as_a_runtime_change() {
    let path = wav(&dc(300, 0.5));
    let disarm = cue(
        2,
        CueKind::Disarm {
            target: Some(id(3)),
        },
    );
    let mut s = show(workspace(vec![disarm, audio(3, &path, 0)]));
    s.take_outbound();
    go(&mut s);
    s.run(BLOCK * 2);
    assert!(!s.control().workspace().find_cue(id(3)).unwrap().armed);
    let msgs = s.take_outbound();
    assert!(
        msgs.iter()
            .any(|m| matches!(m, ServerMessage::ModelChanged { .. }))
    );
    // Not an undo step.
    assert!(!s.control().snapshot().document.can_undo);
    // The disarmed cue does not play.
    go(&mut s);
    s.run(1000);
    assert!(s.channel(0).iter().all(|&v| v == 0.0));
    assert_eq!(s.control().engine().unsignalled_model_changes(), 0);
}

/// A transport answer names the runtime `seq` once the action was handled: a move's echo has a
/// `seq` up to it, and a move the engine only warns about (an unknown cue) names the `seq` it
/// already had, so a client knows when every change the action made is in.
#[test]
#[allow(clippy::panic)]
fn a_transport_answer_names_the_runtime_seq_of_every_change_it_made() {
    let path = wav(&dc(300, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0), audio(2, &path, 0)]));
    s.take_outbound();
    let answer_seq = |replies: &[ServerMessage]| match result(replies) {
        Outcome::Ok(ok) => match ok.data {
            Some(ResultData::Transport { seq }) => seq,
            ref other => panic!("no seq: {other:?}"),
        },
        Outcome::Error(e) => panic!("{e:?}"),
    };
    let moved = answer_seq(&s.transport(TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(2)),
    }));
    let echo = s.take_outbound().iter().find_map(|m| match m {
        ServerMessage::Runtime { seq, changes }
            if changes.iter().any(
                |c| matches!(c, RuntimeChange::Playhead { cue: Some(c), .. } if *c == id(2)),
            ) =>
        {
            Some(*seq)
        }
        _ => None,
    });
    let echo = echo.unwrap_or_else(|| panic!("no echo of the move"));
    assert!(echo <= moved, "echo {echo} after the answer's seq {moved}");
    let unknown = answer_seq(&s.transport(TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(99)),
    }));
    let after: Vec<u64> = s
        .take_outbound()
        .iter()
        .filter_map(|m| match m {
            ServerMessage::Runtime { seq, .. } => Some(*seq),
            _ => None,
        })
        .collect();
    assert!(
        after.iter().all(|&seq| seq <= unknown),
        "{after:?} after {unknown}"
    );
    assert!(unknown >= moved);
}

/// The second colour shows after a cue's first start until Reset All: the engine tells every
/// client which cues have played (`played` runtime changes, the snapshot's `played`).
#[test]
fn a_second_colour_cue_reports_played_after_its_first_start_until_reset_all() {
    use openlab_core::protocol::RuntimeChange;
    let path = wav(&dc(300, 0.5));
    let mut one = audio(1, &path, 0);
    one.second_color = openlab_core::CueColor::LightBlue;
    let mut s = show(workspace(vec![one]));
    s.take_outbound();
    assert!(s.control().snapshot().played.is_empty());
    go(&mut s);
    s.run(BLOCK * 2);
    let played = |msgs: &[ServerMessage]| -> Vec<bool> {
        changes(msgs)
            .into_iter()
            .filter_map(|c| match c {
                RuntimeChange::Played { cue, played } if cue == id(1) => Some(played),
                _ => None,
            })
            .collect()
    };
    assert_eq!(played(&s.take_outbound()), vec![true]);
    s.run(1000);
    assert_eq!(
        s.control().snapshot().played,
        vec![id(1)],
        "still after it ended"
    );
    s.transport(TransportAction::ResetAll);
    s.run(BLOCK);
    assert_eq!(played(&s.take_outbound()), vec![false]);
    assert!(s.control().snapshot().played.is_empty());
}

/// The cue list marks the child a Playlist group plays next: the snapshot's `playlist_next`
/// and `playlist_next` runtime changes as the playlist moves on and is reset.
#[test]
fn a_playlist_reports_the_child_it_plays_next_as_it_moves_on_and_after_a_reset() {
    use openlab_core::GroupMode;
    use openlab_core::protocol::{PlaylistNextEntry, RuntimeChange};
    let long = wav(&dc(80_000, 0.5));
    let group = cue(
        10,
        CueKind::Group {
            mode: GroupMode::Playlist {
                loop_: false,
                shuffle: false,
            },
            children: vec![audio(1, &long, 0), audio(2, &long, 0)],
        },
    );
    let mut s = show(workspace(vec![group]));
    s.take_outbound();
    let entry = |cue| PlaylistNextEntry { group: id(10), cue };
    assert_eq!(s.control().snapshot().playlist_next, vec![entry(id(1))]);
    let next = |msgs: &[ServerMessage]| -> Vec<Option<openlab_core::CueId>> {
        changes(msgs)
            .into_iter()
            .filter_map(|c| match c {
                RuntimeChange::PlaylistNext { group, cue } if group == id(10) => Some(cue),
                _ => None,
            })
            .collect()
    };
    go(&mut s);
    s.run(BLOCK * 2);
    assert_eq!(next(&s.take_outbound()), vec![Some(id(2))]);
    assert_eq!(s.control().snapshot().playlist_next, vec![entry(id(2))]);
    s.transport(TransportAction::Reset { cue: id(10) });
    s.run(BLOCK);
    assert_eq!(next(&s.take_outbound()), vec![Some(id(1))]);
    assert_eq!(s.control().snapshot().playlist_next, vec![entry(id(1))]);
}

#[test]
fn relink_of_a_missing_folder_is_refused_and_snapshot_answers() {
    let path = wav(&dc(300, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    let id1 = s.request_id();
    let r = s.send(ClientMessage::Request {
        id: id1,
        request: Request::Relink {
            folder: "/no/such/openlab-folder".into(),
            preview: false,
        },
    });
    assert!(matches!(result(&r), Outcome::Error(e) if e.code == ErrorCode::NotFound));
    let id2 = s.request_id();
    let r = s.send(ClientMessage::Request {
        id: id2,
        request: Request::Snapshot,
    });
    assert_eq!(r.len(), 2);
    let ServerMessage::Snapshot { snapshot } = &r[0] else {
        panic!("{r:?}")
    };
    assert_eq!(snapshot.workspace, *s.control().workspace());
    assert_eq!(snapshot.playheads.len(), 1);
    assert_eq!(snapshot.playheads[0].cue, Some(id(1)));
    for m in &r {
        check_wire(m);
    }
    assert!(matches!(r[1], ServerMessage::Result { id, .. } if id == id2));
}

#[test]
fn progress_and_meters_stay_at_or_below_30_hz() {
    let path = wav(&dc(16000, 0.5));
    let mut s = show(workspace(vec![audio(1, &path, 0)]));
    s.take_outbound();
    go(&mut s);
    // Two seconds of sample time.
    s.run(u64::from(RATE) * 2);
    let msgs = s.take_outbound();
    let progress: Vec<_> = msgs
        .iter()
        .filter_map(|m| match m {
            ServerMessage::Progress { items, .. } => Some(items.clone()),
            _ => None,
        })
        .collect();
    let meters = msgs
        .iter()
        .filter(|m| matches!(m, ServerMessage::Meters { .. }))
        .count();
    // At most 30 Hz; ticks every 64 frames make it at least 25 Hz here.
    let limit = (2 * REPORT_HZ + 1) as usize;
    assert!(
        progress.len() <= limit && progress.len() >= 48,
        "{}",
        progress.len()
    );
    assert!(meters <= limit && meters >= 48, "{meters}");
    // Elapsed grows, remaining shrinks, they add up to the cue's length.
    let first = progress.first().unwrap()[0];
    let last = progress.last().unwrap()[0];
    assert!(last.elapsed > first.elapsed);
    let total = last.elapsed + last.remaining.unwrap();
    assert!((total - 2.0).abs() < 1e-9, "{total}");
    // Meters carry the cue's peak and the patch's outputs.
    let peak = msgs.iter().find_map(|m| match m {
        ServerMessage::Meters { outputs, cues } if !cues.is_empty() => {
            Some((outputs[0].peaks[0], cues[0].peaks[0]))
        }
        _ => None,
    });
    assert_eq!(peak, Some((0.5, 0.5)));
    for m in &msgs {
        check_wire(m);
    }
}

/// A flood of OSC messages: every wake still ticks once it has handled messages for
/// `MAX_WAIT`, so no doc's deadline waits for the flood to end; the app's messages are
/// carried out before what is left of it; and the console's messages keep their order.
#[test]
fn an_osc_flood_holds_back_neither_the_ticks_nor_the_apps_go() {
    const FLOOD: u64 = 200;
    const APP_GO: u64 = 1000;
    const APP_NEXT: u64 = 1001;
    let ws = workspace(vec![]);
    let config = config(&ws);
    let (ctl, _mixer) = openlab_audio::Mixer::new(mixer_config()).unwrap();
    let (inbox_tx, inbox) = crossbeam_channel::unbounded();
    let (out_tx, _out) = outbound_channel(OUTBOUND_CAPACITY);
    let offline = openlab_engine::control::Backend::Offline;
    let control = Control::new(ws, ctl, offline, config, inbox_tx.clone(), out_tx).unwrap();
    let doc = control.doc_ids()[0];
    let (reply, mut replies) = reply_channel();
    let message = |n: u64, action: TransportAction| Inbox::Conn {
        doc: Some(doc),
        message: ClientMessage::Transport {
            id: RequestId(n),
            action,
        },
        reply: reply.clone(),
    };
    let go = || TransportAction::Go {
        list: list_id(),
        audition: false,
    };
    for n in 0..FLOOD {
        inbox_tx
            .send(Inbox::Osc(Box::new(message(n, go()))))
            .unwrap();
    }
    // The app's come once the flood is under way.
    inbox_tx.send(message(APP_GO, go())).unwrap();
    inbox_tx
        .send(message(
            APP_NEXT,
            TransportAction::PlayheadNext { list: list_id() },
        ))
        .unwrap();
    // Each message takes a millisecond by the loop's clock, which is read once per message
    // and once as a wake begins.
    let mut ms = 0;
    let clock = || {
        ms += 1;
        std::time::Duration::from_millis(ms)
    };
    // What had been answered at each tick.
    let mut answered: Vec<u64> = Vec::new();
    let mut per_tick: Vec<usize> = Vec::new();
    runner::run_clocked(control, &inbox, clock, |_, _| {
        let before = answered.len();
        while let Ok(m) = replies.try_recv() {
            if let ServerMessage::Result { id, .. } = m {
                answered.push(id.0);
            }
        }
        per_tick.push(answered.len() - before);
        if answered.len() as u64 >= FLOOD + 2 || per_tick.len() > 1000 {
            inbox_tx.send(Inbox::Shutdown).unwrap();
        }
    });
    let most = per_tick.iter().max().copied();
    let limit = openlab_engine::control::MAX_WAIT.as_millis() as usize;
    assert!(most <= Some(limit + 1), "{most:?} messages before a tick");
    assert_eq!(answered[..2], [APP_GO, APP_NEXT], "the app's come first");
    assert_eq!(answered[2..], (0..FLOOD).collect::<Vec<_>>(), "in order");
}

/// Panic pressed twice while a console's thousand starts wait: the starts sent before it are
/// void, whichever had their turn, and nothing plays after it. What only moves the playhead
/// still does; every message is answered; and a start sent after the panic starts its cue. A
/// Stop All and a Pause All do the same.
#[test]
fn an_app_panic_stop_all_or_pause_all_voids_the_osc_starts_waiting_before_it() {
    const STARTS: u64 = 1000;
    const APP: u64 = 5000;
    let transport = |action| move |id| ClientMessage::Transport { id, action };
    type Make = Box<dyn FnOnce(RequestId) -> ClientMessage>;
    let presses: Vec<(&str, bool, Vec<Make>)> = vec![
        (
            "escape twice",
            false,
            vec![
                Box::new(|id| ClientMessage::Panic { id }),
                Box::new(|id| ClientMessage::Panic { id }),
            ],
        ),
        (
            "the workspace's panic twice",
            true,
            vec![
                Box::new(transport(TransportAction::Panic)),
                Box::new(transport(TransportAction::Panic)),
            ],
        ),
        (
            "stop all",
            true,
            vec![Box::new(transport(TransportAction::StopAll))],
        ),
        (
            "pause all",
            true,
            vec![Box::new(transport(TransportAction::PauseAll))],
        ),
    ];
    for (what, bound, press) in presses {
        let cues = (1..=u128::from(STARTS) + 1)
            .map(|n| cue(n, CueKind::Wait { duration: 60.0 }))
            .collect();
        let ws = workspace(cues);
        let config = config(&ws);
        let (ctl, _mixer) = openlab_audio::Mixer::new(mixer_config()).unwrap();
        let (inbox_tx, inbox) = crossbeam_channel::unbounded();
        let (out_tx, _out) = outbound_channel(OUTBOUND_CAPACITY);
        let offline = openlab_engine::control::Backend::Offline;
        let control = Control::new(ws, ctl, offline, config, inbox_tx.clone(), out_tx).unwrap();
        let doc = control.doc_ids()[0];
        let (reply, mut replies) = reply_channel();
        let osc = |n: u64, action: TransportAction| {
            Inbox::Osc(Box::new(Inbox::Conn {
                doc: Some(doc),
                message: ClientMessage::Transport {
                    id: RequestId(n),
                    action,
                },
                reply: reply.clone(),
            }))
        };
        for n in 1..=STARTS {
            inbox_tx
                .send(osc(
                    n,
                    TransportAction::Start {
                        cue: id(n.into()),
                        audition: false,
                    },
                ))
                .unwrap();
        }
        let list = list_id();
        let to = Some(id(500));
        inbox_tx
            .send(osc(2000, TransportAction::SetPlayhead { list, cue: to }))
            .unwrap();
        let mut ms = 0;
        let clock = || {
            ms += 1;
            std::time::Duration::from_millis(ms)
        };
        let mut press = Some(press);
        let (mut ticks, mut answered) = (0, Vec::new());
        let last = STARTS + 1;
        runner::run_clocked(control, &inbox, clock, |c, _| {
            ticks += 1;
            while let Ok(m) = replies.try_recv() {
                if let ServerMessage::Result { id, .. } = m {
                    answered.push(id.0);
                }
            }
            let playing: Vec<u64> = (1..=last)
                .filter(|&n| {
                    let state = c.engine().state(id(n.into()));
                    state.is_active() && state != CueState::Paused
                })
                .collect();
            if ticks == 2 {
                assert!(
                    !playing.is_empty() && playing.len() < 20,
                    "{what}: under way"
                );
                for (n, make) in press.take().unwrap().into_iter().enumerate() {
                    let message = make(RequestId(APP + n as u64));
                    let doc = bound.then_some(doc);
                    let reply = reply.clone();
                    inbox_tx
                        .send(Inbox::Conn {
                            doc,
                            message,
                            reply,
                        })
                        .unwrap();
                }
                // Sent after it: carried out.
                let after = TransportAction::Start {
                    cue: id(last.into()),
                    audition: false,
                };
                inbox_tx.send(osc(last, after)).unwrap();
            }
            if answered.contains(&last) || ticks > 2000 {
                assert_eq!(playing, [last], "{what}: plays after it");
                assert_eq!(c.engine().playhead(list), to, "{what}");
                inbox_tx.send(Inbox::Shutdown).unwrap();
            }
        });
        let mut mine: Vec<u64> = answered.into_iter().filter(|n| *n < APP).collect();
        mine.sort_unstable();
        let want: Vec<u64> = (1..=last).chain([2000]).collect();
        assert_eq!(mine, want, "{what}: each answered once");
    }
}

/// Stop and Stop Selected from the app while a console's starts wait: a start of a stopped cue sent
/// before the stop is void, by its name or as a GO's chain reaches it; the other cues start, the
/// console's own stop goes ahead of them, and a start sent after the stop starts its cue again.
#[test]
fn an_app_stop_of_a_cue_voids_its_osc_starts_waiting_before_it() {
    const FLOOD: u64 = 300;
    // The cues the case is about, after the flood's.
    let [named, head, chained, consoles, again]: [u64; 5] = [301, 302, 303, 304, 305];
    const APP: u64 = 5000;
    let mut cues: Vec<_> = (1..=u128::from(again))
        .map(|n| cue(n, CueKind::Wait { duration: 60.0 }))
        .collect();
    cues[head as usize - 1].continue_mode = openlab_core::ContinueMode::AutoContinue;
    let ws = workspace(cues);
    let config = config(&ws);
    let (ctl, _mixer) = openlab_audio::Mixer::new(mixer_config()).unwrap();
    let (inbox_tx, inbox) = crossbeam_channel::unbounded();
    let (out_tx, _out) = outbound_channel(OUTBOUND_CAPACITY);
    let offline = openlab_engine::control::Backend::Offline;
    let control = Control::new(ws, ctl, offline, config, inbox_tx.clone(), out_tx).unwrap();
    let doc = control.doc_ids()[0];
    let (reply, mut replies) = reply_channel();
    let message = |n: u64, action: TransportAction| Inbox::Conn {
        doc: Some(doc),
        message: ClientMessage::Transport {
            id: RequestId(n),
            action,
        },
        reply: reply.clone(),
    };
    let osc = |n: u64, action| {
        inbox_tx
            .send(Inbox::Osc(Box::new(message(n, action))))
            .unwrap();
    };
    let start = |n: u64| TransportAction::Start {
        cue: id(n.into()),
        audition: false,
    };
    let stop = |n: u64| TransportAction::Stop {
        cue: id(n.into()),
        fade_out: None,
    };
    for n in 1..=FLOOD {
        osc(n, start(n));
    }
    osc(named, start(named));
    osc(
        head,
        TransportAction::GoFrom {
            list: list_id(),
            cue: id(head.into()),
            audition: false,
        },
    );
    osc(consoles, start(consoles));
    osc(1000, stop(consoles));
    osc(1001, start(again));
    let mut ms = 0;
    let clock = || {
        ms += 1;
        std::time::Duration::from_millis(ms)
    };
    let (mut ticks, mut answers) = (0, std::collections::BTreeMap::new());
    runner::run_clocked(control, &inbox, clock, |c, _| {
        ticks += 1;
        while let Ok(m) = replies.try_recv() {
            if let ServerMessage::Result { id, outcome } = m {
                let refused = matches!(outcome, Outcome::Error(_));
                assert_eq!(answers.insert(id.0, refused), None, "answered once");
            }
        }
        let state = |n: u64| c.engine().state(id(n.into()));
        if ticks == 2 {
            assert_eq!(state(FLOOD), CueState::Idle, "under way");
            inbox_tx.send(message(APP, stop(named))).unwrap();
            let actions = vec![stop(chained), stop(again)];
            let selected = TransportAction::Batch { actions };
            inbox_tx.send(message(APP + 1, selected)).unwrap();
            // Sent after the stops: carried out.
            osc(1002, start(again));
        }
        if answers.contains_key(&1002) || ticks > 2000 {
            for n in 1..=FLOOD {
                assert_eq!(state(n), CueState::Running, "{n}");
            }
            assert_eq!(state(named), CueState::Idle);
            assert_eq!(state(head), CueState::Running);
            assert_eq!(state(chained), CueState::Idle);
            assert_eq!(state(consoles), CueState::Idle);
            assert_eq!(state(again), CueState::Running);
            inbox_tx.send(Inbox::Shutdown).unwrap();
        }
    });
    let refused: Vec<u64> = (answers.iter())
        .filter_map(|(n, refused)| refused.then_some(*n))
        .collect();
    assert_eq!(refused, [named, consoles, 1001]);
    assert_eq!(answers.len() as u64, FLOOD + 8);
}

#[test]
fn the_runner_answers_and_shuts_down() {
    // The device loop on a mixer nobody renders: the clock stands still, the loop still
    // answers its inbox and stops on Shutdown.
    let ws = workspace(vec![]);
    let config = config(&ws);
    let (ctl, _mixer) = openlab_audio::Mixer::new(mixer_config()).unwrap();
    let (inbox_tx, inbox) = crossbeam_channel::unbounded();
    let (out_tx, mut out) = outbound_channel(OUTBOUND_CAPACITY);
    let control = Control::new(
        ws,
        ctl,
        openlab_engine::control::Backend::Offline,
        config,
        inbox_tx.clone(),
        out_tx,
    )
    .unwrap();
    let thread = std::thread::spawn(move || runner::run(control, &inbox));
    let (reply, mut replies) = reply_channel();
    inbox_tx
        .send(Inbox::Client {
            message: ClientMessage::Transport {
                id: RequestId(9),
                action: TransportAction::Go {
                    list: list_id(),
                    audition: false,
                },
            },
            reply,
        })
        .unwrap();
    // The loop drops the reply sender once it has answered: this cannot wait for ever.
    let r = replies.blocking_recv().unwrap();
    assert!(matches!(
        r,
        ServerMessage::Result {
            id: RequestId(9),
            outcome: Outcome::Ok(_)
        }
    ));
    inbox_tx.send(Inbox::Shutdown).unwrap();
    thread.join().unwrap();
    // The playhead report of the GO went out.
    assert!(
        std::iter::from_fn(|| out.try_recv().ok())
            .any(|m| matches!(m.message, ServerMessage::Runtime { .. }))
    );
}

#[test]
fn an_edit_in_a_big_show_rebuilds_only_what_it_changed() {
    let path = wav(&dc(300, 0.5));
    let cues: Vec<_> = (1..=2000).map(|n| audio(n, &path, 0)).collect();
    let mut s = show(workspace(cues));
    s.run(BLOCK);
    let after_open = s.control().plan_builds();
    assert_eq!(after_open, 2000);
    let id1 = s.request_id();
    s.send(ClientMessage::Command {
        id: id1,
        command: Box::new(Command::SetCueProperty {
            id: id(7),
            property: CueProperty::Name {
                value: "renamed".into(),
            },
        }),
        coalesce: None,
    });
    s.run(BLOCK);
    assert_eq!(s.control().plan_builds(), after_open);
    // Changing one cue's trims rebuilds that cue's plan only.
    let mut kind = s
        .control()
        .workspace()
        .find_cue(id(9))
        .unwrap()
        .kind
        .clone();
    if let CueKind::Audio { start_time, .. } = &mut kind {
        *start_time = 0.01;
    }
    let id2 = s.request_id();
    s.send(ClientMessage::Command {
        id: id2,
        command: Box::new(Command::SetCueProperty {
            id: id(9),
            property: CueProperty::Kind { value: kind },
        }),
        coalesce: None,
    });
    s.run(BLOCK);
    assert_eq!(s.control().plan_builds(), after_open + 1);
    assert_eq!(s.control().engine().unsignalled_model_changes(), 0);
}

/// The cues broken because their slices cannot be played, in workspace order.
fn bad_plans(s: &openlab_engine::control::offline::OfflineShow) -> Vec<openlab_core::CueId> {
    s.control()
        .engine()
        .broken_cues()
        .into_iter()
        .filter(|(_, p)| {
            p.iter()
                .any(|p| matches!(p, openlab_core::CueProblem::SlicesUnplayable { .. }))
        })
        .map(|(c, _)| c)
        .collect()
}

#[test]
fn unplayable_slices_follow_edits_moves_removals_and_undo() {
    // The slice-plan checks look only at what each edit touched; the cue engine is still told
    // of exactly the cues whose slices cannot play (#410). A 300-frame file and a start time
    // past its end make a plan that cannot play.
    let path = wav(&dc(300, 0.5));
    let mut cues: Vec<_> = (1..=5).map(|n| audio(n, &path, 0)).collect();
    cues.push(openlab_core::Cue {
        kind: CueKind::Group {
            mode: openlab_core::GroupMode::Timeline,
            children: vec![audio(6, &path, 0), audio(7, &path, 0)],
        },
        ..audio(100, &path, 0)
    });
    let mut s = show(workspace(cues));
    s.settle_media();
    s.run(BLOCK);
    let edit = |s: &mut openlab_engine::control::offline::OfflineShow, command: Command| {
        s.take_outbound();
        let id = s.request_id();
        let replies = s.send(ClientMessage::Command {
            id,
            command: Box::new(command),
            coalesce: None,
        });
        assert!(matches!(result(&replies), Outcome::Ok(_)), "{replies:?}");
        s.run(BLOCK);
        bad_plans(s)
    };
    let past_end = |s: &openlab_engine::control::offline::OfflineShow, n: u128| {
        let mut kind = s
            .control()
            .workspace()
            .find_cue(id(n))
            .unwrap()
            .kind
            .clone();
        if let CueKind::Audio { start_time, .. } = &mut kind {
            *start_time = 0.5;
        }
        Command::SetCueProperty {
            id: id(n),
            property: CueProperty::Kind { value: kind },
        }
    };
    let c = past_end(&s, 7);
    assert_eq!(edit(&mut s, c), vec![id(7)]);
    let c = past_end(&s, 2);
    assert_eq!(edit(&mut s, c), vec![id(2), id(7)]);
    // The group moves to the top: its cue's warning now comes first, though no cue in it was
    // touched.
    let moved = edit(
        &mut s,
        Command::MoveCue {
            id: id(100),
            index: 0,
        },
    );
    assert_eq!(moved, vec![id(7), id(2)]);
    // Gone with its group, and back with the undo.
    assert_eq!(
        edit(&mut s, Command::RemoveCue { id: id(100) }),
        vec![id(2)]
    );
    s.take_outbound();
    let undo = s.request_id();
    s.send(ClientMessage::Undo { id: undo });
    s.run(BLOCK);
    assert_eq!(bad_plans(&s), vec![id(7), id(2)]);
    assert_eq!(
        s.control().plan_walks(),
        1,
        "no edit walked every audio cue"
    );
    assert_eq!(s.control().model_change_walks(), 0);
}

#[test]
fn a_client_that_falls_behind_loses_meters_first_and_state_never() {
    let path = wav(&dc(16000, 0.5));
    let ws = workspace(vec![audio(1, &path, 0)]);
    let config = config(&ws);
    let mut s = openlab_engine::control::offline::OfflineShow::with_outbound_capacity(
        ws,
        mixer_config(),
        config,
        16,
    )
    .unwrap();
    s.settle_media();
    s.take_outbound();
    go(&mut s);
    // Nobody reads: the channel fills with runtime messages and meters until meters stop.
    s.run(u64::from(RATE));
    let id1 = s.request_id();
    s.send(ClientMessage::Command {
        id: id1,
        command: Box::new(Command::SetCueProperty {
            id: id(1),
            property: CueProperty::Name {
                value: "renamed".into(),
            },
        }),
        coalesce: None,
    });
    let first = s.take_outbound();
    let meters = first
        .iter()
        .filter(|m| {
            matches!(
                m,
                ServerMessage::Meters { .. } | ServerMessage::Progress { .. }
            )
        })
        .count();
    // Meters stopped once the channel was half full.
    assert!(meters <= 8, "{meters}");
    s.run(BLOCK * 2);
    let after = s.take_outbound();
    // The document change did not fit; it comes once there is room, newest.
    assert!(
        !first
            .iter()
            .any(|m| matches!(m, ServerMessage::Document { .. }))
    );
    let doc = after.iter().find_map(|m| match m {
        ServerMessage::Document { document } => Some(document.clone()),
        _ => None,
    });
    assert!(doc.is_some_and(|d| d.dirty && d.can_undo));
    assert!(after.iter().any(|m| matches!(
        m,
        ServerMessage::Log { message, .. } if message.contains("dropped")
    )));
}
