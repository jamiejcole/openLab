// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

//! Audition (PB-09), as the operator uses it: what is pressed, then what the window shows and what
//! each device plays, over the real engine. A test per flow, on the macOS app's `Audition` test
//! show, whose second patch, Headphones, plays on the second virtual device. The flows about
//! pictures in their windows are the engine's (`tests/control/audition_pictures.rs`): this app asks
//! for the windows and draws none.

mod common;

use std::path::PathBuf;

use common::{Screen, send_osc as send, wav};
use eframe::egui::{Key, Modifiers, Role};
use egui_kittest::kittest::{NodeT, Queryable};
use openlab_app::strings::{self, menu, settings as words};
use openlab_app::ui::actions::Action;
use openlab_app::ui::settings::{Category, Page};
use openlab_core::protocol::{Request, WireCueState, WireWarning};
use openlab_core::{
    AuditionOutput, AuditionPatchCues, AuditionVideo, Command, CueId, Hotkey, OscControlAction,
    PatchId, PatchMapping, TransportKey, WorkspaceSetting,
};

const NONE: Modifiers = Modifiers::NONE;
const ALT: Modifiers = Modifiers::ALT;
const CTRL: Modifiers = Modifiers {
    ctrl: cfg!(not(target_os = "macos")),
    mac_cmd: cfg!(target_os = "macos"),
    ..Modifiers::COMMAND
};

const SECOND: &str = "openlab:virtual-2";
const SECOND_NAME: &str = "openLab Virtual Output 2";
const FIRST_NAME: &str = "openLab Virtual Output";

const RAIN: &str = "1 \u{b7} Rain";
const THUNDER: &str = "2 \u{b7} Thunder";
const DOOR: &str = "3 \u{b7} Door";
const RADIO: &str = "4 \u{b7} Radio";
const STOP_RAIN: &str = "5 \u{b7} Stop the rain";
const FADE_RAIN: &str = "6 \u{b7} Fade the rain";
const START_RAIN: &str = "7 \u{b7} Start the rain";
const ANNOUNCEMENT: &str = "8 \u{b7} Announcement";
const WALK_IN: &str = "9 \u{b7} Walk-in";
const OVERTURE: &str = "9.1 \u{b7} Overture";
const INTERVAL: &str = "9.2 \u{b7} Interval";
const STORM: &str = "10 \u{b7} Storm";

fn uuid(n: u32) -> uuid::Uuid {
    format!("00000000-0000-0000-0000-{n:012}").parse().unwrap()
}

fn house() -> PatchId {
    PatchId(uuid(1))
}

fn phones() -> PatchId {
    PatchId(uuid(2))
}

fn cue(n: u32) -> CueId {
    CueId(uuid(n))
}

/// The show open, its files made, the second device plugged in with Headphones on it.
fn show() -> Screen {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = common::launch(dir.path());
    launch.arguments.push("--virtual-osc".into());
    let mut s = Screen::starting(launch, common::Look::default(), dir);
    s.request(Request::RestoreDevice {
        device: Some(SECOND.into()),
    })
    .unwrap();
    s.advance(2.0);
    let shows = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../mac/TestShows");
    let folder = s.dir.path().join("Audition");
    std::fs::create_dir_all(folder.join("media")).unwrap();
    for (name, seconds) in [("a", 30.0), ("b", 0.5), ("c", 0.5), ("d", 30.0)] {
        wav(&folder.join(format!("media/{name}.wav")), seconds);
    }
    let file = folder.join("Audition.openlab");
    std::fs::copy(shows.join("Audition/Audition.openlab"), &file).unwrap();
    open(&mut s, file);
    tall(&mut s);
    map(&mut s, phones(), Some(mapping(SECOND_NAME, [0, 1])));
    s.advance(1.0);
    s
}

/// Tall enough for every row.
fn tall(s: &mut Screen) {
    s.h.set_size(eframe::egui::vec2(1280.0, 1100.0));
    s.frame();
    s.frame();
}

fn open(s: &mut Screen, file: PathBuf) {
    s.hand_over(vec![file]);
    s.until("the show's window", |s| {
        s.h.state().windows().len() == 1 && !s.h.state().windows()[0].list.0.is_nil()
    });
    s.settle();
}

fn mapping(device: &str, channels: [u32; 2]) -> PatchMapping {
    PatchMapping {
        device: device.into(),
        channels: channels.to_vec(),
        system: false,
    }
}

fn map(s: &mut Screen, patch: PatchId, mapping: Option<PatchMapping>) {
    let key = s.window().key;
    let request = Request::SetPatchMapping { patch, mapping };
    s.h.state_mut().client.tell(key, request);
    s.settle();
}

/// Runs device time on in short steps until it is so.
fn in_time(s: &mut Screen, what: &str, mut done: impl FnMut(&Screen) -> bool) {
    for _ in 0..200 {
        if done(s) {
            return;
        }
        s.advance(0.02);
    }
    panic!("never came: {what}\n{:?}", s.store().runtime_warnings);
}

/// Clicks the cue's row: it is selected and stands by.
fn click(s: &mut Screen, title: &str) {
    let at = s.row(title).center();
    s.click_at(at, NONE);
    s.settle();
    assert_eq!(s.selected(), [title], "chosen");
}

/// The app's button that stops everything at once is a second Esc; between steps of a test the
/// engine is asked directly.
fn quiet(s: &mut Screen) {
    let key = s.window().key;
    let stop = openlab_core::protocol::TransportAction::HardStopAll;
    s.h.state_mut().client.transport(key, stop);
    s.settle();
    in_time(s, "silence", |s| {
        s.store().auditioning.is_empty() && s.store().active().next().is_none()
    });
}

/// What a cue's row is read out as, less its title: its state, then whether it auditions.
fn said(s: &Screen, title: &str) -> String {
    let rows = s.h.query_all_by_role(Role::ListItem);
    let labels = rows.filter_map(|n| n.accesskit_node().label());
    let own = labels
        .filter_map(|l| {
            let rest = l.strip_prefix(title)?;
            // What follows a semicolon is what the cue is, whatever it does.
            let (state, _) = rest.split_once(';')?;
            (state.is_empty() || state.starts_with(", "))
                .then(|| state.replace(", standing by", ""))
        })
        .next();
    own.unwrap_or_else(|| panic!("no row for {title}"))
}

fn auditions(s: &Screen, title: &str) -> bool {
    said(s, title).ends_with(strings::ROW_AUDITIONING)
}

fn plays(s: &Screen, title: &str) -> bool {
    said(s, title) == ", playing"
}

/// The loudest the house's and the headphones' outputs get over the next quarter of a second.
fn heard(s: &mut Screen) -> (f32, f32) {
    s.advance(0.1);
    let (mut in_house, mut in_phones) = (0.0_f32, 0.0_f32);
    for _ in 0..5 {
        s.advance(0.05);
        for meter in &s.store().meters.outputs {
            let peak = meter.peaks.iter().copied().fold(0.0, f32::max);
            if meter.patch == house() {
                in_house = in_house.max(peak);
            } else if meter.patch == phones() {
                in_phones = in_phones.max(peak);
            }
        }
    }
    (in_house, in_phones)
}

