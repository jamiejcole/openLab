// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The groups of workspace settings an import brings in, as the checklist offers them (QLab 5
/// manual p. 99): one box each.
enum SettingsGroup: String, CaseIterable, Hashable {
    case general, keys, audio, network, osc

    var titleKey: String { "settings.transfer.group.\(rawValue)" }
    /// The line under the group that says what machine-bound items it includes (nil: none).
    var includesKey: String? {
        switch self {
        case .audio, .network, .osc: return "settings.transfer.includes.\(rawValue)"
        default: return nil
        }
    }

    /// The `settings` keys of the group (the show file's names, docs/file-format.md section 4.2).
    var settingKeys: [String] {
        switch self {
        case .general:
            return [
                "panic_duration", "min_go_interval", "autosave_interval", "auto_number_increment",
                "new_cues_auto_load", "auto_number_new_cues", "lock_playhead", "go_needs_key_up",
                "copy_media_on_add", "cue_list_row_size",
            ]
        case .keys: return ["hotkeys"]
        case .audio: return ["output_max_db", "output_min_db"]
        case .network: return []
        case .osc: return ["osc_enabled", "osc_access"]
        }
    }
}

/// Why a settings file was not taken at all.
enum SettingsFileError: Error, Equatable {
    case tooLarge
    case damaged
    case newerFormat
    case nothingInIt
    case notAFile

    var textKey: String {
        switch self {
        case .tooLarge: return "settings.transfer.error.tooLarge"
        case .damaged: return "settings.transfer.error.damaged"
        case .newerFormat: return "settings.transfer.error.newer"
        case .nothingInIt: return "settings.transfer.error.empty"
        case .notAFile: return "settings.transfer.error.unreadable"
        }
    }
}

/// A workspace settings file: the settings of a workspace that are not its cues or media, in the
/// show file's own forms (docs/file-format.md, "Workspace settings file"), as exported, read from
/// another open workspace or made from the app's defaults. What a file does not hold is left as it
/// is by an import, so every part is optional. `warnings` name what was dropped when it was read.
struct SettingsFile: Equatable {
    static let version = 1
    static let tag = "openlab_settings"
    static let patchTag = "openlab_patch"
    static let fileExtension = "openlabsettings"
    static let patchExtension = "openlabpatch"
    /// The largest file read, and the most rows of each table taken from one.
    static let maxBytes = 2 * 1024 * 1024
    static let maxPatches = 256
    static let maxPasscodes = 16
    static let maxName = 1024

    /// The `settings` entries of the show file this file holds, by key.
    var settings: [String: JSONValue] = [:]
    /// The output patches, as in the show file; nil: the file says nothing about them.
    var patches: [JSONValue]?
    var networkPatches: [JSONValue]?
    /// Where each patch (by id) plays on the Mac that exported it: machine-bound, applied on import
    /// as written, so a device this Mac lacks shows the patch as unavailable.
    var mappings: [String: PatchMapping] = [:]
    var warnings: [String] = []

    /// The groups the file holds something of.
    var groups: [SettingsGroup] {
        SettingsGroup.allCases.filter { group in
            switch group {
            case .network: return networkPatches != nil
            case .audio: return patches != nil || group.settingKeys.contains { settings[$0] != nil }
            default: return group.settingKeys.contains { settings[$0] != nil }
            }
        }
    }

    // MARK: Making

    /// The settings of `model` (`mappings`: where its patches play on this Mac).
    static func of(_ model: WorkspaceModel, mappings: [String: PatchMapping]) -> SettingsFile {
        var file = SettingsFile()
        let all = SettingsGroup.allCases.flatMap(\.settingKeys)
        for key in all {
            if let value = model.settings[key] { file.settings[key] = value }
        }
        // The key map is written whole, so a file never depends on the defaults of the reader.
        file.settings["hotkeys"] = Self.wholeKeyMap(model.settings["hotkeys"])
        file.patches = model.patches.map(\.raw)
        file.networkPatches = model.networkPatches.map(\.raw)
        let ids = Set(model.patches.map(\.id.raw))
        file.mappings = mappings.filter { ids.contains($0.key) }
        return file
    }

