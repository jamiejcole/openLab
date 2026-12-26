// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import Foundation

/// What is wrong with one patch on this machine (WS-07): shown in its row of the settings and in
/// the patch editor, so a silent patch is never a surprise at the show (QLab 5 manual p. 191).
enum PatchProblem: Equatable {
    case unmapped
    case deviceMissing(String)
    /// The device is connected but openLab cannot use it, and why (in the engine's words).
    case deviceUnusable(device: String, reason: String)
    /// The device is connected and its first open is under way.
    case deviceOpening(String)
    /// The patch routes to output `needed` (1-based) of a device of which openLab can use `available`.
    case channelsMissing(device: String, needed: Int, available: Int)
    case outputCountMismatch
    /// On the system output while the Mac has no output device selected.
    case systemOutputMissing
}

/// One output patch as the settings window lists it.
struct PatchRow: Equatable {
    let id: ModelID
    var name: String
    let outputCount: Int
    let mapping: PatchMapping?
    /// Where the engine resolves it now (`list_patch_mappings`); nil from an engine without it.
    let resolution: WireVariant?
}

/// The state behind the workspace settings window (AUD-07, WS-07, PB-02, PB-03) and the patch
/// editors opened from it. It reads and writes through the `WorkspaceStore` only; the windows draw
/// what it holds.
///
/// Each patch plays on the device picked for it on this machine (several at once, AUD-02). Every
/// device runs at the clock device's output count, so a device with more outputs offers only that
/// many; the clock device itself is an application preference.
@MainActor
final class WorkspaceSettingsModel: ObservableObject {
    let store: WorkspaceStore
    @Published private(set) var devices: [DeviceEntry] = []
    @Published private(set) var patches: [PatchRow] = []
    /// The last refusal or failure, in words; cleared by the next success.
    @Published var message: String?
    /// The last key typed into the key map that was not taken, and why; cleared by the next success.
    @Published var keyRefusal: KeyRefusal?
    /// The device list could not be read (engine gone): nothing here can be changed.
    @Published private(set) var loaded = false
    /// The OSC listening port and whether it is open, as the engine last said (nil: not read, or
    /// the engine has no OSC).
    @Published var oscListening: OscListening?
    /// The plain-text UDP port beside it.
    @Published var oscTextListening: OscListening?
    /// This Mac's IPv4 addresses, read when the page is shown (`localAddresses`).
    @Published var addresses: [String] = []
    /// Bytes in this workspace's backups folder, read again with the rest.
    @Published var backupsSize: Int64 = 0
    /// Where the addresses come from (a test gives its own).
    var localAddresses: () -> [String] = { LocalAddresses.ipv4() }

    /// The passcode rows the engine has, each with an identity of its own (`+Osc`).
    private(set) var oscRows = OscRows()
    private var changesSub: AnyCancellable?

    init(store: WorkspaceStore) {
        self.store = store
        oscRows.take(osc, oneStep: false)
        changesSub = store.changes.sink { [weak self] change in
            guard let self else { return }
            switch change {
            case .model(let upserts, _):
                let settings = upserts.contains { if case .settings = $0 { return true } else { return false } }
                if settings { oscRows.take(osc, oneStep: true) }
            case .reset: oscRows.take(osc, oneStep: false)
            default: break
            }
        }
    }

    // MARK: Reading

    private var rereading: Task<Void, Never>?
    private var rereadAgain = false

    /// Reads devices and resolutions again once, for a window showing them after a device was
    /// lost, came back or opened. One read at a time; a change during it is read again after it.
    /// What was read is published, and every window drawn from this model follows it.
    func rereadSoon() {
        guard rereading == nil else {
            rereadAgain = true
            return
        }
        rereading = Task {
            repeat {
                rereadAgain = false
                await refresh()
            } while rereadAgain
            rereading = nil
        }
    }

    /// Reads the device list and the patch mappings again.
    func refresh() async {
        // Another computer's devices, ports and backups are not told; asked here, this Mac would answer.
        if store.isRemote { return await refreshRemote() }
        await refreshOsc()
        await refreshBackupsSize()
        switch await store.listDevices() {
        case .success(let ok):
            if case .devices(let list, _)? = ok.data {
                // Assigned only on a change: each assignment publishes, and the window rebuilds.
                if devices != list { devices = list }
                if !loaded { loaded = true }
            }
        case .failure(let e):
            if loaded { loaded = false }
            message = describe(e)
            return
        }
        switch await store.listPatchMappings() {
        case .success(let entries): take(entries)
        case .failure(let e): message = describe(e)
        }
    }

