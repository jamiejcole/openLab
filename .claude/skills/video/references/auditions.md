# Pictures of auditions (PB-09)

Engine `control/audition_pictures.rs`; core's side is skill `cue-engine`, reference `audition.md`; sound and limits: skill `engine-control`, "Audition". Decisions: skill `qlab-behaviour` Q1720-Q1731, Q1770-Q1779.

## Must not break
- What the show's stage host is sent, and what the house hears, is the same with auditions in windows beside it as without: `an_audition_in_a_window_leaves_the_shows_pictures_and_sound_as_they_are`.
- The auditions' stage host stopping ends its auditions and nothing else, and none is sent to the next one.
- A missing stage or stage host never puts an audition on the show's outputs.

## One code, a table for each place
- `Place`: `Show`, `Outputs` (row `unchanged` or a stage: the show's stage host), `Windows` (the auditions' stage host), `Nowhere` (row `none`: no stage host, so a start plays at once and only its times run).
- Each has a `Pictures` table. `DocCx::turned(place)` (and `Engine::turned`) swaps in that table, its stage host link (`stages::Link`) and the doc's audition voices, and swaps back when dropped, on an unwind too. The picture code then runs as for the show and can find nothing of it.
- Never feed the cue engine or call `follow` / `after` while turned: gather an `Effects`, drop the turn, then `follow_auditions`. Never turn twice.
- Picture code asks `side_state`, `side_run_of`, `side_fade_ramps`, `shown_on` and `sound_outlet`, never the cue engine directly: they answer for the side turned to. A new question to the engine there needs one.
- A step added to the show's pictures (tick, edits, closing, a stop of everything) needs its counterpart through `each_audition_place`, or auditions miss it.
- Ids of pictures and sequences are numbered from the table (`Pictures::numbered`): the show's stage host names a picture, and its id says whose it is; a sound waiting with a sequence is found by the table that began it.
- `Outputs` shares the clock told with the show's table, so the one stage host's clock never goes back.
- Nothing is opened ahead for auditions, and none takes a picture opened ahead for the show.

## The auditions' stage host
- Same program and settings as the show's (`ControlConfig::stage_host`; `audition_host` in tests), started by the first audition in a window; starts wait until it is up, with the sounds of their sequence.
- Its stages are copies (`sync_audition_stages`, each doc's part from its own workspace) with no regions, no black and no routes, so no display is ever covered; the window is the stage's `monitor`.
- It ends `UNUSED_LIMIT` (5 minutes) after the last picture with no window open, with the last doc that used it, and with the engine. Events carry the number of the supervisor that sent them, so a late one of a host already ended is dropped.
- Its `StageHost` supervisor is its own: restarts, pauses, effects off and log budget. Off stays off over a new one (`StageHostConfig::effects`). While it is paused, or with no video output, an audition in a window is refused (`AuditionLimit::Window`).
- A stop of it, for any reason, ends its auditions (`lose_audition_pictures`, notice `audition_failed` each). The next is told to drop their pictures: one may have reached it before the stop was known.
- It is sent pictures only once the control thread knows it is up, then all of them, so none is opened twice.
- No picture there is paced by a display: a movie on the video clock follows the audio clock.

## On the show's stage host
- A stop of it ends the auditions drawn there too, never sent again. If one was opening or decoding then, the crash is not counted against the show's pictures (`show_host_stopped`). It holds `GUEST_PICTURES` (16) beside the show's `MAX_PICTURES`.

## Windows
- Open: `AuditionPictures::open`, by stage. An audition's start opens its stage's; the operator closing it (`MonitorClosed`) or `set_audition_windows` off leaves the cue running unseen. On opens those of the stages auditioned since the doc was opened. The last app connection ending closes all.
- Where a window was is not remembered; it opens as a new monitor does.
- An edit of a cue's stage leaves its audition where it is; the stage deleted ends it (`follow_audition_looks`).

## Tests
- `tests/control/audition_pictures.rs`: the control loop with two shell stand-ins, one flow a test; what each stage host was sent says what it would draw.
- Not covered there: the window as drawn (title, float, close button) on macOS and Windows; it is the monitor window's code, tested as such.
