// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

//! Workspace templates (WS-05) through the app's own windows, over the real engine: the flows of
//! the macOS app's TemplateTests, by the same names, then what each surface does at its edges.

mod common;

use std::path::PathBuf;

use common::{Look, Screen, wav};
use eframe::egui::{self, Key, Modifiers, Rect, Role, pos2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use openlab_app::client::DocKey;
use openlab_app::processes::{Processes as _, SystemProcesses, read_info};
use openlab_app::store::Store;
use openlab_app::strings::{self, menu, settings as pages, templates as words};
use openlab_app::ui::actions::Action;
use openlab_app::ui::window::{LAUNCHER_LEAST, MIN_SIZE};
use openlab_core::protocol::{Request, ResultData, WireProblem};
use openlab_core::{Command, CueKind, CueListId, MediaRef, PatchMapping};

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers {
    ctrl: cfg!(not(target_os = "macos")),
    mac_cmd: cfg!(target_os = "macos"),
    ..Modifiers::COMMAND
};
const CTRL_SHIFT: Modifiers = Modifiers {
    shift: true,
    ..CTRL
};
const LONG: &str = "The Extraordinarily Long Running Regional Touring Production of the Winter Pantomime Season 2026";
/// Told from [`LONG`] by its end only.
const ALIKE: &str = "The Extraordinarily Long Running Regional Touring Production of the Winter Pantomime Season 2027";

fn folder(s: &Screen) -> PathBuf {
    openlab_engine::persist::AppDirs::new(s.dir.path()).templates_dir()
}

fn file(s: &Screen, name: &str) -> PathBuf {
    folder(s).join(format!("{name}.openlab"))
}

/// The middle of what is drawn with this role and name, the one drawn last (on top).
fn on_top(s: &Screen, role: Role, name: &str) -> Option<Rect> {
    let all = s.h.query_all_by_role_and_label(role, name);
    all.last().map(|n| n.rect())
}

fn press(s: &mut Screen, name: &str) {
    let at = on_top(s, Role::Button, name).unwrap_or_else(|| panic!("no {name} button"));
    s.click_at(at.center(), NONE);
}

/// Whether the button drawn last with this name can be pressed.
fn enabled(s: &Screen, name: &str) -> bool {
    let all = s.h.query_all_by_role_and_label(Role::Button, name);
    let node = all.last().unwrap_or_else(|| panic!("no {name} button"));
    !node.accesskit_node().is_disabled()
}

/// A template's tile, once it is listed; `title` with its marks.
fn tile(s: &mut Screen, title: &str) -> Rect {
    s.until(&format!("the tile {title}"), |s| {
        on_top(s, Role::Button, title).is_some()
    });
    on_top(s, Role::Button, title).unwrap()
}

fn pick(s: &mut Screen, title: &str) {
    let at = tile(s, title);
    s.click_at(at.center(), NONE);
}

/// Types a template's name over what the save sheet or the rename box holds.
fn name_it(s: &mut Screen, field: &str, name: &str) {
    let at = on_top(s, Role::TextInput, field).expect("the name's field");
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.key(NONE, Key::Backspace);
    s.type_text(name);
}

fn saving(s: &mut Screen) -> bool {
    s.shows(words::SAVE_REPLACE)
}

fn save_as(s: &mut Screen, name: &str) {
    s.menu(menu::FILE, menu::SAVE_AS_TEMPLATE);
    s.until("the sheet", saving);
    // It opens with the caret in the name.
    s.type_text(name);
    assert!(enabled(s, strings::SAVE));
    press(s, strings::SAVE);
    s.until("the sheet closes", |s| !saving(s));
}

/// A command of the first workspace's File menu, whichever others are drawn over it.
fn from_file_menu(s: &mut Screen, path: &[&str]) {
    let all = s.h.query_all_by_label(menu::FILE);
    let at = all.map(|n| n.rect().center());
    let at = at.min_by(|a, b| a.to_vec2().length().total_cmp(&b.to_vec2().length()));
    s.click_at(at.expect("the menu"), NONE);
    for item in path {
        let at = in_menu(s, item).expect("the item").center();
        s.click_at(at, NONE);
    }
    s.settle();
}

/// Where an open menu has an item, whatever key stands beside its words.
fn in_menu(s: &Screen, item: &str) -> Option<Rect> {
    let all = s.h.query_all_by_label_contains(item).map(|n| n.rect());
    let over = |r: &Rect| {
        let layer = s.h.ctx.layer_id_at(r.center());
        layer.is_some_and(|l| l.order == egui::Order::Foreground)
    };
    all.filter(over).last()
}

fn manage(s: &mut Screen) {
    from_file_menu(s, &[menu::TEMPLATES, menu::MANAGE_TEMPLATES]);
    s.until("the manager", |s| s.shows(words::SET_DEFAULT));
}

fn set_default(s: &mut Screen, title: &str) {
    manage(s);
    pick(s, title);
    press(s, words::SET_DEFAULT);
    tile(s, &format!("{title} {}", words::MARK_DEFAULT));
    press(s, words::DONE);
}

fn count(s: &Screen) -> usize {
    s.h.state().windows().len()
}

fn store(s: &Screen, at: usize) -> &Store {
    let app = s.h.state();
    &app.client.doc(app.windows()[at].key).unwrap().store
}

/// Does `ask` and gives the place of the workspace window it opened.
fn opening(s: &mut Screen, ask: impl FnOnce(&mut Screen)) -> usize {
    let before = count(s);
    ask(s);
    s.until("another workspace", |s| count(s) == before + 1);
    before
}

fn new_from(s: &mut Screen, title: &str) -> usize {
    s.key(CTRL_SHIFT, Key::N);
    pick(s, title);
    opening(s, |s| press(s, words::SELECT))
}

fn lists(store: &Store) -> Vec<String> {
    let lists = store.workspace().cue_lists.iter();
    lists.map(|l| l.name.clone()).collect()
}

fn cues(store: &Store) -> Vec<openlab_core::CueId> {
    store.workspace().cues().map(|c| c.id).collect()
}

fn notices(s: &Screen, at: usize) -> Vec<String> {
    let app = s.h.state();
    let doc = app.client.doc(app.windows()[at].key).unwrap();
    doc.notices.iter().cloned().collect()
}

fn ask(s: &mut Screen, doc: DocKey, request: Request) -> Option<ResultData> {
    let call = s.h.state_mut().client.request(doc, request);
    let mut answer = None;
    s.until("the answer", |_| {
        answer = answer.take().or_else(|| call.take());
        answer.is_some()
    });
    answer.unwrap().unwrap().data
}

fn mapping(s: &mut Screen, doc: DocKey) -> Option<PatchMapping> {
    match ask(s, doc, Request::ListPatchMappings) {
        Some(ResultData::PatchMappings { patches }) => patches[0].mapping.clone(),
        other => panic!("{other:?}"),
    }
}

/// A workspace whose first cue, a long Wait, plays.
fn playing() -> Screen {
    let mut s = Screen::workspace();
    s.add_waits(&[600.0, 600.0]);
    s.key(NONE, Key::Space);
    s.advance(0.5);
    assert!(s.store().is_playing());
    s
}

fn show_mode(s: &mut Screen) {
    s.menu(menu::VIEW, menu::SHOW_MODE);
    s.until("Show Mode", |s| s.store().document.show_mode);
}

#[test]
fn flow_1_save_and_reuse() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    s.edit(Command::AddCueList {
        id: CueListId(uuid::Uuid::from_u128(77)),
        name: "Interval".into(),
        index: 1,
    });
    let mut fade = openlab_app::cues::new_cue("fade", s.store().workspace(), None).unwrap();
    fade.number = None;
    if let CueKind::Fade { duration, .. } = &mut fade.kind {
        *duration = 7.0;
    }
    s.edit(Command::SetCueTemplate {
        kind: "fade".into(),
        template: Some(Box::new(fade)),
    });
    let doc = s.window().key;
    let patch = s.store().workspace().patches[0].id;
    let device = mapping(&mut s, doc).unwrap().device;
    let chosen = PatchMapping {
        device,
        channels: vec![1, 0],
        system: false,
    };
    ask(
        &mut s,
        doc,
        Request::SetPatchMapping {
            patch,
            mapping: Some(chosen.clone()),
        },
    );
    assert!(s.store().document.dirty);
    let title = s.h.state().client.docs()[0].name().to_owned();

    save_as(&mut s, "House");
    assert_eq!(s.h.state().client.docs()[0].name(), title);
    assert!(s.store().document.dirty, "the unsaved mark stays");
    assert_eq!(s.store().document.path, None);

    let copy = new_from(&mut s, "House");
    s.until("the chooser closes", |s| !s.shows(words::NEW_TITLE));
    let made = store(&s, copy);
    assert_eq!(made.document.path, None);
    assert!(!made.document.dirty);
    assert_eq!(lists(made), lists(s.store()));
    assert_eq!(lists(made).len(), 2);
    assert_eq!(cues(made), cues(s.store()));
    let fade = openlab_app::cues::new_cue("fade", made.workspace(), None).unwrap();
    assert!(matches!(fade.kind, CueKind::Fade { duration, .. } if duration == 7.0));
    let key = s.h.state().windows()[copy].key;
    assert_eq!(mapping(&mut s, key), Some(chosen));
}

