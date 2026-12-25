// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The MIDI pages of the workspace settings (TRG-02, CT-31; QLab 5 manual pp. 113-115, 354-356), one pane per
/// page:
/// - MIDI Outputs (UI map `settings.midi.midi-outputs`): the workspace's MIDI patches, one row each with a
///   handle that drags it to another place (with Option held, a copy goes there), its name, typed in place,
///   the output device it sends to, and a button that removes it; a patch whose device this Mac does not have
///   keeps the device's name, marked as not connected, and a red mark says why its cues are broken. A
///   button over the rows adds a patch on the first output (Command-N too).
/// - Controls, MIDI (UI map `settings.controls.workspace-midi`): the channel the workspace listens on, MIDI
///   Show Control and the device ID it answers, the switch for voice-message controls, and a row per
///   workspace action with its message (none, note on, note off, program change or control change), the
///   two bytes it matches and a Capture button that takes them from the next message a device sends.
/// Every control sends one engine command (one undo step) and the page is drawn from what the engine then
/// holds, so a refused edit shows the old state and the reason under the page.
@MainActor
final class MidiSettingsPane: NSObject, NSTextFieldDelegate, SettingsPane {
    enum Section: Equatable { case outputs, controls }

    static let id = "settings-midi"
    let section: Section
    let store: WorkspaceStore
    let view: PageStack
    let messageLabel = NSTextField(wrappingLabelWithString: "")

    // MIDI Outputs.
    let addButton = NSButton(title: "", target: nil, action: nil)
    private let grid = NSGridView()
    private let insertionLine = NSBox()
    private(set) var nameFields: [NSTextField] = []
    private(set) var devicePopups: [NSPopUpButton] = []
    private(set) var removeButtons: [NSButton] = []
    private(set) var grips: [MidiPatchGrip] = []
    /// The red mark of a row whose device is not connected; its tooltip says so.
    private(set) var missingMarks: [NSImageView] = []
    private var shownRows: [MidiPatchRow]?

    // Controls, MIDI.
    let channelPopup = NSPopUpButton()
    let mscCheck = NSButton(checkboxWithTitle: "", target: nil, action: nil)
    let mscDeviceField = NSTextField()
    let musicalCheck = NSButton(checkboxWithTitle: "", target: nil, action: nil)
    private(set) var commandPopups: [OscControlAction: NSPopUpButton] = [:]
    private(set) var byte1Fields: [OscControlAction: NSTextField] = [:]
    private(set) var byte2Fields: [OscControlAction: NSTextField] = [:]
    private(set) var captureButtons: [OscControlAction: NSButton] = [:]
    /// The row waiting for the next MIDI message (Capture); nil: none.
    private(set) var captureAction: OscControlAction?
    private var captureRequest: Task<Void, Never>?
    /// The edits sent and not answered yet: the last one settles what the page shows.
    private(set) var pending: Task<Void, Never>?
    private(set) var refusals = 0
    func answered() async { await waitForLast { pending } }
    private var subs: [AnyCancellable] = []

    /// The commands a control row's pop-up lists after its "none" item.
    static let controlCommands = MidiCommand.controls

    init(store: WorkspaceStore, section: Section) {
        self.store = store
        self.section = section
        view = PageStack()
        super.init()
        messageLabel.textColor = .systemRed
        messageLabel.font = .systemFont(ofSize: 11)
        messageLabel.setAX("\(Self.id)-message")
        view.orientation = .vertical
        view.alignment = .leading
        view.spacing = 12
        switch section {
        case .outputs: buildOutputs()
        case .controls: buildControls()
        }
        view.addArrangedSubview(messageLabel)
        subs.append(store.$model.sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.$midiDevices.sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.$showMode.removeDuplicates().sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.rightsChanged.sink { [weak self] _ in self?.renderSoon() })
        if section == .controls {
            subs.append(store.midiCaptured.sink { [weak self] message in self?.captured(message) })
        }
    }

    /// Asks the engine for its MIDI devices (later changes come by themselves).
    func refresh() async {
        await store.refreshMidiDevices()
        render()
    }

