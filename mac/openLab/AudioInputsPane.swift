// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The workspace settings' Audio Inputs page (CT-02, AUD-20; QLab 5 manual pp. 105-108, UI map
/// `settings.audio.audio-inputs`): the workspace's audio input patches, one row each with its name,
/// typed in place, the input device it reads (none, the system's input, or a device of this Mac; a
/// device this Mac does not have keeps its name, marked as not connected) and a button that removes
/// it. A button over the rows adds a patch (Command-N too). Under it, whether openLab may use audio
/// inputs, with a button opening the system's microphone privacy settings when it may not.
/// Every control sends one engine command (one undo step) and the page is drawn from what the engine
/// then holds, so a refused edit shows the old state and the reason under the page.
@MainActor
final class AudioInputsPane: NSObject, NSTextFieldDelegate, SettingsPane {
    static let id = "settings-inputs"
    /// The system's privacy settings for the microphone.
    static let privacySettings = URL(
        string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
    let store: WorkspaceStore
    let view = PageStack()
    let messageLabel = NSTextField(wrappingLabelWithString: "")
    let addButton = NSButton(title: loc("settings.inputs.add"), target: nil, action: nil)
    /// Whether openLab may use audio inputs, and the button opening the privacy settings.
    let accessLabel = NSTextField(wrappingLabelWithString: "")
    let privacyButton = NSButton(title: loc("settings.inputs.privacy"), target: nil, action: nil)
    /// The privacy settings are opened through this (tests give their own).
    var openURL: (URL) -> Void = { NSWorkspace.shared.open($0) }
    private let grid = NSGridView()
    private(set) var nameFields: [NSTextField] = []
    private(set) var devicePopups: [NSPopUpButton] = []
    private(set) var removeButtons: [NSButton] = []
    /// The value each item of a row's device pop-up stands for, by row.
    private var deviceChoices: [[InputPatchDevice]] = []
    private var shownIDs: [ModelID]?
    /// The edits sent and not answered yet, one after another.
    private(set) var pending: Task<Void, Never>?
    private(set) var refusals = 0
    func answered() async { await waitForLast { pending } }
    private var subs: [AnyCancellable] = []

    init(store: WorkspaceStore) {
        self.store = store
        super.init()
        messageLabel.textColor = .systemRed
        messageLabel.font = .systemFont(ofSize: 11)
        messageLabel.setAX("\(Self.id)-message")
        view.orientation = .vertical
        view.alignment = .leading
        view.spacing = 12
        build()
        view.addArrangedSubview(messageLabel)
        subs.append(store.$model.sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.$inputDevices.map { _ in () }.sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.$showMode.removeDuplicates().sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.rightsChanged.sink { [weak self] _ in self?.renderSoon() })
    }

    /// Asks the engine for its audio inputs (later changes come by themselves).
    func refresh() async {
        await store.refreshInputDevices()
        render()
    }

    private func renderSoon() {
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { self?.render() } }
    }

    private var locked: Bool { store.model == nil || store.showMode || store.editRefusal != nil }

    private func send(_ command: Command) {
        let previous = pending
        pending = Task { [weak self] in
            await previous?.value
            guard let self else { return }
            switch await self.store.send(command: command) {
            case .success: self.messageLabel.stringValue = ""
            case .failure(let e):
                self.refusals += 1
                self.messageLabel.stringValue = e.detailText
                self.shownIDs = nil
                self.render()
            }
        }
    }

    private func build() {
        addButton.bezelStyle = .rounded
        addButton.target = self
        addButton.action = #selector(addClicked)
        addButton.setAX("\(Self.id)-add", label: loc("settings.inputs.add"))
        accessLabel.font = .systemFont(ofSize: 11)
        accessLabel.textColor = .secondaryLabelColor
        accessLabel.setAX("\(Self.id)-access")
        accessLabel.preferredMaxLayoutWidth = 360
        privacyButton.bezelStyle = .rounded
        privacyButton.target = self
        privacyButton.action = #selector(privacyClicked)
        privacyButton.setAX("\(Self.id)-privacy", label: loc("settings.inputs.privacy"))
        let top = NSStackView(views: [addButton, accessLabel, privacyButton])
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
        let titles = [loc("settings.inputs.col.name"), loc("settings.inputs.col.device"), ""].map {
            let l = NSTextField(labelWithString: $0)
            l.font = .systemFont(ofSize: 12, weight: .semibold)
            return l
        }
        grid.addRow(with: titles)
        for (c, width) in [CGFloat(180), 280, 20].enumerated() { grid.column(at: c).width = width }
        let holder = FlippedView()
        grid.translatesAutoresizingMaskIntoConstraints = false
        holder.addSubview(grid)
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
        scroll.setAX("\(Self.id)-table", label: loc("settings.page.audioInputs"))
        view.addArrangedSubview(top)
        view.addArrangedSubview(scroll)
        scroll.widthAnchor.constraint(equalTo: view.widthAnchor).isActive = true
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
    }