#[test]
fn flow_2_replace() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    save_as(&mut s, "House");
    let first = std::fs::read(file(&s, "House")).unwrap();
    s.add_waits(&[2.0]);

    s.menu(menu::FILE, menu::SAVE_AS_TEMPLATE);
    s.until("the sheet", saving);
    assert!(!enabled(&s, strings::SAVE), "no name yet");
    name_it(&mut s, words::NAME, "a/b");
    s.key(NONE, Key::Enter);
    s.until("the reason", |s| s.shows("That name cannot be used."));
    assert!(saving(&mut s));

    // Picking the template fills its name; the same name in other case asks too.
    pick(&mut s, "House");
    assert!(!s.shows("That name cannot be used."));
    for (name, answer) in [("House", strings::CANCEL), ("HOUSE", words::REPLACE)] {
        name_it(&mut s, words::NAME, name);
        press(&mut s, strings::SAVE);
        s.until("the question", |s| s.shows(words::REPLACE_TITLE));
        assert_eq!(std::fs::read(file(&s, "House")).unwrap(), first);
        press(&mut s, answer);
        s.until("it is answered", |s| !s.shows(words::REPLACE_TITLE));
        if answer == strings::CANCEL {
            assert!(saving(&mut s), "Cancel leaves the sheet and the template");
            assert_eq!(std::fs::read(file(&s, "House")).unwrap(), first);
        }
    }
    s.until("the sheet closes", |s| !saving(s));
    let copy = new_from(&mut s, "House");
    assert_eq!(cues(store(&s, copy)).len(), 2, "the template was replaced");
}

/// Esc with the replace question up is its Cancel, and the panic's; the sheet stays for the next.
#[test]
fn esc_takes_the_replace_question_away_then_the_save_sheet_and_panics() {
    let mut s = playing();
    save_as(&mut s, "House");
    s.menu(menu::FILE, menu::SAVE_AS_TEMPLATE);
    s.until("the sheet", saving);
    s.type_text("House");
    s.key(NONE, Key::Enter);
    s.until("the question", |s| s.shows(words::REPLACE_TITLE));
    s.key(NONE, Key::Escape);
    assert!(!s.shows(words::REPLACE_TITLE));
    assert!(saving(&mut s));
    s.key(NONE, Key::Escape);
    assert!(!saving(&mut s));
    s.advance(0.1);
    assert!(!s.store().is_playing(), "two taps are the hard stop");
}

#[test]
fn flow_3_default() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0, 2.0]);
    save_as(&mut s, "House");
    set_default(&mut s, "House");
    let saved = cues(s.store());
    close_unsaved(&mut s);
    let copied = words::copy_of("House");
    s.until("New names the default", |s| {
        s.drawn_words().iter().any(|(w, ..)| *w == copied)
    });
    // The launcher's New, then Ctrl+N; each copy is unmodified, so closing it asks nothing.
    for by_key in [false, true] {
        opening(&mut s, |s| {
            if by_key {
                s.key(CTRL, Key::N);
            } else {
                s.click(strings::LAUNCH_NEW);
            }
        });
        assert_eq!(cues(s.store()), saved);
        s.key(CTRL, Key::W);
        s.until("the launcher", |s| count(s) == 0);
    }
    templates_tab(&mut s);
    s.until("the templates", |s| s.shows("House"));
    s.click(words::LAUNCHER_MANAGE);
    s.until("the manager", |s| s.shows(words::SET_DEFAULT));
    pick(&mut s, words::BLANK);
    press(&mut s, words::SET_DEFAULT);
    tile(&mut s, &format!("{} {}", words::BLANK, words::MARK_DEFAULT));
    press(&mut s, words::DONE);
    opening(&mut s, |s| s.key(CTRL, Key::N));
    assert!(cues(s.store()).is_empty());
    set_default(&mut s, "House");
    s.key(CTRL, Key::Q);
    s.until("the app has ended", |s| s.h.state().has_ended());
    // Its engine writes the settings on a thread, all of them before it takes this file away.
    let engine = common::launch(s.dir.path()).info_path();
    s.wait_unframed("the engine has ended", |_| !engine.exists());

    // "New workspace" at launch opens a copy too.
    let from = folder(&s);
    let dir = tempfile::tempdir().unwrap();
    let support = dir.path().join("openLab");
    let to = support.join("Templates");
    std::fs::create_dir_all(&to).unwrap();
    std::fs::copy(from.join("House.openlab"), to.join("House.openlab")).unwrap();
    let settings = from.with_file_name("settings.json");
    std::fs::copy(settings, support.join("settings.json")).unwrap();
    drop(s);
    let mut prefs = openlab_app::prefs::Prefs::load(dir.path());
    prefs.set_launch(openlab_app::prefs::Launch::NewBlank);
    let mut s = Screen::with(Look::default(), dir);
    s.until("a workspace", |s| count(s) == 1);
    assert_eq!(cues(s.store()).len(), 2);
}

