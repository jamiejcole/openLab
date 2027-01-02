// SPDX-License-Identifier: GPL-3.0-or-later

//! A workspace's window: what it remembers between frames and how its parts are laid out. It
//! reads the workspace and leaves what the operator asked for in [`View::out`].

use std::collections::HashMap;
use std::time::Duration;

use eframe::egui::{self, Frame, Margin, Panel, Ui, vec2};
use openlab_core::protocol::{MAX_SHOWN_SELECTION, Request};
use openlab_core::{CartGrid, CartPosition, Command, Cue, CueId, CueListId};

use super::actions::Action;
use super::questions::Question;
use super::theme::Look;
use super::{
    App, alarm, ask_strip, cue_list, footer, inspector, masthead, menus, remote_strip, settings,
    sidebar, toolbar, update_notice,
};
use crate::client::{Answer, Call, Doc, DocKey};
use crate::cues::Field;
use crate::prefs::Layout;
use crate::rows::{Rows, Selection};
use crate::store::Store;
use crate::strings;
use openlab_core::protocol::TransportAction;

/// What a part of the window asks for. Carried out after the frame is drawn, in order.
pub enum Do {
    Act(Action),
    /// A command from a list window: it acts on that window's selection and list.
    ActIn(u64, Action),
    /// A key pressed in a list window.
    PressIn(u64, super::keys::Press),
    /// A key pressed in another window of its own that has the workspace's keys.
    Press(super::keys::Press),
    /// An edit of the show: refused in Show Mode. The text joins edits of one gesture into one
    /// undo step.
    Edit(Command, Option<String>),
    /// The notes typed for cues, the first of them this one: what cannot be stored is kept in a
    /// file and said. The edits of one visit to the field have one name, and are one undo step.
    Notes(Command, CueId, String, Option<String>),
    /// Notes typed for a cue that is gone.
    NotesLost(String),
    /// An edit of the workspace's settings, which Show Mode does not lock.
    Settings(Command),
    /// [`Do::Settings`] whose answer the caller looks at, a refusal included. The text joins
    /// edits of one gesture into one undo step.
    SettingsThen(Command, Option<String>, Then),
    /// Points the missing files' owners at the files found for them.
    Relink(Command, Vec<super::missing_files::Owner>),
    /// A cart's grid size asked for in its Grid Size tab: a refusal is said in that tab.
    CartGrid(CueListId, CartGrid),
    Transport(Vec<TransportAction>),
    /// A cue type dragged into the list or onto a cart tile: a cue of it is made there.
    AddAt {
        kind: &'static str,
        at: Option<openlab_core::Position>,
        tile: Option<CartPosition>,
    },
    /// As [`Do::AddAt`], into the list window of this id.
    AddAtIn(
        u64,
        &'static str,
        Option<openlab_core::Position>,
        Option<CartPosition>,
    ),
    /// Cues dragged with Alt held were let go in the list: copies of them are made there.
    CopyAt(Vec<CueId>, openlab_core::Position),
    /// As [`Do::CopyAt`], in the list window of this id.
    CopyAtIn(u64, Vec<CueId>, openlab_core::Position),
    /// Files were dropped on the window.
    Files(Vec<std::path::PathBuf>),
    /// As [`Do::Files`], on the list window of this id.
    FilesIn(u64, Vec<std::path::PathBuf>),
    /// The operator chose cues: the playhead goes with them when it is locked to them.
    Choose,
    /// Cues were chosen in a list window: its list's playhead goes with them.
    ChooseIn(u64),
    /// A request with nothing to do but tell of a failure.
    Tell(Request),
    /// A request, and what to do with its answer.
    Ask(Request, Then),
    /// The same for what is this computer's own, whichever computer's show the window is on.
    AskApp(Request, Then),
    /// What only the app can do for a window: it asks more than one thing of the engine, or of
    /// another workspace.
    With(ByApp),
    /// A line for the footer.
    Say(String),
    /// Why something typed or set of a cue was refused: a line at the inspector's foot until the
    /// next edit or another cue, or the footer's with the inspector hidden.
    Refuse(String),
    /// Shows a cue in its list, selected. The playhead stays, so what GO fires next does too.
    Reveal(CueId),
    /// Shows a cue in its list and chooses it as a click on its row: the playhead follows.
    ChooseCue(CueId),
    /// Copies every cue of a list, chosen or not.
    CopyList(CueListId),
    /// Pastes the copied cues at the end of a list, shown or not.
    PasteIntoList(CueListId),
    /// Goes to what a cue's target names: a cue, or a cue list or cart.
    ShowTarget(CueId),
    /// Asks for a file for an Audio or Video cue.
    ChooseFile(CueId),
    /// Shows a cue's file in this computer's file browser.
    RevealFile(String),
    /// Opens a file the engine takes as media in the app this computer has for it.
    OpenFile(String),
    /// Reads the files of another computer's show again, for the window they are chosen in.
    ListShowFiles,
    /// Points that window's cue at this one of them.
    UseShowFile(String),
    /// Asks for a file or folder, and what to do with it.
    Pick(super::files::Wanted, PathThen),
    /// Starts or ends a wait for the next OSC message's address.
    OscCapture(bool),
    /// Starts or ends a wait for the next MIDI voice message.
    MidiCapture(bool),
    /// Selects the next (`Some(true)`) or previous found cue, or (`None`) every found cue.
    Find(Option<bool>),
    /// Puts a question to the operator. Not in Show Mode, unless the operator asked for it there.
    Question(Question),
    DismissAlarm,
    /// A button of the notice of a newer version.
    Update(update_notice::Choice),
}

/// What to do with the answer to a request of a window.
pub type Then = Box<dyn FnOnce(&mut App, DocKey, Answer)>;

/// What is done with the whole app at hand.
pub type ByApp = Box<dyn FnOnce(&mut App, DocKey)>;

/// What to do with a file or folder chosen for a window.
pub type PathThen = Box<dyn FnOnce(&mut App, DocKey, std::path::PathBuf)>;

/// A refused grid size of a cart: the cart, the size it kept and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridRefusal {
    pub list: CueListId,
    pub grid: Option<CartGrid>,
    pub text: String,
}

