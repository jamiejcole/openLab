// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Network cues through the control loop (CT-30, PB-10, NFR-07): the exact OSC bytes on a
//! real local socket, the output override, destinations found unusable before GO, and a
//! destination that fails or never answers cannot stall the loop. Sample time is virtual;
//! the only real-time waits are bounded receive timeouts that exist to fail a broken test.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, NetworkOutputOverrides, Outcome, Request, RuntimeChange, ServerMessage,
    TransportAction, WireWarning,
};
use openlab_core::{
    ContinueMode, CueKind, CueProblem, CueState, NetworkMessageType, NetworkPatch, NetworkPatchId,
    NetworkProtocol, OscArg,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{Destination, NetTransport, Transport};
use openlab_engine::diag::StatusConfig;
use openlab_engine::osc::{SlipDecoder, SlipEvent};
use uuid::Uuid;

/// A failure guard for real sockets, never a pause in a passing test.
const GUARD: Duration = Duration::from_secs(10);

fn net_id() -> NetworkPatchId {
    NetworkPatchId(Uuid::from_u128(1))
}

fn patch(host: &str, port: u16, protocol: NetworkProtocol) -> NetworkPatch {
    NetworkPatch {
        id: net_id(),
        name: "Desk".into(),
        host: host.into(),
        port,
        protocol,
        interface: None,
        message: Default::default(),
    }
}

fn osc(n: u128, address: &str, args: Vec<OscArg>) -> openlab_core::Cue {
    cue(
        n,
        CueKind::Network {
            destination: net_id(),
            address: address.into(),
            args,
            send: Default::default(),
        },
    )
}

fn show_of(
    cues: Vec<openlab_core::Cue>,
    patch: NetworkPatch,
    transport: Option<Arc<Fake>>,
) -> OfflineShow {
    show_logging(cues, patch, transport, false).0
}

/// [`show_of`] with the workspace's OSC output log set to `log_out` (the Logs page's sent
/// tick) and a wall clock moved by hand, for the show log's 10 s windows.
fn show_logging(
    cues: Vec<openlab_core::Cue>,
    patch: NetworkPatch,
    transport: Option<Arc<Fake>>,
    log_out: bool,
) -> (OfflineShow, openlab_engine::control::ManualClock) {
    let mut ws = workspace(cues);
    ws.network_patches = vec![patch];
    ws.settings.log_osc_out = log_out;
    let mut c = config(&ws);
    let clock = openlab_engine::control::ManualClock::new(1_700_000_000_000);
    c.clock = clock.clock();
    if let Some(t) = transport {
        c.net = NetTransport(t);
    }
    let mut s = show_with(ws, c);
    s.settle_net();
    s.take_outbound();
    (s, clock)
}

/// A transport that records what it is asked to send, answers look-ups from a table, and can
/// be made to fail or to hold a send until released.
#[derive(Default)]
struct Fake {
    sent: Mutex<Vec<(Destination, Vec<u8>)>>,
    /// The addresses `send` was given with each message.
    given: Mutex<Vec<Vec<SocketAddr>>>,
    /// What a look-up of a name returns; empty: an address on 127.0.0.1.
    addrs: Mutex<Vec<SocketAddr>>,
    /// The transport's clock, moved by hand.
    clock: AtomicU64,
    fail_sends: Mutex<Option<String>>,
    names: Mutex<HashMap<String, Result<(), String>>>,
    lookups: Mutex<Vec<String>>,
    /// While set, `send` waits for a unit on `release` after announcing itself on `entered`.
    gate: Mutex<Option<Arc<Gate>>>,
}

struct Gate {
    /// Only sends to this port are held (`None`: every send).
    port: Option<u16>,
    entered: Sender<()>,
    release: Mutex<Receiver<()>>,
}

impl Fake {
    fn sent(&self) -> Vec<(Destination, Vec<u8>)> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    fn name(&self, host: &str, result: Result<(), String>) {
        self.names.lock().unwrap().insert(host.into(), result);
    }
    fn lookups(&self) -> usize {
        self.lookups.lock().unwrap().len()
    }
    fn fail_with(&self, why: Option<&str>) {
        *self.fail_sends.lock().unwrap() = why.map(str::to_owned);
    }
    /// Holds every send; returns the receiver of "a send began" and the sender that lets one go.
    fn hold(&self) -> (Receiver<()>, Sender<()>) {
        self.hold_port(None)
    }
    /// [`Self::hold`] for the sends to one port only.
    fn hold_port(&self, port: Option<u16>) -> (Receiver<()>, Sender<()>) {
        let (entered_tx, entered_rx) = channel();
        let (release_tx, release_rx) = channel();
        *self.gate.lock().unwrap() = Some(Arc::new(Gate {
            port,
            entered: entered_tx,
            release: Mutex::new(release_rx),
        }));
        (entered_rx, release_tx)
    }
}

impl Transport for Fake {
    fn now_ms(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }

    fn send(&self, to: &Destination, resolved: &[SocketAddr], packet: &[u8]) -> Result<(), String> {
        // Not under the table's lock: a held send holds up no other destination.
        let gate = self.gate.lock().unwrap().clone();
        if let Some(gate) = gate.filter(|g| g.port.is_none_or(|p| p == to.port)) {
            let _ = gate.entered.send(());
            // Failure guard: a test that forgets to release does not hang forever.
            let _ = gate.release.lock().unwrap().recv_timeout(GUARD);
        }
        if let Some(why) = self.fail_sends.lock().unwrap().clone() {
            return Err(why);
        }
        // Like the real transport: with no looked-up addresses the sender resolves the name
        // itself, and a name that does not resolve fails the send.
        if resolved.is_empty()
            && let Some(Err(why)) = self.names.lock().unwrap().get(&to.host).cloned()
        {
            return Err(why);
        }
        self.given.lock().unwrap().push(resolved.to_vec());
        self.sent
            .lock()
            .unwrap()
            .push((to.clone(), packet.to_vec()));
        Ok(())
    }

    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
        self.lookups.lock().unwrap().push(host.to_owned());
        self.names
            .lock()
            .unwrap()
            .get(host)
            .cloned()
            .unwrap_or(Ok(()))?;
        let set = self.addrs.lock().unwrap().clone();
        Ok(if set.is_empty() {
            vec![SocketAddr::from(([127, 0, 0, 1], port))]
        } else {
            set
        })
    }
}