fn only_in_headphones(s: &mut Screen, what: &str) {
    let (in_house, in_phones) = heard(s);
    assert_eq!(in_house, 0.0, "silent in the house: {what}");
    assert!(in_phones > 0.05, "heard in the headphones: {what}");
}

fn notices(s: &Screen, wanted: &str) -> usize {
    (s.store().runtime_warnings.iter())
        .filter(|w| matches!(w, WireWarning::Notice { code, .. } if code == wanted))
        .count()
}

/// The Warnings page's rows, as told: title, then detail.
fn warned(s: &Screen, words: &str) -> Vec<String> {
    (openlab_app::ui::warnings::rows(s.store()).into_iter())
        .filter(|r| r.title.contains(words) || r.detail.contains(words))
        .map(|r| format!("{}\n{}", r.title, r.detail))
        .collect()
}

/// The settings window on a page, as the operator goes there.
fn go_to(s: &mut Screen, page: Page) {
    if !s.window().settings_open {
        s.key(CTRL, Key::Comma);
        s.settle();
    }
    let category = page.category();
    let at = s.h.query_all_by_label(category.name());
    let at = at
        .filter(|n| n.accesskit_node().role() == Role::ListItem)
        .map(|n| n.rect().center())
        .next()
        .unwrap_or_else(|| panic!("no category {}", category.name()));
    s.click_at(at, NONE);
    if category.pages().len() > 1 {
        let at = s.h.get_by_role_and_label(Role::Tab, page.name());
        let at = at.rect().center();
        s.click_at(at, NONE);
    }
    s.settle();
    assert_eq!(s.window().settings_page, page);
}

fn done(s: &mut Screen) {
    s.click(words::DONE);
    s.settle();
    assert!(!s.window().settings_open);
}

fn shown_in(s: &Screen, row: &str) -> String {
    let popup = s.h.get_by_role_and_label(Role::ComboBox, row);
    popup.accesskit_node().value().unwrap_or_default()
}

fn edit_is_on(s: &Screen, row: &str) -> bool {
    let name = words::audition_edit(row);
    let edit = s.h.get_by_role_and_label(Role::Button, &name);
    !edit.accesskit_node().is_disabled()
}

/// Picks `choice` in a row of the Audition page.
fn choose(s: &mut Screen, row: &str, choice: &str) {
    go_to(s, Page::Audition);
    pick(s, row, choice);
    done(s);
}

fn pick(s: &mut Screen, row: &str, choice: &str) {
    let at = s.h.get_by_role_and_label(Role::ComboBox, row).rect();
    s.click_at(at.center(), NONE);
    let at = s.menu_item(choice).rect().center();
    s.click_at(at, NONE);
    s.settle();
    assert_eq!(shown_in(s, row), choice);
}

fn in_headphones(s: &mut Screen) {
    choose(s, words::AUDITION_AUDIO, "Headphones");
}

fn always(s: &mut Screen, on: bool) {
    s.menu(menu::TOOLS, menu::ALWAYS_AUDITION);
    s.until("always audition", |s| {
        s.store().document.always_audition == on
    });
}

/// The footer's words while always audition is on.
fn footer(s: &Screen, place: &str) -> bool {
    s.shows(&strings::footer_audition(place))
}

#[test]
fn flow_1_first_look_at_the_audition_page_shows_six_rows_and_edit_is_grey_until_a_patch_is_chosen()
{
    let mut s = Screen::workspace();
    go_to(&mut s, Page::Audition);
    assert_eq!(Category::Audition.pages(), [Page::Audition]);
    let rows = [
        (words::AUDITION_AUDIO, words::AUDITION_OWN_PATCH),
        (words::AUDITION_VIDEO, words::AUDITION_WINDOW),
        (words::AUDITION_MIDI, words::AUDITION_NONE),
        (words::AUDITION_TIMECODE, words::AUDITION_NONE),
        (words::AUDITION_NETWORK, words::AUDITION_NONE),
        (words::AUDITION_PATCH_CUES, words::AUDITION_PATCH_NOTHING),
    ];
    for (row, first) in rows {
        assert_eq!(shown_in(&s, row), first, "{row}");
    }
    for (row, _) in &rows[..5] {
        assert!(!edit_is_on(&s, row), "{row}");
    }
    let edit = words::audition_edit(words::AUDITION_PATCH_CUES);
    assert!(!s.shows(&edit), "it names no patch");

    let patch = s.store().workspace().patches[0].clone();
    pick(&mut s, words::AUDITION_AUDIO, &patch.name);
    let chosen = s.store().workspace().settings.audition;
    assert_eq!(chosen.audio, AuditionOutput::Patch(patch.id));
    assert!(edit_is_on(&s, words::AUDITION_AUDIO));
    assert!(
        !edit_is_on(&s, words::AUDITION_TIMECODE),
        "the others stay grey"
    );
    s.click(&words::audition_edit(words::AUDITION_AUDIO));
    assert_eq!(
        s.window().settings.patch,
        Some(patch.id),
        "its editor opens"
    );
    let key = s.window().key;
    s.h.state_mut().window_mut(key).unwrap().settings.patch = None;
    s.frame();
    pick(&mut s, words::AUDITION_AUDIO, words::AUDITION_NONE);
    assert!(!edit_is_on(&s, words::AUDITION_AUDIO));
    pick(&mut s, words::AUDITION_VIDEO, words::AUDITION_OWN_STAGE);
    pick(&mut s, words::AUDITION_MIDI, words::AUDITION_OWN_PATCH);
    pick(
        &mut s,
        words::AUDITION_PATCH_CUES,
        words::AUDITION_PATCH_ACT,
    );
    let chosen = s.store().workspace().settings.audition;
    assert_eq!(chosen.video, AuditionVideo::Unchanged);
    assert_eq!(chosen.midi, AuditionOutput::Unchanged);
    assert_eq!(chosen.patch_cues, AuditionPatchCues::Unchanged);
}

#[test]
fn flow_2_audition_go_plays_a_sequence_only_in_the_headphones_and_moves_the_playhead_past_it() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, THUNDER);
    s.key(ALT, Key::Space);
    in_time(&mut s, "the first row's mark", |s| auditions(s, THUNDER));
    assert_eq!(s.standby().as_deref(), Some(STOP_RAIN));
    only_in_headphones(&mut s, "the first");
    in_time(&mut s, "the second row's mark", |s| auditions(s, DOOR));
    in_time(&mut s, "the third row's mark", |s| auditions(s, RADIO));
    assert_eq!((said(&s, THUNDER), said(&s, DOOR)), Default::default());
    only_in_headphones(&mut s, "the third");
}

#[test]
fn flow_3_beside_the_show_the_house_plays_on_and_pause_all_pauses_both() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, RAIN);
    s.key(NONE, Key::Space);
    in_time(&mut s, "it plays", |s| plays(s, RAIN));
    let (before, nothing) = heard(&mut s);
    assert!(before > 0.05 && nothing == 0.0);
    click(&mut s, RADIO);
    s.key(ALT, Key::Space);
    in_time(&mut s, "the audition", |s| auditions(s, RADIO));
    let (now, in_phones) = heard(&mut s);
    assert!((now - before).abs() < 0.001, "{now} for {before}");
    assert!(in_phones > 0.05);
    assert!(plays(&s, RAIN));
    s.key(NONE, Key::OpenBracket);
    s.until("the house is paused", |s| said(s, RAIN) == ", paused");
    s.until("and the audition", |s| {
        said(s, RADIO) == ", paused, auditioning"
    });
}