/// Text being typed in a cell of the list.
#[derive(Clone, Debug)]
pub struct CellEdit {
    pub cue: CueId,
    pub field: Field,
    /// What the cell held as it opened: text left as it was is not sent, whatever others did to
    /// the show meanwhile (a number may name something else by now).
    pub shown: String,
    pub text: String,
    /// The caret is not in it yet.
    pub new: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarTab {
    #[default]
    Lists,
    Active,
}

pub struct Window {
    pub key: DocKey,
    pub list: CueListId,
    pub rows: Rows,
    pub selection: Selection,
    pub editing: Option<CellEdit>,
    pub layout: Layout,
    pub sidebar_tab: SidebarTab,
    /// The lists open in windows of their own, and the number the next takes.
    pub list_windows: Vec<super::list_window::ListWindow>,
    list_windows_made: u64,
    /// The list being drawn is a list window's: what acts on the selection is left out.
    pub in_list_window: bool,
    /// The list window that has the keys while windows share one input (the one last clicked),
    /// none when the workspace window has them.
    pub keys_in: Option<u64>,
    /// The list window a command is being carried out for, while it is.
    pub acting_in: Option<u64>,
    /// A window of its own that takes this workspace's keys (a list window, the inspector's)
    /// had the system's keys in this pass.
    pub tool_has_keys: bool,
    /// The operator types, has a menu open, holds the button or sets a key in any window of the
    /// app: cues that come by themselves are not chosen.
    pub app_busy: bool,
    pub effect_windows: super::effect_window::State,
    /// Which of this workspace's windows of their own had the system's keys in this pass.
    pub front: Option<super::tool_window::Front>,
    /// A question waits over this window: keys in its other windows are taken as under it.
    pub asking: bool,
    /// What each list's columns are fitted to.
    pub fitted: std::collections::HashMap<CueListId, super::cue_list::Fitted>,
    /// Lists opened in the sidebar's Cue Lists tab, showing their cues.
    pub sidebar_open: std::collections::HashSet<CueListId>,
    /// The row picked in the sidebar's Lists tab when it was last drawn.
    pub sidebar_picked: Option<(u128, u128)>,
    pub inspector: inspector::State,
    /// Whole-value edits sent and not answered yet: later edits build on them.
    pub sent: super::sent::Sent,
    /// Time columns that show the time gone instead of the time left: pre-wait, duration,
    /// post-wait.
    pub elapsed: [bool; 3],
    /// Bring this cue's row into view.
    pub scroll_to: Option<CueId>,
    /// How far down the list is scrolled.
    pub scrolled: f32,
    /// The height the list's rows had when last drawn.
    pub list_room: Option<f32>,
    /// The list held every one of its rows in the last frame.
    pub rows_fit: bool,
    /// The inspector's height as last dragged: a window too short for it squeezes it, and it
    /// takes this back when the window grows again.
    pub inspector_height: f32,
    /// The Active Cues rows' lines, and the one held.
    pub scrub: super::sidebar::scrub::State,
    /// The most room the shown cart's tiles have asked for since it was shown, 0 for a cue list:
    /// as on the Mac, smaller tiles do not give the inspector its height back.
    cart_room: f32,
    /// The window under its top: where its own little windows stay, so none hides GO or the cue
    /// standing by.
    pub below_go: egui::Rect,
    /// Where this window's tool windows are, so each opens again where it was left.
    pub tools: super::tool_window::Frames,
    pub drag: Option<Vec<CueId>>,
    /// A new cue's type dragged from the toolbar or the toolbox, or a list from the sidebar.
    pub new_drag: Option<super::carry::Cargo>,
    /// `new_drag` as the list windows are told of it, and it as a list window is given it.
    pub carried: Option<super::carry::Carried>,
    pub foreign: Option<super::carry::Foreign>,
    /// Where the Timecode Status, status and template windows float on the screen, and the
    /// list windows are.
    pub float: Vec<egui::Rect>,
    pub list_rects: Vec<egui::Rect>,
    /// The empty tile of the cart shown that was chosen: where a new or pasted cue goes.
    pub chosen_tile: Option<CartPosition>,
    /// The tile of the cart shown under the pointer, empty or not: where dropped files go.
    pub tile_under: Option<CartPosition>,
    /// The cue whose tile's start button is held down: its release is the second trigger's.
    pub tile_held: Option<CueId>,
    /// Files dropped so far: the system hands them over one by one.
    pub dropped: Vec<std::path::PathBuf>,
    /// The list window drawn inside this one that the pointer is over: files let go go there.
    pub(super) files_over: Option<u64>,
    /// The workspace status window is open; `status` is what it keeps.
    pub warnings_open: bool,
    pub status: super::status::State,
    pub about_open: bool,
    pub settings_open: bool,
    pub settings_page: settings::Page,
    /// The settings window's pages and the little windows of its tools.
    pub settings: settings::State,
    /// The wait for a MIDI message that is going on, for a trigger or a control row.
    pub midi_wait: Option<super::midi::Waiting>,
    /// The MIDI devices were asked for.
    pub midi_asked: bool,
    /// The audio input devices were asked for.
    pub inputs_asked: bool,
    /// The templates, as the File menu lists them.
    pub templates: super::templates::Menu,
    /// How many typed values were refused here, and how many had been, the engine's refusals of
    /// edits with them, before the press or the menu there is now ([`Self::note_refusals`]).
    pub(super) refusals: u64,
    pub(super) refusals_before: u64,
    /// The footer has said that the default template could not be copied.
    pub(super) told_template_fallback: bool,
    pub find: super::find::State,
    pub related: super::related::State,
    pub load_bar: super::load_bar::State,
    /// A list to show as soon as the engine has made it.
    pub show_list_when_made: Option<CueListId>,
    /// Cues this window asked for: they are selected as soon as the engine has made them.
    pub awaited: super::awaited::Awaited,
    /// A cart's grid size asked for and not answered yet, and of which cart.
    pub grid_asked: Option<(Call, CueListId, CartGrid)>,
    /// Why a cart's grid size was last refused, shown in its Grid Size tab until the cart's size
    /// next changes or another list is shown there.
    pub grid_refusal: Option<GridRefusal>,
    /// The clipboard was asked for in this frame, at this time, for something other than pasting
    /// its cues beside the selection.
    pub paste_for: Option<(u64, f64, PasteFor)>,
    /// The playhead the selection was last brought to.
    pub(super) followed: HeadSeen,
    /// The playhead's cue was removed while it was selected (an undone add): the playhead's move
    /// on is not followed, so nothing is selected and the next cue added goes to the end.
    pub(super) head_removed: bool,
    /// The playhead moves asked for in this workspace's windows and not answered yet, by list:
    /// until one is answered, the selection in every window that shows the list waits for it.
    pub playhead_asked: HashMap<CueListId, (CueId, Call)>,
    /// The cue each list's playhead was last asked to go to, until the selection has followed it
    /// there: it is the head from the moment it is asked for, as the engine's answer and its
    /// move may still be on their way when the cue is removed (an add undone at once).
    pub head_asked: HashMap<CueListId, CueId>,
    /// How often each list's playhead was asked to move in this workspace's windows.
    head_asks: HashMap<CueListId, u64>,
    /// GOs refused by the double-GO protection when last looked, and until when the button shows it.
    blocked_seen: u64,
    pub flash_until: f64,
    /// The playhead's cue was selected when the list was shown.
    pub(super) placed: bool,
    /// The cue list chosen in the sidebar, shown in the inspector in place of the selected cues
    /// until a cue is chosen again, and the selection it was chosen over (noted once the list
    /// shown has selected its playhead's cue).
    inspected_list: Option<(CueListId, Option<Vec<CueId>>)>,
    /// A list the operator has gone to in this frame: GO goes there with them.
    pub go_to: Option<CueListId>,
    /// Which of this workspace's windows the operator was in when last looked: a list window's
    /// number, `None` the workspace window.
    pub go_view: Option<u64>,
    /// Where the GO button was last drawn.
    pub go_button: egui::Rect,
    /// Notices seen, and when the newest of them came.
    pub notices_seen: u64,
    pub notice_at: f64,
    show_mode_seen: bool,
    /// What the footer said of input that was off as Show Mode came on.
    input_off_said: Option<String>,
    /// The footer's line of the newest copy into the show folder, and the copies seen.
    pub notice: Option<super::footer::Notice>,
    copies_seen: u64,
    /// Refusals of another computer's show seen, and when the newest of them came.
    refused_seen: u64,
    pub refused_at: f64,
    /// What the engine said of who may join, seen, and when the join code then said runs out.
    collab_seen: u64,
    pub code_ends: Option<f64>,
    /// The notices a screen reader is told.
    pub(super) spoken: super::spoken::Notices,
    /// The computer that waits to be let in, as drawn, and since when (`ask_strip`).
    pub asked: Option<(openlab_core::CollabKey, f64)>,
    /// What it shows of a newer version.
    pub update: update_notice::Seen,
    /// What the others on the show were told is selected here, and the telling under way.
    pub told_selection: Option<Vec<CueId>>,
    pub telling: Option<Call>,
    /// It came while a show here was in Show Mode: it opens behind, and takes no keys from it.
    pub behind: bool,
}

/// What the clipboard is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteFor {
    /// The sheet that asks which properties.
    Properties,
    /// One property, at once.
    Only(crate::paste::Prop),
    /// The end of this list, from its menu in the sidebar.
    List(CueListId),
    /// The text field the menu was opened from: never the list, should the field have gone.
    Field,
}

