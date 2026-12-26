// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The OSC page of the Controls category (QLab 5, Workspace Settings, Controls, OSC; UI map
/// `settings.controls.osc`): an address of the user's own for each workspace action, beside the
/// OSC dictionary's, typed or taken from the next message a device sends (Capture). Three lines
/// over the rows say what the page is for and that OSC must be allowed on the OSC Access page,
/// with a button to it; a note beside each group of rows says what its actions act on.
extension WorkspaceSettingsWindowController {
    func buildOscControlsTab() -> NSView {
        let intro = NSTextField(wrappingLabelWithString: loc("settings.oscControls.intro"))
        let access = NSTextField(
            wrappingLabelWithString: String(format: loc("settings.oscControls.access"), loc("settings.osc.enabled")))
        let optional = NSTextField(wrappingLabelWithString: loc("settings.oscControls.optional"))
        let toAccess = NSButton(
            title: loc("settings.oscControls.toAccess"), target: self, action: #selector(oscAccessPageClicked))
        toAccess.bezelStyle = .roundRect
        toAccess.controlSize = .small
        toAccess.font = .systemFont(ofSize: 11)
        toAccess.setAX(AX.settingsOscControlsToAccess, label: loc("settings.oscControls.toAccess"))
        toAccess.setContentHuggingPriority(.required, for: .horizontal)
        toAccess.setContentCompressionResistancePriority(.required, for: .horizontal)
        oscInputOffLabels[1].setAX("\(AX.settingsOscControls)-input-off")
        for label in [intro, access, optional, oscInputOffLabels[1]] {
            label.font = .systemFont(ofSize: 12)
            label.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        }
        let accessRow = NSStackView(views: [access, toAccess])
        accessRow.orientation = .horizontal
        accessRow.alignment = .firstBaseline
        accessRow.spacing = 16

        let grid = NSGridView()
        grid.rowSpacing = 4
        grid.columnSpacing = 6
        let selected = OscControlAction.allCases.filter { !$0.isWorkspaceWide }
        let wide = OscControlAction.allCases.filter(\.isWorkspaceWide)
        for action in OscControlAction.allCases {
            grid.addRow(with: oscControlRow(action))
        }
        // The notes beside each group, after a thin line, at the top of the group.
        for (actions, key) in [
            (selected, "settings.oscControls.note.selected"), (wide, "settings.oscControls.note.all"),
        ] {
            guard let first = OscControlAction.allCases.firstIndex(of: actions[0]) else { continue }
            let rows = NSRange(location: first, length: actions.count)
            let line = NSBox()
            line.boxType = .separator
            let note = NSTextField(wrappingLabelWithString: loc(key))
            note.font = .systemFont(ofSize: 10)
            note.textColor = .secondaryLabelColor
            note.widthAnchor.constraint(equalToConstant: 120).isActive = true
            note.setAX("\(AX.settingsOscControls)-note-\(actions[0].isWorkspaceWide ? "all" : "selected")")
            grid.cell(atColumnIndex: 3, rowIndex: first).contentView = line
            grid.cell(atColumnIndex: 4, rowIndex: first).contentView = note
            grid.mergeCells(inHorizontalRange: NSRange(location: 3, length: 1), verticalRange: rows)
            grid.mergeCells(inHorizontalRange: NSRange(location: 4, length: 1), verticalRange: rows)
            // The grid lines its rows up by their text, which overrides a cell's place in the merged rows:
            // the line had only its own few points of height.
            for column in [3, 4] { grid.cell(atColumnIndex: column, rowIndex: first).rowAlignment = .none }
            grid.cell(atColumnIndex: 3, rowIndex: first).yPlacement = .fill
            grid.cell(atColumnIndex: 4, rowIndex: first).yPlacement = .top
        }
        grid.column(at: 0).xPlacement = .trailing
        grid.column(at: 1).xPlacement = .fill
        grid.column(at: 3).width = 1
        grid.rowAlignment = .firstBaseline

        let page = NSStackView(views: [intro, accessRow, oscInputOffLabels[1], optional, grid])
        page.orientation = .vertical
        page.alignment = .leading
        page.spacing = 12
        page.setCustomSpacing(18, after: optional)
        for v in [intro, accessRow, oscInputOffLabels[1], optional, grid] {
            v.widthAnchor.constraint(equalTo: page.widthAnchor).isActive = true
        }
        page.setAX(AX.settingsOscControls)
        return page
    }

    /// The action's name, its address field and its Capture button, and two empty cells the notes
    /// take.
    private func oscControlRow(_ action: OscControlAction) -> [NSView] {
        let title = loc(action.titleKey)
        let name = NSTextField(labelWithString: title)
        name.alignment = .right
        let field = SettingsField(key: "oscControl-\(action.rawValue)")
        field.setAX("\(AX.settingsOscControls)-\(action.rawValue)", label: title)
        field.delegate = self
        field.engineText = { [model] in model.oscControl(action) ?? "" }
        field.send = { [model] in await model.setOscControl(action, $0) }
        // The field takes the width the name, button and notes leave.
        field.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        field.widthAnchor.constraint(greaterThanOrEqualToConstant: 160).isActive = true
        oscControlFields[action] = field
        let capture = NSButton(
            title: loc("settings.oscControls.capture"), target: self, action: #selector(oscCaptureClicked(_:)))
        capture.bezelStyle = .roundRect
        capture.controlSize = .small
        capture.font = .systemFont(ofSize: 11)
        // On: this row waits for the next message.
        capture.setButtonType(.pushOnPushOff)
        capture.identifier = NSUserInterfaceItemIdentifier(action.rawValue)
        capture.setAX(
            "\(AX.settingsOscControls)-capture-\(action.rawValue)",
            label: String(format: loc("settings.oscControls.captureFor"), title))
        capture.setContentHuggingPriority(.required, for: .horizontal)
        capture.setContentCompressionResistancePriority(.required, for: .horizontal)
        capture.holdWidth(for: [loc("settings.oscControls.capture"), loc("settings.oscControls.waiting")])
        oscCaptureButtons[action] = capture
        return [name, field, capture, NSGridCell.emptyContentView, NSGridCell.emptyContentView]
    }

    /// Draws each action's address (or what was sent from its field and not answered yet) and the
    /// Capture button of the row that waits.
    func renderOscControls() {
        let loaded = model.store.model != nil
        // Entering Show Mode ended the engine's wait: a console's next GO is for the show.
        if model.store.showMode { oscCaptureAction = nil }
        // Nothing would ever end a wait with all input off.
        let deaf = model.oscInputOff.hearsNothing
        if deaf, oscCaptureAction != nil {
            oscCaptureAction = nil
            askOscCapture(false)
        }
        for field in oscControlFields.values {
            show(field)
            field.allow(enabled: loaded)
        }
        for (action, button) in oscCaptureButtons {
            let waiting = oscCaptureAction == action
            button.state = waiting ? .on : .off
            button.title = loc(waiting ? "settings.oscControls.waiting" : "settings.oscControls.capture")
            button.isEnabled = loaded && !model.store.showMode && !deaf
        }
    }

    @objc private func oscAccessPageClicked() { show(page: .osc) }

    @objc private func oscCaptureClicked(_ sender: NSButton) {
        guard let raw = sender.identifier?.rawValue, let action = OscControlAction(rawValue: raw) else { return }
        if sender.state == .on { beginOscCapture(action) } else { endOscCapture() }
    }

    /// The next OSC message the workspace gets is `action`'s address: one row waits at a time.
    func beginOscCapture(_ action: OscControlAction) {
        endTyping()
        oscCaptureAction = action
        renderOscControls()
        askOscCapture(true)
    }

    /// Ends the wait, if a row waits (Esc, its button again, the page or window closed): no field
    /// changes.
    func endOscCapture() {
        guard oscCaptureAction != nil else { return }
        oscCaptureAction = nil
        renderOscControls()
        askOscCapture(false)
    }

    /// The engine took a message for the wait: its address goes into the row that waited, sent as
    /// if typed there (refused with the reason as a typed one is).
    func oscCaptured(_ address: String) {
        guard let action = oscCaptureAction, let field = oscControlFields[action] else { return }
        oscCaptureAction = nil
        renderOscControls()
        edits.add(field.key, showing: address) { [model] in await model.setOscControl(action, address) }
        show(field)
    }

    /// Switches the engine's wait, each after the one before so an end never overtakes its start.
    /// A refused start (no engine) leaves no row waiting.
    private func askOscCapture(_ on: Bool) {
        let previous = oscCaptureRequest
        oscCaptureRequest = Task { [weak self, store = model.store] in
            await previous?.value
            guard case .failure = await store.setOscCapture(on), on else { return }
            self?.oscCaptureAction = nil
            self?.renderOscControls()
        }
    }
}
