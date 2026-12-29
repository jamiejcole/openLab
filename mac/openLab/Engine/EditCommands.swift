// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// One editable cue property: core's `CueProperty`, the subset the UI sends.
/// Enum-like values (colour, continue mode) stay the engine's snake_case strings.
enum CueProperty: Hashable, Sendable {
    case name(String)
    /// The notes and their styled parts (core's `TextRun`s, as JSON) together; none: plain notes.
    case notes(String, runs: [JSONValue] = [])
    case color(String)
    /// The colour shown once the cue has been started (`none`: no second colour).
    case secondColor(String)
    case flagged(Bool)
    case armed(Bool)
    case autoLoad(Bool)
    case skipIfDisarmed(Bool)
    case preWait(Double)
    case postWait(Double)
    case continueMode(String)
    case target(ModelID?)
    /// `triggers { hotkey, hotkey_enabled, wall_clock, midi, timecode }`; the hotkey is a show-file hotkey
    /// object (`KeyChord.hotkeyJSON`). With `enabled` false the key is kept but starts nothing. The
    /// triggers are replaced whole: `wallClock`, `midi` or `timecode` nil sends none, which is a new cue's
    /// (off), so an edit of one trigger passes the cue's own others on (`InspectorEdit.setTriggers`).
    case triggers(
        hotkey: JSONValue?, enabled: Bool, wallClock: JSONValue? = nil, midi: JSONValue? = nil,
        timecode: JSONValue? = nil)
    case secondTrigger(String)
    case secondTriggerOnRelease(Bool)
    /// "Fade and stop others": on, `scope` (`peers`, `list`, `all`) and the fade time in seconds
    /// (0 to 24 h). Kept while off.
    case fadeAndStopOthers(enabled: Bool, scope: String, duration: Double)
    /// "Duck or boost others": on, the change in dB (-120 to +12; negative ducks) and the ramp time
    /// in seconds. Kept while off.
    case duckOthers(enabled: Bool, db: Double, duration: Double)
    /// The whole kind (a different audio file, say); never to or from a Group.
    case kind(JSONValue)
    /// Named fields of the cue's kind alone (`levels`, `curve`, `slices`, ...): the engine merges them
    /// into the kind it has now, so another client's edit to the rest of the kind is kept. Not `type`,
    /// `children` or `media`.
    case kindFields([String: JSONValue])
    /// An audio or video cue's file alone (an absolute path; the engine stores it relative to the
    /// show folder when inside it); nil clears it. Levels, routing, fades, slices and the stage stay.
    case media(String?)
    /// Network cues only: the network patch id, the OSC address pattern, and the arguments, each
    /// `{type: int|float|string|bool, value}` (core's `OscArg`).
    case destination(ModelID)
    case address(String)
    case args([JSONValue])
    /// Video cues only: the stage the picture is drawn on; nil is "none" (the cue is broken).
    case stage(ModelID?)
    /// Video and Text cues only: core's `BlendMode` (`normal`, `multiply`, ...).
    case blendMode(String)
    /// Group cues only: core's `GroupMode` (`type`: timeline, start_first_and_enter,
    /// start_first_and_go_to_next, playlist, start_random; `loop`/`shuffle` for a playlist only).
    case groupMode(type: String, loop: Bool, shuffle: Bool)
    /// Group cues only, whatever their mode: how a playlist blends its children.
    case crossfade(PlaylistCrossfade)
    /// Wait and Fade cues only: the action's length in seconds (0 to 24 h), without resending the
    /// whole kind.
    case duration(Double)
    /// Load cues only: the time the target is loaded to, in seconds (0 to 24 h).
    case loadToTime(Double)

