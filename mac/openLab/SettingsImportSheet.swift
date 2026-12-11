// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The list of setting groups in the import sheet. Up and Down move the highlighted row (the
/// table's own behaviour), Space ticks or unticks it, A ticks every box and N clears them all
/// (QLab 5 manual p. 99 names these keys' jobs; the letters are our own choice).
@MainActor
final class SettingsGroupTable: NSTableView {
    var onToggleSelected: () -> Void = {}
    var onSetAll: (Bool) -> Void = { _ in }

    override var acceptsFirstResponder: Bool { true }

    override func keyDown(with event: NSEvent) {
        let flags = event.modifierFlags.intersection([.command, .control, .option])
        guard flags.isEmpty, let chars = event.charactersIgnoringModifiers?.lowercased() else {
            return super.keyDown(with: event)
        }
        switch chars {
        case KeyChord.up, KeyChord.down:
            let next = selectedRow + (chars == KeyChord.down ? 1 : -1)
            if (0..<numberOfRows).contains(next) {
                selectRowIndexes([next], byExtendingSelection: false)
                scrollRowToVisible(next)
            }
        case " ": onToggleSelected()
        case "a": onSetAll(true)
        case "n": onSetAll(false)
        default: super.keyDown(with: event)
        }
    }
}

/// The sheet that asks which groups of a settings file to bring in (QLab 5 manual p. 99): one box
/// per group the source holds, and Import. Nothing is ticked at first, so an import never replaces
/// what the operator did not choose.
@MainActor
final class SettingsImportSheet: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    let window: NSWindow
    let table = SettingsGroupTable()
    let importButton: NSButton
    let cancelButton: NSButton
    let groups: [SettingsGroup]
    private(set) var ticked: Set<SettingsGroup> = []
    var onImport: (Set<SettingsGroup>) -> Void = { _ in }
    var onCancel: () -> Void = {}

    /// `warnings` name what the file held that could not be taken (shown, never silent).
    init(source: String, groups: [SettingsGroup], warnings: [String]) {
        self.groups = groups
        importButton = NSButton(title: loc("settings.transfer.import"), target: nil, action: nil)
        cancelButton = NSButton(title: loc("settings.transfer.cancel"), target: nil, action: nil)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 420, height: 300), styleMask: [.titled], backing: .buffered,
            defer: false)
        super.init()
        window.title = loc("settings.transfer.sheetTitle")
        window.identifier = NSUserInterfaceItemIdentifier(AX.settingsImportSheet)
        window.isReleasedWhenClosed = false
        build(source: source, warnings: warnings)
    }

    private func build(source: String, warnings: [String]) {
        let title = NSTextField(wrappingLabelWithString: String(format: loc("settings.transfer.prompt"), source))
        title.font = .systemFont(ofSize: 13, weight: .semibold)
        let hint = NSTextField(wrappingLabelWithString: loc("settings.transfer.keysHint"))
        hint.font = .systemFont(ofSize: 11)
        hint.textColor = .secondaryLabelColor

        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("group"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.headerView = nil
        table.rowHeight = 46
        table.allowsEmptySelection = false
        table.dataSource = self
        table.delegate = self
        table.setAX(AX.settingsImportList, label: loc("settings.transfer.sheetTitle"))
        table.onToggleSelected = { [weak self] in
            guard let self, table.selectedRow >= 0 else { return }
            toggle(row: table.selectedRow)
        }
        table.onSetAll = { [weak self] on in self?.setAll(on) }
        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.borderType = .bezelBorder
        let rows = CGFloat(min(max(groups.count, 1), 5))
        scroll.heightAnchor.constraint(equalToConstant: rows * 46 + 4).isActive = true

        importButton.bezelStyle = .rounded
        importButton.keyEquivalent = "\r"
        importButton.target = self
        importButton.action = #selector(importClicked)
        importButton.setAX(AX.settingsImportApply, label: loc("settings.transfer.import"))
        importButton.isEnabled = false
        cancelButton.bezelStyle = .rounded
        cancelButton.keyEquivalent = "\u{1B}"
        cancelButton.target = self
        cancelButton.action = #selector(cancelClicked)
        cancelButton.setAX(AX.settingsImportCancel, label: loc("settings.transfer.cancel"))
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let buttons = NSStackView(views: [spacer, cancelButton, importButton])
        buttons.orientation = .horizontal
        buttons.spacing = 8

        var views: [NSView] = [title, hint, scroll]
        if !warnings.isEmpty {
            let warn = NSTextField(
                wrappingLabelWithString: loc("settings.transfer.warnTitle") + "\n" + warnings.joined(separator: "\n"))
            warn.font = .systemFont(ofSize: 11)
            warn.textColor = .systemOrange
            warn.maximumNumberOfLines = 6
            warn.setAX(AX.settingsImportWarnings)
            views.append(warn)
        }
        views.append(buttons)
        let stack = NSStackView(views: views)
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 10
        stack.edgeInsets = NSEdgeInsets(top: 16, left: 16, bottom: 16, right: 16)
        for v in views { v.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -32).isActive = true }
        let content = NSView()
        stack.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: content.topAnchor),
            stack.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: content.trailingAnchor),
            stack.bottomAnchor.constraint(equalTo: content.bottomAnchor),
            stack.widthAnchor.constraint(equalToConstant: 420),
        ])
        window.contentView = content
        window.initialFirstResponder = table
        table.reloadData()
        if !groups.isEmpty { table.selectRowIndexes([0], byExtendingSelection: false) }
        window.makeFirstResponder(table)
    }

    // MARK: State

    func toggle(row: Int) {
        guard groups.indices.contains(row) else { return }
        let group = groups[row]
        if ticked.contains(group) { ticked.remove(group) } else { ticked.insert(group) }
        changed()
    }

    func setAll(_ on: Bool) {
        ticked = on ? Set(groups) : []
        changed()
    }

    private func changed() {
        importButton.isEnabled = !ticked.isEmpty
        table.reloadData()
        if !groups.isEmpty, table.selectedRow < 0 { table.selectRowIndexes([0], byExtendingSelection: false) }
    }

    @objc private func importClicked() {
        guard !ticked.isEmpty else { return }
        onImport(ticked)
    }

    @objc private func cancelClicked() { onCancel() }

    @objc private func boxClicked(_ sender: NSButton) {
        guard let raw = sender.identifier?.rawValue, let group = SettingsGroup(rawValue: raw),
            let row = groups.firstIndex(of: group)
        else { return }
        table.selectRowIndexes([row], byExtendingSelection: false)
        toggle(row: row)
    }

    // MARK: Table

    func numberOfRows(in tableView: NSTableView) -> Int { groups.count }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard groups.indices.contains(row) else { return nil }
        let group = groups[row]
        let box = NSButton(checkboxWithTitle: loc(group.titleKey), target: self, action: #selector(boxClicked(_:)))
        box.identifier = NSUserInterfaceItemIdentifier(group.rawValue)
        box.state = ticked.contains(group) ? .on : .off
        box.setAccessibilityLabel(loc(group.titleKey))
        // The table's own keys decide: Space is handled there, not by the box.
        box.refusesFirstResponder = true
        var views: [NSView] = [box]
        if let key = group.includesKey {
            let note = NSTextField(wrappingLabelWithString: loc(key))
            note.font = .systemFont(ofSize: 11)
            note.textColor = .secondaryLabelColor
            note.lineBreakMode = .byTruncatingTail
            note.maximumNumberOfLines = 1
            views.append(note)
        }
        let stack = NSStackView(views: views)
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 2
        return stack
    }
}
