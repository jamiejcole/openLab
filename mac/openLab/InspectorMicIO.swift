// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The device an audio input patch reads (CT-02, docs/file-format.md §4.11): none, the system's
/// input, or a device by name. Shared by the Mic cue's I/O tab and the Audio Inputs page.
enum InputPatchDevice: Equatable {
    case none, system
    case named(String)

    init(_ json: JSONValue?) {
        switch json?["type"]?.stringValue {
        case "system": self = .system
        case "named": self = .named(json?["name"]?.stringValue ?? "")
        default: self = .none
        }
    }

    var json: JSONValue {
        switch self {
        case .none: return .object(["type": .string("none")])
        case .system: return .object(["type": .string("system")])
        case .named(let name): return .object(["type": .string("named"), "name": .string(name)])
        }
    }

    /// The device of this Mac it reads now: the listed device of that name, or the system's input; nil
    /// for none, one not listed, or before the engine has listed its inputs.
    func listed(in devices: [InputDeviceEntry]?) -> InputDeviceEntry? {
        switch self {
        case .none: return nil
        case .system: return devices?.first { $0.isDefault }
        case .named(let name): return devices?.first { $0.name == name }
        }
    }

    /// A named device this Mac does not list now (only once the engine has listed its inputs).
    func isMissing(in devices: [InputDeviceEntry]?) -> Bool {
        guard case .named = self, let devices else { return false }
        return listed(in: devices) == nil
    }

    /// The device as a pop-up item or a patch's line names it: the system's input with the device it
    /// is now, and a named device that is not here marked so.
    func title(devices: [InputDeviceEntry]?) -> String {
        switch self {
        case .none: return loc("inputs.device.none")
        case .system:
            guard let devices else { return loc("inputs.device.system") }
            let now = devices.first { $0.isDefault }?.name ?? loc("inputs.device.systemNone")
            return String(format: loc("inputs.device.systemNow"), now)
        case .named(let name):
            return isMissing(in: devices) ? String(format: loc("inputs.device.notConnected"), name) : name
        }
    }

    /// The devices a new patch can be made on: the system's input, then each listed device that
    /// has inputs (one with none is never offered).
    static func offered(_ devices: [InputDeviceEntry]?) -> [InputPatchDevice] {
        [.system] + (devices ?? []).filter { $0.channels > 0 }.map { .named($0.name) }
    }

    /// A new patch's name: its device's, made distinct from the patches' names.
    func newPatchName(among names: [String]) -> String {
        let base: String
        switch self {
        case .none: base = String(format: loc("inputs.newName"), names.count + 1)
        case .system: base = loc("inputs.device.system")
        case .named(let name): base = name
        }
        return MidiSettingsPane.distinct(base, among: names)
    }

    /// A whole new input patch on this device.
    func newPatchJSON(among names: [String]) -> (ModelID, JSONValue) {
        let id = ModelID(UUID().uuidString.lowercased())
        return (
            id, .object(["id": .string(id.raw), "name": .string(newPatchName(among: names)), "device": json])
        )
    }
}

/// The Mic cue's rows of the I/O tab (QLab 5 manual pp. 186-187, UI map `inspector.mic.i-o`): the
/// audio input patch with an Edit button, then how many channels it takes and the input it starts
/// at, with the inputs its device has. The output patch rows under the rule are the Audio cue's.
@MainActor
final class MicIOControls {
    /// What an item of the input pop-up's menu stands for.
    enum Choice: Equatable {
        case patch(ModelID)
        case none
        case separator
        /// Opens the workspace settings on Audio Inputs; the cue's patch stays.
        case settings
        /// The submenu of devices a new patch can be made on.
        case newPatch
        /// The patch the cue names that the workspace no longer has: chosen, sends nothing.
        case gone
    }