fn notices(msgs: &[ServerMessage]) -> Vec<(String, String)> {
    warnings(msgs)
        .into_iter()
        .filter_map(|w| match w {
            WireWarning::Notice { code, message, .. } => Some((code, message)),
            _ => None,
        })
        .collect()
}

fn override_request(s: &mut OfflineShow, disabled: bool) -> Vec<ServerMessage> {
    let id = s.request_id();
    s.send(ClientMessage::Request {
        id,
        request: Request::SetOutputOverrides {
            midi: Default::default(),
            network_disabled: disabled,
            network: None,
            timecode_disabled: false,
        },
    })
}

/// A client that knows only `network_disabled`: it means both kinds, and one kind that is off is
/// left as it is by a client that sees output on and says so again.
#[test]
fn an_older_clients_network_switch_means_both_kinds() {
    let off = |external_disabled, local_disabled| NetworkOutputOverrides {
        external_disabled,
        local_disabled,
    };
    let mut s = show_of(
        vec![osc(1, "/one", vec![])],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::new(Fake::default())),
    );
    override_request(&mut s, true);
    assert_eq!(s.control().network_output(), off(true, true));
    override_request(&mut s, false);
    assert_eq!(s.control().network_output(), off(false, false));

    let id = s.request_id();
    s.send(ClientMessage::Request {
        id,
        request: Request::SetOutputOverrides {
            midi: Default::default(),
            network_disabled: false,
            network: Some(off(true, false)),
            timecode_disabled: false,
        },
    });
    assert_eq!(s.control().network_output(), off(true, false));
    assert!(!s.control().network_output_disabled());
    override_request(&mut s, false);
    assert_eq!(s.control().network_output(), off(true, false), "kept");
    override_request(&mut s, true);
    assert_eq!(s.control().network_output(), off(true, true));
    override_request(&mut s, false);
    assert_eq!(s.control().network_output(), off(false, false));
}

/// `/lx/go ,ifsT 7 0.5 "x"`, written out by hand so the encoder is not the oracle.
fn expected_bytes() -> Vec<u8> {
    [
        &b"/lx/go\0\0"[..],
        b",ifsT\0\0\0",
        &7i32.to_be_bytes(),
        &0.5f32.to_be_bytes(),
        b"x\0\0\0",
    ]
    .concat()
}

fn args() -> Vec<OscArg> {
    vec![
        OscArg::Int { value: 7 },
        OscArg::Float { value: 0.5 },
        OscArg::String { value: "x".into() },
        OscArg::Bool { value: true },
    ]
}

#[test]
fn go_sends_the_exact_osc_datagram_over_udp() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(GUARD)).unwrap();
    let port = socket.local_addr().unwrap().port();
    let mut s = show_of(
        vec![osc(1, "/lx/go", args())],
        patch("127.0.0.1", port, NetworkProtocol::Udp),
        None,
    );
    assert!(s.control().engine().problems(id(1)).is_empty());
    go(&mut s);
    s.run(256);
    let mut buf = [0u8; 2048];
    let (n, _) = socket.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..n], expected_bytes().as_slice());
    // The cue completed on its own, without waiting for anything.
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    // One message, once.
    socket
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    assert!(socket.recv_from(&mut buf).is_err());
}

#[test]
fn go_sends_a_slip_frame_over_tcp() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut s = show_of(
        vec![osc(1, "/lx/go", args())],
        patch("127.0.0.1", port, NetworkProtocol::Tcp),
        None,
    );
    go(&mut s);
    let mut accepted = None;
    crate::show::spin::spin_until("the show to connect", || {
        if let Ok((stream, _)) = listener.accept() {
            accepted = Some(stream);
            return true;
        }
        s.run(64);
        false
    });
    let mut stream = accepted.unwrap();
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(GUARD)).unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let mut decoder = SlipDecoder::new(65536);
    let mut events = Vec::new();
    decoder.feed(&bytes, &mut events);
    let frames: Vec<&Vec<u8>> = events
        .iter()
        .filter_map(|e| match e {
            SlipEvent::Frame(f) => Some(f),
            _ => None,
        })
        .collect();
    assert_eq!(frames, [&expected_bytes()]);
}

/// The OSC records of the show log (`log_tail`), oldest first.
fn osc_out_log(s: &mut OfflineShow) -> Vec<openlab_core::protocol::LogEntry> {
    use openlab_core::protocol::{LogKind, OkBody, ResultData};
    let id = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id,
        request: Request::LogTail { max: None },
    });
    match replies.last() {
        Some(ServerMessage::Result {
            outcome:
                Outcome::Ok(OkBody {
                    data: Some(ResultData::LogTail { entries, .. }),
                    ..
                }),
            ..
        }) => entries
            .iter()
            .filter(|e| e.kind == LogKind::OscOut)
            .cloned()
            .collect(),
        other => panic!("no log tail: {other:?}"),
    }
}

#[test]
fn a_network_cues_sent_message_is_logged_with_address_arguments_and_destination() {
    let fake = Arc::new(Fake::default());
    let (mut s, _clock) = show_logging(
        vec![osc(1, "/lx/go", args())],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
        true,
    );
    go(&mut s);
    s.run(256);
    s.settle_net();
    assert_eq!(fake.sent().len(), 1);
    let log = osc_out_log(&mut s);
    assert_eq!(log.len(), 1, "{log:#?}");
    assert_eq!(log[0].message, "/lx/go 7 0.5 \"x\" true to Desk");
    assert_eq!(log[0].source.as_deref(), Some("network: Desk"));
    assert_eq!(log[0].level, openlab_core::protocol::LogLevel::Info);
}

