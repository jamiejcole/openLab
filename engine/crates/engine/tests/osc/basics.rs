// SPDX-License-Identifier: GPL-3.0-or-later

//! The socket-free OSC layer (part 1): codec, SLIP, dispatch, sessions, replies.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::common::{rights, udp};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::ops::ControlFlow;
use std::time::Duration;

use openlab_core::protocol::{ClientMessage, Request, RequestId, TransportAction};
use openlab_core::{
    Command, CueId, CueListId, CueProperty, MAX_TIME, NumberAssignment, OSC_DICTIONARY_SHAPES,
    OSC_DICTIONARY_WORDS, OscAccess, OscAddressProblem, OscControlAction, OscControls, OscPasscode,
    OscRight, OscRights, WorkspaceId,
};
use openlab_engine::osc::{
    Address, CUE_VERBS, CueField, CuePattern, CueRef, DecodeError, DocShow, EVENT_BURST,
    EVENT_RESERVE, EVENTS_PER_SEC, Form, GLOBAL_MAX_FAILURES, GLOBAL_WINDOW, HIDDEN_PASSCODE,
    HeavyQueries, LOCKOUT, MATCH_BUDGET, MAX_ARRAY_DEPTH, MAX_BAD_PASSCODES, MAX_BUNDLE_DEPTH,
    MAX_FRAME_BYTES, MAX_KEYS_BYTES, MAX_KNOWN_IPS, MAX_MATCH_CHARS, MAX_MATCHES,
    MAX_MESSAGES_PER_PACKET, MAX_PACKET_BYTES, MAX_PEERS, MAX_QUERIES_WAITING,
    MAX_QUERIES_WAITING_PER_HOST, MAX_QUERY_WAIT, MAX_RECEIVED_LISTED_PER_CALL,
    MAX_REPLIES_PER_CALL, MAX_REPLY_BYTES_PER_CALL, MAX_REPLY_JSON_BYTES, MAX_UDP_DATAGRAM_BYTES,
    Osc, OscInput, OscShow, Outcome, Pace, Peer, Reply, SHAPES, SINGLE_DOC, Sessions, SlipDecoder,
    SlipEvent, Target, UDP_IDLE, Verb, WORDS, decode_packet, encode_message, parse_address,
    reply_message, slip_encode, upper,
};
use proptest::prelude::*;
use rosc::{OscMessage, OscPacket, OscTime, OscType};
use serde_json::{Value, json};
use uuid::Uuid;

const WS: u128 = 0xAB;
const LIST: CueListId = CueListId(Uuid::from_u128(0x11));
const LIST_B: CueListId = CueListId(Uuid::from_u128(0x12));
const CUE_1: CueId = CueId(Uuid::from_u128(0x101));
const CUE_25: CueId = CueId(Uuid::from_u128(0x102));
const TRIGGERED: CueId = CueId(Uuid::from_u128(0x103));
const CUE_7: CueId = CueId(Uuid::from_u128(0x107));
const GROUP: CueId = CueId(Uuid::from_u128(0x1A0));
const CHILD: CueId = CueId(Uuid::from_u128(0x111));
const CUE_20: CueId = CueId(Uuid::from_u128(0x120));

/// Every list and cue in workspace order, with its number text: list `Main` holds cues 1, 2.5, one
/// without a number, group 10 (with child 11) and 7; list `Second` holds cue 20.
fn tree() -> Vec<(Target, &'static str)> {
    vec![
        (Target::List(LIST), ""),
        (Target::Cue(CUE_1), "1"),
        (Target::Cue(CUE_25), "2.5"),
        (Target::Cue(TRIGGERED), ""),
        (Target::Cue(GROUP), "10"),
        (Target::Cue(CHILD), "11"),
        (Target::Cue(CUE_7), "7"),
        (Target::List(LIST_B), ""),
        (Target::Cue(CUE_20), "20"),
    ]
}

struct Show {
    access: OscAccess,
    list: Option<CueListId>,
    props: HashMap<(CueId, &'static str), Value>,
    running: Vec<CueId>,
    paused: Vec<CueId>,
    playheads: HashMap<CueListId, CueId>,
    preview: bool,
    /// Always audition, and whether every audition window is open (`None`: no video output).
    auditions: bool,
    windows: Option<bool>,
    controls: OscControls,
    capture: Option<u64>,
    enabled: bool,
    /// It cannot say where the playheads are now, as the OSC side's copy of a show.
    behind: bool,
    /// How often the whole show was written out for a `/cueLists`.
    built: std::cell::Cell<usize>,
}

impl Show {
    fn open() -> Self {
        let mut props = HashMap::new();
        props.insert((CUE_1, "name"), json!("Opening"));
        props.insert((CUE_1, "preWait"), json!(1.5));
        props.insert((CUE_1, "armed"), json!(true));
        Self {
            access: OscAccess::default(),
            list: Some(LIST),
            props,
            running: Vec::new(),
            paused: Vec::new(),
            playheads: HashMap::new(),
            preview: false,
            auditions: false,
            windows: Some(false),
            controls: OscControls::default(),
            capture: None,
            enabled: true,
            behind: false,
            built: std::cell::Cell::new(0),
        }
    }

    /// One passcode with all rights, and no rights without it (what a v3 show with a passcode
    /// migrates to).
    fn with_passcode(code: &str) -> Self {
        Self::with_access(OscAccess {
            no_passcode: OscRights::NONE,
            passcodes: vec![OscPasscode {
                passcode: code.to_owned(),
                rights: OscRights::ALL,
            }],
        })
    }

    fn with_access(access: OscAccess) -> Self {
        Self {
            access,
            ..Self::open()
        }
    }

    fn number_of(id: CueId) -> Option<&'static str> {
        tree()
            .into_iter()
            .find_map(|(t, n)| (t == Target::Cue(id) && !n.is_empty()).then_some(n))
    }
}

fn workspace() -> WorkspaceId {
    WorkspaceId(Uuid::from_u128(WS))
}

impl OscShow for Show {
    fn workspace_id(&self) -> WorkspaceId {
        workspace()
    }
    fn workspace_name(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed("Hamlet")
    }
    fn access(&self) -> &OscAccess {
        &self.access
    }
    fn active_list(&self) -> Option<CueListId> {
        self.list
    }
    fn knows_place(&self) -> bool {
        !self.behind
    }
    fn cue_by_number(&self, number: &str) -> Option<CueId> {
        tree().into_iter().find_map(|(t, n)| match t {
            Target::Cue(id) if n == number && !n.is_empty() => Some(id),
            _ => None,
        })
    }
    fn cue_exists(&self, id: CueId) -> bool {
        tree().iter().any(|(t, _)| *t == Target::Cue(id))
    }
    fn cue_property(&self, id: CueId, field: CueField) -> Option<Value> {
        let key = field.name();
        if let Some(value) = self.props.get(&(id, key)) {
            return Some(value.clone());
        }
        match field {
            CueField::Name => Show::number_of(id).map(|n| json!(format!("Cue {n}"))),
            CueField::Number => Some(json!(Show::number_of(id).unwrap_or(""))),
            CueField::UniqueId => Some(json!(upper(id))),
            CueField::IsRunning => Some(json!(self.running.contains(&id))),
            CueField::IsPaused => Some(json!(self.paused.contains(&id))),
            _ => None,
        }
    }
    fn writable(&self, id: CueId, field: CueField) -> bool {
        field != CueField::Rate || id == CUE_1
    }
    fn stepped(&self, id: CueId, field: CueField, by: f64) -> Option<f64> {
        Some(self.props.get(&(id, field.name()))?.as_f64()? + by)
    }
    fn live_fade_preview(&self) -> bool {
        self.preview
    }
    fn always_audition(&self) -> bool {
        self.auditions
    }
    fn audition_windows(&self) -> Option<bool> {
        self.windows
    }
    fn list_by_number(&self, number: &str) -> Option<CueListId> {
        (number == "Second").then_some(LIST_B)
    }
    fn osc_control(&self, path: &str) -> Option<OscControlAction> {
        self.controls.action_of(path)
    }
    fn osc_capture(&self) -> Option<u64> {
        self.capture
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn top_level_list(&self, cue: CueId) -> Option<CueListId> {
        match cue {
            CUE_20 => Some(LIST_B),
            CHILD => None,
            id if self.cue_exists(id) => Some(LIST),
            _ => None,
        }
    }
    fn playhead(&self, list: CueListId) -> Option<CueId> {
        self.playheads.get(&list).copied()
    }
    fn list_name(&self, list: CueListId) -> Option<String> {
        match list {
            LIST => Some("Main".into()),
            LIST_B => Some("Second".into()),
            _ => None,
        }
    }
    fn running_cues(&self, include_paused: bool) -> Vec<CueId> {
        tree()
            .into_iter()
            .filter_map(|(t, _)| match t {
                Target::Cue(id)
                    if self.running.contains(&id)
                        || (include_paused && self.paused.contains(&id)) =>
                {
                    Some(id)
                }
                _ => None,
            })
            .collect()
    }
    fn visit_targets(&self, visit: &mut dyn FnMut(Target, &str) -> ControlFlow<()>) {
        for (target, number) in tree() {
            if visit(target, number).is_break() {
                return;
            }
        }
    }
    fn cue_object(&self, id: CueId, _form: Form) -> Option<Value> {
        self.cue_exists(id)
            .then(|| json!({"uniqueID": upper(id), "number": Show::number_of(id).unwrap_or("")}))
    }
    fn cue_lists_object(&self, _form: Form) -> Value {
        self.built.set(self.built.get() + 1);
        json!([{"uniqueID": upper(LIST.0), "type": "Cue List"}])
    }
}

/// An endpoint that does not drop repeats: most tests send the same message again and again.
fn quiet_osc() -> Osc {
    let mut osc = Osc::new();
    osc.set_duplicate_window(Duration::ZERO);
    osc
}

fn tcp_at(conn: u64, last_octet: u8) -> Peer {
    Peer::Tcp {
        conn,
        ip: IpAddr::V4(Ipv4Addr::new(10, 0, 9, last_octet)),
    }
}

fn tcp_peer(conn: u64) -> Peer {
    tcp_at(conn, 1)
}

fn ip_n(i: usize) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(
        10,
        1,
        u8::try_from(i / 256).unwrap(),
        u8::try_from(i % 256).unwrap(),
    ))
}

fn msg(addr: &str, args: Vec<OscType>) -> OscMessage {
    OscMessage {
        addr: addr.to_owned(),
        args,
    }
}

fn bytes(m: &OscMessage) -> Vec<u8> {
    encode_message(m).unwrap()
}

fn s(text: &str) -> OscType {
    OscType::String(text.to_owned())
}

const T0: Duration = Duration::from_secs(100);

/// Sends one message as a datagram and returns what came out.
fn send(osc: &mut Osc, show: &Show, peer: Peer, now: Duration, m: &OscMessage) -> Outcome {
    osc.handle_datagram(peer, now, &bytes(m), show)
}

fn one_input(osc: &mut Osc, show: &Show, addr: &str, args: Vec<OscType>) -> OscInput {
    let out = send(osc, show, udp(), T0, &msg(addr, args));
    assert!(
        out.replies.is_empty(),
        "{addr}: unexpected {:?}",
        out.replies
    );
    assert_eq!(out.inputs.len(), 1, "{addr}: {out:?}");
    out.inputs.into_iter().next().unwrap()
}

fn transport(action: TransportAction) -> OscInput {
    OscInput::Transport(action)
}

fn reply_json(m: &OscMessage) -> Value {
    let [OscType::String(text)] = m.args.as_slice() else {
        panic!("reply must have one string argument: {m:?}");
    };
    serde_json::from_str(text).unwrap()
}

// ---- addresses -> inputs

#[test]
fn each_supported_address_becomes_its_protocol_input() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let cases: Vec<(&str, Vec<OscType>, OscInput)> = vec![
        (
            "/go",
            vec![],
            transport(TransportAction::Go {
                list: LIST,
                audition: false,
            }),
        ),
        ("/panic", vec![], transport(TransportAction::PANIC)),
        (
            "/panicInTime",
            vec![OscType::Float(1.5)],
            transport(TransportAction::Panic { over: Some(1.5) }),
        ),
        (
            "/go/7",
            vec![],
            transport(TransportAction::GoFrom {
                list: LIST,
                cue: CUE_7,
                audition: false,
            }),
        ),
        (
            "/playhead/nextSequence",
            vec![],
            transport(TransportAction::PlayheadNextSequence { list: LIST }),
        ),
        (
            "/playheadID/none",
            vec![],
            transport(TransportAction::SetPlayhead {
                list: LIST,
                cue: None,
            }),
        ),
        (
            "/cue/Second/playhead",
            vec![OscType::Int(20)],
            transport(TransportAction::SetPlayhead {
                list: LIST_B,
                cue: Some(CUE_20),
            }),
        ),
        ("/pause", vec![], transport(TransportAction::PauseAll)),
        ("/resume", vec![], transport(TransportAction::ResumeAll)),
        ("/reset", vec![], transport(TransportAction::ResetAll)),
        (
            "/playhead/next",
            vec![],
            transport(TransportAction::PlayheadNext { list: LIST }),
        ),
        (
            "/playhead/previous",
            vec![],
            transport(TransportAction::PlayheadPrevious { list: LIST }),
        ),
        (
            "/playhead/2.5",
            vec![],
            transport(TransportAction::SetPlayheadByNumber {
                list: LIST,
                number: "2.5".into(),
            }),
        ),
        (
            "/select/7",
            vec![],
            transport(TransportAction::SetPlayheadByNumber {
                list: LIST,
                number: "7".into(),
            }),
        ),
        (
            "/select/next",
            vec![],
            transport(TransportAction::PlayheadNext { list: LIST }),
        ),
        (
            "/cue/1/start",
            vec![],
            transport(TransportAction::Start {
                cue: CUE_1,
                audition: false,
            }),
        ),
        (
            "/cue/2.5/stop",
            vec![],
            transport(TransportAction::Stop {
                cue: CUE_25,
                fade_out: None,
            }),
        ),
        (
            "/cue/1/hardStop",
            vec![],
            transport(TransportAction::HardStop { cue: CUE_1 }),
        ),
        (
            "/cue/1/pause",
            vec![],
            transport(TransportAction::Pause { cue: CUE_1 }),
        ),
        (
            "/cue/1/resume",
            vec![],
            transport(TransportAction::Resume { cue: CUE_1 }),
        ),
        (
            "/cue/1/load",
            vec![],
            transport(TransportAction::Load {
                cue: CUE_1,
                at: 0.0,
            }),
        ),
        (
            "/cue/1/load",
            vec![OscType::Float(2.5)],
            transport(TransportAction::Load {
                cue: CUE_1,
                at: 2.5,
            }),
        ),
        (
            "/cue/1/reset",
            vec![],
            transport(TransportAction::Reset { cue: CUE_1 }),
        ),
        (
            "/cue/1/preview",
            vec![],
            transport(TransportAction::Preview {
                cue: CUE_1,
                audition: false,
            }),
        ),
        (
            "/cue_id/00000000-0000-0000-0000-000000000102/start",
            vec![],
            transport(TransportAction::Start {
                cue: CUE_25,
                audition: false,
            }),
        ),
    ];
    for (addr, args, expected) in cases {
        assert_eq!(one_input(&mut osc, &show, addr, args), expected, "{addr}");
    }
    assert_eq!(osc.stats().rejected, 0);
}

#[test]
fn inputs_become_the_messages_the_ui_sends() {
    let input = transport(TransportAction::PANIC);
    assert_eq!(
        input.into_client_message(RequestId(9)).unwrap(),
        ClientMessage::Transport {
            id: RequestId(9),
            action: TransportAction::PANIC
        }
    );
}

#[test]
fn cue_properties_are_set_with_commands() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let set = |property| {
        OscInput::Command(Box::new(Command::SetCueProperty {
            id: CUE_1,
            property,
        }))
    };
    let cases: Vec<(&str, OscType, OscInput)> = vec![
        (
            "name",
            s("Intro"),
            set(CueProperty::Name {
                value: "Intro".into(),
            }),
        ),
        (
            "notes",
            s("watch the lift"),
            set(CueProperty::Notes {
                value: "watch the lift".into(),
                runs: Vec::new(),
            }),
        ),
        (
            "preWait",
            OscType::Int(3),
            set(CueProperty::PreWait { value: 3.0 }),
        ),
        (
            "postWait",
            OscType::Double(0.25),
            set(CueProperty::PostWait { value: 0.25 }),
        ),
        (
            "duration",
            OscType::Float(2.5),
            set(CueProperty::Duration { value: 2.5 }),
        ),
        (
            "duration",
            OscType::Double(MAX_TIME),
            set(CueProperty::Duration { value: MAX_TIME }),
        ),
        (
            "armed",
            OscType::Int(0),
            set(CueProperty::Armed { value: false }),
        ),
        (
            "flagged",
            OscType::Bool(true),
            set(CueProperty::Flagged { value: true }),
        ),
        (
            "number",
            s("12"),
            OscInput::Command(Box::new(Command::SetCueNumbers {
                numbers: vec![NumberAssignment {
                    id: CUE_1,
                    number: Some("12".into()),
                }],
            })),
        ),
        (
            "number",
            OscType::Float(3.0),
            OscInput::Command(Box::new(Command::SetCueNumbers {
                numbers: vec![NumberAssignment {
                    id: CUE_1,
                    number: Some("3".into()),
                }],
            })),
        ),
        (
            "number",
            s(""),
            OscInput::Command(Box::new(Command::SetCueNumbers {
                numbers: vec![NumberAssignment {
                    id: CUE_1,
                    number: None,
                }],
            })),
        ),
    ];
    for (field, arg, expected) in cases {
        let addr = format!("/cue/1/{field}");
        assert_eq!(
            one_input(&mut osc, &show, &addr, vec![arg]),
            expected,
            "{addr}"
        );
    }
}

#[test]
fn bad_property_arguments_get_an_error_reply_and_no_input() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let cases: Vec<(&str, Vec<OscType>)> = vec![
        ("/cue/1/name", vec![OscType::Int(3)]),
        ("/cue/1/name", vec![s("a"), s("b")]),
        ("/cue/1/preWait", vec![OscType::Float(-1.0)]),
        ("/cue/1/preWait", vec![OscType::Double(MAX_TIME + 0.5)]),
        ("/cue/1/postWait", vec![OscType::Double(MAX_TIME + 0.5)]),
        ("/cue/1/duration", vec![OscType::Float(-0.5)]),
        ("/cue/1/duration", vec![OscType::Double(MAX_TIME + 0.5)]),
        ("/cue/1/duration", vec![OscType::Double(f64::NAN)]),
        ("/cue/1/duration", vec![s("3")]),
        ("/cue/1/duration", vec![OscType::Int(1), OscType::Int(2)]),
        ("/cue/1/preWait", vec![OscType::Float(f32::NAN)]),
        ("/cue/1/preWait", vec![OscType::Double(f64::INFINITY)]),
        ("/cue/1/armed", vec![OscType::Int(2)]),
        ("/cue/1/number", vec![OscType::Nil]),
        ("/cue/1/load", vec![OscType::Float(-0.5)]),
        ("/cue/1/load", vec![s("x")]),
        ("/cue/1/start", vec![OscType::Int(1)]),
    ];
    for (addr, args) in cases {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, args.clone()));
        assert!(out.inputs.is_empty(), "{addr} {args:?}");
        assert_eq!(out.replies.len(), 1, "{addr} {args:?}");
        assert_eq!(reply_json(&out.replies[0])["status"], "error");
    }
    assert_eq!(osc.stats().rejected, 17);
}

#[test]
fn property_get_replies_with_the_value() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/1/name", vec![]));
    assert!(out.inputs.is_empty());
    let [reply] = out.replies.as_slice() else {
        panic!("{out:?}")
    };
    assert_eq!(reply.addr, "/reply/cue/1/name");
    // As QLab writes it: the workspace id in upper case, the address in its full form.
    assert_eq!(
        reply_json(reply),
        json!({
            "workspace_id": upper(workspace()),
            "address": format!("/workspace/{}/cue/1/name", upper(workspace())),
            "status": "ok",
            "data": "Opening",
        })
    );
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/1/preWait", vec![]));
    assert_eq!(reply_json(&out.replies[0])["data"], json!(1.5));
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/1/armed", vec![]));
    assert_eq!(reply_json(&out.replies[0])["data"], json!(true));
    // A cue without that property: an error with no data.
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/2.5/notes", vec![]));
    assert_eq!(
        reply_json(&out.replies[0]),
        json!({
            "workspace_id": upper(workspace()),
            "address": format!("/workspace/{}/cue/2.5/notes", upper(workspace())),
            "status": "error",
        })
    );
}

#[test]
fn unknown_cues_and_missing_list_are_error_replies() {
    let mut show = Show::open();
    let mut osc = quiet_osc();
    for addr in [
        "/cue/99/start",
        "/cue_id/00000000-0000-0000-0000-0000000fffff/start",
        "/cue_id/not-a-uuid/start",
        // Lower case is not a cue id; QLab's are upper case.
        "/cue_id/00000000-0000-0000-0000-0000000001a0/start",
        // Patterns that match nothing.
        "/cue/zzz*/start",
        "/cue/[a-c]/start",
        "/cue/{x,y}/start",
        // Nothing running and no playhead: the pseudo-cues reach nothing.
        "/cue/active/name",
        "/cue/selected/name",
        "/cue/playhead/start",
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
        assert!(out.inputs.is_empty(), "{addr}");
        let [reply] = out.replies.as_slice() else {
            panic!("{addr}: {out:?}")
        };
        assert_eq!(reply_json(reply)["status"], "error", "{addr}");
        assert_eq!(
            reply_json(reply)["address"],
            format!("/workspace/{}{addr}", upper(workspace()))
        );
        assert!(reply_json(reply).get("data").is_none(), "{addr}");
    }
    show.list = None;
    for addr in ["/go", "/playhead/next", "/select/previous"] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
        assert!(out.inputs.is_empty(), "{addr}");
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{addr}");
    }
}

/// Over OSC there is no address for a GoTo's then-go, a Stop's fade-out or the four key actions
/// QLab 5 lacks: each is an error reply and no input, and the next message is still served.
#[test]
fn osc_has_no_then_go_stop_fade_out_or_removed_key_action_and_keeps_serving() {
    let show = Show::open();
    let mut osc = quiet_osc();
    for addr in [
        "/cue/1/thenGo",
        "/cue/1/fadeOut",
        "/stopAll",
        "/startSelected",
        "/stopSelected",
        "/resetSelected",
    ] {
        let out = send(
            &mut osc,
            &show,
            udp(),
            T0,
            &msg(addr, vec![OscType::Int(1)]),
        );
        assert!(out.inputs.is_empty(), "{addr}");
        let [reply] = out.replies.as_slice() else {
            panic!("{addr}: {out:?}")
        };
        assert_eq!(reply_json(reply)["status"], "error", "{addr}");
    }
    assert_eq!(osc.stats().unknown_address, 6);
    assert_eq!(
        one_input(&mut osc, &show, "/go", vec![]),
        transport(TransportAction::Go {
            list: LIST,
            audition: false
        })
    );
}

#[test]
fn unknown_addresses_get_an_error_reply_and_unusable_ones_are_dropped_and_counted() {
    let show = Show::open();
    let mut osc = quiet_osc();
    // Wrongly cased ones too: addresses are case-sensitive.
    for addr in [
        "/nothing/here",
        "/cue/1/unknown",
        "/cue",
        "/workspace/x",
        "/GO",
        "/Cue/1/start",
        "/cue/1/NAME",
        "/cue/1/prewait",
        "/VERSION",
        "/hardPanic",
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
        assert!(out.inputs.is_empty(), "{addr}");
        let [reply] = out.replies.as_slice() else {
            panic!("{addr}: {out:?}")
        };
        assert_eq!(
            reply_json(reply),
            json!({
                "workspace_id": upper(workspace()),
                "address": format!("/workspace/{}{addr}", upper(workspace())),
                "status": "error",
            }),
            "{addr}"
        );
        assert_eq!(reply.addr, format!("/reply{addr}"));
    }
    assert_eq!(osc.stats().unknown_address, 10);
    // Not addresses at all: empty parts, too many parts, too long. (rosc refuses to encode
    // none of them, so they reach the dispatcher.)
    let long = format!("/{}", "a".repeat(300));
    for addr in ["/cue//start", "//go", "/a/b/c/d/e/f/g/h/i", long.as_str()] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
        assert_eq!(out, Outcome::default(), "{addr}");
    }
    assert_eq!(osc.stats().bad_address, 4);
    // A trailing slash is tolerated.
    assert_eq!(
        one_input(&mut osc, &show, "/go/", vec![]),
        transport(TransportAction::Go {
            list: LIST,
            audition: false
        })
    );
}

// ---- /workspace/{id}/ prefix

#[test]
fn workspace_prefix_with_the_right_id_works_for_every_form() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let id = upper(workspace());
    assert_eq!(
        one_input(&mut osc, &show, &format!("/workspace/{id}/go"), vec![]),
        transport(TransportAction::Go {
            list: LIST,
            audition: false
        })
    );
    assert_eq!(
        one_input(
            &mut osc,
            &show,
            &format!("/workspace/{id}/cue/1/start"),
            vec![]
        ),
        transport(TransportAction::Start {
            cue: CUE_1,
            audition: false
        })
    );
    assert_eq!(
        one_input(
            &mut osc,
            &show,
            &format!("/workspace/{id}/playhead/2.5"),
            vec![]
        ),
        transport(TransportAction::SetPlayheadByNumber {
            list: LIST,
            number: "2.5".into()
        })
    );
    // A reply to a prefixed address keeps the prefix.
    let asked = format!("/workspace/{id}/cue/1/name");
    let out = send(&mut osc, &show, udp(), T0, &msg(&asked, vec![]));
    assert_eq!(out.replies[0].addr, format!("/reply{asked}"));
    assert_eq!(reply_json(&out.replies[0])["address"], asked);
}

#[test]
fn a_wrong_or_lower_case_workspace_id_is_an_error_with_only_address_and_status() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let lower = format!("/workspace/{}/cue/1/name", workspace());
    for addr in [
        "/workspace/00000000-0000-0000-0000-000000000001/go",
        "/workspace/00000000-0000-0000-0000-000000000001/connect",
        "/workspace/nonsense/cue/1/start",
        // The right id in lower case is not the right id.
        lower.as_str(),
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
        assert!(out.inputs.is_empty(), "{addr}");
        let [reply] = out.replies.as_slice() else {
            panic!("{addr}: {out:?}")
        };
        assert_eq!(reply.addr, format!("/reply{addr}"));
        assert_eq!(
            reply_json(reply),
            json!({"address": addr, "status": "error"}),
            "{addr}"
        );
    }
    assert_eq!(osc.stats().wrong_workspace, 4);
    // The same before a passcode is given, and over TCP.
    let guarded = Show::with_passcode("x");
    let out = send(
        &mut osc,
        &guarded,
        tcp_peer(1),
        T0,
        &msg("/workspace/nonsense/go", vec![]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    // Application-level queries are not available under the prefix.
    let under = format!("/workspace/{}/version", upper(workspace()));
    let out = send(&mut osc, &show, udp(), T0, &msg(&under, vec![]));
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    assert_eq!(
        reply_json(&out.replies[0])["workspace_id"],
        upper(workspace())
    );
}

// ---- passcode

#[test]
fn without_a_passcode_nothing_needs_connect_and_connect_is_accepted() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let out = send(&mut osc, &show, udp(), T0, &msg("/go", vec![]));
    assert_eq!(out.inputs.len(), 1);
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/connect", vec![s("anything")]),
    );
    let reply = reply_json(&out.replies[0]);
    assert_eq!(
        (reply["status"].as_str(), reply["data"].as_str()),
        (Some("ok"), Some("ok:view|edit|control"))
    );
    assert_eq!(out.replies[0].addr, "/reply/connect");
}

#[test]
fn with_a_passcode_everything_but_connect_is_denied_until_connected() {
    let show = Show::with_passcode("s3cret");
    let mut osc = quiet_osc();
    let tcp = tcp_peer(1);
    // TCP and UDP peers are both told, as QLab does (a UDP reply is held to the byte budget of
    // peers that may not ask yet).
    let out = send(&mut osc, &show, tcp, T0, &msg("/go", vec![]));
    assert!(out.inputs.is_empty());
    assert_eq!(
        reply_json(&out.replies[0]),
        json!({
            "address": format!("/workspace/{}/go", upper(workspace())),
            "status": "denied",
            "workspace_id": upper(workspace()),
        })
    );
    let out = send(&mut osc, &show, udp(), T0, &msg("/go", vec![]));
    assert!(out.inputs.is_empty());
    assert_eq!(out.replies[0].addr, "/reply/go");
    assert_eq!(reply_json(&out.replies[0])["status"], "denied");
    assert_eq!(osc.stats().denied, 2);
    // Denial comes before anything about the show is revealed.
    let out = send(&mut osc, &show, tcp, T0, &msg("/cue/99/start", vec![]));
    assert_eq!(reply_json(&out.replies[0])["status"], "denied");
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/udpReplyPort", vec![OscType::Int(5000)]),
    );
    // An application-level message: no workspace id in the reply.
    assert_eq!(
        reply_json(&out.replies[0]),
        json!({"address": "/udpReplyPort", "status": "denied"})
    );
    // `/updates` works at any access level (what is sent is filtered by View when it goes out).
    let out = send(
        &mut osc,
        &show,
        tcp,
        T0,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    assert!(out.replies.is_empty());
}