    /// The app's built-in values: what a new workspace starts with. Patches are the workspace's
    /// data, so the defaults hold none.
    static var defaults: SettingsFile {
        var file = SettingsFile()
        file.settings = [
            "panic_duration": .double(1), "min_go_interval": .double(0), "autosave_interval": .double(30),
            "auto_number_increment": .double(1), "new_cues_auto_load": .bool(false),
            "auto_number_new_cues": .bool(true), "lock_playhead": .bool(true), "go_needs_key_up": .bool(false),
            "copy_media_on_add": .bool(true), "cue_list_row_size": .string("medium"),
            "output_max_db": .double(VolumeLimits().max), "output_min_db": .double(VolumeLimits().min),
            "osc_enabled": .bool(true),
            "osc_access": .object([
                "no_passcode": OscRights.none.json, "passcodes": .array([]),
            ]),
            "hotkeys": wholeKeyMap(nil),
        ]
        return file
    }

    /// `hotkeys` with every key present: a key the map does not say has its default.
    static func wholeKeyMap(_ hotkeys: JSONValue?) -> JSONValue {
        var out: [String: JSONValue] = [:]
        for key in WorkspaceKey.allCases {
            if let value = hotkeys?[key.rawValue] {
                out[key.rawValue] = value
            } else {
                out[key.rawValue] = key.defaultChord?.hotkeyJSON ?? .null
            }
        }
        return .object(out)
    }

    // MARK: Writing