    let inputPopup = NSPopUpButton()
    let editButton = NSButton(title: loc("inspector.io.editPatch"), target: nil, action: nil)
    let channelsPopup = NSPopUpButton()
    let fromLabel = NSTextField(labelWithString: loc("inspector.io.mic.from"))
    let firstPopup = NSPopUpButton()
    /// After the first input: how many inputs the patch's device has, or that it is not here.
    let deviceLabel = NSTextField(labelWithString: "")
    /// Under the channels while the cue is broken: why, in the words its row's tooltip has.
    let problemLabel = NSTextField(wrappingLabelWithString: "")
    /// The grid rows (hidden for every other kind).
    var rows: [NSGridRow] = []
    /// Item i of the input pop-up's menu is `choices[i]`.
    var choices: [Choice] = []
    var menuKey: [String] = []
    /// The value each item of the channel and first-input pop-ups stands for.
    var channelValues: [Int] = []
    var firstValues: [Int] = []

    init() {
        inputPopup.setAX("inspector-mic-input", label: loc("inspector.io.mic.input"))
        VideoIOControls.makeSmall(inputPopup)
        inputPopup.widthAnchor.constraint(greaterThanOrEqualToConstant: 200).isActive = true
        inputPopup.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        inputPopup.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        (inputPopup.cell as? NSPopUpButtonCell)?.lineBreakMode = .byTruncatingMiddle
        editButton.setAX("inspector-mic-edit-input", label: loc("inspector.io.mic.editInput"))
        editButton.toolTip = loc("inspector.io.mic.editInput")
        VideoIOControls.makeSmall(editButton)
        editButton.setContentHuggingPriority(.required, for: .horizontal)
        editButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        channelsPopup.setAX("inspector-mic-channels", label: loc("inspector.io.mic.channels"))
        firstPopup.setAX("inspector-mic-first-channel", label: loc("inspector.io.mic.from"))
        for p in [channelsPopup, firstPopup] {
            VideoIOControls.makeSmall(p)
            p.setContentHuggingPriority(.required, for: .horizontal)
            p.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
        for l in [fromLabel, deviceLabel] {
            l.font = VideoIOControls.valueFont
            l.textColor = .secondaryLabelColor
        }
        fromLabel.setContentHuggingPriority(.required, for: .horizontal)
        fromLabel.setContentCompressionResistancePriority(.required, for: .horizontal)
        deviceLabel.setAX("inspector-mic-input-format", label: loc("inspector.io.mic.channels"))
        deviceLabel.lineBreakMode = .byTruncatingTail
        deviceLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        deviceLabel.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        problemLabel.setAX("inspector-mic-problem")
        problemLabel.font = VideoIOControls.valueFont
        problemLabel.textColor = .systemOrange
        problemLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        problemLabel.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
    }

    /// The channel counts a cue can take from a device with `inputs` inputs (unknown: as many as a
    /// Mic cue takes), with the cue's own count kept when it is more (its problem says why).
    nonisolated static func channelCounts(deviceInputs inputs: Int?, current: Int) -> [Int] {
        let most = min(LevelSet.maxMicChannels, max(inputs ?? LevelSet.maxMicChannels, 1))
        var values = Array(1...most)
        if current > most, current <= LevelSet.maxMicChannels { values.append(current) }
        return values
    }

    /// The inputs `channels` channels can start at on a device with `inputs` inputs: only those that
    /// leave room for them all (unknown: any input a cue can start at), the cue's own kept.
    nonisolated static func firstInputs(deviceInputs inputs: Int?, channels: Int, current: Int) -> [Int] {
        let most = inputs.map { max($0 - max(channels, 1) + 1, 1) } ?? LevelSet.maxInputChannel
        var values = Array(1...min(most, LevelSet.maxInputChannel))
        if current > values.count, current <= LevelSet.maxInputChannel { values.append(current) }
        return values
    }
}

extension InspectorViewController {
    /// The Mic cue's rows, added to the I/O tab's grid by `ioTab`.
    func micRows(label: (String) -> NSTextField, line: ([NSView]) -> NSStackView) -> [[NSView]] {
        let m = micIO
        m.inputPopup.target = self
        m.inputPopup.action = #selector(micInputChosen)
        m.editButton.target = self
        m.editButton.action = #selector(editInputClicked)
        m.channelsPopup.target = self
        m.channelsPopup.action = #selector(micChannelsChosen)
        m.firstPopup.target = self
        m.firstPopup.action = #selector(micFirstChosen)
        let inputLine = line([m.inputPopup, m.editButton])
        inputLine.distribution = .fill
        return [
            [label("inspector.io.mic.input"), inputLine],
            [label("inspector.io.mic.channels"), line([m.channelsPopup, m.fromLabel, m.firstPopup, m.deviceLabel])],
            [NSView(), m.problemLabel],
        ]
    }

