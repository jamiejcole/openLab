# Network cue Settings tab

Engine side of the cue (sending, resend and fades): skill `osc`, `references/network-cue.md`.

- The tab sits in a plain container so its message area fills the tab from the first draw.
- The patch row, left to right as the reference shot `inspector.network.settings`: Destination, the fade choice, "at" and the rate, then (after a flexible gap) Duration and Send. The message area fills the tab under it.
- Fade choice (`networkFadePopup`, `InspectorViewController.networkFadeTypes`): None, 1D, 2D, sent as `kind_fields` `fade_type`. The first item reads Resend once the cue has a duration (every selected cue, in a selection), None without one; it follows a duration typed in either Duration field or written by OSC.
- Rate (`networkRatePopup`): `networkRates` plus any other rate a shown cue holds (one set by OSC), sent as `kind_fields` `fps`; off while the cue has no duration.
- The tab's own Duration field is `InspectorField.networkDuration`: the same command as the Basics tab's Duration (`durationCommand`). A Network cue's duration is typed (`InspectorEdit.durationKinds`), in the list's Duration column too.
- Several Network cues selected: the pop-ups show mixed where the cues differ, and a choice goes to each.
- Under the message, `networkTokenHint` (a help line in our own words) shows while the fade is 1D and the message has no `#v#`, or 2D and lacks `#x#` or `#y#` (`networkTokenHint(_:)`, the first such cue of a selection); the engine shows the cue broken then too.
- The tab has no controls for a fade's From/To values, curve or number type (there is no reference shot of them).