#[test]
fn flow_4_default_gone_while_a_cue_plays() {
    let mut s = playing();
    save_as(&mut s, "House");
    set_default(&mut s, "House");
    std::fs::remove_file(file(&s, "House")).unwrap();

    let blank = opening(&mut s, |s| s.key(CTRL, Key::N));
    assert!(cues(store(&s, blank)).is_empty());
    // What happened, by the name the lists have for it, then the template, once.
    let opened = format!("{} opened", words::BLANK);
    s.until("its footer names the template", |s| {
        let said = notices(s, blank);
        said.iter()
            .any(|n| n.starts_with(&opened) && n.matches("House").count() == 1)
    });
    assert_eq!(notices(&s, blank).len(), 1, "once");
    // Its Warnings row says what to do, then what happened: not one thing twice.
    let rows = openlab_app::ui::warnings::rows(store(&s, blank));
    let row = rows.iter().find(|r| r.title.contains("Organize Templates"));
    let row = row.expect("the row");
    assert!(!row.title.contains(words::BLANK) && !row.title.contains("blank"));
    assert_eq!(row.detail, notices(&s, blank)[0]);
    s.advance(1.0);
    assert!(s.store().is_playing(), "the cue goes on playing");
    assert!(s.h.state().question().is_none());
}

#[test]
fn flow_5_damaged() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    save_as(&mut s, "House");
    std::fs::write(file(&s, "Broken"), "not a show").unwrap();

    manage(&mut s);
    let broken = format!("Broken {}", words::MARK_INVALID);
    pick(&mut s, &broken);
    assert!(!enabled(&s, words::SET_DEFAULT));
    assert!(enabled(&s, strings::action(Action::Delete)));
    press(&mut s, words::DONE);

    s.key(CTRL_SHIFT, Key::N);
    pick(&mut s, &broken);
    assert!(
        !enabled(&s, &broken),
        "drawn faint, and a press does nothing"
    );
    assert!(!enabled(&s, words::SELECT));
    press(&mut s, strings::CANCEL);
    // Greyed in the File menu too.
    s.click(menu::FILE);
    for item in [menu::TEMPLATES, menu::TEMPLATES_NEW] {
        let at = s.menu_item(item).rect().center();
        s.click_at(at, NONE);
    }
    s.settle();
    assert!(!enabled(&s, &broken));
    let copy = opening(&mut s, |s| {
        let at = s.menu_item("House").rect().center();
        s.click_at(at, NONE);
    });
    assert_eq!(cues(store(&s, copy)).len(), 1);
}

#[test]
fn flow_6_rename_and_delete() {
    let delete = strings::action(Action::Delete);
    let mut s = Screen::workspace();
    save_as(&mut s, "House");
    save_as(&mut s, "Other");
    set_default(&mut s, "House");
    manage(&mut s);
    pick(&mut s, words::BLANK);
    assert!(!enabled(&s, words::RENAME));
    assert!(!enabled(&s, delete));

    let house = format!("House {}", words::MARK_DEFAULT);
    pick(&mut s, &house);
    press(&mut s, words::RENAME);
    s.until("the box", |s| s.shows(&words::rename_title("House")));
    // It opens with the name selected, ready to be typed over.
    s.type_text("other");
    s.key(NONE, Key::Enter);
    s.until("refused", |s| {
        s.shows("A template with that name already exists.")
    });
    s.type_text("Studio");
    s.key(NONE, Key::Enter);
    s.until("it is renamed", |s| !s.shows(&words::rename_title("House")));
    let studio = format!("Studio {}", words::MARK_DEFAULT);
    tile(&mut s, &studio);
    assert!(enabled(&s, delete), "the renamed one stays selected");

    press(&mut s, delete);
    assert!(s.shows(words::DELETE_TITLE), "Delete asks first");
    s.until_stages(true);
    press(&mut s, strings::CANCEL);
    assert!(!s.shows(words::DELETE_TITLE));
    s.until_stages(false);
    assert!(file(&s, "Studio").exists(), "Cancel keeps it");
    press(&mut s, delete);
    press(&mut s, delete);
    let blank = format!("{} {}", words::BLANK, words::MARK_DEFAULT);
    tile(&mut s, &blank);
    assert!(!file(&s, "Studio").exists());
    assert!(!s.shows("Studio"));
}

#[test]
fn flow_7_media() {
    let mut s = Screen::workspace();
    let sounds = s.dir.path().join("sounds");
    std::fs::create_dir_all(&sounds).unwrap();
    let sound = sounds.join("a.wav");
    wav(&sound, 2.0);
    s.drop_files(std::slice::from_ref(&sound));
    s.until("the cue", |s| s.store().durations.len() == 1);
    let id = cues(s.store())[0];
    save_as(&mut s, "House");
    close_unsaved(&mut s);
    from_launcher(&mut s, "House");
    let media = s.store().cue(id).unwrap().kind.media().cloned();
    assert_eq!(media, Some(MediaRef::new(sound.to_str().unwrap())));
    s.until("it is read", |s| s.store().durations.len() == 1);
    assert!(s.store().problems(id).is_empty());
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| count(s) == 0);

    let moved = s.dir.path().join("moved");
    std::fs::rename(&sounds, &moved).unwrap();
    from_launcher(&mut s, "House");
    s.until("the cue shows broken", |s| {
        let problems = s.store().problems(id);
        (problems.iter()).any(|p| matches!(p, WireProblem::MediaMissing { .. }))
    });
    s.menu(menu::TOOLS, menu::FIND_MISSING);
    s.picks.borrow_mut().push_back(moved);
    s.click(strings::MISSING_CHOOSE);
    s.until("the search", |s| s.shows(&strings::missing_found(1, 1)));
    s.click(pages::RELINK);
    s.until("relinking fixes it", |s| s.store().problems(id).is_empty());
}