    var patches: [ModelObject] { store.model?.inputPatches ?? [] }

    func render() {
        addButton.isEnabled = !locked
        let patches = patches
        let devices = store.inputDevices?.devices
        switch store.inputDevices?.access {
        case .denied?:
            // Plain grey as the page's other notes; the cues' red marks and Warnings carry the fault.
            accessLabel.stringValue = loc("settings.inputs.access.denied")
        case .undetermined?:
            accessLabel.stringValue = loc("settings.inputs.access.undetermined")
        case .granted?, nil:
            accessLabel.stringValue = ""
        }
        accessLabel.isHidden = accessLabel.stringValue.isEmpty
        // Opening the system's settings changes nothing here: also in Show Mode.
        privacyButton.isHidden = store.inputDevices?.access != .denied
        if patches.map(\.id) != shownIDs || nameFields.count != patches.count { buildRows(patches) }
        shownIDs = patches.map(\.id)
        for (i, patch) in patches.enumerated() where i < nameFields.count {
            let name = patch.raw["name"]?.stringValue ?? ""
            let field = nameFields[i]
            if field.currentEditor() == nil, field.stringValue != name { field.stringValue = name }
            fillDevices(i, device: InputPatchDevice(patch.raw["device"]), devices: devices)
            for c in [field, removeButtons[i]] as [NSControl] { c.enable(!locked) }
            // Another computer's inputs are chosen there.
            devicePopups[i].enable(!locked && !store.isRemote)
        }
    }

