// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The General category's three pages (QLab 5, manual pp. 99-101): General (the time between GOs and
/// the key-up rule, the panic fade, the cues run at open and close, auto-numbering, auto-load and the
/// playhead lock), Files (copying media into the show folder, saving and backups) and Display (the
/// row and tile sizes and the order of the active cues). Each box sends its setting to the engine and
/// the page is drawn from what the engine then holds.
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
        // Labels down the left, boxes in a column, units beside them; a rule between groups of settings.
        let label = { (key: String) in NSTextField(labelWithString: loc(key)) }
        let unit = { NSTextField(labelWithString: loc("settings.seconds")) }
        var page = SettingsGrid()
        page.grid.addRow(with: [label("settings.general.goInterval"), goIntervalField, unit()])
        page.grid.addRow(with: [keyUpCheck])
        page.rule()
        page.grid.addRow(with: [label("settings.general.panic"), panicField, unit()])
        page.rule()
        page.grid.addRow(with: [openCueCheck, openCueField])
        let openNote = page.grid.addRow(with: [note("settings.general.openCue.note")])
        openNote.topPadding = -4
        let openLine = page.grid.addRow(with: [openCueLine])
        page.grid.addRow(with: [closeCueCheck, closeCueField])
        let closeLine = page.grid.addRow(with: [closeCueLine])
        // A line row takes no room until it has something to say.
        startCueLineRows = [openLine, closeLine]
        for row in startCueLineRows { row.topPadding = -3 }
        page.rule()
        page.grid.addRow(with: [autoNumberCheck, autoNumberField])
        page.grid.addRow(with: [autoLoadCheck])
        page.rule()
        page.grid.addRow(with: [lockPlayheadCheck])
        page.merge([openNote, openLine, closeLine])
        page.grid.column(at: 1).width = Self.generalBoxWidth
        return page.grid
    }

    /// The Files page: copying media, saving and backups, with the backups folder's button and size
    /// at its foot.
    func buildFilesTab() -> NSView {
        var page = SettingsGrid()
        page.grid.addRow(with: [copyMediaCheck])
        let copyNote = page.grid.addRow(with: [note("settings.general.copyMedia.note")])
        copyNote.topPadding = -4
        page.rule()
        page.grid.addRow(with: [autosaveCheck])
        page.grid.addRow(with: [backupAutoCheck])
        let backupAutoNote = page.grid.addRow(with: [note("settings.general.backupAuto.note")])
        backupAutoNote.topPadding = -4
        page.rule()
        page.grid.addRow(with: [backupBeforeCheck])
        page.rule()
        page.grid.addRow(with: [rotateCheck])
        let rotateNote = page.grid.addRow(with: [note("settings.general.rotate.note")])
        rotateNote.topPadding = -4
        page.merge([copyNote, backupAutoNote, rotateNote])

        revealBackupsButton.setAX("settings-reveal-backups")
        revealBackupsButton.bezelStyle = .rounded
        revealBackupsButton.target = self
        revealBackupsButton.action = #selector(revealBackupsClicked)
        backupsSizeLabel.setAX("settings-backups-size")
        backupsSizeLabel.textColor = .secondaryLabelColor
        let foot = NSStackView(views: [revealBackupsButton, backupsSizeLabel])
        foot.spacing = 16
        let view = NSView()
        for part in [page.grid, foot] as [NSView] {
            part.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(part)
            part.leadingAnchor.constraint(equalTo: view.leadingAnchor).isActive = true
            part.trailingAnchor.constraint(lessThanOrEqualTo: view.trailingAnchor).isActive = true
        }
        NSLayoutConstraint.activate([
            page.grid.topAnchor.constraint(equalTo: view.topAnchor),
            foot.topAnchor.constraint(greaterThanOrEqualTo: page.grid.bottomAnchor, constant: 8),
            foot.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        return view
    }

    /// The Display page: the cue list's row size and a cart's tile size, each a row of the three sizes,
    /// and which end of Active Cues the newest is at.
    func buildDisplayTab() -> NSView {
        var page = SettingsGrid()
        func sizes(
            _ buttons: [RowSize: NSButton], _ id: String, _ action: Selector
        ) -> NSStackView {
            for (size, button) in buttons {
                button.setAX("\(id)-\(size.rawValue)")
                button.target = self
                button.action = action
            }
            let stack = NSStackView(views: RowSize.allCases.compactMap { buttons[$0] })
            stack.spacing = 12
            return stack
        }
        page.grid.addRow(with: [
            NSTextField(labelWithString: loc("settings.general.rowSize")),
            sizes(rowSizeButtons, "settings-row-size", #selector(rowSizeClicked(_:))),
        ])
        page.rule()
        page.grid.addRow(with: [
            NSTextField(labelWithString: loc("settings.general.cartTileSize")),
            sizes(cartTileSizeButtons, "settings-cart-tile-size", #selector(cartTileSizeClicked(_:))),
        ])
        page.rule()
        let newest = page.grid.addRow(with: [activeTopCheck])
        page.merge([newest])
        return page.grid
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

/// A page's grid: rows of settings with a rule between groups.
@MainActor
private struct SettingsGrid {
    let grid = NSGridView()
    private var whole: [NSGridRow] = []

    init() {
        // Spaced so every row fits the window's least height without scrolling, and the window with its
        // title bar fits a 1024 x 768 screen under the menu bar.
        grid.columnSpacing = 10
        grid.rowSpacing = 5
        // A row's words are level with the text in its box.
        grid.yPlacement = .center
    }

    mutating func rule() {
        let line = NSBox()
        line.boxType = .separator
        let row = grid.addRow(with: [line])
        row.topPadding = 1
        row.bottomPadding = 1
        whole.append(row)
    }

    /// The rules and `rows` run the whole width: merged once every column exists.
    func merge(_ rows: [NSGridRow]) {
        for row in whole + rows {
            row.mergeCells(in: NSRange(location: 0, length: grid.numberOfColumns))
        }
    }
}
