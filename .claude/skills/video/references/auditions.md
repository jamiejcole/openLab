# Pictures of auditions (PB-09)

Engine `control/audition_pictures.rs`; core's side is skill `cue-engine`, reference `audition.md`; sound and limits: skill `engine-control`, "Audition". Decisions: skill `qlab-behaviour` Q1720-Q1731, Q1770-Q1779, Q2021-Q2024.

## Must not break
- What the show's stage host is sent (but for `auditions`, that some are beside it), and what the house hears, is the same with auditions in windows as without: `an_audition_in_a_window_leaves_the_shows_pictures_and_sound_as_they_are`.
- The auditions' stage host stopping ends its auditions and nothing else, and none is sent to the next one.
- Trying a cue out never costs the show's pictures an effect or a blend mode ("Too much for the graphics card", below).
- A missing stage or stage host never puts an audition on the show's outputs.
- An audition never uses up the restarts of the show's stage host, and a file found to have crashed a stage host twice is opened by neither side ("Crashes", below).
- Only the window, the default, protects the show's picture. On the cue's own stage (`unchanged`) or a chosen one an audition is drawn by the show's stage host: a file that crashes it takes every stage down until it is up again (about 150 ms), as any cue's would. Never write that auditions cannot touch the show's pictures.

## One code, a table for each place
- `Place`: `Show`, `Outputs` (row `unchanged` or a stage: the show's stage host), `Windows` (the auditions' stage host), `Nowhere` (row `none`: no stage host, so a start plays at once and only its times run).
- Each has a `Pictures` table. `DocCx::turned(place)` (and `Engine::turned`) swaps in that table, its stage host link (`stages::Link`) and the doc's audition voices, and swaps back when dropped, on an unwind too. The picture code then runs as for the show and can find nothing of it.
- Never feed the cue engine or call `follow` / `after` while turned: gather an `Effects`, drop the turn, then `follow_auditions`. Never turn twice.
- Picture code asks `side_state`, `side_run_of`, `side_fade_ramps`, `shown_on` and `sound_outlet`, never the cue engine directly: they answer for the side turned to. A new question to the engine there needs one.
- A step added to the show's pictures (tick, edits, closing, a stop of everything) needs its counterpart through `each_audition_place`, or auditions miss it.
- Ids of pictures and sequences are numbered from the table (`Pictures::numbered`): the show's stage host names a picture, and its id says whose it is; a sound waiting with a sequence is found by the table that began it.
- `Outputs` shares the clock told with the show's table, so the one stage host's clock never goes back.
- No audition takes a picture opened ahead for the show; theirs are in a table of their own (below).

## Opened ahead (always audition)
- While a doc's always audition is on and pictures are auditioned in windows, the next cue with a picture near the active list's playhead (`next_pictures`) is open on the auditions' stage host, which is started for it; no window opens. One a doc, by the show's prime code turned to `Windows` (`open_ahead_for_audition`).
- **The show comes first** (`open_ahead_for_auditions`, once a wake after every doc): one stands by only while the show rests (`show_at_rest`: its stage host up, no picture of it opening, waiting for a probe or on trial, no doc left to prime). Else it is let go on that wake, and opened again after.
- Graphics memory: only while it and all that the show and the auditions have open or ahead take at most a quarter (`AHEAD_PART`) of what the show's stage host may use (`hello`'s `memory`: Metal's recommended working set, Direct3D's budget). Not told, or a software renderer: none. `picture_bytes` is an estimate.
- Let go with always audition off, the row changed, its cue deleted, or another cue next. Never on the show's stage host (row `unchanged` or a stage): it would take the show's decoders and room.
- Its sound is not primed: only the picture is there at once.
- A stop of everything heard before its turn (skill `engine-control`) hushes what is auditioned, never what stands by. What stands by is no reason for a card that cannot keep up and loses nothing for it: it has its effects at its GO (`an_overload_costs_nothing_on_the_other_side_*`, `a_hushed_stop_leaves_the_picture_standing_by_*`).
- The stage host stopping takes it. One that was opening then is not opened ahead again, and a crash counts for its file as an audition's does; its Audition GO opens it.

