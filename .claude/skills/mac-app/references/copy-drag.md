# Cues dragged with Option held

- A drag of cues with Option held copies them (`CueDrop.copy`): the system leaves `.copy` alone in the drag's mask, read at each move and at the drop, so the key counts as the button comes up. A copy is never a target, may go into the group it is of, and is made of the dragged cues still in the list shown.
  - `CueEditor.copy` reads the cues at the drop and sends one `paste_clipboard`, sharing all that follows with Paste; the pasteboard is not touched. Show Mode coming on ends the copying for that drag, also once it is off again. A tile of a cart is moved, never copied. More than one message holds is refused with the reason, for Paste too.
- Scenarios: a row `drag` with `"modifiers": ["option"]` copies; `"held": "name"` takes a shot before the drop, the line or outline drawn. The pointer's copy badge is the system's and is in no shot.
