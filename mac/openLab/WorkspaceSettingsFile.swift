// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The groups of workspace settings an import brings in, as the checklist offers them (QLab 5
/// manual p. 99): one box each.
enum SettingsGroup: String, CaseIterable, Hashable {
    case general, keys, oscControls, templates, audio, network, video, osc, audition

    var titleKey: String { "settings.transfer.group.\(rawValue)" }
    /// The line under the group that says what machine-bound items it includes (nil: none).
    var includesKey: String? {
        switch self {
        case .audio, .network, .video, .osc: return "settings.transfer.includes.\(rawValue)"
        default: return nil
        }
    }

    /// The `settings` keys of the group (the show file's names, docs/file-format.md section 4.2).
    var settingKeys: [String] {
        switch self {
        case .general:
            return [
                "panic_duration", "min_go_interval", "auto_number_increment",
                "new_cues_auto_load", "auto_number_new_cues", "lock_playhead", "go_needs_key_up",
                "copy_media_on_add", "cue_list_row_size", "cart_tile_size", "autosave", "backup_automatically",
                "backup_before_saving", "rotate_backups", "active_cues_newest_top",
            ]
        case .keys: return ["hotkeys"]
        case .oscControls: return ["osc_controls"]
        case .templates: return ["cue_templates"]
        case .audio: return ["output_max_db", "output_min_db"]
        case .network, .video: return []
        case .osc: return ["osc_enabled", "osc_port", "osc_text_port", "osc_access"]
        case .audition: return ["audition"]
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
    /// The show file's limits on stages, routes and a stage's regions (docs/file-format.md 4.7, 4.8).
    static let maxStages = 64
    static let maxRoutes = 64
    static let maxRegions = 16
    static let maxStagePixels = 16384.0
    static let maxRoutePixels = 30000.0

    /// The `settings` entries of the show file this file holds, by key.
    var settings: [String: JSONValue] = [:]
    /// The output patches, as in the show file; nil: the file says nothing about them.
    var patches: [JSONValue]?
    var networkPatches: [JSONValue]?
    /// The video output routes and stages, as in the show file (a stage without its mask: a mask is
    /// a media file); nil: the file says nothing about them.
    var routes: [JSONValue]?
    var stages: [JSONValue]?
    /// Where each route (by id) is shown on the Mac that exported it: machine-bound, applied as
    /// written, so a display this Mac lacks shows the route as unavailable, never on another display.
    var routeDisplays: [String: RouteDisplayChoice] = [:]
    /// Where each patch (by id) plays on the Mac that exported it: machine-bound, applied on import
    /// as written, so a device this Mac lacks shows the patch as unavailable.
    var mappings: [String: PatchMapping] = [:]
    var warnings: [String] = []

    /// The groups the file holds something of.
    var groups: [SettingsGroup] {
        SettingsGroup.allCases.filter { group in
            switch group {
            case .network: return networkPatches != nil
            case .video: return routes != nil || stages != nil
            case .audio: return patches != nil || group.settingKeys.contains { settings[$0] != nil }
            default: return group.settingKeys.contains { settings[$0] != nil }
            }
        }
    }

    // MARK: Making

    /// The settings of `model` (`mappings`: where its patches play on this Mac).
    static func of(
        _ model: WorkspaceModel, mappings: [String: PatchMapping], displays: [String: RouteDisplayChoice] = [:]
    ) -> SettingsFile {
        var file = SettingsFile()
        let all = SettingsGroup.allCases.flatMap(\.settingKeys)
        for key in all {
            if let value = model.settings[key] { file.settings[key] = value }
        }
        // The key map is written whole, so a file never depends on the defaults of the reader; the
        // custom addresses and templates are written even when there are none, so an import replaces.
        file.settings["hotkeys"] = Self.wholeKeyMap(model.settings["hotkeys"])
        file.settings["osc_controls"] = model.settings["osc_controls"] ?? .object([:])
        file.settings["audition"] = Self.auditionRows(AuditionOutputs(json: model.settings["audition"]))
        file.settings["cue_templates"] = model.settings["cue_templates"] ?? .object([:])
        file.patches = model.patches.map(\.raw)
        file.networkPatches = model.networkPatches.map(\.raw)
        let ids = Set(model.patches.map(\.id.raw))
        file.mappings = mappings.filter { ids.contains($0.key) }
        file.routes = model.routes.map(\.raw)
        file.stages = model.stages.map { Self.withoutMask($0.raw) }
        let routeIds = Set(model.routes.map(\.id.raw))
        file.routeDisplays = displays.filter { routeIds.contains($0.key) }
        return file
    }

    /// Every audition row, the defaults too, so an import replaces what is there.
    static func auditionRows(_ outputs: AuditionOutputs) -> JSONValue {
        var rows: [String: JSONValue] = [:]
        for row in AuditionRow.allCases { rows[row.rawValue] = outputs[row].json }
        return .object(rows)
    }

    /// A stage as a file holds it: its mask is a media file, which a settings file never carries.
    static func withoutMask(_ stage: JSONValue) -> JSONValue {
        var out = stage
        out.remove("mask")
        return out
    }

    /// The app's built-in values: what a new workspace starts with. Patches are the workspace's
    /// data, so the defaults hold none.
    static var defaults: SettingsFile {
        var file = SettingsFile()
        file.settings = [
            "panic_duration": .double(1), "min_go_interval": .double(0),
            "auto_number_increment": .double(1), "new_cues_auto_load": .bool(false),
            "auto_number_new_cues": .bool(true), "lock_playhead": .bool(true), "go_needs_key_up": .bool(false),
            "copy_media_on_add": .bool(true), "cue_list_row_size": .string("medium"),
            "cart_tile_size": .string("medium"), "autosave": .bool(true),
            "backup_automatically": .bool(true), "backup_before_saving": .bool(true), "rotate_backups": .bool(true),
            "active_cues_newest_top": .bool(false), "osc_port": .int(53000), "osc_text_port": .int(53535),
            "osc_controls": .object([:]), "cue_templates": .object([:]),
            "output_max_db": .double(VolumeLimits().max), "output_min_db": .double(VolumeLimits().min),
            "osc_enabled": .bool(true),
            "osc_access": .object([
                "no_passcode": OscRights.none.json, "passcodes": .array([]),
            ]),
            "hotkeys": wholeKeyMap(nil), "audition": auditionRows(AuditionOutputs(json: nil)),
        ]
        return file
    }

    /// `hotkeys` with every key present: a key the map does not say has its default, or none where the map
    /// gives that key to another action.
    static func wholeKeyMap(_ hotkeys: JSONValue?) -> JSONValue {
        var out: [String: JSONValue] = [:]
        let taken = Set(
            WorkspaceKey.allCases.compactMap { key in hotkeys?[key.rawValue].flatMap(KeyChord.init(hotkey:)) })
        for key in WorkspaceKey.allCases {
            if let value = hotkeys?[key.rawValue] {
                out[key.rawValue] = value
            } else {
                let chord = key.defaultChord.flatMap { taken.contains($0) ? nil : $0 }
                out[key.rawValue] = chord?.hotkeyJSON ?? .null
            }
        }
        return .object(out)
    }

    // MARK: Writing

    func encoded() throws -> Data {
        var body: [String: JSONValue] = [Self.tag: .int(Int64(Self.version)), "settings": .object(settings)]
        if let patches { body["patches"] = .array(patches) }
        if let networkPatches { body["network_patches"] = .array(networkPatches) }
        if let routes { body["routes"] = .array(routes) }
        if let stages { body["stages"] = .array(stages) }
        if !routeDisplays.isEmpty { body["route_displays"] = .object(routeDisplays.mapValues(\.json)) }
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
        if let list = root["routes"] {
            file.routes = file.checkRoutes(list)
        }
        if let list = root["stages"] {
            file.stages = file.checkStages(list)
        }
        if let table = root["route_displays"]?.objectValue {
            let ids = Set((file.routes ?? []).compactMap { $0["id"]?.stringValue })
            for (id, value) in table where ids.contains(id) {
                if let choice = RouteDisplayChoice(value) {
                    file.routeDisplays[id] = choice
                } else {
                    file.warnings.append(String(format: loc("settings.transfer.warn.display"), id))
                }
            }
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
            case "auto_number_increment":
                if let d = Self.finite(value, in: 0...1_000_000), d > 0 {
                    settings[key] = .double(d)
                } else {
                    drop(key)
                }
            case "output_max_db": keepNumber(key, value, VolumeLimits.maxRange)
            case "output_min_db": keepNumber(key, value, VolumeLimits.minRange)
            case "new_cues_auto_load", "auto_number_new_cues", "lock_playhead", "go_needs_key_up",
                "copy_media_on_add", "osc_enabled", "autosave", "backup_automatically", "backup_before_saving",
                "rotate_backups", "active_cues_newest_top":
                if case .bool = value { settings[key] = value } else { drop(key) }
            case "cue_list_row_size", "cart_tile_size":
                if let s = value.stringValue, RowSize(rawValue: s) != nil { settings[key] = value } else { drop(key) }
            case "hotkeys": keepKeys(value)
            case "osc_access": keepAccess(value)
            case "osc_port", "osc_text_port":
                if let d = Self.finite(value, in: 1...65535), d == d.rounded() {
                    settings[key] = .int(Int64(d))
                } else {
                    drop(key)
                }
            case "osc_controls": keepOscControls(value)
            case "cue_templates": keepTemplates(value)
            case "audition": keepAudition(value)
            default: drop(key)
            }
        }
        // One UDP port cannot take both OSC and plain text.
        if let text = settings["osc_text_port"], text == settings["osc_port"] {
            settings["osc_text_port"] = nil
            drop("osc_text_port")
        }
    }

    /// The audition rows openLab has, each with a value it can take.
    private mutating func keepAudition(_ value: JSONValue) {
        guard let object = value.objectValue else { return drop("audition") }
        var kept: [String: JSONValue] = [:]
        for (name, value) in object.sorted(by: { $0.key < $1.key }) {
            if let row = AuditionRow(rawValue: name), let choice = AuditionValue(json: value), row.takes(choice) {
                kept[name] = value
            } else {
                drop("audition.\(name)")
            }
        }
        if !kept.isEmpty { settings["audition"] = .object(kept) }
    }

    /// The custom OSC addresses: an action openLab has, an address of the form the engine takes
    /// (`oscAddressFits`), and no two actions the same (the first keeps it). Whether an address is
    /// one of the OSC dictionary's is the engine's to judge, which refuses the whole import.
    private mutating func keepOscControls(_ value: JSONValue) {
        guard let object = value.objectValue else { return drop("osc_controls") }
        var kept: [String: JSONValue] = [:]
        for action in OscControlAction.allCases {
            guard let entry = object[action.rawValue] else { continue }
            if let address = entry.stringValue, Self.oscAddressFits(address), !kept.values.contains(entry) {
                kept[action.rawValue] = entry
            } else {
                drop("osc_controls.\(action.rawValue)")
            }
        }
        for extra in object.keys.sorted() where OscControlAction(rawValue: extra) == nil {
            drop("osc_controls.\(extra)")
        }
        settings["osc_controls"] = .object(kept)
    }

    /// The form of a custom OSC address (docs/file-format.md 4.2 `osc_controls`): 1 to 255 bytes,
    /// a leading `/`, no space, control character or pattern character, no empty part, at most 8
    /// parts.
    static func oscAddressFits(_ address: String) -> Bool {
        let banned = Set("#*,?[]{} ")
        guard address.hasPrefix("/"), address.utf8.count <= 255,
            !address.contains(where: { banned.contains($0) }),
            !address.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) })
        else { return false }
        let parts = address.dropFirst().split(separator: "/", omittingEmptySubsequences: false)
        return parts.count <= 8 && parts.allSatisfy { !$0.isEmpty }
    }

    /// The cue templates: a cue type the Cue Templates page lists, holding a cue of that type with
    /// an id, no number and no hotkey, a Group holding no cues, and a file (Audio, Video) named by an
    /// absolute path or none. The rest of a template is judged by the engine as a cue's is.
    private mutating func keepTemplates(_ value: JSONValue) {
        guard let object = value.objectValue else { return drop("cue_templates") }
        let types = Set(CueTemplates.order.map(\.wireType))
        var kept: [String: JSONValue] = [:]
        for (type, template) in object.sorted(by: { $0.key < $1.key }) {
            let kind = template["kind"]
            let media = kind?["media"]?.stringValue ?? ""
            let hotkey = template["triggers"]?["hotkey"] ?? .null
            let fits =
                types.contains(type) && template.objectValue != nil && kind?["type"]?.stringValue == type
                && template["id"]?.stringValue != nil && (template["number"] ?? .null) == .null
                && hotkey == .null && template["triggers"]?["hotkey_enabled"] != .bool(true)
                && (kind?["children"]?.arrayValue ?? []).isEmpty && (media.isEmpty || media.hasPrefix("/"))
            if fits { kept[type] = template } else { drop("cue_templates.\(type)") }
        }
        settings["cue_templates"] = .object(kept)
    }

    private mutating func keepNumber(_ key: String, _ value: JSONValue, _ range: ClosedRange<Double>) {
        if let d = Self.finite(value, in: range) { settings[key] = .double(d) } else { drop(key) }
    }

    private mutating func keepKeys(_ value: JSONValue) {
        guard let object = value.objectValue else { return drop("hotkeys") }
        var said: [String: JSONValue] = [:]
        for key in WorkspaceKey.allCases {
            guard let entry = object[key.rawValue] else { continue }
            if entry == .null || KeyChord(hotkey: entry) != nil {
                said[key.rawValue] = entry
            } else {
                drop("hotkeys.\(key.rawValue)")
            }
        }
        for extra in object.keys where WorkspaceKey(rawValue: extra) == nil { drop("hotkeys.\(extra)") }
        settings["hotkeys"] = Self.wholeKeyMap(.object(said))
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
                let proto = patch["protocol"]?.stringValue, ["udp", "tcp"].contains(proto),
                patch["message"] == nil
                    || patch["message"]?.stringValue.flatMap(NetworkMessageType.init(rawValue:)) != nil
            else {
                drop("network_patches[\(i)]")
                continue
            }
            out.append(patch)
        }
        return out
    }

    /// A whole number `lo...hi` (JSON numbers are doubles).
    private static func whole(_ v: JSONValue?, _ range: ClosedRange<Double>) -> Double? {
        guard let d = finite(v, in: range), d == d.rounded() else { return nil }
        return d
    }

    private static let scalings: Set<String> = ["centre", "fit", "stretch", "fill"]
    private static let warpKinds: Set<String> = ["perspective", "linear", "bezier"]

    /// Whether `colour` is `#` and six hex digits, as a route's guide colour is stored.
    static func isGuideColour(_ colour: String) -> Bool {
        let u = Array(colour.utf8)
        return u.count == 7 && u[0] == 0x23
            && u.dropFirst().allSatisfy { ($0 >= 0x30 && $0 <= 0x39) || ($0 | 0x20 >= 0x61 && $0 | 0x20 <= 0x66) }
    }

    /// One route as the show file holds it, or nil when a value is out of its range (the engine
    /// checks it again when it is added).
    private static func routeOK(_ route: JSONValue) -> Bool {
        guard name(route["name"]) != nil, whole(route["width"], 1...maxRoutePixels) != nil,
            whole(route["height"], 1...maxRoutePixels) != nil
        else { return false }
        if let r = route["rotation"], whole(r, 0...270).map({ [0, 90, 180, 270].contains($0) }) != true {
            return false
        }
        if let s = route["scaling"], s.stringValue.map(scalings.contains) != true { return false }
        if let w = route["warp"], w.stringValue.map(warpKinds.contains) != true { return false }
        if let b = route["rear_projection"], case .bool = b {} else if route["rear_projection"] != nil { return false }
        if let c = route["guide_colour"], c.stringValue.map(isGuideColour) != true { return false }
        return true
    }

    private mutating func checkRoutes(_ list: JSONValue) -> [JSONValue] {
        guard let array = list.arrayValue else {
            drop("routes")
            return []
        }
        var out: [JSONValue] = []
        var ids = Set<String>()
        for (i, route) in array.enumerated() {
            guard out.count < Self.maxRoutes, let id = Self.name(route["id"]), !id.isEmpty, ids.insert(id).inserted,
                Self.routeOK(route)
            else {
                drop("routes[\(i)]")
                continue
            }
            out.append(route)
        }
        return out
    }

    /// The stages that pass a first check. A region the stage does not hold inside it is dropped,
    /// and a route a region names that the file lacks is cleared, each with a warning.
    private mutating func checkStages(_ list: JSONValue) -> [JSONValue] {
        guard let array = list.arrayValue else {
            drop("stages")
            return []
        }
        let routeIds = Set((routes ?? []).compactMap { $0["id"]?.stringValue })
        var out: [JSONValue] = []
        var ids = Set<String>()
        var regionIds = Set<String>()
        for (i, stage) in array.enumerated() {
            guard out.count < Self.maxStages, let id = Self.name(stage["id"]), !id.isEmpty, ids.insert(id).inserted,
                Self.name(stage["name"]) != nil,
                let width = Self.whole(stage["width"], 1...Self.maxStagePixels),
                let height = Self.whole(stage["height"], 1...Self.maxStagePixels),
                Self.stageValuesOK(stage)
            else {
                drop("stages[\(i)]")
                continue
            }
            var kept = Self.withoutMask(stage)
            if let regions = stage["regions"] {
                guard let given = regions.arrayValue else {
                    drop("stages[\(i)].regions")
                    continue
                }
                var good: [JSONValue] = []
                for (r, region) in given.enumerated() {
                    guard good.count < Self.maxRegions, let rid = Self.name(region["id"]), !rid.isEmpty,
                        regionIds.insert(rid).inserted,
                        let x = Self.whole(region["x"], 0...width), let y = Self.whole(region["y"], 0...height),
                        let w = Self.whole(region["width"], 1...width),
                        let h = Self.whole(region["height"], 1...height),
                        x + w <= width, y + h <= height
                    else {
                        drop("stages[\(i)].regions[\(r)]")
                        continue
                    }
                    var region = region
                    if let route = region["route"] {
                        if let route = route.stringValue, routeIds.contains(route) {
                        } else {
                            drop("stages[\(i)].regions[\(r)].route")
                            region.remove("route")
                        }
                    }
                    good.append(region)
                }
                kept.set("regions", .array(good))
            }
            out.append(kept)
        }
        return out
    }

    private static func stageValuesOK(_ stage: JSONValue) -> Bool {
        if stage["keep_black"] != nil, case .bool? = stage["keep_black"] {
        } else if stage["keep_black"] != nil {
            return false
        }
        if let l = stage["layer"], whole(l, 0...1000) == nil { return false }
        if let g = stage["blend_gamma"], finite(g, in: 0.1...5) == nil { return false }
        return true
    }

    // MARK: One patch (the file a patch row is dragged out as)

    /// What a dragged patch row is written as: the patch and, for an audio patch, where it plays.
    static func patchFile(
        kind: PatchKind, patch: JSONValue, mapping: PatchMapping?, display: RouteDisplayChoice? = nil
    ) throws -> Data {
        var body: [String: JSONValue] = [
            patchTag: .int(Int64(version)), "kind": .string(kind.rawValue), "patch": patch,
        ]
        if let mapping { body["mapping"] = json(mapping) ?? .null }
        if let display { body["display"] = display.json }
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
        let checked: [JSONValue]
        switch kind {
        case .audio: checked = file.checkPatches(.array([patch]))
        case .network: checked = file.checkNetworkPatches(.array([patch]))
        case .route: checked = file.checkRoutes(.array([patch]))
        // A dragged stage's regions name routes of the workspace it came from: none are kept.
        case .stage: checked = file.checkStages(.array([patch]))
        }
        guard let one = checked.first else { return .failure(.damaged) }
        return .success(
            DroppedPatch(
                kind: kind, patch: one, mapping: root["mapping"].flatMap(Self.mapping),
                display: kind == .route ? root["display"].flatMap { RouteDisplayChoice($0) } : nil))
    }
}