#[test]
fn flow_4_audition_preview_sounds_at_once_in_the_headphones_and_moves_nothing() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, STORM);
    s.key(ALT, Key::V);
    in_time(&mut s, "the preview", |s| auditions(s, STORM));
    only_in_headphones(&mut s, "with no pre-wait");
    assert_eq!(s.standby().as_deref(), Some(STORM));
    let running: Vec<CueId> = s.store().auditioning.iter().copied().collect();
    assert_eq!(running, [cue(212)], "no next cue");
}

#[test]
fn flow_5_go_on_an_auditioning_cue_plays_it_from_its_start_in_the_house() {
    let mut s = show();
    in_headphones(&mut s);
    for paused in [false, true] {
        click(&mut s, RADIO);
        s.key(ALT, Key::Space);
        in_time(&mut s, "the audition", |s| auditions(s, RADIO));
        s.advance(2.0);
        if paused {
            s.key(NONE, Key::OpenBracket);
            s.until("it is paused", |s| {
                said(s, RADIO) == ", paused, auditioning"
            });
        }
        click(&mut s, RADIO);
        s.key(NONE, Key::Space);
        in_time(&mut s, "the running mark", |s| plays(s, RADIO));
        let (in_house, in_phones) = heard(&mut s);
        assert!(in_house > 0.05);
        assert_eq!(in_phones, 0.0);
        assert!(
            s.store().progress[&cue(204)].elapsed < 1.5,
            "from its start"
        );
        quiet(&mut s);
    }
}

#[test]
fn flow_6_auditioned_control_cues_leave_a_cue_of_the_show_alone_with_a_notice() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, RAIN);
    s.key(NONE, Key::Space);
    in_time(&mut s, "it plays", |s| plays(s, RAIN));
    let (before, _) = heard(&mut s);
    for control in [STOP_RAIN, FADE_RAIN, START_RAIN, ANNOUNCEMENT] {
        let told = notices(&s, "audition_in_show");
        click(&mut s, control);
        s.key(ALT, Key::Space);
        s.advance(0.5);
        let (now, _) = heard(&mut s);
        assert!(
            (now - before).abs() < 0.001,
            "{control}: {now} for {before}"
        );
        assert!(plays(&s, RAIN), "{control}");
        assert!(notices(&s, "audition_in_show") > told, "{control}");
    }
    let rows = warned(&s, "playing in the show, so the audition left it");
    assert!(
        !rows.is_empty() && rows.iter().all(|r| r.contains("Rain")),
        "{rows:?}"
    );
}

#[test]
fn flow_7_a_playlist_auditions_in_turn_and_an_auditioned_child_does_not_advance_the_shows_group() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, WALK_IN);
    s.key(Modifiers::SHIFT, Key::Period);
    s.settle();
    click(&mut s, WALK_IN);
    s.key(ALT, Key::Space);
    in_time(&mut s, "the first child", |s| auditions(s, OVERTURE));
    assert!(auditions(&s, WALK_IN));
    only_in_headphones(&mut s, "the first child");
    in_time(&mut s, "then the second", |s| auditions(s, INTERVAL));
    only_in_headphones(&mut s, "the second child");
    quiet(&mut s);

    click(&mut s, WALK_IN);
    s.key(NONE, Key::Space);
    in_time(&mut s, "the show's second child", |s| plays(s, INTERVAL));
    click(&mut s, OVERTURE);
    s.key(ALT, Key::V);
    in_time(&mut s, "the child auditions", |s| auditions(s, OVERTURE));
    in_time(&mut s, "and ends", |s| !auditions(s, OVERTURE));
    s.advance(0.5);
    assert!(plays(&s, INTERVAL), "the group stands where it was");
    assert!(plays(&s, WALK_IN));
}

#[test]
fn flow_8_with_its_output_gone_an_audition_is_skipped_with_a_notice_naming_the_patch() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, RAIN);
    s.key(NONE, Key::Space);
    in_time(&mut s, "it plays", |s| plays(s, RAIN));
    click(&mut s, RADIO);
    s.key(ALT, Key::Space);
    in_time(&mut s, "the audition", |s| auditions(s, RADIO));
    s.request(Request::LoseDevice {
        device: Some(SECOND.into()),
    })
    .unwrap();
    in_time(&mut s, "only the audition stops", |s| {
        s.store().auditioning.is_empty()
    });
    assert!(plays(&s, RAIN), "the show plays on");
    assert_eq!(said(&s, RADIO), "", "not broken, not paused");
    assert!(notices(&s, "audition_failed") > 0);
    s.advance(2.0);

    let (before, _) = heard(&mut s);
    click(&mut s, RADIO);
    s.key(ALT, Key::Space);
    in_time(&mut s, "a notice", |s| {
        notices(s, "audition_output_unusable") > 0
    });
    let (now, _) = heard(&mut s);
    assert!((now - before).abs() < 0.001, "nothing of it in the house");
    assert_eq!(said(&s, RADIO), "", "the row is not broken");
    let rows = warned(
        &s,
        "the audition output \u{201c}Headphones\u{201d} cannot be used",
    );
    assert!(rows.len() == 1 && rows[0].contains("Radio"), "{rows:?}");

    // A sequence of three is passed over whole, a notice for each.
    let told = notices(&s, "audition_output_unusable");
    click(&mut s, THUNDER);
    s.key(ALT, Key::Space);
    in_time(&mut s, "a notice for each", |s| {
        notices(s, "audition_output_unusable") >= told + 2
    });
    assert_eq!(s.standby().as_deref(), Some(STOP_RAIN), "past the sequence");
    let (now, _) = heard(&mut s);
    assert!((now - before).abs() < 0.001, "nor of these");
    assert!(plays(&s, RAIN));
    for row in [THUNDER, DOOR, RADIO] {
        assert_eq!(said(&s, row), "", "{row}");
    }
}

#[test]
fn flow_9_deleting_the_audition_patch_reads_no_output_and_undo_restores_both() {
    let mut s = show();
    in_headphones(&mut s);
    s.edit(Command::RemovePatch {
        id: phones(),
        even_if_used: false,
    });
    go_to(&mut s, Page::Audition);
    assert_eq!(shown_in(&s, words::AUDITION_AUDIO), words::AUDITION_NONE);
    assert!(!edit_is_on(&s, words::AUDITION_AUDIO));
    done(&mut s);
    click(&mut s, RADIO);
    s.key(ALT, Key::Space);
    in_time(&mut s, "it runs", |s| auditions(s, RADIO));
    assert_eq!(heard(&mut s).0, 0.0);
    quiet(&mut s);
    s.key(CTRL, Key::Z);
    s.settle();
    go_to(&mut s, Page::Audition);
    assert_eq!(shown_in(&s, words::AUDITION_AUDIO), "Headphones");
    assert_eq!(s.store().workspace().patches.len(), 2);
}