    /// Where another computer's patches play; one that does not say has rows without it.
    private func refreshRemote() async {
        if case .success(let entries) = await store.listPatchMappings() { take(entries) } else { take([]) }
        if !loaded { loaded = true }
    }

    private func take(_ entries: [PatchMappingEntry]) {
        let byPatch = Dictionary(entries.map { ($0.patch, $0) }, uniquingKeysWith: { first, _ in first })
        let rows = (store.model?.patches ?? []).map { object in
            PatchRow(
                id: object.id, name: object.raw["name"]?.stringValue ?? "",
                outputCount: object.raw["outputs"]?.arrayValue?.count ?? 0,
                mapping: byPatch[object.id]?.mapping, resolution: byPatch[object.id]?.resolution)
        }
        if patches != rows { patches = rows }
    }

    // MARK: Output patches (add, rename, remove)

    /// Adds a two-output patch after the last one, named by its place. Returns its id.
    @discardableResult
    func addPatch() async -> ModelID? {
        let count = store.model?.patches.count ?? 0
        let id = ModelID(UUID().uuidString.lowercased())
        let output = JSONValue.object(["level_db": .double(0), "mute": .bool(false), "polarity_inverted": .bool(false)])
        let patch = JSONValue.object([
            "id": .string(id.raw), "name": .string(String(format: loc("settings.audio.newPatchName"), count + 1)),
            "master_db": .double(0), "outputs": .array([output, output]),
        ])
        let command = Command(
            .object(["type": .string("add_patch"), "index": .int(Int64(count)), "patch": patch]))
        return await sendPatch(command) ? id : nil
    }

    /// The patch table's rows: the patches last read that the engine still has, with the names it has now.
    var patchRows: [PatchRow] {
        let now = store.model?.patches ?? []
        return patches.compactMap { read in
            guard let patch = now.first(where: { $0.id == read.id }) else { return nil }
            var row = read
            row.name = patch.raw["name"]?.stringValue ?? ""
            return row
        }
    }

    /// Renames a patch. An unchanged name sends nothing.
    @discardableResult
    func renamePatch(_ id: ModelID, to name: String) async -> Bool {
        guard let patch = store.model?.patches.first(where: { $0.id == id }),
            patch.raw["name"]?.stringValue ?? "" != name
        else { return true }
        return await setPatchName(id, name)
    }

    /// Renames a patch, whatever its name is now.
    func setPatchName(_ id: ModelID, _ name: String) async -> Bool {
        await sendPatch(
            Command(
                .object([
                    "type": .string("set_patch_property"), "id": .string(id.raw),
                    "property": .object(["type": .string("name"), "value": .string(name)]),
                ])))
    }

    /// Removes a patch. The engine refuses one a cue plays through, and the last one; it says why.
    @discardableResult
    func removePatch(_ id: ModelID) async -> Bool {
        // A patch a cue plays through is kept (the engine refuses it too); said here in our words,
        // naming the cue the operator has to move.
        if let model = store.model, let cue = Self.firstCue(in: model.cueLists.flatMap(\.cues), on: id) {
            let name = model.patches.first { $0.id == id }?.raw["name"]?.stringValue ?? ""
            let title = [cue.number, model.listName(cue)].compactMap { $0 }.filter { !$0.isEmpty }
                .joined(separator: " ")
            // Long names are cut in the middle, so the whole sentence fits the message line.
            message = String(
                format: loc("settings.audio.patchInUse"),
                Self.middleCut(name.isEmpty ? loc("settings.audio.untitledPatch") : name),
                Self.middleCut(title))
            return false
        }
        return await sendPatch(Command(.object(["type": .string("remove_patch"), "id": .string(id.raw)])))
    }

    /// `text`, or its start and end with an ellipsis between when it is longer than `limit`.
    static func middleCut(_ text: String, limit: Int = 32) -> String {
        guard text.count > limit, limit > 2 else { return text }
        let head = (limit - 1) / 2
        return String(text.prefix(head)) + "\u{2026}" + String(text.suffix(limit - 1 - head))
    }

    /// The first Audio or Video cue, in list order, that names `patch` as its output patch.
    private static func firstCue(in cues: [Cue], on patch: ModelID) -> Cue? {
        for cue in cues {
            if cue.takesFile || cue.kindType == "mic", cue.raw["kind"]?["patch"]?.stringValue == patch.raw {
                return cue
            }
            if let hit = firstCue(in: cue.children, on: patch) { return hit }
        }
        return nil
    }