impl Window {
    /// Esc: what is being typed in the inspector or a settings field is dropped, and a wait for a
    /// key there ends.
    pub fn drop_typed(&mut self) {
        self.inspector.cancel_typing();
        self.settings.cancel();
        self.effect_windows.drop_typed();
    }

    pub fn new(doc: &Doc, layout: Layout) -> Self {
        Self {
            key: doc.key,
            list: first_list(doc).unwrap_or(CueListId(uuid::Uuid::nil())),
            rows: Rows::default(),
            selection: Selection::default(),
            editing: None,
            layout,
            sidebar_tab: SidebarTab::default(),
            sidebar_open: std::collections::HashSet::new(),
            sidebar_picked: None,
            list_windows: Vec::new(),
            list_windows_made: 0,
            in_list_window: false,
            keys_in: None,
            acting_in: None,
            tool_has_keys: false,
            app_busy: false,
            effect_windows: Default::default(),
            front: None,
            asking: false,
            fitted: std::collections::HashMap::new(),
            inspector: inspector::State::of(doc.key),
            sent: super::sent::Sent::default(),
            // The Mac's time columns start counting up.
            elapsed: [true; 3],
            scroll_to: None,
            scrolled: 0.0,
            list_room: None,
            rows_fit: false,
            inspector_height: INSPECTOR_HEIGHT,
            scrub: Default::default(),
            cart_room: 0.0,
            below_go: egui::Rect::NOTHING,
            tools: super::tool_window::Frames::default(),
            drag: None,
            new_drag: None,
            carried: None,
            foreign: None,
            float: Vec::new(),
            list_rects: Vec::new(),
            chosen_tile: None,
            tile_under: None,
            tile_held: None,
            dropped: Vec::new(),
            files_over: None,
            warnings_open: false,
            status: super::status::State::default(),
            about_open: false,
            settings_open: false,
            settings_page: settings::Page::default(),
            settings: settings::State::default(),
            midi_wait: None,
            midi_asked: false,
            inputs_asked: false,
            templates: super::templates::Menu::default(),
            refusals: 0,
            refusals_before: 0,
            told_template_fallback: false,
            find: super::find::State::default(),
            related: super::related::State::default(),
            load_bar: super::load_bar::State::default(),
            show_list_when_made: None,
            awaited: super::awaited::Awaited::default(),
            grid_asked: None,
            grid_refusal: None,
            paste_for: None,
            followed: HeadSeen::default(),
            head_asks: HashMap::new(),
            head_removed: false,
            playhead_asked: HashMap::new(),
            head_asked: HashMap::new(),
            blocked_seen: doc.store.go_blocked,
            flash_until: 0.0,
            placed: false,
            inspected_list: None,
            go_to: None,
            go_view: None,
            go_button: egui::Rect::NOTHING,
            notices_seen: 0,
            notice_at: 0.0,
            show_mode_seen: false,
            input_off_said: None,
            notice: None,
            copies_seen: doc.store.copies_ended,
            refused_seen: 0,
            refused_at: f64::NEG_INFINITY,
            collab_seen: 0,
            code_ends: None,
            spoken: super::spoken::Notices::default(),
            asked: None,
            update: update_notice::Seen::default(),
            told_selection: None,
            telling: None,
            behind: false,
        }
    }

    /// Whether Show Mode was on as the window was drawn last.
    pub(super) fn show_mode_seen(&self) -> bool {
        self.show_mode_seen
    }

    /// Brings the window's own state in line with the workspace's. `held`: the selected cues are
    /// being worked on, so the selection stays where it is. True when it selected cues the operator just made: the
    /// playhead goes with them.
    pub fn sync(&mut self, doc: &Doc, held: bool, now: f64) -> bool {
        // The inspector edits what is selected here, from a window of its own too.
        let held = held || self.inspector.busy;
        let mut chose = false;
        let store = &doc.store;
        if let Some(made) = self
            .show_list_when_made
            .take_if(|id| store.list(*id).is_some())
        {
            self.show_list(made);
            self.inspect_list(made);
            self.go_to = Some(made);
        }
        if store.list(self.list).is_none()
            && let Some(first) = first_list(doc)
        {
            self.show_list(first);
        }
        self.rows.update(store, self.list);
        let asked = self.head_asked.get(&self.list).copied();
        if let Some(head) = removed_head(
            store,
            &self.selection,
            [store.playhead(self.list), self.followed.cue, asked],
        ) {
            self.head_removed = true;
            self.followed.removed(head);
        }
        self.selection.keep_existing(store);
        let editing_gone = self
            .editing
            .as_ref()
            .is_some_and(|e| store.cue(e.cue).is_none() || doc.edit_locked());
        if editing_gone {
            self.editing = None;
        }

        let came = (self.awaited).arrived(store, self.list, &self.selection, self.app_busy);
        if !came.is_empty() {
            self.select(doc, &came);
            chose = true;
        }
        if let Some((call, list, grid)) = self.grid_asked.take() {
            match call.take() {
                None => self.grid_asked = Some((call, list, grid)),
                Some(Ok(_)) => {}
                Some(Err(failure)) => {
                    self.grid_refusal = Some(GridRefusal {
                        list,
                        grid: store.list(list).and_then(|l| l.cart),
                        text: crate::strings::failure(&failure),
                    });
                }
            }
        }
        // A refusal goes once the cart's size changes (an accepted size, an undo) or the cart goes.
        self.grid_refusal
            .take_if(|r| store.list(r.list).and_then(|l| l.cart) != r.grid);

        // Its answer is given once the move is in the store: until then an older move's news, still on
        // its way, would take the selection from the cue just chosen.
        self.playhead_asked
            .retain(|_, (_, call)| !call.is_answered());
        let playhead = self.head_now(store, self.list);
        // The show's own setting, for another computer's show too while Control is given here, unless
        // this window was told otherwise.
        let locked = doc.locks_playhead();
        if !self.placed {
            self.placed = true;
            self.head_removed = false;
            self.follow(doc, playhead);
        } else if self.head_removed && playhead.cue != self.followed.cue {
            self.head_removed = false;
            self.followed = playhead;
        } else if !self.playhead_asked.contains_key(&self.list)
            && !held
            // The playhead goes where the choice just made does, whatever it was asked before.
            && !chose
            && self.followed.is_left_for(playhead)
        {
            if locked {
                self.follow(doc, playhead);
            } else {
                self.followed = playhead;
                self.scroll_to = playhead.cue;
            }
        }

        if self.followed.cue == self.head_asked.get(&self.list).copied() {
            self.head_asked.remove(&self.list);
        }

        // Another selection shows its cues again; a list gone leaves.
        if let Some((list, since)) = &mut self.inspected_list {
            let now = self.selection.in_order(store);
            if store.list(*list).is_none() || since.as_ref().is_some_and(|s| *s != now) {
                self.inspected_list = None;
            } else if since.is_none() {
                *since = Some(now);
            }
        }

        if store.go_blocked != self.blocked_seen {
            self.blocked_seen = store.go_blocked;
            self.flash_until = now + 0.25;
        }
        if doc.notice_count != self.notices_seen {
            self.notices_seen = doc.notice_count;
            self.notice_at = now;
        }
        if doc.show_mode() != self.show_mode_seen {
            self.show_mode_seen = doc.show_mode();
            if self.show_mode_seen
                && let Some(off) = super::footer::input_off_notice(store, now)
            {
                self.input_off_said = Some(off.text.clone());
                self.notice = Some(off);
            }
        }
        // It goes as soon as it is no longer so.
        let input_off = super::settings::NetworkInput::of(store).sentence();
        if self.input_off_said.is_some() && self.input_off_said.as_deref() != input_off {
            let said = self.input_off_said.take();
            if self.notice.as_ref().map(|n| &n.text) == said.as_ref() {
                self.notice = None;
            }
        }
        if doc.refused_count != self.refused_seen {
            self.refused_seen = doc.refused_count;
            self.refused_at = now;
        }
        if store.collaboration_said != self.collab_seen {
            self.collab_seen = store.collaboration_said;
            let code = store.collaboration.as_ref().and_then(|c| c.code.as_ref());
            self.code_ends = code.map(|c| now + f64::from(c.expires_in));
        }
        if store.copies_ended != self.copies_seen {
            self.copies_seen = store.copies_ended;
            if let Some(report) = &store.copied {
                self.notice = super::footer::copy_notice(store, report, now);
            }
        }
        chose
    }