    /// The input patch the cue reads, the patch object when the workspace has it.
    private func micPatch(_ cue: Cue, model: WorkspaceModel) -> (id: String?, patch: ModelObject?) {
        let id = cue.raw["kind"]?["input_patch"]?.stringValue
        return (id, id.flatMap { raw in model.inputPatches.first { $0.id.raw == raw } })
    }

    /// The inputs the device of `patch` has on this Mac now; nil while not known (no device, not
    /// listed, or the engine has not listed its inputs).
    func deviceInputs(of patch: ModelObject?) -> Int? {
        guard let patch else { return nil }
        return InputPatchDevice(patch.raw["device"]).listed(in: store.inputDevices?.devices).map(\.channels)
    }

    /// Draws the Mic cue's input rows. The list of inputs is asked for once when none is held: the
    /// engine sends changes by itself after that.
    func renderMicIO(_ cue: Cue, model: WorkspaceModel) {
        if store.inputDevices == nil, !askedInputDevices {
            askedInputDevices = true
            Task { [store] in await store.refreshInputDevices() }
        }
        let m = micIO
        let devices = store.inputDevices?.devices
        let (current, patch) = micPatch(cue, model: model)
        fillInputMenu(model: model, gone: current != nil && patch == nil)
        let chosen =
            m.choices.firstIndex { choice in
                switch choice {
                case .patch(let id): return id.raw == current
                case .none: return current == nil
                case .gone: return current != nil && patch == nil
                case .separator, .settings, .newPatch: return false
                }
            } ?? -1
        if m.inputPopup.indexOfSelectedItem != chosen { m.inputPopup.selectItem(at: chosen) }
        m.inputPopup.isEnabled = !isLocked
        // Opening the settings edits nothing: a locked cue's patch can be looked at.
        m.editButton.isEnabled = true
        let kind = cue.raw["kind"]
        let channels = Int(kind?["channels"]?.doubleValue ?? 1)
        let first = Int(kind?["first_channel"]?.doubleValue ?? 1)
        let inputs = deviceInputs(of: patch)
        m.channelValues = MicIOControls.channelCounts(deviceInputs: inputs, current: channels)
        m.firstValues = MicIOControls.firstInputs(deviceInputs: inputs, channels: channels, current: first)
        Self.fill(m.channelsPopup, m.channelValues, chosen: channels)
        Self.fill(m.firstPopup, m.firstValues, chosen: first)
        m.channelsPopup.isEnabled = !isLocked
        m.firstPopup.isEnabled = !isLocked
        let device = patch.map { InputPatchDevice($0.raw["device"]) }
        m.deviceLabel.textColor = .secondaryLabelColor
        if let inputs {
            m.deviceLabel.stringValue =
                inputs == 1 ? loc("inspector.io.mic.ofOne") : String(format: loc("inspector.io.mic.ofMany"), inputs)
        } else if let device, device.isMissing(in: devices) {
            m.deviceLabel.stringValue = loc("inspector.io.outputFormatNotConnected")
        } else {
            m.deviceLabel.stringValue = ""
        }
        let problem = (store.problems[cue.id] ?? []).first { !$0.letsPlay }
        m.problemLabel.stringValue =
            problem.map {
                ProblemText.problem($0, label: WarningRows.labeler(model, find: store.targetByID), kind: "mic")
            } ?? ""
        m.rows.last?.isHidden = problem == nil
    }

