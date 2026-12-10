// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// What an import will do: the engine commands (sent as one undo step), where the imported
/// patches play on this Mac (not part of the document, set after the step) and what was kept.
struct ImportPlan {
    var commands: [Command] = []
    var mappings: [(patch: ModelID, mapping: PatchMapping)] = []
    /// Lines for the operator about what the import left alone.
    var notes: [String] = []
}

/// Settings import and export (QLab 5 manual p. 99). An import is the engine's own editing
/// commands in one `Transaction`, so the engine checks every value as it does an edit by hand and
/// either takes the whole import as one undo step or none of it.
extension WorkspaceSettingsModel {
    // MARK: Export and sources

    /// This workspace's settings as a file, with where its patches play on this Mac.
    func settingsFile() async -> SettingsFile? {
        guard let model = store.model else { return nil }
        return SettingsFile.of(model, mappings: await Self.mappings(of: store))
    }

    static func mappings(of store: WorkspaceStore) async -> [String: PatchMapping] {
        guard case .success(let entries) = await store.listPatchMappings() else { return [:] }
        var out: [String: PatchMapping] = [:]
        for entry in entries { if let m = entry.mapping { out[entry.patch.raw] = m } }
        return out
    }

    // MARK: Import

    /// Every id a cue names as its patch or destination, at any depth.
    static func idsInUse(_ model: WorkspaceModel) -> Set<String> {
        var used = Set<String>()
        func walk(_ cues: [Cue]) {
            for cue in cues {
                for key in ["patch", "target_patch", "destination"] {
                    if let id = cue.raw["kind"]?[key]?.stringValue { used.insert(id) }
                }
                walk(cue.children)
            }
        }
        for list in model.cueLists { walk(list.cues) }
        return used
    }

    private static func setting(_ type: String, _ value: JSONValue) -> Command {
        Command(
            .object([
                "type": .string("set_workspace_setting"),
                "setting": .object(["type": .string(type), "value": value]),
            ]))
    }

    private static func addPatch(_ index: Int, _ patch: JSONValue) -> Command {
        Command(.object(["type": .string("add_patch"), "index": .int(Int64(index)), "patch": patch]))
    }

    /// The commands that bring `groups` of `file` into the workspace. Patches the file names are
    /// updated where the workspace has one with that id and added otherwise; ones it does not name
    /// are removed unless a cue uses them (those stay, and a note says so).
    func importPlan(_ file: SettingsFile, groups: Set<SettingsGroup>) -> ImportPlan {
        var plan = ImportPlan()
        guard let model = store.model else { return plan }
        for group in SettingsGroup.allCases where groups.contains(group) {
            for key in group.settingKeys {
                guard let value = file.settings[key] else { continue }
                switch key {
                case "hotkeys": plan.commands.append(.setKeyMap(value))
                case "osc_access":
                    plan.commands += Self.oscCommands(value, now: OscAccessTable(settings: model.settings))
                default: plan.commands.append(Self.setting(key, value))
                }
            }
        }
        let used = Self.idsInUse(model)
        if groups.contains(.audio), let patches = file.patches {
            Self.tablePlan(
                &plan, patches, now: model.patches.map(\.raw), used: used,
                add: Self.addPatch,
                remove: { Command(.object(["type": .string("remove_patch"), "id": .string($0)])) },
                move: {
                    Command(.object(["type": .string("move_patch"), "id": .string($0), "index": .int(Int64($1))]))
                },
                update: { id, new, old in
                    var out: [Command] = []
                    for key in ["name", "master_db"] where new[key] != old[key] {
                        out.append(.setPatchProperty(ModelID(id), ["type": .string(key), "value": new[key] ?? .null]))
                    }
                    for key in ["outputs", "crosspoints", "device_outputs"]
                    where (new[key] ?? .array([])) != (old[key] ?? .array([])) {
                        out.append(
                            .setPatchProperty(
                                ModelID(id), ["type": .string(key), "value": new[key] ?? .array([])]))
                    }
                    return out
                },
                noteKey: "settings.transfer.kept.audio")
            for patch in patches {
                if let id = patch["id"]?.stringValue, let mapping = file.mappings[id] {
                    plan.mappings.append((ModelID(id), mapping))
                }
            }
        }
        if groups.contains(.network), let patches = file.networkPatches {
            Self.tablePlan(
                &plan, patches, now: model.networkPatches.map(\.raw), used: used,
                add: { Command.addNetworkPatch($1, index: $0) },
                remove: { Command.removeNetworkPatch(ModelID($0)) },
                move: {
                    Command(
                        .object(["type": .string("move_network_patch"), "id": .string($0), "index": .int(Int64($1))]))
                },
                update: { id, new, old in
                    ["name", "host", "port", "protocol", "interface"].compactMap { key in
                        let value = new[key] ?? .null
                        return value == (old[key] ?? .null) ? nil : Command.setNetworkPatch(ModelID(id), key, value)
                    }
                },
                noteKey: "settings.transfer.kept.network")
        }
        return plan
    }