#[test]
fn the_right_passcode_connects_and_the_wrong_one_does_not() {
    let show = Show::with_passcode("s3cret");
    let mut osc = quiet_osc();
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/connect", vec![s("nope")]),
    );
    let reply = reply_json(&out.replies[0]);
    // QLab: a wrong passcode is an `ok` status with the data `badpass`.
    assert_eq!(
        (reply["status"].as_str(), reply["data"].as_str()),
        (Some("ok"), Some("badpass"))
    );
    assert!(
        send(&mut osc, &show, udp(), T0, &msg("/go", vec![]))
            .inputs
            .is_empty()
    );
    // The wrong type, or too many arguments, is a wrong passcode.
    for args in [
        vec![OscType::Int(0)],
        vec![OscType::Float(1.0)],
        vec![s("s3cret"), s("x")],
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg("/connect", args));
        assert_eq!(reply_json(&out.replies[0])["data"], "badpass");
    }
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/connect", vec![s("s3cret")]),
    );
    assert_eq!(reply_json(&out.replies[0])["data"], "ok:view|edit|control");
    assert_eq!(
        send(&mut osc, &show, udp(), T0, &msg("/go", vec![]))
            .inputs
            .len(),
        1
    );
    // Another peer is not connected by it.
    let other = Peer::Udp(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 8)));
    assert!(
        send(&mut osc, &show, other, T0, &msg("/go", vec![]))
            .inputs
            .is_empty()
    );
    // The prefixed form connects too.
    let asked = format!("/workspace/{}/connect", upper(workspace()));
    let out = send(&mut osc, &show, other, T0, &msg(&asked, vec![s("s3cret")]));
    assert_eq!(out.replies[0].addr, format!("/reply{asked}"));
    assert_eq!(
        send(&mut osc, &show, other, T0, &msg("/go", vec![]))
            .inputs
            .len(),
        1
    );
}

#[test]
fn repeated_wrong_passcodes_lock_the_peer_out_for_a_while() {
    let show = Show::with_passcode("s3cret");
    let mut osc = quiet_osc();
    for _ in 0..MAX_BAD_PASSCODES {
        let out = send(&mut osc, &show, udp(), T0, &msg("/connect", vec![s("x")]));
        assert_eq!(reply_json(&out.replies[0])["data"], "badpass");
    }
    // Even the right passcode is refused during the lockout.
    let during = T0 + LOCKOUT - Duration::from_secs(1);
    let out = send(
        &mut osc,
        &show,
        udp(),
        during,
        &msg("/connect", vec![s("s3cret")]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "denied");
    assert!(
        send(&mut osc, &show, udp(), during, &msg("/go", vec![]))
            .inputs
            .is_empty()
    );
    let after = T0 + LOCKOUT;
    let out = send(
        &mut osc,
        &show,
        udp(),
        after,
        &msg("/connect", vec![s("s3cret")]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "ok");
}

#[test]
fn a_wrong_passcode_never_drops_a_connected_peer_and_reset_forgets_everyone() {
    let show = Show::with_passcode("s3cret");
    let mut osc = quiet_osc();
    let console = udp();
    send(
        &mut osc,
        &show,
        console,
        T0,
        &msg("/connect", vec![s("s3cret")]),
    );
    send(
        &mut osc,
        &show,
        console,
        T0,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    // Many bad /connects from the same address (a forger, or someone behind the same NAT):
    // the console stays connected and subscribed. Its wrong guesses count like anyone's, so
    // after the limit its `/connect` is `denied` (a lockout), but nothing else is.
    for n in 0..MAX_BAD_PASSCODES * 3 {
        let out = send(
            &mut osc,
            &show,
            console,
            T0,
            &msg("/connect", vec![s("bad")]),
        );
        let body = reply_json(&out.replies[0]);
        if n < MAX_BAD_PASSCODES {
            assert_eq!(body["data"], "badpass");
        } else {
            assert_eq!(body["status"], "denied");
        }
        let out = send(&mut osc, &show, console, T0, &msg("/go", vec![]));
        assert_eq!(out.inputs.len(), 1);
    }
    assert_eq!(osc.update_subscribers(T0), vec![console]);
    // Once the lockout is over it can re-send the right passcode.
    let later = T0 + Duration::from_secs(31);
    let out = send(
        &mut osc,
        &show,
        console,
        later,
        &msg("/connect", vec![s("s3cret")]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "ok");
    osc.reset_sessions();
    assert!(
        send(&mut osc, &show, udp(), T0, &msg("/go", vec![]))
            .inputs
            .is_empty()
    );
}

// ---- updates

#[test]
fn updates_toggle_the_subscription() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let tcp = tcp_peer(5);
    // QLab sends no reply when `/updates` is allowed.
    let out = send(
        &mut osc,
        &show,
        tcp,
        T0,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    assert!(out.replies.is_empty());
    assert_eq!(osc.update_subscribers(T0), vec![tcp]);
    send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/updates", vec![OscType::Bool(true)]),
    );
    let mut subs = osc.update_subscribers(T0);
    subs.sort_by_key(|p| matches!(p, Peer::Tcp { .. }));
    assert_eq!(subs, vec![udp(), tcp]);
    send(
        &mut osc,
        &show,
        tcp,
        T0,
        &msg("/updates", vec![OscType::Int(0)]),
    );
    assert_eq!(osc.update_subscribers(T0), vec![udp()]);
    // Unsubscribing a peer that never subscribed creates nothing.
    let stranger = tcp_peer(77);
    let out = send(
        &mut osc,
        &show,
        stranger,
        T0,
        &msg("/updates", vec![OscType::Int(0)]),
    );
    assert!(out.replies.is_empty());
    assert_eq!(osc.update_subscribers(T0), vec![udp()]);
    // Closing a connection ends its subscription.
    send(
        &mut osc,
        &show,
        tcp,
        T0,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    osc.disconnect(tcp);
    assert_eq!(osc.update_subscribers(T0), vec![udp()]);
}

#[test]
fn bad_updates_arguments_are_errors() {
    let show = Show::open();
    let mut osc = quiet_osc();
    for args in [
        vec![],
        vec![OscType::Int(2)],
        vec![s("1")],
        vec![OscType::Int(1), OscType::Int(1)],
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg("/updates", args));
        assert_eq!(
            reply_json(&out.replies[0]),
            json!({"address": "/updates", "status": "error"})
        );
    }
    assert!(osc.update_subscribers(T0).is_empty());
}

#[test]
fn a_silent_udp_peer_stops_getting_updates_but_a_tcp_one_does_not() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let tcp = tcp_peer(1);
    send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    send(
        &mut osc,
        &show,
        tcp,
        T0,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    // Some other peer's traffic, long after, triggers the sweep.
    let later = T0 + UDP_IDLE + Duration::from_secs(11);
    let other = Peer::Udp(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9)));
    send(&mut osc, &show, other, later, &msg("/go", vec![]));
    assert_eq!(osc.update_subscribers(T0), vec![tcp]);
}

#[test]
fn a_udp_peer_that_keeps_talking_is_not_expired() {
    let show = Show::open();
    let mut osc = quiet_osc();
    send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    let mut now = T0;
    for _ in 0..5 {
        now += UDP_IDLE / 2;
        send(&mut osc, &show, udp(), now, &msg("/go", vec![]));
    }
    assert_eq!(osc.update_subscribers(T0), vec![udp()]);
}

#[test]
fn a_flood_of_spoofed_subscribers_cannot_evict_a_subscribed_console() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let sub = [OscType::Int(1)];
    // The console subscribes first, so it is the longest silent peer.
    let console = Peer::Udp(ip_n(0));
    send(&mut osc, &show, console, T0, &msg("/updates", sub.to_vec()));
    for i in 1..MAX_PEERS {
        let now = T0 + Duration::from_millis(u64::try_from(i).unwrap());
        send(
            &mut osc,
            &show,
            Peer::Udp(ip_n(i)),
            now,
            &msg("/updates", sub.to_vec()),
        );
    }
    assert_eq!(osc.update_subscribers(T0).len(), MAX_PEERS);
    // More spoofed sources are refused, not let in at the console's expense.
    let later = T0 + Duration::from_secs(5);
    for i in MAX_PEERS..MAX_PEERS + 50 {
        let out = send(
            &mut osc,
            &show,
            Peer::Udp(ip_n(i)),
            later,
            &msg("/updates", sub.to_vec()),
        );
        assert_eq!(reply_json(&out.replies[0])["status"], "error");
    }
    let subs = osc.update_subscribers(T0);
    assert_eq!(subs.len(), MAX_PEERS);
    assert!(subs.contains(&console));
    // The console keeps talking, so it outlives the silent flood; then there is room again.
    let mut now = later;
    for _ in 0..3 {
        now += UDP_IDLE / 2;
        send(&mut osc, &show, console, now, &msg("/go", vec![]));
    }
    let out = send(
        &mut osc,
        &show,
        Peer::Udp(ip_n(MAX_PEERS + 100)),
        now,
        &msg("/updates", sub.to_vec()),
    );
    assert!(out.replies.is_empty());
    assert!(osc.update_subscribers(now).contains(&console));
}

