# Questions in a sheet, and windows that close

- A question in a sheet goes with its window (`StandBack.beginSheet`, every form). Asked over a window that has closed, as the refusal of an edit that came late is, it is logged and neither put up nor counted: that window never closes again, so nothing would end it, and the stages would stand back for good.
- Up as its window closes, or waiting behind another sheet there, it ends, the waiting ones first so that none is put up on the closed window.
- Both answer `.cancel`, once. That is no alert button, so a caller acts only on the button it names, and no answer is ever read as consent; where there is no window to ask over, answer `.cancel` too.
- A window that is a sheet of its own (`beginSheet(_:on:cancelled:)`) passes what its Cancel does, or its owner would go on holding it.
- Closing is noted as it happens (`willClose`): `isVisible` is false too for a window in the Dock, in a hidden app or not shown yet, and those get their sheet. One seen on screen after its close is open again.
- Tests: `StandBackTests`, `RemoteShowTests`, and the release of a closed workspace in `AppControllerTests`.
