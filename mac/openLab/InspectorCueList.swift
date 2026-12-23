// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The inspector for a cue list chosen in the sidebar (see `CueListInspectorView`).
extension InspectorViewController {
    func wireCueListView() {
        cueListView.onRename = { [weak self] id, name in
            self?.sendCueListEdit(.renameCueList(id: id, name: name))
        }
        cueListView.onNumber = { [weak self] id, number in
            self?.sendCueListEdit(.setCueListNumber(id: id, number: number))
        }
        cueListView.onEndTyping = { [weak self] in self?.view.window?.makeFirstResponder(nil) }
        cueListView.onGrid = { [weak self] id, grid in
            self?.sendCueListEdit(.setCartGrid(id: id, grid: grid), refused: { self?.cueListView.showGridRefusal($0) })
        }
        cueListView.onGridRefused = { [weak self] in self?.countRefusal() }
        let pane = cueListView.timecodePane
        pane.onChange = { [weak self] settings in
            guard let self, let id = self.shownCueList else { return }
            // A later change ends a refused field's message, as an edit does elsewhere in the inspector.
            self.messageLabel.stringValue = ""
            self.timecodeSerial += 1
            let serial = self.timecodeSerial
            self.timecodeSent[id] = (settings, serial)
            // Any answer lets it go (a refused change is not built on); the model already holds an accepted one.
            self.sendCueListEdit(.setCueListTimecode(id: id, timecode: settings.json)) { [weak self] in
                if self?.timecodeSent[id]?.serial == serial { self?.timecodeSent[id] = nil }
            }
        }
        pane.onShowStatus = { [weak self] in self?.onShowTimecodeStatus?() }
        pane.onRefuse = { [weak self] message in self?.showRefusal(message) }
    }

    /// The sources the Timecode tab offers: this Mac's MIDI inputs and the workspace's input patches,
    /// named as the Mic cue names them, each with its device's inputs here.
    func timecodeSources(_ model: WorkspaceModel) -> TimecodeSources {
        let devices = store.inputDevices?.devices
        let patches = model.inputPatches.map { patch -> TimecodeSources.Patch in
            let name = patch.raw["name"]?.stringValue ?? ""
            let title = String(
                format: loc("inspector.io.mic.patchItem"), name.isEmpty ? loc("settings.audio.untitledPatch") : name,
                InputPatchDevice(patch.raw["device"]).title(devices: devices))
            return TimecodeSources.Patch(id: patch.id, title: title, channels: deviceInputs(of: patch))
        }
        return TimecodeSources(midiInputs: store.midiDevices?.inputs, inputPatches: patches)
    }

    /// Sends a list edit; a refusal is shown (in the inspector's message line, or by `refused`: the Grid
    /// Size tab's own) and the fields go back to the model's values.
    private func sendCueListEdit(
        _ command: Command, answered: (() -> Void)? = nil, refused: ((String) -> Void)? = nil
    ) {
        guard !isLocked else { return }
        track { [weak self] in
            guard let self else { return }
            let result = await store.send(command: command)
            answered?()
            if case .failure(let error) = result {
                let message =
                    if case .engine = error {
                        String(format: loc("edit.error.refused"), FailureText.editReason(error))
                    } else {
                        loc("edit.error.notConnected")
                    }
                if let refused {
                    refused(message)
                } else {
                    showRefusal(message)
                    if let id = shownCueList, let list = store.model?.cueLists.first(where: { $0.id == id }) {
                        cueListRefusal = (id, list.name, list.number)
                    }
                }
                render()
            }
        }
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
        endMidiCapture()
        shownCueList = id
        cueListRefusal = nil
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
        // A later accepted edit (or an undo or redo) of the name or number ends the refusal.
        if let refused = cueListRefusal, refused.id != id || refused.name != list.name || refused.number != list.number
        {
            cueListRefusal = nil
            messageLabel.stringValue = ""
        }
        tabView.isHidden = true
        tabBar.isHidden = true
        emptyLabel.isHidden = true
        messageLabel.isHidden = false
        setCueListShown(true)
        cueListView.show(name: list.name, number: list.number, id: id, locked: isLocked, cart: list.cart)
        if let model = store.model {
            if store.inputDevices == nil, !askedInputDevices {
                askedInputDevices = true
                Task { [store] in await store.refreshInputDevices() }
            }
            // The MIDI inputs are asked for once: the engine sends changes by itself after that.
            if store.midiDevices == nil, !askedMidiDevices {
                askedMidiDevices = true
                Task { [store] in await store.refreshMidiDevices() }
            }
            cueListView.timecodePane.show(
                settings: timecodeSent[id]?.settings ?? list.timecodeSettings, sources: timecodeSources(model),
                status: store.timecodeInputs[id],
                locked: isLocked)
        }
        updatePreviewButton()
        return true
    }
}