    private func renderSoon() {
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { self?.render() } }
    }

    func render() {
        switch section {
        case .outputs: renderOutputs()
        case .controls: renderControls()
        }
    }

    private var locked: Bool { store.model == nil || store.showMode || store.editRefusal != nil }

    /// Sends `command`; a refusal says why under the page. True when it was taken.
    @discardableResult
    private func sendCommand(_ command: Command) async -> Bool {
        switch await store.send(command: command) {
        case .success:
            messageLabel.stringValue = ""
            return true
        case .failure(let e):
            refuse(e.detailText)
            render(force: true)
            return false
        }
    }

    /// Says why an entry was not taken, by the page or by the engine.
    private func refuse(_ reason: String) {
        refusals += 1
        messageLabel.stringValue = reason
    }

    private func send(_ command: Command) {
        let previous = pending
        pending = Task { [weak self] in
            await previous?.value
            await self?.sendCommand(command)
        }
    }

    private func render(force: Bool) {
        if force { shownRows = nil }
        render()
    }

    private static func small(_ text: String) -> NSTextField {
        let l = NSTextField(wrappingLabelWithString: text)
        l.font = .systemFont(ofSize: 11)
        l.textColor = .secondaryLabelColor
        return l
    }

    // MARK: MIDI Outputs

    private func buildOutputs() {
        addButton.title = loc("settings.midi.add")
        addButton.bezelStyle = .rounded
        addButton.target = self
        addButton.action = #selector(addClicked)
        addButton.setAX("\(Self.id)-add", label: loc("settings.midi.add"))
        let note = Self.small(loc("settings.midi.note"))
        note.preferredMaxLayoutWidth = 320
        let top = NSStackView(views: [addButton, note])
        top.spacing = 12
        top.alignment = .centerY
        view.onCommandN = { [weak self] in
            guard let self, !self.locked else { return false }
            self.addClicked()
            return true
        }
        grid.rowSpacing = 6
        grid.columnSpacing = 6
        grid.yPlacement = .center
        let titles = ["", loc("settings.midi.col.name"), loc("settings.midi.col.device"), "", ""].map {
            let l = NSTextField(labelWithString: $0)
            l.font = .systemFont(ofSize: 12, weight: .semibold)
            return l
        }
        grid.addRow(with: titles)
        for (c, width) in [CGFloat(WorkspaceSettingsWindowController.gripWidth), 150, 220, 16, 20].enumerated() {
            grid.column(at: c).width = width
        }
        let holder = FlippedView()
        grid.translatesAutoresizingMaskIntoConstraints = false
        holder.addSubview(grid)
        insertionLine.boxType = .custom
        insertionLine.fillColor = .controlAccentColor
        insertionLine.borderWidth = 0
        insertionLine.isHidden = true
        holder.addSubview(insertionLine)
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.borderType = .bezelBorder
        holder.translatesAutoresizingMaskIntoConstraints = false
        scroll.documentView = holder
        NSLayoutConstraint.activate([
            grid.topAnchor.constraint(equalTo: holder.topAnchor, constant: 8),
            grid.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: 8),
            grid.bottomAnchor.constraint(equalTo: holder.bottomAnchor, constant: -8),
            holder.topAnchor.constraint(equalTo: scroll.contentView.topAnchor),
            holder.leadingAnchor.constraint(equalTo: scroll.contentView.leadingAnchor),
            holder.widthAnchor.constraint(greaterThanOrEqualTo: scroll.contentView.widthAnchor),
            scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 200),
        ])
        scroll.setAX("\(Self.id)-table", label: loc("settings.page.midi"))
        view.addArrangedSubview(top)
        view.addArrangedSubview(scroll)
        scroll.widthAnchor.constraint(equalTo: view.widthAnchor).isActive = true
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
    }

    var rows: [MidiPatchRow] {
        (store.model?.midiPatches ?? []).map {
            MidiPatchRow(id: $0.id, name: $0.raw["name"]?.stringValue ?? "", device: $0.raw["device"]?.stringValue)
        }
    }

    private func renderOutputs() {
        addButton.isEnabled = !locked
        let rows = rows
        let outputs = store.midiDevices?.outputs
        // A refusal is about the patches as they were: one changed since (an undo, a rename) makes it stale.
        if let shown = shownRows, shown != rows { messageLabel.stringValue = "" }
        // Rows are built again only when the patches or their order changed; else drawn in place.
        if rows.map(\.id) != shownRows?.map(\.id) || nameFields.count != rows.count { buildRows(rows) }
        shownRows = rows
        for (i, row) in rows.enumerated() where i < nameFields.count {
            let field = nameFields[i]
            if field.currentEditor() == nil, field.stringValue != row.name { field.stringValue = row.name }
            fillDevices(devicePopups[i], row: row, outputs: outputs)
            let missing = row.device != nil && outputs.map { !$0.contains(row.device ?? "") } == true
            missingMarks[i].isHidden = !missing
            missingMarks[i].toolTip =
                missing ? String(format: loc("settings.midi.deviceMissing"), row.device ?? "") : nil
            missingMarks[i].setAccessibilityValue(missingMarks[i].toolTip ?? "")
            for c in [field, removeButtons[i]] as [NSControl] { c.enable(!locked) }
            // Another computer's devices are chosen there.
            devicePopups[i].enable(!locked && !store.isRemote)
            grips[i].isEnabled = !locked
        }
    }

    private func buildRows(_ rows: [MidiPatchRow]) {
        while grid.numberOfRows > 1 {
            let last = grid.row(at: grid.numberOfRows - 1)
            for c in 0..<last.numberOfCells { last.cell(at: c).contentView?.removeFromSuperview() }
            grid.removeRow(at: grid.numberOfRows - 1)
        }
        nameFields = []
        devicePopups = []
        removeButtons = []
        grips = []
        missingMarks = []
        for (i, row) in rows.enumerated() {
            let n = i + 1
            let grip = MidiPatchGrip(id: row.id)
            grip.setAX("\(Self.id)-grip-\(n)", label: loc("settings.midi.gripTip"))
            grip.toolTip = loc("settings.midi.gripTip")
            grip.onDrag = { [weak self] grip, point in self?.dragged(grip, to: point) }
            grip.onDrop = { [weak self] grip, point, copy in self?.dropped(grip, at: point, copy: copy) }
            let name = NSTextField()
            name.isBezeled = true
            // One line: a long name ends in an ellipsis, and scrolls while it is typed.
            name.cell?.wraps = false
            name.cell?.isScrollable = true
            name.lineBreakMode = .byTruncatingTail
            name.cell?.usesSingleLineMode = true
            name.delegate = self
            name.stringValue = row.name
            name.identifier = NSUserInterfaceItemIdentifier(row.id.raw)
            name.setAX("\(Self.id)-name-\(n)", label: "\(row.name), \(loc("settings.midi.col.name"))")
            name.widthAnchor.constraint(equalToConstant: 150).isActive = true
            let popup = NSPopUpButton(frame: .zero, pullsDown: false)
            popup.target = self
            popup.action = #selector(deviceChosen(_:))
            popup.identifier = NSUserInterfaceItemIdentifier(row.id.raw)
            popup.setAX("\(Self.id)-device-\(n)", label: "\(row.name), \(loc("settings.midi.col.device"))")
            popup.widthAnchor.constraint(equalToConstant: 220).isActive = true
            (popup.cell as? NSPopUpButtonCell)?.lineBreakMode = .byTruncatingMiddle
            let mark = NSImageView()
            mark.image = NSImage(
                systemSymbolName: "exclamationmark.triangle.fill", accessibilityDescription: loc("settings.midi.broken")
            )
            mark.contentTintColor = .systemRed
            mark.setAX("\(Self.id)-missing-\(n)", label: loc("settings.midi.broken"))
            mark.isHidden = true
            let remove = NSButton(title: "", target: self, action: #selector(removeClicked(_:)))
            remove.image = Icon.fieldClear.image(loc("settings.midi.remove"), compact: true)
            remove.isBordered = false
            remove.imagePosition = .imageOnly
            remove.identifier = NSUserInterfaceItemIdentifier(row.id.raw)
            remove.setAX("\(Self.id)-remove-\(n)", label: "\(loc("settings.midi.remove")) \(row.name)")
            grid.addRow(with: [grip, name, popup, mark, remove])
            nameFields.append(name)
            devicePopups.append(popup)
            removeButtons.append(remove)
            grips.append(grip)
            missingMarks.append(mark)
        }
    }

    /// The device pop-up: no device, then this Mac's outputs, then a device the patch names that is
    /// not connected, kept by name and marked so.
    private func fillDevices(_ popup: NSPopUpButton, row: MidiPatchRow, outputs: [String]?) {
        var items: [(String, String?)] = [(loc("settings.midi.noDevice"), nil)]
        items += (outputs ?? []).map { ($0, $0) }
        if let device = row.device, !(outputs ?? []).contains(device) {
            // Whether another computer's is connected is not told on this page.
            let title = store.isRemote ? device : String(format: loc("settings.midi.notConnected"), device)
            items.append((title, device))
        }
        if popup.itemTitles != items.map(\.0) {
            popup.removeAllItems()
            for (title, value) in items {
                popup.addItem(withTitle: title)
                popup.lastItem?.representedObject = value
            }
        }
        popup.selectItem(at: items.firstIndex { $0.1 == row.device } ?? 0)
    }

    private func patchID(_ control: NSView) -> ModelID? {
        control.identifier.map { ModelID($0.rawValue) }
    }

    @objc func addClicked() {
        guard !locked else { return }
        let rows = rows
        let device = Self.newDevice(outputs: store.midiDevices?.outputs ?? [], among: rows)
        send(
            .addMidiPatch(
                Self.patchJSON(name: Self.newName(device: device, among: rows), device: device), index: rows.count))
    }

    /// A new patch's device: the first output no patch sends to yet, else the first output (nil: none listed).
    static func newDevice(outputs: [String], among rows: [MidiPatchRow]) -> String? {
        let patched = Set(rows.compactMap(\.device))
        return outputs.first { !patched.contains($0) } ?? outputs.first
    }

    /// A new patch's name: its device's, else "MIDI Patch N", made distinct from the others.
    static func newName(device: String?, among rows: [MidiPatchRow]) -> String {
        distinct(device ?? String(format: loc("settings.midi.newName"), rows.count + 1), among: rows.map(\.name))
    }

    /// `name`, or with a number after it when another patch has it.
    nonisolated static func distinct(_ name: String, among names: [String]) -> String {
        guard names.contains(name) else { return name }
        var n = 2
        while names.contains("\(name) \(n)") { n += 1 }
        return "\(name) \(n)"
    }

    nonisolated static func patchJSON(name: String, device: String?) -> JSONValue {
        .object([
            "id": .string(UUID().uuidString.lowercased()), "name": .string(name),
            "device": device.map(JSONValue.string) ?? .null,
        ])
    }

    @objc private func removeClicked(_ sender: NSButton) {
        guard !locked, let id = patchID(sender) else { return }
        // A patch a MIDI cue sends through is kept (the engine refuses it too); said here in words, naming
        // the cue the operator has to move.
        if let model = store.model, let cue = Self.firstCue(in: model.cueLists.flatMap(\.cues), on: id) {
            let name = rows.first { $0.id == id }?.name ?? ""
            let title = [cue.number, model.listName(cue)].compactMap { $0 }.filter { !$0.isEmpty }
                .joined(separator: " ")
            messageLabel.stringValue = String(
                format: loc("settings.midi.patchInUse"),
                WorkspaceSettingsModel.middleCut(name.isEmpty ? loc("inspector.midi.untitledPatch") : name),
                WorkspaceSettingsModel.middleCut(title))
            return
        }
        send(.removeMidiPatch(id))
    }

    /// The first MIDI cue, in list order, that sends through `patch`.
    private static func firstCue(in cues: [Cue], on patch: ModelID) -> Cue? {
        for cue in cues {
            if cue.kindType == "midi", cue.raw["kind"]?["patch"]?.stringValue == patch.raw { return cue }
            if let hit = firstCue(in: cue.children, on: patch) { return hit }
        }
        return nil
    }

    @objc private func deviceChosen(_ sender: NSPopUpButton) {
        guard !locked, let id = patchID(sender), let row = rows.first(where: { $0.id == id }) else { return }
        let device = sender.selectedItem?.representedObject as? String
        guard device != row.device else { return }
        send(.setMidiPatch(id, "device", device.map(JSONValue.string) ?? .null))
    }

    /// The name is taken when the typing ends (Return, Tab or a click elsewhere); Escape puts it back.
    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? NSTextField else { return }
        if let id = patchID(field), nameFields.contains(where: { $0 === field }) {
            guard !locked, let row = rows.first(where: { $0.id == id }) else { return render(force: true) }
            let name = field.stringValue.trimmingCharacters(in: .whitespaces)
            if name != row.name { send(.setMidiPatch(id, "name", .string(name))) }
            return
        }
        controlFieldEnded(field)
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.cancelOperation(_:)) else { return false }
        // The typing is dropped first, so leaving the box stores nothing.
        _ = control.endTyping(by: selector)
        if let id = patchID(control), let row = rows.first(where: { $0.id == id }) {
            (control as? NSTextField)?.stringValue = row.name
        } else {
            renderControls(force: true)
        }
        return true
    }

    // MARK: Moving rows

    /// The row a grip let go at `point` (window coordinates) lands before: 0 to the row count.
    private func insertionIndex(at point: NSPoint) -> Int {
        for (r, field) in nameFields.enumerated() {
            if point.y > field.convert(NSPoint(x: 0, y: field.bounds.midY), to: nil).y { return r }
        }
        return nameFields.count
    }

    /// A line between the rows where the dragged one would land.
    private func dragged(_ grip: MidiPatchGrip, to point: NSPoint) {
        guard !locked, let holder = grid.superview, let last = nameFields.last else { return }
        let index = insertionIndex(at: point)
        let field = index < nameFields.count ? nameFields[index] : last
        let rect = field.convert(field.bounds, to: holder)
        let y =
            index < nameFields.count
            ? (holder.isFlipped ? rect.minY - 3 : rect.maxY + 3)
            : (holder.isFlipped ? rect.maxY + 3 : rect.minY - 3)
        insertionLine.frame = NSRect(x: grid.frame.minX, y: y - 1, width: grid.frame.width, height: 2)
        insertionLine.isHidden = false
    }

    private func dropped(_ grip: MidiPatchGrip, at point: NSPoint, copy: Bool) {
        insertionLine.isHidden = true
        guard !locked else { return }
        move(grip.id, to: insertionIndex(at: point), copy: copy)
    }

    /// Puts patch `id` before row `index` (the row count: last), or a copy of it there with a distinct name.
    func move(_ id: ModelID, to index: Int, copy: Bool) {
        let rows = rows
        guard let from = rows.firstIndex(where: { $0.id == id }) else { return }
        if copy {
            let row = rows[from]
            let name = Self.distinct(String(format: loc("settings.midi.copyName"), row.name), among: rows.map(\.name))
            send(.addMidiPatch(Self.patchJSON(name: name, device: row.device), index: index))
            return
        }
        // The index among the patches once it is taken out.
        let to = index > from ? index - 1 : index
        guard to != from else { return }
        send(.moveMidiPatch(id, to: to))
    }

    // MARK: Controls, MIDI

    /// What the page shows and edits from: the last controls sent while the engine has not answered yet, so a
    /// second edit made before the first is in the model builds on it instead of undoing it.
    var controls: MidiControlsSpec { sentControls ?? MidiControlsSpec(json: store.model?.settings["midi_controls"]) }
    private var sentControls: MidiControlsSpec?
    private var controlsSends = 0

    private func buildControls() {
        let intro = Self.small(loc("settings.midiControls.intro"))
        channelPopup.addItem(withTitle: loc("settings.midiControls.anyChannel"))
        for n in 1...16 { channelPopup.addItem(withTitle: String(format: loc("settings.midiControls.channelN"), n)) }
        channelPopup.target = self
        channelPopup.action = #selector(channelChosen)
        channelPopup.setAX("\(Self.id)-channel", label: loc("settings.midiControls.channel"))
        let channelRow = NSStackView(views: [
            NSTextField(labelWithString: loc("settings.midiControls.channel")), channelPopup,
            Self.small(loc("settings.midiControls.channelNote")),
        ])
        channelRow.spacing = 8
        channelRow.alignment = .firstBaseline
        mscCheck.title = loc("settings.midiControls.msc")
        mscCheck.target = self
        mscCheck.action = #selector(checkClicked(_:))
        mscCheck.setAX("\(Self.id)-msc", label: loc("settings.midiControls.msc"))
        mscDeviceField.delegate = self
        mscDeviceField.alignment = .center
        mscDeviceField.widthAnchor.constraint(equalToConstant: 44).isActive = true
        mscDeviceField.setAX("\(Self.id)-msc-device", label: loc("settings.midiControls.mscDevice"))
        let mscRow = NSStackView(views: [
            mscCheck, NSTextField(labelWithString: loc("settings.midiControls.mscDevice")), mscDeviceField,
            Self.small(loc("settings.midiControls.mscNote")),
        ])
        mscRow.spacing = 8
        mscRow.alignment = .firstBaseline
        musicalCheck.title = loc("settings.midiControls.musical")
        musicalCheck.target = self
        musicalCheck.action = #selector(checkClicked(_:))
        musicalCheck.setAX("\(Self.id)-musical", label: loc("settings.midiControls.musical"))

        let rows = NSGridView()
        rows.rowSpacing = 4
        rows.columnSpacing = 6
        rows.addRow(with: [
            NSGridCell.emptyContentView, Self.header("settings.midiControls.col.message"),
            Self.header("settings.midiControls.col.byte1"), Self.header("settings.midiControls.col.byte2"),
            NSGridCell.emptyContentView, NSGridCell.emptyContentView, NSGridCell.emptyContentView,
        ])
        for action in OscControlAction.allCases { rows.addRow(with: controlRow(action)) }
        let selected = OscControlAction.allCases.filter { !$0.isWorkspaceWide }
        let wide = OscControlAction.allCases.filter(\.isWorkspaceWide)
        for (actions, key) in [
            (selected, "settings.oscControls.note.selected"), (wide, "settings.oscControls.note.all"),
        ] {
            guard let first = OscControlAction.allCases.firstIndex(of: actions[0]) else { continue }
            let at = first + 1
            let range = NSRange(location: at, length: actions.count)
            let line = NSBox()
            line.boxType = .separator
            let note = Self.small(loc(key))
            note.font = .systemFont(ofSize: 10)
            note.widthAnchor.constraint(equalToConstant: 96).isActive = true
            rows.cell(atColumnIndex: 5, rowIndex: at).contentView = line
            rows.cell(atColumnIndex: 6, rowIndex: at).contentView = note
            rows.mergeCells(inHorizontalRange: NSRange(location: 5, length: 1), verticalRange: range)
            rows.mergeCells(inHorizontalRange: NSRange(location: 6, length: 1), verticalRange: range)
            // The grid lines its rows up by their text, which overrides a cell's place in the merged rows:
            // the line had only its own few points of height.
            for column in [5, 6] { rows.cell(atColumnIndex: column, rowIndex: at).rowAlignment = .none }
            rows.cell(atColumnIndex: 5, rowIndex: at).yPlacement = .fill
            rows.cell(atColumnIndex: 6, rowIndex: at).yPlacement = .top
        }
        rows.column(at: 0).xPlacement = .trailing
        rows.column(at: 5).width = 1
        rows.rowAlignment = .firstBaseline
        for v in [intro, channelRow, mscRow, musicalCheck, rows] as [NSView] { view.addArrangedSubview(v) }
        intro.widthAnchor.constraint(equalTo: view.widthAnchor).isActive = true
        view.setCustomSpacing(16, after: musicalCheck)
    }

    private static func header(_ key: String) -> NSTextField {
        let l = NSTextField(labelWithString: loc(key))
        l.font = .systemFont(ofSize: 11, weight: .semibold)
        l.textColor = .secondaryLabelColor
        return l
    }

    private func controlRow(_ action: OscControlAction) -> [NSView] {
        let title = loc(action.titleKey)
        let name = NSTextField(labelWithString: title)
        name.alignment = .right
        name.lineBreakMode = .byTruncatingTail
        name.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let popup = NSPopUpButton(frame: .zero, pullsDown: false)
        popup.addItem(withTitle: loc("settings.midiControls.none"))
        for c in Self.controlCommands { popup.addItem(withTitle: loc(c.titleKey)) }
        popup.target = self
        popup.action = #selector(commandChosen(_:))
        popup.identifier = NSUserInterfaceItemIdentifier(action.rawValue)
        popup.setAX(
            "\(Self.id)-command-\(action.rawValue)", label: "\(title), \(loc("settings.midiControls.col.message"))")
        popup.controlSize = .small
        popup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        popup.widthAnchor.constraint(equalToConstant: 128).isActive = true
        commandPopups[action] = popup
        func field(_ which: Int) -> NSTextField {
            let f = NSTextField()
            f.delegate = self
            f.alignment = .center
            f.controlSize = .small
            f.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            f.identifier = NSUserInterfaceItemIdentifier("\(action.rawValue)/\(which)")
            f.widthAnchor.constraint(equalToConstant: 46).isActive = true
            f.setAX(
                "\(Self.id)-byte\(which)-\(action.rawValue)",
                label: "\(title), \(loc("settings.midiControls.col.byte\(which)"))")
            return f
        }
        byte1Fields[action] = field(1)
        byte2Fields[action] = field(2)
        let capture = NSButton(
            title: loc("settings.oscControls.capture"), target: self, action: #selector(captureClicked(_:)))
        capture.bezelStyle = .roundRect
        capture.controlSize = .small
        capture.font = .systemFont(ofSize: 11)
        capture.setButtonType(.pushOnPushOff)
        capture.identifier = NSUserInterfaceItemIdentifier(action.rawValue)
        capture.setAX(
            "\(Self.id)-capture-\(action.rawValue)",
            label: String(format: loc("settings.oscControls.captureFor"), title))
        capture.setContentHuggingPriority(.required, for: .horizontal)
        capture.setContentCompressionResistancePriority(.required, for: .horizontal)
        capture.holdWidth(for: [loc("settings.oscControls.capture"), loc("settings.oscControls.waiting")])
        captureButtons[action] = capture
        return [
            name, popup, byte1Fields[action] ?? NSView(), byte2Fields[action] ?? NSView(), capture,
            NSGridCell.emptyContentView, NSGridCell.emptyContentView,
        ]
    }

    private func renderControls(force: Bool = false) {
        let spec = controls
        if store.showMode, captureAction != nil { captureAction = nil }
        let editable = !locked
        channelPopup.selectItem(at: spec.channel ?? 0)
        mscCheck.state = spec.msc ? .on : .off
        musicalCheck.state = spec.musical ? .on : .off
        if force || mscDeviceField.currentEditor() == nil { mscDeviceField.stringValue = String(spec.mscDeviceID) }
        for c in [channelPopup, mscCheck, musicalCheck, mscDeviceField] as [NSControl] { c.enable(editable) }
        for action in OscControlAction.allCases {
            let row = spec.controls[action]
            let waiting = captureAction == action
            if let popup = commandPopups[action] {
                popup.selectItem(
                    at: row.flatMap { r in Self.controlCommands.firstIndex(of: r.command) }.map { $0 + 1 } ?? 0)
                popup.isEnabled = editable
            }
            for (which, field) in [(1, byte1Fields[action]), (2, byte2Fields[action])] {
                guard let field else { continue }
                let uses = row.map { which == 1 || $0.command.byte2Key != nil } ?? false
                let text: String
                if waiting {
                    text = loc("midi.capture.waiting")
                } else if let row, uses {
                    text = (which == 1 ? row.byte1 : row.byte2).text
                } else {
                    text = ""
                }
                if force || field.currentEditor() == nil, field.stringValue != text { field.stringValue = text }
                field.enable(editable && uses && !waiting)
            }
            if let button = captureButtons[action] {
                button.state = waiting ? .on : .off
                button.title = loc(waiting ? "settings.oscControls.waiting" : "settings.oscControls.capture")
                button.isEnabled = editable && !store.isRemote
            }
        }
    }

    private func setControls(_ change: (inout MidiControlsSpec) -> Void) {
        guard !locked else { return render() }
        let old = controls
        var new = old
        change(&new)
        guard new != old else { return render() }
        sentControls = new
        controlsSends += 1
        let mine = controlsSends
        let previous = pending
        pending = Task { [weak self] in
            await previous?.value
            guard let self else { return }
            let ok = await self.sendCommand(.setMidiControls(new))
            // The answer follows the model change; a failure shows the model again.
            if !ok || mine == self.controlsSends {
                self.sentControls = nil
                self.renderControls(force: !ok)
            }
        }
        renderControls()
    }

    @objc private func channelChosen() {
        let i = channelPopup.indexOfSelectedItem
        setControls { $0.channel = i <= 0 ? nil : i }
    }

    @objc private func checkClicked(_ sender: NSButton) {
        let on = sender.state == .on
        setControls { spec in
            if sender === self.mscCheck { spec.msc = on } else { spec.musical = on }
        }
    }

    @objc private func commandChosen(_ sender: NSPopUpButton) {
        guard let raw = sender.identifier?.rawValue, let action = OscControlAction(rawValue: raw) else { return }
        let i = sender.indexOfSelectedItem
        setControls { spec in
            guard i > 0, Self.controlCommands.indices.contains(i - 1) else {
                spec.controls[action] = nil
                return
            }
            let command = Self.controlCommands[i - 1]
            var row = spec.controls[action] ?? MidiControlSpec(command: command, byte1: .value(0), byte2: .any)
            row.command = command
            spec.controls[action] = row
        }
    }

    private func controlFieldEnded(_ field: NSTextField) {
        if field === mscDeviceField {
            guard let n = MidiNumberField.value(field.stringValue, in: 0...126) else {
                refuse(loc("settings.midiControls.badDevice"))
                return renderControls(force: true)
            }
            return setControls { $0.mscDeviceID = n }
        }
        guard let raw = field.identifier?.rawValue, let slash = raw.firstIndex(of: "/"),
            let action = OscControlAction(rawValue: String(raw[..<slash]))
        else { return }
        let which = raw[raw.index(after: slash)...]
        guard let match = MidiByteMatch(typed: field.stringValue) else {
            refuse(loc("midi.byte.refused"))
            return renderControls(force: true)
        }
        setControls { spec in
            guard var row = spec.controls[action] else { return }
            if which == "1" { row.byte1 = match } else { row.byte2 = match }
            spec.controls[action] = row
        }
    }

    // MARK: Capture

    @objc private func captureClicked(_ sender: NSButton) {
        guard let raw = sender.identifier?.rawValue, let action = OscControlAction(rawValue: raw) else { return }
        if sender.state == .on { beginCapture(action) } else { endCapture() }
    }

    /// The next MIDI voice message is `action`'s: one row waits at a time.
    func beginCapture(_ action: OscControlAction) {
        guard !locked else { return render() }
        view.window?.makeFirstResponder(nil)
        captureAction = action
        renderControls()
        askCapture(true)
    }

    /// Ends the wait, if a row waits (its button again, the page or window closed): nothing changes.
    func endCapture() {
        guard captureAction != nil else { return }
        captureAction = nil
        renderControls()
        askCapture(false)
    }

    private func captured(_ message: MidiVoiceMessage) {
        guard let action = captureAction else { return }
        // The controls listen on the workspace's channel only: a message on another could never run the
        // row, so the row keeps waiting and the page says why.
        if let channel = controls.channel, Int(message.channel) != channel {
            messageLabel.stringValue = String(
                format: loc("settings.midiControls.captureOtherChannel"), Int(message.channel), channel)
            askCapture(true)
            return
        }
        captureAction = nil
        guard let command = MidiCommand(rawValue: message.command), Self.controlCommands.contains(command) else {
            messageLabel.stringValue = loc("settings.midiControls.captureUnusable")
            return renderControls()
        }
        setControls { spec in
            spec.controls[action] = MidiControlSpec(
                command: command, byte1: .value(Int(message.data1)),
                byte2: command.byte2Key == nil ? .any : .value(Int(message.data2)))
        }
        renderControls()
    }

    private func askCapture(_ on: Bool) {
        let previous = captureRequest
        captureRequest = Task { [weak self, store] in
            await previous?.value
            guard case .failure(let e) = await store.setMidiCapture(on), on else { return }
            self?.captureAction = nil
            self?.messageLabel.stringValue = e.detailText
            self?.renderControls()
        }
    }
}

