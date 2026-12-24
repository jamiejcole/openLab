// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The Keys tab of the workspace settings (TRG-01, TRG-07): the key map as QLab 5 lays it out
/// (Controls, Keyboard): the workspace actions in one column, the cue-editing actions in the
/// other. Each action has a field that takes the next key pressed in it, a button that takes the
/// key away, and a line beside them saying why a key was not taken. Esc is shown, fixed.
extension WorkspaceSettingsWindowController {
    func buildKeysTab() -> NSView {
        func column(_ title: String, _ keys: [WorkspaceKey], footer: [NSView]) -> NSStackView {
            let heading = NSTextField(labelWithString: title)
            heading.font = .systemFont(ofSize: 13, weight: .semibold)
            let rows = keys.map(keyRow)
            let stack = NSStackView(views: [heading] + rows + footer)
            stack.orientation = .vertical
            stack.alignment = .leading
            stack.spacing = 2
            // Each row takes the column's width, so its name and reason wrap within it.
            for row in rows { row.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true }
            return stack
        }
        let escape = [
            ("settings.keys.escOnce", "settings.keys.panicAll"), ("settings.keys.escTwice", "settings.keys.stopAll"),
        ]
        .enumerated().map { index, pair -> NSView in
            let key = NSTextField(labelWithString: loc(pair.0))
            key.alignment = .center
            key.widthAnchor.constraint(equalToConstant: Self.keyFieldWidth).isActive = true
            // Wraps rather than widen its column past half the pane.
            let action = NSTextField(wrappingLabelWithString: loc(pair.1))
            action.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
            for label in [key, action] { label.textColor = .secondaryLabelColor }
            let row = NSStackView(views: [key, action])
            row.alignment = .firstBaseline
            row.spacing = 6
            row.setAX("\(AX.settingsKeys)-escape-\(index + 1)", label: "\(loc(pair.0)), \(loc(pair.1))")
            return row
        }
        let workspace = column(
            loc("settings.keys.workspace"), WorkspaceKey.workspaceActions, footer: escape)
        let editing = column(loc("settings.keys.editing"), WorkspaceKey.editingActions, footer: [])
        let columns = NSStackView(views: [workspace, editing])
        columns.orientation = .horizontal
        columns.alignment = .top
        columns.distribution = .fill
        columns.spacing = 12
        // The workspace actions have the longer names: their column takes more of the pane, so each
        // name in either fits one line at the least window.
        workspace.widthAnchor.constraint(equalTo: editing.widthAnchor, constant: Self.longNameExtra).isActive = true
        for row in escape { row.widthAnchor.constraint(equalTo: workspace.widthAnchor).isActive = true }
        columns.setAX(AX.settingsKeys)
        return columns
    }

    static let keyFieldWidth: CGFloat = 82
    static let longNameExtra: CGFloat = 50