/// Closes the one workspace open without saving it.
fn close_unsaved(s: &mut Screen) {
    s.key(CTRL, Key::W);
    s.until("the question", |s| s.shows(strings::DONT_SAVE));
    press(s, strings::DONT_SAVE);
    s.until("the launcher", |s| count(s) == 0);
}

fn from_launcher(s: &mut Screen, title: &str) {
    templates_tab(s);
    s.until("the template", |s| s.shows(title));
    s.click(title);
    opening(s, |s| s.click(words::LAUNCHER_CREATE));
}

/// The launcher at its least size, with a House template and twenty more.
fn launcher_with_many() -> Screen {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    save_as(&mut s, "House");
    for n in 10..30 {
        std::fs::copy(file(&s, "House"), file(&s, &format!("Spare {n}"))).unwrap();
    }
    close_unsaved(&mut s);
    s.h.set_size(LAUNCHER_LEAST);
    s.frame();
    s
}

fn templates_tab(s: &mut Screen) {
    let all = s.h.query_all_by_label(words::LAUNCHER_TAB);
    let at = all.last().expect("the tab").rect().center();
    s.click_at(at, NONE);
}

#[test]
fn flow_8_launcher_and_narrow_window() {
    let mut s = launcher_with_many();
    assert!(!enabled(&s, words::LAUNCHER_OPEN), "no recent to open");
    templates_tab(&mut s);
    // All of them: a list asked for while they were copied holds some, and grows as it is scrolled.
    s.until("the templates", |s| {
        let listed = |n| {
            s.h.query_all_by_label(&format!("Spare {n}"))
                .next()
                .is_some()
        };
        (10..30).all(listed)
    });

    let whole = Rect::from_min_size(pos2(0.0, 0.0), LAUNCHER_LEAST);
    let tabs = [strings::LAUNCHER_RECENT, words::LAUNCHER_TAB].map(|t| s.at(t));
    let organize = s.at(words::LAUNCHER_MANAGE);
    let create = s.at(words::LAUNCHER_CREATE);
    for rect in tabs.into_iter().chain([organize, create]) {
        assert!(whole.contains_rect(rect), "{rect:?}");
    }
    assert!(!tabs[1].intersects(organize));
    let drawn = s.drawn_words();
    for text in [
        strings::LAUNCHER_RECENT,
        words::LAUNCHER_TAB,
        words::LAUNCHER_MANAGE,
        words::LAUNCHER_CREATE,
    ] {
        assert!(drawn.iter().any(|(w, ..)| w == text), "{text} is whole");
    }
    // The long list ends over the button and scrolls to the rest.
    let rows = |s: &Screen| -> Vec<Rect> {
        let all = s.h.query_all_by_role(Role::ListItem);
        all.map(|n| n.rect()).collect()
    };
    assert!(rows(&s).iter().any(|r| r.bottom() > create.top()));
    let shown = s.at("House");
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -2000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: NONE,
    };
    s.point(shown.center());
    s.h.event(wheel);
    for _ in 0..60 {
        s.frame();
    }
    let last = s.at("Spare 29");
    assert!(last.bottom() <= create.top(), "{last:?} {create:?}");
    s.click("Spare 29");
    // Up from it goes to the one before.
    s.key(NONE, Key::ArrowUp);
    opening(&mut s, |s| s.click(words::LAUNCHER_CREATE));
    assert_eq!(cues(s.store()).len(), 1);
    assert!(!s.shows(words::LAUNCHER_CREATE), "the launcher closed");
    assert_eq!(s.store().document.path, None);
    assert!(!s.store().document.dirty);
}

/// A double click and Return open the template chosen, and an unusable one opens nothing.
#[test]
fn a_template_in_the_launcher_opens_by_a_double_click_and_by_return() {
    let mut s = launcher_with_many();
    std::fs::write(file(&s, "Broken"), "not a show").unwrap();
    templates_tab(&mut s);
    let broken = format!("Broken {}", words::MARK_INVALID);
    s.until("the templates", |s| s.shows(&broken));
    s.double_click_at(s.at(&broken).center());
    s.key(NONE, Key::Enter);
    assert!(!enabled(&s, words::LAUNCHER_CREATE));
    assert_eq!(count(&s), 0);
    // Long enough that the next presses are no more of the same.
    (0..60).for_each(|_| s.frame());
    let house = s.at("House").center();
    opening(&mut s, |s| s.double_click_at(house));
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| count(s) == 0);
    // The tab and the choice are as they were left.
    s.until("the templates", |s| s.shows("Spare 14"));
    opening(&mut s, |s| s.key(NONE, Key::Enter));
    assert_eq!(cues(s.store()).len(), 1);
}