#[test]
fn wrong_passcodes_from_one_ip_lock_it_out_even_over_new_tcp_connections() {
    let show = Show::with_passcode("s3cret");
    let mut osc = quiet_osc();
    for conn in 0..u64::from(MAX_BAD_PASSCODES) {
        let out = send(
            &mut osc,
            &show,
            tcp_at(conn, 5),
            T0,
            &msg("/connect", vec![s("x")]),
        );
        assert_eq!(reply_json(&out.replies[0])["data"], "badpass");
    }
    // A fresh connection from the same machine is still locked out, even with the right code.
    let out = send(
        &mut osc,
        &show,
        tcp_at(100, 5),
        T0,
        &msg("/connect", vec![s("s3cret")]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "denied");
    // Another machine is not.
    let out = send(
        &mut osc,
        &show,
        tcp_at(101, 6),
        T0,
        &msg("/connect", vec![s("s3cret")]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "ok");
    // After the lockout the first machine may try again.
    let out = send(
        &mut osc,
        &show,
        tcp_at(102, 5),
        T0 + LOCKOUT,
        &msg("/connect", vec![s("s3cret")]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "ok");
}

#[test]
fn rotating_source_addresses_hits_the_global_failure_budget() {
    let show = Show::with_passcode("s3cret");
    let mut osc = quiet_osc();
    let console = udp();
    send(
        &mut osc,
        &show,
        console,
        T0,
        &msg("/connect", vec![s("s3cret")]),
    );
    // One wrong guess from each of many addresses: none is locked out by itself.
    for i in 0..GLOBAL_MAX_FAILURES as usize {
        let out = send(
            &mut osc,
            &show,
            Peer::Udp(ip_n(i + 10)),
            T0,
            &msg("/connect", vec![s("x")]),
        );
        assert_eq!(reply_json(&out.replies[0])["data"], "badpass", "guess {i}");
    }
    // Now every new /connect is refused, even a right one from a fresh address...
    let fresh = Peer::Udp(ip_n(999));
    let out = send(
        &mut osc,
        &show,
        fresh,
        T0,
        &msg("/connect", vec![s("s3cret")]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "denied");
    // ...but the connected console is unaffected,
    assert_eq!(
        send(&mut osc, &show, console, T0, &msg("/go", vec![]))
            .inputs
            .len(),
        1
    );
    // and when the window has passed new connections work again.
    let out = send(
        &mut osc,
        &show,
        fresh,
        T0 + GLOBAL_WINDOW,
        &msg("/connect", vec![s("s3cret")]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "ok");
}

/// What `/connect` said: `denied`, `badpass` or `ok` (the rights granted are checked elsewhere).
fn connect_status(osc: &mut Osc, show: &Show, peer: Peer, now: Duration, code: &str) -> String {
    let out = send(osc, show, peer, now, &msg("/connect", vec![s(code)]));
    let body = reply_json(&out.replies[0]);
    match (body["status"].as_str().unwrap(), body["data"].as_str()) {
        ("denied", _) => "denied".to_owned(),
        ("ok", Some("badpass")) => "badpass".to_owned(),
        ("ok", Some(data)) if data.starts_with("ok:") => "ok".to_owned(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_known_address_reconnects_with_the_right_passcode_through_the_global_lockout() {
    let show = Show::with_passcode("s3cret");
    let mut osc = quiet_osc();
    let operator = Peer::Udp(ip_n(1));
    assert_eq!(
        connect_status(&mut osc, &show, operator, T0, "s3cret"),
        "ok"
    );
    // The operator's session expires.
    let later = T0 + UDP_IDLE + Duration::from_secs(30);
    send(
        &mut osc,
        &show,
        Peer::Udp(ip_n(2)),
        later,
        &msg("/go", vec![]),
    );
    assert!(
        send(&mut osc, &show, operator, later, &msg("/go", vec![]))
            .inputs
            .is_empty()
    );
    // Forged wrong passcodes, spread over many addresses, exhaust the global budget.
    for i in 0..GLOBAL_MAX_FAILURES as usize {
        connect_status(&mut osc, &show, Peer::Udp(ip_n(i + 100)), later, "x");
    }
    // A wrong passcode from the known address is still refused.
    assert_eq!(
        connect_status(&mut osc, &show, operator, later, "x"),
        "denied"
    );
    // The right one gets through the global budget (not through its own address's lockout:
    // see `a_known_address_gets_past_the_global_budget_but_never_past_its_own_lockout`).
    assert_eq!(
        connect_status(&mut osc, &show, operator, later, "s3cret"),
        "ok"
    );
    assert_eq!(
        send(&mut osc, &show, operator, later, &msg("/go", vec![]))
            .inputs
            .len(),
        1
    );
    // An address that never connected is still refused with the right passcode.
    let stranger = Peer::Udp(ip_n(9));
    assert_eq!(
        connect_status(&mut osc, &show, stranger, later, "s3cret"),
        "denied"
    );
    // Known-ness belongs to the address, so a TCP reconnect from it passes too.
    let tcp = Peer::Tcp {
        conn: 5,
        ip: operator.ip(),
    };
    assert_eq!(connect_status(&mut osc, &show, tcp, later, "s3cret"), "ok");
}

#[test]
fn a_reset_forgets_known_addresses() {
    let show = Show::with_passcode("s3cret");
    let mut osc = quiet_osc();
    let operator = Peer::Udp(ip_n(1));
    connect_status(&mut osc, &show, operator, T0, "s3cret");
    osc.disconnect(operator);
    osc.reset_sessions();
    // Forgotten by the reset: the address is a stranger again.
    assert_eq!(osc.known_ips(), 0);
    for _ in 0..MAX_BAD_PASSCODES {
        connect_status(&mut osc, &show, operator, T0, "x");
    }
    assert_eq!(
        connect_status(&mut osc, &show, operator, T0, "s3cret"),
        "denied"
    );
}

#[test]
fn the_known_address_set_is_bounded() {
    let show = Show::with_passcode("any");
    let mut osc = quiet_osc();
    for i in 0..MAX_KNOWN_IPS + 20 {
        connect_status(&mut osc, &show, Peer::Udp(ip_n(i)), T0, "any");
    }
    assert_eq!(osc.known_ips(), MAX_KNOWN_IPS);
}

#[test]
fn passcodes_of_other_lengths_do_not_match() {
    let show = Show::with_passcode("s3cret");
    let mut osc = quiet_osc();
    for wrong in ["s3cre", "s3crets", "", "S3CRET"] {
        let out = send(&mut osc, &show, udp(), T0, &msg("/connect", vec![s(wrong)]));
        assert_eq!(reply_json(&out.replies[0])["data"], "badpass", "{wrong:?}");
    }
}

#[test]
fn every_decoded_message_is_listed_as_received_whatever_became_of_it() {
    let show = Show::open();
    let mut osc = logging_osc();
    let first = send(&mut osc, &show, udp(), T0, &msg("/go", vec![]));
    assert_eq!(first.received, ["/go"]);
    // Unknown address, odd arguments, and a repeat inside the duplicate window (dropped as a
    // double tap) are all received.
    let odd = msg(
        "/no/such",
        vec![
            OscType::Int(1),
            OscType::Float(0.5),
            s("a b"),
            OscType::Bool(false),
            OscType::Blob(vec![1, 2, 3]),
            OscType::Nil,
        ],
    );
    let out = send(&mut osc, &show, udp(), T0, &odd);
    assert_eq!(
        out.received,
        ["/no/such 1 0.5 \"a b\" false blob(3 bytes) nil"]
    );
    let again = send(&mut osc, &show, udp(), T0, &odd);
    assert_eq!(again.received.len(), 1);
    // A bundle lists its messages in order; undecodable bytes list nothing.
    let packet = bundle(&[bytes(&msg("/a", vec![])), bytes(&msg("/b", vec![]))]);
    assert_eq!(
        osc.handle_datagram(udp(), T0, &packet, &show).received,
        ["/a", "/b"]
    );
    assert!(
        osc.handle_datagram(udp(), T0, b"junk", &show)
            .received
            .is_empty()
    );
}

#[test]
fn a_hostile_address_or_argument_is_cut_in_the_received_text() {
    let show = Show::open();
    let mut osc = logging_osc();
    let long = "x".repeat(20_000);
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg(
            &format!("/{long}"),
            vec![s(&long), s(&long), OscType::Int(1)],
        ),
    );
    let [text] = out.received.as_slice() else {
        panic!("{:?}", out.received);
    };
    assert!(text.chars().count() <= 243, "{}", text.chars().count());
    assert!(text.ends_with("..."));
    // A message with a thousand arguments costs no more text than a short one.
    let many = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/many", vec![OscType::Int(123_456); 1000]),
    );
    assert!(many.received[0].chars().count() <= 243);
    // A control character in the address is escaped as in a string argument: one message is
    // one log line.
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/a\nforged line\r/b", vec![s("x\ny")]),
    );
    assert_eq!(out.received, ["/a\\nforged line\\r/b \"x\\ny\""]);
    assert!(!out.received[0].contains(['\n', '\r']));
}

/// An endpoint that lists what it receives, as while a workspace logs OSC input.
fn logging_osc() -> Osc {
    let mut osc = quiet_osc();
    osc.set_log_received(true);
    osc
}

#[test]
fn received_messages_are_listed_only_while_logging_is_on() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let out = send(&mut osc, &show, udp(), T0, &msg("/go", vec![]));
    assert!(out.received.is_empty() && out.received_more == 0);
    assert_eq!(out.inputs.len(), 1, "handled all the same");
    osc.set_log_received(true);
    assert_eq!(
        send(&mut osc, &show, udp(), T0, &msg("/go", vec![])).received,
        ["/go"]
    );
    osc.set_log_received(false);
    assert!(
        send(&mut osc, &show, udp(), T0, &msg("/go", vec![]))
            .received
            .is_empty()
    );
}

#[test]
fn a_read_lists_at_most_its_share_of_received_messages_and_counts_the_rest() {
    let show = Show::open();
    let mut osc = logging_osc();
    let mut decoder = SlipDecoder::default();
    let frames: Vec<u8> = (0..MAX_RECEIVED_LISTED_PER_CALL + 36)
        .flat_map(|n| slip_encode(&bytes(&msg(&format!("/fader/{n}"), vec![]))))
        .collect();
    let out = osc.handle_stream(tcp_peer(1), T0, &mut decoder, &frames, &show);
    assert_eq!(out.received.len(), MAX_RECEIVED_LISTED_PER_CALL);
    assert_eq!(out.received_more, 36);
    assert_eq!(out.received[0], "/fader/0");
}

/// M1: a `/connect`'s argument is the passcode; the show log goes to a file, the app and crash
/// reports, so no form of the address lists it, right or wrong, over UDP or TCP.
#[test]
fn a_connect_passcode_is_never_in_the_received_text() {
    const CODE: &str = "s3cret-passcode-71";
    let show = Show::with_passcode(CODE);
    let mut osc = logging_osc();
    let prefixed = format!("/workspace/{}/connect", upper(workspace()));
    let long_prefix = format!("/workspace/{}/connect", "w".repeat(400));
    let addresses = [
        "/connect",
        prefixed.as_str(),
        "/connect/",
        "/CONNECT",
        "//connect",
        long_prefix.as_str(),
    ];
    let mut texts = Vec::new();
    for (n, address) in addresses.iter().enumerate() {
        for code in ["wrong-guess-42", CODE] {
            let peer = Peer::Udp(IpAddr::V4(Ipv4Addr::new(10, 0, 7, n as u8)));
            let out = send(&mut osc, &show, peer, T0, &msg(address, vec![s(code)]));
            texts.extend(out.received);
            texts.extend(out.warnings);
        }
    }
    let mut decoder = SlipDecoder::default();
    let frame = slip_encode(&bytes(&msg("/connect", vec![s(CODE), OscType::Int(1)])));
    let out = osc.handle_stream(tcp_peer(9), T0, &mut decoder, &frame, &show);
    texts.extend(out.received);
    assert_eq!(texts.len(), addresses.len() * 2 + 1, "{texts:?}");
    for text in &texts {
        assert!(
            !text.contains(CODE) && !text.contains("wrong-guess"),
            "{text}"
        );
    }
    assert_eq!(texts[0], format!("/connect {HIDDEN_PASSCODE}"));
    // The connect worked: hiding is the log's business only.
    assert_eq!(
        send(
            &mut osc,
            &show,
            Peer::Udp(IpAddr::V4(Ipv4Addr::new(10, 0, 7, 0))),
            T0,
            &msg("/go", vec![])
        )
        .inputs
        .len(),
        1
    );
    // Without an argument there is nothing to hide, and an address that only ends in the
    // letters is not a connect.
    let bare = send(&mut osc, &show, udp(), T0, &msg("/connect", vec![]));
    assert_eq!(bare.received, ["/connect"]);
    let other = send(&mut osc, &show, udp(), T0, &msg("/reconnect", vec![s("x")]));
    assert_eq!(other.received, ["/reconnect \"x\""]);
}

#[test]
fn replies_per_call_are_capped() {
    let show = Show::open();
    let mut osc = quiet_osc();
    // `/cue/*/name` answers once per list and cue (nine in the stand-in show), so a bundle of
    // them goes past the cap.
    let read = bytes(&msg("/cue/*/name", vec![]));
    let packet = bundle(&vec![read.clone(); MAX_MESSAGES_PER_PACKET]);
    let asked = MAX_MESSAGES_PER_PACKET * 9;
    let out = osc.handle_datagram(udp(), T0, &packet, &show);
    assert_eq!(out.replies.len(), MAX_REPLIES_PER_CALL);
    assert_eq!(
        osc.stats().replies_dropped,
        (asked - MAX_REPLIES_PER_CALL) as u64
    );
    // The same over a stream read of many frames.
    let mut data = Vec::new();
    for _ in 0..MAX_MESSAGES_PER_PACKET {
        data.extend(slip_encode(&read));
    }
    let mut decoder = SlipDecoder::default();
    let out = osc.handle_stream(tcp_peer(1), T0, &mut decoder, &data, &show);
    assert_eq!(out.replies.len(), MAX_REPLIES_PER_CALL);
    assert_eq!(
        osc.stats().replies_dropped,
        2 * (asked - MAX_REPLIES_PER_CALL) as u64
    );
}

#[test]
fn a_reply_is_as_large_as_the_peer_may_be_sent() {
    let mut show = Show::with_passcode("s3cret");
    let notes = |len: usize| json!("n".repeat(len));
    let ask = msg("/cue/1/notes", vec![]);
    let mut osc = quiet_osc();
    let console = udp();
    let tcp = tcp_peer(2);
    for peer in [console, tcp] {
        connect_status(&mut osc, &show, peer, T0, "s3cret");
    }
    // A note over the old 1400-byte cap is sent whole to a peer that connected.
    show.props
        .insert((CUE_1, "notes"), notes(MAX_REPLY_JSON_BYTES + 100));
    let out = send(&mut osc, &show, console, T0, &ask);
    assert_eq!(reply_json(&out.replies[0])["status"], "ok");
    // Up to what a datagram can carry (QLab sent a 60 KB reply over UDP).
    show.props.insert((CUE_1, "notes"), notes(60_000));
    let out = send(&mut osc, &show, console, T0, &ask);
    assert_eq!(
        reply_json(&out.replies[0])["data"].as_str().unwrap().len(),
        60_000
    );
    assert!(encode_message(&out.replies[0]).unwrap().len() <= MAX_UDP_DATAGRAM_BYTES);
    // More than that cannot go in one datagram: an error reply, with no data.
    show.props.insert((CUE_1, "notes"), notes(70_000));
    let out = send(&mut osc, &show, console, T0, &ask);
    let body = reply_json(&out.replies[0]);
    assert_eq!(body["status"], "error");
    assert!(body.get("data").is_none());
    assert!(encode_message(&out.replies[0]).unwrap().len() <= MAX_UDP_DATAGRAM_BYTES);
    // TCP carries it (QLab answered a 100 KB name over TCP).
    show.props.insert((CUE_1, "notes"), notes(100_000));
    let mut decoder = SlipDecoder::default();
    let frame = slip_encode(&bytes(&ask));
    let out = osc.handle_stream(tcp, T0, &mut decoder, &frame, &show);
    assert_eq!(
        reply_json(&out.replies[0])["data"].as_str().unwrap().len(),
        100_000
    );
    // Without a passcode nobody has to connect: everyone may be sent large replies.
    let open = {
        let mut open = Show::open();
        open.props.insert((CUE_1, "notes"), notes(60_000));
        open
    };
    let out = send(&mut osc, &open, Peer::Udp(ip_n(5)), T0, &ask);
    assert_eq!(reply_json(&out.replies[0])["status"], "ok");
}

#[test]
fn a_peer_that_may_not_ask_is_sent_nothing_large() {
    // The cap for such a peer is applied by `reply_message`, whatever the reply holds.
    let body = Reply::ok(json!("n".repeat(MAX_REPLY_JSON_BYTES + 1)));
    let big = reply_message(workspace(), "/x", "/x", &body, MAX_REPLY_JSON_BYTES);
    let small = Reply::ok(json!("n".repeat(500)));
    let kept = reply_message(workspace(), "/x", "/x", &small, MAX_REPLY_JSON_BYTES);
    assert_eq!(reply_json(&big)["status"], "error");
    assert!(reply_json(&big).get("data").is_none());
    assert_eq!(reply_json(&kept)["status"], "ok");
}

#[test]
fn replies_to_one_call_stop_at_a_byte_cap() {
    let mut show = Show::with_passcode("s3cret");
    show.props
        .insert((CUE_1, "notes"), json!("n".repeat(60_000)));
    let mut osc = quiet_osc();
    // A peer that connected with the passcode: not held to a byte budget, so only the call's cap applies.
    connect_status(&mut osc, &show, udp(), T0, "s3cret");
    let read = bytes(&msg("/cue/1/notes", vec![]));
    let packet = bundle(&vec![read; 60]);
    let out = osc.handle_datagram(udp(), T0, &packet, &show);
    let total: usize = out.replies.len() * 60_000;
    assert!(total <= MAX_REPLY_BYTES_PER_CALL, "{total}");
    assert!(out.replies.len() >= 30, "{}", out.replies.len());
    assert!(osc.stats().replies_dropped >= 1);
}

#[test]
fn once_a_call_is_at_the_byte_cap_later_replies_are_not_built() {
    let mut show = Show::open();
    show.props
        .insert((CUE_1, "notes"), json!("n".repeat(60_000)));
    let mut osc = quiet_osc();
    let big = bytes(&msg("/cue/1/notes", vec![]));
    let small = bytes(&msg("/cue/1/name", vec![]));
    // Enough big reads to overflow the cap, then small ones that would each fit in the room
    // left: the cap stalls below the limit, so only the "full" state keeps them out.
    let mut elements = vec![big; 40];
    elements.extend(vec![small; 5]);
    let out = osc.handle_datagram(udp(), T0, &bundle(&elements), &show);
    assert!(
        out.replies.iter().all(|r| r.addr == "/reply/cue/1/notes"),
        "a small reply was built after the cap was reached"
    );
    assert!(osc.stats().replies_dropped >= 6);
}

#[test]
fn only_a_peer_that_may_not_ask_has_a_reply_byte_budget_that_refills() {
    let show = Show::with_passcode("s3cret");
    let mut osc = quiet_osc();
    let stranger = udp();
    let mut sent = 0usize;
    let mut asks = 0;
    loop {
        let out = send(&mut osc, &show, stranger, T0, &msg("/go", vec![]));
        if out.replies.is_empty() {
            break;
        }
        sent += out.replies.len();
        asks += 1;
        assert!(asks < 500, "the budget never ran out");
    }
    // About 16 KiB of ~190-byte `denied` replies, then nothing.
    assert!((60..=120).contains(&sent), "{sent} replies sent");
    assert!(osc.stats().replies_throttled >= 1);
    // Another source has its own budget.
    let other = Peer::Udp(ip_n(77));
    assert_eq!(
        send(&mut osc, &show, other, T0, &msg("/go", vec![]))
            .replies
            .len(),
        1
    );
    // Time refills it.
    let later = T0 + Duration::from_secs(2);
    assert_eq!(
        send(&mut osc, &show, stranger, later, &msg("/go", vec![]))
            .replies
            .len(),
        1
    );
    // A peer that has connected is not held to it.
    connect_status(&mut osc, &show, stranger, later, "s3cret");
    let mut open = Show::with_passcode("s3cret");
    open.props.insert((CUE_1, "notes"), json!("n".repeat(1000)));
    for _ in 0..300 {
        let out = send(
            &mut osc,
            &open,
            stranger,
            later,
            &msg("/cue/1/notes", vec![]),
        );
        assert_eq!(reply_json(&out.replies[0])["status"], "ok");
    }
}

#[test]
fn with_no_passcode_a_source_that_has_not_connected_has_a_large_budget_and_one_that_has_none() {
    use openlab_engine::osc::{OPEN_REPLY_BURST_BYTES, OPEN_REPLY_BYTES_PER_SEC};
    assert_eq!(OPEN_REPLY_BURST_BYTES, 256 * 1024);
    assert_eq!(OPEN_REPLY_BYTES_PER_SEC, 64 * 1024);
    let mut show = Show::open();
    show.props
        .insert((CUE_1, "notes"), json!("n".repeat(60_000)));
    let mut osc = quiet_osc();
    let victim = Peer::Udp(ip_n(40));
    let ask = msg("/cue/1/notes", vec![]);
    // A forged source: a 60 KB notes read works (four of them fit the burst), then the budget
    // is spent however many datagrams come: the reflection is bounded.
    let mut sent = 0usize;
    for _ in 0..200 {
        sent += send(&mut osc, &show, victim, T0, &ask).replies.len();
    }
    assert_eq!(sent, 4, "256 KiB of 60 KB replies");
    assert!(osc.stats().replies_throttled >= 196);
    // 64 KiB a second refills: one more such reply after a second.
    let later = T0 + Duration::from_secs(1);
    assert_eq!(send(&mut osc, &show, victim, later, &ask).replies.len(), 1);
    // Updates to a forged subscriber share the budget.
    send(
        &mut osc,
        &show,
        victim,
        later,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    let mut allowed = 0;
    for _ in 0..2000 {
        if osc.update_allowed(SINGLE_DOC, victim, later, 120, false) {
            allowed += 1;
        }
    }
    assert!(allowed < 2000 && osc.stats().updates_dropped > 0);
    // Another source has its own; a TCP peer none.
    assert_eq!(
        send(&mut osc, &show, Peer::Udp(ip_n(41)), T0, &ask)
            .replies
            .len(),
        1
    );
    assert!(osc.update_allowed(SINGLE_DOC, tcp_peer(9), T0, 100_000, false));
    // With no passcode a `/connect` proves nothing about a datagram's source address: a forged
    // `/connect` followed by reads (in one bundle, or one datagram after another) leaves the
    // victim's budget in place, and so do its updates.
    let forged = Peer::Udp(ip_n(42));
    let packet = bundle(&[
        bytes(&msg("/connect", vec![s("x")])),
        bytes(&ask),
        bytes(&ask),
    ]);
    let mut replies = 0usize;
    for _ in 0..200 {
        replies += osc
            .handle_datagram(forged, T0, &packet, &show)
            .replies
            .iter()
            .filter(|r| r.addr == "/reply/cue/1/notes")
            .count();
    }
    // The `/connect` stored nothing: the open table's rights are the peer's anyway.
    assert!(!osc.is_connected(forged));
    assert_eq!(replies, 4, "256 KiB of 60 KB replies and no more");
    let mut allowed = 0;
    for _ in 0..2000 {
        allowed += usize::from(osc.update_allowed(SINGLE_DOC, forged, T0, 120, false));
    }
    assert!(allowed < 2000);
}

#[test]
fn with_a_passcode_a_peer_that_connected_is_not_held_to_a_budget() {
    let mut show = Show::with_passcode("s3cret");
    show.props.insert((CUE_1, "notes"), json!("n".repeat(1000)));
    let mut osc = quiet_osc();
    let console = Peer::Udp(ip_n(43));
    connect_status(&mut osc, &show, console, T0, "s3cret");
    for _ in 0..300 {
        let out = send(&mut osc, &show, console, T0, &msg("/cue/1/notes", vec![]));
        assert_eq!(reply_json(&out.replies[0])["status"], "ok");
    }
    assert!(osc.update_allowed(SINGLE_DOC, console, T0, 100_000, true));
    // The passcode, not the session, is what proves the address: with none set it does not.
    assert!(!osc.update_allowed(SINGLE_DOC, console, T0, 10_000_000, false));
}

#[test]
fn empty_cue_numbers_and_trailing_stars_are_charged_and_bounded() {
    // Unnumbered cues and lists have an empty number; every alternative still has to be set up.
    let big = Numbered(vec![String::new(); 5000], OscAccess::default());
    let mut osc = quiet_osc();
    let stars = "*".repeat(100);
    let elements: Vec<Vec<u8>> = (0..120)
        .map(|i| {
            bytes(&msg(
                &format!("/cue/{{*,**}}{{*,**}}{{*,**}}{{*,**}}{{*,**}}{{*,**}}{stars}Z{i}/name"),
                vec![],
            ))
        })
        .collect();
    let out = osc.handle_datagram(udp(), T0, &bundle(&elements), &big);
    assert_eq!(out.replies.len(), 120);
    assert!(osc.stats().matches_capped >= 1);
    // Runs of stars are one star.
    let mut budget = MATCH_BUDGET;
    let p = CuePattern::compile("a***b").unwrap();
    assert_eq!(p.is_match("axxb", &mut budget), Ok(true));
}

/// A cue has no OSC address of its own (QLab 5 starts a cue by its number or id): an address
/// outside the API starts nothing and is answered with an error, with or without patterns.
#[test]
fn an_address_outside_the_api_starts_no_cue() {
    let show = Show::open();
    let mut osc = quiet_osc();
    for address in ["/lights/blackout", "/fx/all*", "/cue/zz*/name"] {
        let out = send(&mut osc, &show, udp(), T0, &msg(address, vec![]));
        assert!(out.inputs.is_empty(), "{address}: {out:?}");
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{address}");
    }
}

#[test]
fn a_table_full_of_tcp_peers_refuses_a_new_peer_politely() {
    let show = Show::open();
    let mut osc = quiet_osc();
    for i in 0..MAX_PEERS {
        send(
            &mut osc,
            &show,
            tcp_peer(i as u64),
            T0,
            &msg("/updates", vec![OscType::Int(1)]),
        );
    }
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    let guarded = Show::with_passcode("x");
    let out = send(
        &mut osc,
        &guarded,
        udp(),
        T0,
        &msg("/connect", vec![s("x")]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    assert_eq!(osc.update_subscribers(T0).len(), MAX_PEERS);
}

// ---- QLab 5 behaviour: each point of the brief, as measured in the capture

fn replies_of(out: &Outcome) -> Vec<Value> {
    out.replies.iter().map(reply_json).collect()
}

fn ws() -> String {
    upper(workspace())
}

/// The cue numbers an `/cue/{pattern}/name` read answered for, in order (a cue list's reply has
/// a `cue_id` address, and its data is its name).
fn answered_for(osc: &mut Osc, show: &Show, pattern: &str) -> Vec<String> {
    let out = send(
        osc,
        show,
        udp(),
        T0,
        &msg(&format!("/cue/{pattern}/name"), vec![]),
    );
    replies_of(&out)
        .iter()
        .filter(|r| r["status"] == "ok")
        .map(|r| {
            let address = r["address"].as_str().unwrap();
            let tail = address
                .strip_prefix(&format!("/workspace/{}", ws()))
                .unwrap();
            let parts: Vec<&str> = tail.split('/').collect();
            if parts[1] == "cue_id" {
                "list".to_owned()
            } else {
                parts[2].to_owned()
            }
        })
        .collect()
}

// 1. /connect replies

#[test]
fn connect_says_ok_and_the_rights_granted_and_a_wrong_passcode_is_ok_badpass() {
    let show = Show::with_passcode("1234");
    let mut osc = quiet_osc();
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/connect", vec![s("1234")]),
    );
    assert_eq!(
        reply_json(&out.replies[0]),
        json!({
            "status": "ok",
            "data": "ok:view|edit|control",
            "workspace_id": ws(),
            "address": format!("/workspace/{}/connect", ws()),
        })
    );
    let out = send(
        &mut osc,
        &show,
        tcp_peer(1),
        T0,
        &msg("/connect", vec![s("wrong")]),
    );
    assert_eq!(
        reply_json(&out.replies[0]),
        json!({
            "status": "ok",
            "data": "badpass",
            "workspace_id": ws(),
            "address": format!("/workspace/{}/connect", ws()),
        })
    );
    // 1234 sent as a number never matches (QLab sends the passcode as a string, and a leading
    // zero would be lost); it is a wrong passcode.
    let by_int = send(
        &mut osc,
        &show,
        Peer::Udp(ip_n(3)),
        T0,
        &msg("/connect", vec![OscType::Int(1234)]),
    );
    assert_eq!(reply_json(&by_int.replies[0])["data"], "badpass");
    // With no passcode set the grant is the same.
    let open = Show::open();
    let out = send(&mut osc, &open, udp(), T0, &msg("/connect", vec![]));
    assert_eq!(reply_json(&out.replies[0])["data"], "ok:view|edit|control");
    // A lockout is `denied`, not `ok`.
    for i in 0..MAX_BAD_PASSCODES {
        connect_status(&mut osc, &show, tcp_at(10 + u64::from(i), 99), T0, "bad");
    }
    let out = send(
        &mut osc,
        &show,
        tcp_at(50, 99),
        T0,
        &msg("/connect", vec![s("1234")]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "denied");
}

// 2. Messages before /connect are `denied` over UDP and TCP

#[test]
fn before_connect_every_workspace_message_is_denied_over_udp_and_tcp_but_the_application_ones_answer()
 {
    let show = Show::with_passcode("1234");
    let mut osc = quiet_osc();
    for peer in [udp(), tcp_peer(1)] {
        for addr in ["/go", "/cue/1/name", "/cueLists", "/stop", "/bogus/address"] {
            let out = send(&mut osc, &show, peer, T0, &msg(addr, vec![]));
            assert!(out.inputs.is_empty(), "{addr}");
            assert_eq!(
                reply_json(&out.replies[0]),
                json!({
                    "address": format!("/workspace/{}{addr}", ws()),
                    "status": "denied",
                    "workspace_id": ws(),
                }),
                "{addr}"
            );
            assert_eq!(out.replies[0].addr, format!("/reply{addr}"));
        }
        // `/version` and `/workspaces` need no passcode.
        let out = send(&mut osc, &show, peer, T0, &msg("/version", vec![]));
        assert_eq!(reply_json(&out.replies[0])["status"], "ok");
        let out = send(&mut osc, &show, peer, T0, &msg("/workspaces", vec![]));
        assert_eq!(reply_json(&out.replies[0])["status"], "ok");
    }
    // After the passcode the same messages are served.
    connect_status(&mut osc, &show, udp(), T0, "1234");
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/1/name", vec![]));
    assert_eq!(reply_json(&out.replies[0])["status"], "ok");
}

// 3 is in `a_wrong_or_lower_case_workspace_id_is_an_error_with_only_address_and_status`.

// 4. Patterns

#[test]
fn patterns_match_cue_numbers_in_every_list_and_inside_groups() {
    let show = Show::open();
    let mut osc = quiet_osc();
    // `*` also reaches the lists and the cue without a number; the others only numbered cues.
    assert_eq!(
        answered_for(&mut osc, &show, "*"),
        vec!["list", "1", "2.5", "10", "11", "7", "list", "20"]
    );
    assert_eq!(answered_for(&mut osc, &show, "?"), vec!["1", "7"]);
    assert_eq!(answered_for(&mut osc, &show, "??"), vec!["10", "11", "20"]);
    assert_eq!(answered_for(&mut osc, &show, "[12]"), vec!["1"]);
    assert_eq!(answered_for(&mut osc, &show, "[0-9]"), vec!["1", "7"]);
    assert_eq!(answered_for(&mut osc, &show, "[!1]"), vec!["7"]);
    assert_eq!(answered_for(&mut osc, &show, "{1,2.5}"), vec!["1", "2.5"]);
    assert_eq!(answered_for(&mut osc, &show, "1*"), vec!["1", "10", "11"]);
    assert_eq!(answered_for(&mut osc, &show, "{1,20}"), vec!["1", "20"]);
    assert_eq!(answered_for(&mut osc, &show, "2?"), vec!["20"]);
    assert_eq!(
        answered_for(&mut osc, &show, "nothing*"),
        Vec::<String>::new()
    );
}

#[test]
fn a_pattern_read_answers_once_per_match_with_the_cues_own_address() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/[12]/name", vec![]));
    assert_eq!(out.replies.len(), 1);
    assert_eq!(out.replies[0].addr, "/reply/cue/[12]/name");
    assert_eq!(
        reply_json(&out.replies[0]),
        json!({
            "status": "ok",
            "data": "Opening",
            "workspace_id": ws(),
            "address": format!("/workspace/{}/cue/1/name", ws()),
        })
    );
    // A cue list answers with its name, at its `cue_id` address.
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/*/name", vec![]));
    let first = reply_json(&out.replies[0]);
    assert_eq!(first["data"], "Main");
    assert_eq!(
        first["address"],
        format!("/workspace/{}/cue_id/{}/name", ws(), upper(LIST.0))
    );
    // A reply to one cue that has no such property is an error for that cue alone.
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/*/notes", vec![]));
    assert!(replies_of(&out).iter().all(|r| r["status"] == "error"));
    assert_eq!(out.replies.len(), 7);
}

#[test]
fn an_action_through_a_pattern_applies_to_every_match() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/{1,20}/start", vec![]),
    );
    assert!(out.replies.is_empty());
    assert_eq!(
        out.inputs,
        vec![
            transport(TransportAction::Start {
                cue: CUE_1,
                audition: false
            }),
            transport(TransportAction::Start {
                cue: CUE_20,
                audition: false
            }),
        ]
    );
    // `*` acts on the cues in every list and group, not on the cue lists.
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/*/stop", vec![]));
    assert!(out.replies.is_empty());
    let stopped: Vec<CueId> = out
        .inputs
        .iter()
        .map(|i| match i {
            OscInput::Transport(TransportAction::Stop { cue, .. }) => *cue,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        stopped,
        vec![CUE_1, CUE_25, TRIGGERED, GROUP, CHILD, CUE_7, CUE_20]
    );
    // A write reaches every match.
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/[12]*/armed", vec![OscType::Int(0)]),
    );
    assert_eq!(out.inputs.len(), 5);
    // An argument that is wrong for the verb is an error for each match.
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/{1,7}/start", vec![OscType::Int(1)]),
    );
    assert!(out.inputs.is_empty());
    assert_eq!(out.replies.len(), 2);
}

#[test]
fn a_pattern_that_is_not_valid_or_matches_nothing_is_an_error() {
    let show = Show::open();
    let mut osc = quiet_osc();
    for pattern in ["[", "[]", "{", "{a", "a}", "]", "{a{b}}", "[a-"] {
        let out = send(
            &mut osc,
            &show,
            udp(),
            T0,
            &msg(&format!("/cue/{pattern}/start"), vec![]),
        );
        assert!(out.inputs.is_empty(), "{pattern}");
        assert_eq!(out.replies.len(), 1, "{pattern}");
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{pattern}");
    }
}

/// A show that is nothing but cues with the given numbers (all in one list).
struct Numbered(Vec<String>, OscAccess);

impl OscShow for Numbered {
    fn workspace_id(&self) -> WorkspaceId {
        workspace()
    }
    fn access(&self) -> &OscAccess {
        &self.1
    }
    fn active_list(&self) -> Option<CueListId> {
        Some(LIST)
    }
    fn cue_by_number(&self, _: &str) -> Option<CueId> {
        None
    }
    fn cue_exists(&self, _: CueId) -> bool {
        true
    }
    fn cue_property(&self, _: CueId, field: CueField) -> Option<Value> {
        (field == CueField::Armed).then_some(json!(true))
    }
    fn visit_targets(&self, visit: &mut dyn FnMut(Target, &str) -> ControlFlow<()>) {
        for (i, number) in self.0.iter().enumerate() {
            let id = CueId(Uuid::from_u128(i as u128));
            if visit(Target::Cue(id), number).is_break() {
                return;
            }
        }
    }
}

#[test]
fn a_pathological_pattern_is_bounded() {
    let show = Show::open();
    let mut osc = quiet_osc();
    // More alternatives than are allowed: an error, not 2^n work.
    let many = "{a,b}".repeat(40);
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg(&format!("/cue/{many}/name"), vec![]),
    );
    assert_eq!(out.replies.len(), 1);
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    // Stars that backtrack on long numbers: the matcher is linear in pattern times text, and the
    // work of one message has a budget, so this ends quickly and says it was cut short.
    let numbers: Vec<String> = (0..10_000).map(|_| "a".repeat(200)).collect();
    let stars = format!("{}b", "*a".repeat(50));
    let out = osc.handle_datagram(
        udp(),
        T0,
        &bytes(&msg(&format!("/cue/{stars}/name"), vec![])),
        &Numbered(numbers.clone(), OscAccess::default()),
    );
    assert_eq!(osc.stats().matches_capped, 1);
    assert_eq!(out.replies.len(), 1);
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    // A number longer than a pattern is tried against is not matched, however it is spelt.
    let long = vec!["1".repeat(MAX_MATCH_CHARS + 1)];
    let out = osc.handle_datagram(
        udp(),
        T0,
        &bytes(&msg("/cue/*/armed", vec![])),
        &Numbered(long, OscAccess::default()),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    // The longest address allowed, all pattern.
    let long = "*".repeat(240);
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg(&format!("/cue/{long}/name"), vec![]),
    );
    assert!(!out.replies.is_empty());
}

#[test]
fn a_pattern_matching_too_many_cues_is_cut_at_the_cap_and_counted() {
    let numbers: Vec<String> = (0..5000).map(|i| i.to_string()).collect();
    let big = Numbered(numbers, OscAccess::default());
    let mut osc = quiet_osc();
    let out = osc.handle_datagram(udp(), T0, &bytes(&msg("/cue/*/start", vec![])), &big);
    assert_eq!(out.inputs.len(), MAX_MATCHES);
    assert_eq!(osc.stats().matches_capped, 1);
    // Replies stop at the cap too.
    let out = osc.handle_datagram(udp(), T0, &bytes(&msg("/cue/*/armed", vec![])), &big);
    assert_eq!(out.replies.len(), MAX_MATCHES);
    assert_eq!(osc.stats().matches_capped, 2);
}

// 5. New transport actions

#[test]
fn stop_hard_stop_and_per_cue_panic_and_hard_stop_are_transport_actions() {
    let show = Show::open();
    let mut osc = quiet_osc();
    assert_eq!(
        one_input(&mut osc, &show, "/stop", vec![]),
        transport(TransportAction::StopAll)
    );
    assert_eq!(
        one_input(&mut osc, &show, "/hardStop", vec![]),
        transport(TransportAction::HardStopAll)
    );
    assert_eq!(
        one_input(&mut osc, &show, "/panic", vec![]),
        transport(TransportAction::PANIC)
    );
    assert_eq!(
        one_input(&mut osc, &show, "/cue/1/panic", vec![]),
        transport(TransportAction::PanicCue { cue: CUE_1 })
    );
    assert_eq!(
        one_input(&mut osc, &show, "/cue/1/hardStop", vec![]),
        transport(TransportAction::HardStop { cue: CUE_1 })
    );
    // `/cue_id`, the workspace prefix and a pattern reach them too.
    assert_eq!(
        one_input(
            &mut osc,
            &show,
            &format!("/workspace/{}/cue_id/{}/panic", ws(), upper(GROUP)),
            vec![]
        ),
        transport(TransportAction::PanicCue { cue: GROUP })
    );
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/{1,2.5}/panic", vec![]),
    );
    assert_eq!(out.inputs.len(), 2);
    // `/hardPanic` does not exist; an argument on `/cue/1/panic` is wrong.
    let out = send(&mut osc, &show, udp(), T0, &msg("/hardPanic", vec![]));
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/1/panic", vec![OscType::Int(1)]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    // None of the successful ones was answered.
}

// 6. /go with a string argument

#[test]
fn go_with_a_string_goes_from_that_cue_and_numbers_are_ignored() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let out = send(&mut osc, &show, udp(), T0, &msg("/go", vec![s("7")]));
    assert!(out.replies.is_empty());
    assert_eq!(
        out.inputs,
        vec![transport(TransportAction::GoFrom {
            list: LIST,
            cue: CUE_7,
            audition: false
        }),]
    );
    // A cue in the other list goes from that list's playhead.
    let out = send(&mut osc, &show, udp(), T0, &msg("/go", vec![s("20")]));
    assert_eq!(
        out.inputs,
        vec![transport(TransportAction::GoFrom {
            list: LIST_B,
            cue: CUE_20,
            audition: false
        }),]
    );
    // Integer and float arguments are ignored: a plain GO.
    for arg in [OscType::Int(7), OscType::Float(7.0), OscType::Double(7.0)] {
        assert_eq!(
            one_input(&mut osc, &show, "/go", vec![arg]),
            transport(TransportAction::Go {
                list: LIST,
                audition: false
            })
        );
    }
    // No such cue, no number, or a cue no playhead can rest on (inside a group): an error, and
    // nothing is started.
    for arg in ["999", "", "11"] {
        let out = send(&mut osc, &show, udp(), T0, &msg("/go", vec![s(arg)]));
        assert!(out.inputs.is_empty(), "{arg:?}");
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{arg:?}");
    }
}

// 7. UDP sessions forgotten after 60 s of silence

#[test]
fn a_udp_session_and_subscription_are_forgotten_after_sixty_seconds_of_silence() {
    assert_eq!(UDP_IDLE, Duration::from_secs(60));
    let show = Show::with_passcode("1234");
    let mut osc = quiet_osc();
    let console = udp();
    connect_status(&mut osc, &show, console, T0, "1234");
    send(
        &mut osc,
        &show,
        console,
        T0,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    // Any message within the window keeps it (it is renewed from the last one).
    let t30 = T0 + Duration::from_secs(30);
    let out = send(&mut osc, &show, console, t30, &msg("/cue/1/name", vec![]));
    assert_eq!(reply_json(&out.replies[0])["status"], "ok");
    let just_before = t30 + UDP_IDLE - Duration::from_millis(1);
    assert_eq!(osc.update_subscribers(just_before), vec![console]);
    let out = send(
        &mut osc,
        &show,
        console,
        just_before,
        &msg("/cue/2.5/name", vec![]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "ok");
    // Sixty seconds of silence: no more updates for it, and its next message is `denied`.
    let silent_until = just_before + UDP_IDLE;
    assert!(osc.update_subscribers(silent_until).is_empty());
    let out = send(
        &mut osc,
        &show,
        console,
        silent_until,
        &msg("/cue/1/name", vec![]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "denied");
    assert!(osc.update_subscribers(silent_until).is_empty());
    // A TCP peer is not forgotten for silence.
    let tcp = tcp_peer(4);
    connect_status(&mut osc, &show, tcp, T0, "1234");
    send(
        &mut osc,
        &show,
        tcp,
        T0,
        &msg("/updates", vec![OscType::Int(1)]),
    );
    let much_later = T0 + Duration::from_secs(3600);
    assert_eq!(osc.update_subscribers(much_later), vec![tcp]);
    assert!(osc.is_connected(tcp));
}

// 8. /cue/{n} searches all lists; /go acts on the active list

#[test]
fn a_cue_number_is_found_in_any_list_and_go_acts_on_the_active_one() {
    let mut show = Show::open();
    let mut osc = quiet_osc();
    // The active list is the main one: cue 20 of the second list is still reachable.
    assert_eq!(
        one_input(&mut osc, &show, "/cue/20/start", vec![]),
        transport(TransportAction::Start {
            cue: CUE_20,
            audition: false
        })
    );
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/20/name", vec![]));
    assert_eq!(reply_json(&out.replies[0])["data"], "Cue 20");
    assert_eq!(
        one_input(&mut osc, &show, "/go", vec![]),
        transport(TransportAction::Go {
            list: LIST,
            audition: false
        })
    );
    // With the second list active `/go` is its GO, and cue 1 is still reachable.
    show.list = Some(LIST_B);
    assert_eq!(
        one_input(&mut osc, &show, "/go", vec![]),
        transport(TransportAction::Go {
            list: LIST_B,
            audition: false
        })
    );
    assert_eq!(
        one_input(&mut osc, &show, "/cue/1/start", vec![]),
        transport(TransportAction::Start {
            cue: CUE_1,
            audition: false
        })
    );
    // A playhead set to a cue in another list goes to that list, whichever is active.
    assert_eq!(
        one_input(&mut osc, &show, "/playhead/7", vec![]),
        transport(TransportAction::SetPlayheadByNumber {
            list: LIST,
            number: "7".into()
        })
    );
    show.list = Some(LIST);
    assert_eq!(
        one_input(&mut osc, &show, "/select/20", vec![]),
        transport(TransportAction::SetPlayheadByNumber {
            list: LIST_B,
            number: "20".into()
        })
    );
    // A cue that does not exist, or that cannot hold a playhead, is an error.
    for addr in ["/playhead/999", "/select/11"] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
        assert!(out.inputs.is_empty(), "{addr}");
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{addr}");
    }
}

// 10. Queries

#[test]
fn selected_and_playhead_are_the_cue_at_the_active_lists_playhead() {
    let mut show = Show::open();
    show.playheads.insert(LIST, CUE_25);
    let mut osc = quiet_osc();
    for who in ["selected", "playhead"] {
        let out = send(
            &mut osc,
            &show,
            udp(),
            T0,
            &msg(&format!("/cue/{who}/number"), vec![]),
        );
        assert_eq!(out.replies.len(), 1);
        assert_eq!(out.replies[0].addr, format!("/reply/cue/{who}/number"));
        assert_eq!(
            reply_json(&out.replies[0]),
            json!({
                "status": "ok",
                "data": "2.5",
                "workspace_id": ws(),
                "address": format!("/workspace/{}/cue/2.5/number", ws()),
            })
        );
    }
    // A property can be written through them.
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/selected/name", vec![s("New")]),
    );
    assert_eq!(out.inputs.len(), 1);
    // A cue with no number is answered at its `cue_id` address.
    show.playheads.insert(LIST, TRIGGERED);
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/playhead/number", vec![]),
    );
    assert_eq!(
        reply_json(&out.replies[0])["address"],
        format!("/workspace/{}/cue_id/{}/number", ws(), upper(TRIGGERED))
    );
    // Nothing at the playhead, or the other list: an error.
    show.playheads.clear();
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/playhead/number", vec![]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    show.playheads.insert(LIST, CUE_1);
    show.playheads.insert(LIST_B, CUE_20);
    show.list = Some(LIST_B);
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/selected/number", vec![]),
    );
    assert_eq!(reply_json(&out.replies[0])["data"], "20");
}

/// QLab 5.6.5 (measured): `/cue/selected/start` starts the playhead cue and `/cue/active/stop`
/// stops every running cue; a write through `/cue/active/` reaches every running cue.
#[test]
fn actions_and_writes_go_through_selected_playhead_and_active() {
    let mut show = Show::open();
    let mut osc = quiet_osc();
    show.playheads.insert(LIST, CUE_1);
    assert_eq!(
        one_input(&mut osc, &show, "/cue/selected/start", vec![]),
        transport(TransportAction::Start {
            cue: CUE_1,
            audition: false
        })
    );
    assert_eq!(
        one_input(&mut osc, &show, "/cue/playhead/hardStop", vec![]),
        transport(TransportAction::HardStop { cue: CUE_1 })
    );
    show.running = vec![CUE_1, CUE_20];
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/active/stop", vec![]));
    assert_eq!(
        out.inputs,
        vec![
            transport(TransportAction::Stop {
                cue: CUE_1,
                fade_out: None
            }),
            transport(TransportAction::Stop {
                cue: CUE_20,
                fade_out: None
            }),
        ]
    );
    assert!(out.replies.is_empty());
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/active/duration", vec![OscType::Float(4.0)]),
    );
    assert_eq!(out.inputs.len(), 2);
}

