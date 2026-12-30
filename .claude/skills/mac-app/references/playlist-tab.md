<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# A playlist's own tab and its crossfade in the macOS app

Behaviour rows: skill `qlab-behaviour` Q2203-Q2219 (the engine's) and Q581, Q2220-Q2224 (the tab's). Stored form: docs/file-format.md, `group` `crossfade`.

- The tab `playlist` comes after `mode`, only while the group's mode is a playlist (`Cue.isPlaylist`; several cues: every one of them). Code: `InspectorPlaylist.swift` (`PlaylistPanel`, `CrossfadeGraphView`, the inspector's `playlistTab`, `renderPlaylist`, `sendCrossfade`).
- The column: shuffle and loop (`groupShuffleCheck`, `groupLoopCheck`, the inspector's own), the switch, time and reset, a curve menu a side with that side's length in its label, and at the foot the chosen point's time and level. Switched off, all but the ticks are greyed and no graph is drawn; its place stays empty.
- The graph is two `FadeCurveView`s over one ground, the Fade cue's curve editor and no second one: `span` (the part of the time the curve takes; its ends can then be dragged), `colour`, `fillsUnder`, `hasGround`, `margin` and `isDotted` are what a side of a crossfade adds, and a Fade cue's graph leaves them alone.
  - `CrossfadeGraphView.hitTest` gives a press to the side `reach` finds nearest: a point or an end within 6 pt, then the curve itself, where a custom or straight-line shape gets a point. Beside both nothing is taken and the choice ends. One point or end is chosen in the whole graph; the other curve is then dotted. A chosen point (not an end) is let go when its shape takes no points, whoever changed the shape.
- Every edit is a change made to each selected playlist's own crossfade (`sendCrossfade`), sent whole as `set_cue_property` `crossfade`; the rest of each cue's stays its own. A drag shares one coalesce key (`crossfade:<cue or batch>:<launch>:<n>`), so it is one undo step, and the model is not drawn until it ends.
  - The mode and the crossfade go through `sendGroupField`: each group's new kind is in `pendingKinds` until the engine answers, so a quick second edit builds on the first.
- Several playlists: what differs reads mixed; the graph is drawn only while all are on and both curves are the same on all.
- In Show Mode the docked inspector is away, so the tab is read in the popped-out one: every control off, the graph still drawn.
- The mark: `cue_state` `crossfade` `out` puts a cue in `WorkspaceStore.crossfadingOut` until its next state without it. `stateMark` then gives `CueStateStyle.crossfading` (`Icon.stateCrossfading`, caution yellow), so the list, tiles and the sidebar's tree all show it. Paused, stopping and broken show as themselves, and an audition keeps its own mark. The arriving cue shows as playing.
- The test show is `Playlist`, the scenarios `playlist-crossfade-*`.