    /// What the others on the show are to be told is selected here now: in the window the keys are
    /// in, only when it changed, and one telling at a time.
    pub fn selection_to_tell(&mut self, doc: &Doc) -> Option<Vec<CueId>> {
        if !doc.others_here() {
            self.told_selection = None;
            self.telling = None;
            return None;
        }
        if self
            .telling
            .as_ref()
            .is_some_and(|call| !call.is_answered())
        {
            return None;
        }
        self.telling = None;
        let list_window =
            (self.keys_in).and_then(|id| self.list_windows.iter().find(|w| w.id == id));
        let selection =
            list_window.map_or(&self.selection, super::list_window::ListWindow::selection);
        let mut now = selection.in_order(&doc.store);
        now.truncate(MAX_SHOWN_SELECTION);
        if self.told_selection.as_ref() == Some(&now) {
            return None;
        }
        self.told_selection = Some(now.clone());
        Some(now)
    }

    /// Notes that `list`'s playhead was asked to go to `cue`, and `call` will answer.
    pub fn ask_playhead(&mut self, list: CueListId, cue: CueId, call: Call) {
        self.head_asked.insert(list, cue);
        *self.head_asks.entry(list).or_default() += 1;
        self.playhead_asked.insert(list, (cue, call));
    }

    /// `list`'s playhead as it is now.
    pub(super) fn head_now(&self, store: &Store, list: CueListId) -> HeadSeen {
        let (cue, rev) = store.head(list);
        let asks = self.head_asks.get(&list).copied().unwrap_or_default();
        HeadSeen {
            cue,
            rev,
            asks,
            gone: false,
        }
    }

    fn follow(&mut self, doc: &Doc, playhead: HeadSeen) {
        self.followed = playhead;
        match playhead.cue {
            Some(cue) => {
                if !self.selection.contains(cue) {
                    self.selection.set(cue);
                }
                self.rows.reveal(&doc.store, cue);
                self.rows.update(&doc.store, self.list);
                self.scroll_to = Some(cue);
            }
            None => self.selection.clear(),
        }
        // The playhead moved by itself, the operator chose no cue: a list in the inspector stays.
        if let Some((_, since)) = &mut self.inspected_list {
            *since = None;
        }
    }

    /// Opens `list` in a window of its own, or brings the one it has to the front.
    pub fn open_list_window(&mut self, list: CueListId) {
        if let Some(open) = self.list_windows.iter_mut().find(|w| w.list == list) {
            open.front = true;
            return;
        }
        self.list_windows_made += 1;
        self.list_windows.push(super::list_window::ListWindow::new(
            self.list_windows_made,
            list,
        ));
    }

    /// Shows the list in the inspector, as a list chosen in the sidebar is.
    pub fn inspect_list(&mut self, list: CueListId) {
        if self.inspected_list() != Some(list) {
            self.grid_refusal = None;
        }
        self.inspected_list = Some((list, None));
    }

    /// The list the inspector shows in place of the selected cues.
    pub fn inspected_list(&self) -> Option<CueListId> {
        self.inspected_list.as_ref().map(|(list, _)| *list)
    }

    /// A press in the cue list, or a cue chosen: the inspector shows the selected cues again.
    pub fn leave_list(&mut self) {
        self.inspected_list = None;
    }

    pub fn show_list(&mut self, list: CueListId) {
        if list != self.list {
            self.list = list;
            self.selection.clear();
            self.editing = None;
            self.chosen_tile = None;
            // The next sync selects its playhead's cue.
            self.placed = false;
            self.head_removed = false;
        }
    }

    /// The list just shown keeps the selection it is given, not its playhead's cue.
    pub fn keep_selection(&mut self, doc: &Doc) {
        self.placed = true;
        self.followed = self.head_now(&doc.store, self.list);
        self.rows.update(&doc.store, self.list);
    }

    /// The list the workspace window shows, also while a list window's command is carried out with
    /// that window's list in its place.
    pub fn own_list(&self) -> CueListId {
        let traded = self
            .acting_in
            .and_then(|id| self.list_windows.iter().find(|l| l.id == id));
        traded.map_or(self.list, |l| l.list)
    }

    /// The list a view of this workspace shows: a list window's, or the workspace window's.
    pub fn list_of_view(&self, view: Option<u64>) -> Option<CueListId> {
        match view {
            None => Some(self.own_list()),
            Some(id) if self.acting_in == Some(id) => Some(self.list),
            Some(id) => self
                .list_windows
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.list),
        }
    }

    /// Selects cues of the shown list and brings the last into view. The caller moves the
    /// playhead ([`Do::Choose`]).
    pub fn select(&mut self, doc: &Doc, ids: &[CueId]) {
        for id in ids {
            self.rows.reveal(&doc.store, *id);
        }
        self.rows.update(&doc.store, self.list);
        self.selection.set_all(ids);
        self.scroll_to = ids.last().copied();
    }

    /// Opens the editor on a cell, if that cell takes typing.
    pub fn edit_cell(&mut self, doc: &Doc, cue: CueId, field: Field) {
        let Some(c) = doc.store.cue(cue) else { return };
        // A cart draws no cells: an edit opened there would be unseen.
        let cart = doc.store.list(self.list).is_some_and(|l| l.is_cart());
        if doc.edit_locked() || cart || !field.is_typed(&doc.store, c) {
            return;
        }
        let text = field.text(&doc.store, c);
        self.editing = Some(CellEdit {
            cue,
            field,
            shown: text.clone(),
            text,
            new: true,
        });
        self.scroll_to = Some(cue);
    }

    /// An editing key with several cues chosen: a time opens in the inspector's one field for them
    /// all, where it takes typing; the number, the name and the target open nothing, nor does a
    /// list window, which has no inspector of its own.
    pub fn edit_in_inspector(&mut self, doc: &Doc, field: Field) {
        let one_for_all = matches!(field, Field::PreWait | Field::Duration | Field::PostWait);
        let store = &doc.store;
        let selected = self.selected(doc);
        let cues: Vec<_> = selected.iter().filter_map(|id| store.cue(*id)).collect();
        let cart = store.list(self.list).is_some_and(|l| l.is_cart());
        let here = !doc.edit_locked() && !cart && self.acting_in.is_none();
        if one_for_all && here && field.is_typed_for(store, &cues) {
            self.layout.inspector = true;
            self.inspector.open(super::inspector::Tab::Basics);
            self.inspector.focus_field = Some(field);
        }
    }

    /// Whether the list being drawn is where a screen reader's operator is: not under a question,
    /// and of the windows drawn inside one the one with the keys.
    pub fn lists_speak(&self, ctx: &egui::Context) -> bool {
        let here = !ctx.embed_viewports() || self.in_list_window == self.keys_in.is_some();
        here && !self.asking
    }

    pub fn selected(&self, doc: &Doc) -> Vec<CueId> {
        self.selection.in_order(&doc.store)
    }

    /// The press that opens a menu ends the typing, which the Mac's does not: a value refused by
    /// it is still one typed as what the menu asks for begins.
    pub(super) fn note_refusals(&mut self, ctx: &egui::Context, doc: &Doc) {
        let pressing = ctx
            .input(|i| i.pointer.any_down() || i.pointer.any_pressed() || i.pointer.any_released());
        if !pressing && !egui::Popup::is_any_open(ctx) {
            self.refusals_before = self.refusals + doc.edits_refused;
        }
    }
}