#[test]
fn active_answers_once_per_running_cue_and_errors_when_nothing_runs() {
    let mut show = Show::open();
    let mut osc = quiet_osc();
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/active/name", vec![]));
    assert_eq!(out.replies.len(), 1);
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    show.running = vec![CUE_1, CUE_20];
    show.paused = vec![CUE_7];
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/active/number", vec![]),
    );
    let replies = replies_of(&out);
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["data"], "1");
    assert_eq!(
        replies[0]["address"],
        format!("/workspace/{}/cue/1/number", ws())
    );
    assert_eq!(replies[1]["data"], "20");
    assert!(
        out.replies
            .iter()
            .all(|r| r.addr == "/reply/cue/active/number")
    );
    // The bare forms are errors.
    for addr in ["/cue/active", "/cue/selected", "/cue/playhead"] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{addr}");
    }
    // And the properties `isRunning` and friends read.
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/1/isRunning", vec![]));
    assert_eq!(reply_json(&out.replies[0])["data"], true);
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/7/isPaused", vec![]));
    assert_eq!(reply_json(&out.replies[0])["data"], true);
}

#[test]
fn the_workspace_queries_answer_with_the_captured_shapes() {
    let mut show = Show::open();
    show.running = vec![CUE_1];
    show.paused = vec![CUE_7];
    show.playheads.insert(LIST, CUE_25);
    let mut osc = quiet_osc();
    let ask = |osc: &mut Osc, show: &Show, addr: &str| {
        let out = send(osc, show, udp(), T0, &msg(addr, vec![]));
        assert_eq!(out.replies.len(), 1, "{addr}");
        assert_eq!(out.replies[0].addr, format!("/reply{addr}"));
        reply_json(&out.replies[0])
    };
    let running = ask(&mut osc, &show, "/runningCues");
    assert_eq!(running["status"], "ok");
    assert_eq!(running["workspace_id"], ws());
    assert_eq!(
        running["address"],
        format!("/workspace/{}/runningCues", ws())
    );
    let numbers = |v: &Value| -> Vec<String> {
        v["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["number"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(numbers(&running), vec!["1"]);
    assert_eq!(
        numbers(&ask(&mut osc, &show, "/runningOrPausedCues")),
        vec!["1", "7"]
    );
    assert_eq!(numbers(&ask(&mut osc, &show, "/selectedCues")), vec!["2.5"]);
    let lists = ask(&mut osc, &show, "/cueLists");
    assert_eq!(lists["data"][0]["type"], "Cue List");
    // Nothing running is an empty list, not an error.
    show.running.clear();
    show.paused.clear();
    assert_eq!(ask(&mut osc, &show, "/runningCues")["data"], json!([]));
    // `/playheadID`: the playhead's id, or `none`.
    let id = ask(&mut osc, &show, "/playheadID");
    assert_eq!(
        id,
        json!({
            "status": "ok",
            "data": upper(CUE_25),
            "workspace_id": ws(),
            "address": format!("/workspace/{}/playheadID", ws()),
        })
    );
    show.playheads.clear();
    assert_eq!(ask(&mut osc, &show, "/playheadID")["data"], "none");
    assert_eq!(ask(&mut osc, &show, "/selectedCues")["data"], json!([]));
    // `/playheadId` is deprecated: answered, with a warning, at the `/playheadID` address.
    show.playheads.insert(LIST, CUE_1);
    let old = ask(&mut osc, &show, "/playheadId");
    assert_eq!(old["status"], "ok");
    assert_eq!(old["data"], upper(CUE_1));
    assert_eq!(old["deprecated"], true);
    assert!(old["warning"].as_str().unwrap().contains("playheadID"));
    assert_eq!(old["address"], format!("/workspace/{}/playheadID", ws()));
}

/// One console asks for the whole show without end, another presses GO: the GO is taken
/// before any answer is built. Each query is answered in the end, those past the room for one
/// host or past the time with an `error`, and another host's in its turn.
#[test]
fn a_go_is_taken_however_many_heavy_queries_wait() {
    let mut show = Show::open();
    show.running = vec![CUE_1];
    let mut osc = quiet_osc();
    osc.set_heavy_queries(HeavyQueries::Waiting);
    let greedy = Peer::Udp(ip_n(1));
    let console = Peer::Udp(ip_n(2));
    let heavy = [
        "/cueLists",
        "/runningCues",
        "/cue/*/name",
        "/cue/active/name",
    ];
    let room = MAX_QUERIES_WAITING_PER_HOST;
    for i in 0..room + 5 {
        let addr = heavy[i % heavy.len()];
        let out = send(&mut osc, &show, greedy, T0, &msg(addr, vec![]));
        assert!(out.inputs.is_empty());
        if i < room {
            assert!(out.replies.is_empty(), "{i}: waits");
        } else {
            assert_eq!(reply_json(&out.replies[0])["status"], "error", "{i}");
        }
    }
    let go = send(&mut osc, &show, console, T0, &msg("/go", vec![]));
    assert_eq!(
        go.inputs,
        vec![transport(TransportAction::Go {
            list: LIST,
            audition: false
        })]
    );
    assert_eq!(show.built.get(), 0, "nothing was built ahead of the GO");
    assert_eq!(osc.stats().queries_refused, 5);
    // The other console's own query has room, and a light one is answered at once.
    let ask = |osc: &mut Osc, addr| send(osc, &show, console, T0, &msg(addr, vec![])).replies;
    assert!(ask(&mut osc, "/cueLists").is_empty());
    assert_eq!(ask(&mut osc, "/cue/1/name").len(), 1);
    let docs = [DocShow {
        doc: SINGLE_DOC,
        show: &show,
    }];
    for i in 0..room {
        let (peer, out) = osc.answer_query(T0, &docs).unwrap();
        let replies = out.replies;
        assert_eq!(peer, greedy, "in the order they came");
        let addr = heavy[i % heavy.len()];
        assert!(replies.iter().all(|r| r.addr == format!("/reply{addr}")));
        assert!(!replies.is_empty() && replies.iter().any(|r| reply_json(r)["status"] == "ok"));
    }
    let (peer, out) = osc.answer_query(T0, &docs).unwrap();
    let replies = out.replies;
    assert_eq!((peer, replies.len()), (console, 1));
    assert_eq!(reply_json(&replies[0])["data"][0]["type"], "Cue List");
    assert!(!osc.has_queries());

    // One no time was left for is refused, unbuilt.
    let built = show.built.get();
    assert!(ask(&mut osc, "/cueLists").is_empty());
    let late = T0 + MAX_QUERY_WAIT;
    assert!(!osc.query_overdue(late - Duration::from_millis(1)) && osc.query_overdue(late));
    let (_, out) = osc.answer_query(late, &docs).unwrap();
    let replies = out.replies;
    assert_eq!(reply_json(&replies[0])["status"], "error");
    assert_eq!(show.built.get(), built);

    // All hosts together have a bound too.
    for i in 0..MAX_QUERIES_WAITING + 1 {
        let peer = Peer::Udp(ip_n(10 + i));
        let out = send(&mut osc, &show, peer, T0, &msg("/cueLists", vec![]));
        assert_eq!(
            out.replies.len(),
            usize::from(i == MAX_QUERIES_WAITING),
            "{i}"
        );
    }
}

/// A waiting query is judged by the rights its peer has when it is answered, and goes with its
/// connection.
#[test]
fn a_waiting_query_answers_nobody_who_may_no_longer_ask() {
    let show = Show::with_passcode("1234");
    let mut osc = quiet_osc();
    osc.set_heavy_queries(HeavyQueries::Waiting);
    let connect = msg("/connect", vec![s("1234")]);
    let query = msg("/cueLists", vec![]);
    let docs = [DocShow {
        doc: SINGLE_DOC,
        show: &show,
    }];
    let refused = send(&mut osc, &show, udp(), T0, &query);
    assert_eq!(reply_json(&refused.replies[0])["status"], "denied");
    send(&mut osc, &show, udp(), T0, &connect);
    assert!(send(&mut osc, &show, udp(), T0, &query).replies.is_empty());
    osc.end_sessions();
    let (_, out) = osc.answer_query(T0, &docs).unwrap();
    let replies = out.replies;
    assert_eq!(reply_json(&replies[0])["status"], "denied");
    assert_eq!(show.built.get(), 0);
    send(&mut osc, &show, tcp_peer(1), T0, &connect);
    send(&mut osc, &show, tcp_peer(1), T0, &query);
    assert!(osc.has_queries());
    osc.disconnect(tcp_peer(1));
    assert!(!osc.has_queries());
}

#[test]
fn version_and_workspaces_are_application_level_replies() {
    let show = Show::open();
    let mut osc = Osc::with_info(openlab_engine::osc::ServerInfo {
        version: "0.1.2".into(),
        port: 53000,
        reply_port: 53001,
    });
    let out = send(&mut osc, &show, udp(), T0, &msg("/version", vec![]));
    assert_eq!(out.replies[0].addr, "/reply/version");
    assert_eq!(
        reply_json(&out.replies[0]),
        json!({"address": "/version", "status": "ok", "data": "0.1.2"})
    );
    let out = send(&mut osc, &show, udp(), T0, &msg("/workspaces", vec![]));
    assert_eq!(
        reply_json(&out.replies[0]),
        json!({
            "address": "/workspaces",
            "status": "ok",
            "data": [{
                "version": "0.1.2",
                "displayName": "Hamlet",
                "udpReplyPort": 53001,
                "uniqueID": ws(),
                "port": 53000,
            }],
        })
    );
}

// 11. Identical messages within 100 ms

#[test]
fn an_identical_message_within_a_hundred_milliseconds_is_dropped_go_included() {
    let show = Show::open();
    let mut osc = Osc::new();
    let go = msg("/go", vec![]);
    let at = |ms: u64| T0 + Duration::from_millis(ms);
    // 0 ms: handled. 50 ms: dropped, no input and no reply. 100 ms: past the window of the
    // message that was handled (a dropped one does not renew it): handled. 150 ms: dropped.
    assert_eq!(send(&mut osc, &show, udp(), at(0), &go).inputs.len(), 1);
    assert_eq!(
        send(&mut osc, &show, udp(), at(50), &go),
        Outcome::default()
    );
    assert_eq!(send(&mut osc, &show, udp(), at(100), &go).inputs.len(), 1);
    assert_eq!(
        send(&mut osc, &show, udp(), at(150), &go),
        Outcome::default()
    );
    assert_eq!(osc.stats().duplicates_dropped, 2);
    // The same read three times in a burst is answered once.
    let read = msg("/cue/1/name", vec![]);
    let out = send(&mut osc, &show, udp(), at(1000), &read);
    assert_eq!(out.replies.len(), 1);
    assert_eq!(
        send(&mut osc, &show, udp(), at(1000), &read),
        Outcome::default()
    );
    assert_eq!(
        send(&mut osc, &show, udp(), at(1000), &read),
        Outcome::default()
    );
    // 120 ms apart they are all handled.
    for i in 0..5 {
        let out = send(&mut osc, &show, udp(), at(2000 + 120 * i), &read);
        assert_eq!(out.replies.len(), 1);
    }
}

#[test]
fn messages_that_differ_or_come_from_another_peer_are_not_dropped() {
    let show = Show::open();
    let mut osc = Osc::new();
    let at = T0;
    // Different addresses, quickly: all handled.
    for n in ["1", "2.5", "7", "20"] {
        let out = send(
            &mut osc,
            &show,
            udp(),
            at,
            &msg(&format!("/cue/{n}/name"), vec![]),
        );
        assert_eq!(out.replies.len(), 1);
    }
    // The same address with different arguments.
    for value in 0..3 {
        let out = send(
            &mut osc,
            &show,
            udp(),
            at,
            &msg("/cue/1/preWait", vec![OscType::Int(value)]),
        );
        assert_eq!(out.inputs.len(), 1);
    }
    // The same message from another peer, and over TCP.
    let go = msg("/go", vec![]);
    for peer in [udp(), Peer::Udp(ip_n(2)), tcp_peer(1), tcp_peer(2)] {
        assert_eq!(send(&mut osc, &show, peer, at, &go).inputs.len(), 1);
    }
    // A closed TCP connection's memory goes with it: its number may be used again at once.
    osc.disconnect(tcp_peer(1));
    assert_eq!(send(&mut osc, &show, tcp_peer(1), at, &go).inputs.len(), 1);
}

#[test]
fn the_repeat_memory_is_bounded() {
    use openlab_engine::osc::Dedupe;
    let mut dedupe = Dedupe::default();
    let now = T0;
    let cap = openlab_engine::osc::MAX_DEDUPE_PEERS;
    for i in 0..cap + 500 {
        dedupe.is_duplicate(Peer::Udp(ip_n(i)), now, b"x");
    }
    assert_eq!(dedupe.len(), cap);
    // A peer past the cap is just not remembered (never an error), and the ones that are keep
    // working.
    assert!(!dedupe.is_duplicate(Peer::Udp(ip_n(cap + 100)), now, b"x"));
    assert!(!dedupe.is_duplicate(Peer::Udp(ip_n(cap + 100)), now, b"x"));
    assert!(dedupe.is_duplicate(Peer::Udp(ip_n(0)), now, b"x"));
    // Entries out of the window make room.
    let later = now + Duration::from_millis(200);
    assert!(!dedupe.is_duplicate(Peer::Udp(ip_n(cap + 100)), later, b"x"));
    assert!(dedupe.is_duplicate(Peer::Udp(ip_n(cap + 100)), later, b"x"));
    assert!(dedupe.len() < cap);
    dedupe.expire(later + Duration::from_secs(1));
    assert!(dedupe.is_empty());
}

/// Flow "Duplicate OSC interval preference", on the virtual clock: at the default 100 ms a repeat
/// 50 ms later is dropped; at 0 it is handled; at 500 ms one 300 ms later is dropped and one
/// 600 ms later is handled.
#[test]
fn the_duplicate_interval_decides_which_repeats_are_dropped() {
    use openlab_engine::osc::Dedupe;
    let peer = Peer::Udp(ip_n(1));
    let ms = Duration::from_millis;
    let mut dedupe = Dedupe::default();
    assert!(!dedupe.is_duplicate(peer, ms(0), b"/cue/1/start"));
    assert!(
        dedupe.is_duplicate(peer, ms(50), b"/cue/1/start"),
        "default drops 50 ms"
    );
    assert!(
        !dedupe.is_duplicate(peer, ms(150), b"/cue/1/start"),
        "150 ms is past it"
    );
    dedupe.set_window(Duration::ZERO);
    assert!(!dedupe.is_duplicate(peer, ms(200), b"/cue/1/start"));
    assert!(
        !dedupe.is_duplicate(peer, ms(250), b"/cue/1/start"),
        "0 drops nothing"
    );
    dedupe.set_window(ms(500));
    assert!(!dedupe.is_duplicate(peer, ms(1000), b"/cue/1/start"));
    assert!(
        dedupe.is_duplicate(peer, ms(1300), b"/cue/1/start"),
        "500 drops 300 ms"
    );
    assert!(
        !dedupe.is_duplicate(peer, ms(1600), b"/cue/1/start"),
        "600 ms later it is handled"
    );
}

// 12. Limits

#[test]
fn an_unauthenticated_tcp_peer_may_send_only_small_frames_and_a_connected_one_large_ones() {
    use openlab_engine::osc::MAX_UNAUTH_FRAME_BYTES;
    assert_eq!(MAX_FRAME_BYTES, 1024 * 1024);
    let show = Show::with_passcode("1234");
    let mut osc = quiet_osc();
    let tcp = tcp_peer(1);
    let mut decoder = SlipDecoder::default();
    let big = |len: usize| slip_encode(&bytes(&msg("/cue/1/notes", vec![s(&"x".repeat(len))])));
    // Before `/connect`: a frame over 4 KiB is skipped and counted.
    let out = osc.handle_stream(tcp, T0, &mut decoder, &big(MAX_UNAUTH_FRAME_BYTES), &show);
    assert_eq!(out, Outcome::default());
    assert_eq!(osc.stats().oversize_frames, 1);
    let connect = slip_encode(&bytes(&msg("/connect", vec![s("1234")])));
    let out = osc.handle_stream(tcp, T0, &mut decoder, &connect, &show);
    assert_eq!(reply_json(&out.replies[0])["data"], "ok:view|edit|control");
    // After it a frame of 900 KB is handled (a note: a write, so an input).
    let out = osc.handle_stream(tcp, T0, &mut decoder, &big(900 * 1024), &show);
    assert_eq!(out.inputs.len(), 1);
    assert_eq!(osc.stats().oversize_frames, 1);
    assert_eq!(osc.stats().malformed, 0);
    // And one over 1 MiB is not.
    let out = osc.handle_stream(tcp, T0, &mut decoder, &big(MAX_FRAME_BYTES), &show);
    assert_eq!(out, Outcome::default());
    assert_eq!(osc.stats().oversize_frames, 2);
}

#[test]
fn the_wire_limits_are_the_decided_ones() {
    assert_eq!(MAX_PACKET_BYTES, 64 * 1024);
    assert_eq!(MAX_UDP_DATAGRAM_BYTES, 65_507);
    assert_eq!(MAX_REPLIES_PER_CALL, 1024);
}

// ---- follow-up cases

#[test]
fn identical_messages_are_judged_by_arrival_not_by_when_they_are_handled() {
    use openlab_engine::osc::Osc as O;
    let show = Show::open();
    let mut osc: O = Osc::new();
    let go = bytes(&msg("/go", vec![]));
    // Two GOs 250 ms apart, handled back to back (the task was busy): both fire.
    let handled = T0 + Duration::from_secs(1);
    let first = osc.handle_datagram_arrived(udp(), handled, T0, &go, &show);
    let second =
        osc.handle_datagram_arrived(udp(), handled, T0 + Duration::from_millis(250), &go, &show);
    assert_eq!((first.inputs.len(), second.inputs.len()), (1, 1));
    // Two that arrived 50 ms apart are a repeat, however late they are handled.
    let third = osc.handle_datagram_arrived(
        udp(),
        handled + Duration::from_secs(5),
        T0 + Duration::from_millis(300),
        &go,
        &show,
    );
    assert!(third.inputs.is_empty());
    // And over a stream.
    let mut decoder = SlipDecoder::default();
    let frame = slip_encode(&go);
    let a = osc.handle_stream_arrived(tcp_peer(1), handled, T0, &mut decoder, &frame, &show);
    let b = osc.handle_stream_arrived(
        tcp_peer(1),
        handled,
        T0 + Duration::from_millis(250),
        &mut decoder,
        &frame,
        &show,
    );
    assert_eq!((a.inputs.len(), b.inputs.len()), (1, 1));
}

#[test]
fn the_match_budget_is_one_per_read_and_a_go_behind_a_hostile_bundle_still_fires() {
    let numbers: Vec<String> = (0..10_000).map(|_| "a".repeat(200)).collect();
    let big = Numbered(numbers, OscAccess::default());
    let mut osc = quiet_osc();
    // 100 distinct patterns with long classes, each non-matching: unbounded they would take
    // seconds; the one budget of the read stops them all.
    let class: String = ('a'..='z')
        .chain('A'..='Z')
        .map(|c| format!("{c}-{c}"))
        .collect();
    let elements: Vec<Vec<u8>> = (0..100)
        .map(|i| bytes(&msg(&format!("/cue/*a*[{class}]Z{i}/name"), vec![])))
        .collect();
    let packet = bundle(&elements);
    let out = osc.handle_datagram(udp(), T0, &packet, &big);
    assert_eq!(out.replies.len(), 100, "each is an error reply");
    assert!(osc.stats().matches_capped >= 1);
    // The next read has its own budget, and a GO behind the bundle is not held up or dropped.
    let show = Show::open();
    let go = osc.handle_datagram(udp(), T0, &bytes(&msg("/go", vec![])), &show);
    assert_eq!(go.inputs.len(), 1);
    let read = osc.handle_datagram(udp(), T0, &bytes(&msg("/cue/*/armed", vec![])), &show);
    assert!(!read.replies.is_empty());
}

#[test]
fn a_class_costs_by_its_ranges() {
    let compiled = CuePattern::compile("*[a-ab-bc-cd-de-e]Z").unwrap();
    let mut few = MATCH_BUDGET;
    let plain = CuePattern::compile("*aZ").unwrap();
    let mut plain_budget = MATCH_BUDGET;
    let _ = compiled.is_match("xxxxxxxxxx", &mut few);
    let _ = plain.is_match("xxxxxxxxxx", &mut plain_budget);
    assert!(MATCH_BUDGET - few > 2 * (MATCH_BUDGET - plain_budget));
}

// ---- later follow-up cases

#[test]
fn cycling_many_forged_addresses_does_not_reset_a_victims_reply_budget() {
    // The attack: the victim's budget is spent, then 1024 other forged sources each draw a small
    // reply, so the table of budgets is full and the victim's (the oldest) used to be evicted,
    // which gave it a fresh 256 KiB burst every round. Time moves on a little with every datagram.
    let mut show = Show::open();
    show.props
        .insert((CUE_1, "notes"), json!("n".repeat(60_000)));
    let mut osc = quiet_osc();
    let victim = Peer::Udp(ip_n(5));
    let big = msg("/cue/1/notes", vec![]);
    let small = msg("/cue/2.5/name", vec![]);
    let mut clock = T0;
    let mut tick = || {
        clock += Duration::from_micros(1);
        clock
    };
    let mut victim_replies = 0;
    for _round in 0..10 {
        for _ in 0..4 {
            let now = tick();
            victim_replies += send(&mut osc, &show, victim, now, &big).replies.len();
        }
        for i in 0..1024 {
            let now = tick();
            send(&mut osc, &show, Peer::Udp(ip_n(100 + i)), now, &small);
        }
    }
    // One burst's worth (four 60 KB replies), however many rounds: the refill in 10 ms of virtual
    // time is a few hundred bytes.
    assert_eq!(victim_replies, 4);
    assert!(osc.stats().replies_throttled > 0);
}

#[test]
fn cycling_many_forged_subscribers_does_not_reset_their_update_budgets() {
    let mut osc = quiet_osc();
    let mut clock = T0;
    let mut allowed = vec![0u32; 1025];
    for _round in 0..2000 {
        for (i, count) in allowed.iter_mut().enumerate() {
            clock += Duration::from_nanos(1);
            if osc.update_allowed(SINGLE_DOC, Peer::Udp(ip_n(i)), clock, 120, false) {
                *count += 1;
            }
        }
    }
    // Each tracked address got its burst (256 KiB of 148-byte datagrams, about 1771) and a
    // little refill; the 1025th address found the table full of depleted buckets and got nothing.
    let tracked = &allowed[..1024];
    assert!(
        tracked.iter().all(|&n| n <= 1800),
        "{:?}",
        tracked.iter().max()
    );
    assert_eq!(allowed[1024], 0);
    assert!(osc.stats().updates_dropped > 0);
    // A bucket that has refilled makes room: a second later the new address is served.
    let later = clock + Duration::from_secs(10);
    assert!(osc.update_allowed(SINGLE_DOC, Peer::Udp(ip_n(1024)), later, 120, false));
    // And the same with a passcode (the strict budget).
    let mut osc = quiet_osc();
    let show = Show::with_passcode("s3cret");
    let mut denied = 0usize;
    let mut clock = T0;
    for _round in 0..10 {
        for i in 0..1100 {
            clock += Duration::from_micros(1);
            denied += send(
                &mut osc,
                &show,
                Peer::Udp(ip_n(i)),
                clock,
                &msg("/go", vec![]),
            )
            .replies
            .len();
        }
    }
    // 1024 tracked addresses at about 85 `denied` replies each; the rest get none.
    assert!(denied <= 1024 * 90, "{denied}");
}

#[test]
fn a_tracked_console_keeps_its_budget_while_the_table_is_full() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let console = Peer::Udp(ip_n(7));
    let ask = msg("/cue/2.5/name", vec![]);
    assert_eq!(send(&mut osc, &show, console, T0, &ask).replies.len(), 1);
    let mut clock = T0;
    for i in 0..1100 {
        clock += Duration::from_micros(1);
        send(&mut osc, &show, Peer::Udp(ip_n(100 + i)), clock, &ask);
    }
    // The console is tracked and has barely used its burst: it is still served.
    clock += Duration::from_millis(1);
    assert_eq!(send(&mut osc, &show, console, clock, &ask).replies.len(), 1);
}

#[test]
fn compiling_a_pattern_is_charged_to_the_budget() {
    let hostile = format!("{}{}Z", "{*,**}".repeat(6), "*?".repeat(100));
    let mut budget = MATCH_BUDGET;
    let before = budget;
    let _ = CuePattern::compile_within(&hostile, &mut budget);
    assert!(before - budget > 10_000, "{}", before - budget);
    // Spent: a pattern cannot be compiled at all.
    let mut none = 10;
    assert_eq!(
        CuePattern::compile_within(&hostile, &mut none),
        Err(openlab_engine::osc::PatternError::Budget)
    );
    // Many hostile messages in one read run the shared budget dry during compilation, so the
    // later ones are cut short (counted) and the read stays quick.
    let show = Show::open();
    let mut osc = quiet_osc();
    let elements: Vec<Vec<u8>> = (0..120)
        .map(|i| bytes(&msg(&format!("/cue/{hostile}{i}/name"), vec![])))
        .collect();
    let out = osc.handle_datagram(udp(), T0, &bundle(&elements), &show);
    assert_eq!(out.replies.len(), 120);
    assert!(osc.stats().matches_capped >= 1);
}

// ---- pattern language

fn matches(pattern: &str, text: &str) -> bool {
    let mut budget = MATCH_BUDGET;
    CuePattern::compile(pattern)
        .unwrap()
        .is_match(text, &mut budget)
        .unwrap()
}

#[test]
fn the_pattern_language_is_osc_s() {
    assert!(matches("1", "1") && !matches("1", "10"));
    assert!(matches("*", "") && matches("*", "anything"));
    assert!(matches("1*", "1") && matches("1*", "1.5") && !matches("1*", "21"));
    assert!(matches("*5", "2.5") && !matches("*5", "2.51"));
    assert!(matches("a*b*c", "aXbYc") && !matches("a*b*c", "aXbY"));
    assert!(matches("?", "x") && !matches("?", "") && !matches("?", "xy"));
    assert!(matches("1?5", "1.5") && !matches("1?5", "15"));
    assert!(matches("[ab]", "a") && !matches("[ab]", "c") && !matches("[ab]", "ab"));
    assert!(matches("[a-c]", "b") && !matches("[a-c]", "d"));
    assert!(
        matches("[c-a]", "b"),
        "a reversed range is read the right way round"
    );
    assert!(matches("[!a-c]", "d") && !matches("[!a-c]", "b"));
    assert!(matches("[a-]", "-") && matches("[-a]", "-"));
    assert!(matches("{1,2}", "2") && !matches("{1,2}", "3"));
    assert!(matches("{a,}", "") && matches("{a,}", "a"));
    assert!(matches("x{1,2}y{3,4}", "x2y3") && !matches("x{1,2}y{3,4}", "x2y5"));
    assert!(matches("{a*,b?}", "abc") && matches("{a*,b?}", "bc"));
    assert!(matches("[0-9]*{.5,}", "12.5"));
    // Unicode: a character is a character, not a byte.
    assert!(matches("?", "é") && matches("[é]", "é"));
    for bad in ["[", "[]", "[a", "{", "{a", "}", "]", "{a{b}}", "a]"] {
        assert!(CuePattern::compile(bad).is_err(), "{bad}");
    }
    assert!(CuePattern::compile(&"{a,b}".repeat(7)).is_err());
    assert!(CuePattern::compile(&"{a,b}".repeat(6)).is_ok());
    // A budget of nothing is spent at once.
    let compiled = CuePattern::compile("*a").unwrap();
    let mut none = 0;
    assert!(compiled.is_match("aaaa", &mut none).is_err());
}

// ---- address parsing

#[test]
fn addresses_parse_to_the_documented_forms() {
    use openlab_engine::osc::{Address, CueRef, Query, Verb};
    let parse = |a: &str| parse_address(a).unwrap().address;
    assert_eq!(parse("/stop"), Address::Stop);
    assert_eq!(parse("/hardStop"), Address::HardStop);
    assert_eq!(parse("/version"), Address::Version);
    assert_eq!(parse("/workspaces"), Address::Workspaces);
    assert_eq!(parse("/updates"), Address::Updates);
    assert_eq!(
        parse("/playheadId"),
        Address::Query(Query::PlayheadId { deprecated: true })
    );
    assert_eq!(
        parse("/playheadID"),
        Address::Query(Query::PlayheadId { deprecated: false })
    );
    assert_eq!(
        parse("/cue/{1,2}/start"),
        Address::Cue {
            cue: CueRef::Pattern("{1,2}".into()),
            verb: Verb::Start
        }
    );
    assert_eq!(
        parse("/cue/selected/name"),
        Address::Cue {
            cue: CueRef::Selected,
            verb: Verb::Field(CueField::Name)
        }
    );
    // Application-level addresses are not available under a workspace prefix.
    let p = parse_address("/workspace/X/version").unwrap();
    assert_eq!(p.workspace.as_deref(), Some("X"));
    assert_eq!(p.address, Address::Other("/version".into()));
    // A pattern anywhere but the cue number is not expanded.
    assert_eq!(parse("/g*"), Address::Pattern("/g*".into()));
    assert_eq!(parse("/cue/1/st*"), Address::Pattern("/cue/1/st*".into()));
    // Cue ids: upper case only.
    assert!(matches!(
        parse("/cue_id/0000000A-0000-0000-0000-000000000000/start"),
        Address::Cue {
            cue: CueRef::Id(_),
            ..
        }
    ));
    assert_eq!(
        parse("/cue_id/0000000a-0000-0000-0000-000000000000/start"),
        Address::Unsupported("not a cue id")
    );
}

// ---- SLIP

fn feed(decoder: &mut SlipDecoder, data: &[u8]) -> Vec<SlipEvent> {
    let mut events = Vec::new();
    decoder.feed(data, &mut events);
    events
}

#[test]
fn slip_frames_split_at_every_byte_still_decode() {
    let payload = bytes(&msg("/cue/1/start", vec![]));
    let framed = slip_encode(&payload);
    let mut decoder = SlipDecoder::default();
    let mut frames = Vec::new();
    for byte in &framed {
        frames.extend(feed(&mut decoder, std::slice::from_ref(byte)));
    }
    assert_eq!(frames, vec![SlipEvent::Frame(payload)]);
}

#[test]
fn slip_escapes_end_and_esc_bytes_both_ways() {
    let payload = vec![1, 0xC0, 2, 0xDB, 3, 0xC0, 0xDB, 0xDC, 0xDD];
    let framed = slip_encode(&payload);
    assert_eq!(framed.first(), Some(&0xC0));
    assert_eq!(framed.last(), Some(&0xC0));
    assert!(!framed[1..framed.len() - 1].contains(&0xC0));
    let mut decoder = SlipDecoder::default();
    assert_eq!(feed(&mut decoder, &framed), vec![SlipEvent::Frame(payload)]);
}

#[test]
fn slip_handles_several_frames_in_a_read_and_ignores_empty_ones() {
    let mut data = slip_encode(b"abcd");
    data.extend(slip_encode(b"efgh"));
    data.extend([0xC0, 0xC0, 0xC0]);
    let mut decoder = SlipDecoder::default();
    assert_eq!(
        feed(&mut decoder, &data),
        vec![
            SlipEvent::Frame(b"abcd".to_vec()),
            SlipEvent::Frame(b"efgh".to_vec())
        ]
    );
}

#[test]
fn an_oversize_slip_frame_is_rejected_once_and_the_next_frame_decodes() {
    let mut decoder = SlipDecoder::new(16);
    let mut data = vec![0xC0];
    data.extend(std::iter::repeat_n(7u8, 1000));
    data.push(0xC0);
    data.extend(slip_encode(b"fine"));
    let events = feed(&mut decoder, &data);
    assert_eq!(
        events,
        vec![SlipEvent::Oversize, SlipEvent::Frame(b"fine".to_vec())]
    );
    // Exactly at the limit is fine.
    let mut decoder = SlipDecoder::new(16);
    assert_eq!(
        feed(&mut decoder, &slip_encode(&[9u8; 16])),
        vec![SlipEvent::Frame(vec![9u8; 16])]
    );
    // The report comes as soon as the limit is passed, even if the frame never ends.
    let mut decoder = SlipDecoder::new(16);
    assert_eq!(feed(&mut decoder, &[5u8; 17]), vec![SlipEvent::Oversize]);
    assert_eq!(feed(&mut decoder, &[5u8; 100_000]), vec![]);
}

#[test]
fn a_bad_slip_escape_drops_only_its_frame() {
    let mut decoder = SlipDecoder::default();
    let mut data = vec![0xC0, 1, 0xDB, 0x00, 2, 0xC0];
    data.extend([0xDB, 0xDB, 0xC0]);
    data.extend([3, 0xDB, 0xC0]);
    data.extend(slip_encode(b"ok"));
    assert_eq!(
        feed(&mut decoder, &data),
        vec![
            SlipEvent::BadEscape,
            SlipEvent::BadEscape,
            SlipEvent::BadEscape,
            SlipEvent::Frame(b"ok".to_vec())
        ]
    );
}

#[test]
fn a_tcp_stream_dispatches_and_counts_oversize_and_garbage() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let mut decoder = SlipDecoder::default();
    let tcp = tcp_peer(1);
    let mut data = slip_encode(&bytes(&msg("/go", vec![])));
    data.extend(slip_encode(&bytes(&msg("/cue/1/name", vec![]))));
    data.extend(slip_encode(b"this is not osc"));
    data.push(0xC0);
    data.extend(std::iter::repeat_n(1u8, MAX_FRAME_BYTES + 10));
    data.push(0xC0);
    data.extend(slip_encode(&bytes(&msg("/panic", vec![]))));
    let mut inputs = Vec::new();
    let mut replies = Vec::new();
    for chunk in data.chunks(1000) {
        let out = osc.handle_stream(tcp, T0, &mut decoder, chunk, &show);
        inputs.extend(out.inputs);
        replies.extend(out.replies);
    }
    assert_eq!(
        inputs,
        vec![
            transport(TransportAction::Go {
                list: LIST,
                audition: false
            }),
            transport(TransportAction::PANIC)
        ]
    );
    assert_eq!(replies.len(), 1);
    assert_eq!(osc.stats().malformed, 1);
    assert_eq!(osc.stats().oversize_frames, 1);
    assert_eq!(osc.stats().packets, 4);
}