#[test]
fn a_message_the_override_holds_back_is_not_logged_as_sent() {
    let fake = Arc::new(Fake::default());
    let (mut s, _clock) = show_logging(
        vec![osc(1, "/lx/go", args())],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
        true,
    );
    override_request(&mut s, true);
    go(&mut s);
    s.run(256);
    s.settle_net();
    assert!(fake.sent().is_empty());
    assert!(osc_out_log(&mut s).is_empty());
}

#[test]
fn a_run_of_network_cues_logs_only_what_was_queued_and_never_more_than_the_limit() {
    let fake = Arc::new(Fake::default());
    let cues: Vec<_> = (1..=80u128)
        .map(|n| osc(n, &format!("/fade/{n}"), vec![OscArg::Float { value: 0.5 }]))
        .collect();
    let (mut s, clock) = show_logging(
        cues,
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
        true,
    );
    // Eighty GOs inside one logging window (the wall clock stands still), each message sent before
    // the next: a run all in one tick would fill the send queue first, and how much of it a full
    // queue refuses depends on how fast the machine's sender drains it.
    for _ in 0..80 {
        go(&mut s);
        s.run(4);
        s.settle_net();
    }
    let sent = fake.sent().len();
    assert_eq!(sent, 80, "every GO's message went out");
    let log = osc_out_log(&mut s);
    assert_eq!(log.len(), 50, "{}", log.len());
    assert_eq!(log[0].message, "/fade/1 0.5 to Desk");
    // When the window ends, one row says how many more were sent and not logged.
    clock.advance(10_000);
    s.run(64);
    let log = osc_out_log(&mut s);
    assert_eq!(log.len(), 51, "{log:#?}");
    let summary = &log[50];
    assert_eq!(
        summary.message,
        format!(
            "{} more OSC message(s) not logged (too many too fast)",
            sent - 50
        )
    );
    assert_eq!(summary.source.as_deref(), Some("network: Desk"));
}

/// QLab 5 records OSC output only while the Logs tab's tick is on, and starts with it off
/// (manual p. 165): a workspace that never asked logs no sent message, even one that went out.
#[test]
fn a_sent_message_is_not_logged_while_the_workspace_does_not_log_osc_output() {
    let fake = Arc::new(Fake::default());
    let mut s = show_of(
        vec![osc(1, "/lx/go", args())],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    go(&mut s);
    s.run(256);
    s.settle_net();
    assert_eq!(fake.sent().len(), 1, "sent all the same");
    assert!(osc_out_log(&mut s).is_empty());
}

/// M1: a Network cue that connects to another machine's OSC with a passcode sends it, but the
/// show log does not keep it.
#[test]
fn a_network_cues_connect_passcode_is_not_logged() {
    let fake = Arc::new(Fake::default());
    let (mut s, _clock) = show_logging(
        vec![osc(
            1,
            "/workspace/ABC/connect",
            vec![OscArg::String {
                value: "desk-passcode-55".into(),
            }],
        )],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
        true,
    );
    go(&mut s);
    s.run(256);
    s.settle_net();
    assert_eq!(fake.sent().len(), 1);
    let log = osc_out_log(&mut s);
    assert_eq!(
        log[0].message,
        format!(
            "/workspace/ABC/connect {} to Desk",
            openlab_engine::osc::HIDDEN_PASSCODE
        )
    );
    assert!(log.iter().all(|e| !e.message.contains("desk-passcode")));
}

#[test]
fn the_override_makes_network_cues_run_but_send_nothing() {
    let fake = Arc::new(Fake::default());
    let mut first = osc(1, "/lx/go", args());
    first.continue_mode = ContinueMode::AutoFollow;
    let mut s = show_of(
        vec![first, osc(2, "/second", vec![])],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    let revision = s.control().revision();
    let workspace_before = s.control().workspace().clone();

    let replies = override_request(&mut s, true);
    assert!(matches!(
        replies.as_slice(),
        [ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }]
    ));
    assert!(s.control().network_output_disabled());

    go(&mut s);
    s.run(256);
    s.settle_net();
    let msgs = s.take_outbound();
    // Both cues ran (the first auto-followed into the second) and completed.
    for n in [1, 2] {
        let seen: Vec<_> = states(&msgs, id(n)).into_iter().map(|(st, _)| st).collect();
        assert!(!seen.is_empty(), "cue {n} never ran");
        assert_eq!(s.control().engine().state(id(n)), CueState::Idle);
    }
    assert!(fake.sent().is_empty(), "{:?}", fake.sent());

    // Not part of the show: nothing changed in the workspace, and no revision was spent.
    assert_eq!(s.control().revision(), revision);
    assert_eq!(*s.control().workspace(), workspace_before);

    // Switched back on, the same GO sends.
    override_request(&mut s, false);
    assert!(!s.control().network_output_disabled());
    s.transport(openlab_core::protocol::TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(1)),
    });
    go(&mut s);
    s.run(256);
    s.settle_net();
    let addresses: Vec<Vec<u8>> = fake.sent().into_iter().map(|(_, b)| b).collect();
    assert_eq!(addresses.len(), 2);
    assert!(addresses[0].starts_with(b"/lx/go\0"));
    assert!(addresses[1].starts_with(b"/second\0"));
}

#[test]
fn the_override_is_reported_in_status_promptly_and_survives_no_restart() {
    let ws = {
        let mut ws = workspace(vec![]);
        ws.network_patches = vec![patch("127.0.0.1", 9000, NetworkProtocol::Udp)];
        ws
    };
    let clock = openlab_engine::control::ManualClock::new(1_700_000_000_000);
    let mut c = config(&ws);
    c.clock = clock.clock();
    c.status = Some(StatusConfig::default());
    let mut s = show_with(ws.clone(), c.clone());
    let first = statuses(s.take_outbound());
    assert_eq!(
        first.last().map(|st| st.network_output_disabled),
        Some(false)
    );

    // Flipped between two periodic statuses: sent early (after the minimum gap).
    clock.set(1_700_000_000_300);
    override_request(&mut s, true);
    s.tick();
    let early = statuses(s.take_outbound());
    assert_eq!(early.len(), 1);
    assert!(early[0].network_output_disabled);
    let text = openlab_core::protocol::encode_server(&ServerMessage::Status {
        status: Box::new(early[0].clone()),
    })
    .unwrap();
    assert!(text.contains("\"network_output_disabled\":true"), "{text}");

    // A new engine starts with output on: the override is not in the show file or any setting.
    let fresh = show_with(ws, c);
    assert!(!fresh.control().network_output_disabled());
}