    var json: JSONValue {
        func p(_ type: String, _ value: JSONValue) -> JSONValue { .object(["type": .string(type), "value": value]) }
        switch self {
        case .name(let v): return p("name", .string(v))
        case .notes(let v, let runs):
            var value: [String: JSONValue] = ["type": .string("notes"), "value": .string(v)]
            if !runs.isEmpty { value["runs"] = .array(runs) }
            return .object(value)
        case .color(let v): return p("color", .string(v))
        case .secondColor(let v): return p("second_color", .string(v))
        case .flagged(let v): return p("flagged", .bool(v))
        case .armed(let v): return p("armed", .bool(v))
        case .autoLoad(let v): return p("auto_load", .bool(v))
        case .skipIfDisarmed(let v): return p("skip_if_disarmed", .bool(v))
        case .preWait(let v): return p("pre_wait", .double(v))
        case .postWait(let v): return p("post_wait", .double(v))
        case .continueMode(let v): return p("continue_mode", .string(v))
        case .target(let v): return p("target", v.map { .string($0.raw) } ?? .null)
        case .triggers(let hotkey, let enabled, let wallClock, let midi, let timecode):
            var value: [String: JSONValue] = ["hotkey": hotkey ?? .null, "hotkey_enabled": .bool(enabled)]
            if let wallClock { value["wall_clock"] = wallClock }
            if let midi { value["midi"] = midi }
            if let timecode { value["timecode"] = timecode }
            return p("triggers", .object(value))
        case .secondTrigger(let v): return p("second_trigger", .string(v))
        case .secondTriggerOnRelease(let v): return p("second_trigger_on_release", .bool(v))
        case .fadeAndStopOthers(let enabled, let scope, let duration):
            return p(
                "fade_and_stop_others",
                .object(["enabled": .bool(enabled), "scope": .string(scope), "duration": .double(duration)]))
        case .duckOthers(let enabled, let db, let duration):
            return p(
                "duck_others", .object(["enabled": .bool(enabled), "db": .double(db), "duration": .double(duration)]))
        case .kind(let v): return p("kind", v)
        case .kindFields(let v): return p("kind_fields", .object(v))
        case .media(let v): return p("media", v.map { .string($0) } ?? .null)
        case .destination(let v): return p("destination", .string(v.raw))
        case .address(let v): return p("address", .string(v))
        case .args(let v): return p("args", .array(v))
        case .stage(let v): return p("stage", v.map { .string($0.raw) } ?? .null)
        case .blendMode(let v): return p("blend_mode", .string(v))
        case .groupMode(let type, let loop, let shuffle):
            var mode: [String: JSONValue] = ["type": .string(type)]
            if type == "playlist" {
                mode["loop"] = .bool(loop)
                mode["shuffle"] = .bool(shuffle)
            }
            return p("group_mode", .object(mode))
        case .crossfade(let v): return p("crossfade", v.json)
        case .duration(let v): return p("duration", .double(v))
        case .loadToTime(let v): return p("load_to_time", .double(v))
        }
    }
}

/// Core's `PlaylistCrossfade`, stored beside a group's mode (a group without the key has the default).
struct PlaylistCrossfade: Hashable, Sendable, Codable {
    struct Point: Hashable, Sendable, Codable {
        var t: Double
        var v: Double
    }

    /// Core's `CurveShape`.
    struct Shape: Hashable, Sendable, Codable {
        var type = "s_curve"
        var parameter = 1.0
        var points: [Point] = []
    }

    /// One side: its curve, and where in the crossfade's time it begins and ends (parts of it).
    struct Side: Hashable, Sendable, Codable {
        var shape = Shape()
        var start = 0.0
        var end = 1.0
    }

    var on = false
    var duration = 3.0
    var fadeOut = Side()
    var fadeIn = Side()

    enum CodingKeys: String, CodingKey {
        case on, duration
        case fadeOut = "fade_out"
        case fadeIn = "fade_in"
    }
}

extension PlaylistCrossfade {
    /// A group's `crossfade` key as the engine sends it, whole; absent: the default.
    init(json: JSONValue?) {
        let decoded = json.flatMap { value in
            (try? JSONEncoder().encode(value)).flatMap { try? JSONDecoder().decode(Self.self, from: $0) }
        }
        self = decoded ?? Self()
    }

    var json: JSONValue {
        func side(_ s: Side) -> JSONValue {
            .object([
                "shape": .object([
                    "type": .string(s.shape.type), "parameter": .double(s.shape.parameter),
                    "points": .array(s.shape.points.map { .object(["t": .double($0.t), "v": .double($0.v)]) }),
                ]),
                "start": .double(s.start), "end": .double(s.end),
            ])
        }
        return .object([
            "on": .bool(on), "duration": .double(duration), "fade_out": side(fadeOut), "fade_in": side(fadeIn),
        ])
    }
}

/// A key of the workspace key map (`settings.hotkeys`): core's `TransportKey`. The transport and
/// selected-cue keys come first, then the cue-editing keys, in the engine's field order.
enum WorkspaceKey: String, CaseIterable, Hashable, Sendable {
    case go
    case pauseAll = "pause_all"
    case resumeAll = "resume_all"
    case loadSelected = "load_selected"
    case pauseResumeSelected = "pause_resume_selected"
    case previewSelected = "preview_selected"
    case panicSelected = "panic_selected"
    case editNumber = "edit_number"
    case editName = "edit_name"
    case editNotes = "edit_notes"
    case editTarget = "edit_target"
    case editPreWait = "edit_pre_wait"
    case editDuration = "edit_duration"
    case editPostWait = "edit_post_wait"
    case cycleContinue = "cycle_continue"
    case toggleFlag = "toggle_flag"
    case cycleTargetType = "cycle_target_type"
    case auditionGo = "audition_go"
    case auditionPreview = "audition_preview"
}