#[test]
fn flow_8_actions_are_off_without_an_engine() {
    let mut s = launcher_with_many();
    templates_tab(&mut s);
    s.until("the templates", |s| s.shows("House"));
    s.click("House");
    let launch = common::launch(s.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    SystemProcesses::new(launch).end(info.pid);
    s.until("the engine is gone", |s| !s.h.state().client.is_connected());
    assert!(!enabled(&s, words::LAUNCHER_CREATE));
    assert!(!enabled(&s, words::LAUNCHER_MANAGE));
    s.until("a new engine", |s| {
        s.h.state().client.is_connected() && enabled(s, words::LAUNCHER_CREATE)
    });
}

#[test]
fn flow_9_during_a_show() {
    let mut s = playing();
    save_as(&mut s, "House");
    assert!(s.store().is_playing(), "saving a template stops nothing");

    // Show Mode takes the save sheet and the rename box away.
    s.menu(menu::FILE, menu::SAVE_AS_TEMPLATE);
    s.until("the sheet", saving);
    let key = s.window().key;
    s.h.state_mut()
        .client
        .tell(key, Request::SetShowMode { on: true });
    s.until("Show Mode", |s| s.store().document.show_mode);
    assert!(!saving(&mut s));
    s.click(menu::FILE);
    let item = s.h.get_by_label_contains(menu::SAVE_AS_TEMPLATE);
    assert!(item.accesskit_node().is_disabled());
    s.key(NONE, Key::Escape);

    // Each window and question about templates is up, and the keys are still the show's.
    manage(&mut s);
    pick(&mut s, "House");
    press(&mut s, words::RENAME);
    s.until("the box", |s| s.shows(&words::rename_title("House")));
    press(&mut s, strings::action(Action::Delete));
    assert!(s.shows(words::DELETE_TITLE));
    s.key(CTRL_SHIFT, Key::N);
    s.until("the chooser", |s| s.shows(words::NEW_TITLE));
    let standby = s.standby();
    s.advance(1.0);
    s.key(NONE, Key::Space);
    s.until("Space is GO", |s| s.standby() != standby);
    s.key(NONE, Key::Enter);
    assert!(s.shows(words::DELETE_TITLE), "Return answers nothing");
    assert!(file(&s, "House").exists());
    s.key(NONE, Key::Escape);
    s.key(NONE, Key::Escape);
    s.advance(0.1);
    assert!(!s.store().is_playing(), "the panic works as usual");
    for up in [
        words::NEW_TITLE,
        words::DELETE_TITLE,
        &words::rename_title("House"),
    ] {
        assert!(s.shows(up), "Esc is the panic's, not {up}'s");
    }
}

/// The rename box takes the typing at once outside a show, and a show starting takes it away.
#[test]
fn the_rename_box_goes_as_show_mode_comes_on_and_esc_in_it_cancels_and_panics() {
    let mut s = playing();
    save_as(&mut s, "House");
    manage(&mut s);
    for by_esc in [false, true] {
        pick(&mut s, "House");
        press(&mut s, words::RENAME);
        s.until("the box", |s| s.shows(&words::rename_title("House")));
        s.key(NONE, Key::Space);
        assert!(s.store().is_playing());
        if by_esc {
            s.key(NONE, Key::Escape);
        } else {
            show_mode(&mut s);
        }
        assert!(!s.shows(&words::rename_title("House")));
        if !by_esc {
            s.menu(menu::VIEW, menu::EDIT_MODE);
            s.until("Edit Mode", |s| !s.store().document.show_mode);
        }
    }
    s.advance(60.0);
    assert!(!s.store().is_playing(), "Esc was the panic too");
    assert!(file(&s, "House").exists());
}

/// Over the launcher Return is the template window's: what is picked in the chooser opens, and
/// never the recent workspace selected behind it.
#[test]
fn return_in_the_launcher_is_the_template_windows_over_it() {
    let mut s = launcher_with_many();
    templates_tab(&mut s);
    s.until("the templates", |s| s.shows("House"));
    s.click("House");
    s.click(words::LAUNCHER_MANAGE);
    s.until("the manager", |s| s.shows(words::SET_DEFAULT));
    s.key(NONE, Key::Enter);
    s.settle();
    assert_eq!(count(&s), 0, "the manager's Return opens nothing");
    press(&mut s, words::DONE);
    opening(&mut s, |s| s.key(NONE, Key::Enter));
}

/// At the least window's width the footer still says what opened, though not all of the rest.
#[test]
fn a_narrow_footer_says_that_the_workspace_opened_empty() {
    let look = Look {
        size: MIN_SIZE.into(),
        ..Look::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let support = dir.path().join("openLab");
    std::fs::create_dir_all(&support).unwrap();
    let settings = r#"{ "settings_version": 1, "default_template": "House" }"#;
    std::fs::write(support.join("settings.json"), settings).unwrap();
    let mut s = Screen::with(look, dir);
    opening(&mut s, |s| s.click(strings::LAUNCH_NEW));
    let opened = format!("{} opened", words::BLANK);
    let notice = |s: &Screen| s.drawn().into_iter().find(|(w, _)| w.starts_with(&opened));
    s.until("the notice", |s| notice(s).is_some());
    let shown = notice(&s).unwrap().1;
    let font = egui::FontId::proportional(13.0);
    let white = egui::Color32::WHITE;
    let need = (s.h.ctx).fonts_mut(|f| f.layout_no_wrap(format!("{opened}\u{2026}"), font, white));
    assert!(shown.width() >= need.size().x, "{shown:?}");
}

/// Two long names that start alike read apart in the tiles of each window and in the launcher.
#[test]
fn names_that_start_alike_are_told_apart_by_their_ends() {
    let mut s = Screen::workspace();
    save_as(&mut s, LONG);
    save_as(&mut s, ALIKE);
    let ends = |s: &mut Screen| {
        for (name, end) in [(LONG, "2026"), (ALIKE, "2027")] {
            let area = tile(s, name);
            let drawn = s.drawn();
            let name = (drawn.iter()).find(|(w, r)| !w.is_empty() && area.contains_rect(*r));
            let name = &name.expect("the name is inside").0;
            let (first, second) = name.split_once('\n').expect("two lines");
            // Both lines are used: what is cut off would not have fitted.
            assert!(
                LONG.starts_with(first) && first.chars().count() >= 10,
                "{name}"
            );
            let second = second.strip_prefix('\u{2026}').expect("a cut");
            assert!(second.chars().count() >= 10, "{name}");
            assert!(second.ends_with(end), "{name}");
        }
    };
    manage(&mut s);
    ends(&mut s);
    press(&mut s, words::DONE);
    s.key(CTRL_SHIFT, Key::N);
    ends(&mut s);
    press(&mut s, strings::CANCEL);
    s.menu(menu::FILE, menu::SAVE_AS_TEMPLATE);
    s.until("the sheet", saving);
    ends(&mut s);
    press(&mut s, strings::CANCEL);

    set_default(&mut s, ALIKE);
    s.key(CTRL, Key::W);
    s.until("the launcher", |s| count(s) == 0);
    s.h.set_size(LAUNCHER_LEAST);
    s.frame();
    templates_tab(&mut s);
    let whole = format!("{ALIKE} {}", words::MARK_DEFAULT);
    s.until("the rows", |s| s.shows(&whole));
    let drawn = s.drawn_words();
    for end in ["2026", "2027", "2027\u{201d}"] {
        let cut = |w: &str| w.contains('\u{2026}') && w.ends_with(end);
        assert!(drawn.iter().any(|(w, ..)| cut(w)), "{end}: {drawn:?}");
    }
}

/// The launcher selects the default until another is picked, and again once the default changes.
#[test]
fn the_launcher_selects_the_default_template() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    save_as(&mut s, "House");
    save_as(&mut s, "Studio");
    set_default(&mut s, "Studio");
    close_unsaved(&mut s);
    templates_tab(&mut s);
    let selected = |s: &Screen| {
        let all = s.h.query_all_by_role(Role::ListItem);
        let mut all =
            all.filter(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True));
        all.next().and_then(|n| n.accesskit_node().label())
    };
    let studio = format!("Studio {}", words::MARK_DEFAULT);
    s.until("the default", |s| selected(s).as_ref() == Some(&studio));
    s.click("House");
    assert_eq!(selected(&s).as_deref(), Some("House"));
    s.click(words::LAUNCHER_MANAGE);
    s.until("the manager", |s| s.shows(words::SET_DEFAULT));
    pick(&mut s, words::BLANK);
    press(&mut s, words::SET_DEFAULT);
    let blank = format!("{} {}", words::BLANK, words::MARK_DEFAULT);
    s.until("the new default", |s| selected(s).as_ref() == Some(&blank));
}