/// The kind of a patch a row stands for. (Raw values are what a patch file says.)
enum PatchKind: String, Hashable {
    case audio, network, route, stage
}

/// A patch read from a dragged file.
struct DroppedPatch: Equatable {
    var kind: PatchKind
    var patch: JSONValue
    var mapping: PatchMapping?
    /// A route's display on the Mac it was dragged from.
    var display: RouteDisplayChoice?
}

/// The display a route is shown on, as the Mac that chose it recorded it (the name and size are
/// what the display was then, so a display this Mac lacks can still be named).
struct RouteDisplayChoice: Hashable, Sendable {
    var display: String
    var name: String
    var width: Int
    var height: Int
    var partial: DisplayPart?

    init(display: String, name: String, width: Int, height: Int, partial: DisplayPart? = nil) {
        self.display = display
        self.name = name
        self.width = width
        self.height = height
        self.partial = partial
    }

    init(_ choice: DisplayChoice) {
        self.init(
            display: choice.display, name: choice.name, width: Int(choice.width), height: Int(choice.height),
            partial: choice.partial)
    }

    /// Reads a choice with the engine's own limits: text of 1 to 512 bytes without control
    /// characters, sizes 1 to 16384, a part that is one of a display cut in 2 to 4 each way.
    init?(_ value: JSONValue) {
        func text(_ v: JSONValue?) -> String? {
            guard let s = v?.stringValue, (1...512).contains(s.utf8.count),
                !s.unicodeScalars.contains(where: { $0.properties.generalCategory == .control })
            else { return nil }
            return s
        }
        func side(_ v: JSONValue?) -> Int? {
            guard let d = v?.doubleValue, d == d.rounded(), (1...16384).contains(d) else { return nil }
            return Int(d)
        }
        guard let display = text(value["display"]), let name = text(value["name"]), let width = side(value["width"]),
            let height = side(value["height"])
        else { return nil }
        var part: DisplayPart?
        if let p = value["partial"] {
            guard let c = p["columns"]?.doubleValue, let r = p["rows"]?.doubleValue, let i = p["index"]?.doubleValue,
                [c, r, i].allSatisfy({ $0 == $0.rounded() && $0 >= 0 && $0 <= 4 }), c >= 1, r >= 1, c * r >= 2,
                i < c * r
            else { return nil }
            part = DisplayPart(columns: Int(c), rows: Int(r), index: Int(i))
        }
        self.init(display: display, name: name, width: width, height: height, partial: part)
    }

    var json: JSONValue {
        var out: [String: JSONValue] = [
            "display": .string(display), "name": .string(name), "width": .int(Int64(width)),
            "height": .int(Int64(height)),
        ]
        if let partial {
            out["partial"] = .object([
                "columns": .int(Int64(partial.columns)), "rows": .int(Int64(partial.rows)),
                "index": .int(Int64(partial.index)),
            ])
        }
        return .object(out)
    }
}

extension JSONValue {
    /// Takes `key` off an object value (no-op on anything else).
    mutating func remove(_ key: String) {
        if case .object(var o) = self {
            o[key] = nil
            self = .object(o)
        }
    }
}
