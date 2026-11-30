// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The inspector for a cue list chosen in the sidebar (see `CueListInspectorView`).
extension InspectorViewController {
    func wireCueListView() {
        cueListView.onRename = { [weak self] id, name in
            guard let self, !isLocked else { return }
            Task { @MainActor in
                if case .failure(let error) = await self.store.send(command: .renameCueList(id: id, name: name)) {
                    if case .engine(_, let message) = error {
                        self.showRefusal(String(format: loc("edit.error.refused"), message))
                    } else {
                        self.showRefusal(loc("edit.error.notConnected"))
                    }
                    self.render()
                }
            }
        }
        cueListView.onNumber = { [weak self] id, number in
            guard let self, !isLocked else { return }
            Task { @MainActor in
                if case .failure(let error) = await self.store.send(
                    command: .setCueListNumber(id: id, number: number))
                {
                    if case .engine(_, let message) = error {
                        self.showRefusal(String(format: loc("edit.error.refused"), message))
                    } else {
                        self.showRefusal(loc("edit.error.notConnected"))
                    }
                    self.render()
                }
            }
        }
        cueListView.onEndTyping = { [weak self] in self?.view.window?.makeFirstResponder(nil) }
    }

    /// Shows the list `id` in place of the cue shown, until a cue is shown again (`setSelection`,
    /// `leaveCueList`). Unknown lists are ignored.
    func showCueList(_ id: ModelID) {
        guard store.model?.cueLists.contains(where: { $0.id == id }) == true else { return }
        if let window = view.window, let responder = window.firstResponder as? NSView,
            responder is NSText || responder is HotkeyRecorder, responder.isDescendant(of: view)
        {
            window.makeFirstResponder(nil)
        }
        endGestures()
        shownCueList = id
        messageLabel.stringValue = ""
        render()
    }

    /// Shows or hides the cue list view together with its pins (see `cueListPins`).
    func setCueListShown(_ on: Bool) {
        cueListView.isHidden = !on
        if on { NSLayoutConstraint.activate(cueListPins) } else { NSLayoutConstraint.deactivate(cueListPins) }
    }

    /// The cue list was left for a cue (a press in the cue list): the cues selected are shown again.
    func leaveCueList() {
        guard shownCueList != nil else { return }
        shownCueList = nil
        render(force: Set(InspectorField.allCases))
    }

    /// Draws the cue list inspector when a list is shown; false: a cue (or none) is, and the cue list view
    /// is hidden. A list that is gone leaves the mode.
    func renderCueList() -> Bool {
        guard let id = shownCueList else {
            setCueListShown(false)
            return false
        }
        guard let list = store.model?.cueLists.first(where: { $0.id == id }) else {
            shownCueList = nil
            setCueListShown(false)
            return false
        }
        tabView.isHidden = true
        tabBar.isHidden = true
        emptyLabel.isHidden = true
        messageLabel.isHidden = false
        setCueListShown(true)
        cueListView.show(name: list.name, number: list.number, id: id, locked: isLocked)
        updatePreviewButton()
        return true
    }
}