/// At the least sizes more templates than fit have a bar, which a drag takes to the last ones,
/// their names whole.
#[test]
fn a_bar_takes_the_tiles_to_the_last_at_the_least_size() {
    let look = Look {
        size: MIN_SIZE.into(),
        ..Look::default()
    };
    let mut s = Screen::with(look, tempfile::tempdir().unwrap());
    opening(&mut s, |s| s.click(strings::LAUNCH_NEW));
    save_as(&mut s, "House");
    for n in 10..30 {
        std::fs::copy(file(&s, "House"), file(&s, &format!("Spare {n}"))).unwrap();
    }
    for sheet in [false, true] {
        if sheet {
            s.menu(menu::FILE, menu::SAVE_AS_TEMPLATE);
        } else {
            s.menu_path(&[menu::FILE, menu::TEMPLATES, menu::MANAGE_TEMPLATES]);
        }
        let first = tile(&mut s, &format!("{} {}", words::BLANK, words::MARK_DEFAULT));
        // All of them: a list asked for while they were copied holds some.
        for n in 10..30 {
            tile(&mut s, &format!("Spare {n}"));
        }
        // The bar stands right of the tiles, in room of its own.
        let bars = s.h.output().shapes.iter().filter_map(|c| match &c.shape {
            egui::Shape::Rect(r) if (5.0..=11.0).contains(&r.rect.width()) => Some(r),
            _ => None,
        });
        let bar = bars
            .filter(|r| r.fill.a() > 0 && r.rect.height() > 20.0 && r.rect.left() > first.right())
            .min_by(|a, b| a.rect.height().total_cmp(&b.rect.height()));
        let bar = bar.expect("a bar is drawn with no pointer near").rect;
        s.drag(bar.center(), bar.center() + vec2(0.0, 600.0));
        let last = tile(&mut s, "Spare 29");
        let foot = on_top(&s, Role::Button, strings::CANCEL)
            .filter(|_| sheet)
            .or_else(|| on_top(&s, Role::Button, words::DONE));
        assert!(last.bottom() < foot.unwrap().top(), "{last:?}");
        let drawn = s.drawn();
        assert!(
            drawn
                .iter()
                .any(|(w, r)| w == "Spare 29" && last.contains_rect(*r))
        );
        press(&mut s, if sheet { strings::CANCEL } else { words::DONE });
    }
}

/// Shows a tile's menu.
fn menu_of(s: &mut Screen, title: &str) {
    let at = tile(s, title);
    s.right_click_at(at.center());
    s.settle();
}

fn in_tile_menu(s: &Screen, item: &str) -> bool {
    !s.menu_item(item).accesskit_node().is_disabled()
}

/// The menu of a tile has what the window can do with it, off where the buttons are, and does it.
#[test]
fn a_tiles_menu_acts_on_that_tile() {
    let delete = strings::action(Action::Delete);
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    save_as(&mut s, "House");
    save_as(&mut s, "Other");
    std::fs::write(file(&s, "Broken"), "not a show").unwrap();
    manage(&mut s);
    let all = [
        words::LAUNCHER_CREATE,
        words::SET_DEFAULT,
        words::RENAME,
        delete,
        words::REVEAL,
        words::EXPORT,
    ];
    let blank = format!("{} {}", words::BLANK, words::MARK_DEFAULT);
    let broken = format!("Broken {}", words::MARK_INVALID);
    for (title, on) in [
        (blank.as_str(), [true, false, false, false, false, false]),
        (broken.as_str(), [false, false, true, true, true, false]),
        ("House", [true; 6]),
    ] {
        menu_of(&mut s, title);
        assert_eq!(all.map(|item| in_tile_menu(&s, item)), on, "{title}");
        s.key(NONE, Key::Escape);
    }
    pick(&mut s, "Other");
    menu_of(&mut s, "House");
    s.choose_in_menu(&[words::SET_DEFAULT]);
    tile(&mut s, &format!("House {}", words::MARK_DEFAULT));
    menu_of(&mut s, "Other");
    s.choose_in_menu(&[words::RENAME]);
    s.until("the box", |s| s.shows(&words::rename_title("Other")));
    s.type_text("Studio");
    s.key(NONE, Key::Enter);
    tile(&mut s, "Studio");
    menu_of(&mut s, "Studio");
    s.choose_in_menu(&[delete]);
    assert!(s.shows(words::DELETE_TITLE), "Delete asks first");
    press(&mut s, delete);
    s.until("it is gone", |s| !s.shows("Studio"));
    assert!(file(&s, "House").exists());
    menu_of(&mut s, &format!("House {}", words::MARK_DEFAULT));
    let copy = opening(&mut s, |s| s.choose_in_menu(&[words::LAUNCHER_CREATE]));
    assert_eq!(cues(store(&s, copy)).len(), 1);
}

/// A tile's menu has the keys while it is up: Return over the launcher opens no copy, and in a
/// show Space is no GO and Esc closes the menu, the next one being the panic's again.
#[test]
fn a_tiles_open_menu_has_the_keys() {
    let mut s = playing();
    save_as(&mut s, "House");
    show_mode(&mut s);
    s.key(CTRL_SHIFT, Key::N);
    menu_of(&mut s, "House");
    let standby = s.standby();
    s.advance(1.0);
    s.key(NONE, Key::Space);
    s.key(NONE, Key::Enter);
    s.settle();
    assert_eq!((s.standby(), count(&s)), (standby, 1));
    if in_menu(&s, words::REVEAL).is_none() {
        menu_of(&mut s, "House");
    }
    s.key(NONE, Key::Escape);
    s.advance(1.0);
    assert!(in_menu(&s, words::REVEAL).is_none() && s.store().is_playing());
    s.key(NONE, Key::Escape);
    s.key(NONE, Key::Escape);
    s.advance(0.1);
    assert!(!s.store().is_playing(), "the panic works again");
}

#[test]
fn return_in_a_tiles_menu_over_the_launcher_opens_no_copy() {
    let mut s = launcher_with_many();
    s.key(CTRL_SHIFT, Key::N);
    menu_of(&mut s, "House");
    s.key(NONE, Key::Enter);
    s.settle();
    assert_eq!(count(&s), 0);
}