/// QLab 5 does not flag a destination it cannot find: a host name that does not resolve leaves
/// the cue playable, GO sends (the worker resolves the name itself; the control thread never
/// waits on it), and once the name resolves the sender uses the looked-up addresses.
#[test]
fn an_unresolvable_host_does_not_break_its_cues_and_go_still_sends() {
    let fake = Arc::new(Fake::default());
    fake.name("lights.invalid", Err("no such host".into()));
    let mut s = show_of(
        vec![osc(1, "/lx/go", vec![])],
        patch("lights.invalid", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    // Looked up at load, off the control thread, by a name look-up alone.
    assert_eq!(fake.lookups(), 1);
    assert!(s.control().engine().problems(id(1)).is_empty());
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    s.settle_net();
    let msgs = s.take_outbound();
    assert!(!changes(&msgs).iter().any(|c| matches!(
        c,
        RuntimeChange::Problems { cue, .. } if *cue == id(1)
    )));

    // GO tries to send with no addresses known: the worker's own look-up fails, which is a
    // network_send_failed notice, not a broken cue.
    go(&mut s);
    s.run(256);
    s.settle_net();
    assert!(fake.sent().is_empty());
    let msgs = s.take_outbound();
    assert!(
        !warnings(&msgs)
            .iter()
            .any(|w| matches!(w, WireWarning::CueBroken { .. }))
    );
    assert!(
        notices(&msgs)
            .iter()
            .any(|(code, m)| code == "network_send_failed" && m.contains("no such host")),
        "{:?}",
        notices(&msgs)
    );

    // The name starts to resolve (the network came up). Nothing is looked up again before the
    // retry interval of virtual time (10 s) has passed; then the sender has the addresses.
    fake.name("lights.invalid", Ok(()));
    s.run(u64::from(RATE) * 9);
    s.settle_net();
    assert_eq!(fake.lookups(), 1, "no retry yet");
    s.run(u64::from(RATE) * 2);
    s.settle_net();
    assert_eq!(fake.lookups(), 2);
    s.transport(openlab_core::protocol::TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(1)),
    });
    go(&mut s);
    s.run(256);
    s.settle_net();
    assert_eq!(fake.sent().len(), 1);
    assert_eq!(
        fake.given.lock().unwrap().last(),
        Some(&vec![SocketAddr::from(([127, 0, 0, 1], 9000))])
    );
}

#[test]
fn a_destination_that_cannot_be_addressed_is_broken_without_any_look_up() {
    for (host, port) in [("not a host", 9000), ("", 9000), ("127.0.0.1", 0)] {
        let fake = Arc::new(Fake::default());
        let mut s = show_of(
            vec![osc(1, "/lx/go", vec![])],
            patch(host, port, NetworkProtocol::Udp),
            Some(Arc::clone(&fake)),
        );
        assert!(
            matches!(
                s.control().engine().problems(id(1)),
                [CueProblem::NetworkHostInvalid { .. }]
            ),
            "{host:?}:{port}"
        );
        go(&mut s);
        s.run(256);
        s.settle_net();
        assert!(fake.sent().is_empty());
        assert_eq!(fake.lookups(), 0);
    }
}

#[test]
fn a_message_that_is_not_valid_osc_is_broken_and_never_sent() {
    let fake = Arc::new(Fake::default());
    let mut s = show_of(
        vec![osc(1, "no-slash", vec![]), osc(2, "/ok", vec![])],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    assert!(matches!(
        s.control().engine().problems(id(1)),
        [CueProblem::NetworkMessageInvalid { .. }]
    ));
    go(&mut s);
    go(&mut s);
    s.run(256);
    s.settle_net();
    let sent = fake.sent();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.starts_with(b"/ok\0"));
}