// ---- bundles, malformed packets

fn bundle(elements: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"#bundle\0".to_vec();
    out.extend([0, 0, 0, 0, 0, 0, 0, 1]);
    for element in elements {
        out.extend(u32::try_from(element.len()).unwrap().to_be_bytes());
        out.extend(element);
    }
    out
}

#[test]
fn a_bundle_is_flattened_in_order_and_time_tags_are_ignored() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let inner = bundle(&[bytes(&msg("/pause", vec![]))]);
    let packet = bundle(&[
        bytes(&msg("/go", vec![])),
        inner,
        bytes(&msg("/panic", vec![])),
    ]);
    let out = osc.handle_datagram(udp(), T0, &packet, &show);
    assert_eq!(
        out.inputs,
        vec![
            transport(TransportAction::Go {
                list: LIST,
                audition: false
            }),
            transport(TransportAction::PauseAll),
            transport(TransportAction::PANIC)
        ]
    );
    assert_eq!(osc.stats().messages, 3);
}

#[test]
fn bundles_nest_up_to_the_limit_and_no_further() {
    let mut packet = bytes(&msg("/go", vec![]));
    for depth in 1..=MAX_BUNDLE_DEPTH + 3 {
        packet = bundle(&[packet]);
        let decoded = decode_packet(&packet);
        if depth <= MAX_BUNDLE_DEPTH {
            assert_eq!(decoded.unwrap().len(), 1, "depth {depth}");
        } else {
            assert_eq!(decoded, Err(DecodeError::BundleTooDeep), "depth {depth}");
        }
    }
}

#[test]
fn a_huge_nesting_of_bundles_is_refused_without_overflowing_the_stack() {
    let mut packet = bytes(&msg("/go", vec![]));
    while packet.len() < MAX_PACKET_BYTES - 40 {
        packet = bundle(&[packet]);
    }
    assert_eq!(decode_packet(&packet), Err(DecodeError::BundleTooDeep));
    let mut osc = quiet_osc();
    let out = osc.handle_datagram(udp(), T0, &packet, &Show::open());
    assert_eq!(out, Outcome::default());
    assert_eq!(osc.stats().malformed, 1);
}

#[test]
fn too_many_messages_in_one_packet_are_refused_whole() {
    let one = bytes(&msg("/go", vec![]));
    let ok = bundle(&vec![one.clone(); MAX_MESSAGES_PER_PACKET]);
    assert_eq!(decode_packet(&ok).unwrap().len(), MAX_MESSAGES_PER_PACKET);
    let too_many = bundle(&vec![one; MAX_MESSAGES_PER_PACKET + 1]);
    assert_eq!(decode_packet(&too_many), Err(DecodeError::TooManyMessages));
    let mut osc = quiet_osc();
    let out = osc.handle_datagram(udp(), T0, &too_many, &Show::open());
    assert!(out.inputs.is_empty());
    assert_eq!(osc.stats().malformed, 1);
}

#[test]
fn malformed_bundles_are_errors() {
    let one = bytes(&msg("/go", vec![]));
    let mut cases: Vec<Vec<u8>> = vec![
        b"#bundle\0".to_vec(),
        b"#bundle\0\0\0\0\0\0\0\0".to_vec(), // header cut short
        bundle(&[vec![0xAB, 0xCD, 0x01, 0x02]]), // an element that is no message
        bundle(&[vec![]]),
    ];
    // An element longer than the bundle.
    let mut long = bundle(std::slice::from_ref(&one));
    long[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    cases.push(long);
    // A trailing size with no element.
    let mut cut = bundle(&[one]);
    cut.extend([0, 0, 0, 8]);
    cases.push(cut);
    for case in cases {
        assert!(
            matches!(
                decode_packet(&case),
                Err(DecodeError::BadBundle(_) | DecodeError::BadMessage(_))
            ),
            "{case:?}"
        );
    }
}

#[test]
fn malformed_packets_are_counted_and_dropped() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let mut cases: Vec<Vec<u8>> = vec![
        vec![],
        vec![0],
        b"hello".to_vec(),
        b"/go".to_vec(),                         // no terminator
        b"/go\0,i\0\0".to_vec(),                 // argument missing
        b"/go\0,s\0\0\xff\xff\xff\xff".to_vec(), // bad string
        vec![0xFF; 300],
        vec![0; MAX_PACKET_BYTES + 1],
    ];
    // A blob claiming 4 GiB.
    cases.push(b"/go\0,b\0\0\xff\xff\xff\xffxxxx".to_vec());
    // Array type tags nested too deep.
    let mut deep = b"/go\0,".to_vec();
    deep.extend(std::iter::repeat_n(b'[', MAX_ARRAY_DEPTH + 1));
    deep.extend(std::iter::repeat_n(b']', MAX_ARRAY_DEPTH + 1));
    deep.extend([0, 0, 0]);
    cases.push(deep);
    let count = cases.len() as u64;
    for case in &cases {
        let out = osc.handle_datagram(udp(), T0, case, &show);
        assert_eq!(out, Outcome::default(), "{case:?}");
    }
    assert_eq!(osc.stats().malformed, count);
    assert_eq!(osc.stats().packets, count);
    assert_eq!(osc.stats().messages, 0);
    assert_eq!(decode_packet(&[]), Err(DecodeError::Empty));
    assert!(matches!(
        decode_packet(&vec![0; MAX_FRAME_BYTES + 1]),
        Err(DecodeError::TooLarge { .. })
    ));
    // A datagram over what UDP can carry is malformed; a frame of that size over TCP is not.
    let before = osc.stats().malformed;
    let out = osc.handle_datagram(udp(), T0, &vec![0; MAX_PACKET_BYTES + 1], &show);
    assert_eq!(out, Outcome::default());
    assert_eq!(osc.stats().malformed, before + 1);
}

#[test]
fn a_very_deep_array_type_tag_is_refused_before_it_is_built() {
    let mut packet = b"/go\0,".to_vec();
    packet.extend(std::iter::repeat_n(b'[', 30_000));
    packet.extend(std::iter::repeat_n(b']', 30_000));
    packet.extend([0, 0, 0]);
    assert_eq!(decode_packet(&packet), Err(DecodeError::TagsTooDeep));
    // Arrays within the limit decode.
    let nested = msg(
        "/x",
        vec![OscType::Array(rosc::OscArray {
            content: vec![OscType::Array(rosc::OscArray {
                content: vec![OscType::Int(1)],
            })],
        })],
    );
    assert_eq!(decode_packet(&bytes(&nested)).unwrap(), vec![nested]);
}

// ---- properties

fn arb_arg() -> impl Strategy<Value = OscType> {
    let leaf = prop_oneof![
        any::<i32>().prop_map(OscType::Int),
        any::<i64>().prop_map(OscType::Long),
        any::<f32>()
            .prop_filter("NaN is not equal to itself", |f| !f.is_nan())
            .prop_map(OscType::Float),
        any::<f64>()
            .prop_filter("NaN is not equal to itself", |f| !f.is_nan())
            .prop_map(OscType::Double),
        "[^\0]{0,40}".prop_map(OscType::String),
        proptest::collection::vec(any::<u8>(), 0..40).prop_map(OscType::Blob),
        any::<bool>().prop_map(OscType::Bool),
        Just(OscType::Nil),
        Just(OscType::Inf),
        (any::<u32>(), any::<u32>()).prop_map(|(seconds, fractional)| OscType::Time(OscTime {
            seconds,
            fractional
        })),
    ];
    leaf.prop_recursive(2, 8, 4, |inner| {
        proptest::collection::vec(inner, 0..4)
            .prop_map(|content| OscType::Array(rosc::OscArray { content }))
    })
}

fn arb_message() -> impl Strategy<Value = OscMessage> {
    (
        "/[a-zA-Z0-9_.]{1,12}(/[a-zA-Z0-9_.]{1,12}){0,4}",
        proptest::collection::vec(arb_arg(), 0..6),
    )
        .prop_map(|(addr, args)| OscMessage { addr, args })
}

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic_as_datagrams(
        data in proptest::collection::vec(any::<u8>(), 0..2048),
        passcode in any::<bool>(),
    ) {
        let show = if passcode { Show::with_passcode("1") } else { Show::open() };
        let mut osc = quiet_osc();
        let _ = osc.handle_datagram(udp(), T0, &data, &show);
        let _ = decode_packet(&data);
        prop_assert_eq!(osc.stats().packets, 1);
    }

    #[test]
    fn arbitrary_bytes_never_panic_as_a_stream(
        data in proptest::collection::vec(any::<u8>(), 0..4096),
        chunk in 1usize..64,
    ) {
        let show = Show::open();
        let mut osc = quiet_osc();
        let mut decoder = SlipDecoder::new(256);
        for part in data.chunks(chunk) {
            let _ = osc.handle_stream(tcp_peer(1), T0, &mut decoder, part, &show);
        }
    }

    #[test]
    fn arbitrary_bytes_behind_a_bundle_header_never_panic(
        data in proptest::collection::vec(any::<u8>(), 0..512),
    ) {
        let mut packet = b"#bundle\0\0\0\0\0\0\0\0\x01".to_vec();
        packet.extend(data);
        let mut osc = quiet_osc();
        let _ = osc.handle_datagram(udp(), T0, &packet, &Show::open());
    }

    #[test]
    fn arbitrary_patterns_and_texts_never_panic_and_stay_in_budget(
        pattern in "[a-c*?\\[\\]{},!-]{0,40}",
        text in "[a-c.]{0,30}",
    ) {
        if let Ok(compiled) = CuePattern::compile(&pattern) {
            let mut budget = MATCH_BUDGET;
            let _ = compiled.is_match(&text, &mut budget);
            prop_assert!(budget <= MATCH_BUDGET);
        }
    }

    #[test]
    fn a_plain_text_matches_itself_and_star_but_not_something_longer(text in "[a-z0-9.]{1,20}") {
        let mut budget = MATCH_BUDGET;
        let exact = CuePattern::compile(&text).unwrap();
        prop_assert_eq!(exact.is_match(&text, &mut budget), Ok(true));
        prop_assert_eq!(exact.is_match(&format!("{text}x"), &mut budget), Ok(false));
        let star = CuePattern::compile("*").unwrap();
        prop_assert_eq!(star.is_match(&text, &mut budget), Ok(true));
        let prefixed = CuePattern::compile(&format!("{}*", &text[..1])).unwrap();
        prop_assert_eq!(prefixed.is_match(&text, &mut budget), Ok(true));
    }

    #[test]
    fn arbitrary_addresses_never_panic(addr in "\\PC{0,300}") {
        let _ = parse_address(&addr);
    }

    #[test]
    fn arbitrary_messages_never_panic_in_the_dispatcher(
        addr in prop_oneof![
            "/(cue|cue_id|select|playhead|workspace|go|connect|updates)(/[a-zA-Z0-9.*{}?-]{0,12}){0,4}",
            "/[ -~]{0,40}",
        ],
        args in proptest::collection::vec(arb_arg(), 0..4),
    ) {
        let mut osc = quiet_osc();
        let m = OscMessage { addr, args };
        if let Ok(data) = encode_message(&m) {
            let out = osc.handle_datagram(udp(), T0, &data, &Show::open());
            for reply in &out.replies {
                let [OscType::String(text)] = reply.args.as_slice() else {
                    return Err(TestCaseError::fail("reply without one string"));
                };
                prop_assert!(serde_json::from_str::<Value>(text).is_ok());
                prop_assert!(reply.addr.starts_with("/reply/"));
            }
        }
    }

    #[test]
    fn decoded_then_encoded_messages_round_trip(m in arb_message()) {
        let data = encode_message(&m).unwrap();
        prop_assert_eq!(decode_packet(&data).unwrap(), vec![m.clone()]);
        // And through SLIP, split anywhere.
        let framed = slip_encode(&data);
        let mut decoder = SlipDecoder::default();
        let mut events = Vec::new();
        let mid = framed.len() / 2;
        decoder.feed(&framed[..mid], &mut events);
        decoder.feed(&framed[mid..], &mut events);
        prop_assert_eq!(events, vec![SlipEvent::Frame(data.clone())]);
        // And as the content of a bundle.
        let b = OscPacket::Bundle(rosc::OscBundle {
            timetag: OscTime { seconds: 0, fractional: 1 },
            content: vec![OscPacket::Message(m.clone())],
        });
        let bundled = rosc::encoder::encode(&b).unwrap();
        prop_assert_eq!(decode_packet(&bundled).unwrap(), vec![m]);
    }

    #[test]
    fn slip_round_trips_any_payload_split_anywhere(
        payload in proptest::collection::vec(any::<u8>(), 1..300),
        cuts in proptest::collection::vec(any::<usize>(), 0..4),
    ) {
        let framed = slip_encode(&payload);
        let mut points: Vec<usize> = cuts.iter().map(|c| c % (framed.len() + 1)).collect();
        points.sort_unstable();
        let mut decoder = SlipDecoder::default();
        let mut events = Vec::new();
        let mut last = 0;
        for p in points {
            decoder.feed(&framed[last..p], &mut events);
            last = p;
        }
        decoder.feed(&framed[last..], &mut events);
        prop_assert_eq!(events, vec![SlipEvent::Frame(payload)]);
    }

    #[test]
    fn the_fuzz_entry_holds_its_invariants(data in proptest::collection::vec(any::<u8>(), 0..600)) {
        prop_assert_eq!(openlab_engine::osc::fuzz::fuzz_osc(&data), Ok(()));
    }
}

#[test]
fn the_fuzz_entry_handles_real_traffic() {
    let mut data = vec![1u8 | 4];
    data.extend(slip_encode(&bytes(&msg("/connect", vec![s("1234")]))));
    data.extend(slip_encode(&bytes(&msg("/cue/1/name", vec![]))));
    assert_eq!(openlab_engine::osc::fuzz::fuzz_osc(&data), Ok(()));
    assert_eq!(openlab_engine::osc::fuzz::fuzz_osc(&[]), Ok(()));
}

#[test]
fn the_fuzz_seeds_pass_the_fuzz_entry() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/osc-seeds");
    let mut count = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let data = std::fs::read(entry.unwrap().path()).unwrap();
        assert_eq!(openlab_engine::osc::fuzz::fuzz_osc(&data), Ok(()));
        count += 1;
    }
    assert!(count >= 7);
}

// 8. /udpReplyPort (QLab 5: the port lives in the UDP session)

fn port_msg(port: i32) -> OscMessage {
    msg("/udpReplyPort", vec![OscType::Int(port)])
}

#[test]
fn udp_reply_port_sets_the_peers_port_and_sends_no_reply() {
    let show = Show::open();
    let mut osc = quiet_osc();
    assert_eq!(osc.reply_port(udp(), T0), None);
    let out = send(&mut osc, &show, udp(), T0, &port_msg(54329));
    assert!(out.replies.is_empty() && out.inputs.is_empty(), "{out:?}");
    assert_eq!(osc.reply_port(udp(), T0), Some(54329));
    // Another IP is untouched, and a later one from this peer changes it.
    let other = Peer::Udp(ip_n(9));
    assert_eq!(osc.reply_port(other, T0), None);
    send(&mut osc, &show, udp(), T0, &port_msg(1));
    assert_eq!(osc.reply_port(udp(), T0), Some(1));
    send(&mut osc, &show, udp(), T0, &port_msg(65535));
    assert_eq!(osc.reply_port(udp(), T0), Some(65535));
    assert_eq!(osc.stats().rejected, 0);
}

#[test]
fn the_reply_port_is_forgotten_with_the_session_after_sixty_seconds_of_silence() {
    let show = Show::open();
    let mut osc = quiet_osc();
    send(&mut osc, &show, udp(), T0, &port_msg(54329));
    // Any message within the window keeps it, and renews the window.
    let t50 = T0 + Duration::from_secs(50);
    send(&mut osc, &show, udp(), t50, &msg("/cue/1/name", vec![]));
    let t100 = t50 + Duration::from_secs(50);
    assert_eq!(osc.reply_port(udp(), t100), Some(54329));
    send(&mut osc, &show, udp(), t100, &msg("/cue/1/name", vec![]));
    // 75 s of silence: the default again, even before the next message sweeps the session.
    let t175 = t100 + Duration::from_secs(75);
    assert_eq!(osc.reply_port(udp(), t175), None);
    send(&mut osc, &show, udp(), t175, &msg("/cue/1/name", vec![]));
    assert_eq!(osc.reply_port(udp(), t175), None);
    // Just under the limit it still holds.
    send(&mut osc, &show, udp(), t175, &port_msg(2000));
    assert_eq!(
        osc.reply_port(udp(), t175 + UDP_IDLE - Duration::from_millis(1)),
        Some(2000)
    );
    assert_eq!(osc.reply_port(udp(), t175 + UDP_IDLE), None);
}

#[test]
fn a_reply_port_survives_unsubscribing_and_is_dropped_on_reset() {
    let show = Show::open();
    let mut osc = quiet_osc();
    send(&mut osc, &show, udp(), T0, &port_msg(54329));
    let on = msg("/updates", vec![OscType::Int(1)]);
    let off = msg("/updates", vec![OscType::Int(0)]);
    send(&mut osc, &show, udp(), T0, &on);
    send(&mut osc, &show, udp(), T0, &off);
    assert_eq!(osc.reply_port(udp(), T0), Some(54329));
    osc.reset_sessions();
    assert_eq!(osc.reply_port(udp(), T0), None);
}

#[test]
fn invalid_reply_ports_are_rejected_and_leave_the_port_alone() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let bad: Vec<Vec<OscType>> = vec![
        vec![],
        vec![OscType::Int(0)],
        vec![OscType::Int(-1)],
        vec![OscType::Int(65536)],
        vec![OscType::Int(i32::MAX)],
        vec![OscType::Float(5000.0)],
        vec![s("5000")],
        vec![OscType::Bool(true)],
        vec![OscType::Int(5000), OscType::Int(5001)],
    ];
    // Before any port was set, nothing is stored.
    for args in &bad {
        let m = msg("/udpReplyPort", args.clone());
        let out = send(&mut osc, &show, udp(), T0, &m);
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{args:?}");
        assert_eq!(osc.reply_port(udp(), T0), None, "{args:?}");
    }
    assert_eq!(osc.stats().rejected, bad.len() as u64);
    // After a good one, a bad one does not change it.
    send(&mut osc, &show, udp(), T0, &port_msg(54329));
    for args in &bad {
        let m = msg("/udpReplyPort", args.clone());
        send(&mut osc, &show, udp(), T0, &m);
        assert_eq!(osc.reply_port(udp(), T0), Some(54329), "{args:?}");
    }
}

#[test]
fn a_full_session_table_refuses_a_reply_port_like_updates() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let sub = msg("/updates", vec![OscType::Int(1)]);
    for i in 0..MAX_PEERS {
        send(&mut osc, &show, Peer::Udp(ip_n(i)), T0, &sub);
    }
    let newcomer = Peer::Udp(ip_n(MAX_PEERS + 5));
    let out = send(&mut osc, &show, newcomer, T0, &port_msg(54329));
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    assert_eq!(osc.reply_port(newcomer, T0), None);
    // A peer that already has a slot can still set one.
    let held = Peer::Udp(ip_n(3));
    let out = send(&mut osc, &show, held, T0, &port_msg(54329));
    assert!(out.replies.is_empty());
    assert_eq!(osc.reply_port(held, T0), Some(54329));
}

#[test]
fn a_tcp_peer_cannot_set_a_reply_port() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let tcp = tcp_peer(1);
    let mut decoder = SlipDecoder::default();
    let framed = slip_encode(&bytes(&port_msg(54329)));
    let out = osc.handle_stream(tcp, T0, &mut decoder, &framed, &show);
    assert!(out.replies.is_empty() && out.inputs.is_empty(), "{out:?}");
    assert_eq!(osc.reply_port(tcp, T0), None);
    // Not even a bad argument is answered, and the same IP's UDP peer is untouched.
    let framed = slip_encode(&bytes(&msg("/udpReplyPort", vec![])));
    let out = osc.handle_stream(tcp, T0, &mut decoder, &framed, &show);
    assert!(out.replies.is_empty());
    assert_eq!(osc.reply_port(Peer::Udp(tcp.ip()), T0), None);
    assert_eq!(osc.stats().rejected, 0);
}

#[test]
fn a_reply_port_needs_the_passcode_like_updates() {
    let show = Show::with_passcode("1234");
    let mut osc = quiet_osc();
    let out = send(&mut osc, &show, udp(), T0, &port_msg(54329));
    assert_eq!(reply_json(&out.replies[0])["status"], "denied");
    assert_eq!(osc.reply_port(udp(), T0), None);
    connect_status(&mut osc, &show, udp(), T0, "1234");
    let out = send(&mut osc, &show, udp(), T0, &port_msg(54329));
    assert!(out.replies.is_empty());
    assert_eq!(osc.reply_port(udp(), T0), Some(54329));
    // Not available under a workspace prefix, as `/updates` is not.
    let prefixed = format!("/workspace/{}/udpReplyPort", upper(workspace()));
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg(&prefixed, vec![OscType::Int(1)]),
    );
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    assert_eq!(osc.reply_port(udp(), T0), Some(54329));
}

#[test]
fn changing_the_reply_port_does_not_reset_the_reply_budget() {
    let mut sessions = Sessions::default();
    let mut budgets = openlab_engine::osc::Budgets::default();
    let ip = udp().ip();
    let kind = openlab_engine::osc::Budget::Strict;
    let mut spent = 0;
    while budgets.spend_reply_bytes(ip, kind, T0, 1000) {
        spent += 1;
        assert!(spent < 1000);
    }
    assert!(sessions.set_reply_port(udp(), T0, 54329));
    assert!(sessions.set_reply_port(udp(), T0, 54330));
    assert!(!budgets.spend_reply_bytes(ip, kind, T0, 1000));
}

// ---- passcode rights

/// No Passcode has `none`; 1111 View; 2222 View + Edit; 3333 View + Control; 4444 all.
fn table(none: OscRights) -> OscAccess {
    let row = |passcode: &str, rights| OscPasscode {
        passcode: passcode.into(),
        rights,
    };
    OscAccess {
        no_passcode: none,
        passcodes: vec![
            row("1111", rights(true, false, false)),
            row("2222", rights(true, true, false)),
            row("3333", rights(true, false, true)),
            row("4444", OscRights::ALL),
        ],
    }
}

const VIEW_ONLY: &str = "1111";
const VIEW_EDIT: &str = "2222";
const VIEW_CONTROL: &str = "3333";
const EVERYTHING: &str = "4444";

fn was_denied(out: &Outcome) -> bool {
    out.replies
        .first()
        .is_some_and(|r| reply_json(r)["status"] == "denied")
}

/// Whether `m` from `peer` was let through: not denied, and a denied one did nothing.
fn allowed(osc: &mut Osc, show: &Show, peer: Peer, m: &OscMessage) -> bool {
    let out = send(osc, show, peer, T0, m);
    let denied = was_denied(&out);
    assert!(
        !denied || out.inputs.is_empty(),
        "{}: a denied message acted: {out:?}",
        m.addr
    );
    !denied
}