/// In a new show a MIDI cue is tried without a word to the desk, and sent when it is started in the
/// show.
#[test]
fn with_nothing_set_an_auditioned_midi_cue_sends_nothing_and_the_shows_go_sends_it() {
    let mut s = show();
    s.plug("Desk Out", true);
    let patch = openlab_core::MidiPatch {
        id: openlab_core::MidiPatchId(uuid(1)),
        name: "Desk".into(),
        device: Some("Desk Out".into()),
    };
    s.edit(Command::AddMidiPatch { index: 0, patch });
    click(&mut s, RAIN);
    s.menu(menu::CUES, &menu::new_cue("midi"));
    s.settle();
    let made = s.store().workspace().cue_lists[0].cues[1].clone();
    let title = openlab_app::cues::title(s.store(), &made);
    s.sent();
    click(&mut s, &title);
    s.key(ALT, Key::Space);
    s.advance(0.2);
    click(&mut s, &title);
    s.key(ALT, Key::V);
    s.advance(0.2);
    assert!(s.sent().is_empty(), "nothing went to the desk");
    click(&mut s, &title);
    s.key(NONE, Key::Space);
    s.advance(0.2);
    assert_eq!(s.sent().len(), 1);
}

#[test]
fn flow_10_with_no_outputs_an_audition_runs_its_times_and_sends_nothing() {
    let mut s = show();
    s.plug("Desk Out", true);
    let patch = openlab_core::MidiPatch {
        id: openlab_core::MidiPatchId(uuid(1)),
        name: "Desk".into(),
        device: Some("Desk Out".into()),
    };
    s.edit(Command::AddMidiPatch { index: 0, patch });
    for row in [
        words::AUDITION_AUDIO,
        words::AUDITION_MIDI,
        words::AUDITION_NETWORK,
    ] {
        choose(&mut s, row, words::AUDITION_NONE);
    }
    click(&mut s, RAIN);
    s.menu(menu::CUES, &menu::new_cue("midi"));
    s.settle();
    let made = s.store().workspace().cue_lists[0].cues[1].id;
    s.edit(Command::SetCueProperty {
        id: made,
        property: openlab_core::CueProperty::ContinueMode {
            value: openlab_core::ContinueMode::AutoContinue,
        },
    });
    // A Network cue before it, to a destination that is there to hear it.
    let desk = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    desk.set_nonblocking(true).unwrap();
    let destination = openlab_core::NetworkPatchId(uuid(901));
    s.edit(Command::AddNetworkPatch {
        index: 0,
        patch: openlab_core::NetworkPatch {
            id: destination,
            name: "Rig".into(),
            host: "127.0.0.1".into(),
            port: desk.local_addr().unwrap().port(),
            protocol: openlab_core::NetworkProtocol::Udp,
            interface: None,
            message: Default::default(),
        },
    });
    click(&mut s, RAIN);
    s.menu(menu::CUES, &menu::new_cue("network"));
    s.settle();
    let network = s.store().workspace().cue_lists[0].cues[1].clone();
    let mut kind = serde_json::to_value(&network.kind).unwrap();
    kind["destination"] = serde_json::json!(destination);
    kind["address"] = "/lights/go".into();
    for property in [
        openlab_core::CueProperty::Kind {
            value: serde_json::from_value(kind).unwrap(),
        },
        openlab_core::CueProperty::ContinueMode {
            value: openlab_core::ContinueMode::AutoContinue,
        },
    ] {
        let id = network.id;
        s.edit(Command::SetCueProperty { id, property });
    }
    let title = openlab_app::cues::title(s.store(), s.store().cue(network.id).unwrap());
    let mut packet = [0; 64];
    let mut arrived = || desk.recv(&mut packet).is_ok();
    s.sent();
    click(&mut s, &title);
    s.key(ALT, Key::Space);
    in_time(&mut s, "past the MIDI cue", |s| auditions(s, THUNDER));
    assert_eq!(heard(&mut s).0, 0.0);
    in_time(&mut s, "on its own times", |s| auditions(s, RADIO));
    assert!(s.sent().is_empty(), "nothing went to the desk");
    assert!(!arrived(), "nor to the lights");
    // In the show both do.
    quiet(&mut s);
    click(&mut s, &title);
    s.key(NONE, Key::Space);
    in_time(&mut s, "the lights hear of it", |_| arrived());
    s.advance(0.2);
    assert_eq!(s.sent().len(), 1);
}

#[test]
fn flow_11_an_audition_stays_in_the_headphones_when_its_own_patch_moves_and_it_is_sought() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, RADIO);
    s.key(ALT, Key::Space);
    in_time(&mut s, "the audition", |s| auditions(s, RADIO));
    map(&mut s, house(), Some(mapping(FIRST_NAME, [1, 0])));
    s.advance(0.5);
    only_in_headphones(&mut s, "after its patch was mapped again");
    let key = s.window().key;
    let seek = openlab_core::protocol::TransportAction::Seek {
        cue: cue(204),
        position: 12.0,
    };
    s.h.state_mut().client.transport(key, seek);
    s.settle();
    s.advance(0.5);
    only_in_headphones(&mut s, "after a seek");
    assert!(auditions(&s, RADIO));
}

#[test]
fn flow_12_a_cue_broken_only_by_its_patchs_device_auditions_and_shows_broken_again() {
    let mut s = show();
    map(&mut s, house(), None);
    in_time(&mut s, "broken", |s| said(s, RADIO) == ", broken");
    in_headphones(&mut s);
    click(&mut s, RADIO);
    s.key(ALT, Key::Space);
    in_time(&mut s, "the audition", |s| auditions(s, RADIO));
    assert!(heard(&mut s).1 > 0.05);
    let key = s.window().key;
    let stop = openlab_core::protocol::TransportAction::HardStopAll;
    s.h.state_mut().client.transport(key, stop);
    in_time(&mut s, "broken again", |s| said(s, RADIO) == ", broken");
}

