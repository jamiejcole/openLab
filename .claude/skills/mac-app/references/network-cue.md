# Network cue Settings tab

Engine side of the cue (sending, resend and fades): skill `osc`, `references/network-cue.md`.

- The tab is `NetworkFadePanel.view` (InspectorNetworkFade.swift): the destination row, a line, what the fade needs, and a foot row with the help line. One layout (`NetworkFadeLayout`) per fade: `message` (no fade, or selected cues whose fades differ), `curve` (1D), `path` (2D). UI map: `inspector.network.settings`, `.fade-1d.demo`, `.fade-1d.custom-curve.demo`, `.fade-2d.demo`, `menu.network-curve-shape.demo`.
- The destination row: Destination (takes the spare width), the fade choice, "at" and the rate, "as" and the number type (hidden with no fade, its place kept), Duration and Send. In a narrow window Destination and the number type give way.
- No width in the tab may outrank the window's own size (priority 500): the message box's 324 is 240, or selecting a cue that fades would widen the window.
- Fade choice (`networkFadePopup`, `InspectorViewController.networkFadeTypes`): None, 1D, 2D, sent as `kind_fields` `fade_type`. The first item reads Resend once the cue has a duration (every selected cue, in a selection), None without one; it follows a duration typed in either Duration field or written by OSC.
- Rate (`networkRatePopup`): `networkRates` (QLab's list) plus any other rate a shown cue holds (one set by OSC), sent as `kind_fields` `fps`; off while the cue has no duration.
- The tab's own Duration field is `InspectorField.networkDuration`: the same command as the Basics tab's Duration (`durationCommand`). A Network cue's duration is typed (`InspectorEdit.durationKinds`), in the list's Duration column too.
- 1D: From and To are inspector fields (`InspectorField.networkFrom`, `.networkTo`, `NetworkFadeValue`), so typing, Return, Tab, Escape, Mixed and refusal are the other fields'. The graph is a Fade's `FadeCurveView` with a `readout`: the value sent at the chosen point's time, with a dot on the curve.
- The shape pop-up: Custom shape (points are added, dragged, deleted), Straight line (sends no points), Remove points (off with none; keeps the shape). The engine drops the points on a new From or To.
- 2D: the Fade's path editor, `FadePathPanel(use: .network)`: no parameters, no merge, no home mark; its identifiers start `network-path-`. Its settings column runs down beside the foot row.
- The foot row's Preview (2D only) is the workspace's live fade preview switch, as a Fade's Preview buttons; it stays on in Show Mode as they do.
- The help line (`networkTokenHint`, our own words) says what to type for the fade shown; in the caution colour while a shown cue's message has no address or lacks its fade's tokens (`networkHintLacking`). The engine shows such a cue broken.
- Several Network cues selected: the pop-ups and fields show Mixed where the cues differ, and an edit goes to each (one undo step). A graph or canvas stands for every cue shown, so where the curves or paths differ a line says so in its place.
- An edit goes out through `sendNetworkFade` as the kind fields it changed (a path's changed parts only), a drag's steps with one coalesce key; the tab shows it before the engine answers.
- A drag on a curve or path (this tab's or a Fade's) is held to the cue it began on (`onHold`) and ended by `endGestures`: another tab, Show Mode, the window closing. Its end always clears `gesture`, locked or not, or every later cue would show the old curve. Each path canvas names its drags' undo step by its own `dragKey`. A path box typed in and not left is committed by `commitPendingEdits` (`FadePathPanel.commitTyping`); a refused value stops the caller.
- Test show `NetworkFade`, scenarios `network-fade`, `network-fade-light`.