/// One message of every class, with the right it needs.
fn classified() -> Vec<(OscMessage, OscRight)> {
    use OscRight::{Control, Edit, View};
    let cue = format!("/cue_id/{}", upper(CUE_1.0));
    vec![
        // View: reads, and writing notes.
        (msg("/cue/1/name", vec![]), View),
        (msg("/cue/1/preWait", vec![]), View),
        (msg("/cue/1/duration", vec![]), View),
        (msg("/cue/selected/name", vec![]), View),
        (msg("/cue/*/name", vec![]), View),
        (msg(&format!("{cue}/name"), vec![]), View),
        (msg("/cue/1/notes", vec![]), View),
        (msg("/cue/1/notes", vec![s("a note")]), View),
        (msg("/cueLists", vec![]), View),
        (msg("/runningCues", vec![]), View),
        (msg("/selectedCues", vec![]), View),
        (msg("/playheadID", vec![]), View),
        (msg("/cueLists/uniqueIDs/shallow", vec![]), View),
        (msg("/thump", vec![]), View),
        (msg("/basePath", vec![]), View),
        (msg("/doubleGoWindowRemaining", vec![]), View),
        (msg("/currentCueList", vec![]), View),
        (msg("/cue/Second/playhead", vec![]), View),
        (msg("/udpReplyPort", vec![OscType::Int(5000)]), View),
        // Edit: every other property write, and /select.
        (msg("/cue/1/name", vec![s("New")]), Edit),
        (msg("/cue/1/number", vec![s("9")]), Edit),
        (msg("/cue/1/preWait", vec![OscType::Float(2.0)]), Edit),
        (msg("/cue/1/postWait", vec![OscType::Float(2.0)]), Edit),
        (msg("/cue/1/duration", vec![OscType::Float(2.0)]), Edit),
        (msg("/cue/1/armed", vec![OscType::Int(0)]), Edit),
        (msg("/cue/1/flagged", vec![OscType::Int(1)]), Edit),
        (msg("/cue/*/name", vec![s("All")]), Edit),
        (msg(&format!("{cue}/name"), vec![s("By id")]), Edit),
        (msg("/select/1", vec![]), Edit),
        (msg("/select/next", vec![]), Edit),
        (msg("/cue/1/flagged/toggle", vec![]), Edit),
        (msg("/cue/1/flagged", vec![s("toggle")]), Edit),
        (msg("/cue/1/preWait/+", vec![]), Edit),
        (msg("/cue/1/preWait/+", vec![OscType::Int(1)]), Edit),
        (msg("/cue/*/level/0/1/-/2", vec![]), Edit),
        (msg("/cue/1/level/0/1/live", vec![]), View),
        (msg("/cue/1/rate/live", vec![]), View),
        (msg("/cue/1/rate/live", vec![OscType::Int(1)]), Control),
        (msg("/cue/1/level/live", vec![OscType::Int(0); 2]), View),
        (msg("/cue/1/level/0/1/live", vec![OscType::Int(1)]), Control),
        (
            msg("/cue/1/level/0/1/+/live", vec![OscType::Int(1)]),
            Control,
        ),
        // Control: transport and the playhead.
        (msg("/go", vec![]), Control),
        (msg("/go", vec![s("1")]), Control),
        (msg("/stop", vec![]), Control),
        (msg("/hardStop", vec![]), Control),
        (msg("/panic", vec![]), Control),
        (msg("/pause", vec![]), Control),
        (msg("/resume", vec![]), Control),
        (msg("/reset", vec![]), Control),
        (msg("/playhead/1", vec![]), Control),
        (msg("/playhead/next", vec![]), Control),
        (msg("/playhead/previous", vec![]), Control),
        (msg("/playhead/none", vec![]), Control),
        (msg("/panicInTime", vec![OscType::Int(1)]), Control),
        (msg("/go/1", vec![]), Control),
        (msg("/currentCueList", vec![s("Second")]), Control),
        (msg("/cue/Second/playhead", vec![s("20")]), Control),
        (msg("/cue/Second/playheadID/none", vec![]), Control),
        (msg("/cue/1/start", vec![]), Control),
        (msg("/cue/1/stop", vec![]), Control),
        (msg("/cue/1/hardStop", vec![]), Control),
        (msg("/cue/1/panic", vec![]), Control),
        (msg("/cue/1/pause", vec![]), Control),
        (msg("/cue/1/resume", vec![]), Control),
        (msg("/cue/1/load", vec![]), Control),
        (msg("/cue/1/reset", vec![]), Control),
        (msg("/cue/1/preview", vec![]), Control),
        (msg("/cue/*/start", vec![]), Control),
        (msg("/cue/selected/start", vec![]), Control),
        (msg("/cue/active/stop", vec![]), Control),
        (msg(&format!("{cue}/start"), vec![]), Control),
        // Nothing answers to this; it is classed with transport.
        (msg("/no/such/thing", vec![]), Control),
    ]
}

#[test]
fn each_message_class_needs_its_right_over_udp_and_tcp() {
    let show = Show::with_access(table(OscRights::NONE));
    let cases = [
        (VIEW_ONLY, rights(true, false, false)),
        (VIEW_EDIT, rights(true, true, false)),
        (VIEW_CONTROL, rights(true, false, true)),
        (EVERYTHING, OscRights::ALL),
    ];
    for (passcode, granted) in cases {
        for peer in [udp(), tcp_peer(1)] {
            let mut osc = quiet_osc();
            let out = send(
                &mut osc,
                &show,
                peer,
                T0,
                &msg("/connect", vec![s(passcode)]),
            );
            assert_eq!(
                reply_json(&out.replies[0])["data"],
                format!("ok:{}", granted.text()),
                "{passcode}"
            );
            for (m, needed) in classified() {
                assert_eq!(
                    allowed(&mut osc, &show, peer, &m),
                    granted.allows(needed),
                    "{passcode} {peer:?} {} {:?}",
                    m.addr,
                    m.args
                );
            }
        }
    }
}

/// A playlist's switches are read with View and set with Edit; setting the cue it is on starts a
/// cue, so it takes Control. Without the right the message is denied and nothing goes on. Apart
/// from [`classified`], whose many messages fill the reply budget of one stranger.
#[test]
fn the_playlist_addresses_take_the_rights_of_what_they_do() {
    use OscRight::{Control, Edit, View};
    let cases = vec![
        (msg("/cue/1/playlist/doLoop", vec![]), View),
        (msg("/cue/1/playlist/doLoop", vec![OscType::Int(1)]), Edit),
        (msg("/cue/1/playlist/doShuffle/toggle", vec![]), Edit),
        (msg("/cue/1/playlistLoop", vec![OscType::Int(1)]), Edit),
        (msg("/cue/1/playlist/currentCue", vec![]), View),
        (msg("/cue/1/playlist/currentCueID", vec![]), View),
        (msg("/cue/1/playlist/currentCue", vec![s("2")]), Control),
        (msg("/cue/1/playlist/currentCueID", vec![s("2")]), Control),
    ];
    for (message, needed) in cases {
        for given in [
            OscRights::NONE,
            rights(true, false, false),
            rights(false, true, false),
            rights(false, false, true),
        ] {
            let show = Show::with_access(table(given));
            let may = allowed(&mut quiet_osc(), &show, udp(), &message);
            assert_eq!(may, given.allows(needed), "{} {given:?}", message.addr);
        }
    }
}

#[test]
fn a_peer_that_has_not_connected_has_the_no_passcode_rights() {
    // Nothing: everything but /connect, /version and /workspaces is denied.
    let show = Show::with_access(table(OscRights::NONE));
    for peer in [udp(), tcp_peer(1)] {
        let mut osc = quiet_osc();
        for (m, _) in classified() {
            // A TCP peer's `/udpReplyPort` is ignored without a reply, whoever sends it.
            if m.addr == "/udpReplyPort" && matches!(peer, Peer::Tcp { .. }) {
                continue;
            }
            assert!(!allowed(&mut osc, &show, peer, &m), "{}", m.addr);
        }
        for addr in ["/version", "/workspaces"] {
            assert!(allowed(&mut osc, &show, peer, &msg(addr, vec![])), "{addr}");
        }
    }
    // View only: reads and notes without connecting, nothing else.
    let show = Show::with_access(table(rights(true, false, false)));
    for peer in [udp(), tcp_peer(1)] {
        let mut osc = quiet_osc();
        for (m, needed) in classified() {
            assert_eq!(
                allowed(&mut osc, &show, peer, &m),
                needed == OscRight::View,
                "{}",
                m.addr
            );
        }
    }
    // Everything: an open show, as a workspace without a passcode was.
    let show = Show::with_access(table(OscRights::ALL));
    let mut osc = quiet_osc();
    for (m, _) in classified() {
        assert!(allowed(&mut osc, &show, udp(), &m), "{}", m.addr);
    }
}

#[test]
fn denied_replies_hold_nothing_about_the_show() {
    let show = Show::with_access(table(rights(true, false, false)));
    let mut osc = quiet_osc();
    let out = send(
        &mut osc,
        &show,
        tcp_peer(1),
        T0,
        &msg("/cue/99/start", vec![]),
    );
    // A cue that does not exist is `denied` too, not `error`: no lookup before the check.
    assert_eq!(
        reply_json(&out.replies[0]),
        json!({
            "address": format!("/workspace/{}/cue/99/start", upper(workspace())),
            "status": "denied",
            "workspace_id": upper(workspace()),
        })
    );
    // An application message is `denied` without a workspace id.
    let show = Show::with_access(table(OscRights::NONE));
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/udpReplyPort", vec![OscType::Int(5000)]),
    );
    assert_eq!(
        reply_json(&out.replies[0]),
        json!({"address": "/udpReplyPort", "status": "denied"})
    );
    assert_eq!(osc.stats().denied, 2);
}

#[test]
fn a_denied_write_changes_nothing_and_an_allowed_one_becomes_a_command() {
    let show = Show::with_access(table(OscRights::NONE));
    let mut osc = quiet_osc();
    send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/connect", vec![s(VIEW_ONLY)]),
    );
    let notes = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/1/notes", vec![s("x")]),
    );
    assert!(matches!(
        notes.inputs.as_slice(),
        [OscInput::Command(c)] if matches!(**c, Command::SetCueProperty { property: CueProperty::Notes { .. }, .. })
    ));
    let name = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/1/name", vec![s("x")]),
    );
    assert!(name.inputs.is_empty() && was_denied(&name));
    // Edit alone cannot control, Control alone cannot edit.
    let mut osc = quiet_osc();
    send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/connect", vec![s(VIEW_EDIT)]),
    );
    assert_eq!(
        send(&mut osc, &show, udp(), T0, &msg("/select/1", vec![]))
            .inputs
            .len(),
        1
    );
    assert!(was_denied(&send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/playhead/1", vec![])
    )));
    let mut osc = quiet_osc();
    send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/connect", vec![s(VIEW_CONTROL)]),
    );
    assert_eq!(
        send(&mut osc, &show, udp(), T0, &msg("/playhead/1", vec![]))
            .inputs
            .len(),
        1
    );
    assert!(was_denied(&send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/select/1", vec![])
    )));
}

#[test]
fn a_correct_passcode_does_not_reset_the_count_of_wrong_ones() {
    // 4 wrong, 1 right, repeated: the 5th wrong in total locks the address out.
    let show = Show::with_access(table(OscRights::NONE));
    let mut osc = quiet_osc();
    for _ in 0..4 {
        assert_eq!(
            connect_status(&mut osc, &show, udp(), T0, "0000"),
            "badpass"
        );
    }
    assert_eq!(connect_status(&mut osc, &show, udp(), T0, VIEW_ONLY), "ok");
    assert_eq!(
        connect_status(&mut osc, &show, udp(), T0, "0000"),
        "badpass"
    );
    // That was the fifth: the address is locked out, the right passcode included.
    assert_eq!(connect_status(&mut osc, &show, udp(), T0, "0000"), "denied");
    assert_eq!(
        connect_status(&mut osc, &show, udp(), T0, EVERYTHING),
        "denied"
    );
}

#[test]
fn ending_sessions_keeps_the_known_addresses_and_a_reset_forgets_them() {
    let show = Show::with_access(table(OscRights::NONE));
    let mut osc = quiet_osc();
    connect_status(&mut osc, &show, udp(), T0, EVERYTHING);
    assert_eq!(osc.known_ips(), 1);
    osc.end_sessions();
    assert!(!osc.is_connected(udp()));
    assert_eq!(osc.known_ips(), 1);
    osc.reset_sessions();
    assert_eq!(osc.known_ips(), 0);
}

#[test]
fn a_new_workspaces_passcode_never_starts_with_zero() {
    for seed in [0, 7, 999, 8999, 9000, 9999, 10_000, u32::MAX] {
        let access = OscAccess::new_workspace(seed);
        let code = &access.passcodes[0].passcode;
        assert_eq!(code.len(), 4, "{seed}");
        assert!(!code.starts_with('0') && code.bytes().all(|b| b.is_ascii_digit()));
    }
}

#[test]
fn a_peer_connected_with_a_no_rights_row_can_do_nothing() {
    let show = Show::with_access(OscAccess {
        no_passcode: OscRights::ALL,
        passcodes: vec![OscPasscode {
            passcode: "0".into(),
            rights: OscRights::NONE,
        }],
    });
    for peer in [udp(), tcp_peer(1)] {
        let mut osc = quiet_osc();
        let out = send(&mut osc, &show, peer, T0, &msg("/connect", vec![s("0")]));
        assert_eq!(reply_json(&out.replies[0])["data"], "ok:");
        for (m, _) in classified() {
            if m.addr == "/udpReplyPort" && matches!(peer, Peer::Tcp { .. }) {
                continue;
            }
            assert!(!allowed(&mut osc, &show, peer, &m), "{}", m.addr);
        }
        assert!(!allowed(
            &mut osc,
            &show,
            peer,
            &msg("/cue/zz*/name", vec![])
        ));
        assert!(!osc.may_receive_updates(SINGLE_DOC, peer, show.access()));
    }
}

#[test]
fn a_known_address_gets_past_the_global_budget_but_never_past_its_own_lockout() {
    let show = Show::with_access(table(OscRights::NONE));
    let mut osc = quiet_osc();
    let operator = tcp_peer(1);
    // The operator's address connected once, so it is known.
    assert_eq!(
        connect_status(&mut osc, &show, operator, T0, VIEW_ONLY),
        "ok"
    );
    osc.disconnect(operator);
    // Someone on that address guesses wrong until it is locked out.
    let other = Peer::Udp(operator.ip());
    for _ in 0..MAX_BAD_PASSCODES {
        assert_eq!(
            connect_status(&mut osc, &show, other, T0, "0000"),
            "badpass"
        );
    }
    // The right passcode is now refused, and wrong guesses keep counting (and are `denied`).
    assert_eq!(
        connect_status(&mut osc, &show, other, T0, EVERYTHING),
        "denied"
    );
    let mid = T0 + Duration::from_secs(20);
    for _ in 0..MAX_BAD_PASSCODES {
        assert_eq!(
            connect_status(&mut osc, &show, other, mid, "0000"),
            "denied"
        );
    }
    // The second round extended the lockout past the first one's end (T0 + 30 s).
    let later = T0 + Duration::from_secs(40);
    assert_eq!(
        connect_status(&mut osc, &show, other, later, EVERYTHING),
        "denied"
    );
    let after = T0 + Duration::from_secs(51);
    // After the lockout the right passcode connects.
    assert_eq!(
        connect_status(&mut osc, &show, other, after, EVERYTHING),
        "ok"
    );
}

#[test]
fn forged_subscribers_without_view_cannot_crowd_out_a_console() {
    let show = Show::with_access(table(OscRights::NONE));
    let mut osc = quiet_osc();
    // A console with rights, and a no-passcode subscriber that holds a session.
    connect_status(&mut osc, &show, udp(), T0, VIEW_ONLY);
    let on = msg("/updates", vec![OscType::Int(1)]);
    for n in 0..2000u32 {
        let forged = Peer::Udp(IpAddr::V4(Ipv4Addr::new(10, (n >> 8) as u8, n as u8, 9)));
        send(
            &mut osc,
            &show,
            forged,
            T0 + Duration::from_millis(n.into()),
            &on,
        );
    }
    assert!(osc.is_connected(udp()));
    assert!(osc.update_subscribers(T0 + Duration::from_secs(3)).len() <= 65);
    // And a new console still gets a slot and connects.
    let newcomer = Peer::Udp(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 7)));
    assert_eq!(
        connect_status(
            &mut osc,
            &show,
            newcomer,
            T0 + Duration::from_secs(3),
            EVERYTHING
        ),
        "ok"
    );
    assert!(osc.is_connected(newcomer));
    // Where strangers may view, subscribers are ordinary and are not capped.
    let open = Show::with_access(table(rights(true, false, false)));
    let mut osc = quiet_osc();
    for n in 0..200u32 {
        let peer = Peer::Udp(IpAddr::V4(Ipv4Addr::new(10, 0, 0, n as u8 + 1)));
        send(&mut osc, &open, peer, T0, &on);
    }
    assert_eq!(osc.update_subscribers(T0).len(), 200);
}

#[test]
fn a_right_set_without_view_grants_nothing() {
    // A table that broke the rule (load repairs it; the check does not rely on that).
    let show = Show::with_access(OscAccess {
        no_passcode: OscRights::NONE,
        passcodes: vec![OscPasscode {
            passcode: "9".into(),
            rights: rights(false, true, true),
        }],
    });
    let mut osc = quiet_osc();
    send(&mut osc, &show, udp(), T0, &msg("/connect", vec![s("9")]));
    for (m, _) in classified() {
        assert!(!allowed(&mut osc, &show, udp(), &m), "{}", m.addr);
    }
}

#[test]
fn connect_replies_with_the_rights_of_the_passcode_given() {
    let show = Show::with_access(table(OscRights::NONE));
    for (passcode, expected) in [
        (VIEW_ONLY, "ok:view"),
        (VIEW_EDIT, "ok:view|edit"),
        (VIEW_CONTROL, "ok:view|control"),
        (EVERYTHING, "ok:view|edit|control"),
    ] {
        let mut osc = quiet_osc();
        let out = send(
            &mut osc,
            &show,
            udp(),
            T0,
            &msg("/connect", vec![s(passcode)]),
        );
        let reply = reply_json(&out.replies[0]);
        assert_eq!(reply["status"], "ok");
        assert_eq!(reply["data"], expected);
        // A number never matches, whatever its digits.
        let out = send(
            &mut osc,
            &show,
            tcp_peer(1),
            T0,
            &msg("/connect", vec![OscType::Int(passcode.parse().unwrap())]),
        );
        assert_eq!(reply_json(&out.replies[0])["data"], "badpass");
    }
}

#[test]
fn connect_with_no_argument_connects_with_the_no_passcode_rights() {
    for (none, expected) in [
        (OscRights::NONE, "ok:"),
        (rights(true, false, false), "ok:view"),
        (rights(true, true, false), "ok:view|edit"),
        (OscRights::ALL, "ok:view|edit|control"),
    ] {
        let show = Show::with_access(table(none));
        let mut osc = quiet_osc();
        let out = send(&mut osc, &show, udp(), T0, &msg("/connect", vec![]));
        let reply = reply_json(&out.replies[0]);
        assert_eq!(
            (reply["status"].as_str(), reply["data"].as_str()),
            (Some("ok"), Some(expected))
        );
        // Nothing is stored: these are the rights the peer had before.
        assert!(!osc.is_connected(udp()));
        // Connecting gave nothing the peer did not have before.
        for (m, needed) in classified() {
            assert_eq!(
                allowed(&mut osc, &show, udp(), &m),
                none.allows(needed),
                "{}",
                m.addr
            );
        }
    }
}

#[test]
fn connecting_without_a_passcode_proves_nothing() {
    let show = Show::with_access(table(OscRights::NONE));
    let mut osc = quiet_osc();
    // Not a known address, so it does not pass the lockouts for a later wrong guess's sake...
    send(&mut osc, &show, udp(), T0, &msg("/connect", vec![]));
    assert_eq!(osc.known_ips(), 0);
    assert!(!osc.is_connected(udp()));
    // ...and it does not clear failures: 5 wrong guesses lock the address out all the same.
    for _ in 0..MAX_BAD_PASSCODES - 1 {
        connect_status(&mut osc, &show, udp(), T0, "x");
    }
    send(&mut osc, &show, udp(), T0, &msg("/connect", vec![]));
    let same_ip = |conn| Peer::Tcp {
        conn,
        ip: udp().ip(),
    };
    connect_status(&mut osc, &show, same_ip(1), T0, "x");
    assert_eq!(
        connect_status(&mut osc, &show, same_ip(2), T0, EVERYTHING),
        "denied"
    );
    // Many no-argument connects are no failures.
    let mut osc = quiet_osc();
    for _ in 0..3 * MAX_BAD_PASSCODES {
        let out = send(&mut osc, &show, udp(), T0, &msg("/connect", vec![]));
        assert_eq!(reply_json(&out.replies[0])["data"], "ok:");
    }
    assert_eq!(connect_status(&mut osc, &show, udp(), T0, EVERYTHING), "ok");
    assert!(osc.is_connected(udp()));
    assert_eq!(osc.known_ips(), 1);
}

#[test]
fn a_connected_peer_is_not_downgraded_by_a_later_connect_without_a_passcode() {
    let show = Show::with_access(table(OscRights::NONE));
    let mut osc = quiet_osc();
    connect_status(&mut osc, &show, udp(), T0, EVERYTHING);
    // Anyone sharing the address (or forging it) must not be able to cut a console back.
    let out = send(&mut osc, &show, udp(), T0, &msg("/connect", vec![]));
    assert_eq!(reply_json(&out.replies[0])["data"], "ok:view|edit|control");
    assert_eq!(
        connect_status(&mut osc, &show, udp(), T0, "wrong"),
        "badpass"
    );
    assert!(allowed(&mut osc, &show, udp(), &msg("/go", vec![])));
    // A right passcode does change the rights, either way.
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/connect", vec![s(VIEW_ONLY)]),
    );
    assert_eq!(reply_json(&out.replies[0])["data"], "ok:view");
    assert!(!allowed(&mut osc, &show, udp(), &msg("/go", vec![])));
    connect_status(&mut osc, &show, udp(), T0, EVERYTHING);
    assert!(allowed(&mut osc, &show, udp(), &msg("/go", vec![])));
    // And a peer that connected without a passcode can raise itself with one.
    let mut osc = quiet_osc();
    send(&mut osc, &show, udp(), T0, &msg("/connect", vec![]));
    assert!(!allowed(&mut osc, &show, udp(), &msg("/go", vec![])));
    connect_status(&mut osc, &show, udp(), T0, VIEW_CONTROL);
    assert!(allowed(&mut osc, &show, udp(), &msg("/go", vec![])));
}

#[test]
fn a_passcode_the_table_lacks_is_wrong_and_counts_towards_the_lockout() {
    let show = Show::with_access(table(rights(true, false, false)));
    let mut osc = quiet_osc();
    for _ in 0..MAX_BAD_PASSCODES {
        assert_eq!(
            connect_status(&mut osc, &show, udp(), T0, "0000"),
            "badpass"
        );
    }
    assert_eq!(
        connect_status(&mut osc, &show, udp(), T0, EVERYTHING),
        "denied"
    );
    // Rows are told apart exactly: a prefix or a longer text is wrong.
    let mut osc = quiet_osc();
    for wrong in ["111", "11111", "", "1111 "] {
        assert_eq!(
            connect_status(&mut osc, &show, udp(), T0, wrong),
            "badpass",
            "{wrong:?}"
        );
    }
}

#[test]
fn a_table_without_passcodes_takes_any_argument_as_no_passcode() {
    // The migrated table of a show that had none: open, and `/connect "x"` is what it was.
    let show = Show::with_access(OscAccess::default());
    let mut osc = quiet_osc();
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/connect", vec![s("anything")]),
    );
    assert_eq!(reply_json(&out.replies[0])["data"], "ok:view|edit|control");
    // With rights lacking, the same argument gets those and nothing more.
    let show = Show::with_access(OscAccess {
        no_passcode: rights(true, false, false),
        passcodes: vec![],
    });
    let out = send(
        &mut osc,
        &show,
        tcp_peer(1),
        T0,
        &msg("/connect", vec![s("anything")]),
    );
    assert_eq!(reply_json(&out.replies[0])["data"], "ok:view");
    assert!(!allowed(&mut osc, &show, tcp_peer(1), &msg("/go", vec![])));
    // A malformed argument is never a connect without one when there are passcodes.
    let show = Show::with_access(table(OscRights::NONE));
    for args in [
        vec![OscType::Float(1.0)],
        vec![s("1111"), s("x")],
        vec![OscType::Bool(true)],
    ] {
        let out = send(&mut osc, &show, tcp_peer(3), T0, &msg("/connect", args));
        assert_eq!(reply_json(&out.replies[0])["data"], "badpass");
    }
}

#[test]
fn a_peer_that_may_not_read_is_held_to_small_frames_and_the_strict_budget() {
    // View decides whether a peer "may ask": the SLIP frame limit and the reply budget follow it.
    use openlab_engine::osc::MAX_UNAUTH_FRAME_BYTES;
    let show = Show::with_access(table(OscRights::NONE));
    let mut osc = quiet_osc();
    let mut decoder = SlipDecoder::new(MAX_FRAME_BYTES);
    let big = slip_encode(&bytes(&msg(
        "/cue/1/notes",
        vec![s(&"x".repeat(MAX_UNAUTH_FRAME_BYTES))],
    )));
    let out = osc.handle_stream(tcp_peer(1), T0, &mut decoder, &big, &show);
    assert!(out.inputs.is_empty() && out.replies.is_empty());
    assert_eq!(osc.stats().oversize_frames, 1);
    // With View in the No Passcode row the same frame is read (and denied for want of Edit).
    let show = Show::with_access(table(rights(true, false, false)));
    let mut osc = quiet_osc();
    let mut decoder = SlipDecoder::new(MAX_FRAME_BYTES);
    let name = slip_encode(&bytes(&msg(
        "/cue/1/name",
        vec![s(&"x".repeat(MAX_UNAUTH_FRAME_BYTES))],
    )));
    let out = osc.handle_stream(tcp_peer(1), T0, &mut decoder, &name, &show);
    assert_eq!(osc.stats().oversize_frames, 0);
    assert!(was_denied(&out));
}

#[test]
fn updates_work_at_any_access_level_but_only_viewers_may_receive_them() {
    let show = Show::with_access(table(OscRights::NONE));
    let mut osc = quiet_osc();
    let on = msg("/updates", vec![OscType::Int(1)]);
    // QLab: `/updates` is allowed at any access level, without a reply.
    let out = send(&mut osc, &show, udp(), T0, &on);
    assert!(out.replies.is_empty());
    assert_eq!(osc.update_subscribers(T0), vec![udp()]);
    // ... but what an update carries is cue data: no View, no updates.
    assert!(!osc.may_receive_updates(SINGLE_DOC, udp(), show.access()));
    connect_status(&mut osc, &show, udp(), T0, VIEW_ONLY);
    assert!(osc.may_receive_updates(SINGLE_DOC, udp(), show.access()));
    // A No Passcode peer with View needs no connect.
    let open = Show::with_access(table(rights(true, false, false)));
    let osc = quiet_osc();
    assert!(osc.may_receive_updates(SINGLE_DOC, tcp_peer(5), open.access()));
    // The right is judged against the table as it is now.
    assert!(!osc.may_receive_updates(SINGLE_DOC, tcp_peer(5), show.access()));
}

#[test]
fn a_connected_peer_cannot_search_the_table_for_more_rights() {
    // The reviewer's attack: connect with the weakest row, then guess every passcode.
    let show = Show::with_access(table(OscRights::NONE));
    let mut osc = quiet_osc();
    connect_status(&mut osc, &show, udp(), T0, VIEW_ONLY);
    let mut reached_control = false;
    for guess in 0..=9999u32 {
        let code = format!("{guess:04}");
        if connect_status(&mut osc, &show, udp(), T0, &code) == "ok"
            && allowed(&mut osc, &show, udp(), &msg("/go", vec![]))
        {
            reached_control = true;
            break;
        }
    }
    assert!(!reached_control, "guessing found a row with Control");
    // The lockout also holds against the one right guess.
    assert_eq!(
        connect_status(&mut osc, &show, udp(), T0, EVERYTHING),
        "denied"
    );
    assert!(!allowed(&mut osc, &show, udp(), &msg("/go", vec![])));
    // It is still connected, with its own rights.
    assert!(osc.is_connected(udp()));
}