    /// The OSC table made equal to `access` (`osc_access`): the old rows out, the new in.
    private static func oscCommands(_ access: JSONValue, now: OscAccessTable) -> [Command] {
        let wanted = OscAccessTable(settings: .object(["osc_access": access]))
        var out: [Command] = [.setOscRights(nil, wanted.noPasscode)]
        for row in now.rows { out.append(.removeOscPasscode(row.passcode)) }
        for (i, row) in wanted.rows.enumerated() { out.append(.addOscPasscode(row.passcode, rights: row.rights, at: i)) }
        return out
    }

    /// Updates, additions, removals then moves, in that order: the table is never empty on the way
    /// and the final order is the file's, then the kept ones.
    private static func tablePlan(
        _ plan: inout ImportPlan, _ patches: [JSONValue], now: [JSONValue], used: Set<String>,
        add: (Int, JSONValue) -> Command, remove: (String) -> Command, move: (String, Int) -> Command,
        update: (String, [String: JSONValue], [String: JSONValue]) -> [Command], noteKey: String
    ) {
        var order = now.compactMap { $0["id"]?.stringValue }
        let wanted = patches.compactMap { $0["id"]?.stringValue }
        for patch in patches {
            guard let id = patch["id"]?.stringValue else { continue }
            if let old = now.first(where: { $0["id"]?.stringValue == id }) {
                plan.commands += update(id, patch.objectValue ?? [:], old.objectValue ?? [:])
            } else {
                plan.commands.append(add(order.count, patch))
                order.append(id)
            }
        }
        var kept = 0
        for id in order where !wanted.contains(id) {
            if used.contains(id) {
                kept += 1
            } else {
                plan.commands.append(remove(id))
            }
        }
        order.removeAll { !wanted.contains($0) && !used.contains($0) }
        let target = wanted + order.filter { !wanted.contains($0) }
        for (i, id) in target.enumerated() where order[i] != id {
            plan.commands.append(move(id, i))
            order.removeAll { $0 == id }
            order.insert(id, at: i)
        }
        if kept > 0 { plan.notes.append(String(format: loc(noteKey), kept)) }
    }

    /// Brings `groups` of `file` in as one undo step, then sets where the imported audio patches play
    /// on this Mac. False, with the engine's reason in `message`, when it was refused (nothing changed).
    @discardableResult
    func apply(_ file: SettingsFile, groups: Set<SettingsGroup>) async -> Bool {
        guard !store.showMode else {
            message = loc("settings.transfer.showMode")
            return false
        }
        let plan = importPlan(file, groups: groups)
        if let step = Command.transaction(plan.commands) {
            switch await store.send(command: step) {
            case .success: break
            case .failure(let e):
                message = e.detailText
                return false
            }
        }
        // A device this Mac lacks is kept: the patch is unavailable, never moved to another device.
        var notes = plan.notes
        var unavailable = 0
        for (patch, mapping) in plan.mappings {
            switch await store.storePatchMapping(patch, mapping) {
            case .success:
                if await !hasDevice(mapping) { unavailable += 1 }
            case .failure(let e): message = e.detailText
            }
        }
        if unavailable > 0 { notes.append(String(format: loc("settings.transfer.unavailable"), unavailable)) }
        message = notes.isEmpty ? nil : notes.joined(separator: " ")
        await refresh()
        return true
    }

    /// Whether this Mac lists the device `mapping` names (the system output always counts).
    private func hasDevice(_ mapping: PatchMapping) async -> Bool {
        if mapping.system { return true }
        if case .success(let ok) = await store.listDevices(), case .devices(let list, _)? = ok.data {
            return list.contains { $0.name == mapping.device }
        }
        return true
    }

    // MARK: A dropped patch

    /// The name `base` with the first number from 2 up that no patch of `names` has, when it is taken.
    static func distinctName(_ base: String, among names: [String]) -> String {
        guard names.contains(base) else { return base }
        var n = 2
        while names.contains("\(base) \(n)") { n += 1 }
        return "\(base) \(n)"
    }

    /// Adds a copy of a dragged patch after the last one, with an id of its own and a name no other
    /// patch of its kind has. False, with a message, when refused.
    @discardableResult
    func addDropped(_ dropped: DroppedPatch) async -> Bool {
        guard !store.showMode else {
            message = loc("settings.transfer.showMode")
            return false
        }
        guard let model = store.model else { return false }
        var patch = dropped.patch
        let id = ModelID(UUID().uuidString.lowercased())
        patch.set("id", .string(id.raw))
        let existing = dropped.kind == .audio ? model.patches : model.networkPatches
        let name = Self.distinctName(
            patch["name"]?.stringValue ?? "", among: existing.map { $0.raw["name"]?.stringValue ?? "" })
        patch.set("name", .string(name))
        let command: Command =
            dropped.kind == .audio
            ? Self.addPatch(existing.count, patch) : .addNetworkPatch(patch, index: existing.count)
        switch await store.send(command: command) {
        case .success: break
        case .failure(let e):
            message = e.detailText
            return false
        }
        var note: String?
        if let mapping = dropped.mapping, dropped.kind == .audio {
            switch await store.storePatchMapping(id, mapping) {
            case .success:
                if await !hasDevice(mapping) { note = String(format: loc("settings.transfer.unavailable"), 1) }
            case .failure(let e): note = e.detailText
            }
        }
        message = note
        await refresh()
        return true
    }
}