#[test]
fn a_failed_send_is_a_warning_and_the_show_goes_on() {
    let fake = Arc::new(Fake::default());
    fake.fail_with(Some("network is unreachable"));
    let mut s = show_of(
        vec![osc(1, "/a", vec![]), osc(2, "/b", vec![])],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    go(&mut s);
    s.run(256);
    s.settle_net();
    let msgs = s.take_outbound();
    let seen = notices(&msgs);
    assert!(
        seen.iter()
            .any(|(code, message)| code == "network_send_failed"
                && message.contains("network is unreachable")
                && message.contains("udp://127.0.0.1:9000")),
        "{seen:?}"
    );
    // The cue itself finished, and the next GO works once the network is back.
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    fake.fail_with(None);
    go(&mut s);
    s.run(256);
    s.settle_net();
    assert_eq!(fake.sent().len(), 1);
    // The failure is in the show log too.
    assert!(
        s.control()
            .show_log()
            .tail(100)
            .iter()
            .any(|e| e.message.contains("network is unreachable"))
    );
}

#[test]
fn a_destination_that_never_answers_cannot_stall_the_control_loop() {
    let fake = Arc::new(Fake::default());
    let (entered, release) = fake.hold();
    // A Network cue to a stuck destination, then a Wait that must still time out on schedule.
    let mut s = show_of(
        vec![
            osc(1, "/stuck", vec![]),
            cue(2, CueKind::Wait { duration: 0.5 }),
        ],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    go(&mut s);
    entered.recv_timeout(GUARD).unwrap();
    // The sender is stuck inside `send` now; the loop carries on regardless.
    go(&mut s);
    let at = s.rendered();
    s.run(u64::from(RATE));
    assert!(s.rendered() >= at + u64::from(RATE));
    assert_eq!(
        s.control().engine().state(id(2)),
        CueState::Idle,
        "the Wait finished"
    );
    assert_eq!(s.stalls(), 0);
    assert_eq!(
        s.control().net_busy(),
        1,
        "still waiting for the destination"
    );
    release.send(()).unwrap();
    s.settle_net();
    assert_eq!(fake.sent().len(), 1);
}

#[test]
fn a_full_queue_refuses_messages_with_a_warning_instead_of_blocking() {
    use openlab_engine::control::LINK_QUEUE;
    let fake = Arc::new(Fake::default());
    let (entered, release) = fake.hold();
    let mut s = show_of(
        vec![osc(1, "/n", vec![])],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    start(&mut s, 1);
    entered.recv_timeout(GUARD).unwrap();
    // One message is inside `send`; the queue holds LINK_QUEUE more; the rest are refused.
    let extra = 7;
    let mut out = Vec::new();
    for _ in 0..LINK_QUEUE + extra {
        start(&mut s, 1);
        // On to the next block: the starts of one sample are bounded.
        s.step();
        out.extend(s.take_outbound());
    }
    s.run(256);
    out.extend(s.take_outbound());
    let refused = notices(&out)
        .into_iter()
        .filter(|(code, message)| code == "network_send_failed" && message.contains("not sent"))
        .count();
    assert_eq!(refused, extra);
    // Free the sender: everything that was accepted goes out, in order.
    let mut waiting: VecDeque<()> = (0..=LINK_QUEUE).map(|_| ()).collect();
    while waiting.pop_front().is_some() {
        let _ = release.send(());
    }
    s.settle_net();
    assert_eq!(fake.sent().len(), LINK_QUEUE + 1);
}

/// One GO of a group of hundreds of Network cues, half of them to a desk that does not answer:
/// the other desk gets every message of its own, in cue order, and none is refused for either.
#[test]
fn a_go_of_hundreds_of_network_cues_loses_none_and_a_dead_desk_holds_up_no_other() {
    use openlab_core::GroupMode;
    const EACH: u128 = 400;
    const DEAD: u16 = 9001;
    let fake = Arc::new(Fake::default());
    let (entered, release) = fake.hold_port(Some(DEAD));
    let dead_id = NetworkPatchId(Uuid::from_u128(2));
    let children = (1..=2 * EACH)
        .map(|n| {
            let mut c = osc(n, &format!("/cue/{n}"), vec![]);
            if let CueKind::Network { destination, .. } = &mut c.kind
                && n % 2 == 0
            {
                *destination = dead_id;
            }
            c
        })
        .collect();
    let mode = GroupMode::Timeline;
    let mut ws = workspace(vec![cue(
        5000,
        CueKind::Group {
            crossfade: Default::default(),
            mode,
            children,
        },
    )]);
    let desk = patch("127.0.0.1", 9000, NetworkProtocol::Udp);
    let mut dead = patch("127.0.0.1", DEAD, NetworkProtocol::Udp);
    dead.id = dead_id;
    ws.network_patches = vec![desk, dead];
    let mut c = config(&ws);
    c.net = NetTransport(Arc::<Fake>::clone(&fake));
    let mut s = show_with(ws, c);
    s.take_outbound();
    go(&mut s);
    entered.recv_timeout(GUARD).unwrap();
    s.run(256);
    // The dead desk's own messages alone are still waiting.
    let waiting = usize::try_from(EACH).unwrap();
    assert!(s.wait_for(|c| c.net_busy() <= waiting), "the live desk's");
    let to = |port: u16| -> Vec<Vec<u8>> {
        (fake.sent().into_iter())
            .filter(|(d, _)| d.port == port)
            .map(|(_, packet)| packet)
            .collect()
    };
    let want = |even: u128| -> Vec<Vec<u8>> {
        (1..=2 * EACH)
            .filter(|n| n % 2 == even)
            .map(|n| openlab_engine::osc::encode_message(&message(n)).unwrap())
            .collect()
    };
    assert_eq!(to(9000).len(), waiting, "each message to the live desk");
    assert_eq!(to(9000), want(1), "in cue order");
    assert_eq!(notices(&s.take_outbound()), vec![], "none refused");
    // It answers after all: its messages are there too.
    drop(release);
    s.settle_net();
    assert_eq!(to(DEAD), want(0));
}

fn message(n: u128) -> rosc::OscMessage {
    rosc::OscMessage {
        addr: format!("/cue/{n}"),
        args: vec![],
    }
}

#[test]
fn the_addresses_a_look_up_found_are_used_for_sending_not_looked_up_again() {
    let fake = Arc::new(Fake::default());
    let v6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 9000));
    let v4 = SocketAddr::from(([127, 0, 0, 1], 9000));
    *fake.addrs.lock().unwrap() = vec![v6, v4];
    let mut s = show_of(
        vec![osc(1, "/a", vec![]), osc(2, "/b", vec![])],
        patch("lights.local", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    go(&mut s);
    go(&mut s);
    s.run(256);
    s.settle_net();
    // Both messages went with what the one look-up found, the resolver's order intact (the
    // system transport then puts IPv4 first: `prefer_ipv4`).
    assert_eq!(
        *fake.given.lock().unwrap(),
        vec![vec![v6, v4], vec![v6, v4]]
    );
    assert_eq!(fake.lookups(), 1);
}

#[test]
fn a_message_that_waited_too_long_for_its_destination_is_dropped() {
    let fake = Arc::new(Fake::default());
    let (entered, release) = fake.hold();
    let mut s = show_of(
        vec![osc(1, "/first", vec![]), osc(2, "/second", vec![])],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    go(&mut s);
    entered.recv_timeout(GUARD).unwrap();
    go(&mut s);
    // The destination was stuck for two seconds.
    fake.clock.store(2000, Ordering::SeqCst);
    release.send(()).unwrap();
    release.send(()).unwrap();
    s.run(256);
    s.settle_net();
    let sent = fake.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.starts_with(b"/first\0"));
    let seen = notices(&s.take_outbound());
    assert!(
        seen.iter()
            .any(|(code, m)| code == "network_send_failed" && m.contains("destination too late")),
        "{seen:?}"
    );
}

#[test]
fn turning_the_override_on_stops_messages_already_queued() {
    let fake = Arc::new(Fake::default());
    let (entered, release) = fake.hold();
    let mut s = show_of(
        vec![osc(1, "/first", vec![]), osc(2, "/second", vec![])],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    go(&mut s);
    entered.recv_timeout(GUARD).unwrap();
    go(&mut s);
    override_request(&mut s, true);
    release.send(()).unwrap();
    release.send(()).unwrap();
    s.settle_net();
    let sent = fake.sent();
    assert_eq!(sent.len(), 1, "only the one already being sent: {sent:?}");
    assert!(sent[0].1.starts_with(b"/first\0"));
}

/// The app's New Network Cue in a workspace with no network patch (the golden message
/// `client/command_add_new_network_cue.json`, which the Swift test compares): the engine takes
/// the default patch and the cue in one step, shows the cue broken because it has no address yet,
/// and one undo removes both.
#[test]
fn a_network_cue_added_like_the_app_does_comes_with_its_patch_and_undoes_as_one() {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/protocol/client/command_add_new_network_cue.json"),
    )
    .unwrap();
    let mut message = openlab_core::protocol::decode_client(&text).unwrap();
    let ClientMessage::Command {
        id: rid, command, ..
    } = &mut message
    else {
        panic!("not a command");
    };
    // Only the list is pointed at this show's; the patch and cue are the app's.
    let openlab_core::Command::Transaction { commands } = command.as_mut() else {
        panic!("not a transaction");
    };
    let openlab_core::Command::AddCue { at, .. } = &mut commands[1] else {
        panic!("not an AddCue");
    };
    at.list = list_id();
    let mut ws = workspace(vec![]);
    ws.network_patches.clear();
    let config = config(&ws);
    let mut s = show_with(ws, config);
    *rid = s.request_id();
    let replies = s.send(message);
    assert!(
        replies.iter().all(|r| !matches!(
            r,
            ServerMessage::Result {
                outcome: Outcome::Error(_),
                ..
            }
        )),
        "{replies:?}"
    );
    let ws = s.control().workspace();
    assert_eq!(ws.network_patches.len(), 1);
    let destination = ws.network_patches[0].id;
    assert!(matches!(
        &ws.find_cue(id(14)).unwrap().kind,
        CueKind::Network { destination: d, address, .. } if *d == destination && address.is_empty()
    ));
    assert!(matches!(
        s.control().engine().problems(id(14)),
        [CueProblem::NetworkMessageInvalid { .. }]
    ));
    let undo = s.request_id();
    s.send(ClientMessage::Undo { id: undo });
    let ws = s.control().workspace();
    assert!(ws.network_patches.is_empty() && ws.find_cue(id(14)).is_none());
}

/// The loopback interface's name where choosing an interface works.
#[cfg(target_os = "macos")]
const LOOPBACK: &str = "lo0";
#[cfg(any(target_os = "linux", target_os = "android"))]
const LOOPBACK: &str = "lo";

/// A patch that names an interface sends its message out by that interface: here the loopback,
/// to a listener on it, through the control loop and the real transport.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
#[test]
fn go_sends_by_the_interface_the_patch_names() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(GUARD)).unwrap();
    let port = socket.local_addr().unwrap().port();
    let mut p = patch("127.0.0.1", port, NetworkProtocol::Udp);
    p.interface = Some(LOOPBACK.into());
    let mut s = show_of(vec![osc(1, "/lx/go", args())], p, None);
    assert!(s.control().engine().problems(id(1)).is_empty());
    go(&mut s);
    s.run(256);
    let mut buf = [0u8; 2048];
    let (n, _) = socket.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..n], expected_bytes().as_slice());
}