    /// Names cue output `output` of the patch (empty: its number). An unchanged name sends nothing.
    @discardableResult
    func renameOutput(_ id: ModelID, output: Int, to name: String) async -> Bool {
        let names = outputNames(of: id)
        guard names.indices.contains(output), names[output] != name else { return true }
        return await sendPatch(.setPatchOutputName(id, output: output, name: name))
    }

    /// Gives the patch `count` cue outputs (1 to 128). One request: the engine fits this
    /// machine's routing to the new count in the same step (and on its undo and redo), so the
    /// patch never stops playing for it.
    @discardableResult
    func setOutputCount(_ id: ModelID, _ count: Int) async -> Bool {
        guard (1...LevelSet.maxCueOutputs).contains(count) else {
            message = loc("patchEditor.countRange")
            return false
        }
        guard let row = patches.first(where: { $0.id == id }) else { return false }
        guard row.outputCount != count else { return true }
        return await sendPatch(.setPatchOutputCount(id, count))
    }

    private func sendPatch(_ command: Command) async -> Bool {
        switch await store.send(command: command) {
        case .success:
            message = nil
            await refresh()
            return true
        case .failure(let e):
            message = e.detailText
            return false
        }
    }

    /// The names of the patch's cue outputs as the model has them ("" for one never named).
    func outputNames(of id: ModelID) -> [String] {
        let outputs = store.model?.patches.first { $0.id == id }?.raw["outputs"]?.arrayValue ?? []
        return outputs.map { $0["name"]?.stringValue ?? "" }
    }

    /// Everything the window draws; the window rebuilds its controls only when this changes.
    struct DisplayState: Equatable {
        var devices: [DeviceEntry]
        var patches: [PatchRow]
        var loaded: Bool
        var message: String?
        var panic: Double?
        var goInterval: Double?
        var limits: VolumeLimits
        var oscNone: OscRights
        var oscRows: [OscRow]
        var network: [NetworkPatchRow]
        var keys: [WorkspaceKey: KeyChord]
        var keyRefusal: KeyRefusal?
        var oscControls: [OscControlAction: String]
        var oscListening: OscListening?
        var oscTextListening: OscListening?
        var inputOff: NetworkInputOverrides
        var addresses: [String]
        var newCuesAutoLoad: Bool?
        var switches: [WorkspaceSwitch: Bool]
        var autoNumberStep: Double?
        var backupsSize: Int64
        var rowSize: RowSize
        var openCue: StartCueState
        var closeCue: StartCueState
        var startCueNumbers: [String]
        var showMode: Bool
    }

    /// Which OSC the engine holds back, as its last status said.
    var oscInputOff: NetworkInputOverrides {
        store.status.map { NetworkInputOverrides($0) } ?? NetworkInputOverrides()
    }

    var displayState: DisplayState {
        DisplayState(
            devices: devices, patches: patchRows, loaded: loaded, message: message, panic: panicDuration,
            goInterval: minGoInterval, limits: limits, oscNone: osc.noPasscode, oscRows: oscRows.rows,
            network: networkPatches, keys: keyMap.bound, keyRefusal: keyRefusal, oscControls: oscControls,
            oscListening: oscListening, oscTextListening: oscTextListening,
            inputOff: oscInputOff, addresses: addresses, newCuesAutoLoad: newCuesAutoLoad,
            switches: Dictionary(
                uniqueKeysWithValues: WorkspaceSwitch.allCases.compactMap { item in isOn(item).map { (item, $0) } }),
            autoNumberStep: autoNumberStep, backupsSize: backupsSize, rowSize: store.cueListRowSize,
            openCue: store.startCue(.open), closeCue: store.startCue(.close),
            startCueNumbers: StartCue.allCases.map(store.startCueNumber), showMode: store.showMode)
    }

    /// What keeps the patch from playing now, as the engine resolves it (or, from an engine that
    /// does not say, as the device list implies).
    func problem(of row: PatchRow) -> PatchProblem? {
        if let r = row.resolution {
            let device = r.json["device"]?.stringValue ?? row.mapping?.device ?? ""
            switch r.type {
            case "unmapped":
                return .unmapped
            case "device_missing":
                if row.mapping?.system == true, systemOutputDevice == nil { return .systemOutputMissing }
                if let reason = r.json["reason"]?.stringValue, !reason.isEmpty {
                    return .deviceUnusable(device: device, reason: reason)
                }
                return devices.contains { $0.name == device } ? .deviceOpening(device) : .deviceMissing(device)
            case "channels_missing":
                return .channelsMissing(
                    device: device, needed: Int(r.json["needed"]?.doubleValue ?? 0),
                    available: Int(r.json["available"]?.doubleValue ?? 0))
            case "output_count_mismatch": return .outputCountMismatch
            default: return nil
            }
        }
        guard let mapping = row.mapping else { return .unmapped }
        guard let device = deviceName(of: row) else { return .systemOutputMissing }
        guard devices.contains(where: { $0.name == device }) else { return .deviceMissing(device) }
        if mapping.channels.count > row.outputCount { return .outputCountMismatch }
        let usable = usableChannels(of: device)
        if let worst = mapping.channels.max(), Int(worst) >= usable {
            return .channelsMissing(device: device, needed: Int(worst) + 1, available: usable)
        }
        return nil
    }