    private static func fill(_ popup: NSPopUpButton, _ values: [Int], chosen: Int) {
        let titles = values.map(String.init)
        if popup.itemTitles != titles {
            popup.removeAllItems()
            popup.addItems(withTitles: titles)
        }
        let i = values.firstIndex(of: chosen) ?? -1
        if popup.indexOfSelectedItem != i { popup.selectItem(at: i) }
    }

    /// The input pop-up's menu (UI map `inspector.mic.i-o`; QLab 5 manual p. 186): each input patch
    /// with the device it reads, then none, an item opening the Audio Inputs settings, and a submenu
    /// that makes a new patch on a device of this Mac and puts the cue on it; a last item for a patch
    /// that is gone. Rebuilt only when its titles change.
    private func fillInputMenu(model: WorkspaceModel, gone: Bool) {
        let m = micIO
        let devices = store.inputDevices?.devices
        var choices: [MicIOControls.Choice] = []
        var titles: [String] = []
        for patch in model.inputPatches {
            let name = patch.raw["name"]?.stringValue ?? ""
            let device = InputPatchDevice(patch.raw["device"]).title(devices: devices)
            choices.append(.patch(patch.id))
            titles.append(
                String(
                    format: loc("inspector.io.mic.patchItem"),
                    name.isEmpty ? loc("settings.audio.untitledPatch") : name,
                    device))
        }
        if !choices.isEmpty {
            choices.append(.separator)
            titles.append("-")
        }
        choices += [.none, .separator, .settings, .newPatch]
        titles += [
            loc("inspector.io.patchNone"), "-", loc("inspector.io.mic.settings"), loc("inspector.io.mic.newPatch"),
        ]
        if gone {
            choices += [.separator, .gone]
            titles += ["-", loc("inspector.io.mic.patchGone")]
        }
        let offered = InputPatchDevice.offered(devices)
        let key = titles + ["\u{0}"] + offered.map { $0.title(devices: devices) }
        guard key != m.menuKey else { return }
        m.menuKey = key
        m.choices = choices
        let menu = NSMenu()
        menu.autoenablesItems = false
        for (choice, title) in zip(choices, titles) {
            if choice == .separator {
                menu.addItem(.separator())
                continue
            }
            let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
            if choice == .newPatch {
                let sub = NSMenu()
                sub.autoenablesItems = false
                for (n, device) in offered.enumerated() {
                    let on = NSMenuItem(
                        title: device.title(devices: devices), action: #selector(newInputPatchChosen(_:)),
                        keyEquivalent: "")
                    on.target = self
                    on.tag = n
                    sub.addItem(on)
                }
                item.submenu = sub
            }
            menu.addItem(item)
        }
        m.inputPopup.menu = menu
    }

    @objc func micInputChosen() {
        let i = micIO.inputPopup.indexOfSelectedItem
        let choices = micIO.choices
        guard choices.indices.contains(i) else { return render() }
        let patch: ModelID?
        switch choices[i] {
        case .patch(let id): patch = id
        case .none: patch = nil
        case .settings:
            render()
            onOpenInputSettings?()
            return
        case .separator, .newPatch, .gone: return render()
        }
        sendEach(key: "inputPatch") { cue in
            guard cue.kindType == "mic", cue.raw["kind"]?["input_patch"]?.stringValue != patch?.raw else { return nil }
            return .setProperty(cue.id, .kindFields(["input_patch": patch.map { .string($0.raw) } ?? .null]))
        }
    }

