# Workspace Settings: the General category's layout

- Three pages (`SettingsPage` `general`, `files`, `display`, the bar over them as on Audio and Video; QLab 5 surfaces `settings.general.*`), each a grid with a rule between groups:
  - General: time between GOs and the key-up rule, panic fade, open and close cues, auto-numbering, auto-load, playhead lock.
  - Files: copying media, autosave and automatic backups, backup before saving, rotation; the reveal button and the folder's size at the foot.
  - Display: cue list row size, cart tile size (`cartTileSizeButtons`), newest active cue on top.
- General's grid is labels and box titles, then the boxes' column (`generalBoxWidth`), the units just after it; the grid centres every cell in its row (`yPlacement`), so a label or box title is level with the text in its field.
- Descriptions under settings (every page and the app preferences): none where the setting's name says it, else one short line; a warning that keeps a show from harm stays.