    /// The devices a patch may be named to: every listed one, and the one it names (so a mapping to
    /// an absent device still shows what it names). The system output is a choice of its own.
    func deviceChoices(for row: PatchRow) -> [String] {
        var names = devices.map(\.name)
        if let current = row.mapping, !current.system, !current.device.isEmpty, !names.contains(current.device) {
            names.append(current.device)
        }
        return names
    }

    /// The Mac's default output device now (the system output plays there), if the list has one.
    var systemOutputDevice: DeviceEntry? { devices.first { $0.isDefault } }

    /// The device a patch plays on: the one it names, or on the system output the default output
    /// device now (nil while there is none, and for an unmapped patch).
    func deviceName(of row: PatchRow) -> String? {
        guard let mapping = row.mapping else { return nil }
        // Which device another computer's system output is stands in what its engine said of the patch.
        if store.isRemote, mapping.system { return row.resolution?.json["device"]?.stringValue }
        return mapping.system ? systemOutputDevice?.name : mapping.device
    }

    /// The outputs of `device` a patch can use: all of them on the clock device, else no more than
    /// the clock device has (every device runs at its output count).
    func usableChannels(of device: String) -> Int {
        // Another computer's device: how many outputs it has is not told, so none is called too many.
        if store.isRemote { return PatchRouting.maxDeviceOutputs }
        guard let entry = devices.first(where: { $0.name == device }) else { return 0 }
        let clock = store.status?.outputs.first { $0.primary }.map { Int($0.channels) } ?? 0
        guard !entry.primary, clock > 0 else { return entry.outputChannels }
        return min(entry.outputChannels, clock)
    }

    /// Every output the device has (shown, with a note when openLab cannot use them all).
    func channelCount(of device: String) -> Int {
        if store.isRemote {
            let mapped = patches.filter { deviceName(of: $0) == device }.flatMap { $0.mapping?.channels ?? [] }
            return mapped.max().map { Int($0) + 1 } ?? 0
        }
        return devices.first { $0.name == device }?.outputChannels ?? 0
    }

    // MARK: Editing

    /// Puts `row` on `device`, output i on device output `channels[i]` (default: cue output n on
    /// device output n for as many as the device has, the rest with none, as QLab routes them);
    /// nil `device` clears it (the engine pauses the cues playing through the patch, as
    /// QLab does). A cue playing through the patch moves to the new device at once. False, with a
    /// message, when it was refused or the patch is gone.
    @discardableResult
    func setMapping(_ drawn: PatchRow, device: String?, channels: [UInt32]? = nil) async -> Bool {
        guard let row = await current(drawn) else { return false }
        // The popup fires its action when the same device is picked again; that must not reset
        // the routing the show was built with to the first outputs.
        // A routing of another length than the patch (it cannot play) is sent again, though.
        if channels == nil, row.mapping?.system != true, device == row.mapping?.device,
            let count = row.mapping?.channels.count, (1...max(1, row.outputCount)).contains(count)
        {
            return true
        }
        var mapping: PatchMapping?
        if let device {
            let usable = usableChannels(of: device)
            let chosen = channels ?? Self.firstOutputs(row.outputCount, usable)
            guard (1...max(1, row.outputCount)).contains(chosen.count), chosen.allSatisfy({ Int($0) < usable }) else {
                message = String(format: loc("settings.audio.tooFewChannels"), device, row.outputCount, usable)
                return false
            }
            mapping = PatchMapping(device: device, channels: chosen)
        }
        return await sendMapping(row, mapping)
    }

