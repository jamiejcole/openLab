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
        cueListView.onChooseTab = { [weak self] in
            // What is typed on the tab left is committed, and a capture there is over: a hidden field must
            // not go on taking the keys.
            self?.endTypingHere()
            self?.render()
        }
        for c in [cueListView.flaggedCheck, cueListView.autoLoadCheck, cueListView.armedCheck] {
            c.target = self
            c.action = #selector(listCheckChanged(_:))
        }
        cueListView.colourPopup.target = self
        cueListView.colourPopup.action = #selector(listColourChosen(_:))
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

    /// The list's Flagged, Load ahead or Armed box.
    @objc private func listCheckChanged(_ sender: NSButton) {
        let on = sender.state == .on
        if sender === cueListView.flaggedCheck {
            sendEach(key: "flagged") { .setProperty($0.id, .flagged(on)) }
        } else if sender === cueListView.autoLoadCheck {
            sendEach(key: "autoLoad") { .setProperty($0.id, .autoLoad(on)) }
        } else {
            sendEach(key: "armed") { .setProperty($0.id, .armed(on)) }
        }
    }

    @objc private func listColourChosen(_ sender: NSPopUpButton) {
        guard let colour = sender.selectedItem?.representedObject as? String else { return }
        sendEach(key: "colour") { .setProperty($0.id, .color(colour)) }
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
        let another = shownCueList != id
        if another { endTypingHere() }
        shownCueList = id
        cueListRefusal = nil
        messageLabel.stringValue = ""
        render(force: another ? Set(InspectorField.allCases) : [])
    }

    /// Before another cue or list is shown: what is typed goes to the one it was typed for, and a key or
    /// MIDI message waited for is let go.
    private func endTypingHere() {
        if let window = view.window, let responder = window.firstResponder as? NSView,
            responder is NSText || responder is HotkeyRecorder, responder.isDescendant(of: view)
        {
            window.makeFirstResponder(nil)
        }
        endGestures()
        endMidiCapture()
    }

    /// Shows or hides the cue list view together with its pins (see `cueListPins`).
    func setCueListShown(_ on: Bool) {
        cueListView.isHidden = !on
        if on { NSLayoutConstraint.activate(cueListPins) } else { NSLayoutConstraint.deactivate(cueListPins) }
    }

    /// The cue list was left for a cue (a press in the cue list): the cues selected are shown again.
    func leaveCueList() {
        guard shownCueList != nil else { return }
        endTypingHere()
        shownCueList = nil
        messageLabel.stringValue = ""
        render(force: Set(InspectorField.allCases))
    }

    /// Draws the cue list inspector when a list is shown; false: a cue (or none) is, and the cue list view
    /// is hidden. A list that is gone leaves the mode.
    func renderCueList(force: Set<InspectorField> = []) -> Bool {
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
        tabBar.isHidden = true
        emptyLabel.isHidden = true
        messageLabel.isHidden = false
        setCueListShown(true)
        cueListView.show(name: list.name, number: list.number, id: id, locked: isLocked, cart: list.cart)
        renderListSettings(force: force)
        // The Triggers tab is the cue's: the tab view, holding it alone, in the list view's empty pane.
        tabView.isHidden = cueListView.shownTab != CueListInspectorView.triggers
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

    /// The list's settings, drawn from the cue they are read on: Basics' boxes, colour and notes, and the
    /// Triggers tab as for one cue. A field being typed in keeps its text unless `force`.
    private func renderListSettings(force: Set<InspectorField>) {
        guard let list = cueForEdit, let model = store.model else { return }
        endBatchControls()
        cueListView.show(settings: list, locked: isLocked)
        if force.contains(.notes) || !isEditing(.notes) {
            cueListView.notesView.show(
                text: list.raw["notes"]?.stringValue ?? "", runs: list.raw["notes_runs"]?.arrayValue ?? [])
        }
        for f in [InspectorField.fadeOthersTime, .duckDb, .duckTime, .wallClock]
        where force.contains(f) || !isEditing(f) {
            field(f)?.placeholderString = nil
            field(f)?.stringValue = InspectorEdit.display(f, cue: list, model: model)
        }
        syncTabs(["triggers"], kind: list.kindType, cue: list.id)
        renderTriggers(list)
    }
}