#[test]
fn flow_15_always_audition_turns_go_blue_and_auditions_go_and_preview_but_not_hotkeys_midi_or_osc()
{
    let mut s = show();
    let go_hint = |s: &Screen| {
        let node = s.go_button();
        node.accesskit_node().value().is_some()
    };
    assert!(!go_hint(&s) && !go_is_blue(&s));
    always(&mut s, true);
    assert!(go_hint(&s), "the button says it auditions");
    assert!(go_is_blue(&s));
    let word = |s: &Screen, word: &str| s.drawn_words().iter().any(|w| w.0 == word);
    let go = strings::action(Action::Go);
    assert!(word(&s, strings::GO_TRY) && !word(&s, go), "another word");
    assert!(footer(&s, strings::FOOTER_AUDITION_SHOW));
    in_headphones(&mut s);
    assert!(footer(&s, "Headphones"));
    // The least window: both words whole, inside the footer.
    let size = openlab_app::ui::window::MIN_SIZE;
    s.h.set_size(size);
    s.frame();
    s.frame();
    let words = strings::footer_audition("Headphones");
    let drawn = s.drawn();
    let (_, at) = drawn.iter().find(|(t, _)| *t == words).expect("whole");
    assert!(at.left() > 0.0 && at.right() < size[0], "{at:?}");
    assert!(go_is_blue(&s));
    tall(&mut s);
    let warned = warned(&s, "Always audition is on");
    assert_eq!(warned.len(), 1, "{warned:?}");

    // The GO button, Space and the ordinary preview key.
    click(&mut s, RADIO);
    s.click(strings::action(Action::Go));
    in_time(&mut s, "the button auditions", |s| auditions(s, RADIO));
    only_in_headphones(&mut s, "the button");
    quiet(&mut s);
    click(&mut s, RADIO);
    s.key(NONE, Key::Space);
    in_time(&mut s, "Space auditions", |s| auditions(s, RADIO));
    quiet(&mut s);
    click(&mut s, RAIN);
    s.key(NONE, Key::V);
    in_time(&mut s, "V auditions", |s| auditions(s, RAIN));
    quiet(&mut s);

    // A cue's hotkey, OSC /go and MIDI GO play in the show.
    s.key(NONE, Key::K);
    in_time(&mut s, "the hotkey plays in the show", |s| plays(s, RADIO));
    quiet(&mut s);
    let osc = osc_to(&mut s);
    click(&mut s, RADIO);
    send(&osc, "/go");
    // The packet comes in its own time, not the device's.
    s.until("OSC plays in the show", |s| plays(s, RADIO));
    quiet(&mut s);
    midi_row(&mut s, OscControlAction::Go);
    s.plug("Keys", false);
    click(&mut s, RADIO);
    s.play("Keys", &[0x90, 60, 100]);
    in_time(&mut s, "MIDI plays in the show", |s| plays(s, RADIO));
    assert!(s.store().auditioning.is_empty());
    quiet(&mut s);

    // Saved, closed and opened again: off.
    s.key(CTRL, Key::S);
    s.settle();
    s.until("saved", |s| !s.store().document.dirty);
    let file = s.dir.path().join("Audition/Audition.openlab");
    s.key(CTRL, Key::W);
    s.until("closed", |s| s.h.state().windows().is_empty());
    open(&mut s, file);
    assert!(!s.store().document.always_audition);
    assert!(!go_hint(&s) && !go_is_blue(&s));
    assert!(word(&s, go) && !word(&s, strings::GO_TRY));
    assert!(!footer(&s, "Headphones"));
    let kept = s.store().workspace().settings.audition.audio;
    assert_eq!(kept, AuditionOutput::Patch(phones()));
}

/// The workspace listening on a port of its own, and where to send to it.
fn osc_to(s: &mut Screen) -> (std::net::UdpSocket, u16) {
    let port = s.osc_port();
    (std::net::UdpSocket::bind("127.0.0.1:0").unwrap(), port)
}

/// Note 60 runs the action, as the MIDI page's row sets it.
fn midi_row(s: &mut Screen, action: OscControlAction) {
    let mut value = s.store().workspace().settings.midi_controls.clone();
    value.musical = true;
    value.controls.push(openlab_core::MidiControl {
        action,
        command: openlab_core::MidiCommand::NoteOn,
        byte1: openlab_core::ByteMatch::Is(60),
        byte2: openlab_core::ByteMatch::Any,
    });
    s.edit(Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::MidiControls {
            value: Box::new(value),
        },
    });
}

#[test]
fn flow_16_audition_rows_of_the_keyboard_osc_and_midi_pages_audition_in_show_mode_too() {
    let mut s = show();
    in_headphones(&mut s);
    go_to(&mut s, Page::Keys);
    let capture = |s: &mut Screen, name: &str, key: Key| {
        // The Tools menu's items are not drawn, but the row's field has the action's name too.
        let row = (s.h.query_all_by_label(words::transport_key(name)))
            .find(|n| n.accesskit_node().role() == Role::Label)
            .unwrap()
            .rect();
        let at = (s.h.query_all_by_label(words::CAPTURE))
            .map(|n| n.rect())
            .filter(|r| r.right() < row.left())
            .min_by(|a, b| {
                let far = |r: &eframe::egui::Rect| {
                    (r.center().y - row.center().y).abs() + (row.left() - r.right()) * 0.1
                };
                far(a).total_cmp(&far(b))
            });
        s.click_at(at.unwrap().center(), NONE);
        s.key(NONE, key);
        s.settle();
    };
    let keys = |s: &Screen| s.store().workspace().settings.hotkeys.clone();
    let before = keys(&s);
    capture(&mut s, "audition_go", Key::V);
    assert!(s.shows(&words::key_of_action("preview_selected")));
    assert_eq!(keys(&s), before, "a key already used is refused");
    capture(&mut s, "audition_preview", Key::K);
    assert_eq!(keys(&s), before, "a cue's too");
    capture(&mut s, "audition_go", Key::G);
    capture(&mut s, "audition_preview", Key::H);
    let named = |h: Option<Hotkey>| h.map(|h| h.key);
    assert_eq!(named(keys(&s).audition_go).as_deref(), Some("g"));
    assert_eq!(named(keys(&s).audition_preview).as_deref(), Some("h"));
    for page in [Page::OscControls, Page::MidiControls] {
        go_to(&mut s, page);
        for action in [
            OscControlAction::AuditionGo,
            OscControlAction::AuditionPreview,
        ] {
            assert!(s.shows(action.words()), "{page:?} has a row for {action:?}");
        }
    }
    done(&mut s);
    for (action, address) in [
        (OscControlAction::AuditionGo, "/try/go"),
        (OscControlAction::AuditionPreview, "/try/preview"),
    ] {
        s.edit(Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::OscControl {
                action,
                address: Some(address.into()),
            },
        });
    }
    midi_row(&mut s, OscControlAction::AuditionGo);
    s.plug("Keys", false);
    let osc = osc_to(&mut s);
    for show_mode in [false, true] {
        if show_mode {
            s.key(CTRL | Modifiers::SHIFT, Key::CloseBracket);
            s.until("Show Mode", |s| s.store().document.show_mode);
        }
        for way in ["key", "preview key", "OSC", "OSC preview", "MIDI"] {
            click(&mut s, RADIO);
            match way {
                "key" => s.key(NONE, Key::G),
                "preview key" => s.key(NONE, Key::H),
                "OSC" => send(&osc, "/try/go"),
                "OSC preview" => send(&osc, "/try/preview"),
                _ => s.play("Keys", &[0x90, 60, 100]),
            }
            // An OSC packet comes in its own time, not the device's.
            s.until(way, |s| auditions(s, RADIO));
            only_in_headphones(&mut s, way);
            quiet(&mut s);
        }
    }
}

#[test]
fn flow_17_panic_fades_and_cuts_show_and_audition_together_and_always_audition_stays_on() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, RAIN);
    s.key(NONE, Key::Space);
    in_time(&mut s, "it plays", |s| plays(s, RAIN));
    always(&mut s, true);
    click(&mut s, RADIO);
    s.key(NONE, Key::Space);
    in_time(&mut s, "the audition", |s| auditions(s, RADIO));
    s.click(strings::action(Action::ToggleSidebar));
    s.click(&strings::active_count_tab(2));
    // How many rows of Active Cues lead their times with the word.
    let lead = |s: &Screen, word: &str| {
        let words = s.drawn_words();
        let rows = words
            .iter()
            .filter(|w| w.0.starts_with(&format!("{word}  ")));
        rows.count()
    };
    assert_eq!(lead(&s, strings::AUDITIONING), 1);
    s.key(NONE, Key::Escape);
    s.settle();
    for id in [cue(201), cue(204)] {
        assert_eq!(s.store().state(id).state, WireCueState::Stopping);
    }
    let stopping = strings::state_title(WireCueState::Stopping);
    assert_eq!(
        lead(&s, &stopping),
        2,
        "the audition says it is stopping too"
    );
    assert_eq!(lead(&s, strings::AUDITIONING), 0);
    s.key(NONE, Key::Escape);
    in_time(&mut s, "both cut", |s| {
        said(s, RAIN).is_empty() && said(s, RADIO).is_empty()
    });
    assert_eq!(heard(&mut s), (0.0, 0.0));
    assert!(s.store().document.always_audition);
    assert!(footer(&s, "Headphones"));
}