    /// Puts `row` on the system output (QLab 5 manual p. 7): it plays on whichever device the Mac's
    /// output is, also when that changes. Its outputs are checked against that device now.
    @discardableResult
    func setSystemOutput(_ drawn: PatchRow, channels: [UInt32]? = nil) async -> Bool {
        guard let row = await current(drawn) else { return false }
        if channels == nil, row.mapping?.system == true, let count = row.mapping?.channels.count,
            (1...max(1, row.outputCount)).contains(count)
        {
            return true
        }
        guard let device = systemOutputDevice else {
            message = loc("settings.audio.systemOutputMissing")
            return false
        }
        let usable = usableChannels(of: device.name)
        let chosen = channels ?? Self.firstOutputs(row.outputCount, usable)
        guard (1...max(1, row.outputCount)).contains(chosen.count), chosen.allSatisfy({ Int($0) < usable }) else {
            message = String(format: loc("settings.audio.tooFewChannels"), device.name, row.outputCount, usable)
            return false
        }
        return await sendMapping(row, .systemOutput(channels: chosen))
    }

    /// The patch as it is now, read from the engine: a row drawn earlier (a name holds the caret, an
    /// undo came since) may show another cue output count or routing, and a mapping sent for that
    /// would leave a cue output without a route. Nil, with the list read again and a message, when the
    /// patch is gone.
    func current(_ drawn: PatchRow) async -> PatchRow? {
        await refresh()
        if let row = patches.first(where: { $0.id == drawn.id }) { return row }
        _ = rowGone()
        return nil
    }

    /// Cue output n on device output n, for as many as both have.
    static func firstOutputs(_ count: Int, _ usable: Int) -> [UInt32] {
        (0..<min(count, usable)).map { UInt32($0) }
    }

    private func sendMapping(_ row: PatchRow, _ mapping: PatchMapping?) async -> Bool {
        let result = await store.setPatchMapping(row.id, mapping)
        switch result {
        case .success: message = nil
        case .failure(let e): message = describe(e)
        }
        await refresh()
        if case .success = result { return true }
        return false
    }

    // MARK: General

    static let panicRange = 0.0...60.0
    static let goIntervalRange = 0.0...10.0

    var panicDuration: Double? { store.model?.settings["panic_duration"]?.doubleValue }
    var minGoInterval: Double? { store.model?.settings["min_go_interval"]?.doubleValue }

    /// Sets `panic_duration` (seconds) from the text the operator typed. False, with a message,
    /// when it is not a number in range: the engine's value stays.
    @discardableResult
    func setPanicDuration(_ text: String) async -> Bool {
        await setNumber("panic_duration", text, Self.panicRange)
    }

    @discardableResult
    func setMinGoInterval(_ text: String) async -> Bool {
        await setNumber("min_go_interval", text, Self.goIntervalRange)
    }

    // MARK: Volume limits (PB-11)

    /// The workspace's volume limits, as the engine has them.
    var limits: VolumeLimits { store.volumeLimits }

    /// Sets the maximum volume limit (-30 to +12 dB) from typed text. False, with a message, when it
    /// is not a number in range: the engine's value stays. The engine puts every level above the new
    /// maximum at it, in the same undo step.
    @discardableResult
    func setOutputMax(_ text: String) async -> Bool {
        await setLimit("output_max_db", text, VolumeLimits.maxRange)
    }

    /// Sets the minimum volume limit (-180 to -40 dB): levels at or below it are silent.
    @discardableResult
    func setOutputMin(_ text: String) async -> Bool {
        await setLimit("output_min_db", text, VolumeLimits.minRange)
    }

    private func setLimit(_ type: String, _ text: String, _ range: ClosedRange<Double>) async -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: ",", with: ".")
        guard let value = Double(trimmed), value.isFinite, range.contains(value) else {
            message = loc("settings.audio.limitOutOfRange")
            return false
        }
        return await setNumber(type, trimmed, range)
    }

    /// Why a number outside `range` is refused, in plain digits.
    func rangeText(_ range: ClosedRange<Double>) -> String {
        func plain(_ n: Double) -> String { Int(exactly: n).map(String.init) ?? String(n) }
        return String(format: loc("settings.general.outOfRange"), plain(range.lowerBound), plain(range.upperBound))
    }

    func setNumber(_ type: String, _ text: String, _ range: ClosedRange<Double>) async -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        guard let value = Double(trimmed), value.isFinite, range.contains(value) else {
            message = rangeText(range)
            return false
        }
        // The value is the one the engine has (the field was only left, or the old value typed
        // again): nothing to send, and an earlier refusal line no longer applies.
        if store.model?.settings[type]?.doubleValue == value {
            message = nil
            return true
        }
        switch await store.send(command: .setWorkspaceNumber(type, value)) {
        case .success:
            message = nil
            return true
        case .failure(let e):
            message = describe(e)
            return false
        }
    }

    private func describe(_ e: EngineError) -> String { e.detailText }
}

extension EngineError {
    /// The error in words, for a window that shows why an edit did not take.
    var detailText: String { FailureText.detail(self) }
}
