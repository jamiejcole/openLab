---
name: qlab-behaviour
description: "Load before deciding, building or reviewing any behaviour CLAUDE.md says to match from QLab 5, and before asking anyone a QLab question. Holds every settled and every assumed decision (cues, panic, fades, OSC, levels, files, Show Mode, cue-list UI). Search with grep first."
---

# QLab 5 behaviour decisions

This skill is the only store of QLab decisions. Every settled question is here: **never ask again what a `decided` row answers, and never re-open an `assumed` row without new evidence.** A reviewer must not report a behaviour as a bug when a row here decides it.

## Lookup order (CLAUDE.md "Behaviour")
1. Search the rows: `grep -rniE "keyword|keyword" .claude/skills/qlab-behaviour/references/` (try 2-3 synonyms: "pause|paused", "broken", "playhead|standby").
2. Then QLab's manual: a local copy, if you have one; else https://qlab.app/docs/v5/. UI layout: reference shots of QLab's windows, if you have them (rows cite their surface ids as "UI map" or `ui`; they are never in this repo).
3. Still unknown: implement the likeliest behaviour and add an `assumed` row. On a show-safety path, stop and report instead.

## Row format
`Q<id> | decision | source` one line, under 500 characters. Ids are stable: never renumber; cite a row by its id.
- `Q<n>`: numbered decision. `Q<n>b`: a second row that once shared an id. `C-<x>`: a check run in QLab 5.5.3 (a verdict "different" meant openLab changed to follow QLab).
- Source: `decided` (settled for openLab by its maintainers, often after trying it in QLab; final), `manual p.N` or `manual: <web page>` (documentation settles it), `assumed` (the likeliest behaviour, not settled; optional date), `orchestrator <date>` (the orchestrator chose it; not settled by a maintainer).
- `assumed (open question)`: it was asked and has no answer yet. Proceed on the row; do not ask again unless the code contradicts it.
- A row holding a deviation says so: "deliberate deviation" (Q16).

## Adding a row
- Next free id: highest `Q` number plus one, in a new line in the reference file for the subsystem (below). Check ids with `grep -rhoE "^Q[0-9]+b?" references | sort -V | tail`.
- Content: the situation, the behaviour implemented, and the source. Add "(searched: ...)" in under ten words when the manual was silent.
- Paraphrase QLab; never copy its text, labels, tooltips or screenshots (public repo). Cite pages, not sentences. No personal account or machine details.
- When a question is settled, change the row's source to `decided` (no name, no date) and record how that changed behaviour; if it differs from the code, report the code change to the orchestrator.
- Merged duplicates note the old ids as `m: Q<n>`.

## Standing rules these rows rely on
- QLab wins over openLab extras; where QLab differs from a check-page "openLab did" column, the QLab answer was adopted.
- Where `assumed` rows disagree with built code, the code and tests win: fix the row.
- Safety exceptions are deliberate and marked: a Fade does not stop its target when an edit takes it over (Q23); white-space-only level boxes are no change (Q103); hung disks give up after 5 s (Q44).

## Reference files (read the one for your subsystem)
- `references/engine-cues.md`: cue, group, playlist, pause, panic, fade, devamp, preview, trigger, timecode input and its override (Q1609 to Q1622, Q1661, Q1662), cues aimed at a cue list or cart (Q1890 to Q1905), starts that wait for a big moment (Q2025), stops that pass what waits (Q1981), undo-while-playing semantics and their check-page answers (C-G, C-D, C-F, C-P, C-S, C-V). Read for any `crates/core` cue-engine or control-thread change.
- `references/osc-workspaces.md`: OSC addressing and replies, several open workspaces, `/updates`, Network cues and patches, output override, MIDI (Q1520 to Q1532, Q1560 to Q1565), the override addresses (Q1665 to Q1669, Q1793, Q1794), network input off (Q2140 to Q2145), network output off by kind (Q2182 to Q2185), steps over OSC (Q2186 to Q2190), live values over OSC (Q2191 to Q2196), text and hex patches (Q2090 to Q2095).
  Collaboration in the apps (Q1820 to Q1829, choosing files Q1967 to Q1973, finding shows Q1986 to Q1992, asking first, dots and following Q1997 to Q2008, the settings from another computer Q2030 to Q2039, its cues' pictures Q2045 and Q2046, GoTo Q2052, steps Q2053). Read for `osc`, Network-cue, MIDI or collaboration work.
- `references/levels-patches.md`: level limits, global master, level boxes, patch changes and clearing, routing matrix, loop/trim floors, video stages and clock, Mic cue inputs (Q1600 to Q1608), effects on patch outputs (Q1840 to Q1857). Read for levels, patches, Audio-cue routing, Mic cues and video outputs.
- `references/files-modes.md`: name limits, Show Mode saving, autosave and recovery, restore at launch, file references, missing/hung media, device unplug. Read for persistence, media and launch work.
- `references/windows-app.md`: where the Windows app cannot or need not do as the Mac app does. Read for `engine/crates/app`.
- `references/mac-ui.md`: keys and hotkeys, playhead/selection/typing focus policy, cue list columns, inspector and notes, Show Mode layout, window frames, screen readers in both apps (Q2015 to Q2020). Read for any `mac/` change.