/// The list a window shows when it has none of its own: the first cue list, never a cart (a cart
/// has no playhead, so GO would fire nothing), unless the workspace holds carts alone.
fn first_list(doc: &Doc) -> Option<CueListId> {
    let workspace = doc.store.workspace();
    workspace
        .main_list()
        .or_else(|| workspace.cue_lists.first().map(|l| l.id))
}

/// What every part of the window is given.
pub struct View<'a> {
    pub doc: &'a Doc,
    pub win: &'a mut Window,
    pub out: &'a mut Vec<Do>,
    pub look: Look,
    /// Whether the engine can be reached through this window.
    pub bound: bool,
    pub recent: &'a [String],
    /// The first of the cues this app copied last, as Paste Properties reads the clipboard.
    pub copied: Option<&'a Cue>,
    /// Connect to Show is on: no show of this computer is in Show Mode.
    pub connect: bool,
    /// Whether this computer's desktops can be turned black now, and put back.
    pub desktops: (bool, bool),
    /// The engine has answered every edit sent: a field opened again shows what was typed in it.
    pub answered: bool,
    pub now: f64,
}

impl View<'_> {
    pub fn act(&mut self, action: Action) {
        self.out.push(Do::Act(action));
    }

    pub fn edit(&mut self, command: Command) {
        self.out.push(Do::Edit(command, None));
    }

    /// Carries out what a typed value makes, or says why it cannot be.
    pub fn commit(&mut self, edit: &CellEdit) {
        if edit.text == edit.shown {
            return;
        }
        let Some(c) = self.doc.store.cue(edit.cue) else {
            return;
        };
        match edit.field.command(&self.doc.store, c, &edit.text) {
            Ok(Some(command)) => self.edit(command),
            Ok(None) => {}
            Err(why) => self.out.push(Do::Refuse(why.to_owned())),
        }
    }
}

/// Draws the whole window.
pub fn show(ui: &mut Ui, view: &mut View<'_>, alarm: Option<&alarm::Shown>) {
    let look = view.look;
    let show_mode = view.doc.show_mode();
    // A drag over or let go in the last pass is told no longer.
    if view.win.new_drag.is_none() {
        view.win.carried = None;
    }
    let bar = Frame::new()
        .fill(look.bar)
        .inner_margin(Margin::symmetric(8, 2));
    let plain = Frame::new().fill(look.window);

    if let Some(alarm) = alarm {
        alarm::banner(ui, view, alarm);
    }
    // Exactly its height, its line included, so the window's areas sit where the Mac's do under
    // its title bar.
    Panel::top("menu")
        .frame(bar)
        .exact_size(MENU_BAR)
        .show(ui, |ui| menus::bar(ui, view));
    if view.doc.is_remote() {
        Panel::top("remote strip")
            .frame(Frame::new())
            .exact_size(remote_strip::HEIGHT)
            .show_separator_line(false)
            .show(ui, |ui| remote_strip::show(ui, view));
    }
    // The footer is the window's own colour, 36 points high, as on the Mac.
    Panel::bottom("footer")
        .frame(plain)
        .exact_size(footer::HEIGHT)
        .show_separator_line(false)
        .show(ui, |ui| {
            footer::show(ui, view);
            footer::wake(ui, view);
        });
    if ask_strip::is_shown(view) {
        Panel::bottom("ask strip")
            .frame(plain)
            .exact_size(ask_strip::HEIGHT)
            .show_separator_line(false)
            .show(ui, |ui| ask_strip::show(ui, view));
        view.win.update.since = None;
    } else {
        view.win.asked = None;
        if view.win.update.version.is_some() {
            Panel::bottom("newer version")
                .frame(plain)
                .exact_size(update_notice::HEIGHT)
                .show_separator_line(false)
                .show(ui, |ui| {
                    let chosen = update_notice::strip(ui, &look, &mut view.win.update);
                    view.out.extend(chosen.map(Do::Update));
                });
        }
    }

    // Little windows open over all but the menu bar, footer and GO area, inspector included.
    let whole = ui.available_rect_before_wrap();
    // As on the Mac the inspector spans the window under the list and the sidebar, keeps its
    // height as the window grows and leaves the list its least height.
    if !show_mode && view.win.layout.inspector && !view.win.inspector.popped {
        let room = ui.available_height();
        let most = (room - ABOVE_LIST - list_least(view, room)).max(INSPECTOR_LEAST);
        // As the Mac's soft height: what was dragged is what the inspector asks for, a short
        // window squeezes it, and it is that again once there is room. The panel keeps the size
        // it was last drawn at, so a squeezed size is let go of to be asked for again.
        let wanted = view.win.inspector_height.min(most).max(INSPECTOR_LEAST);
        let id = ui.scope_id().with("inspector");
        let drawn =
            egui::containers::panel::PanelState::load(ui.ctx(), id).map(|state| state.size().y);
        if drawn.is_some_and(|h| (h - wanted).abs() > 0.5) {
            ui.ctx()
                .data_mut(|d| d.remove::<egui::containers::panel::PanelState>(id));
        }
        let shown = Panel::bottom("inspector")
            .resizable(true)
            .default_size(wanted)
            .size_range(INSPECTOR_LEAST..=most)
            .show_separator_line(false)
            .frame(plain)
            .show(ui, |ui| {
                // A panel is as high as what is in it: kept where it was dragged to.
                ui.set_min_size(ui.available_size());
                inspector::show(ui, view);
            });
        // The divider, a point of the Mac's own colour: nothing is under a panel's own line, so
        // one that can be seen through would show whatever is behind the window.
        let top = shown.response.rect.top();
        let line = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), top - 0.5..=top + 0.5);
        ui.painter().rect_filled(line, 0, look.divider);
        // Only a drag of its divider (the panel's own resize handle) sets the height asked for.
        let dragged = ui
            .ctx()
            .read_response(id.with("__resize"))
            .is_some_and(|r| r.dragged() || r.drag_stopped());
        if dragged {
            view.win.inspector_height = shown.response.rect.height();
        }
    }
    // The sidebar keeps its width as the window grows; the list takes the rest.
    if view.win.layout.sidebar {
        let most = (ui.available_width() - LIST_LEAST_WIDTH).max(SIDEBAR_LEAST);
        Panel::right("sidebar")
            .resizable(true)
            .default_size(SIDEBAR_WIDTH.min(most))
            .size_range(SIDEBAR_LEAST..=most)
            .frame(plain)
            .show_separator_line(false)
            .show(ui, |ui| sidebar::show(ui, view));
    }
    view.win.go_button = egui::Rect::NOTHING;
    if masthead::shown(view) {
        Panel::top("masthead")
            .frame(plain)
            .show_separator_line(false)
            .show(ui, |ui| masthead::show(ui, view));
    }
    view.win.below_go = egui::Rect::from_min_max(
        egui::pos2(whole.left(), ui.available_rect_before_wrap().top()),
        whole.max,
    );
    if show_mode {
        view.win.find.close();
        view.win.load_bar.close();
    }
    // Find and Load to Time take the cue toolbar's row while they are open.
    if view.win.find.open {
        Panel::top("find")
            .frame(plain)
            .exact_size(BAR_HEIGHT)
            .show_separator_line(false)
            .show(ui, |ui| super::find::bar(ui, view));
    } else if view.win.load_bar.open {
        Panel::top("load to time")
            .frame(plain)
            .exact_size(BAR_HEIGHT)
            .show_separator_line(false)
            .show(ui, |ui| super::load_bar::bar(ui, view));
    } else if !show_mode && view.win.layout.toolbar {
        Panel::top("toolbar")
            .frame(plain)
            .exact_size(BAR_HEIGHT)
            .show_separator_line(false)
            .show(ui, |ui| toolbar::show(ui, view));
    }
    if !show_mode && view.win.layout.toolbox {
        Panel::left("toolbox")
            .frame(plain)
            .exact_size(super::toolbox::WIDTH)
            .show_separator_line(false)
            .resizable(false)
            .show(ui, |ui| super::toolbox::show(ui, view));
    }
    egui::CentralPanel::default()
        .frame(Frame::new().fill(look.row))
        .show(ui, |ui| {
            remote_strip::as_last_seen(ui, view, cue_list::show)
        });

    super::status::window(ui.ctx(), view);
    super::about::window(ui.ctx(), view);
    settings::window(ui.ctx(), view);
    super::missing_files::window(ui.ctx(), view);
    super::show_files::window(ui.ctx(), view);
    super::show_tools::windows(ui.ctx(), view);
    super::list_window::windows(ui.ctx(), view);
    inspector::window(ui.ctx(), view);
    super::effect_window::windows(ui.ctx(), view);
    super::format::windows(ui.ctx(), view);
    inspector::settle(ui.ctx(), view);
    super::midi::frame(view);
    if view.win.flash_until > view.now {
        ui.ctx().request_repaint_after(Duration::from_millis(60));
    }
}