/// One MIDI patch as the MIDI Outputs page lists it.
struct MidiPatchRow: Equatable {
    var id: ModelID
    var name: String
    /// The output device it sends to, by name; nil: none.
    var device: String?
}

/// A MIDI patch row's handle: dragged inside the window it moves the row (with Option held as it is let go, a
/// copy goes there instead).
@MainActor
final class MidiPatchGrip: NSView {
    let id: ModelID
    var isEnabled = true {
        didSet { needsDisplay = true }
    }
    var onDrag: ((MidiPatchGrip, NSPoint) -> Void)?
    var onDrop: ((MidiPatchGrip, NSPoint, Bool) -> Void)?
    private var pressed = false
    private var moved = false

    init(id: ModelID) {
        self.id = id
        super.init(frame: NSRect(x: 0, y: 0, width: WorkspaceSettingsWindowController.gripWidth, height: 18))
        translatesAutoresizingMaskIntoConstraints = false
        widthAnchor.constraint(equalToConstant: WorkspaceSettingsWindowController.gripWidth).isActive = true
        heightAnchor.constraint(equalToConstant: 18).isActive = true
        setAccessibilityRole(.handle)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var acceptsFirstResponder: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func draw(_ dirty: NSRect) {
        guard
            let image = NSImage(systemSymbolName: "line.3.horizontal", accessibilityDescription: nil)?
                .withSymbolConfiguration(.init(pointSize: 10, weight: .regular))
        else { return }
        let side = min(bounds.width, 12)
        let rect = NSRect(x: (bounds.width - side) / 2, y: (bounds.height - side) / 2, width: side, height: side)
        let tinted = NSImage(size: rect.size, flipped: false) { r in
            image.draw(in: r)
            (self.isEnabled ? NSColor.secondaryLabelColor : NSColor.tertiaryLabelColor).set()
            r.fill(using: .sourceAtop)
            return true
        }
        tinted.draw(in: rect)
    }

    override func resetCursorRects() { addCursorRect(bounds, cursor: .openHand) }

    override func mouseDown(with event: NSEvent) {
        pressed = isEnabled
        moved = false
    }

    override func mouseDragged(with event: NSEvent) {
        guard pressed else { return }
        moved = true
        onDrag?(self, event.locationInWindow)
    }

    override func mouseUp(with event: NSEvent) {
        guard pressed else { return }
        pressed = false
        if moved { onDrop?(self, event.locationInWindow, event.modifierFlags.contains(.option)) }
        moved = false
    }
}
