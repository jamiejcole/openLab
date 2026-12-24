# Collaboration in the Windows app (NET-06)

As the macOS app's (skill `mac-app`, `references/collaboration.md`): the same surfaces, words, rules and "must not break" list. The decisions are skill `qlab-behaviour`, Q1820 to Q1829 and Q1967 to Q1973, Q1986 to Q1992 and Q1997 to Q2008. What differs is where it lives.

## Pieces
- `collab.rs`: what is allowed in a show (`edit_locked`, `notes_locked`, `edit_refusal`, `control_refusal`, `link_down`, `shares_editing`), all "yes" for a show of this computer. `Store::host` names the show computer (from the `workspaces` list, kept across snapshots); `Store::remote` and `Store::collaboration` are the engine's last word.
- `Client::ask_doc_as` is the one gate: every message for another computer's show is judged there by core's own `message_class`, so what is known to be refused is never sent. The end of a press is left to the show computer.
  A refusal goes to `Doc::refuse` with the code it rests on, which the strip shows, never to a dialog; `Doc::receive` lets it go once a change of the rights, the link or the mode makes it untrue. A connection to such a show has no request deadline; `Client::answering` still knows of what was sent.
- Such a doc goes on its own connection's `closed`, not on the app connection's, which can overtake the reason (`ClientEvent::RemoteEnded`). After an engine restart it is joined again by its address (`reattach.rs`, `Rejoin`), each on its own, holding up nothing else. A window closed meanwhile stays closed: the show is left as soon as it has been joined (`Client::left`).
- What opens the settings, a patch's or a stage's editor from a view asks `View::refuses_settings` first; an `Action` is judged in `App::act` (`is_host_only`).
- A cue hotkey pressed with a remote window in front goes to the engine when a show open here uses it too, for a cue, a list or a cart (`App::fires_here`), else it is refused.
- Notes half typed when a show locks are refused by the gate and kept as any refused notes are (`ui/notes_notice.rs`).
- `ui/remote_strip.rs`: the strip under the menu bar, and the last refusal for 12 s; `as_last_seen` draws the list, cart, masthead's texts and sidebar while the link is down (dimmed, with `Look::at_rest` for the state colours); a list window and the inspector's window say it in their own foot. `ui/connect.rs`: the Connect to Show window, one for the app, drawn after the launcher or the workspaces.
  - It asks the engine what shows it has found (`find_shows`) once a second while it is open, which is also what keeps the engine looking; `State::take_found` keeps the chosen show by its tag and address, never by its row or the tag alone, which anybody can repeat.
  - The list of shows found has one height whatever is in it, so the fields under it never move.
- `ui/ask_strip.rs`: whether a new computer may join, a panel over the footer and a row of the Collaboration page. Its buttons have ids of the computer's key, give the keys back, and are off for `SETTLES`, on egui's time so that tests step it.
- Who else has what selected: `Store::others_at` by cue; the list's last column (`cue_list::draw_others`, `Columns::others`) is there only while `Doc::others_here`. `Window::selection_to_tell` says what to tell the others of this window's: the list the keys are in, when it changed, one telling at a time.
- Following: `Doc::follows_here` (the View menu's `FollowSelection`), `Doc::locks_playhead` for both kinds of show, `Doc::end_following` when the right or the link goes.
- A GO beside other people says what its operator saw (`Store::seen`, asked by `App::as_seen` while `Doc::others_here`): the cue drawn with its change's `rev`, the one before for 0.3 s after another person's (egui's time, stepped by tests); `After` while a request of this app's about that list is on its way (`Store::heads_asked`). `Store::head_request` puts the number of the request before into it as it is sent.
  - `go_rule_tests.rs` plays two or three people with slow links on real stores and the real control loop against a plain model of the rule: change the model first.
- `ui/show_files.rs` (`Tool::ShowFiles`, state in `settings::State::show_files`): choosing a cue's file from the show computer's folder, reached from `App::choose_file` for a remote show, so every way to choose one leads there and never to the system's dialog. `why_not` says why none can be chosen; it greys Choose in the inspector and the open window alike.
  - Its table is Find Missing Files' (`missing_files::table_ground`, `cell_text`), only the rows in view made. Each asking has a number (`State::asked`), so an answer for a window closed or asked anew meanwhile is dropped; a list that could not be used for a while (`stale`) is read again before it can be.
- `ui/leave.rs`: a remote window closes with no question once the last edit is answered (3 s at most); a quit waits as long. `Kind::DeleteForGood` and `DeleteList { last }` are the questions before a final delete; `App::take_in` takes them away when the show locks.
- Why a show ended is a card like the alarm's, which takes no keys (`App::remote_ended`); with a show of this computer in Show Mode it is a footer line.
- `ui/settings/collaboration.rs`: each tick and Forget has an id of its computer's key. By egui's own count they change as the code's time goes or a computer joins, and a click under way is lost or lands on another computer.

## Network
- The engine listens on port 53100 only while a show is shared. The installer adds no firewall rule: it is per user and may not. Windows asks about `openlab-engine.exe` the first time it listens, for OSC already, and that answer covers this port too; the page says so.
- Finding shows uses UDP port 5353, which the same answer covers. With nothing found for 5 s the window says to look at the firewall (`strings/collab.rs` `finding`).

## Tests and pictures
- `tests/collab.rs`: the app on two real engines, a test for each flow by what the operator does (`flow_a_` to `flow_f_`: choosing files; `ask_1_` to `ask_5_`: asking first, which `share` switches off elsewhere; `dots_1_` to `dots_3_`: who has what selected; `lock_1_` to `lock_11_`: following, and GO). `Pair::until` draws both. `pair_on_a_network` gives the two a port of their own on the loopback to find each other by; without it an engine under test finds nothing (`FindState::Unavailable`).
- `--example shots -- <folder> remote` draws a real join, a refusal, choosing a file and the end; `--example twins` runs the Mac's scenarios `remote-show*`, `settings-collaboration*` and `connect-to-show*` (`examples/twins/remote.rs`).