/// A panic fades an Audition Preview as it does the rest: its mark stays until its sound has ended.
/// Beside it another audition and a cue of the show, whose own preview adds no second row of Active
/// Cues: the count over the list is the rows under it.
#[test]
fn a_panic_keeps_an_audition_previews_mark_until_its_sound_has_ended() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, RAIN);
    s.key(NONE, Key::Space);
    in_time(&mut s, "it plays", |s| plays(s, RAIN));
    click(&mut s, RAIN);
    s.key(ALT, Key::V);
    in_time(&mut s, "its preview", |s| auditions(s, RAIN));
    click(&mut s, RADIO);
    s.key(ALT, Key::Space);
    in_time(&mut s, "the audition", |s| auditions(s, RADIO));
    s.click(strings::action(Action::ToggleSidebar));
    s.click(&strings::active_count_tab(2));
    let words = s.drawn_words();
    let rows = |name: &str| words.iter().filter(|w| w.0 == name).count();
    assert_eq!((rows("1  Rain"), rows("4  Radio")), (1, 1));

    s.key(NONE, Key::Escape);
    s.advance(0.1);
    s.settle();
    let both = [cue(201), cue(204)];
    assert!(both.iter().all(|c| s.store().auditioning.contains(c)));
    assert!(s.store().previewing.contains(&cue(201)), "still heard");
    assert!(auditions(&s, RAIN) && auditions(&s, RADIO));
    in_time(&mut s, "gone with its sound", |s| {
        s.store().auditioning.is_empty() && s.store().previewing.is_empty()
    });
    assert_eq!(heard(&mut s), (0.0, 0.0));
}

/// A preview pressed again while a panic is fading it out plays afresh past the panic's end, and the
/// inspector's button offers to preview, not to stop.
#[test]
fn a_preview_pressed_again_during_a_panics_fade_plays() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, RADIO);
    s.click("Timing & Loops");
    s.key(ALT, Key::V);
    in_time(&mut s, "the preview", |s| auditions(s, RADIO));
    assert!(s.shows(strings::STOP_PREVIEW));
    s.key(NONE, Key::Escape);
    s.advance(0.1);
    s.settle();
    assert!(auditions(&s, RADIO), "still heard");
    assert!(!s.shows(strings::STOP_PREVIEW));
    s.key(ALT, Key::V);
    s.settle();
    assert!(s.shows(strings::STOP_PREVIEW));
    s.advance(2.0);
    only_in_headphones(&mut s, "past the panic's end");
    assert!(auditions(&s, RADIO));
}

/// The footer, a list window's too, and Warnings say which kinds go out in the show, with the kinds
/// whole in the least window, and name an audition patch whose device is not there.
#[test]
fn the_footer_and_warnings_name_what_goes_out_in_the_show_and_an_audition_patch_with_no_device() {
    let mut s = show();
    always(&mut s, true);
    // The engine answers a change first and says its warnings after.
    let says = |s: &mut Screen, words: &str| {
        s.until(words, |s| {
            let rows = warned(s, "Always audition is on");
            matches!(&rows[..], [row] if row.split_once('\n').is_some_and(|r| r.1 == words))
        });
    };
    says(&mut s, "Still going out in the show: audio.");
    in_headphones(&mut s);
    says(&mut s, "Audio goes to \u{201c}Headphones\u{201d}.");
    choose(&mut s, words::AUDITION_MIDI, words::AUDITION_OWN_PATCH);
    let network = words::AUDITION_NETWORK;
    choose(&mut s, network, words::AUDITION_OWN_DESTINATION);
    assert!(s.shows(&strings::footer_audition_in_show(
        "MIDI, network",
        Some("Headphones")
    )));
    let heads = "audio goes to \u{201c}Headphones\u{201d}";
    let desk = "Still going out in the show: MIDI, network";
    says(&mut s, &format!("{desk}; {heads}."));
    // A stage of the show is where the audience sees it, chosen or the cue's own.
    let own = openlab_core::Stage::new(openlab_core::StageId(uuid(1)), "Front", 640, 360);
    s.edit(Command::AddStage {
        index: 0,
        stage: own,
    });
    let row = openlab_core::AuditionRow::Video {
        value: AuditionVideo::Stage(openlab_core::StageId(uuid(1))),
    };
    let setting = WorkspaceSetting::Audition { row };
    s.edit(Command::SetWorkspaceSetting { setting });
    let kinds = "video, MIDI, network";
    assert!(s.shows(&strings::footer_audition_in_show(kinds, Some("Headphones"))));
    let all = format!("Still going out in the show: {kinds}; {heads}.");
    says(&mut s, &all);

    // Everything in the show, in the least window.
    choose(&mut s, words::AUDITION_AUDIO, words::AUDITION_OWN_PATCH);
    choose(&mut s, words::AUDITION_VIDEO, words::AUDITION_OWN_STAGE);
    choose(&mut s, words::AUDITION_TIMECODE, words::AUDITION_OWN_PATCH);
    choose(
        &mut s,
        words::AUDITION_PATCH_CUES,
        words::AUDITION_PATCH_ACT,
    );
    s.h.set_size(openlab_app::ui::window::MIN_SIZE);
    s.frame();
    s.frame();
    let all = "audio, video, MIDI, timecode, network, patches";
    let all = strings::footer_audition_in_show(all, None);
    let drawn: Vec<String> = s.drawn().into_iter().map(|(t, _)| t).collect();
    assert!(drawn.contains(&all), "{drawn:?}");
    tall(&mut s);

    let none = words::AUDITION_NONE;
    choose(&mut s, words::AUDITION_VIDEO, none);
    for row in [
        words::AUDITION_MIDI,
        words::AUDITION_TIMECODE,
        words::AUDITION_NETWORK,
    ] {
        choose(&mut s, row, none);
    }
    choose(
        &mut s,
        words::AUDITION_PATCH_CUES,
        words::AUDITION_PATCH_NOTHING,
    );
    in_headphones(&mut s);
    let device = || Some(SECOND.to_owned());
    s.request(Request::LoseDevice { device: device() }).unwrap();
    let away = strings::footer_audition_away("Headphones");
    in_time(&mut s, "the footer says so", |s| footer(s, &away));
    let rows = warned(&s, "\u{201c}Headphones\u{201d} cannot be used now");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].contains(SECOND_NAME), "{rows:?}");
    s.request(Request::RestoreDevice { device: device() })
        .unwrap();
    in_time(&mut s, "and back", |s| footer(s, "Headphones"));
}

