# Narrator and other screen readers (UI-05)

What is said is the same in both apps (rows Q2015-Q2020 in skill `qlab-behaviour`). Files: `ui/spoken.rs`, `strings/spoken.rs`. The tree is egui's AccessKit one (eframe's `accesskit` feature), built only once a screen reader asks for it.

- `spoken::listens` is that question. Anything worked out for a reader stands behind it or inside a `widget_info` or `accesskit_node_builder` closure, never before one: with no reader a frame does nothing for it.
- A row or tile is `spoken::item` (a list item with selected, its place among all rows, and for a group open or closed) with the words of `spoken::row`; what holds them is `spoken::items` (a list box with the whole count). Only rows in view have nodes. `WidgetInfo::selected` would make a row a tick box to Windows.
- Order: number and name, state and marks (joined by commas), a semicolon, then why it is broken, type, target, times that are not zero, continue mode, level in groups. Never a running time. Tests find a row by its title followed by `,` or `;` (`Screen::row`).
- The list has no toolkit focus, so arrows alone would be silent: the plugin `Speech` names the row chosen last as the focus in the tree handed to the system, and nothing else changes. It names only a node that is in the tree (AccessKit stops on another): the list itself while the row is out of view.
- A reader can put egui's own focus on a row or button. It chooses nothing and moves no playhead. An arrow the list takes lets that focus go (`spoken::list_moved`), or egui would step it to the next button (from GO to Group, which Return then presses); the reader follows the row.
- A reader's press, and Return on what has egui's focus, is a click with no pointer: ask `spoken::pressed` before anything that reads the pointer's place, which rests elsewhere. A tile's start and its release go as two messages: a batch with a release is refused.
- egui hands a reader's press to a control under a question too. `Speech` takes such requests out of the input before anything is drawn, for every control at once: under a modal layer, or drawn before a blocker in the same window. A blocker is drawn with `spoken::blocker` alone, never by hand.
- GO's name goes on with the cue it fires (`Screen::go_button` in tests). Stop All has no button in either app: its key only.
- `spoken::Notices` tells a cue that breaks, Show Mode on and off and the alarm's words once each, through two live nodes used by turns, so the same words are news again. Cues that break within 2 seconds of a notice are one notice. The words go after 10 seconds, the alarm's with its card. The window in front tells the alarm.
- Something clickable needs a name or `spoken::unspoken` (`whatever_can_be_pressed_has_a_name`).

## Flows and their tests (`tests/flows.rs`)
- A list of several kinds of cue, read row by row: `a_row_says_its_cue_its_state_type_target_and_times`.
- Arrows and GO, locked and unlocked: `the_arrow_keys_speak_the_row_they_come_to_and_selected_is_not_standing_by`.
- A group closed and opened: `a_group_says_whether_it_is_open_and_its_cues_how_deep_they_are`.
- 2,000 cues, scrolled: `a_long_list_gives_the_reader_only_the_rows_in_view_and_their_places`.
- A press and a focus by the reader, then Space, arrows and Esc: `a_readers_press_chooses_the_row_and_its_focus_changes_no_key`.
- A question or sheet up: `a_readers_press_under_a_question_does_nothing`, `a_readers_press_is_the_import_sheets_alone_while_it_is_up` and `a_readers_press_under_the_size_dialog_leaves_the_editors_tab` (`tests/settings.rs`).
- Return on a row with the mouse elsewhere: `return_on_a_row_the_reader_is_on_asks_for_no_file`; Down from GO: `down_with_the_reader_on_go_takes_it_to_the_row_and_to_no_button`.
- GO: `go_says_the_cue_it_fires_and_a_readers_press_is_a_go_under_the_double_go_protection`; the sidebar's buttons: `the_transport_buttons_say_whether_they_can_be_pressed_and_work_by_a_readers_press`.
- Notices: `a_cue_that_breaks_and_show_mode_are_told_once_and_a_playing_cue_never`, `an_engine_lost_and_back_is_told_once_each`.
- A cart: `a_tile_says_its_cue_and_state_and_starts_by_a_readers_press`.