/// An interface this computer lacks (a show moved from another Mac) fails the send with a
/// warning that names it; the cue finishes and the show goes on.
#[test]
fn an_interface_the_computer_lacks_is_a_warning_and_the_show_goes_on() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let port = socket.local_addr().unwrap().port();
    let mut p = patch("127.0.0.1", port, NetworkProtocol::Udp);
    p.interface = Some("nosuch9".into());
    let mut s = show_of(vec![osc(1, "/a", vec![])], p, None);
    go(&mut s);
    s.run(256);
    s.settle_net();
    let msgs = s.take_outbound();
    let seen = notices(&msgs);
    assert!(
        seen.iter()
            .any(|(code, message)| code == "network_send_failed"
                && message.contains(&format!("udp://127.0.0.1:{port} via nosuch9"))),
        "{seen:?}"
    );
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
    let mut buf = [0u8; 64];
    assert!(socket.recv_from(&mut buf).is_err(), "nothing was sent");
}

// ----- A Network cue with a duration (QLab 5 manual pp. 366-368) -----

/// A Network cue that resends `address` for `seconds` at `fps` messages a second.
fn resending(n: u128, address: &str, seconds: f64, fps: u32) -> openlab_core::Cue {
    let mut c = osc(n, address, vec![]);
    if let CueKind::Network { send, .. } = &mut c.kind {
        send.duration = seconds;
        send.fps = fps;
    }
    c
}

/// Runs `seconds` of the show a tenth of a second at a time, each tenth's sends answered
/// before the next, so each failure is taken in at about the time it happened.
fn run_answered(s: &mut OfflineShow, seconds: u64) {
    for _ in 0..seconds * 10 {
        s.run(u64::from(RATE) / 10);
        s.settle_net();
    }
}

/// The show log's lines that contain `needle`, oldest first.
fn log_lines(s: &mut OfflineShow, needle: &str) -> Vec<String> {
    use openlab_core::protocol::{OkBody, ResultData};
    let id = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id,
        request: Request::LogTail { max: None },
    });
    match replies.last() {
        Some(ServerMessage::Result {
            outcome:
                Outcome::Ok(OkBody {
                    data: Some(ResultData::LogTail { entries, .. }),
                    ..
                }),
            ..
        }) => entries
            .iter()
            .filter(|e| e.message.contains(needle))
            .map(|e| e.message.clone())
            .collect(),
        other => panic!("no log tail: {other:?}"),
    }
}