/// In a new show a cue with a picture auditions in a window for its stage, which opens by itself;
/// closed, the Audition page's button opens it again. The stage host draws it.
#[test]
fn flow_13_a_picture_auditions_in_a_window_and_the_audition_pages_button_opens_it_again() {
    if common::stage_host().is_none() {
        return common::skip("openlab-stage is not built beside the test engine");
    }
    let mut s = Screen::workspace_with_display();
    s.menu(menu::CUES, &menu::new_cue("text"));
    s.settle();
    let made = s.store().workspace().cue_lists[0].cues[0].id;
    let open = |s: &Screen| s.store().stages.iter().any(|e| e.audition_window);
    assert!(!open(&s));
    s.key(ALT, Key::Space);
    in_time(&mut s, "its window opens by itself", open);
    assert!(s.store().auditioning.contains(&made));
    let key = s.window().key;
    let close = Request::SetAuditionWindows {
        open: false,
        every: false,
    };
    s.h.state_mut().client.tell(key, close);
    in_time(&mut s, "closed", |s| !open(s));
    assert!(s.store().auditioning.contains(&made), "the cue runs on");
    go_to(&mut s, Page::Audition);
    s.click(words::AUDITION_WINDOWS);
    in_time(&mut s, "the button opens it", open);
    assert_eq!(s.window().settings.problem, None);
}

/// Flow 18, what a machine without Windows can tell: Alt-Space is taken out of the input as
/// Audition GO, nothing of it is left for a menu or a field, a held one is one GO, and the Tools
/// items show the workspace's keys and act.
#[test]
fn flow_18_alt_space_is_audition_go_once_and_the_tools_items_show_the_keys() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, RADIO);
    s.key_down(ALT, Key::Space, false);
    for _ in 0..5 {
        s.key_down(ALT, Key::Space, true);
    }
    s.settle();
    in_time(&mut s, "one audition", |s| auditions(s, RADIO));
    assert_eq!(s.store().auditioning.len(), 1);
    assert_eq!(s.standby().as_deref(), Some(STOP_RAIN), "one GO");
    quiet(&mut s);
    click(&mut s, RADIO);
    let go = strings::action(Action::AuditionGo);
    let preview = strings::action(Action::AuditionPreview);
    s.click(menu::TOOLS);
    let drawn: Vec<String> = s.drawn_words().into_iter().map(|w| w.0).collect();
    for keys in ["Alt+Space", "Alt+V"] {
        assert!(drawn.iter().any(|w| w == keys), "{keys} in {drawn:?}");
    }
    s.key(NONE, Key::Escape);
    s.menu(menu::TOOLS, preview);
    in_time(&mut s, "the item previews", |s| auditions(s, RADIO));
    assert_eq!(s.standby().as_deref(), Some(RADIO));
    quiet(&mut s);
    s.menu(menu::TOOLS, go);
    in_time(&mut s, "the item goes", |s| auditions(s, RADIO));
}

/// With "key up before the next GO" on, Audition GO's key is held to it as GO's is, whatever its
/// letter.
#[test]
fn audition_go_waits_for_its_key_to_come_up_where_the_workspace_asks_for_that() {
    let mut s = show();
    s.edit(Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::GoNeedsKeyUp { value: true },
    });
    let g = openlab_app::ui::keys::hotkey(Key::G, NONE);
    s.edit(Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::Hotkey {
            key: TransportKey::AuditionGo,
            value: g,
        },
    });
    click(&mut s, RAIN);
    s.key_down(NONE, Key::G, false);
    s.settle();
    s.key_down(NONE, Key::G, false);
    s.until("a GO", |s| s.standby().as_deref() != Some(RAIN));
    assert_eq!(s.standby().as_deref(), Some(THUNDER), "one GO");
    s.key(NONE, Key::G);
    s.settle();
    s.key(NONE, Key::G);
    s.until("up, then down again", |s| {
        s.standby().as_deref() != Some(THUNDER)
    });
}

/// A key map that comes in with a default key a cue here has: the cue keeps it, that action gets
/// none, the rest comes in and the settings window says so.
#[test]
fn an_imported_key_map_leaves_a_cues_hotkey_to_the_cue_and_brings_the_rest() {
    let mut s = show();
    go_to(&mut s, Page::Keys);
    let file = s.dir.path().join("keys.openlabsettings");
    s.picks.borrow_mut().push_back(file.clone());
    s.click(words::EXPORT);
    s.until("the file", |_| file.is_file());
    let set = |key, value| Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::Hotkey { key, value },
    };
    let alt_v = openlab_app::ui::keys::hotkey(Key::V, ALT);
    s.edit(set(TransportKey::AuditionPreview, None));
    let g = openlab_app::ui::keys::hotkey(Key::G, NONE);
    s.edit(set(TransportKey::Go, g));
    let mut triggers = s.store().cue(cue(201)).unwrap().triggers.clone();
    triggers.hotkey = alt_v.clone();
    s.edit(Command::SetCueProperty {
        id: cue(201),
        property: openlab_core::CueProperty::Triggers { value: triggers },
    });
    s.picks.borrow_mut().push_back(file);
    s.click(words::IMPORT);
    s.choose_in_menu(&[words::FROM_FILE]);
    s.until("the import sheet", |s| s.shows(words::IMPORT_KEYS));
    s.click(words::group(
        openlab_app::ui::settings::transfer::Group::Keys,
    ));
    s.click(words::IMPORT_GO);
    s.settle();
    let keys = s.store().workspace().settings.hotkeys.clone();
    let default = openlab_core::TransportHotkeys::default();
    assert_eq!(keys.go, default.go);
    assert_eq!(keys.audition_go, default.audition_go);
    assert_eq!(keys.audition_preview, None);
    assert_eq!(s.store().cue(cue(201)).unwrap().triggers.hotkey, alt_v);
    assert!(s.shows(&words::keys_left(1)));
}

/// A cue on G that stops when its key comes up, beside Audition GO on Alt+G: letting go of G stops
/// the cue, for the key coming up lets go of what it started. With "key up before the next GO" on,
/// Alt let go before G leaves Audition GO ready for the next press all the same.
#[test]
fn a_key_let_go_ends_what_it_started_where_audition_go_is_the_same_letter_with_alt() {
    let mut s = show();
    let key = openlab_app::ui::keys::hotkey;
    s.edit(Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::Hotkey {
            key: TransportKey::AuditionGo,
            value: key(Key::G, ALT),
        },
    });
    let mut triggers = s.store().cue(cue(204)).unwrap().triggers.clone();
    triggers.hotkey = key(Key::G, NONE);
    s.edit(Command::SetCueProperty {
        id: cue(204),
        property: openlab_core::CueProperty::Triggers { value: triggers },
    });
    s.edit(Command::SetCueProperty {
        id: cue(204),
        property: openlab_core::CueProperty::SecondTriggerOnRelease { value: true },
    });
    s.edit(Command::SetCueProperty {
        id: cue(204),
        property: openlab_core::CueProperty::SecondTrigger {
            value: openlab_core::SecondTrigger::HardStop,
        },
    });
    s.key_down(NONE, Key::G, false);
    in_time(&mut s, "it plays while the key is down", |s| {
        plays(s, RADIO)
    });
    s.key_up(NONE, Key::G);
    s.frame();
    s.settle();
    in_time(&mut s, "it stops as the key comes up", |s| {
        said(s, RADIO).is_empty()
    });

    s.edit(Command::SetWorkspaceSetting {
        setting: WorkspaceSetting::GoNeedsKeyUp { value: true },
    });
    click(&mut s, RAIN);
    for next in [THUNDER, STOP_RAIN] {
        s.key_down(ALT, Key::G, false);
        s.key_up(NONE, Key::G);
        s.frame();
        s.until("one GO", |s| s.standby().as_deref() == Some(next));
    }
}