/// The on/off switches of the workspace settings that are the engine's to store (`WorkspaceSetting`
/// variants of the same names). A show file that never said has `fallback`.
enum WorkspaceSwitch: String, CaseIterable, Sendable {
    case autoNumberNewCues = "auto_number_new_cues"
    case lockPlayhead = "lock_playhead"
    case goNeedsKeyUp = "go_needs_key_up"
    case oscEnabled = "osc_enabled"
    case copyMediaOnAdd = "copy_media_on_add"
    /// Whether the engine's show log records the OSC messages received, and those this
    /// workspace's Network cues send (the Logs page's ticks; off until asked, as in QLab).
    case logOscIn = "log_osc_in"
    case logOscOut = "log_osc_out"
    /// The same for MIDI arriving from input devices and sent by this workspace's MIDI cues.
    case logMidiIn = "log_midi_in"
    case logMidiOut = "log_midi_out"
    /// Whether the engine writes a recovery copy of the workspace after changes (the interval
    /// is an app preference).
    case autosave
    /// The three backup rules: an automatic copy beside the show file with each autosave, one
    /// before each save, and thinning of the folder.
    case backupAutomatically = "backup_automatically"
    case backupBeforeSaving = "backup_before_saving"
    case rotateBackups = "rotate_backups"
    /// Active Cues lists the newest cue at the top (off: at the bottom, as the cues started).
    case activeCuesNewestTop = "active_cues_newest_top"

    var fallback: Bool {
        ![.goNeedsKeyUp, .logOscIn, .logOscOut, .logMidiIn, .logMidiOut, .activeCuesNewestTop].contains(self)
    }

    /// The switch in `model`, or its default while the show has no word on it; nil without a show.
    func isOn(in model: WorkspaceModel?) -> Bool? {
        guard let settings = model?.settings else { return nil }
        return settings[rawValue].map { $0 == .bool(true) } ?? fallback
    }
}

extension Command {
    /// `SetWorkspaceSetting` for the port this workspace listens on for OSC.
    static func setOscPort(_ port: UInt16) -> Command {
        let setting = JSONValue.object(["type": .string("osc_port"), "value": .int(Int64(port))])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }

    /// `SetWorkspaceSetting` for the UDP port this workspace takes plain text on.
    static func setOscTextPort(_ port: UInt16) -> Command {
        let setting = JSONValue.object(["type": .string("osc_text_port"), "value": .int(Int64(port))])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }

    /// `SetWorkspaceSetting` for one switch.
    static func setSwitch(_ item: WorkspaceSwitch, _ on: Bool) -> Command {
        let setting = JSONValue.object(["type": .string(item.rawValue), "value": .bool(on)])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }
}

extension WorkspaceStore {
    /// The workspace's switch, or its default while the show has no word on it; nil until the
    /// show is in.
    func isOn(_ item: WorkspaceSwitch) -> Bool? { item.isOn(in: model) }
}

/// How large a cue list's rows are drawn (`settings.cue_list_row_size`, core's `RowSize`): QLab 5's
/// small, medium and large display sizes. A show that never said is medium.
enum RowSize: String, CaseIterable, Sendable {
    case small, medium, large
}

extension Command {
    /// `SetWorkspaceSetting { cue_list_row_size }`: undoable like every setting.
    static func setCueListRowSize(_ size: RowSize) -> Command {
        let setting = JSONValue.object(["type": .string("cue_list_row_size"), "value": .string(size.rawValue)])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }

    /// `SetWorkspaceSetting { cart_tile_size }`: the size of every cart's tiles; undoable like every setting.
    static func setCartTileSize(_ size: RowSize) -> Command {
        let setting = JSONValue.object(["type": .string("cart_tile_size"), "value": .string(size.rawValue)])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }
}

extension WorkspaceStore {
    /// The workspace's row size; medium while the show has no word on it (or one this app does not know).
    var cueListRowSize: RowSize {
        model?.settings["cue_list_row_size"]?.stringValue.flatMap(RowSize.init(rawValue:)) ?? .medium
    }
}