    private func buildRows(_ patches: [ModelObject]) {
        while grid.numberOfRows > 1 {
            let last = grid.row(at: grid.numberOfRows - 1)
            for c in 0..<last.numberOfCells { last.cell(at: c).contentView?.removeFromSuperview() }
            grid.removeRow(at: grid.numberOfRows - 1)
        }
        nameFields = []
        devicePopups = []
        removeButtons = []
        deviceChoices = []
        for (i, patch) in patches.enumerated() {
            let n = i + 1
            let title = patch.raw["name"]?.stringValue ?? ""
            let name = NSTextField()
            name.isBezeled = true
            name.cell?.wraps = false
            name.cell?.isScrollable = true
            name.lineBreakMode = .byTruncatingTail
            name.cell?.usesSingleLineMode = true
            name.delegate = self
            name.stringValue = title
            name.identifier = NSUserInterfaceItemIdentifier(patch.id.raw)
            name.setAX("\(Self.id)-name-\(n)", label: "\(title), \(loc("settings.inputs.col.name"))")
            name.placeholderString = loc("settings.audio.untitledPatch")
            name.widthAnchor.constraint(equalToConstant: 180).isActive = true
            let popup = NSPopUpButton(frame: .zero, pullsDown: false)
            popup.target = self
            popup.action = #selector(deviceChosen(_:))
            popup.identifier = NSUserInterfaceItemIdentifier(patch.id.raw)
            popup.setAX("\(Self.id)-device-\(n)", label: "\(title), \(loc("settings.inputs.col.device"))")
            popup.widthAnchor.constraint(equalToConstant: 280).isActive = true
            (popup.cell as? NSPopUpButtonCell)?.lineBreakMode = .byTruncatingMiddle
            let remove = NSButton(title: "", target: self, action: #selector(removeClicked(_:)))
            remove.image = Icon.fieldClear.image(loc("settings.inputs.remove"), compact: true)
            remove.isBordered = false
            remove.imagePosition = .imageOnly
            remove.identifier = NSUserInterfaceItemIdentifier(patch.id.raw)
            remove.setAX("\(Self.id)-remove-\(n)", label: "\(loc("settings.inputs.remove")) \(title)")
            grid.addRow(with: [name, popup, remove])
            nameFields.append(name)
            devicePopups.append(popup)
            removeButtons.append(remove)
            deviceChoices.append([])
        }
    }

    /// A row's device pop-up: no device, the system's input, then this Mac's inputs, then a device the
    /// patch names that is not connected, kept by name and marked so.
    private func fillDevices(_ row: Int, device: InputPatchDevice, devices: [InputDeviceEntry]?) {
        var choices: [InputPatchDevice] = [.none, .system] + (devices ?? []).map { .named($0.name) }
        if !choices.contains(device) { choices.append(device) }
        let titles = choices.map { choice -> String in
            guard case .named(let name) = choice, let entry = devices?.first(where: { $0.name == name }) else {
                return choice.title(devices: devices)
            }
            return String(
                format: loc(entry.channels == 1 ? "settings.inputs.deviceOne" : "settings.inputs.deviceMany"), name,
                entry.channels)
        }
        let popup = devicePopups[row]
        if popup.itemTitles != titles {
            popup.removeAllItems()
            popup.addItems(withTitles: titles)
        }
        deviceChoices[row] = choices
        popup.selectItem(at: choices.firstIndex(of: device) ?? 0)
    }

    private func patchID(_ control: NSView) -> ModelID? { control.identifier.map { ModelID($0.rawValue) } }

    /// A new patch on the system's input (QLab's first patch reads it too), named distinctly.
    @objc func addClicked() {
        guard !locked else { return }
        let names = patches.map { $0.raw["name"]?.stringValue ?? "" }
        let (_, patch) = InputPatchDevice.none.newPatchJSON(among: names)
        var json = patch
        // Which input another computer reads is chosen there.
        if !store.isRemote { json.set("device", InputPatchDevice.system.json) }
        send(.addInputPatch(json, index: patches.count))
    }

    @objc func deviceChosen(_ sender: NSPopUpButton) {
        guard !locked, let id = patchID(sender), let row = patches.firstIndex(where: { $0.id == id }),
            deviceChoices.indices.contains(row), deviceChoices[row].indices.contains(sender.indexOfSelectedItem)
        else { return render() }
        let device = deviceChoices[row][sender.indexOfSelectedItem]
        guard device != InputPatchDevice(patches[row].raw["device"]) else { return }
        send(.setInputPatch(id, "device", device.json))
    }

    /// A patch a Mic cue reads is kept (the engine refuses it too), as an output patch a cue plays
    /// through is; said here in our words, naming the cue the operator has to move.
    @objc func removeClicked(_ sender: NSButton) {
        guard !locked, let id = patchID(sender), let model = store.model else { return }
        if let cue = Self.firstCue(in: model.cueLists.flatMap(\.cues), on: id) {
            let name = patches.first { $0.id == id }?.raw["name"]?.stringValue ?? ""
            let title = [cue.number, model.listName(cue)].compactMap { $0 }.filter { !$0.isEmpty }
                .joined(separator: " ")
            messageLabel.stringValue = String(
                format: loc("settings.inputs.patchInUse"),
                WorkspaceSettingsModel.middleCut(name.isEmpty ? loc("settings.audio.untitledPatch") : name),
                WorkspaceSettingsModel.middleCut(title))
            return
        }
        send(.removeInputPatch(id))
    }

    /// The first Mic cue, in list order, that reads `patch`.
    private static func firstCue(in cues: [Cue], on patch: ModelID) -> Cue? {
        for cue in cues {
            if cue.kindType == "mic", cue.raw["kind"]?["input_patch"]?.stringValue == patch.raw { return cue }
            if let hit = firstCue(in: cue.children, on: patch) { return hit }
        }
        return nil
    }

    @objc func privacyClicked() {
        if let url = Self.privacySettings { openURL(url) }
    }

    /// A name is sent when its editing ends, only when it changed.
    func controlTextDidEndEditing(_ obj: Notification) {
        guard !locked, let field = obj.object as? NSTextField, let id = patchID(field),
            let patch = patches.first(where: { $0.id == id })
        else { return }
        let name = field.stringValue.trimmingCharacters(in: .whitespaces)
        guard name != (patch.raw["name"]?.stringValue ?? "") else { return render() }
        send(.setInputPatch(id, "name", .string(name)))
    }
}