#[test]
fn a_resending_cue_sends_its_message_at_its_rate_then_completes() {
    let fake = Arc::new(Fake::default());
    let mut s = show_of(
        vec![resending(1, "/lx/go", 1.0, 10)],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    go(&mut s);
    s.run(u64::from(RATE) / 2);
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    run_answered(&mut s, 2);
    // Ten a second for a second, the last on its end; every one the same datagram.
    let sent = fake.sent();
    assert_eq!(sent.len(), 11);
    assert!(sent.iter().all(|(_, p)| p.starts_with(b"/lx/go\0\0")));
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
}

#[test]
fn a_resending_cue_to_a_failing_destination_is_reported_at_most_once_a_second() {
    let fake = Arc::new(Fake::default());
    fake.fail_with(Some("no route to host"));
    let mut s = show_of(
        vec![resending(1, "/x", 3.0, 120)],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    go(&mut s);
    run_answered(&mut s, 4);
    let failed: Vec<String> = notices(&s.take_outbound())
        .into_iter()
        .filter(|(code, _)| code == "network_send_failed")
        .map(|(_, message)| message)
        .collect();
    // 361 failures over three seconds: one report a second, each after the first saying how
    // many it stands for.
    assert!((3..=4).contains(&failed.len()), "{failed:?}");
    assert!(
        failed[1..]
            .iter()
            .all(|m| m.contains("more since the last report")),
        "{failed:?}"
    );
    // The show went on: the cue ran its time and completed.
    assert_eq!(s.control().engine().state(id(1)), CueState::Idle);
}

#[test]
fn a_resending_cue_under_the_output_override_logs_at_most_once_a_second() {
    let fake = Arc::new(Fake::default());
    let mut s = show_of(
        vec![resending(1, "/x", 3.0, 120)],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    override_request(&mut s, true);
    go(&mut s);
    run_answered(&mut s, 4);
    assert!(fake.sent().is_empty());
    let lines = log_lines(&mut s, "network output is disabled");
    assert!((3..=4).contains(&lines.len()), "{lines:?}");
}

/// Flow: a Network cue's rate set the way an OSC `/cue/{n}/fps` write sets it (one field of the
/// kind), then GO with a one-second 1D fade: a message every thirtieth of a second, the first
/// on the start and the last on the end, from the start value to the end value.
#[test]
fn a_rate_set_over_osc_is_the_rate_a_one_second_fade_sends_at() {
    let fake = Arc::new(Fake::default());
    let mut cue = osc(
        1,
        "/lx/level",
        vec![OscArg::String {
            value: "#v#".into(),
        }],
    );
    if let CueKind::Network { send, .. } = &mut cue.kind {
        send.duration = 1.0;
        send.fps = 10;
        send.fade_type = openlab_core::NetworkFadeType::Fade1d;
        send.fade_from = 0.25;
        send.fade_to = 0.75;
    }
    let mut s = show_of(
        vec![cue],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    let mut fields = serde_json::Map::new();
    fields.insert("fps".into(), serde_json::json!(30));
    let rid = s.request_id();
    s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(openlab_core::Command::SetCueProperty {
            id: id(1),
            property: openlab_core::CueProperty::KindFields { value: fields },
        }),
        coalesce: None,
    });
    go(&mut s);
    run_answered(&mut s, 2);
    let sent = fake.sent();
    assert_eq!(sent.len(), 31);
    let value = |p: &[u8]| {
        let (_, args) = p.split_at(p.len() - 4);
        f32::from_be_bytes([args[0], args[1], args[2], args[3]])
    };
    assert!((value(&sent[0].1) - 0.25).abs() < 1e-6);
    assert!((value(&sent[30].1) - 0.75).abs() < 1e-6);
}

/// Sets fields of cue 1's kind, as the inspector does, and lets a twentieth of a second pass.
fn set_fields(s: &mut OfflineShow, fields: serde_json::Value) {
    let serde_json::Value::Object(value) = fields else {
        panic!("{fields}")
    };
    let rid = s.request_id();
    s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(openlab_core::Command::SetCueProperty {
            id: id(1),
            property: openlab_core::CueProperty::KindFields { value },
        }),
        coalesce: None,
    });
    s.run(u64::from(RATE) / 20);
}

