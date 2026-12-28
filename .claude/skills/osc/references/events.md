# Events (`/listen`, `/ignore`)

A remote that asks is told of GOs, starts, stops, playhead moves and what is done to the whole show, at QLab 5's addresses (`/qlab/event/workspace/...`, manual pp. 360-363, 449-454). `docs/osc.md` "Events" is what a user reads. Code: `osc/events.rs` (addresses, `Listening` bits, messages), `osc/session.rs` (who listens, `Pace`), `net/osc.rs` (`Listeners`, `tell_events`), `net/osc_mirror.rs` (`events`, `facts`).

## Must not break
- **No listener, however slow, dead or many, delays a GO or the audio.** The control loop looks at one atomic count (`Listeners::any`); with a listener it does one `try_send` for a GO or a whole-show action, never waits and formats nothing. Dropped while the channel is half full, and counted.
- No client of the WebSocket server sees any of it: `Sent::Event` goes to the taps alone (`hub::distribute`), in order with the `runtime` messages.
- View is judged as each event goes out (`may_receive_updates`), as for updates.

## Where each comes from
- **GO:** core's `Action::Went { list, cue, audition }`, made in `CueEngine::go` (an audition's in `run_auditions`, where it is known whether the cue started). Only an operator's GO that started or resumed something: none for one ignored, on a skipped cue, on a cue that runs already, nor for a list started by a cue or trigger. It comes before the changes the GO made.
- **Whole show:** `transport_one`, which every route passes once (app, Esc, OSC, MIDI, MSC, guest); not timecode's stops, which are of cues.
- **Starts, stops, playhead moves:** read by the OSC task from `runtime` against its copy, before it is applied. A start is a cue that was idle or paused and runs (a preview's too); a stop, one that ran or was paused and is neither. The cue a GO started (`DocCopy::gone`) gives no start.
- A move of the playhead counts for the current list only; making another list current without a move is none.
- A cue removed while it plays is told of with what it was called (`Mirror::removed`). A `runtime` the copy missed gives no events: nothing is sent again.

## Limits
- Nothing is told to a listener whose network output is off (`references/network-cue.md`), nor kept for later.
- One listener: 200 messages a second, 1000 saved, the last 100 for GOs and the whole show (`EVENTS_PER_SEC`, `EVENT_BURST`, `EVENT_RESERVE`). An event goes whole, in all forms asked for, or not at all.
- All listeners of one port together: 2000 a second, 4000 saved, not counting GOs and the whole show, so the task is never kept from its input by a burst.
- The byte budget of updates applies on top (`event_allowed`): a whole event or nothing, and `EVENT_RESERVE_BYTES` kept for GOs and the whole show; replies and updates may still use those. A TCP peer gets one queue entry for each round, or a burst would fill its queue.
- What is left out, by a full TCP queue too, is counted (`events_left_out`) and logged at most once a minute.
- Listening is a bit set in the peer's session of one doc, so it goes with the session: 60 s of UDP silence, the TCP connection, a closed doc, a passcode row removed or changed, or the No Passcode rights (each ends every session of the doc; a row added ends none). A listening TCP peer is not evicted for being idle; one that no longer reads is closed by the write timeout.

## Tests
`tests/net/session.rs`, from `a_listener_is_told_of_a_go` on. `Osc::told` renames a cue and reads until the remote sees it, so every event before it is in.