/// A template's file is copied where the operator says, whole, and never over the file of a show
/// that is open. In a show the file dialog, which would take the keys, is not offered.
#[test]
fn export_copies_the_file_and_leaves_an_open_shows_alone() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    let show = s.dir.path().join("Tonight.openlab");
    s.picks.borrow_mut().push_back(show.clone());
    s.key(CTRL_SHIFT, Key::S);
    s.until("the save", |s| s.store().document.path.is_some());
    save_as(&mut s, "House");
    let template = std::fs::read(file(&s, "House")).unwrap();
    let tonight = std::fs::read(&show).unwrap();
    s.key(CTRL_SHIFT, Key::N);
    let export = |s: &mut Screen, to: PathBuf| {
        s.picks.borrow_mut().push_back(to);
        menu_of(s, "House");
        s.choose_in_menu(&[words::EXPORT]);
    };
    export(&mut s, show.clone());
    s.until("the reason", |s| s.shows(words::EXPORT_OPEN));
    assert_eq!(std::fs::read(&show).unwrap(), tonight);
    // Nor by another path to it.
    #[cfg(unix)]
    {
        let link = s.dir.path().join("link");
        std::os::unix::fs::symlink(s.dir.path(), &link).unwrap();
        s.key(CTRL_SHIFT, Key::N);
        assert!(
            !s.shows(words::EXPORT_OPEN),
            "asked for again, it says nothing"
        );
        export(&mut s, link.join("Tonight.openlab"));
        s.until("the reason", |s| s.shows(words::EXPORT_OPEN));
        assert_eq!(std::fs::read(&show).unwrap(), tonight);
    }

    let copy = s.dir.path().join("For Sam.openlab");
    export(&mut s, copy.clone());
    s.until("the copy", |_| copy.exists());
    assert_eq!(std::fs::read(&copy).unwrap(), template);
    let itself = file(&s, "House");
    export(&mut s, itself.clone());
    s.settle();
    assert_eq!(std::fs::read(itself).unwrap(), template);
    let nowhere = s.dir.path().join("no folder").join("House.openlab");
    export(&mut s, nowhere);
    s.until("why not", |s| {
        let said = s.h.query_all_by_label_contains("The copy was not saved");
        said.count() > 0
    });

    show_mode(&mut s);
    menu_of(&mut s, "House");
    assert!(!in_tile_menu(&s, words::EXPORT));
}

/// A name too long is cut and the mark beside or under it is whole; the whole is its tip's.
#[test]
fn a_long_name_is_cut_and_its_mark_is_not() {
    let mut s = Screen::workspace();
    save_as(&mut s, LONG);
    manage(&mut s);
    pick(&mut s, LONG);
    press(&mut s, words::SET_DEFAULT);
    let whole = format!("{LONG} {}", words::MARK_DEFAULT);
    let tile = tile(&mut s, &whole);
    let inside = |s: &Screen, area: Rect| -> Vec<(String, Rect)> {
        let drawn = s.drawn().into_iter();
        drawn
            .filter(|(w, r)| !w.is_empty() && area.contains(r.center()))
            .collect()
    };
    let drawn = inside(&s, tile);
    let mark = drawn.iter().find(|(w, _)| w == words::MARK_DEFAULT);
    let name = drawn.iter().find(|(w, _)| w.contains('\u{2026}'));
    let (mark, name) = (mark.expect("the mark").1, name.expect("the cut name").1);
    assert!(tile.contains_rect(mark) && tile.contains_rect(name));
    assert!(name.bottom() <= mark.top() + 2.0, "{name:?} {mark:?}");
    press(&mut s, words::DONE);

    s.key(CTRL, Key::W);
    s.until("the launcher", |s| count(s) == 0);
    s.h.set_size(LAUNCHER_LEAST);
    s.frame();
    templates_tab(&mut s);
    s.until("the row", |s| s.shows(&whole));
    let row = s.at(&whole);
    let drawn = inside(&s, row);
    let mark = drawn.iter().find(|(w, _)| w == words::MARK_DEFAULT);
    let name = drawn.iter().find(|(w, _)| w.contains('\u{2026}'));
    let (mark, name) = (mark.expect("the mark").1, name.expect("the cut name").1);
    assert!(row.contains_rect(mark) && name.right() <= mark.left() + 1.0);
}

/// What is typed in the inspector goes into the template, as it goes into a saved file.
#[test]
fn what_is_typed_in_the_inspector_is_in_the_template() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    let row = s.row("1 \u{b7} cue 1").center();
    s.click_at(row, NONE);
    let at = on_top(&s, Role::TextInput, strings::PRE_WAIT).unwrap();
    s.click_at(at.center(), NONE);
    s.key_down(CTRL, Key::A, false);
    s.type_text("3");
    save_as(&mut s, "House");
    let copy = new_from(&mut s, "House");
    let made = store(&s, copy);
    assert_eq!(made.workspace().cue_lists[0].cues[0].pre_wait, 3.0);
}

/// What was refused for want of an engine goes when it is back.
#[test]
fn a_refusal_for_want_of_an_engine_goes_when_it_is_back() {
    let mut s = Screen::workspace();
    save_as(&mut s, "House");
    s.key(CTRL_SHIFT, Key::N);
    pick(&mut s, "House");
    let said = strings::failure(&openlab_app::client::Failure::NotConnected);
    let launch = common::launch(s.dir.path());
    let info = read_info(&launch.info_path()).unwrap();
    // Asked for as the engine goes: the request dies with it.
    SystemProcesses::new(launch).end(info.pid);
    press(&mut s, words::SELECT);
    s.until("a new engine", |s| s.has_engine_after(Some(info.pid)));
    s.settle();
    s.frame();
    assert!(!s.shows(&said));
}

/// The same, whatever was asked for: the engine goes with the request, or with the list of the
/// templates, unanswered, and one frame takes in that failure and the new engine's connection.
#[test]
#[cfg_attr(not(unix), ignore = "needs Unix signals")]
fn a_refusal_that_comes_with_the_new_engine_is_not_left_standing() {
    for listing in [false, true] {
        let mut s = Screen::workspace();
        save_as(&mut s, "House");
        if !listing {
            s.key(CTRL_SHIFT, Key::N);
            pick(&mut s, "House");
        }
        let launch = common::launch(s.dir.path());
        let info = read_info(&launch.info_path()).unwrap();
        let paused = s.pause_engine();
        if listing {
            s.key_unanswered(CTRL_SHIFT, Key::N);
        } else {
            press(&mut s, words::SELECT);
        }
        assert!(s.h.state().client.waiting() > 0, "it is not answered");
        SystemProcesses::new(launch).end(info.pid);
        drop(paused);
        // The engines' log, one after the other, says when the app has reached the new one.
        let log = s.dir.path().join("openLab/Logs/openlab.log");
        s.wait_unframed("the app has reached a new engine", |_| {
            let log = std::fs::read_to_string(&log).unwrap_or_default();
            log.matches("the app is connected").count() == 2
        });
        s.frame();
        let new = s.engine_pid();
        assert!(new.is_some_and(|n| n != info.pid), "in one frame: {new:?}");
        s.until("a new engine", |s| s.has_engine_after(Some(info.pid)));
        s.settle();
        let said = strings::failure(&openlab_app::client::Failure::NotConnected);
        assert!(!s.shows(&said), "listing: {listing}");
        s.until("the template is listed", |s| s.shows("House"));
    }
}

