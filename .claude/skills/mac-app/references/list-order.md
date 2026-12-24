# Cue lists and carts in another order

- A list's or cart's sidebar row dragged up or down (Q1953) is one `move_cue_list`, one undo step: `SidebarViewController` `validateDrop` and `acceptDrop` of `listTable`, which takes `listDragType` alone, and only from itself: a cue or a file dropped on the sidebar does nothing, nor does a list of another workspace, whose ids can be the same.
- The same drag aims a cue at the list when it ends on a Target cell (references/patch-targets.md).
- `listPlace(atY:)` is the place: the nearest edge above a list, or below the last, by the pointer alone. AppKit's proposed row is not used: it lies between an open list's cues too, and a list goes with the cues shown under it (Q1954). The table draws its line there (`setDropRow`) and scrolls by itself near its edges.
- A place out of view is refused, as no line could show it.
- The drop works the place out again from the lists there are then, since another person may have changed them; a list deleted meanwhile goes nowhere. The place it stands at is no edit.
- In Show Mode, and in another computer's show without Edit, no row is picked up and one already held is refused.
- After it the tab stays scrolled where it is (`highlight` scrolls only to another list or cue than the last one, never for a new row number; also as any drag of a list ends): the highlight follows the list on screen to its new row without bringing that row into view (Q1955).
- The list on screen, the playheads, the list GO is on and what plays are all kept by id, so none of them moves (Q1717).