/// Every address OSC answers has its own row in the user's OSC reference (a table row whose first
/// cell is the address): the one-word addresses and cue verbs from the tables the parser reads,
/// and the rows for each longer shape it answers. A shape the parser gains without rows here
/// fails too.
#[test]
fn every_address_osc_answers_is_in_the_user_reference() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/osc.md");
    let doc = std::fs::read_to_string(&path).unwrap();
    let rows: Vec<&str> = doc
        .lines()
        .filter_map(|line| line.strip_prefix("| `"))
        .filter_map(|cell| cell.split_once("` |").map(|(address, _)| address))
        .collect();
    // The rows each shape of more than one part needs, and an address of that shape.
    let shape_rows: &[((&str, usize), &[&str], &str)] = &[
        (
            ("playhead", 2),
            &[
                "/playhead/next",
                "/playhead/previous",
                "/playhead/nextSequence",
                "/playhead/previousSequence",
                "/playhead/none",
                "/playhead/active",
                "/playhead/selected",
                "/playhead/{number}",
            ],
            "/playhead/next",
        ),
        (("playheadID", 2), &["/playheadID/{id}"], "/playheadID/none"),
        (
            ("playbackPosition", 2),
            &["/playbackPosition/{target}"],
            "/playbackPosition/next",
        ),
        (
            ("playbackPositionID", 2),
            &["/playbackPositionID/{id}"],
            "/playbackPositionID/none",
        ),
        (
            ("currentCueListID", 2),
            &["/currentCueListID/{id}"],
            "/currentCueListID/00000000-0000-0000-0000-000000000001",
        ),
        (("go", 2), &["/go/{number}"], "/go/5"),
        (
            ("select_id", 2),
            &["/select_id/{id}"],
            "/select_id/00000000-0000-0000-0000-000000000001",
        ),
        (
            ("runningCues", 2),
            &["/runningCues/shallow", "/runningCues/uniqueIDs"],
            "/runningCues/shallow",
        ),
        (
            ("runningCues", 3),
            &["/runningCues/uniqueIDs/shallow"],
            "/runningCues/uniqueIDs/shallow",
        ),
        (
            ("runningOrPausedCues", 2),
            &[
                "/runningOrPausedCues/shallow",
                "/runningOrPausedCues/uniqueIDs",
            ],
            "/runningOrPausedCues/shallow",
        ),
        (
            ("runningOrPausedCues", 3),
            &["/runningOrPausedCues/uniqueIDs/shallow"],
            "/runningOrPausedCues/uniqueIDs/shallow",
        ),
        (
            ("selectedCues", 2),
            &["/selectedCues/shallow", "/selectedCues/uniqueIDs"],
            "/selectedCues/shallow",
        ),
        (
            ("selectedCues", 3),
            &["/selectedCues/uniqueIDs/shallow"],
            "/selectedCues/uniqueIDs/shallow",
        ),
        (
            ("cueLists", 2),
            &["/cueLists/shallow", "/cueLists/uniqueIDs"],
            "/cueLists/shallow",
        ),
        (
            ("cueLists", 3),
            &["/cueLists/uniqueIDs/shallow"],
            "/cueLists/uniqueIDs/shallow",
        ),
        (
            ("select", 2),
            &["/select/next", "/select/previous", "/select/{number}"],
            "/select/5",
        ),
        (
            ("cue", 3),
            &[
                "/cue/{number}/...",
                "/cue/selected/...",
                "/cue/playhead/...",
                "/cue/active/...",
                "/cue/{number}/{switch}/toggle",
                "/cue/{number}/{field}/+",
                "/cue/{number}/{field}/-",
                "/cue/{number}/{field}/+/{step}",
                "/cue/{number}/{field}/-/{step}",
                "/cue/{number}/playhead/{target}",
                "/cue/{number}/playheadID/{target}",
            ],
            "/cue/selected/name",
        ),
        (
            ("overrides", 2),
            &[
                "/overrides/midiInputEnabled",
                "/overrides/midiOutputEnabled",
                "/overrides/mscInputEnabled",
                "/overrides/mscOutputEnabled",
                "/overrides/sysexInputEnabled",
                "/overrides/sysexOutputEnabled",
                "/overrides/networkExternalInputEnabled",
                "/overrides/networkLocalInputEnabled",
                "/overrides/networkExternalOutputEnabled",
                "/overrides/networkLocalOutputEnabled",
                "/overrides/timecodeInputEnabled",
                "/overrides/timecodeOutputEnabled",
                "/overrides/toggleMidiInput",
                "/overrides/toggleMidiOutput",
                "/overrides/toggleMscInput",
                "/overrides/toggleMscOutput",
                "/overrides/toggleSysexInput",
                "/overrides/toggleSysexOutput",
                "/overrides/toggleNetworkExternalInput",
                "/overrides/toggleNetworkLocalInput",
                "/overrides/toggleNetworkExternalOutput",
                "/overrides/toggleNetworkLocalOutput",
                "/overrides/toggleTimecodeInput",
                "/overrides/toggleTimecodeOutput",
            ],
            "/overrides/timecodeInputEnabled",
        ),
        (
            ("auditionGo", 2),
            &["/auditionGo/{number}"],
            "/auditionGo/5",
        ),
        (
            ("alwaysAudition", 2),
            &["/alwaysAudition/toggle"],
            "/alwaysAudition/toggle",
        ),
        (
            ("auditionMonitors", 2),
            &["/auditionMonitors/toggle"],
            "/auditionMonitors/toggle",
        ),
        (
            ("listen", 2),
            &[
                "/listen/go",
                "/listen/auditionGo",
                "/listen/playhead",
                "/listen/pauseAll",
                "/listen/resumeAll",
                "/listen/panicAll",
                "/listen/stopAll",
                "/listen/hardStopAll",
                "/listen/resetAll",
            ],
            "/listen/auditionGo",
        ),
        (
            ("listen", 3),
            &[
                "/listen/cue/start",
                "/listen/cue/stop",
                "/listen/{event}/{detail}",
            ],
            "/listen/cue/start",
        ),
        (
            ("listen", 4),
            &["/listen/cue/start/{detail}", "/listen/cue/stop/{detail}"],
            "/listen/cue/stop/type",
        ),
        (("ignore", 2), &["/ignore/{event}"], "/ignore/auditionGo"),
        (
            ("ignore", 3),
            &["/ignore/{event}/{detail}"],
            "/ignore/auditionGo/uniqueID",
        ),
        (
            ("ignore", 4),
            &["/ignore/cue/start/{detail}", "/ignore/cue/stop/{detail}"],
            "/ignore/cue/start/name",
        ),
        (
            ("move", 2),
            &["/move/{id}"],
            "/move/00000000-0000-0000-0000-000000000001",
        ),
        (
            ("delete", 2),
            &["/delete/{number}", "/delete/selected", "/delete/active"],
            "/delete/5",
        ),
        (
            ("delete_id", 2),
            &["/delete_id/{id}"],
            "/delete_id/00000000-0000-0000-0000-000000000001",
        ),
        (
            ("cue_id", 3),
            &["/cue_id/{id}/..."],
            "/cue_id/00000000-0000-0000-0000-000000000001/name",
        ),
    ];
    let mut shapes: Vec<(&str, usize)> = shape_rows.iter().map(|(shape, _, _)| *shape).collect();
    shapes.sort_unstable();
    let mut answered = SHAPES.to_vec();
    answered.sort_unstable();
    assert_eq!(
        shapes, answered,
        "a shape the parser answers has no rows here"
    );
    let mut wanted: Vec<String> = WORDS.iter().map(|(word, _)| format!("/{word}")).collect();
    wanted.extend(
        CUE_VERBS
            .iter()
            .map(|v| format!("/cue/{{number}}/{}", v.name())),
    );
    wanted.push("/workspace/{id}/connect".to_owned());
    for (_, needed, example) in shape_rows {
        wanted.extend(needed.iter().map(|row| (*row).to_owned()));
        let parsed = parse_address(example).unwrap();
        assert!(
            !matches!(parsed.address, Address::Other(_) | Address::Pattern(_)),
            "{example}"
        );
    }
    let missing: Vec<&String> = wanted
        .iter()
        .filter(|a| !rows.contains(&a.as_str()))
        .collect();
    assert!(missing.is_empty(), "no row in docs/osc.md for: {missing:?}");
    // Each one-word address and verb is answered: parsed, not unknown.
    for address in WORDS
        .iter()
        .map(|(word, _)| format!("/{word}"))
        .chain(CUE_VERBS.iter().map(|v| format!("/cue/1/{}", v.name())))
    {
        let parsed = parse_address(&address).unwrap();
        assert!(
            !matches!(parsed.address, Address::Other(_) | Address::Pattern(_)),
            "{address}"
        );
    }
    // Longer addresses outside the shapes are not answered.
    for address in ["/playhead/1/x", "/cue/1", "/cue_id/x", "/foo/bar"] {
        let parsed = parse_address(address).unwrap();
        assert!(matches!(parsed.address, Address::Other(_)), "{address}");
    }
}

// ---- live fade preview (#938)

fn preview_request(on: bool) -> OscInput {
    OscInput::Request(Request::SetLiveFadePreview { on })
}

#[test]
fn the_toggle_address_flips_live_fade_preview_and_a_flag_sets_it() {
    let mut show = Show::open();
    let mut osc = quiet_osc();
    // Off, no argument: on.
    assert_eq!(
        one_input(&mut osc, &show, "/toggleLiveFadePreview", vec![]),
        preview_request(true)
    );
    assert_eq!(
        one_input(&mut osc, &show, "/liveFadePreview", vec![OscType::Int(1)]),
        preview_request(true)
    );
    show.preview = true;
    // On, no argument: off; argument 0: off; argument 1: stays on and sends nothing.
    assert_eq!(
        one_input(&mut osc, &show, "/toggleLiveFadePreview", vec![]),
        preview_request(false)
    );
    for (addr, arg) in [
        ("/liveFadePreview", OscType::Int(0)),
        ("/toggleLiveFadePreview", OscType::Bool(false)),
    ] {
        assert_eq!(
            one_input(&mut osc, &show, addr, vec![arg]),
            preview_request(false)
        );
    }
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/liveFadePreview", vec![OscType::Int(1)]),
    );
    assert!(out.inputs.is_empty() && out.replies.is_empty(), "{out:?}");
}

#[test]
fn a_read_of_live_fade_preview_replies_with_the_state_and_changes_nothing() {
    let mut show = Show::open();
    let mut osc = quiet_osc();
    for on in [false, true] {
        show.preview = on;
        let out = send(&mut osc, &show, udp(), T0, &msg("/liveFadePreview", vec![]));
        assert!(out.inputs.is_empty(), "{out:?}");
        assert_eq!(
            reply_json(&out.replies[0]),
            json!({
                "address": "/workspace/00000000-0000-0000-0000-0000000000AB/liveFadePreview",
                "status": "ok",
                "data": on,
                "workspace_id": "00000000-0000-0000-0000-0000000000AB",
            })
        );
    }
}

#[test]
fn live_fade_preview_with_a_bad_argument_is_an_error_and_sends_nothing() {
    let show = Show::open();
    let mut osc = quiet_osc();
    for args in [
        vec![s("on")],
        vec![OscType::Int(1), OscType::Int(0)],
        vec![OscType::Float(0.5)],
    ] {
        for addr in ["/liveFadePreview", "/toggleLiveFadePreview"] {
            let out = send(&mut osc, &show, udp(), T0, &msg(addr, args.clone()));
            assert!(out.inputs.is_empty(), "{addr} {args:?}: {out:?}");
            assert_eq!(reply_json(&out.replies[0])["status"], "error");
        }
    }
}

#[test]
fn setting_live_fade_preview_needs_control_and_a_read_needs_view() {
    let show = Show::with_access(table(OscRights::NONE));
    for (code, may_set) in [
        (VIEW_ONLY, false),
        (VIEW_EDIT, false),
        (VIEW_CONTROL, true),
        (EVERYTHING, true),
    ] {
        for addr in ["/liveFadePreview", "/toggleLiveFadePreview"] {
            let mut osc = quiet_osc();
            connect_status(&mut osc, &show, udp(), T0, code);
            let args = if addr == "/liveFadePreview" {
                vec![OscType::Int(1)]
            } else {
                vec![]
            };
            let out = send(&mut osc, &show, udp(), T0, &msg(addr, args));
            assert_eq!(!was_denied(&out), may_set, "{code} {addr}");
            assert_eq!(out.inputs.len(), usize::from(may_set), "{code} {addr}");
        }
        // Every passcode here has View: a read is answered.
        let mut osc = quiet_osc();
        connect_status(&mut osc, &show, udp(), T0, code);
        let out = send(&mut osc, &show, udp(), T0, &msg("/liveFadePreview", vec![]));
        assert_eq!(reply_json(&out.replies[0])["status"], "ok");
    }
    // No passcode and no rights: both are refused and nothing is sent.
    let mut osc = quiet_osc();
    for (addr, args) in [
        ("/liveFadePreview", vec![]),
        ("/liveFadePreview", vec![OscType::Int(1)]),
        ("/toggleLiveFadePreview", vec![]),
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, args));
        assert!(was_denied(&out) && out.inputs.is_empty(), "{addr}");
    }
}

// ---- auditions (PB-09; QLab 5's OSC dictionary)

/// Each audition address sends what its show address does, on the audition outputs; a GO of one cue
/// takes the playhead to it, unless none can rest there. The show addresses stay in the show,
/// always audition or not.
#[test]
fn the_audition_addresses_audition_and_the_show_addresses_never_do() {
    let mut show = Show::open();
    show.playheads.insert(LIST, CUE_1);
    let mut osc = quiet_osc();
    let go = |list, audition| transport(TransportAction::Go { list, audition });
    let go_from = |list, cue, audition| {
        transport(TransportAction::GoFrom {
            list,
            cue,
            audition,
        })
    };
    let start = |cue, audition| transport(TransportAction::Start { cue, audition });
    let preview = |cue, audition| transport(TransportAction::Preview { cue, audition });
    for auditions in [false, true] {
        show.auditions = auditions;
        for (addr, args, expected) in [
            ("/auditionGo", vec![], go(LIST, true)),
            // As `/go`, which takes no notice of an argument that is no string.
            ("/auditionGo", vec![OscType::Int(20)], go(LIST, true)),
            ("/auditionGo", vec![s("20")], go_from(LIST_B, CUE_20, true)),
            ("/auditionGo/20", vec![], go_from(LIST_B, CUE_20, true)),
            ("/auditionGo", vec![s("Second")], go(LIST_B, true)),
            ("/auditionGo/Second", vec![], go(LIST_B, true)),
            ("/cue/1/auditionGo", vec![], go_from(LIST, CUE_1, true)),
            ("/cue/11/auditionGo", vec![], start(CHILD, true)),
            ("/cue/Second/auditionGo", vec![], go(LIST_B, true)),
            ("/cue/1/auditionPreview", vec![], preview(CUE_1, true)),
            (
                "/cue/selected/auditionPreview",
                vec![],
                preview(CUE_1, true),
            ),
            ("/go", vec![], go(LIST, false)),
            ("/go", vec![s("20")], go_from(LIST_B, CUE_20, false)),
            ("/cue/1/start", vec![], start(CUE_1, false)),
            ("/cue/1/preview", vec![], preview(CUE_1, false)),
        ] {
            assert_eq!(one_input(&mut osc, &show, addr, args), expected, "{addr}");
        }
    }
    // No such cue or list, one in a group for a GO of the workspace, an argument to a cue's.
    for (addr, args) in [
        ("/auditionGo", vec![s("99")]),
        ("/auditionGo/99", vec![]),
        ("/auditionGo/11", vec![]),
        ("/cue/99/auditionGo", vec![]),
        ("/cue/1/auditionGo", vec![OscType::Int(1)]),
        ("/cue/1/auditionPreview", vec![OscType::Int(1)]),
        ("/cue/Second/auditionPreview", vec![]),
        ("/cue/1/isAuditioning", vec![OscType::Int(1)]),
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, args));
        assert!(out.inputs.is_empty(), "{addr}: {out:?}");
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{addr}");
    }
}

/// The two switches: read with no argument, set with a flag, flipped with `toggle`. A set is sent
/// whatever the copy says, so on and off sent in one breath end off.
#[test]
fn always_audition_and_the_audition_windows_are_read_set_and_flipped() {
    let mut show = Show::open();
    let mut osc = quiet_osc();
    let always = |on| OscInput::Request(Request::SetAlwaysAudition { on });
    // Shown: those of every stage.
    let windows = |open| OscInput::Request(Request::SetAuditionWindows { open, every: open });
    for now in [false, true] {
        (show.auditions, show.windows) = (now, Some(now));
        for (addr, input) in [
            ("/alwaysAudition", &always as &dyn Fn(bool) -> OscInput),
            ("/auditionMonitors", &windows),
        ] {
            let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
            assert!(out.inputs.is_empty(), "{out:?}");
            assert_eq!(reply_json(&out.replies[0])["data"], now, "{addr}");
            for (arg, on) in [
                (OscType::Int(0), false),
                (OscType::Int(1), true),
                (OscType::Bool(true), true),
                (s("toggle"), !now),
            ] {
                let sent = one_input(&mut osc, &show, addr, vec![arg.clone()]);
                assert_eq!(sent, input(on), "{addr} {arg:?}, {now} before");
            }
            let flip = one_input(&mut osc, &show, &format!("{addr}/toggle"), vec![]);
            assert_eq!(flip, input(!now), "{addr}/toggle");
            for (addr, args) in [
                (addr.to_owned(), vec![OscType::Float(0.5)]),
                (addr.to_owned(), vec![OscType::Int(1), OscType::Int(1)]),
                (format!("{addr}/toggle"), vec![OscType::Int(1)]),
            ] {
                let out = send(&mut osc, &show, udp(), T0, &msg(&addr, args));
                assert!(out.inputs.is_empty(), "{addr}: {out:?}");
                assert_eq!(reply_json(&out.replies[0])["status"], "error", "{addr}");
            }
        }
        let flip = one_input(&mut osc, &show, "/toggleAuditionMonitors", vec![]);
        assert_eq!(flip, windows(!now));
    }
}

/// What QLab 5 does and openLab cannot is refused with the reason, and does nothing.
#[test]
fn an_audition_address_openlab_cannot_carry_out_says_why() {
    let mut show = Show::open();
    show.windows = None;
    let mut osc = quiet_osc();
    for (addr, args) in [
        ("/auditionMonitors", vec![OscType::Int(1)]),
        ("/auditionMonitors/toggle", vec![]),
        ("/toggleAuditionMonitors", vec![]),
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, args));
        assert!(out.inputs.is_empty(), "{addr}: {out:?}");
        let reply = reply_json(&out.replies[0]);
        assert_eq!(reply["status"], "error", "{addr}");
        assert!(
            reply["warning"].as_str().is_some_and(|w| w.len() > 20),
            "{addr}: {reply}"
        );
    }
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/auditionMonitors", vec![]),
    );
    assert_eq!(reply_json(&out.replies[0])["data"], false);
}

/// Asking to be told of events is answered only when it fails, and does nothing to the show.
#[test]
fn listen_and_ignore_take_the_addresses_of_events_and_nothing_else() {
    let show = Show::open();
    let mut osc = quiet_osc();
    let listening = |osc: &Osc| osc.listeners(T0).count();
    for (addr, listens) in [
        ("/listen", 1),
        ("/ignore/go", 1),
        ("/ignore", 0),
        ("/listen/cue/start/number", 1),
        ("/ignore/cue/start/name", 1),
        ("/ignore/cue/start", 0),
        ("/listen/panicAll", 1),
        ("/ignore/panicAll", 0),
        // What nobody listened to.
        ("/ignore/playhead", 0),
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
        assert!(out.inputs.is_empty() && out.replies.is_empty(), "{addr}");
        assert_eq!(listening(&osc), listens, "{addr}");
    }
    for (addr, args) in [
        ("/listen", vec![OscType::Int(1)]),
        ("/listen/stop", vec![]),
        ("/listen/go/colour", vec![]),
        ("/listen/panicAll/number", vec![]),
        ("/ignore/cue", vec![]),
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, args));
        assert!(out.inputs.is_empty(), "{addr}: {out:?}");
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{addr}");
        assert_eq!(listening(&osc), 0, "{addr}");
    }
}

/// A remote that is switched off is forgotten after a minute over UDP, and with its connection over TCP.
#[test]
fn a_listener_that_is_gone_is_forgotten() {
    let show = Show::open();
    let mut osc = quiet_osc();
    for peer in [udp(), tcp_peer(7)] {
        send(&mut osc, &show, peer, T0, &msg("/listen", vec![]));
    }
    let left = |osc: &Osc, at| osc.listeners(at).collect::<Vec<Peer>>();
    let last = UDP_IDLE - Duration::from_millis(1);
    assert_eq!(left(&osc, T0 + last).len(), 2);
    // Anything it sends keeps it.
    send(&mut osc, &show, udp(), T0 + last, &msg("/version", vec![]));
    assert_eq!(left(&osc, T0 + UDP_IDLE).len(), 2);
    assert_eq!(left(&osc, T0 + last + UDP_IDLE), [tcp_peer(7)]);
    osc.disconnect(tcp_peer(7));
    assert!(left(&osc, T0 + last + UDP_IDLE).is_empty());
}

/// A burst of starts is cut before it takes what a GO needs, and each second gives some back.
#[test]
fn a_listener_is_sent_so_many_messages_and_the_last_are_for_a_go() {
    let mut pace = Pace::full(T0, EVENT_BURST);
    let starts = (0..EVENT_BURST).take_while(|_| pace.take(5, false)).count();
    assert_eq!(starts as u64 * 5, EVENT_BURST - EVENT_RESERVE);
    let gos = (0..EVENT_BURST).take_while(|_| pace.take(5, true)).count();
    assert_eq!(gos as u64 * 5, EVENT_RESERVE);
    // Asked again and again, the parts of a message add up.
    let mut now = T0;
    for _ in 0..1000 {
        now += Duration::from_millis(1);
        pace.refill(now, EVENT_BURST, EVENTS_PER_SEC);
    }
    assert!(!pace.take(EVENTS_PER_SEC + 1, true));
    assert!(pace.take(EVENTS_PER_SEC, true));
    pace.refill(now + Duration::from_secs(3600), EVENT_BURST, EVENTS_PER_SEC);
    assert!(
        !pace.take(EVENT_BURST + 1, true),
        "never more than the burst"
    );
}

/// The rights of QLab 5's table: Control auditions, Edit turns always audition on and off and flips
/// the windows, Edit or Control shows and hides them, View reads.
#[test]
fn the_audition_addresses_need_the_rights_qlab_gives_them() {
    let show = Show::with_access(table(OscRights::NONE));
    let one = || vec![OscType::Int(1)];
    for (addr, args, view, edit, control) in [
        ("/auditionGo", vec![], false, false, true),
        ("/auditionGo/1", vec![], false, false, true),
        ("/cue/1/auditionGo", vec![], false, false, true),
        ("/cue/1/auditionPreview", vec![], false, false, true),
        ("/alwaysAudition", vec![], true, true, true),
        ("/alwaysAudition", one(), false, true, false),
        ("/alwaysAudition/toggle", vec![], false, true, false),
        ("/auditionMonitors", vec![], true, true, true),
        ("/auditionMonitors", one(), false, true, true),
        ("/auditionMonitors/toggle", vec![], false, true, true),
        ("/toggleAuditionMonitors", vec![], false, true, false),
        ("/cue/1/isAuditioning", vec![], true, true, true),
        ("/cue/10/isChildAuditioning", vec![], true, true, true),
        ("/listen/auditionGo", vec![], true, true, true),
    ] {
        for (code, may) in [
            (VIEW_ONLY, view),
            (VIEW_EDIT, edit),
            (VIEW_CONTROL, control),
            (EVERYTHING, true),
        ] {
            let mut osc = quiet_osc();
            connect_status(&mut osc, &show, udp(), T0, code);
            let m = msg(addr, args.clone());
            assert_eq!(allowed(&mut osc, &show, udp(), &m), may, "{code} {addr}");
        }
        let out = send(&mut quiet_osc(), &show, udp(), T0, &msg(addr, args));
        assert!(was_denied(&out) && out.inputs.is_empty(), "{addr}");
    }
}

// ---- custom addresses for workspace actions (Workspace Settings, Controls, OSC)

/// The dictionary address each action runs as, with no arguments (the sequence actions have
/// none: `a_custom_sequence_address_moves_the_playhead_one_cue_sequence`).
const DICTIONARY_OF: [(OscControlAction, &str); 11] = [
    (OscControlAction::Go, "/go"),
    (OscControlAction::PreviewSelected, "/cue/selected/preview"),
    (OscControlAction::LoadSelected, "/cue/selected/load"),
    (OscControlAction::PanicSelected, "/cue/selected/panic"),
    (OscControlAction::PauseResumeSelected, "/cue/selected/pause"),
    (OscControlAction::PlayheadPrevious, "/playhead/previous"),
    (OscControlAction::PlayheadNext, "/playhead/next"),
    (OscControlAction::PanicAll, "/panic"),
    (OscControlAction::PauseAll, "/pause"),
    (OscControlAction::ResumeAll, "/resume"),
    (OscControlAction::ResetAll, "/reset"),
];

/// A show whose playhead is on cue 1 and where every action has the address `/my/{n}`.
fn show_with_controls() -> Show {
    let mut show = Show::open();
    show.playheads.insert(LIST, CUE_1);
    for (n, action) in OscControlAction::ALL.into_iter().enumerate() {
        *show.controls.slot_mut(action) = Some(format!("/my/{n}"));
    }
    show
}

/// Flow "an empty GO field: /my/go fires GO exactly as /go does": every custom address makes the
/// same inputs and replies as its dictionary address, whatever arguments it carries.
#[test]
fn a_custom_address_runs_its_action_as_the_dictionary_address_does() {
    let mut show = show_with_controls();
    show.running.push(CUE_1);
    for (action, dictionary) in DICTIONARY_OF {
        let n = OscControlAction::ALL
            .iter()
            .position(|a| *a == action)
            .unwrap();
        let mut osc = quiet_osc();
        let builtin = send(&mut osc, &show, udp(), T0, &msg(dictionary, vec![]));
        let custom = send(
            &mut osc,
            &show,
            udp(),
            T0,
            &msg(&format!("/my/{n}"), vec![OscType::Int(5), s("x")]),
        );
        assert_eq!(custom.inputs, builtin.inputs, "{action:?}");
        assert!(!custom.inputs.is_empty(), "{action:?}");
        assert_eq!(custom.replies.len(), builtin.replies.len(), "{action:?}");
    }
}

/// An audition row's address asks for GO's or Preview's audition and nothing in the show, answered
/// as those are; the peer needs the right `/go` needs, and without it nothing is asked for.
#[test]
fn a_custom_audition_address_auditions_with_the_right_go_needs() {
    let mut show = show_with_controls();
    let audition = true;
    let rows = [
        (
            OscControlAction::AuditionGo,
            "/go",
            TransportAction::Go {
                list: LIST,
                audition,
            },
        ),
        (
            OscControlAction::AuditionPreview,
            "/cue/selected/preview",
            TransportAction::Preview {
                cue: CUE_1,
                audition,
            },
        ),
    ];
    for allowed in [true, false] {
        show.access.no_passcode = OscRights {
            view: true,
            edit: true,
            control: allowed,
        };
        for (action, dictionary, expected) in &rows {
            let address = show.controls.get(*action).unwrap().to_owned();
            let args = vec![OscType::Int(5), s("x")];
            let out = send(&mut quiet_osc(), &show, udp(), T0, &msg(&address, args));
            let built_in = send(&mut quiet_osc(), &show, udp(), T0, &msg(dictionary, vec![]));
            assert_eq!(out.replies.len(), built_in.replies.len(), "{action:?}");
            assert_eq!(built_in.inputs.is_empty(), !allowed, "{action:?}");
            let expected = transport(expected.clone());
            let asked = if allowed { vec![expected] } else { vec![] };
            assert_eq!(out.inputs, asked, "{action:?}");
        }
    }
}

/// Playhead Previous Sequence and Playhead Next Sequence by custom address move the active
/// list's playhead one cue sequence, as MSC SEQUENCE- and + do.
#[test]
fn a_custom_sequence_address_moves_the_playhead_one_cue_sequence() {
    let show = show_with_controls();
    for (action, expected) in [
        (
            OscControlAction::PlayheadNextSequence,
            TransportAction::PlayheadNextSequence { list: LIST },
        ),
        (
            OscControlAction::PlayheadPreviousSequence,
            TransportAction::PlayheadPreviousSequence { list: LIST },
        ),
    ] {
        let address = show.controls.get(action).unwrap().to_owned();
        let out = send(&mut quiet_osc(), &show, udp(), T0, &msg(&address, vec![]));
        assert_eq!(out.inputs, vec![transport(expected)], "{action:?}");
    }
}

/// Pause or Resume Selected pauses a running cue at the playhead, resumes a paused one, leaves an
/// idle one alone, and with no cue at the playhead answers as `/cue/selected/resume` does.
#[test]
fn pause_or_resume_selected_by_custom_address_follows_the_cue_state() {
    let mut show = show_with_controls();
    let address = show.controls.get(OscControlAction::PauseResumeSelected);
    let address = &address.unwrap().to_owned();
    let input = |show: &Show| {
        let out = send(&mut quiet_osc(), show, udp(), T0, &msg(address, vec![]));
        (out.inputs, out.replies.len())
    };
    show.running = vec![CUE_1];
    assert_eq!(
        input(&show),
        (vec![transport(TransportAction::Pause { cue: CUE_1 })], 0)
    );
    show.running.clear();
    show.paused = vec![CUE_1];
    assert_eq!(
        input(&show),
        (vec![transport(TransportAction::Resume { cue: CUE_1 })], 0)
    );
    show.paused.clear();
    assert_eq!(input(&show), (vec![], 0), "an idle cue is left alone");
    show.playheads.clear();
    let out = send(&mut quiet_osc(), &show, udp(), T0, &msg(address, vec![]));
    let builtin = send(
        &mut quiet_osc(),
        &show,
        udp(),
        T0,
        &msg("/cue/selected/resume", vec![]),
    );
    assert!(out.inputs.is_empty());
    assert_eq!(reply_json(&out.replies[0])["status"], "error");
    assert_eq!(
        reply_json(&out.replies[0])["status"],
        reply_json(&builtin.replies[0])["status"]
    );
}

