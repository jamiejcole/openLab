// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// What an import will do: the engine commands (sent as one undo step), where the imported
/// patches play on this Mac (not part of the document, set after the step) and what was kept.
struct ImportPlan {
    var commands: [Command] = []
    var mappings: [(patch: ModelID, mapping: PatchMapping)] = []
    /// Where the imported routes are shown on this Mac, as the file gives them.
    var displays: [(route: ModelID, choice: RouteDisplayChoice)] = []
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
        await store.refreshVideoOutputs()
        var displays: [String: RouteDisplayChoice] = [:]
        for entry in store.videoOutputs.routes {
            if let choice = entry.mapping { displays[entry.route.raw] = RouteDisplayChoice(choice) }
        }
        return SettingsFile.of(model, mappings: await Self.mappings(of: store), displays: displays)
    }

    static func mappings(of store: WorkspaceStore) async -> [String: PatchMapping] {
        guard case .success(let entries) = await store.listPatchMappings() else { return [:] }
        var out: [String: PatchMapping] = [:]
        for entry in entries { if let m = entry.mapping { out[entry.patch.raw] = m } }
        return out
    }

    // MARK: Import

    /// `map` less each action's default key that is a cue's hotkey in `model` and that the action does not
    /// have now: the cue keeps it and the action gets none, as when a show without that key is opened. The
    /// engine refuses the whole step for one such key. A key the map gives an action of its own choice is
    /// left for the engine to refuse with its reason. `left`: how many actions got none.
    static func keyMapBesideCues(_ map: JSONValue, _ model: WorkspaceModel) -> (map: JSONValue, left: Int) {
        let cues = Set(model.storedCueHotkeys.map(\.chord))
        var out = map
        var left = 0
        for key in WorkspaceKey.allCases {
            guard let chord = map[key.rawValue].flatMap(KeyChord.init(hotkey:)), chord == key.defaultChord,
                cues.contains(chord), model.hotkey(key).flatMap(KeyChord.init(hotkey:)) != chord
            else { continue }
            out.set(key.rawValue, .null)
            left += 1
        }
        return (out, left)
    }

    /// Every id a cue names as its patch or destination, at any depth.
    static func idsInUse(_ model: WorkspaceModel) -> Set<String> {
        var used = Set<String>()
        func walk(_ cues: [Cue]) {
            for cue in cues {
                for key in ["patch", "target_patch", "destination", "stage"] {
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
                case "hotkeys":
                    let (map, left) = Self.keyMapBesideCues(value, model)
                    plan.commands.append(.setKeyMap(map))
                    if left > 0 { plan.notes.append(String(format: loc("settings.transfer.keysLeft"), left)) }
                case "osc_access":
                    plan.commands += Self.oscCommands(value, now: OscAccessTable(settings: model.settings))
                case "osc_port", "osc_text_port", "audition": break
                case "osc_controls": plan.commands += Self.oscControlCommands(value, now: model.settings)
                case "cue_templates": plan.commands += Self.templateCommands(value, now: model.settings)
                default: plan.commands.append(Self.setting(key, value))
                }
            }
        }
        if groups.contains(.osc) { plan.commands += Self.portCommands(file.settings, now: model.settings) }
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
                    ["name", "host", "port", "protocol", "message", "interface"].compactMap { key in
                        // Left out: OSC, or the interface the system chooses.
                        let absent: JSONValue = key == "message" ? .string("osc") : .null
                        let value = new[key] ?? absent
                        return value == (old[key] ?? absent) ? nil : Command.setNetworkPatch(ModelID(id), key, value)
                    }
                },
                noteKey: "settings.transfer.kept.network")
        }
        if groups.contains(.video) { videoPlan(&plan, file, model) }
        // Last: its rows name the patches and stages brought in above.
        if groups.contains(.audition) { Self.auditionPlan(&plan, file, model) }
        return plan
    }

    /// The audition rows become the file's. A row that names a patch or stage the workspace will not have
    /// goes nowhere, never to the show's output, as when a show without that patch is opened; a note counts
    /// them.
    private static func auditionPlan(_ plan: inout ImportPlan, _ file: SettingsFile, _ model: WorkspaceModel) {
        var ids: [String: Set<String>] = [
            "patch": Set(model.patches.map(\.id.raw)), "network_patch": Set(model.networkPatches.map(\.id.raw)),
            "stage": Set(model.stages.map(\.id.raw)), "midi_patch": Set(model.midiPatches.map(\.id.raw)),
        ]
        for command in plan.commands {
            let type = command.json["type"]?.stringValue ?? ""
            for kind in ["patch", "network_patch", "stage"] {
                if type == "add_\(kind)" {
                    let added = command.json[kind == "stage" ? "stage" : "patch"]
                    if let id = added?["id"]?.stringValue { ids[kind]?.insert(id) }
                } else if type == "remove_\(kind)", let id = command.json["id"]?.stringValue {
                    ids[kind]?.remove(id)
                }
            }
        }
        var missing = 0
        for row in AuditionRow.allCases {
            guard let json = file.settings["audition"]?[row.rawValue], var value = AuditionValue(json: json)
            else { continue }
            let named: (kind: String, id: ModelID)?
            switch (row, value) {
            case (.audio, .patch(let id)), (.timecode, .patch(let id)): named = ("patch", id)
            case (.midi, .patch(let id)): named = ("midi_patch", id)
            case (.network, .patch(let id)): named = ("network_patch", id)
            case (.video, .stage(let id)): named = ("stage", id)
            default: named = nil
            }
            if let named, ids[named.kind]?.contains(named.id.raw) != true {
                value = .none
                missing += 1
            }
            plan.commands.append(.setAudition(row, value))
        }
        if missing > 0 {
            plan.notes.append(String(format: loc("settings.transfer.auditionsSilenced"), missing))
        }
    }

    // MARK: Video

    private static func routeCommands(_ id: String, _ new: [String: JSONValue], _ old: [String: JSONValue])
        -> [Command]
    {
        var out: [Command] = []
        let rid = ModelID(id)
        func differs(_ key: String, _ fallback: JSONValue) -> Bool {
            new[key] != nil && (new[key] ?? fallback) != (old[key] ?? fallback)
        }
        if differs("name", .null), let v = new["name"] {
            out.append(.setRoute(rid, .object(["type": .string("name"), "value": v])))
        }
        if differs("width", .null) || differs("height", .null), let w = new["width"], let h = new["height"] {
            out.append(.setRoute(rid, .object(["type": .string("size"), "width": w, "height": h])))
        }
        if differs("rotation", .int(0)), let v = new["rotation"] {
            out.append(.setRoute(rid, .object(["type": .string("rotation"), "value": v])))
        }
        if differs("scaling", .string("fill")), let v = new["scaling"] {
            out.append(.setRoute(rid, .object(["type": .string("scaling"), "value": v])))
        }
        if differs("rear_projection", .bool(false)), let v = new["rear_projection"] {
            out.append(.setRoute(rid, .object(["type": .string("rear_projection"), "value": v])))
        }
        if differs("warp", .string("perspective")), let v = new["warp"] {
            out.append(.setRoute(rid, .object(["type": .string("warp_kind"), "value": v])))
        }
        if differs("guide_colour", .null), let hex = new["guide_colour"]?.stringValue {
            out.append(.setRouteGuideColour(rid, hex: hex))
        }
        return out
    }

    private static func stageCommands(_ id: String, _ new: [String: JSONValue], _ old: [String: JSONValue])
        -> [Command]
    {
        var out: [Command] = []
        let sid = ModelID(id)
        func differs(_ key: String, _ fallback: JSONValue) -> Bool {
            new[key] != nil && (new[key] ?? fallback) != (old[key] ?? fallback)
        }
        if differs("name", .null), let v = new["name"] {
            out.append(.setStage(sid, .object(["type": .string("name"), "value": v])))
        }
        if differs("keep_black", .bool(true)), let v = new["keep_black"] {
            out.append(.setStage(sid, .object(["type": .string("keep_black"), "value": v])))
        }
        if differs("layer", .int(1)), let v = new["layer"] {
            out.append(.setStage(sid, .object(["type": .string("layer"), "value": v])))
        }
        if differs("blend_gamma", .double(0.8)), let v = new["blend_gamma"] {
            out.append(.setStage(sid, .object(["type": .string("blend_gamma"), "value": v])))
        }
        // The size and the regions go together, the regions exactly as the file has them.
        if differs("width", .null) || differs("height", .null)
            || (new["regions"] ?? .array([])) != (old["regions"] ?? .array([])),
            let w = new["width"], let h = new["height"]
        {
            out.append(
                .setStage(
                    sid,
                    .object([
                        "type": .string("size"), "width": w, "height": h,
                        "regions": new["regions"] ?? .array([]),
                    ])))
        }
        return out
    }

    /// Routes, then stages (whose regions name routes): each updated by id, added when new and
    /// removed when the file lacks it, except a stage a cue uses, which stays with a note.
    private func videoPlan(_ plan: inout ImportPlan, _ file: SettingsFile, _ model: WorkspaceModel) {
        if let routes = file.routes {
            Self.tablePlan(
                &plan, routes, now: model.routes.map(\.raw), used: [], removeFirst: true,
                add: { Command(.object(["type": .string("add_route"), "index": .int(Int64($0)), "route": $1])) },
                remove: { Command.removeRoute(ModelID($0)) },
                move: { Command.moveRoute(ModelID($0), to: $1) },
                update: { id, new, old in Self.routeCommands(id, new, old) },
                noteKey: "settings.transfer.kept.route")
            for route in routes {
                if let id = route["id"]?.stringValue, let choice = file.routeDisplays[id] {
                    plan.displays.append((ModelID(id), choice))
                }
            }
        }
        if let stages = file.stages {
            // A region id is unique in the workspace: a stage added here takes new ones for any the
            // workspace already has.
            var taken = Set(
                model.stages.flatMap { $0.raw["regions"]?.arrayValue ?? [] }.compactMap { $0["id"]?.stringValue })
            let existing = Set(model.stages.map(\.id.raw))
            let given: [JSONValue] = stages.map { stage in
                guard let id = stage["id"]?.stringValue, !existing.contains(id) else { return stage }
                var stage = stage
                stage.set("regions", .array((stage["regions"]?.arrayValue ?? []).map { Self.withFreeId($0, &taken) }))
                return stage
            }
            Self.tablePlan(
                &plan, given, now: model.stages.map(\.raw), used: Self.idsInUse(model), removeFirst: true,
                add: { Command(.object(["type": .string("add_stage"), "index": .int(Int64($0)), "stage": $1])) },
                remove: { Command.removeStage(ModelID($0)) },
                move: { Command.moveStage(ModelID($0), to: $1) },
                update: { id, new, old in Self.stageCommands(id, new, old) },
                noteKey: "settings.transfer.kept.stage")
        }
    }

    /// `region` with an id nobody in `taken` has (kept when free); the id is then taken.
    private static func withFreeId(_ region: JSONValue, _ taken: inout Set<String>) -> JSONValue {
        var region = region
        if let id = region["id"]?.stringValue, taken.insert(id).inserted { return region }
        let fresh = UUID().uuidString.lowercased()
        taken.insert(fresh)
        region.set("id", .string(fresh))
        return region
    }

    /// The OSC table made equal to `access` (`osc_access`): the old rows out, the new in.
    private static func oscCommands(_ access: JSONValue, now: OscAccessTable) -> [Command] {
        let wanted = OscAccessTable(settings: .object(["osc_access": access]))
        var out: [Command] = [.setOscRights(nil, wanted.noPasscode)]
        for row in now.rows { out.append(.removeOscPasscode(row.passcode)) }
        for (i, row) in wanted.rows.enumerated() {
            out.append(.addOscPasscode(row.passcode, rights: row.rights, at: i))
        }
        return out
    }

    /// The OSC and plain-text ports, the plain-text one first when the new OSC port is the one it
    /// has now (a port takes one of the two at a time, so the other order would be refused).
    private static func portCommands(_ file: [String: JSONValue], now: JSONValue) -> [Command] {
        var osc: [Command] = []
        var text: [Command] = []
        if let p = file["osc_port"]?.doubleValue, let port = UInt16(exactly: p) { osc = [.setOscPort(port)] }
        if let p = file["osc_text_port"]?.doubleValue, let port = UInt16(exactly: p) { text = [.setOscTextPort(port)] }
        let textNow = now["osc_text_port"]?.doubleValue
        return file["osc_port"]?.doubleValue == textNow ? text + osc : osc + text
    }

    /// The custom OSC addresses become the file's: every address that changes is cleared first, so
    /// two actions trading addresses are never refused as a repeat on the way.
    private static func oscControlCommands(_ wanted: JSONValue, now: JSONValue) -> [Command] {
        var clear: [Command] = []
        var set: [Command] = []
        for action in OscControlAction.allCases {
            let new = wanted[action.rawValue]?.stringValue
            let old = now["osc_controls"]?[action.rawValue]?.stringValue
            guard new != old else { continue }
            if old != nil { clear.append(.setOscControl(action, nil)) }
            if let new { set.append(.setOscControl(action, new)) }
        }
        return clear + set
    }

    /// The cue templates become the file's: a type it holds takes its template, a type it lacks goes
    /// back to the built-in default.
    private static func templateCommands(_ wanted: JSONValue, now: JSONValue) -> [Command] {
        CueTemplates.order.map(\.wireType).compactMap { type in
            let new = wanted[type]
            let old = now["cue_templates"]?[type]
            return new == old ? nil : CueTemplates.setCommand(type, new)
        }
    }

    /// Updates, additions, removals then moves, in that order: the table is never empty on the way
    /// and the final order is the file's, then the kept ones. `removeFirst` takes the removals
    /// before the additions instead, for a table with a size limit that may be full.
    private static func tablePlan(
        _ plan: inout ImportPlan, _ patches: [JSONValue], now: [JSONValue], used: Set<String>,
        removeFirst: Bool = false,
        add: (Int, JSONValue) -> Command, remove: (String) -> Command, move: (String, Int) -> Command,
        update: (String, [String: JSONValue], [String: JSONValue]) -> [Command], noteKey: String
    ) {
        var order = now.compactMap { $0["id"]?.stringValue }
        let wanted = patches.compactMap { $0["id"]?.stringValue }
        var kept = 0
        func removals() {
            for id in order where !wanted.contains(id) {
                if used.contains(id) {
                    kept += 1
                } else {
                    plan.commands.append(remove(id))
                }
            }
            order.removeAll { !wanted.contains($0) && !used.contains($0) }
        }
        if removeFirst { removals() }
        for patch in patches {
            guard let id = patch["id"]?.stringValue else { continue }
            if let old = now.first(where: { $0["id"]?.stringValue == id }) {
                plan.commands += update(id, patch.objectValue ?? [:], old.objectValue ?? [:])
            } else {
                plan.commands.append(add(order.count, patch))
                order.append(id)
            }
        }
        if !removeFirst { removals() }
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
        // A device or display this Mac lacks is kept: unavailable, never moved to another one.
        var notes = plan.notes
        var unavailable = 0
        var noDisplay = 0
        for (route, choice) in plan.displays {
            switch await store.storeRouteDisplay(route, choice) {
            case .success: if !hasDisplay(choice) { noDisplay += 1 }
            case .failure(let e): message = e.detailText
            }
        }
        if noDisplay > 0 { notes.append(String(format: loc("settings.transfer.unavailable.display"), noDisplay)) }
        for (patch, mapping) in plan.mappings {
            switch await store.storePatchMapping(patch, mapping) {
            case .success:
                if await !hasDevice(mapping) { unavailable += 1 }
            case .failure(let e): message = e.detailText
            }
        }
        if unavailable > 0 { notes.append(String(format: loc("settings.transfer.unavailable"), unavailable)) }
        message = notes.isEmpty ? nil : notes.joined(separator: " ")
        if !plan.displays.isEmpty { await store.refreshVideoOutputs() }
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

    /// Whether this Mac lists the display `choice` names now.
    private func hasDisplay(_ choice: RouteDisplayChoice) -> Bool {
        store.videoOutputs.displays.contains { $0.id == choice.display }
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
        let existing: [ModelObject]
        switch dropped.kind {
        case .audio: existing = model.patches
        case .network: existing = model.networkPatches
        case .route: existing = model.routes
        case .stage: existing = model.stages
        }
        let name = Self.distinctName(
            patch["name"]?.stringValue ?? "", among: existing.map { $0.raw["name"]?.stringValue ?? "" })
        patch.set("name", .string(name))
        let command: Command
        switch dropped.kind {
        case .audio: command = Self.addPatch(existing.count, patch)
        case .network: command = .addNetworkPatch(patch, index: existing.count)
        case .route:
            command = Command(
                .object(["type": .string("add_route"), "index": .int(Int64(existing.count)), "route": patch]))
        case .stage:
            // Its regions get ids of their own and no route: the routes are the other workspace's.
            let regions: [JSONValue] = (patch["regions"]?.arrayValue ?? []).map { region in
                var fresh = region
                fresh.set("id", .string(UUID().uuidString.lowercased()))
                fresh.remove("route")
                return fresh
            }
            patch.set("regions", .array(regions))
            command = Command(
                .object(["type": .string("add_stage"), "index": .int(Int64(existing.count)), "stage": patch]))
        }
        switch await store.send(command: command) {
        case .success: break
        case .failure(let e):
            message = e.detailText
            return false
        }
        var note: String?
        if let choice = dropped.display, dropped.kind == .route {
            switch await store.storeRouteDisplay(id, choice) {
            case .success:
                if !hasDisplay(choice) { note = String(format: loc("settings.transfer.unavailable.display"), 1) }
            case .failure(let e): note = e.detailText
            }
        }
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