/// Whether the GO button's face is drawn in the blue of auditions.
fn go_is_blue(s: &Screen) -> bool {
    use eframe::egui::Shape;
    let at = s.window().go_button.center();
    let blue = openlab_app::ui::theme::Look::of(true).go_audition;
    s.h.output().shapes.iter().any(|clipped| {
        matches!(&clipped.shape, Shape::Rect(drawn) if drawn.fill == blue && drawn.rect.contains(at))
    })
}

/// The GO button reads as auditioning.
fn go_auditions(s: &Screen) -> bool {
    s.go_button().accesskit_node().value().is_some()
}

/// GO pressed right after Always Audition is ticked, with an engine too busy to have answered,
/// auditions; right after it is unticked it plays in the show. The window says so at once.
#[test]
#[cfg_attr(not(unix), ignore = "stopping the engine needs Unix signals")]
fn go_straight_after_always_audition_is_switched_goes_where_the_window_says() {
    let mut s = show();
    in_headphones(&mut s);
    for on in [true, false] {
        click(&mut s, RADIO);
        let paused = s.pause_engine();
        s.click(menu::TOOLS);
        let item =
            (s.h.query_all_by_label_contains(menu::ALWAYS_AUDITION)
                .next())
            .unwrap()
            .rect()
            .center();
        s.click_at(item, NONE);
        let shown = (go_auditions(&s), footer(&s, "Headphones"));
        s.key_unanswered(NONE, Key::Space);
        drop(paused);
        s.settle();
        assert_eq!(shown, (on, on), "before the engine answered");
        in_time(&mut s, "it started", |s| !said(s, RADIO).is_empty());
        let (in_house, in_phones) = heard(&mut s);
        assert_eq!((in_house > 0.05, in_phones > 0.05), (!on, on));
        assert_eq!(s.store().document.always_audition, on);
        quiet(&mut s);
    }
}

/// While always audition is on a cart tile's start button still plays its cue in the show, and the
/// cart's GO, which is the app's own, auditions it.
#[test]
fn a_cart_tiles_start_button_plays_in_the_show_while_always_audition_is_on() {
    let mut s = show();
    in_headphones(&mut s);
    always(&mut s, true);
    s.click(strings::action(Action::ToggleSidebar));
    s.click(strings::NEW_CART);
    s.settle();
    let at = s.at(&strings::empty_tile(1, 1)).center();
    let file = s.dir.path().join("Audition/media/d.wav");
    s.drop_files_at(at, &[file]);
    let place = openlab_core::CartPosition { row: 1, column: 1 };
    let on_tile =
        |s: &Screen| openlab_app::cues::cart_cue(s.store(), s.window().list, place).map(|c| c.id);
    s.until("the tile's cue", |s| {
        on_tile(s).is_some_and(|id| s.store().state(id).state == WireCueState::Idle)
    });
    let id = on_tile(&s).unwrap();
    let title = openlab_app::cues::title(s.store(), s.store().cue(id).unwrap());

    s.click(&strings::start_tile(&title));
    s.settle();
    let (in_house, in_phones) = heard(&mut s);
    assert_eq!(s.store().state(id).state, WireCueState::Running);
    assert!(s.store().auditioning.is_empty());
    assert!(in_house > 0.05 && in_phones == 0.0);
    quiet(&mut s);

    s.click_at(s.row(&title).center(), NONE);
    s.settle();
    s.key(NONE, Key::Space);
    only_in_headphones(&mut s, "the cart's GO");
    assert!(s.store().auditioning.contains(&id));
}

/// A Start aimed at a cue list, auditioned (flow S13 of the cues aimed at lists): the cue standing by
/// there is heard in the headphones alone, that list moves on as by an audition GO on it, and what plays
/// in the show plays on.
#[test]
fn s13_an_auditioned_start_of_a_list_is_an_audition_go_there() {
    let mut s = show();
    in_headphones(&mut s);
    let list = openlab_core::CueListId(uuid(900));
    s.edit(Command::AddCueList {
        index: 1,
        id: list,
        name: "Effects".into(),
    });
    let sound = s.store().workspace().find_cue(cue(201)).unwrap().clone();
    for (index, (n, name)) in [(901, "Hail"), (902, "Wind")].into_iter().enumerate() {
        let parent = None;
        s.edit(Command::AddCue {
            at: openlab_core::Position {
                list,
                parent,
                index,
            },
            cue: openlab_core::Cue {
                id: cue(n),
                number: None,
                name: name.into(),
                ..sound.clone()
            },
            auto_number: false,
        });
    }
    s.edit(Command::SetCueProperty {
        id: cue(207),
        property: openlab_core::CueProperty::Target {
            value: Some(list.as_target()),
        },
    });
    s.settle();
    click(&mut s, START_RAIN);
    s.menu(menu::TOOLS, strings::action(Action::AuditionGo));
    in_time(&mut s, "the audition", |s| {
        s.store().auditioning.contains(&cue(901))
    });
    assert_eq!(s.store().playhead(list), Some(cue(902)));
    only_in_headphones(&mut s, "the list's cue");

    // Beside it, a cue of the show.
    click(&mut s, DOOR);
    click(&mut s, RAIN);
    s.key(NONE, Key::Space);
    in_time(&mut s, "Rain in the show", |s| plays(s, RAIN));
    click(&mut s, START_RAIN);
    s.menu(menu::TOOLS, strings::action(Action::AuditionGo));
    in_time(&mut s, "the next audition", |s| {
        s.store().auditioning.contains(&cue(902))
    });
    assert!(plays(&s, RAIN), "it plays on");
    let (in_house, in_phones) = heard(&mut s);
    assert!(in_house > 0.05 && in_phones > 0.05);
}

/// An Audition Preview's row of Active Cues says what it is and is moved by it; only it moves.
#[test]
fn scrubbing_flow_10_an_auditioned_cue_has_a_row_that_says_so_and_moves() {
    let mut s = show();
    in_headphones(&mut s);
    click(&mut s, RAIN);
    s.key(ALT, Key::V);
    in_time(&mut s, "its preview", |s| auditions(s, RAIN));
    s.advance(3.0);
    s.click(strings::action(Action::ToggleSidebar));
    s.click(&strings::active_count_tab(1));
    let words = s.active_words(RAIN);
    assert!(words.starts_with(strings::AUDITIONING), "{words}");
    let cell = s.scrub_cell(RAIN);
    s.button(Screen::along(cell, 0.3), true);
    s.point(Screen::along(cell, 0.7));
    assert!(s.scrub_line(RAIN).is_some_and(|l| (l - 0.7).abs() < 0.015));
    s.button(Screen::along(cell, 0.7), false);
    s.settle();
    s.advance(0.1);
    // The sound is 30 s long.
    let at = s.store().progress.get(&cue(201)).map(|p| p.elapsed);
    assert!(at.is_some_and(|at| (at - 21.1).abs() < 0.4), "{at:?}");
    assert_eq!(s.store().state(cue(201)).state, WireCueState::Idle);
    assert_eq!(heard(&mut s).0, 0.0, "nothing in the house");
}