/// An unreadable Templates folder is said for as long as it is, and never as an empty list alone.
#[test]
fn an_unreadable_folder_is_said_only_while_it_is_unreadable() {
    let mut s = Screen::workspace();
    save_as(&mut s, "House");
    let (from, aside) = (folder(&s), s.dir.path().join("aside"));
    std::fs::rename(&from, &aside).unwrap();
    std::fs::write(&from, "in the way").unwrap();
    s.key(CTRL_SHIFT, Key::N);
    s.settle();
    let red = |s: &Screen| {
        let label = s.h.query_all_by_role(Role::Label);
        label
            .filter_map(|n| n.accesskit_node().value().or(n.accesskit_node().label()))
            .any(|t| t.to_lowercase().contains("templates cannot be listed"))
    };
    assert!(red(&s), "it says why the list is empty");
    std::fs::remove_file(&from).unwrap();
    std::fs::rename(&aside, &from).unwrap();
    s.key(CTRL_SHIFT, Key::N);
    tile(&mut s, "House");
    assert!(!red(&s));
}

/// The settings page has a line, the default's name and the button that opens the manager.
#[test]
fn the_saved_templates_page_names_the_default_and_opens_the_manager() {
    let mut s = Screen::workspace();
    save_as(&mut s, "House");
    s.key(CTRL, Key::Comma);
    for (role, name) in [
        (Role::ListItem, pages::GROUP_TEMPLATES),
        (Role::Tab, words::PAGE),
    ] {
        let at = on_top(&s, role, name).unwrap_or_else(|| panic!("no {name}"));
        s.click_at(at.center(), NONE);
        s.settle();
    }
    s.until("the page", |s| s.shows(words::PAGE_NOTE));
    // It says which is the default, as it changes, and that one is gone.
    s.until("the default", |s| s.shows(&words::default_is(words::BLANK)));
    press(&mut s, words::PAGE_MANAGE);
    s.until("the manager", |s| s.shows(words::SET_DEFAULT));
    pick(&mut s, "House");
    press(&mut s, words::SET_DEFAULT);
    s.until("the default", |s| s.shows(&words::default_is("House")));
    std::fs::remove_file(file(&s, "House")).unwrap();
    press(&mut s, words::DONE);
    press(&mut s, words::PAGE_MANAGE);
    let gone = format!("House {}", words::MARK_GONE);
    s.until("it is gone", |s| s.shows(&words::default_is(&gone)));
}

/// The save sheet, its message and the replace question are whole in the least window, and the
/// name stays on one line.
#[test]
fn the_save_sheet_fits_the_least_window() {
    let mut s = Screen::with(
        Look {
            size: MIN_SIZE.into(),
            ..Look::default()
        },
        tempfile::tempdir().unwrap(),
    );
    opening(&mut s, |s| s.click(strings::LAUNCH_NEW));
    save_as(&mut s, LONG);
    s.menu(menu::FILE, menu::SAVE_AS_TEMPLATE);
    s.until("the sheet", saving);
    s.type_text("a/b");
    s.key(NONE, Key::Enter);
    s.until("the reason", |s| s.shows("That name cannot be used."));
    let whole = Rect::from_min_size(pos2(0.0, 0.0), MIN_SIZE);
    let field = on_top(&s, Role::TextInput, words::NAME).unwrap();
    let save = on_top(&s, Role::Button, strings::SAVE).unwrap();
    let reason = s.h.query_all_by_label_contains("That name cannot be used.");
    let reason = reason.last().unwrap().rect();
    for rect in [field, save, reason] {
        assert!(whole.contains_rect(rect), "{rect:?}");
    }
    assert!(reason.bottom() < save.top());
    name_it(&mut s, words::NAME, LONG);
    assert_eq!(
        on_top(&s, Role::TextInput, words::NAME).unwrap().height(),
        field.height()
    );
    s.key(NONE, Key::Enter);
    s.until("the question", |s| s.shows(words::REPLACE_TITLE));
    let replace = on_top(&s, Role::Button, words::REPLACE).unwrap();
    assert!(whole.contains_rect(replace), "{replace:?}");
}

/// The replace question names one template and Replace replaces that one, whichever is picked in
/// the sheet before the question comes.
#[cfg(unix)]
#[test]
fn replace_replaces_the_template_the_question_names() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    save_as(&mut s, "Alpha");
    save_as(&mut s, "Beta");
    let beta = std::fs::read(file(&s, "Beta")).unwrap();
    s.add_waits(&[2.0]);

    s.menu(menu::FILE, menu::SAVE_AS_TEMPLATE);
    s.until("the sheet", saving);
    s.type_text("Alpha");
    let beta_tile = tile(&mut s, "Beta");
    let engine = s.pause_engine();
    press(&mut s, strings::SAVE);
    s.click_at(beta_tile.center(), NONE);
    drop(engine);
    s.until("the question", |s| s.shows(words::REPLACE_TITLE));
    assert!(s.shows(&words::replace_text("Alpha")));
    press(&mut s, words::REPLACE);
    s.until("the sheet closes", |s| !saving(s));
    assert!(
        std::fs::read(file(&s, "Beta")).unwrap() == beta,
        "Beta is as it was"
    );
    let copy = new_from(&mut s, "Alpha");
    assert_eq!(cues(store(&s, copy)).len(), 2, "Alpha was replaced");
}

/// A typed value that is refused, by the app or by the engine, stops the save once and the sheet
/// says so; one refused and left before the sheet was asked for does not.
#[test]
fn a_refused_typed_value_stops_the_save_and_the_sheet_says_so() {
    let mut s = Screen::workspace();
    s.add_waits(&[1.0]);
    let row = s.row("1 \u{b7} cue 1").center();
    s.click_at(row, NONE);
    let long = "n".repeat(openlab_core::MAX_CUE_NAME_BYTES + 1);
    for (field, typed) in [(strings::PRE_WAIT, "soon"), (strings::NAME, long.as_str())] {
        name_it(&mut s, field, typed);
        s.menu(menu::FILE, menu::SAVE_AS_TEMPLATE);
        s.until("the sheet", saving);
        s.type_text("House");
        press(&mut s, strings::SAVE);
        s.until("the reason", |s| s.shows(words::ERROR_EDIT));
        assert!(saving(&mut s));
        assert!(!file(&s, "House").exists(), "{field}");
        s.key(NONE, Key::Escape);
        assert!(!saving(&mut s));
    }
    name_it(&mut s, strings::PRE_WAIT, "soon");
    s.key(NONE, Key::Enter);
    save_as(&mut s, "House");
}