extension Command {
    /// `SetWorkspaceSetting { toolbox_order }`: the Toolbox's rows, undoable like every setting.
    static func setToolboxOrder(_ order: [NewCueKind]) -> Command {
        let names = ToolboxOrder.stored(order).map(JSONValue.string)
        let setting = JSONValue.object(["type": .string("toolbox_order"), "value": .array(names)])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }
}

extension WorkspaceStore {
    /// The Toolbox's rows in the workspace's order (the default while the show has no word on it).
    var toolboxOrder: [NewCueKind] {
        ToolboxOrder.resolve(model?.settings["toolbox_order"]?.arrayValue?.compactMap(\.stringValue) ?? [])
    }
}

extension Command {
    /// `SetWorkspaceSetting { hotkey { key, value } }`: one key of the map; nil clears it. The
    /// engine refuses Esc, Up/Down with any modifiers, a key already in the map and a cue's hotkey
    /// (`command_refused`, the message names the clash).
    static func setWorkspaceKey(_ key: WorkspaceKey, _ hotkey: JSONValue?) -> Command {
        let setting = JSONValue.object([
            "type": .string("hotkey"), "key": .string(key.rawValue), "value": hotkey ?? .null,
        ])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }

    /// `SetWorkspaceSetting` of one number: `panic_duration` (0 to 60 s) or `min_go_interval`
    /// (0 to 10 s). The engine refuses a value out of range.
    static func setWorkspaceNumber(_ type: String, _ value: Double) -> Command {
        let setting = JSONValue.object(["type": .string(type), "value": .double(value)])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }

    /// `SetWorkspaceSetting { new_cues_auto_load }`: cues made from now on auto-load (existing cues
    /// keep theirs).
    static func setNewCuesAutoLoad(_ on: Bool) -> Command {
        let setting = JSONValue.object(["type": .string("new_cues_auto_load"), "value": .bool(on)])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }

    /// `SetWorkspaceSetting { hotkeys { value } }`: the whole key map in one undo step (a swap,
    /// or Reset). `hotkeys` is the `settings.hotkeys` object with every key, null for none.
    static func setKeyMap(_ hotkeys: JSONValue) -> Command {
        let setting = JSONValue.object(["type": .string("hotkeys"), "value": hotkeys])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }

    /// `SetWorkspaceSetting { audition { row } }`: where one kind of auditioned output goes (PB-09).
    /// The engine refuses a patch or stage the workspace does not have.
    static func setAudition(_ row: AuditionRow, _ value: AuditionValue) -> Command {
        let choice = JSONValue.object(["type": .string(row.rawValue), "value": value.json])
        let setting = JSONValue.object(["type": .string("audition"), "row": choice])
        return Command(.object(["type": .string("set_workspace_setting"), "setting": setting]))
    }

    /// `SetPatchProperty` of one property of a patch, as the engine takes it.
    static func setPatchProperty(_ patch: ModelID, _ property: [String: JSONValue]) -> Command {
        Command(
            .object([
                "type": .string("set_patch_property"), "id": .string(patch.raw), "property": .object(property),
            ]))
    }

    /// `SetPatchProperty { output_name }`: what cue output `output` is called (empty: its number).
    static func setPatchOutputName(_ patch: ModelID, output: Int, name: String) -> Command {
        setPatchProperty(
            patch, ["type": .string("output_name"), "output": .int(Int64(output)), "value": .string(name)])
    }

    /// `SetPatchProperty { channel_count }`: how many cue outputs the patch has (1 to 128).
    static func setPatchOutputCount(_ patch: ModelID, _ count: Int) -> Command {
        setPatchProperty(patch, ["type": .string("channel_count"), "value": .int(Int64(count))])
    }

    /// `SetPatchProperty` of a patch's main level (`output` nil) or one output's level, in dB (-120 is
    /// silence). The engine puts it within the workspace volume limits.
    static func setPatchLevel(_ patch: ModelID, output: Int?, db: Double) -> Command {
        var property: [String: JSONValue] = ["value": .double(db)]
        if let output {
            property["type"] = .string("output_level")
            property["output"] = .int(Int64(output))
        } else {
            property["type"] = .string("master_db")
        }
        return setPatchProperty(patch, property)
    }

    /// `RenameWorkspace { name }`: the show title, undoable. At most 1024 Unicode scalars; a newline
    /// is allowed, other control characters are not; the engine refuses anything
    /// else.
    static func renameWorkspace(_ name: String) -> Command {
        Command(.object(["type": .string("rename_workspace"), "name": .string(name)]))
    }