## The auditions' stage host
- Same program and settings as the show's (`ControlConfig::stage_host`; `audition_host` in tests), started by the first audition in a window or by `set_audition_windows`; starts wait until it is up, with the sounds of their sequence.
- Its stages are copies (`sync_audition_stages`, each doc's part from its own workspace) with no regions, no black and no routes, so no display is ever covered; the window is the stage's `monitor`.
- It ends `UNUSED_LIMIT` (5 minutes) after the last picture with no window open, with the last doc that used it, and with the engine. Events carry the number of the supervisor that sent them, so a late one of a host already ended is dropped.
- Its `StageHost` supervisor is its own: restarts, pauses, effects off and log budget. Off stays off over a new one (`StageHostConfig::effects`). While it is paused, or with no video output (none configured, or its `hello` says so: `Link::no_video`), an audition in a window is refused (`AuditionLimit::Window`; `may_open` for one that waited for its probe); those that started one with no video end with a notice and their windows close.
- A stop of it, for any reason, ends its auditions (`lose_audition_pictures`, notice `audition_failed` each). The next is told to drop their pictures: one may have reached it before the stop was known.
- Its reports go through `audition_line`: worded as the audition windows', at most `LOGS_PER_SECOND`, none out of the show's lines (`effects_status` too).
- It is sent pictures only once the control thread knows it is up, then all of them, so none is opened twice.
- No picture there is paced by a display: a movie on the video clock follows the audio clock.

## On the show's stage host
- A stop of it ends the auditions drawn there too, never sent again. If one was opening or decoding then, the crash is not counted against the show's pictures (`lose_audition_pictures`). It holds `GUEST_PICTURES` (16) beside the show's `MAX_PICTURES`.

## Crashes
- Counted by file (`pictures/suspects.rs`, one `Suspects` for the show, its pictures opened ahead and the auditions on both stage hosts), by the show's rule: a crash with it opening or playing, not one put down to effects nor a kill; two within `SUSPECT_WINDOW_S`.
- Whose crash it is, one rule for both stage hosts (`suspect_auditions`): with an audition's decoder running, or its blend mode or effects shown, it is the auditioned files', never held against the show's pictures nor its effects. It counts for auditions always, for the show only if nothing else there may be why: no picture of the show, nor one opening ahead, with a decoder running or effects shown, and no audition's effects.
  So a good movie auditioned beside a bad one of the show is refused to auditions for a while and still plays in the show, and the bad one breaks by its own crashes.
- The only one at its second crash that counts for the show is barred: refused at its load for the show and auditions alike until a minute after its last crash, or once another file is at its path (`may_open`; notice `video_unplayable`, and `audition_failed` for an audition). With several at their second crash the show tries them one at a time; an audition is refused any of them.
- A stop of the show's stage host while an audition there may be why is not counted among its starts (`StageHost::set_guests`, raised before the picture is sent, lowered each tick by `guests_on_show_host`).

- Effects: a stop of the show's stage host that an audition may be why of (`Stopped { by_guest }`: `set_guests`, or a `guest` picture shown with effects as the supervisor saw it) counts for none of the rules that turn effects off (`references/effects.md`). A fault of the show's own effects comes again with the audition gone, and counts then. An auditioned picture with neither a decoder running nor effects is never why, and covers nothing.
- A hang counts against an audition shown with effects, for auditions alone; on their own stage host the second turns effects off there instead.

## Beside the show's pictures (`load`'s `guest`)
- Layers: starts are numbered through both tables (`Pictures::share_clock`), so auditions and cues of the show on one layer lie in the order they were started.
- Room for textures (`Painter::plan`): auditions give way first; on their own stage host they are no guests.
- Whose a texture is has one answer, given where it is made: the show's, if it is needed without the auditions.
  - A picture's: `Picture::of_guest`, from its `load`. The platform's `media` holds every one (`Shown`, the one source a plan asks), drawn or not, so one on an unplugged display is found too.
  - A stage's (what it is drawn into, its mask): `Kept::guest`, `KeptMask::guest`. A layer is there for auditions alone (`Layer::guest`, set in `host.rs`) if its stage keeps no black, shows no grid or card and has no cue of the show.
  - A new kind cannot be forgotten: a graphics device's error does not turn into a `Missing` by itself, so it does not compile until it says whose it is (`Missing::of_show`, `of_layer`); one kept between draws goes in `there` and `drop_guests`, and in `KINDS` of the test `with_auditions_the_show_draws_what_it_draws_alone`.
- One that only auditions need and there is no room for: those are over, and a layer there for them alone goes with them. For anything of the show's they are over too, wherever they are (`references/effects.md`, Room for textures): also as a blend of the show has no room, so none starts beside it.
- They never make a picture of the show smaller (`rooms`, `guests_crowd`): layers there for auditions alone are fitted into what the show's leave of `MAX_WARP_DRAW_PIXELS`, however little, and blend there; on a layer of the show's they are blended as Normal, told once, where their blending would.

## Too much for the graphics card
- Both stage hosts draw on one card, so the show's own draws take longer for what is auditioned, wherever. Only the show's stage host judges that (`Load::crowd`), only the engine knows every audition: it holds the order of the steps (`Control::auditions_give_way`).
- While auditions are drawn (a `guest` on show there, or `auditions { beside }`: `say_auditions_beside`, each tick) `Host::relieve` takes nothing of the show. It says `crowded` each time the card needed too much for 75 ms (`GIVES`), draw after draw, and measures afresh. The engine takes the first step left:
  1. every auditioned picture seen loses its blur, sharpen, bloom and shadow for its run (`shed_effects`; notice `video_effects_overloaded`). Not its blend mode: as Normal it would cover the show;
  2. the windows are drawn ten times a second (`monitor_rate`), until none shows an audition;
  3. from 0.2 s of it in all on (`ENDS`), auditions with a picture end (`end_crowding_auditions`);
  4. with none left the show is measured afresh and loses what it always did (`effects.md`), 0.25 s later at the soonest.
- So auditions are over about 0.25 s after it began, when the show would have lost its first effect; later where a draw takes longer than a frame. A display that showed nothing new for a second ends them at once.
- Ended: through the cue engine alone (`Input::AuditionRefused`, `AuditionLimit::Card`), as on a lost device: runs, previews, pre-waits and continues of cues with a picture, all docs', each with the notice `audition_overloaded`. The stage hosts hear of it by the stops this makes, so the two always agree. Not those that only sound, are shown nowhere, or whose window is closed.
- No step is taken back while auditions are drawn, so nothing flaps; none is remembered after, so the next Audition GO is taken and begins at the first step.
- Which auditions show something goes by the picture they have, not by their cue's stage as it is now: an edit takes none out of this.
- The show waits only so long for an engine that stalls or ends none (`MOST_ASKS`): after `long` three times, or `starved` once, its effects go by its own rule as without auditions. That is about 0.75 s after the overload began, and about 0.3 s after `starved` (a second where the display still finishes no draw), before the display fails.
- An audition that begins (`guest_began`) is asked from the first step on and measured afresh, also where the one before it ended in the same burst of lines.
- `long` is one overload that lasts: a draw of every output that needs enough again begins it anew (`Load::crowded`), so hiccups apart end nothing.
- The auditions' own stage host judges only its own draws, by the rules of `effects.md`: it costs auditions their effects, never ends one.
- Tests: `load.rs` (`auditions_*`, `hiccups_apart_*`), `host.rs` (`an_audition_*_too_much_for_the_card_*`, `a_show_too_heavy_by_itself_*`, `auditions_that_do_not_end_*`, `asking_auditions_*`, `a_show_waits_for_auditions_*`, `a_new_audition_is_asked_afresh_*`, `slow_monitor_windows_*`), core `an_audition_ended_for_the_graphics_card_*`, engine `audition_pictures.rs` (`*_gives_way_to_the_show*`).

## Windows
- Open: `AuditionPictures::open`, by doc and stage (a copy of a show has the same stage ids: one window, there while either has it open). An audition's start opens its stage's; the operator closing it (`MonitorClosed`) or `set_audition_windows` off leaves the cue running unseen. On opens those of the stages auditioned since the doc was opened, or every stage's before the first. The last app connection ending closes all.
- Where a window was is not remembered; it opens as a new monitor does.
- An edit of a cue's stage leaves its audition where it is; the stage deleted ends it (`follow_audition_looks`).

## Tests
- `tests/control/audition_pictures.rs`: the control loop with two shell stand-ins, one flow a test; what each stage host was sent says what it would draw.
- `video/tests/video_cues.rs`, `an_auditioned_movie_that_crashes_its_decoder_never_changes_the_shows_display`: two real stage hosts, the show's display read at every look, and the movie's frame once in the audition window.
- Not covered: the window's own frame (title, float, close button) on macOS and Windows; it is the monitor window's code, tested as such.
