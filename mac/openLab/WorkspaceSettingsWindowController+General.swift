// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The General page of the workspace settings (QLab 5, manual pp. 99-101): the time between GOs and
/// the key-up rule, the panic fade, auto-numbering, auto-load, the playhead lock and copying media
/// into the show folder as files are added. Each box sends
/// its setting to the engine and the page is drawn from what the engine then holds. The only
/// descriptive note is the one under the copy-media box.
extension WorkspaceSettingsWindowController {
    /// The General page's number boxes, and the column that holds them.
    static let generalBoxWidth: CGFloat = 70

    func buildGeneralTab() -> NSView {
        panicField.setAX(AX.settingsPanicField, label: loc("settings.general.panic"))
        goIntervalField.setAX(AX.settingsGoIntervalField, label: loc("settings.general.goInterval"))
        autoNumberField.setAX("settings-auto-number-step", label: loc("settings.general.autoNumber"))
        for field in [panicField, goIntervalField, autoNumberField] {
            field.alignment = .right
            field.delegate = self
            field.widthAnchor.constraint(equalToConstant: Self.generalBoxWidth).isActive = true
        }
        panicField.engineText = { [model] in model.panicDuration.map(Self.format) }
        panicField.send = { [model] in await model.setPanicDuration($0) }
        goIntervalField.engineText = { [model] in model.minGoInterval.map(Self.format) }
        goIntervalField.send = { [model] in await model.setMinGoInterval($0) }
        autoNumberField.engineText = { [model] in model.autoNumberStep.map(Self.format) }
        autoNumberField.send = { [model] in await model.setAutoNumberStep($0) }
        buildStartCues()
        let boxes: [(NSButton, String, Selector)] = [
            (keyUpCheck, "settings-key-up", #selector(switchClicked(_:))),
            (autoNumberCheck, "settings-auto-number", #selector(switchClicked(_:))),
            (autoLoadCheck, "settings-new-cues-auto-load", #selector(autoLoadClicked)),
            (lockPlayheadCheck, "settings-lock-playhead", #selector(switchClicked(_:))),
            (copyMediaCheck, AX.settingsCopyMedia, #selector(switchClicked(_:))),
            (autosaveCheck, "settings-autosave", #selector(switchClicked(_:))),
            (backupAutoCheck, "settings-backup-automatically", #selector(switchClicked(_:))),
            (backupBeforeCheck, "settings-backup-before-saving", #selector(switchClicked(_:))),
            (rotateCheck, "settings-rotate-backups", #selector(switchClicked(_:))),
            (activeTopCheck, "settings-active-cues-newest-top", #selector(switchClicked(_:))),
        ]
        for (box, id, action) in boxes {
            box.setAX(id)
            box.target = self
            box.action = action
        }
        // Labels down the left, boxes in a column, units beside them, the one note in its own
        // column on the right; a rule between groups of settings.
        let label = { (key: String) in NSTextField(labelWithString: loc(key)) }
        let unit = { NSTextField(labelWithString: loc("settings.seconds")) }
        let grid = NSGridView()
        // Spaced so every row fits the window's least height without scrolling, and the window with its
        // title bar fits a 1024 x 768 screen under the menu bar.
        grid.columnSpacing = 10
        grid.rowSpacing = 5
        // A row's words are level with the text in its box.
        grid.yPlacement = .center
        var rules: [NSGridRow] = []
        func rule() {
            let line = NSBox()
            line.boxType = .separator
            let row = grid.addRow(with: [line])
            row.topPadding = 1
            row.bottomPadding = 1
            rules.append(row)
        }
        grid.addRow(with: [label("settings.general.goInterval"), goIntervalField, unit()])
        grid.addRow(with: [keyUpCheck])
        rule()
        grid.addRow(with: [label("settings.general.panic"), panicField, unit()])
        rule()
        grid.addRow(with: [openCueCheck, openCueField])
        let openNote = grid.addRow(with: [note("settings.general.openCue.note")])
        openNote.topPadding = -4
        let openLine = grid.addRow(with: [openCueLine])
        grid.addRow(with: [closeCueCheck, closeCueField])
        let closeLine = grid.addRow(with: [closeCueLine])
        // A line row takes no room until it has something to say.
        startCueLineRows = [openLine, closeLine]
        for row in startCueLineRows { row.topPadding = -3 }
        rule()
        grid.addRow(with: [autosaveCheck])
        rule()
        grid.addRow(with: [backupAutoCheck])
        let backupAutoNote = grid.addRow(with: [note("settings.general.backupAuto.note")])
        backupAutoNote.topPadding = -4
        revealBackupsButton.setAX("settings-reveal-backups")
        revealBackupsButton.bezelStyle = .rounded
        revealBackupsButton.target = self
        revealBackupsButton.action = #selector(revealBackupsClicked)
        backupsSizeLabel.setAX("settings-backups-size")
        backupsSizeLabel.textColor = .secondaryLabelColor
        let backupsRow = grid.addRow(with: [revealBackupsButton, backupsSizeLabel])
        grid.addRow(with: [backupBeforeCheck])
        grid.addRow(with: [rotateCheck])
        let rotateNote = grid.addRow(with: [note("settings.general.rotate.note")])
        rotateNote.topPadding = -4
        rule()
        grid.addRow(with: [autoNumberCheck, autoNumberField])
        grid.addRow(with: [autoLoadCheck])
        rule()
        grid.addRow(with: [lockPlayheadCheck])
        grid.addRow(with: [copyMediaCheck])
        // The note runs under its box, the width of the page (a column beside it would not fit the
        // smallest window).
        let noteRow = grid.addRow(with: [note("settings.general.copyMedia.note")])
        rule()
        let sizes = NSStackView(views: RowSize.allCases.compactMap { rowSizeButtons[$0] })
        sizes.orientation = .horizontal
        sizes.spacing = 12
        for (size, button) in rowSizeButtons {
            button.setAX("settings-row-size-\(size.rawValue)")
            button.target = self
            button.action = #selector(rowSizeClicked(_:))
        }
        let sizeRow = grid.addRow(with: [label("settings.general.rowSize"), sizes])
        let tileSizes = NSStackView(views: RowSize.allCases.compactMap { cartTileSizeButtons[$0] })
        tileSizes.orientation = .horizontal
        tileSizes.spacing = 12
        for (size, button) in cartTileSizeButtons {
            button.setAX("settings-cart-tile-size-\(size.rawValue)")
            button.target = self
            button.action = #selector(cartTileSizeClicked(_:))
        }
        let tileRow = grid.addRow(with: [label("settings.general.cartTileSize"), tileSizes])
        grid.addRow(with: [activeTopCheck])
        // A rule and the note run the whole width: their cells are merged once every column exists.
        let notes = [backupAutoNote, rotateNote]
        for row in rules + notes + [noteRow, openNote, openLine, closeLine] {
            row.mergeCells(in: NSRange(location: 0, length: grid.numberOfColumns))
        }
        // The row sizes and the backups' size take the box and unit columns together, and the box column
        // is the boxes' width: the sizes in the box column alone widened it, which put the units far from
        // their boxes and made the page wider than the least window.
        for row in [sizeRow, tileRow, backupsRow] {
            row.mergeCells(in: NSRange(location: 1, length: grid.numberOfColumns - 1))
        }
        grid.column(at: 1).width = Self.generalBoxWidth
        return grid
    }

    func note(_ key: String) -> NSTextField {
        let label = NSTextField(wrappingLabelWithString: loc(key))
        label.font = .systemFont(ofSize: 11)
        label.textColor = .secondaryLabelColor
        // Wide enough that each note takes as few lines as the least window allows.
        label.preferredMaxLayoutWidth = 460
        return label
    }

    /// The switch a box stands for.
    private func switchOf(_ box: NSButton) -> WorkspaceSwitch? {
        switch box {
        case keyUpCheck: return .goNeedsKeyUp
        case autoNumberCheck: return .autoNumberNewCues
        case lockPlayheadCheck: return .lockPlayhead
        case copyMediaCheck: return .copyMediaOnAdd
        case autosaveCheck: return .autosave
        case backupAutoCheck: return .backupAutomatically
        case backupBeforeCheck: return .backupBeforeSaving
        case rotateCheck: return .rotateBackups
        case activeTopCheck: return .activeCuesNewestTop
        default: return nil
        }
    }

    func renderSwitches() {
        for (box, item) in [
            (keyUpCheck, WorkspaceSwitch.goNeedsKeyUp), (autoNumberCheck, .autoNumberNewCues),
            (lockPlayheadCheck, .lockPlayhead), (autosaveCheck, .autosave), (backupAutoCheck, .backupAutomatically),
            (backupBeforeCheck, .backupBeforeSaving), (rotateCheck, .rotateBackups),
            (activeTopCheck, .activeCuesNewestTop),
        ] {
            let on = model.isOn(item)
            drawBox(box, on)
            box.isEnabled = on != nil
        }
        autoNumberField.allow(enabled: model.isOn(.autoNumberNewCues) == true)
        let copy = model.isOn(.copyMediaOnAdd)
        drawBox(copyMediaCheck, copy)
        // Locked in Show Mode, as the rest of the show's editing is.
        copyMediaCheck.isEnabled = copy != nil && !model.store.showMode
        renderAutoLoad()
        renderRowSize()
        renderCartTileSize()
        renderBackups()
    }

    /// The reveal button and the size of the backups folder beside it; nothing to reveal until the
    /// workspace has been saved once.
    func renderBackups() {
        revealBackupsButton.isEnabled = model.showFileURL != nil && !model.store.isRemote
        backupsSizeLabel.stringValue = String(format: loc("settings.general.backupsSize"), model.backupsSizeText)
        backupsSizeLabel.isHidden = model.showFileURL == nil
    }

    @objc private func revealBackupsClicked() {
        guard let folder = model.backupsFolder, let file = model.showFileURL else { return }
        // The folder when one exists, else the show file in its own folder.
        revealInFinder([FileManager.default.fileExists(atPath: folder.path) ? folder : file])
    }

    /// The display size the show has, shown by the one radio button that is on (what was clicked and not
    /// answered yet stays as clicked).
    func renderRowSize() {
        let size = model.store.cueListRowSize
        for (item, button) in rowSizeButtons {
            if !edits.isWaiting("settings-row-size") { button.state = item == size ? .on : .off }
            button.isEnabled = model.store.model != nil
        }
    }

    /// The cart tile size the show has, drawn as the row size is.
    func renderCartTileSize() {
        let size = model.store.cartTileSize
        for (item, button) in cartTileSizeButtons {
            if !edits.isWaiting("settings-cart-tile-size") { button.state = item == size ? .on : .off }
            button.isEnabled = model.store.model != nil
        }
    }

    @objc private func cartTileSizeClicked(_ sender: NSButton) {
        guard let size = cartTileSizeButtons.first(where: { $0.value === sender })?.key else { return }
        for (item, button) in cartTileSizeButtons { button.state = item == size ? .on : .off }
        act("settings-cart-tile-size") { [model] in await model.setCartTileSize(size) }
    }

    @objc private func rowSizeClicked(_ sender: NSButton) {
        guard let size = rowSizeButtons.first(where: { $0.value === sender })?.key else { return }
        for (item, button) in rowSizeButtons { button.state = item == size ? .on : .off }
        act("settings-row-size") { [model] in await model.setRowSize(size) }
    }

    // MARK: Start cues

    private func buildStartCues() {
        for (which, check, field, line) in startCueRows {
            check.setAX("settings-\(which == .open ? "open" : "close")-cue", label: check.title)
            check.target = self
            check.action = #selector(startCueTickClicked(_:))
            field.setAX("settings-\(which == .open ? "open" : "close")-cue-field", label: check.title)
            field.alignment = .right
            field.delegate = self
            field.widthAnchor.constraint(equalToConstant: Self.generalBoxWidth).isActive = true
            // The number is kept while the row is unticked, as QLab keeps it beside an empty box.
            field.engineText = { [store = model.store] in store.startCueNumber(which) }
            field.send = { [model] in await model.setStartCue(which, number: $0) }
            line.font = .systemFont(ofSize: 11)
            line.textColor = .systemRed
            line.preferredMaxLayoutWidth = 460
            line.setAX("settings-\(which == .open ? "open" : "close")-cue-line")
            line.isHidden = true
        }
    }

    var startCueRows: [(StartCue, NSButton, SettingsField, NSTextField)] {
        [(.open, openCueCheck, openCueField, openCueLine), (.close, closeCueCheck, closeCueField, closeCueLine)]
    }

    /// Each row shows its tick and the number of the cue it names (kept while unticked); a ticked cue that
    /// is gone, or has no number now, is said so in red under the row. A number too long for the field
    /// is in its tooltip.
    func renderStartCues() {
        let lineRows: [NSGridRow?] = startCueLineRows.count == 2 ? startCueLineRows : [nil, nil]
        for ((which, check, field, line), lineRow) in zip(startCueRows, lineRows) {
            let state = model.store.startCue(which)
            if state != .off { startCuesAwaitingNumber.remove(which) }
            // A tick waiting for its number ends when the caret leaves the field with none stored.
            if startCuesAwaitingNumber.contains(which), !field.isHeld,
                !edits.isWaiting(field.key), !edits.isWaiting("startCue-\(which.rawValue)")
            {
                startCuesAwaitingNumber.remove(which)
            }
            let ticked = state != .off || startCuesAwaitingNumber.contains(which)
            drawBox(check, ticked)
            check.isEnabled = model.store.model != nil
            show(field)
            field.allow(enabled: ticked && model.store.model != nil)
            let number = model.store.startCueNumber(which)
            field.toolTip = number.isEmpty ? nil : number
            switch state {
            case .missing:
                line.stringValue = loc("settings.general.startCue.gone")
            case .cue(_, let number) where number.isEmpty:
                line.stringValue = loc("settings.general.startCue.unnumbered")
            default:
                line.stringValue = ""
            }
            line.isHidden = line.stringValue.isEmpty
            lineRow?.isHidden = line.isHidden
            field.textColor = line.isHidden ? .labelColor : .systemRed
        }
    }

    @objc private func startCueTickClicked(_ sender: NSButton) {
        guard let (which, _, field, _) = startCueRows.first(where: { $0.1 === sender }) else { return }
        if sender.state == .on {
            if let kept = model.store.keptStartCue(which) {
                // The cue kept while the box was empty runs again.
                act("startCue-\(which.rawValue)") { [model] in await model.tickStartCue(which, cue: kept) }
            } else {
                // A tick needs a number: the field takes the caret, and nothing is stored until one is given.
                startCuesAwaitingNumber.insert(which)
                field.allow(enabled: true)
                window?.makeFirstResponder(field)
            }
        } else {
            startCuesAwaitingNumber.remove(which)
            field.dropTyped()
            act("startCue-\(which.rawValue)") { [model] in await model.untickStartCue(which) }
        }
        redraw()
    }

    /// The caret left a start-cue field ticked and waiting with nothing typed: the tick is not kept, and
    /// the line says a number is needed.
    func startCueFieldLeftEmpty(_ field: SettingsField) {
        guard let (which, _, _, _) = startCueRows.first(where: { $0.2 === field }),
            startCuesAwaitingNumber.contains(which), model.store.startCue(which) == .off
        else { return }
        startCuesAwaitingNumber.remove(which)
        model.refuseEmptyStartCue()
    }

    func renderAutoLoad() {
        let on = model.newCuesAutoLoad
        drawBox(autoLoadCheck, on)
        autoLoadCheck.isEnabled = on != nil
    }

    /// A box shows the engine's setting; clicked and not answered yet, it stays as clicked.
    func drawBox(_ box: NSButton, _ on: Bool?) {
        if !edits.isWaiting(box.accessibilityIdentifier()) { box.state = on == true ? .on : .off }
    }

    /// Sends a box's setting as clicked, after the edits before it.
    func boxClicked(_ box: NSButton, _ send: @escaping @MainActor (Bool) async -> Bool) {
        let on = box.state == .on
        act(box.accessibilityIdentifier()) { await send(on) }
    }

    @objc private func switchClicked(_ sender: NSButton) {
        guard let item = switchOf(sender) else { return }
        boxClicked(sender) { [model] in await model.setSwitch(item, $0) }
    }

    @objc private func autoLoadClicked() {
        boxClicked(autoLoadCheck) { [model] in await model.setNewCuesAutoLoad($0) }
    }
}

extension WorkspaceSettingsModel {
    /// nil until the show is in.
    var newCuesAutoLoad: Bool? {
        guard let settings = store.model?.settings else { return nil }
        return settings["new_cues_auto_load"] == .bool(true)
    }

    func setNewCuesAutoLoad(_ on: Bool) async -> Bool {
        newCuesAutoLoad == on ? true : await sendSwitch(.setNewCuesAutoLoad(on))
    }

    /// The switch as the show has it; nil until the show is in.
    func isOn(_ item: WorkspaceSwitch) -> Bool? { store.isOn(item) }

    func setRowSize(_ size: RowSize) async -> Bool {
        store.cueListRowSize == size ? true : await sendSwitch(.setCueListRowSize(size))
    }

    func setCartTileSize(_ size: RowSize) async -> Bool {
        store.cartTileSize == size ? true : await sendSwitch(.setCartTileSize(size))
    }

    func setSwitch(_ item: WorkspaceSwitch, _ on: Bool) async -> Bool {
        isOn(item) == on ? true : await sendSwitch(.setSwitch(item, on))
    }

    private func sendSwitch(_ command: Command) async -> Bool {
        guard case .failure(let e) = await store.send(command: command) else { return true }
        message = e.detailText
        return false
    }

    static let autoNumberStepRange = 0.001...1_000_000.0

    var autoNumberStep: Double? { store.model?.settings["auto_number_increment"]?.doubleValue }

    @discardableResult
    func setAutoNumberStep(_ text: String) async -> Bool {
        await setNumber("auto_number_increment", text, Self.autoNumberStepRange)
    }
}