/// The window's title.
pub fn title(doc: &Doc, win: &Window) -> String {
    let list = doc.store.list(win.list).map_or("", |l| l.name.as_str());
    strings::window_title(
        &doc.titled(),
        list,
        doc.store.document.dirty,
        doc.show_mode(),
    )
}

/// The menu bar's height: on the Mac the menus are on the screen's own bar, here they take a
/// row of the window, so the window is that much taller for the same room below.
pub const MENU_BAR: f32 = 28.0;
/// The least window: the macOS app's (800 by 500, the list's sideways scroll bar and the GO
/// area's standby box insets), and the menu bar.
pub const MIN_SIZE: egui::Vec2 = vec2(800.0, 521.0 + MENU_BAR);
/// The inner size a workspace window asks for when it has none of its own: the macOS app's
/// 1200 by 800, and the menu bar.
pub const DEFAULT_SIZE: egui::Vec2 = vec2(1200.0, 800.0 + MENU_BAR);
/// The launcher's own window: the macOS app's default size and its least.
pub const LAUNCHER_SIZE: egui::Vec2 = vec2(640.0, 400.0);
pub const LAUNCHER_LEAST: egui::Vec2 = vec2(560.0, 380.0);
/// The sidebar: its width when shown and the least a drag leaves it, the macOS app's.
pub const SIDEBAR_WIDTH: f32 = 280.0;
pub const SIDEBAR_LEAST: f32 = 250.0;
/// The inspector: its height when first shown and the least a drag leaves it.
pub const INSPECTOR_HEIGHT: f32 = 320.0;
pub const INSPECTOR_LEAST: f32 = 180.0;
/// What the inspector's Basics tab needs to be drawn whole, its message line included.
const INSPECTOR_WHOLE: f32 = 223.0;
/// The room kept for a sideways scroll bar, as the Mac's.
pub const SIDEWAYS_BAR: f32 = 15.0;
/// The least the cue list keeps beside the sidebar and above the inspector: one row and the
/// sideways scroll bar under it, under the header.
pub const LIST_LEAST_WIDTH: f32 = 200.0;
pub const LIST_LEAST_HEIGHT: f32 = 56.0 + SIDEWAYS_BAR;
/// The least height the shown list keeps above the inspector, where the two and what stands over
/// them share `room`: a cue list's [`LIST_LEAST_HEIGHT`]; a cart's one whole row of tiles, though
/// no more than leaves the inspector its Basics tab whole (the tiles shrink instead).
fn list_least(view: &mut View<'_>, room: f32) -> f32 {
    let store = &view.doc.store;
    if store.list(view.win.list).is_some_and(|l| l.is_cart()) {
        let size = store.workspace().settings.cart_tile_size;
        let asked = super::cart::least_height(size);
        view.win.cart_room = view.win.cart_room.max(asked);
        (view.win.cart_room)
            .min(room - ABOVE_LIST - INSPECTOR_WHOLE)
            .max(LIST_LEAST_HEIGHT)
    } else {
        view.win.cart_room = 0.0;
        LIST_LEAST_HEIGHT
    }
}

/// The cue toolbar's and the find bar's height.
pub const BAR_HEIGHT: f32 = 36.0;
/// What stands over the list at the least: the GO area (56 points and its margins), the cue
/// toolbar (36) and the list's header (28).
const ABOVE_LIST: f32 = 140.0;
/// What a monitor keeps around a window's inside: the window's frame and title bar, and the
/// taskbar. The system does not tell the app its work area, so this is the usual one's.
pub(crate) const SCREEN_RESERVE: egui::Vec2 = vec2(16.0, 96.0);

/// Where a new window of inner size `wanted` goes on a monitor of `monitor` points, when it
/// does not fit there: the largest inner size that does, never under [`MIN_SIZE`], and the
/// window's top-left corner that centres it. `None` when it fits as it is or the monitor is not
/// known: the system places it.
pub fn fit(wanted: egui::Vec2, monitor: Option<egui::Vec2>) -> Option<(egui::Vec2, egui::Pos2)> {
    let monitor = monitor.filter(|m| m.is_finite() && m.x > 1.0 && m.y > 1.0)?;
    let room = monitor - SCREEN_RESERVE;
    if wanted.x <= room.x && wanted.y <= room.y {
        return None;
    }
    let size = wanted.min(room).max(MIN_SIZE);
    let corner = ((room - size) * 0.5).max(egui::Vec2::ZERO);
    Some((size, corner.to_pos2()))
}

/// A list's playhead as a window's selection was last brought to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct HeadSeen {
    pub cue: Option<CueId>,
    /// The number of the change that put it there.
    rev: u64,
    /// How often it had been asked to move here.
    asks: u64,
    /// The cue was removed while it was selected.
    gone: bool,
}

impl HeadSeen {
    /// `cue`, the playhead's, was removed while it was selected.
    pub fn removed(&mut self, cue: CueId) {
        self.cue = Some(cue);
        self.gone = true;
    }

    /// Whether the playhead has moved since, to where it is `now`. One asked to move here that is on
    /// the same cue by a later change went and was brought back between two frames: the selection
    /// that asked is elsewhere. With nothing asked here the selection was not taken from it. Off a
    /// cue that was removed only another cue counts: the news of the move to it can come later.
    pub fn is_left_for(&mut self, now: Self) -> bool {
        if self.gone {
            return self.cue != now.cue;
        }
        if self.cue == now.cue && self.asks == now.asks {
            self.rev = now.rev;
        }
        self.cue != now.cue || self.rev != now.rev
    }
}

/// The first of `heads` that was selected and is gone.
pub(super) fn removed_head(
    store: &Store,
    selection: &Selection,
    heads: [Option<CueId>; 3],
) -> Option<CueId> {
    let mut heads = heads.into_iter().flatten();
    heads.find(|head| store.cue(*head).is_none() && selection.contains(*head))
}