/// Matching is exact and case-sensitive; the workspace prefix and one trailing slash work as for
/// a dictionary address; an address no action has is still unknown.
#[test]
fn a_custom_address_matches_exactly_with_or_without_the_workspace_prefix() {
    let show = show_with_controls();
    let go = vec![transport(TransportAction::Go {
        list: LIST,
        audition: false,
    })];
    let mut osc = quiet_osc();
    for addr in [
        "/my/0".to_owned(),
        "/my/0/".to_owned(),
        format!("/workspace/{}/my/0", upper(workspace())),
        "/workspace/Hamlet/my/0".to_owned(),
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg(&addr, vec![]));
        assert_eq!(out.inputs, go, "{addr}");
    }
    for addr in ["/My/0", "/my/0/x", "/my", "/my/00"] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
        assert!(out.inputs.is_empty(), "{addr}");
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{addr}");
    }
}

/// Flow "OSC access off or a passcode without control rights: a custom address is refused as a
/// built-in one is (denied); with access back on it works".
#[test]
fn a_custom_address_is_refused_as_its_dictionary_address_is() {
    let mut show = show_with_controls();
    show.access = table(OscRights::NONE);
    for (code, may) in [
        (None, false),
        (Some(VIEW_ONLY), false),
        (Some(VIEW_EDIT), false),
        (Some(VIEW_CONTROL), true),
        (Some(EVERYTHING), true),
    ] {
        let mut osc = quiet_osc();
        if let Some(code) = code {
            connect_status(&mut osc, &show, udp(), T0, code);
        }
        for addr in ["/my/0", "/go"] {
            let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
            assert_eq!(!was_denied(&out), may, "{code:?} {addr}");
            assert_eq!(out.inputs.len(), usize::from(may), "{code:?} {addr}");
        }
    }
    // Control without a passcode: a device that cannot send /connect.
    show.access = table(rights(true, false, true));
    let mut osc = quiet_osc();
    show.enabled = false;
    for addr in ["/my/0", "/go"] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, vec![]));
        assert!(was_denied(&out) && out.inputs.is_empty(), "OSC off: {addr}");
    }
    show.enabled = true;
    let out = send(&mut osc, &show, udp(), T0, &msg("/my/0", vec![]));
    assert_eq!(
        out.inputs,
        vec![transport(TransportAction::Go {
            list: LIST,
            audition: false
        })]
    );
}

/// Flow "Capture: a device sends /btn/7, the field fills, a second message does not change it":
/// a wait takes the next message that reaches the workspace (its address without the prefix),
/// whatever the peer's rights, and the message does nothing else; `/connect` is not taken; a
/// second message is not taken for the same wait, and a new wait takes the next one.
#[test]
fn a_capture_wait_takes_one_message_and_it_does_nothing_else() {
    let mut show = show_with_controls();
    show.access = table(OscRights::NONE);
    show.capture = Some(1);
    let mut osc = quiet_osc();
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/connect", vec![s("1111")]),
    );
    assert!(out.captured.is_empty(), "a /connect is not taken");
    let prefixed = format!("/workspace/{}/btn/7", upper(workspace()));
    let out = send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg(&prefixed, vec![OscType::Int(1)]),
    );
    assert_eq!(out.captured, vec![(SINGLE_DOC, 1, "/btn/7".to_owned())]);
    assert!(out.inputs.is_empty() && out.replies.is_empty(), "{out:?}");
    // The same wait is not filled twice, even while the copy still says it is on.
    let out = send(&mut osc, &show, udp(), T0, &msg("/btn/8", vec![]));
    assert!(out.captured.is_empty());
    // A custom address under capture is taken, not run.
    show.capture = Some(2);
    let mut osc = quiet_osc();
    show.access = table(rights(true, false, true));
    let out = send(&mut osc, &show, udp(), T0, &msg("/my/0", vec![]));
    assert_eq!(out.captured, vec![(SINGLE_DOC, 2, "/my/0".to_owned())]);
    assert!(out.inputs.is_empty());
    // No wait: the address runs again.
    show.capture = None;
    let out = send(&mut osc, &show, udp(), T0, &msg("/my/0", vec![]));
    assert!(out.captured.is_empty());
    assert_eq!(out.inputs.len(), 1);
    // An address longer than any the parser takes is no message for the workspace: the wait
    // stays for the next one, so a capture never gives the app more than 256 bytes.
    show.capture = Some(4);
    let long = format!("/{}", "é".repeat(200));
    let out = send(&mut osc, &show, udp(), T0, &msg(&long, vec![]));
    assert!(out.captured.is_empty(), "{out:?}");
    let out = send(&mut osc, &show, udp(), T0, &msg("/btn/5", vec![]));
    assert_eq!(out.captured, vec![(SINGLE_DOC, 4, "/btn/5".to_owned())]);
    // OSC off: nothing reaches the workspace, so nothing is taken.
    show.capture = Some(3);
    show.enabled = false;
    let out = send(&mut osc, &show, udp(), T0, &msg("/btn/9", vec![]));
    assert!(out.captured.is_empty() && was_denied(&out));
}

/// The dictionary the custom-address rules refuse is the one the parser answers.
#[test]
fn the_custom_address_rules_know_every_dictionary_address() {
    let mut words: Vec<&str> = WORDS.iter().map(|(word, _)| *word).collect();
    let mut known = OSC_DICTIONARY_WORDS.to_vec();
    words.sort_unstable();
    known.sort_unstable();
    assert_eq!(words, known);
    assert_eq!(SHAPES, OSC_DICTIONARY_SHAPES);
    for word in WORDS.iter().map(|(word, _)| format!("/{word}")) {
        assert!(openlab_core::osc_address_problem(&word).is_some(), "{word}");
    }
    for verb in CUE_VERBS {
        let address = format!("/cue/1/{}/toggle", verb.name());
        let flips = matches!(
            parse_address(&address).unwrap().address,
            Address::Cue {
                verb: Verb::Toggle(_),
                ..
            }
        );
        let known = openlab_core::OSC_DICTIONARY_SWITCHES.contains(&&*verb.name());
        assert_eq!(flips, known, "{address}");
        if flips {
            assert!(openlab_core::osc_address_problem(&address).is_some());
        }
        let step = format!("/cue/1/{}/+", verb.name());
        if let Some(Address::Cue { .. }) = parse_address(&step).map(|p| p.address) {
            let problem = openlab_core::osc_address_problem(&step);
            assert_eq!(problem, Some(OscAddressProblem::Dictionary), "{step}");
        }
    }
}

/// A step up or down, as an argument or the last part of the address: the plain write of what it comes to,
/// for a cue whatever it is called. All but one finite number is refused, and so is a field that takes none,
/// with the reason; where the show may be behind, the control loop works it out.
#[test]
fn a_step_is_the_plain_write_of_what_it_comes_to() {
    let mut show = Show::open();
    show.props.insert((CUE_25, "preWait"), json!(4.0));
    show.playheads.insert(LIST, CUE_1);
    let mut osc = quiet_osc();
    let by_id = format!("/cue_id/{}/preWait/+/0.25", upper(CUE_1.0));
    let steps: [(&str, Vec<OscType>, f64); 8] = [
        ("/cue/1/preWait/+/0.1", vec![], 1.6),
        ("/cue/1/preWait/+", vec![OscType::Float(0.1)], 1.6),
        ("/cue/1/preWait/-", vec![OscType::Int(1)], 0.5),
        ("/cue/1/preWait/-/-1", vec![], 2.5),
        ("/cue/selected/preWait/-/0.5", vec![], 1.0),
        ("/cue/[!2-9]/preWait/-/0.5", vec![], 1.0),
        ("/workspace/Hamlet/cue/1/preWait/+/1", vec![], 2.5),
        (&by_id, vec![], 1.75),
    ];
    for (addr, args, to) in steps {
        let stepped = send(&mut osc, &show, udp(), T0, &msg(addr, args.clone()));
        let plain = one_input(&mut osc, &show, "/cue/1/preWait", vec![OscType::Double(to)]);
        assert!(
            stepped.inputs.contains(&plain),
            "{addr} {args:?}: {stepped:?}"
        );
    }

    show.behind = true;
    for (addr, args) in [
        ("/cue/2.5/preWait/+/1", vec![]),
        (
            "/cue/2.5/level/+",
            vec![OscType::Int(0), OscType::Int(1), OscType::Int(1)],
        ),
        ("/cue/selected/preWait/+/1", vec![]),
    ] {
        let there = one_input(&mut osc, &show, addr, args);
        assert!(matches!(there, OscInput::Here(_)), "{there:?}");
    }
    let refused = |osc: &mut Osc, addr: &str, args: Vec<OscType>| {
        let out = send(osc, &show, udp(), T0, &msg(addr, args));
        assert!(out.inputs.is_empty(), "{addr}: {out:?}");
        let reply = reply_json(&out.replies[0]);
        assert_eq!(reply["status"], "error", "{addr}");
        reply["warning"].as_str().map(str::to_owned)
    };
    let one = OscType::Int(1);
    for (addr, args, why) in [
        ("/cue/1/preWait/+", vec![], "one finite number"),
        (
            "/cue/1/preWait/+",
            vec![one.clone(), one.clone()],
            "one finite number",
        ),
        ("/cue/1/preWait/+/1", vec![one.clone()], "one finite number"),
        ("/cue/1/preWait/+/much", vec![], "one finite number"),
        ("/cue/1/preWait/-/inf", vec![], "one finite number"),
        (
            "/cue/1/preWait/+",
            vec![OscType::Float(f32::NAN)],
            "one finite number",
        ),
        ("/cue/1/preWait/+", vec![s("1")], "one finite number"),
        ("/cue/1/level/+/1", vec![], "one finite number"),
        ("/cue/1/name/+/1", vec![], "takes a step"),
        ("/cue/selected/name/+", vec![one.clone()], "takes a step"),
        ("/cue/1/armed/+/1", vec![], "takes a step"),
        ("/cue/1/fileTarget/-/1", vec![], "takes a step"),
        ("/cue/1/uniqueID/+/1", vec![], "takes a step"),
        ("/cue/1/scale/+/1", vec![], "x or y"),
    ] {
        let told = refused(&mut osc, addr, args.clone()).unwrap_or_default();
        assert!(told.contains(why), "{addr} {args:?}: {told}");
    }
    // The cue has not the field, and what is no address.
    for addr in [
        "/cue/2.5/rate/+/1",
        "/cue/1/start/+",
        "/cue/1/+",
        "/cue/1/preWait/+/1/2",
        "/cue/1/level/0/+/1",
    ] {
        assert_eq!(refused(&mut osc, addr, vec![]), None, "{addr}");
    }

    // A cue may be called as the signs are, and a sign after a playhead is such a cue.
    for number in ["+", "-", "A-1"] {
        let is_number = |cue: &CueRef| *cue == CueRef::Number(number.into());
        let step = parse_address(&format!("/cue/{number}/preWait/-/2"))
            .unwrap()
            .address;
        assert!(
            matches!(&step, Address::Cue { cue, verb: verb @ Verb::Step { .. } }
                if is_number(cue) && verb.name() == "preWait/-/2"),
            "{step:?}"
        );
        let start = parse_address(&format!("/cue/{number}/start"))
            .unwrap()
            .address;
        assert!(matches!(&start, Address::Cue { cue, verb: Verb::Start } if is_number(cue)));
        let head = parse_address(&format!("/cue/Second/playhead/{number}")).unwrap();
        assert!(
            matches!(head.address, Address::ListPlayhead { .. }),
            "{head:?}"
        );
    }
}

/// Several values in one request: the words it names that the cue has, each once, whatever else it names.
/// A read for the rights; a text that is no list of words is refused without a word looked up.
#[test]
fn values_for_keys_answers_for_each_word_the_cue_has() {
    let mut show = Show::open();
    show.access.no_passcode = OscRights {
        view: true,
        edit: false,
        control: false,
    };
    let mut osc = quiet_osc();
    let mut ask = |addr: &str, args: Vec<OscType>| {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, args));
        assert!(out.inputs.is_empty());
        out.replies.iter().map(reply_json).collect::<Vec<_>>()
    };
    let keys = r#"["name","armed","loadTime","name","isBroken","valuesForKeys"]"#;
    let reply = ask("/cue/1/valuesForKeys", vec![s(keys)]).remove(0);
    assert_eq!(reply["status"], json!("ok"));
    assert_eq!(reply["data"], json!({"name": "Opening", "armed": true}));
    assert!(
        reply["address"]
            .as_str()
            .unwrap()
            .ends_with("/cue/1/valuesForKeys")
    );
    // Each cue a pattern reaches answers for itself.
    let all = ask("/cue/*/valuesForKeys", vec![s(r#"["uniqueID"]"#)]);
    assert!(all.len() > 1 && all.iter().all(|r| r["data"]["uniqueID"].is_string()));
    // A list named by its number.
    let list = ask("/cue/Second/valuesForKeys", vec![s(r#"["name","armed"]"#)]).remove(0);
    assert_eq!(list["data"], json!({"name": "Second"}));
    let long = format!("[\"{}\"]", "x".repeat(MAX_KEYS_BYTES));
    for bad in [
        vec![],
        vec![s("name")],
        vec![s(r#"{"name":1}"#)],
        vec![s("[1]")],
        vec![s(&"[".repeat(5000))],
        vec![s(&long)],
        vec![OscType::Int(1)],
        vec![s("[]"), s("[]")],
    ] {
        assert_eq!(
            ask("/cue/1/valuesForKeys", bad)[0]["status"],
            json!("error")
        );
    }
}

/// What reads much is answered only when no input waits, and then with the words it was asked for.
#[test]
fn a_waiting_values_for_keys_keeps_what_it_asked() {
    let show = Show::open();
    let docs = [DocShow {
        doc: SINGLE_DOC,
        show: &show,
    }];
    let mut osc = quiet_osc();
    osc.set_heavy_queries(HeavyQueries::Waiting);
    let ask = msg("/cue/1/valuesForKeys", vec![s(r#"["name"]"#)]);
    assert!(send(&mut osc, &show, udp(), T0, &ask).replies.is_empty());
    let (_, out) = osc.answer_query(T0, &docs).unwrap();
    let replies = out.replies;
    assert_eq!(reply_json(&replies[0])["data"], json!({"name": "Opening"}));
    // One too long to keep is refused at once.
    let long = msg(
        "/cue/1/valuesForKeys",
        vec![s(&"x".repeat(MAX_KEYS_BYTES + 1))],
    );
    let refused = send(&mut osc, &show, udp(), T0, &long);
    assert_eq!(reply_json(&refused.replies[0])["status"], json!("error"));
    assert!(osc.answer_query(T0, &docs).is_none());
}

/// Reads of what many cues have now wait as any read of many does, so that a GO is not behind them.
#[test]
fn a_pattern_of_live_values_waits_until_no_input_does() {
    let mut show = Show::open();
    show.behind = true;
    let main = CueField::Level(Some((0, 0)));
    show.props.insert((CUE_1, main.name()), json!(-3.0));
    let docs = [DocShow {
        doc: SINGLE_DOC,
        show: &show,
    }];
    let mut osc = quiet_osc();
    osc.set_heavy_queries(HeavyQueries::Waiting);
    let ask = msg("/cue/*/level/0/0/live", vec![]);
    let asked = send(&mut osc, &show, udp(), T0, &ask);
    assert!(asked.inputs.is_empty() && asked.replies.is_empty());
    let (peer, out) = osc.answer_query(T0, &docs).unwrap();
    assert_eq!(peer, udp());
    assert!(!out.inputs.is_empty(), "each cue's is asked for then");
    // A write is no question, and goes on at once.
    let set = msg("/cue/*/level/0/0/live", vec![OscType::Int(-3)]);
    assert!(!send(&mut osc, &show, udp(), T0, &set).inputs.is_empty());
    assert!(!osc.has_queries());
}

/// A pattern whose cues hold much stops where the answers would only be thrown away.
#[test]
fn a_patterns_answers_stop_at_what_one_call_sends() {
    let mut show = Show::open();
    let big = json!(vec!["x".repeat(1000); 1200]);
    for id in [CUE_1, CUE_7, CHILD, CUE_20] {
        show.props.insert((id, "children"), big.clone());
    }
    let mut osc = quiet_osc();
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/*/children", vec![]));
    // The second of the big ones is cue 11: cues 7 and 20 after it are not written out.
    assert_eq!(out.replies.len(), 5);
    assert_eq!(osc.stats().matches_capped, 1);
}

/// Words no cue answers to are looked up for every cue a pattern reaches, so they count too: a View
/// peer's long list of them must not hold up the GO behind it.
#[test]
fn words_nobody_knows_count_against_what_one_read_asks_for() {
    let numbers = (0..1000).map(|n| n.to_string()).collect();
    let show = Numbered(numbers, OscAccess::default());
    let mut osc = quiet_osc();
    let words = json!(vec![""; (MAX_KEYS_BYTES - 1) / 3]).to_string();
    assert!(words.len() <= MAX_KEYS_BYTES);
    let ask = msg("/cue/*/valuesForKeys", vec![s(&words)]);
    let out = osc.handle_datagram(udp(), T0, &bytes(&ask), &show);
    // 2,730 words a cue, and what one read asks for ends at 16,384.
    assert_eq!(out.replies.len(), 7);
    assert_eq!(osc.stats().matches_capped, 1);
}

/// A change refused for its value is counted for the show log; a read that finds nothing is not.
#[test]
fn a_refused_change_is_counted_and_a_failed_read_is_not() {
    let show = Show::open();
    let mut osc = quiet_osc();
    send(&mut osc, &show, udp(), T0, &msg("/cue/1/isWarning", vec![]));
    send(&mut osc, &show, udp(), T0, &msg("/cue/1/fps", vec![]));
    assert_eq!(osc.stats().writes_refused, 0);
    let nan = msg("/cue/1/preWait", vec![OscType::Float(f32::NAN)]);
    let out = send(&mut osc, &show, udp(), T0, &nan);
    assert!(out.inputs.is_empty());
    assert_eq!(osc.stats().writes_refused, 1);
    // A text longer than a Text cue holds, which only fits a TCP frame.
    let long = s(&"x".repeat(openlab_core::MAX_TEXT_CUE_BYTES + 1));
    let out = send(&mut osc, &show, udp(), T0, &msg("/cue/1/text", vec![long]));
    assert!(out.inputs.is_empty());
    assert_eq!(osc.stats().writes_refused, 2);
    // What is read only refuses a value too.
    send(
        &mut osc,
        &show,
        udp(),
        T0,
        &msg("/cue/1/type", vec![s("Audio")]),
    );
    assert_eq!(osc.stats().writes_refused, 3);
}

/// A change of a level needs Edit and a read of one View, whether the level is in the address or the arguments.
/// Each cue a pattern reaches answers for the level asked.
#[test]
fn a_level_is_read_with_view_and_set_with_edit_however_it_is_named() {
    let mut show = Show::open();
    show.access.no_passcode = OscRights {
        view: true,
        edit: false,
        control: false,
    };
    show.props.insert((CUE_1, "level"), json!(-6.0));
    show.props.insert((CUE_7, "level"), json!(-7.0));
    let mut osc = quiet_osc();
    let (row, column) = (OscType::Int(0), OscType::Int(1));
    for (addr, args) in [
        ("/cue/1/level/0/1", vec![]),
        ("/cue/1/level", vec![row.clone(), column.clone()]),
    ] {
        let read = send(&mut osc, &show, udp(), T0, &msg(addr, args.clone()));
        assert_eq!(reply_json(&read.replies[0])["data"], json!(-6.0), "{addr}");
        let args = [args, vec![OscType::Float(-1.0)]].concat();
        assert!(was_denied(&send(
            &mut osc,
            &show,
            udp(),
            T0,
            &msg(addr, args)
        )));
    }
    let all = send(&mut osc, &show, udp(), T0, &msg("/cue/*/level/0/1", vec![]));
    let addresses: Vec<_> = all
        .replies
        .iter()
        .map(|r| reply_json(r)["address"].clone())
        .collect();
    assert!(addresses.len() > 1);
    assert!(
        addresses
            .iter()
            .all(|a| a.as_str().unwrap().ends_with("/level/0/1"))
    );
    // No number of a row or column, so no address openLab has.
    for addr in [
        "/cue/1/level/x/0",
        "/cue/1/level/0/256",
        "/cue/1/level/+1/0",
        "/cue/1/level/0",
        "/cue/1/level//0",
    ] {
        let parsed = parse_address(addr).map(|p| p.address);
        assert!(!matches!(parsed, Some(Address::Cue { .. })), "{addr}");
    }
}

/// `/live` last reads and sets for the moment what has such a value, whatever it is set to, and only the control
/// loop does either: the OSC side says at once what the cue has not.
#[test]
fn a_live_value_is_the_control_loops_and_no_command() {
    let mut show = Show::open();
    let place = CueField::Level(Some((0, 1)));
    show.props.insert((CUE_1, place.name()), json!(-3.0));
    let mut osc = quiet_osc();
    let live = |db: f64| OscInput::Live {
        cue: CUE_1,
        values: vec![(openlab_core::LevelParam::Output(0), db)],
    };
    for (addr, args, db) in [
        ("/cue/1/level/0/1/live", vec![OscType::Int(-7)], -7.0),
        (
            "/cue/1/level/live",
            [0, 1, 900].map(OscType::Int).to_vec(),
            900.0,
        ),
        ("/cue/1/sliderLevel/1/live", vec![s("-inf")], -120.0),
    ] {
        if addr.contains("slider") {
            show.props.insert((CUE_1, "sliderLevel"), json!(-3.0));
        }
        assert_eq!(one_input(&mut osc, &show, addr, args), live(db), "{addr}");
    }
    show.props.insert((CUE_1, "rate"), json!(1.0));
    for (to, held) in [(1.5, 1.5), (1000.0, 33.0), (0.001, 0.03)] {
        let input = one_input(
            &mut osc,
            &show,
            "/cue/1/rate/live",
            vec![OscType::Double(to)],
        );
        let values = vec![(openlab_core::LevelParam::Rate, held)];
        assert_eq!(input, OscInput::Live { cue: CUE_1, values });
    }
    show.behind = true;
    for (addr, args, asks) in [
        ("/cue/1/rate/live", vec![], true),
        ("/cue/1/rate/live", vec![OscType::Int(2)], false),
        ("/cue/1/level/0/1/live", vec![], true),
        (
            "/cue/1/level/live",
            vec![OscType::Int(0), OscType::Int(1)],
            true,
        ),
        ("/cue/1/level/0/1/live", vec![OscType::Int(-7)], false),
        ("/cue/1/level/0/1/+/2/live", vec![], false),
    ] {
        let there = one_input(&mut osc, &show, addr, args);
        assert!(
            matches!(&there, OscInput::Here(here) if here.asks_live() == asks),
            "{addr}: {there:?}"
        );
    }
    for (addr, args) in [
        ("/cue/2.5/level/0/1/live", vec![OscType::Int(-7)]),
        ("/cue/1/level/0/1/live/+", vec![OscType::Int(1)]),
        ("/cue/1/preWait/live", vec![]),
        ("/cue/1/rate/live", vec![OscType::Int(0)]),
        ("/cue/1/rate/live", vec![OscType::Int(-1)]),
        ("/cue/1/rate/live", vec![s("fast")]),
        ("/cue/1/rate/live", vec![OscType::Int(1); 2]),
        ("/cue/1/translation/live", vec![OscType::Int(1)]),
        ("/cue/1/preWait/+/live", vec![OscType::Int(1)]),
        ("/cue/1/level/0/1/live", vec![OscType::Float(f32::INFINITY)]),
    ] {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, args));
        assert!(out.inputs.is_empty(), "{addr}: {out:?}");
        assert_eq!(reply_json(&out.replies[0])["status"], "error", "{addr}");
    }
}

/// A word with words after it is the dictionary's all the way down, so no custom address hides behind it.
#[test]
fn no_custom_address_goes_on_from_a_cue_word_of_several_parts() {
    for verb in CUE_VERBS
        .iter()
        .map(|v| v.name())
        .filter(|n| n.contains('/'))
    {
        for address in [format!("/cue/1/{verb}"), format!("/cue_id/x/{verb}")] {
            let problem = openlab_core::osc_address_problem(&address);
            assert_eq!(problem, Some(OscAddressProblem::Dictionary), "{address}");
        }
        assert!(
            parse_address(&format!("/workspace/x/cue/*/{verb}"))
                .is_some_and(|p| { matches!(p.address, Address::Cue { .. }) })
        );
    }
    assert_eq!(openlab_core::osc_address_problem("/cue/1/x/y"), None);
}

/// What acts on a playhead or the active list goes on as it was asked, for the control loop to work out;
/// a read of the selected cue is answered, and what names its cue is worked out here.
#[test]
fn only_what_acts_on_a_playhead_is_left_to_the_control_loop() {
    let mut show = Show::open();
    show.behind = true;
    *show.controls.slot_mut(OscControlAction::LoadSelected) = Some("/btn".into());
    let mut osc = Osc::new();
    let mut left = |addr: &str, args: Vec<OscType>| {
        let out = send(&mut osc, &show, udp(), T0, &msg(addr, args));
        let left = matches!(out.inputs[..], [OscInput::Here(_)]);
        assert!(!left || out.replies.is_empty(), "{out:?}");
        left
    };
    for addr in [
        "/go",
        "/auditionGo",
        "/playhead/next",
        "/select/previous",
        "/cue/selected/load",
        "/cue/playhead/start",
        "/btn",
    ] {
        assert!(left(addr, vec![]), "{addr}");
    }
    let text = |s: &str| vec![OscType::String(s.to_owned())];
    assert!(left("/cue/selected/name", text("a")));
    assert!(!left("/go", text("1")));
    for addr in [
        "/cue/selected/name",
        "/playheadID",
        "/cue/1/start",
        "/panic",
        "/other",
    ] {
        assert!(!left(addr, vec![]), "{addr}");
    }
}

proptest! {
    /// Several senders, repeats and passing messages (0, a stop of everything): handled with the
    /// engine behind, the same are dropped as when each is handled as it arrives.
    #[test]
    fn the_same_repeats_are_dropped_when_passing_messages_go_first(
        sent in prop::collection::vec((0..3usize, 0..3u8, 0..150u64, 0..3usize), 1..60),
    ) {
        use openlab_engine::osc::{Dedupe, Turn};
        let (mut at_once, mut behind) = (Dedupe::default(), Dedupe::default());
        let mut waiting = std::collections::VecDeque::new();
        let (mut expected, mut dropped) = (Vec::new(), Vec::new());
        let mut now = Duration::ZERO;
        for (i, (sender, message, gap, handled)) in sent.into_iter().enumerate() {
            let (peer, bytes) = (Peer::Udp(ip_n(sender)), [message]);
            now += Duration::from_millis(gap);
            expected.push(at_once.is_duplicate(peer, now, &bytes));
            dropped.push(false);
            let waits = waiting.iter().any(|w: &(usize, Peer, Duration, [u8; 1], u64)| w.1 == peer);
            if message == 0 && !waiting.is_empty() {
                behind.set_turn(Turn::Passing);
                dropped[i] = behind.is_duplicate(peer, now, &bytes);
            } else if !waits && handled == 0 {
                behind.set_turn(Turn::Arriving);
                dropped[i] = behind.is_duplicate(peer, now, &bytes);
            } else {
                let run = behind.sent(peer, now, &bytes);
                waiting.push_back((i, peer, now, bytes, run));
            }
            for _ in 0..handled.min(waiting.len()) {
                if let Some((i, peer, at, bytes, run)) = waiting.pop_front() {
                    behind.set_turn(Turn::Waited(run));
                    dropped[i] = behind.is_duplicate(peer, at, &bytes);
                }
            }
        }
        for (i, peer, at, bytes, run) in waiting {
            behind.set_turn(Turn::Waited(run));
            dropped[i] = behind.is_duplicate(peer, at, &bytes);
        }
        prop_assert_eq!(dropped, expected);
    }
}

/// A stop of everything that was heard of as it arrived and passes later (its sender was let in
/// only then) is not dropped as a repeat of itself; one sent again just after it is.
#[test]
fn a_stop_noted_as_it_arrived_is_no_repeat_of_itself() {
    use openlab_engine::osc::{Dedupe, Turn};
    let (peer, panic) = (Peer::Udp(ip_n(1)), [0]);
    let at = Duration::from_millis;
    let mut dedupe = Dedupe::default();
    dedupe.sent(peer, at(10), &[1]);
    dedupe.sent(peer, at(20), &panic);
    dedupe.set_turn(Turn::Passing);
    assert!(!dedupe.is_duplicate(peer, at(20), &panic));
    assert!(dedupe.is_duplicate(peer, at(60), &panic));
    assert!(!dedupe.is_duplicate(peer, at(130), &panic));
}