    func encoded() throws -> Data {
        var body: [String: JSONValue] = [Self.tag: .int(Int64(Self.version)), "settings": .object(settings)]
        if let patches { body["patches"] = .array(patches) }
        if let networkPatches { body["network_patches"] = .array(networkPatches) }
        if !mappings.isEmpty {
            var out: [String: JSONValue] = [:]
            for (id, mapping) in mappings {
                out[id] = Self.json(mapping) ?? .null
            }
            body["patch_mappings"] = .object(out)
        }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .prettyPrinted, .withoutEscapingSlashes]
        return try encoder.encode(JSONValue.object(body))
    }

    // MARK: Reading

    /// Reads a file's bytes. Whole-file problems are errors; a value that is out of range or of the
    /// wrong kind is dropped with a warning naming it, so nothing in the result needs a second look.
    static func read(_ data: Data) -> Result<SettingsFile, SettingsFileError> {
        guard data.count <= maxBytes else { return .failure(.tooLarge) }
        guard let root = try? JSONDecoder().decode(JSONValue.self, from: data), root.objectValue != nil else {
            return .failure(.damaged)
        }
        guard let version = root[tag]?.doubleValue, version == version.rounded(), version >= 1 else {
            return .failure(.damaged)
        }
        guard version <= Double(Self.version) else { return .failure(.newerFormat) }
        var file = SettingsFile()
        if let settings = root["settings"]?.objectValue {
            file.checkSettings(settings)
        } else if root["settings"] != nil {
            file.warnings.append(String(format: loc("settings.transfer.warn.dropped"), "settings"))
        }
        if let list = root["patches"] {
            file.patches = file.checkPatches(list)
        }
        if let list = root["network_patches"] {
            file.networkPatches = file.checkNetworkPatches(list)
        }
        if let table = root["patch_mappings"]?.objectValue {
            let ids = Set((file.patches ?? []).compactMap { $0["id"]?.stringValue })
            for (id, value) in table where ids.contains(id) {
                if let mapping = Self.mapping(value) {
                    file.mappings[id] = mapping
                } else {
                    file.warnings.append(String(format: loc("settings.transfer.warn.mapping"), id))
                }
            }
        }
        guard !file.groups.isEmpty else { return .failure(.nothingInIt) }
        return .success(file)
    }

    static func json(_ mapping: PatchMapping) -> JSONValue? {
        (try? JSONEncoder().encode(mapping)).flatMap { try? JSONDecoder().decode(JSONValue.self, from: $0) }
    }

    private static func mapping(_ value: JSONValue) -> PatchMapping? {
        guard let object = value.objectValue, let device = object["device"]?.stringValue, device.count <= maxName,
            let channels = object["channels"]?.arrayValue, channels.count <= 128
        else { return nil }
        var numbers: [UInt32] = []
        for channel in channels {
            guard let n = channel.doubleValue, n == n.rounded(), (0..<4096).contains(n) else { return nil }
            numbers.append(UInt32(n))
        }
        var mapping = PatchMapping(device: device, channels: numbers)
        if case .bool(true)? = object["system"] { mapping.system = true }
        return mapping
    }

    private mutating func drop(_ name: String) {
        warnings.append(String(format: loc("settings.transfer.warn.dropped"), name))
    }

    private static func finite(_ v: JSONValue?, in range: ClosedRange<Double>) -> Double? {
        guard let d = v?.doubleValue, d.isFinite, range.contains(d) else { return nil }
        return d
    }

    private static func name(_ v: JSONValue?) -> String? {
        guard let s = v?.stringValue, s.unicodeScalars.count <= maxName else { return nil }
        return s
    }

    private mutating func checkSettings(_ given: [String: JSONValue]) {
        let known = Set(SettingsGroup.allCases.flatMap(\.settingKeys))
        for (key, value) in given.sorted(by: { $0.key < $1.key }) {
            guard known.contains(key) else {
                drop(key)
                continue
            }
            switch key {
            case "panic_duration": keepNumber(key, value, 0...60)
            case "min_go_interval": keepNumber(key, value, 0...10)
            case "autosave_interval": keepNumber(key, value, 5...3600)
            case "auto_number_increment":
                if let d = Self.finite(value, in: 0...1_000_000), d > 0 { settings[key] = .double(d) } else { drop(key) }
            case "output_max_db": keepNumber(key, value, VolumeLimits.maxRange)
            case "output_min_db": keepNumber(key, value, VolumeLimits.minRange)
            case "new_cues_auto_load", "auto_number_new_cues", "lock_playhead", "go_needs_key_up",
                "copy_media_on_add", "osc_enabled":
                if case .bool = value { settings[key] = value } else { drop(key) }
            case "cue_list_row_size":
                if let s = value.stringValue, RowSize(rawValue: s) != nil { settings[key] = value } else { drop(key) }
            case "hotkeys": keepKeys(value)
            case "osc_access": keepAccess(value)
            default: drop(key)
            }
        }
    }

    private mutating func keepNumber(_ key: String, _ value: JSONValue, _ range: ClosedRange<Double>) {
        if let d = Self.finite(value, in: range) { settings[key] = .double(d) } else { drop(key) }
    }

    private mutating func keepKeys(_ value: JSONValue) {
        guard let object = value.objectValue else { return drop("hotkeys") }
        var whole = Self.wholeKeyMap(nil)
        for key in WorkspaceKey.allCases {
            guard let entry = object[key.rawValue] else { continue }
            if entry == .null || KeyChord(hotkey: entry) != nil {
                whole.set(key.rawValue, entry)
            } else {
                drop("hotkeys.\(key.rawValue)")
            }
        }
        for extra in object.keys where WorkspaceKey(rawValue: extra) == nil { drop("hotkeys.\(extra)") }
        settings["hotkeys"] = whole
    }

    private static func rights(_ value: JSONValue?) -> OscRights? {
        guard let object = value?.objectValue else { return nil }
        var flags: [Bool] = []
        for key in ["view", "edit", "control"] {
            guard case .bool(let b)? = object[key] else { return nil }
            flags.append(b)
        }
        // Edit and Control need View.
        if !flags[0], flags[1] || flags[2] { return nil }
        return OscRights(view: flags[0], edit: flags[1], control: flags[2])
    }

    private mutating func keepAccess(_ value: JSONValue) {
        guard let none = Self.rights(value["no_passcode"]) else { return drop("osc_access.no_passcode") }
        var rows: [JSONValue] = []
        var seen = Set<String>()
        for (i, row) in (value["passcodes"]?.arrayValue ?? []).enumerated() {
            guard rows.count < Self.maxPasscodes else {
                drop("osc_access.passcodes[\(i)]")
                continue
            }
            guard let code = row["passcode"]?.stringValue, (1...32).contains(code.utf8.count),
                code.utf8.allSatisfy({ $0 >= 0x30 && $0 <= 0x39 }), seen.insert(code).inserted,
                let rights = Self.rights(row["rights"])
            else {
                drop("osc_access.passcodes[\(i)]")
                continue
            }
            rows.append(.object(["passcode": .string(code), "rights": rights.json]))
        }
        settings["osc_access"] = .object(["no_passcode": none.json, "passcodes": .array(rows)])
    }

    /// The patches that pass a first check; the engine checks each again when it is added, and
    /// refuses the whole import (nothing applied) on a value it will not take.
    private mutating func checkPatches(_ list: JSONValue) -> [JSONValue] {
        guard let array = list.arrayValue else {
            drop("patches")
            return []
        }
        var out: [JSONValue] = []
        var ids = Set<String>()
        for (i, patch) in array.enumerated() {
            guard out.count < Self.maxPatches, let id = Self.name(patch["id"]), !id.isEmpty, ids.insert(id).inserted,
                Self.name(patch["name"]) != nil, Self.finite(patch["master_db"], in: -1000...1000) != nil,
                let outputs = patch["outputs"]?.arrayValue, (1...128).contains(outputs.count),
                outputs.allSatisfy({ Self.finite($0["level_db"], in: -1000...1000) != nil })
            else {
                drop("patches[\(i)]")
                continue
            }
            out.append(patch)
        }
        return out
    }

    private mutating func checkNetworkPatches(_ list: JSONValue) -> [JSONValue] {
        guard let array = list.arrayValue else {
            drop("network_patches")
            return []
        }
        var out: [JSONValue] = []
        var ids = Set<String>()
        for (i, patch) in array.enumerated() {
            guard out.count < Self.maxPatches, let id = Self.name(patch["id"]), !id.isEmpty, ids.insert(id).inserted,
                Self.name(patch["name"]) != nil, Self.name(patch["host"]) != nil,
                let port = Self.finite(patch["port"], in: 1...65535), port == port.rounded(),
                let proto = patch["protocol"]?.stringValue, ["udp", "tcp"].contains(proto)
            else {
                drop("network_patches[\(i)]")
                continue
            }
            out.append(patch)
        }
        return out
    }

    // MARK: One patch (the file a patch row is dragged out as)

    /// What a dragged patch row is written as: the patch and, for an audio patch, where it plays.
    static func patchFile(kind: PatchKind, patch: JSONValue, mapping: PatchMapping?) throws -> Data {
        var body: [String: JSONValue] = [
            patchTag: .int(Int64(version)), "kind": .string(kind.rawValue), "patch": patch,
        ]
        if let mapping { body["mapping"] = json(mapping) ?? .null }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .prettyPrinted, .withoutEscapingSlashes]
        return try encoder.encode(JSONValue.object(body))
    }

    /// Reads a dragged patch's bytes with the checks of `read`.
    static func readPatch(_ data: Data) -> Result<DroppedPatch, SettingsFileError> {
        guard data.count <= maxBytes else { return .failure(.tooLarge) }
        guard let root = try? JSONDecoder().decode(JSONValue.self, from: data), root.objectValue != nil,
            let version = root[patchTag]?.doubleValue, version >= 1
        else { return .failure(.damaged) }
        guard version <= Double(Self.version) else { return .failure(.newerFormat) }
        guard let kind = root["kind"]?.stringValue.flatMap(PatchKind.init(rawValue:)), let patch = root["patch"]
        else { return .failure(.damaged) }
        var file = SettingsFile()
        let checked = kind == .audio ? file.checkPatches(.array([patch])) : file.checkNetworkPatches(.array([patch]))
        guard let one = checked.first else { return .failure(.damaged) }
        return .success(DroppedPatch(kind: kind, patch: one, mapping: root["mapping"].flatMap(Self.mapping)))
    }
}

/// The kind of a patch a row stands for. (Raw values are what a patch file says.)
enum PatchKind: String, Hashable {
    case audio, network
}

/// A patch read from a dragged file.
struct DroppedPatch: Equatable {
    var kind: PatchKind
    var patch: JSONValue
    var mapping: PatchMapping?
}