/// Flow (#951): a 2D fade edited as the inspector edits it (its type, then the path's points),
/// broken while it has no path; then GO: both values arrive together, along the path, in whole
/// numbers.
#[test]
fn a_2d_fades_two_values_arrive_together_along_its_drawn_path() {
    let fake = Arc::new(Fake::default());
    let token = |t: &str| OscArg::String { value: t.into() };
    let mut cue = osc(1, "/pan", vec![token("#x#"), token("#y#")]);
    if let CueKind::Network { send, .. } = &mut cue.kind {
        send.duration = 1.0;
        send.fps = 10;
        send.number_type = openlab_core::NetworkNumberType::Integers;
    }
    let mut s = show_of(
        vec![cue],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    set_fields(&mut s, serde_json::json!({"fade_type": "fade_2d"}));
    assert_eq!(
        s.control().engine().problems(id(1)),
        [CueProblem::PathTooShort]
    );
    // 30 along x, then 20 down: 5 a message.
    let points = [(-10, 40), (20, 40), (20, 20)].map(|(x, y)| serde_json::json!({"x": x, "y": y}));
    set_fields(&mut s, serde_json::json!({"path": {"points": points}}));
    assert!(s.control().engine().problems(id(1)).is_empty());
    go(&mut s);
    run_answered(&mut s, 2);
    let sent: Vec<(i32, i32)> = (fake.sent().iter())
        .map(|(_, p)| {
            let int = |at: usize| i32::from_be_bytes(p[at..at + 4].try_into().unwrap());
            (int(p.len() - 8), int(p.len() - 4))
        })
        .collect();
    let expected: Vec<(i32, i32)> = (0..=10)
        .map(|k| k * 5)
        .map(|d: i32| (d.min(30) - 10, 40 - (d - 30).max(0)))
        .collect();
    assert_eq!(sent, expected);
}

/// A point of a 2D fade with no duration dragged with the live preview on: the operator is told
/// once a second of a destination that refuses every message; to one that takes them they keep
/// to the fade's rate, and the last place is sent.
#[test]
fn a_point_dragged_to_a_failing_destination_neither_floods_it_nor_the_log() {
    let fake = Arc::new(Fake::default());
    fake.fail_with(Some("no route to host"));
    let token = |t: &str| OscArg::String { value: t.into() };
    let mut cue = osc(1, "/pan", vec![token("#x#"), token("#y#")]);
    if let CueKind::Network { send, .. } = &mut cue.kind {
        send.fps = 10;
        send.fade_type = openlab_core::NetworkFadeType::Fade2d;
        send.number_type = openlab_core::NetworkNumberType::Integers;
    }
    let mut s = show_of(
        vec![cue],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    let path =
        |x: i32| serde_json::json!({"path": {"points": [{"x": 0, "y": 0}, {"x": x, "y": 1}]}});
    set_fields(&mut s, path(0));
    let rid = s.request_id();
    s.send(ClientMessage::Request {
        id: rid,
        request: Request::SetLiveFadePreview { on: true },
    });
    // Twenty edits a second for four seconds, twice.
    for x in 1..=80 {
        set_fields(&mut s, path(x));
        s.settle_net();
    }
    run_answered(&mut s, 1);
    let failed = notices(&s.take_outbound())
        .into_iter()
        .filter(|(code, _)| code == "network_send_failed")
        .count();
    assert!((3..=5).contains(&failed), "{failed}");
    fake.fail_with(None);
    let from = s.now();
    for x in 101..=180 {
        set_fields(&mut s, path(x));
    }
    // One message a tenth of a second of the drag, the first at once and the last after it.
    let turns = (s.now() - from) / u64::from(RATE / 10);
    run_answered(&mut s, 1);
    let sent = fake.sent();
    let count = sent.len() as u64;
    assert!(
        (turns - 1..=turns + 2).contains(&count),
        "{count} in {turns}"
    );
    let last = &sent.last().unwrap().1;
    assert_eq!(last[last.len() - 8..last.len() - 4], 180_i32.to_be_bytes());
}

/// In a new show an auditioned Network cue sends nothing, while the same cue in the show does.
#[test]
fn an_audition_with_nothing_set_sends_no_osc() {
    let fake = Arc::new(Fake::default());
    let mut s = show_of(
        vec![osc(1, "/lights/go", vec![])],
        patch("127.0.0.1", 9000, NetworkProtocol::Udp),
        Some(Arc::clone(&fake)),
    );
    let cue = id(1);
    s.transport(TransportAction::Start {
        cue,
        audition: true,
    });
    s.transport(TransportAction::Preview {
        cue,
        audition: true,
    });
    s.settle_net();
    assert_eq!(fake.sent(), vec![]);
    go(&mut s);
    s.settle_net();
    assert_eq!(fake.sent().len(), 1);
}

// ----- Text and hex patches -----

fn typed(n: u128, text: &str) -> openlab_core::Cue {
    let mut c = osc(n, "/lx/go", vec![]);
    if let CueKind::Network { send, .. } = &mut c.kind {
        send.text = text.into();
    }
    c
}

fn raw_patch(port: u16, protocol: NetworkProtocol, message: NetworkMessageType) -> NetworkPatch {
    NetworkPatch {
        message,
        ..patch("127.0.0.1", port, protocol)
    }
}

/// Hex over TCP: the bytes alone, a connection for each message, in order; the log's sent row
/// shows the pairs. Closing the show straight after loses none.
#[test]
fn hex_messages_over_tcp_are_the_bytes_alone_each_on_its_own_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (mut s, _) = show_logging(
        vec![typed(1, "02 41 4f 0D"), typed(2, "ff00")],
        raw_patch(port, NetworkProtocol::Tcp, NetworkMessageType::Hex),
        None,
        true,
    );
    go(&mut s);
    go(&mut s);
    s.run(256);
    s.settle_net();
    let logged: Vec<String> = osc_out_log(&mut s).into_iter().map(|e| e.message).collect();
    assert_eq!(logged, ["02 41 4F 0D to Desk", "FF 00 to Desk"]);
    drop(s);
    for sent in [&[0x02, 0x41, 0x4F, 0x0D][..], &[0xFF, 0x00]] {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(GUARD)).unwrap();
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, sent);
    }
}

/// A text is one datagram of what was typed; the log shows it on one line. The override holds it
/// back as it does an OSC message.
#[test]
fn a_text_message_over_udp_is_one_datagram_and_the_override_holds_it_back() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(GUARD)).unwrap();
    let port = socket.local_addr().unwrap().port();
    let (mut s, _) = show_logging(
        vec![typed(1, "held"), typed(2, "PLAY\n1")],
        raw_patch(port, NetworkProtocol::Udp, NetworkMessageType::Text),
        None,
        true,
    );
    override_request(&mut s, true);
    go(&mut s);
    s.run(256);
    override_request(&mut s, false);
    go(&mut s);
    s.run(256);
    let mut buf = [0u8; 64];
    let n = socket.recv(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"PLAY\n1");
    let logged: Vec<String> = osc_out_log(&mut s).into_iter().map(|e| e.message).collect();
    assert_eq!(logged, ["PLAY\\n1 to Desk"]);
}

/// Every message of a text cue that fails is reported, also with a duration stored for OSC (one
/// that repeats is reported at most once a second).
#[test]
fn a_failing_text_cue_is_reported_each_time() {
    let mut c = typed(1, "PLAY");
    if let CueKind::Network { send, .. } = &mut c.kind {
        send.duration = 5.0;
    }
    let fake = Arc::new(Fake::default());
    fake.fail_with(Some("no route"));
    let mut s = show_of(
        vec![c],
        raw_patch(9, NetworkProtocol::Udp, NetworkMessageType::Text),
        Some(fake),
    );
    let mut told = Vec::new();
    for _ in 0..3 {
        start(&mut s, 1);
        s.settle_net();
        s.run(64);
        told.extend(notices(&s.take_outbound()));
    }
    assert_eq!(told.len(), 3, "{told:?}");
    assert!(told.iter().all(|(code, _)| code == "network_send_failed"));
}