    /// `AddCueList { index, id, name }`: a new empty list (CL-01). The client makes the id.
    static func addCueList(id: ModelID, name: String, index: Int) -> Command {
        Command(
            .object([
                "type": .string("add_cue_list"), "index": .int(Int64(index)), "id": .string(id.raw),
                "name": .string(name),
            ]))
    }

    /// `RenameCueList { id, name }`.
    static func renameCueList(id: ModelID, name: String) -> Command {
        Command(.object(["type": .string("rename_cue_list"), "id": .string(id.raw), "name": .string(name)]))
    }

    /// `SetCueListNumber { id, number }`: a list's number, or none (`nil`). Undoable; the engine refuses an
    /// empty number, an odd one and one another list holds.
    static func setCueListNumber(id: ModelID, number: String?) -> Command {
        Command(
            .object([
                "type": .string("set_cue_list_number"), "id": .string(id.raw),
                "number": number.map { .string($0) } ?? .null,
            ]))
    }

    /// `SetCueListTimecode { id, timecode }`: the list's whole timecode settings (show-file `timecode`
    /// object, docs/file-format.md). Undoable; the engine refuses a value out of range.
    static func setCueListTimecode(id: ModelID, timecode: JSONValue) -> Command {
        Command(
            .object(["type": .string("set_cue_list_timecode"), "id": .string(id.raw), "timecode": timecode]))
    }

    /// `SetCueListProperty { id, property }`: one of a list's or cart's own settings, a cue's property judged
    /// as on a cue; the engine refuses one a list has not (a wait, a target).
    static func setCueListProperty(_ id: ModelID, _ property: CueProperty) -> Command {
        Command(
            .object(["type": .string("set_cue_list_property"), "id": .string(id.raw), "property": property.json]))
    }

    /// `MoveCueList { id, index }`: a list or cart to `index` among them, counted without the moved one.
    static func moveCueList(id: ModelID, index: Int) -> Command {
        Command(.object(["type": .string("move_cue_list"), "id": .string(id.raw), "index": .int(Int64(index))]))
    }

    /// `AddCart { index, id, name, grid }`: a new empty cart (CL-04), 1 to 15 rows and columns. The client
    /// makes the id.
    static func addCart(id: ModelID, name: String, index: Int, grid: CartGrid) -> Command {
        Command(
            .object([
                "type": .string("add_cart"), "index": .int(Int64(index)), "id": .string(id.raw),
                "name": .string(name), "grid": grid.json,
            ]))
    }

    /// `SetCartGrid { id, grid }`: a cart's rows and columns; the engine refuses a size out of 1 to 15 and
    /// one that would leave a cue's tile off the grid.
    static func setCartGrid(id: ModelID, grid: CartGrid) -> Command {
        Command(.object(["type": .string("set_cart_grid"), "id": .string(id.raw), "grid": grid.json]))
    }

    /// `MoveCartCue { id, to }`: a cart's cue to an empty tile; the engine refuses a tile another cue holds.
    static func moveCartCue(_ id: ModelID, to tile: CartPosition) -> Command {
        Command(.object(["type": .string("move_cart_cue"), "id": .string(id.raw), "to": tile.json]))
    }

    /// `SwapCartCues { a, b }`: two cues of one cart swap tiles.
    static func swapCartCues(_ a: ModelID, _ b: ModelID) -> Command {
        Command(.object(["type": .string("swap_cart_cues"), "a": .string(a.raw), "b": .string(b.raw)]))
    }

    /// `RemoveCueList { id }`: a list or cart with its cues; the engine refuses the last list that is not a cart.
    static func removeCueList(id: ModelID) -> Command {
        Command(.object(["type": .string("remove_cue_list"), "id": .string(id.raw)]))
    }

    /// `SetCueProperty { id, property }`.
    static func setProperty(_ id: ModelID, _ property: CueProperty) -> Command {
        Command(.object(["type": .string("set_cue_property"), "id": .string(id.raw), "property": property.json]))
    }

    /// `SetCueNumbers` clearing the number of each cue (one undo step).
    static func clearNumbers(_ ids: [ModelID]) -> Command {
        Command(
            .object([
                "type": .string("set_cue_numbers"),
                "numbers": .array(ids.map { .object(["id": .string($0.raw), "number": .null]) }),
            ]))
    }

    /// `SetCueNumbers` for one cue; nil clears the number.
    static func setNumber(_ id: ModelID, _ number: String?) -> Command {
        let entry = JSONValue.object(["id": .string(id.raw), "number": number.map { .string($0) } ?? .null])
        return Command(.object(["type": .string("set_cue_numbers"), "numbers": .array([entry])]))
    }
}