#[cfg(test)]
mod fit_tests {
    use super::*;

    /// A window too large for its monitor is made the largest that fits there, and centred; one
    /// that fits, or on a monitor not known, is left to the system.
    #[test]
    fn a_new_window_fits_on_a_small_monitor_and_is_left_alone_on_a_large_one() {
        let (size, corner) = fit(DEFAULT_SIZE, Some(vec2(1024.0, 768.0))).unwrap();
        assert_eq!(size, vec2(1008.0, 672.0));
        assert_eq!(corner, egui::Pos2::ZERO);
        // Only the side that does not fit is made smaller, and the window is centred on it.
        let (size, corner) = fit(DEFAULT_SIZE, Some(vec2(1100.0, 1080.0))).unwrap();
        assert_eq!(size, vec2(1084.0, 828.0));
        assert_eq!(corner, egui::pos2(0.0, 78.0));
        assert_eq!(fit(DEFAULT_SIZE, Some(vec2(1920.0, 1080.0))), None);
        assert_eq!(fit(DEFAULT_SIZE, None), None);
        // A monitor smaller than the least window: the least window, from the corner.
        let (size, corner) = fit(DEFAULT_SIZE, Some(vec2(640.0, 480.0))).unwrap();
        assert_eq!((size, corner), (MIN_SIZE, egui::Pos2::ZERO));
        // Nonsense from the system changes nothing.
        for odd in [
            vec2(f32::NAN, 768.0),
            vec2(0.0, 0.0),
            vec2(f32::INFINITY, 900.0),
        ] {
            assert_eq!(fit(DEFAULT_SIZE, Some(odd)), None);
        }
    }
}

#[cfg(test)]
pub(crate) mod head_tests {
    use openlab_core::protocol::{
        Delete, DocumentState, Mover, RuntimeChange, ServerMessage, Snapshot, TransportAction,
        Upsert,
    };
    use openlab_core::{Command, NetworkPatchId, PatchId, Workspace, WorkspaceId};

    use super::*;
    use crate::store::Leaves;

    pub(crate) fn workspace(list: CueListId) -> Workspace {
        let id = uuid::Uuid::from_u128;
        Workspace::new_empty(
            WorkspaceId(id(1)),
            list,
            PatchId(id(3)),
            NetworkPatchId(id(4)),
        )
    }

    pub(crate) fn store(workspace: Workspace) -> Store {
        Store::new(Snapshot {
            revision: 1,
            runtime_seq: 0,
            document: DocumentState::default(),
            workspace,
            cue_states: Vec::new(),
            problems: Vec::new(),
            group_warnings: Vec::new(),
            playheads: Vec::new(),
            active_list: None,
            previewing: Vec::new(),
            previews_fading: Vec::new(),
            played: Vec::new(),
            playlist_next: Vec::new(),
            warnings: Vec::new(),
            media_durations: Vec::new(),
            shown_times: Vec::new(),
            auditioning: Vec::new(),
        })
    }

    /// A list whose playhead stands on cue 1, as this app's store has it, other people about; what comes from the
    /// engine and what is sent there, in the order the test says.
    struct Heads {
        store: Store,
        seq: u64,
    }

    impl Heads {
        const LIST: CueListId = CueListId(uuid::Uuid::from_u128(2));

        fn cue(n: u128) -> CueId {
            CueId(uuid::Uuid::from_u128(n))
        }

        fn new() -> Self {
            let store = store(workspace(Self::LIST));
            let mut heads = Self { store, seq: 0 };
            heads.told(1, None);
            heads
        }

        /// The playhead goes to `cue`; the change has the message's number.
        fn told(&mut self, cue: u128, by: Option<Mover>) {
            self.seq += 1;
            let seq = self.seq;
            let changes = vec![RuntimeChange::Playhead {
                list: Self::LIST,
                cue: Some(Self::cue(cue)),
                rev: seq,
                active: false,
                by,
            }];
            self.store.apply(ServerMessage::Runtime { seq, changes });
        }

        fn asks(&mut self, cue: u128) -> u64 {
            self.store.transport_sent(&TransportAction::SetPlayhead {
                list: Self::LIST,
                cue: Some(Self::cue(cue)),
            })
        }

        /// The cue seen as GO is pressed at `now`, since which change, and how much
        /// pressed before is on its way; `None`: nobody can say.
        fn goes(&self, now: f64) -> Option<(u128, u64, u32)> {
            match self.store.go_seen(Self::LIST, false, now)? {
                TransportAction::GoSeen {
                    cue, rev, pending, ..
                } => Some((cue?.0.as_u128(), rev, pending)),
                other => panic!("{other:?}"),
            }
        }

        /// As [`Self::goes`], with nothing on its way.
        fn seen(&self, now: f64) -> Option<(u128, u64)> {
            let (cue, rev, pending) = self.goes(now)?;
            (pending == 0).then_some((cue, rev))
        }
    }

    /// Another person's move, by itself or by a GO, is not known here until it was drawn a
    /// moment; one made here, or by nobody, surprises no one.
    #[test]
    fn a_go_says_what_was_drawn_as_standing_by_and_since_when() {
        let mut heads = Heads::new();
        for by in [None, Some(Mover::You)] {
            heads.told(2, by);
            assert_eq!(heads.seen(0.0), Some((2, heads.seq)));
        }
        heads.told(3, Some(Mover::Person(0)));
        assert_eq!(heads.seen(0.0), Some((2, 3)));
        // The list is made the active one, its playhead where it was: no news of the move.
        heads.store.apply(ServerMessage::Runtime {
            seq: heads.seq + 1,
            changes: vec![RuntimeChange::Playhead {
                list: Heads::LIST,
                cue: Some(Heads::cue(3)),
                rev: heads.seq,
                active: true,
                by: Some(Mover::You),
            }],
        });
        assert_eq!(heads.seen(0.0), Some((2, 3)));
        heads.seq += 1;
        heads.store.heads_drawn(1.0);
        assert_eq!(heads.seen(1.2), Some((2, 3)));
        assert_eq!(heads.seen(1.4), Some((3, 4)), "seen by now");
        heads.told(4, Some(Mover::Person(0)));
        heads.store.head_chosen(Heads::LIST);
        assert_eq!(heads.seen(1.4), Some((4, 6)), "clicked");
    }

    /// Whatever comes while a request of one's own is on its way that may move the playhead, a GO
    /// is for what stands by after it; its answer can overtake the change it made.
    #[test]
    fn a_go_after_a_request_of_ones_own_says_so_until_that_is_known_here() {
        let mut heads = Heads::new();
        heads.asks(3);
        let sent = heads.asks(4);
        heads.told(3, Some(Mover::Person(7)));
        assert_eq!(heads.goes(0.0), Some((1, 1, 2)));
        heads.store.transport_answered(sent - 1, Some(heads.seq));
        heads.store.transport_answered(sent, Some(heads.seq + 1));
        assert_eq!(heads.seen(0.0), None, "answered, and not applied");
        heads.told(4, Some(Mover::You));
        assert_eq!(heads.seen(0.0), Some((4, 3)));
        // Another's after it is news again.
        heads.told(2, Some(Mover::Person(7)));
        assert_eq!(heads.seen(0.0), Some((4, 3)));
        // Put where it stands already: that is said too, and it is what the operator wants.
        let sent = heads.asks(2);
        heads.told(2, Some(Mover::You));
        heads.store.transport_answered(sent, Some(heads.seq));
        assert_eq!(heads.seen(0.0), Some((2, 5)));
        let sent = heads.store.transport_sent(&TransportAction::ResetAll);
        assert_eq!(heads.seen(0.0), None);
        // One refused after it counts for as long: the engine counts back from the GO.
        let refused = heads.asks(1);
        heads.store.transport_answered(refused, None);
        assert_eq!(heads.goes(0.0), Some((2, 5, 2)));
        heads.store.transport_answered(sent, Some(heads.seq));
        for other in [TransportAction::StopAll, TransportAction::PauseAll] {
            let sent = heads.store.transport_sent(&other);
            assert_eq!(heads.goes(0.0), Some((2, 5, 1)), "{other:?}");
            heads.store.transport_answered(sent, Some(heads.seq));
            assert_eq!(heads.seen(0.0), Some((2, 5)), "{other:?}");
        }
    }