    private func keyRow(_ key: WorkspaceKey) -> NSView {
        let title = loc(key.pageTitleKey)
        let field = HotkeyRecorder()
        field.isEditable = false
        field.isSelectable = false
        field.alignment = .center
        field.idlePlaceholder = loc("settings.keys.none")
        field.recordingPlaceholder = loc("settings.keys.press")
        field.placeholderString = field.idlePlaceholder
        field.clearsWhileRecording = true
        // One line always: the prompt must not make the row taller while a key is awaited.
        field.usesSingleLineMode = true
        field.cell?.wraps = false
        field.lineBreakMode = .byTruncatingTail
        field.setAX("\(AX.settingsKeys)-\(key.rawValue)", label: title)
        field.widthAnchor.constraint(equalToConstant: Self.keyFieldWidth).isActive = true
        field.onRecord = { [weak self] event in self?.keyTyped(event, for: key) }
        subs.append(
            NotificationCenter.default.publisher(for: HotkeyRecorder.didEndRecording, object: field).sink {
                [weak self] _ in MainActor.assumeIsolated { self?.recorderLeft(key) }
            })
        keyFields[key] = field

        let capture = NSButton(
            title: loc("settings.keys.capture"), target: self, action: #selector(keyCaptureClicked(_:)))
        let clear = CentredImageButton(title: "", target: self, action: #selector(keyClearClicked(_:)))
        clear.image = Icon.fieldClear.image(loc("settings.keys.clear"), compact: true)
        clear.isBordered = false
        clear.imagePosition = .imageOnly
        clear.toolTip = String(format: loc("settings.keys.clearKey"), title)
        for button in [capture, clear] {
            button.controlSize = .small
            button.font = .systemFont(ofSize: 11)
            button.identifier = NSUserInterfaceItemIdentifier(key.rawValue)
            button.setContentHuggingPriority(.required, for: .horizontal)
            button.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
        capture.setAX(
            "\(AX.settingsKeys)-capture-\(key.rawValue)", label: String(format: loc("settings.keys.captureKey"), title))
        clear.setAX(
            "\(AX.settingsKeys)-clear-\(key.rawValue)", label: String(format: loc("settings.keys.clearKey"), title))
        capture.bezelStyle = .roundRect
        // A pushed Capture button is the one whose field waits for a key.
        capture.setButtonType(.pushOnPushOff)
        capture.holdWidth(for: [loc("settings.keys.capture"), loc("settings.keys.waiting")])
        field.onWaiting = { [weak capture] waiting in
            capture?.state = waiting ? .on : .off
            capture?.title = loc(waiting ? "settings.keys.waiting" : "settings.keys.capture")
        }
        keyCaptureButtons[key] = capture
        keyClearButtons[key] = clear

        let name = NSTextField(wrappingLabelWithString: title)
        name.alignment = .left
        name.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let reason = NSTextField(wrappingLabelWithString: "")
        reason.font = .systemFont(ofSize: 11)
        reason.textColor = .systemRed
        reason.isHidden = true
        // As many lines as the reason needs: a cue's long name is shortened in the text itself
        // (`WorkspaceSettingsModel.refusalText`), so the sentence is always whole.
        reason.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        reason.setAX("\(AX.settingsKeys)-reason-\(key.rawValue)")
        keyReasons[key] = reason
        let words = NSStackView(views: [name, reason])
        words.orientation = .vertical
        words.alignment = .leading
        words.spacing = 1
        for label in [name, reason] { label.widthAnchor.constraint(equalTo: words.widthAnchor).isActive = true }
        words.setHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)

        let row = NSStackView(views: [field, capture, clear, words])
        row.orientation = .horizontal
        row.alignment = .firstBaseline
        row.distribution = .fill  // the words take what the field and button leave
        // Tight, so the names of the actions fit one line in the least window.
        row.spacing = 4
        return row
    }

    /// Draws each action's key (an empty field shows "none"), the clear buttons and the one reason
    /// line of the last refused key. A field waiting for a key keeps its prompt.
    func renderKeys(_ keys: [WorkspaceKey: KeyChord], refusal: KeyRefusal?) {
        let enabled = model.store.model != nil
        for (key, field) in keyFields {
            field.show(keys[key]?.keyMapDisplay ?? "")
            field.isEnabled = enabled
            keyCaptureButtons[key]?.isEnabled = enabled
            keyClearButtons[key]?.isEnabled = enabled && keys[key] != nil
            let reason = keyReasons[key]
            reason?.stringValue = refusal?.key == key ? refusal?.text ?? "" : ""
            reason?.toolTip = reason?.stringValue
            reason?.isHidden = refusal?.key != key
        }
    }

    /// A field left with no key pressed in it (Esc, a click elsewhere): its last refusal is done with.
    private func recorderLeft(_ key: WorkspaceKey) {
        let pressed = keyPressed == key
        keyPressed = nil
        guard !pressed, model.keyRefusal?.key == key else { return }
        model.keyRefusal = nil
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { self?.redraw() } }
    }

    private func keyTyped(_ event: NSEvent, for key: WorkspaceKey) {
        keyPressed = key
        guard let chord = KeyChord(event: event) else {
            model.keyRefusal = KeyRefusal(key: key, text: loc("settings.keys.refused.unsupported"))
            render()
            return
        }
        Task {
            await model.assignKey(key, chord)
            lastDrawn = nil
            render()
        }
    }

    /// Ends any wait for a key (the page changed, the window lost focus): the keys come back as the
    /// workspace has them.
    func endKeyCapture() {
        guard let field = window?.firstResponder as? HotkeyRecorder, keyFields.values.contains(field) else { return }
        window?.makeFirstResponder(nil)
    }

    @objc private func keyCaptureClicked(_ sender: NSButton) {
        guard let raw = sender.identifier?.rawValue, let key = WorkspaceKey(rawValue: raw) else { return }
        sender.state = keyFields[key]?.isEnabled == true ? .on : .off
        keyFields[key]?.beginCapture()
    }

    @objc private func keyClearClicked(_ sender: NSButton) {
        guard let raw = sender.identifier?.rawValue, let key = WorkspaceKey(rawValue: raw) else { return }
        Task {
            await model.clearKey(key)
            lastDrawn = nil
            render()
        }
    }
}

/// A button of a picture alone in a row aligned on its text's baseline: its baseline is said to be 4 pt
/// under its middle, as its neighbours' is, or it would sit 4 pt low. From the intrinsic size, since
/// the bounds are not final when the baseline is first asked for.
final class CentredImageButton: NSButton {
    override var firstBaselineOffsetFromTop: CGFloat { intrinsicContentSize.height / 2 + 4 }
    override var lastBaselineOffsetFromBottom: CGFloat { intrinsicContentSize.height / 2 - 4 }
}