    /// A device chosen in the input pop-up's submenu: a new patch on it, the shown Mic cues put on it,
    /// one undo step.
    @objc func newInputPatchChosen(_ sender: NSMenuItem) {
        guard !isLocked, let model = store.model else { return }
        let offered = InputPatchDevice.offered(store.inputDevices?.devices)
        guard offered.indices.contains(sender.tag) else { return }
        let names = model.inputPatches.map { $0.raw["name"]?.stringValue ?? "" }
        let (id, patch) = offered[sender.tag].newPatchJSON(among: names)
        let cues = editCues.filter { $0.kindType == "mic" }
        guard let first = cues.first,
            let command = Command.transaction(
                [.addInputPatch(patch, index: model.inputPatches.count)]
                    + cues.map { .setProperty($0.id, .kindFields(["input_patch": .string(id.raw)])) })
        else { return }
        messageLabel.stringValue = ""
        send(command, cue: first.id, key: "inputPatch", revert: [], coalesce: nil)
    }

    /// A channel count chosen. A first input that would leave too few inputs after it moves down so
    /// they all fit, and each channel added is routed to the output of its number, as the cue's
    /// first channel is when it is made, so it is heard.
    @objc func micChannelsChosen() {
        let i = micIO.channelsPopup.indexOfSelectedItem
        guard micIO.channelValues.indices.contains(i), let model = store.model else { return render() }
        let channels = micIO.channelValues[i]
        sendEach(key: "micChannels") { cue in
            guard cue.kindType == "mic", let kind = cue.raw["kind"] else { return nil }
            let had = Int(kind["channels"]?.doubleValue ?? 1)
            guard had != channels else { return nil }
            var fields: [String: JSONValue] = ["channels": .int(Int64(channels))]
            let first = Int(kind["first_channel"]?.doubleValue ?? 1)
            if let inputs = deviceInputs(of: micPatch(cue, model: model).patch), first + channels - 1 > inputs {
                fields["first_channel"] = .int(Int64(max(inputs - channels + 1, 1)))
            }
            if channels > had, let levels = Self.routed(kind["levels"], inputs: had..<channels, cue: cue, model: model)
            {
                fields["levels"] = levels
            }
            return .setProperty(cue.id, .kindFields(fields))
        }
    }

    /// `levels` with each of `inputs` that has no route yet routed at 0 dB to the cue output of its
    /// number, when the cue's patch has that output; nil when nothing is added.
    static func routed(_ levels: JSONValue?, inputs: Range<Int>, cue: Cue, model: WorkspaceModel) -> JSONValue? {
        guard var levels, var crosspoints = levels["crosspoints"]?.arrayValue else { return nil }
        let outputs =
            model.patches.first { $0.id.raw == cue.raw["kind"]?["patch"]?.stringValue }?.raw["outputs"]?.arrayValue?
            .count ?? 0
        let taken = Set(crosspoints.compactMap { $0["input"]?.doubleValue.map(Int.init) })
        var added = false
        for n in inputs where n < outputs && !taken.contains(n) {
            crosspoints.append(
                .object(["input": .int(Int64(n)), "output": .int(Int64(n)), "db": .double(0), "mute": .bool(false)]))
            added = true
        }
        guard added else { return nil }
        levels.set("crosspoints", .array(crosspoints))
        return levels
    }

    @objc func micFirstChosen() {
        let i = micIO.firstPopup.indexOfSelectedItem
        guard micIO.firstValues.indices.contains(i) else { return render() }
        let first = micIO.firstValues[i]
        sendEach(key: "micFirst") { cue in
            guard cue.kindType == "mic", Int(cue.raw["kind"]?["first_channel"]?.doubleValue ?? 1) != first else {
                return nil
            }
            return .setProperty(cue.id, .kindFields(["first_channel": .int(Int64(first))]))
        }
    }

    /// Opens the workspace settings on Audio Inputs, where the patch's device is chosen.
    @objc func editInputClicked() { onOpenInputSettings?() }
}