    /// A step goes from the cue put there last, or seen; from where a GO on its way leads nobody
    /// knows, and once that was asked for a GO is for no cue anybody knows, until all is told.
    #[test]
    fn a_step_goes_from_a_cue_the_operator_knows() {
        let mut heads = Heads::new();
        let list = Heads::LIST;
        let known = |n| Leaves::Known(Some(Heads::cue(n)));
        heads.told(5, Some(Mover::Person(7)));
        assert_eq!(heads.store.step_from(list, 0.0), known(1));
        let moved = heads.asks(2);
        assert_eq!(heads.store.step_from(list, 0.0), known(2));
        let go = heads.store.go_seen(list, false, 0.0).unwrap();
        let sent = heads.store.transport_sent(&go);
        assert_eq!(heads.store.step_from(list, 0.0), Leaves::Unknown);
        heads.store.lose_head(list);
        assert_eq!(heads.goes(0.0), None);
        heads.store.transport_answered(moved, Some(heads.seq));
        heads.told(3, Some(Mover::You));
        assert_eq!(heads.goes(0.0), None);
        heads.store.transport_answered(sent, Some(heads.seq));
        assert_eq!(heads.seen(0.0), Some((3, heads.seq)));
        // A click says where it is to be, whatever was before.
        heads.store.hotkey_sent(1);
        heads.store.lose_head(list);
        heads.asks(4);
        assert_eq!(heads.store.step_from(list, 0.0), known(4));
        assert_eq!(heads.goes(0.0).map(|(.., pending)| pending), Some(2));
    }

    /// Refused, or lost with the link, it changed nothing: what is not known here still is not.
    #[test]
    fn a_refused_move_of_ones_own_counts_no_more() {
        let mut heads = Heads::new();
        heads.told(3, Some(Mover::Person(7)));
        let sent = heads.asks(4);
        assert_eq!(heads.seen(0.0), None);
        heads.store.transport_answered(sent, None);
        assert_eq!(heads.seen(0.0), Some((1, 1)));
    }

    /// A cue asked for long ago, which GO has passed since, goes with the playhead's: the
    /// playhead's own is the head, also while the engine still names it.
    #[test]
    fn a_cue_asked_for_before_is_not_the_head_when_the_playheads_goes_too() {
        head_goes_with_another(false);
    }

    /// The playhead has just come to the cue asked for, and both it and the one it came from go
    /// before a frame shows that.
    #[test]
    fn the_cue_the_playhead_has_come_to_is_the_head_before_the_one_it_left() {
        head_goes_with_another(true);
    }

    fn head_goes_with_another(came_to_asked: bool) {
        let id = uuid::Uuid::from_u128;
        let list = CueListId(id(2));
        let mut doc = Doc::unattached(store(workspace(list)));
        let cues: Vec<CueId> = (0..3)
            .map(|index| {
                let (command, cue) =
                    crate::cues::add(&doc.store, list, &[], "wait", None, None).unwrap();
                let Command::AddCue { cue: made, .. } = command else {
                    panic!("an add");
                };
                doc.store.apply(ServerMessage::ModelChanged {
                    revision: index + 2,
                    upserts: vec![Upsert::Cue {
                        list,
                        parent: None,
                        index,
                        cue: Box::new(made),
                    }],
                    deletes: Vec::new(),
                });
                cue
            })
            .collect();
        let playhead = |doc: &mut Doc, seq, cue| {
            let changes = vec![RuntimeChange::Playhead {
                list,
                cue,
                rev: seq,
                active: true,
                by: None,
            }];
            doc.store.apply(ServerMessage::Runtime { seq, changes });
        };
        playhead(&mut doc, 1, Some(cues[1]));
        let mut window = Window::new(&doc, Layout::default());
        window.sync(&doc, false, 0.0);
        window.head_asked.insert(list, cues[0]);
        window.select(&doc, &cues[..2]);
        if came_to_asked {
            window
                .playhead_asked
                .insert(list, (cues[0], Call::default()));
            playhead(&mut doc, 2, Some(cues[0]));
        }
        doc.store.apply(ServerMessage::ModelChanged {
            revision: 5,
            upserts: Vec::new(),
            deletes: cues[..2].iter().map(|id| Delete::Cue { id: *id }).collect(),
        });
        // A frame falls between the two messages.
        window.sync(&doc, false, 0.0);
        window.playhead_asked.clear();
        window.sync(&doc, false, 0.0);
        playhead(&mut doc, 3, Some(cues[2]));
        window.sync(&doc, false, 0.0);
        assert_eq!(window.selection.in_order(&doc.store), []);
    }

    /// An add undone before the engine has answered the playhead move to the added cue, or
    /// after its answer and before its move shows: the cue is the head all the same, so the
    /// playhead's move on past it selects nothing.
    #[test]
    fn an_add_undone_before_the_playhead_is_answered_leaves_nothing_selected() {
        for answered_first in [false, true] {
            let id = uuid::Uuid::from_u128;
            let list = CueListId(id(2));
            let workspace = workspace(list);
            let mut doc = Doc::unattached(store(workspace));
            let mut revision = 1;
            let mut add = |doc: &mut Doc, index: u64| {
                let (command, cue) =
                    crate::cues::add(&doc.store, list, &[], "wait", None, None).unwrap();
                let Command::AddCue { cue: made, .. } = command else {
                    panic!("an add");
                };
                revision += 1;
                doc.store.apply(ServerMessage::ModelChanged {
                    revision,
                    upserts: vec![Upsert::Cue {
                        list,
                        parent: None,
                        index,
                        cue: Box::new(made),
                    }],
                    deletes: Vec::new(),
                });
                cue
            };
            let playhead = |doc: &mut Doc, seq, cue| {
                let changes = vec![RuntimeChange::Playhead {
                    list,
                    cue,
                    rev: seq,
                    active: true,
                    by: None,
                }];
                doc.store.apply(ServerMessage::Runtime { seq, changes });
            };
            let first = add(&mut doc, 0);
            let next = add(&mut doc, 1);
            playhead(&mut doc, 1, Some(first));
            let mut window = Window::new(&doc, Layout::default());
            window.sync(&doc, false, 0.0);
            assert_eq!(window.selection.in_order(&doc.store), [first]);

            let added = add(&mut doc, 1);
            window.select(&doc, &[added]);
            window.ask_playhead(list, added, Call::default());
            if answered_first {
                window.playhead_asked.clear();
            }
            window.sync(&doc, false, 0.0);
            playhead(&mut doc, 2, Some(added));
            doc.store.apply(ServerMessage::ModelChanged {
                revision: revision + 1,
                upserts: Vec::new(),
                deletes: vec![Delete::Cue { id: added }],
            });
            playhead(&mut doc, 3, Some(next));
            window.sync(&doc, false, 0.0);
            // The answer, if it was still to come.
            window.playhead_asked.clear();
            window.sync(&doc, false, 0.0);
            assert_eq!(
                window.selection.in_order(&doc.store),
                [],
                "answered first: {answered_first}"
            );
        }
    }
}
