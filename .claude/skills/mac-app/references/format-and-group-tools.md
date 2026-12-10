# Edit > Format, Paste and Match Style, group keys and the Tools group items

Rows Q1242-Q1249 in skill `qlab-behaviour`.

- Edit > Format (`TextFormat.swift`, `AppDelegate.formatText`) and Paste and Match Style act on the Text tab's area being edited: the whole cue's style, never a range. Notes take the paste (plain words) only. Format is off elsewhere and in Show Mode. Copy Style and Paste Style carry font, size, colour and alignment through `TextStyleBoard`.
- `>` and `<` (`CueListViewController+Groups.swift`, `AppController.expandCollapseKey`) open or close every group with the list focused and no field being edited, also in Show Mode (viewing).
- Tools > Highlight Related Cues: per workspace in `UserDefaults`, drawn as the grey `CueRowView.isRelated`.
- Tools > Shuffle Order of Cues in Group: `CueEditor.shuffleChildren`, one transaction of `move_cue`, shown for one Playlist group only.
- Tools > Open Target File in External Editor: one Audio or Video cue whose file is present, opened as the row menu does.
