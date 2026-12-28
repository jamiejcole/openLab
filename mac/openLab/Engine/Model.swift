// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A model id (cue, list, patch, workspace): the engine's UUID string, kept verbatim so a
/// re-encoded message equals what the engine sent.
struct ModelID: Hashable, Sendable, Codable, ExpressibleByStringLiteral, CustomStringConvertible {
    let raw: String
    init(_ raw: String) { self.raw = raw }
    init(stringLiteral value: String) { raw = value }
    init(from decoder: Decoder) throws { raw = try decoder.singleValueContainer().decode(String.self) }
    func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(raw)
    }
    var description: String { raw }

    /// The id a Network cue's destination holds when the inspector's "no patch" is chosen. No patch
    /// has it, so the engine shows the cue broken (`network_patch_missing`) and it never sends.
    static let unpatched = ModelID("00000000-0000-0000-0000-000000000000")
}

/// A model object the UI only needs the id of for now (patches, network patches).
struct ModelObject: Hashable, Sendable, Decodable {
    let id: ModelID
    let raw: JSONValue
    init(id: ModelID, raw: JSONValue) {
        self.id = id
        self.raw = raw
    }
    init(from decoder: Decoder) throws {
        let v = try JSONValue(from: decoder)
        guard let id = v["id"]?.stringValue else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "no id"))
        }
        self.id = ModelID(id)
        raw = v
    }
}

/// What the cues on a network patch send (docs/file-format.md section 4.5 `message`, absent: OSC).
enum NetworkMessageType: String, CaseIterable, Sendable {
    case osc, text, hex

    init(patch: JSONValue) {
        self = patch["message"]?.stringValue.flatMap(NetworkMessageType.init(rawValue:)) ?? .osc
    }

    /// What a new line typed or pasted in a message is stored as: a text goes out as it is stored.
    static func lines(_ text: String) -> String {
        ["\r\n", "\r", "\u{2028}", "\u{2029}"].reduce(text) {
            $0.replacingOccurrences(of: $1, with: "\n", options: .literal)
        }
    }
}

/// A cue. `raw` is the engine's cue object without the group's `kind.children`, which are held as
/// `children` so the tree can be edited by id.
struct Cue: Hashable, Sendable, Decodable {
    let id: ModelID
    var raw: JSONValue
    var children: [Cue]
    /// What a Network cue's patch sends, kept here by the model (`WorkspaceModel.retype`) and never sent: a
    /// text or hex cue has no length and no fade, whatever its `raw` keeps for an OSC patch.
    var sends: NetworkMessageType = .osc

    var number: String? { raw["number"]?.stringValue }
    var name: String { raw["name"]?.stringValue ?? "" }
    var kindType: String { raw["kind"]?["type"]?.stringValue ?? "" }
    /// CL-04: the cue's tile when it is a cue of a cart; nil anywhere else.
    var cartPosition: CartPosition? {
        guard case .int(let row) = raw["cart_position"]?["row"], case .int(let column) = raw["cart_position"]?["column"]
        else { return nil }
        return CartPosition(row: Int(row), column: Int(column))
    }
    /// An Audio or Video cue: its target is a file (`media`), not a cue.
    var takesFile: Bool { kindType == "audio" || kindType == "video" }
    /// A Video or Text cue: it draws a picture on a stage, placed by the Geometry tab and moved by Fade cues.
    var hasPicture: Bool { kindType == "video" || kindType == "text" }
    /// The cue has sound with levels and an output patch of its own: an Audio or Mic cue, or a Video
    /// cue whose movie, as probed (`media`), has an audio track. A still, a movie without sound and a
    /// file not probed yet have none.
    func sounds(_ media: CueMediaDuration?) -> Bool {
        kindType == "audio" || kindType == "mic" || kindType == "video" && media?.hasSound == true
    }
    /// The post-wait the cue runs with: a Wait cue's is its duration (core's `effective_post_wait`).
    var postWait: Double {
        kindType == "wait" ? raw["kind"]?["duration"]?.doubleValue ?? 0 : raw["post_wait"]?.doubleValue ?? 0
    }

    /// The name to show (core's `display_name`): the user's name if set, else an Audio or Video
    /// cue's file name with its extension (last `/` component, as stored), else empty. Editing
    /// writes `name`.
    var displayName: String {
        let typed = name
        if !typed.isEmpty { return typed }
        // A Text cue is named after its text's first line, as far as a name goes (core's `text_cue_name`).
        if kindType == "text" {
            return firstLineOfText
        }
        // A Timecode cue is named after the time it starts at.
        if kindType == "timecode", let spec = TimecodeSpec(kind: raw["kind"]) { return spec.startLabel }
        guard kindType == "audio" || kindType == "video", let media = raw["kind"]?["media"]?.stringValue else {
            return ""
        }
        // Split on scalars, as core splits on the byte: "/" followed by a combining mark is still a separator.
        var scalars = Substring(media).unicodeScalars
        while scalars.last == "/" { scalars = scalars.dropLast() }
        let name = scalars.split(separator: "/", omittingEmptySubsequences: false).last ?? Substring.UnicodeScalarView()
        return String(name)
    }

    /// The first line of a Text cue's words, or of a Network cue's text or hex message, as far as a name goes.
    private var firstLineOfText: String {
        // Scalars, as core: "\r\n" is one Character but two scalars, and the cut is at 64 scalars.
        let scalars = (raw["kind"]?["text"]?.stringValue ?? "").unicodeScalars
        let line =
            scalars.split(separator: "\n", maxSplits: 1, omittingEmptySubsequences: false).first ?? scalars[...]
        var out = String.UnicodeScalarView()
        out.append(contentsOf: line.prefix(64))
        return String(out)
    }

    /// Kinds whose default name is the kind and the name of the cue they act on (QLab 5, manual pp.
    /// 93, 126: Fade, Start, Stop, Pause, Load, Reset, Devamp, Go To, Target, Arm, Disarm).
    static let namedAfterTarget: Set<String> = [
        "fade", "start", "stop", "pause", "load", "reset", "go_to", "target", "arm", "disarm", "devamp",
    ]

    /// The default name of an unnamed cue that acts on another: its kind and the target's shown name
    /// ("fade and stop ..." for a Fade that stops its target), empty when the cue has no such name
    /// or its target is missing. `lookup` finds a cue by id. Never stored: it follows the target.
    func targetDefaultName(lookup: (ModelID) -> Cue?) -> String {
        targetDefaultName(lookup: lookup, depth: 0)
    }

    private func targetDefaultName(lookup: (ModelID) -> Cue?, depth: Int) -> String {
        // A Wait reads its length and a Network cue its message (QLab 5, manual p. 93).
        if name.isEmpty, kindType == "wait" {
            return String(format: loc("cue.name.wait"), CueTime.running(raw["kind"]?["duration"]?.doubleValue ?? 0))
        }
        // A Timecode cue's is its start time, the hint in the name field.
        if name.isEmpty, kindType == "timecode", let spec = TimecodeSpec(kind: raw["kind"]) { return spec.startLabel }
        // A MIDI cue reads what it sends ("MIDI note on"), as QLab's name hint does.
        if name.isEmpty, kindType == "midi", let spec = MidiCueSpec(kind: raw["kind"]) { return spec.summary }
        if name.isEmpty, kindType == "network" {
            if sends != .osc { return firstLineOfText }
            let address = raw["kind"]?["address"]?.stringValue ?? ""
            return address.isEmpty
                ? "" : NetworkMessage.format(address: address, args: raw["kind"]?["args"]?.arrayValue ?? [])
        }
        // One aimed at a patch keeps its cue target for later but is not named after it.
        guard name.isEmpty, Self.namedAfterTarget.contains(kindType), depth < 8, !PatchTarget.isPatch(self),
            let id = raw["kind"]?["target"]?.stringValue.map({ ModelID($0) }), let target = lookup(id)
        else { return "" }
        var shown = target.displayName
        if shown.isEmpty { shown = target.targetDefaultName(lookup: lookup, depth: depth + 1) }
        if shown.isEmpty { shown = CueKindStyle.kindLabel(target.kindType) }
        let stops = kindType == "fade" && raw["kind"]?["stop_target_when_done"] == .bool(true)
        return String(
            format: loc(stops ? "cue.name.fadeAndStop" : "cue.name.afterTarget"),
            CueKindStyle.kindLabel(kindType).lowercased(), shown)
    }

    /// Whether the name this cue shows follows one of `ids`: one of them is further along its chain
    /// of targets (a default name is made from its target's, which may be a default name too).
    func followsName(of ids: Set<ModelID>, lookup: (ModelID) -> Cue?) -> Bool {
        var seen: Set<ModelID> = [id]
        var next = raw["kind"]?["target"]?.stringValue.map { ModelID($0) }
        while let t = next, seen.insert(t).inserted {
            if ids.contains(t) { return true }
            guard let target = lookup(t), Self.namedAfterTarget.contains(target.kindType) else { return false }
            next = target.raw["kind"]?["target"]?.stringValue.map { ModelID($0) }
        }
        return false
    }

    /// The name every surface shows for the cue (list, standby, Find, messages): its own name, an
    /// Audio cue's file name, else the default name of a cue that acts on another; empty for none.
    func shownName(lookup: (ModelID) -> Cue?) -> String {
        let own = displayName
        return own.isEmpty ? targetDefaultName(lookup: lookup) : own
    }

    /// `shownName`, or the kind's label when that is empty.
    func listName(lookup: (ModelID) -> Cue?) -> String {
        let shown = shownName(lookup: lookup)
        // A Text cue with no text has no name, in the list as here (core's `display_name`).
        return shown.isEmpty && kindType != "text" ? CueKindStyle.kindLabel(kindType) : shown
    }

    init(from decoder: Decoder) throws {
        try self.init(json: try JSONValue(from: decoder))
    }

    init(json: JSONValue) throws {
        guard case .object(var o) = json, let id = o["id"]?.stringValue else {
            throw DecodingError.dataCorrupted(.init(codingPath: [], debugDescription: "cue has no id"))
        }
        self.id = ModelID(id)
        children = []
        if case .object(var kind)? = o["kind"], let kids = kind.removeValue(forKey: "children") {
            children = try (kids.arrayValue ?? []).map { try Cue(json: $0) }
            o["kind"] = .object(kind)
        }
        raw = .object(o)
    }
}

/// Which clock paces a Video cue (QLab 5 manual p. 211), as its kind's `clock` stores it; a kind
/// without the key follows the video clock.
enum VideoClock: String, CaseIterable, Sendable {
    case video, audio

    init(kind: JSONValue?) { self = kind?["clock"]?.stringValue.flatMap(VideoClock.init(rawValue:)) ?? .video }
}

/// An audio cue's media lengths in seconds (`media_duration`): each nil when not known (not
/// probed, missing, unplayable; `trimmed` and `duration` also when its slices cannot play).
/// `duration` counts the slices' play counts and is nil when one loops until devamped. Runtime data
/// from the engine's probes, not part of the cue.
struct CueMediaDuration: Hashable, Sendable, Decodable {
    let cue: ModelID
    let file: Double?
    let trimmed: Double?
    let duration: Double?
    /// How many channels the probed file has, as the engine sent it (nil: not known).
    let channels: Int?
    /// A Video cue's file as its probe read it (nil for an Audio cue, or not known).
    var picture: PictureFormat? = nil
    /// An Audio cue's file as its probe read it (nil for a Video cue, or not known).
    var audioFile: AudioFileFormat? = nil
    /// The audio tracks of a Video cue's movie, in file order (nil: it has no sound, or the cue is
    /// not a Video cue with a probed movie).
    var audioTracks: [AudioTrackFormat]? = nil
    /// Which of `audioTracks` the cue plays, from 0; `channels` is that track's.
    var audioTrack: Int? = nil

    enum CodingKeys: String, CodingKey {
        case cue, file, trimmed, duration, channels, picture
        case audioFile = "audio_file"
        case audioTracks = "audio_tracks"
        case audioTrack = "audio_track"
    }

    /// A Video cue's movie has an audio track.
    var hasSound: Bool { audioTracks?.isEmpty == false }

    /// The length the Duration column and field show: the cue's own `duration`, or for a cue that loops
    /// until devamped (none sent) one pass through its slices, so it never reads as an unprobed file.
    var shownDuration: Double? { duration ?? trimmed }

    /// The matrix rows this file gives: `channels` when it is a count a file can have, else nil. The
    /// engine only sends 1 to 64; anything else from a peer is treated as not known.
    var fileChannels: Int? {
        channels.flatMap { (1...LevelSet.maxInputs).contains($0) ? $0 : nil }
    }
}

/// A Video cue's file as the engine's probe read it: a video (`type` "video": codec `h264`, `hevc`,
/// `prores`, `hap`, `hap_alpha` or `hap_q`, frame rate and length) or a still (`type` "still":
/// format `png`, `jpeg` or `tiff`), each with its pixel size.
struct PictureFormat: Hashable, Sendable, Decodable {
    let type: String
    let codec: String?
    let format: String?
    let width: Int
    let height: Int
    let fps: Double?
    let duration: Double?
}

/// An Audio cue's file as the engine's probe read it: its codec's short name (`pcm`, `pcm_float`,
/// `flac`, `alac`, `aac`, `mp1`, `mp2`, `mp3`, `vorbis`, `opus`, `other`), channel count and sample rate.
struct AudioFileFormat: Hashable, Sendable, Decodable {
    let codec: String
    let channels: Int
    let sampleRate: Int

    enum CodingKeys: String, CodingKey {
        case codec, channels
        case sampleRate = "sample_rate"
    }
}

/// One audio track of a movie as the engine's probe read it: its sample format's four-character
/// code (`mp4a`, `lpcm`, ...), channel count and sample rate.
struct AudioTrackFormat: Hashable, Sendable, Decodable {
    let codec: String
    let channels: Int
    let sampleRate: Int

    enum CodingKeys: String, CodingKey {
        case codec, channels
        case sampleRate = "sample_rate"
    }
}

struct CueList: Hashable, Sendable, Decodable {
    let id: ModelID
    var name: String
    /// The list's number (a cue list has one as a cue does); nil: none.
    var number: String?
    var cues: [Cue]
    /// TRG-04: how the list follows incoming timecode, the show-file `timecode` object as sent; nil: a
    /// new list's (not synced).
    var timecode: JSONValue? = nil
    /// CL-04: the grid of a cart; nil: a cue list.
    var cart: CartGrid? = nil
    /// The list's or cart's own settings (notes, colour, flag, armed, auto-load, triggers and the options
    /// beside them), the show-file `settings` object as sent; nil: a new list's.
    var settings: JSONValue? = nil

    var isCart: Bool { cart != nil }
}

/// CL-04: a cart's grid, rows and columns each 1 to 15 (show-file `cart`).
struct CartGrid: Hashable, Sendable, Codable {
    var rows: Int
    var columns: Int

    var json: JSONValue { .object(["rows": .int(Int64(rows)), "columns": .int(Int64(columns))]) }
}

/// CL-04: a cue's tile in its cart, row and column each from 1 (show-file `cart_position`).
struct CartPosition: Hashable, Sendable, Codable {
    var row: Int
    var column: Int

    var json: JSONValue { .object(["row": .int(Int64(row)), "column": .int(Int64(column))]) }
}

/// The mirrored show: what `snapshot.workspace` holds.
struct WorkspaceModel: Sendable, Decodable {
    var id: ModelID
    var name: String
    var settings: JSONValue
    var patches: [ModelObject]
    var networkPatches: [ModelObject]
    /// TRG-02 / CT-31: the MIDI patches (`{id, name, device}`); absent from a workspace with none.
    var midiPatches: [ModelObject] = []
    /// CT-02: the audio input patches (`{id, name, device}`, `device` `{type: none | system}` or
    /// `{type: named, name}`); absent from a workspace with none.
    var inputPatches: [ModelObject] = []
    /// VID-01: the video output routes (`{id, name, width, height, rotation, scaling}`); absent
    /// from a workspace with none.
    var routes: [ModelObject] = []
    /// VID-01: the video stages (`{id, name, width, height, keep_black, layer, regions}`, each
    /// region `{id, route?, x, y, width, height}`); absent from a workspace with none.
    var stages: [ModelObject] = []
    var cueLists: [CueList]
    /// The names of stages removed since this model was read (not part of the wire model), so a
    /// cue left on one can say which stage it misses.
    var formerStageNames: [ModelID: String] = [:]

    enum CodingKeys: String, CodingKey {
        case id, name, settings, patches, routes, stages
        case networkPatches = "network_patches"
        case midiPatches = "midi_patches"
        case inputPatches = "input_patches"
        case cueLists = "cue_lists"
    }

    /// The hotkey object of `key` in `settings.hotkeys` (docs/file-format.md section 4.2); nil
    /// when the key has none (null) or the engine's map predates it (format v4 had no
    /// selected-cue keys).
    func hotkey(_ key: WorkspaceKey) -> JSONValue? {
        guard let value = settings["hotkeys"]?[key.rawValue], value != .null else { return nil }
        return value
    }

    /// Where auditioned cues go (`settings.audition`), each absent row at its default.
    var audition: AuditionOutputs { AuditionOutputs(json: settings["audition"]) }

    func shownName(_ cue: Cue) -> String { cue.shownName(lookup: { targetCue($0) }) }
    func listName(_ cue: Cue) -> String { cue.listName(lookup: { targetCue($0) }) }

    /// Every cue of every list, groups' children included (the footer's count).
    var cueCount: Int {
        func count(_ cues: [Cue]) -> Int { cues.reduce(0) { $0 + 1 + count($1.children) } }
        return cueLists.reduce(0) { $0 + count($1.cues) }
    }

    /// The cue with `id` anywhere in any list.
    func cue(_ id: ModelID) -> Cue? {
        func find(_ cues: [Cue]) -> Cue? {
            for c in cues {
                if c.id == id { return c }
                if let hit = find(c.children) { return hit }
            }
            return nil
        }
        for l in cueLists { if let hit = find(l.cues) { return hit } }
        return nil
    }

    /// What a cue's target `id` names: the cue, else the cue list or cart as a stand-in cue that holds its
    /// cues as a Group does (`ListAsCue`); nil when it is gone.
    func targetCue(_ id: ModelID) -> Cue? {
        cue(id) ?? listStandIn(id)
    }

    /// The cue list or cart `id` as a stand-in cue that holds its cues; nil when there is none.
    func listStandIn(_ id: ModelID) -> Cue? {
        guard let list = cueLists.first(where: { $0.id == id }), var stand = ListAsCue.cue(list) else { return nil }
        stand.children = list.cues
        return stand
    }

    /// The number `target` (of `targetCue`) is shown and typed by; none for a cue list or cart whose number a cue
    /// has too, since typed it means the cue (Q1900): the list is shown by its name.
    func targetNumber(_ target: Cue) -> String? {
        guard let number = target.number, !number.isEmpty else { return nil }
        return ListAsCue.isList(target) && cue(number: number) != nil ? nil : number
    }

    /// What a typed target number names: the cue that has it, else the cue list or cart (Q1900).
    func targetCue(number: String) -> Cue? {
        cue(number: number) ?? cueLists.first { $0.number == number }.flatMap { targetCue($0.id) }
    }
}

extension WorkspaceModel {
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(ModelID.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        settings = try c.decode(JSONValue.self, forKey: .settings)
        patches = try c.decode([ModelObject].self, forKey: .patches)
        networkPatches = try c.decode([ModelObject].self, forKey: .networkPatches)
        midiPatches = try c.decodeIfPresent([ModelObject].self, forKey: .midiPatches) ?? []
        inputPatches = try c.decodeIfPresent([ModelObject].self, forKey: .inputPatches) ?? []
        routes = try c.decodeIfPresent([ModelObject].self, forKey: .routes) ?? []
        stages = try c.decodeIfPresent([ModelObject].self, forKey: .stages) ?? []
        cueLists = try c.decode([CueList].self, forKey: .cueLists)
        if !networkMessageTypes.isEmpty { _ = retype(networkMessageTypes) }
    }

    /// What each network patch that does not send OSC sends.
    var networkMessageTypes: [ModelID: NetworkMessageType] {
        var types: [ModelID: NetworkMessageType] = [:]
        for patch in networkPatches {
            let type = NetworkMessageType(patch: patch.raw)
            if type != .osc { types[patch.id] = type }
        }
        return types
    }

    /// Tells every cue what its patch sends by `types`; the cues it changes for, as the upserts that would
    /// have changed them, so what shows them is told as of an edit.
    mutating func retype(_ types: [ModelID: NetworkMessageType]) -> [Upsert] {
        var changed: [Upsert] = []
        func walk(_ cues: inout [Cue], list: ModelID, parent: ModelID?) {
            for i in cues.indices {
                let type = cues[i].messageType(types)
                if cues[i].sends != type {
                    cues[i].sends = type
                    changed.append(.cue(list: list, parent: parent, index: i, cue: cues[i]))
                }
                if !cues[i].children.isEmpty { walk(&cues[i].children, list: list, parent: cues[i].id) }
            }
        }
        for i in cueLists.indices { walk(&cueLists[i].cues, list: cueLists[i].id, parent: nil) }
        return changed
    }
}

extension Cue {
    fileprivate func messageType(_ types: [ModelID: NetworkMessageType]) -> NetworkMessageType {
        guard !types.isEmpty, kindType == "network", let id = raw["kind"]?["destination"]?.stringValue else {
            return .osc
        }
        return types[ModelID(id)] ?? .osc
    }

    /// The cue and those in it, told what their patches send by `types`.
    func typed(_ types: [ModelID: NetworkMessageType]) -> Cue {
        guard !types.isEmpty else { return self }
        var cue = self
        cue.sends = messageType(types)
        if !children.isEmpty { cue.children = children.map { $0.typed(types) } }
        return cue
    }
}

struct DocumentState: Hashable, Sendable, Decodable {
    var path: String?
    var dirty: Bool
    var canUndo: Bool
    var canRedo: Bool
    /// What the step the next undo and redo apply is called (docs/protocol.md `document`): a
    /// code the Edit menu words (`undo.step.<code>`); nil, or a code it does not know: no name.
    var undoName: String?
    var redoName: String?
    /// The engine holds this workspace in Show Mode (SM-07 sleep hold); absent means false.
    var showMode: Bool
    /// The engine holds the workspace's live fade preview on (docs/protocol.md `document`); absent means false.
    var liveFadePreview: Bool
    /// The workspace waits for one OSC message to capture its address (`set_osc_capture`): a number
    /// telling one wait from the next; nil: none.
    var oscCapture: UInt64?
    /// The workspace waits for one MIDI message (`set_midi_capture`), as `oscCapture`.
    var midiCapture: UInt64?
    /// The engine holds the workspace's always audition on (`set_always_audition`); absent means false.
    var alwaysAudition: Bool
    /// The network patches whose cues send nothing now, as an output override holds back where they go.
    var networkHeldBack: Set<ModelID>
    enum CodingKeys: String, CodingKey {
        case path, dirty
        case canUndo = "can_undo"
        case canRedo = "can_redo"
        case undoName = "undo_name"
        case redoName = "redo_name"
        case showMode = "show_mode"
        case liveFadePreview = "live_fade_preview"
        case oscCapture = "osc_capture"
        case midiCapture = "midi_capture"
        case alwaysAudition = "always_audition"
        case networkHeldBack = "network_held_back"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        path = try c.decodeIfPresent(String.self, forKey: .path)
        dirty = try c.decode(Bool.self, forKey: .dirty)
        canUndo = try c.decode(Bool.self, forKey: .canUndo)
        canRedo = try c.decode(Bool.self, forKey: .canRedo)
        undoName = try c.decodeIfPresent(String.self, forKey: .undoName)
        redoName = try c.decodeIfPresent(String.self, forKey: .redoName)
        showMode = try c.decodeIfPresent(Bool.self, forKey: .showMode) ?? false
        liveFadePreview = try c.decodeIfPresent(Bool.self, forKey: .liveFadePreview) ?? false
        oscCapture = try c.decodeIfPresent(UInt64.self, forKey: .oscCapture)
        midiCapture = try c.decodeIfPresent(UInt64.self, forKey: .midiCapture)
        alwaysAudition = try c.decodeIfPresent(Bool.self, forKey: .alwaysAudition) ?? false
        networkHeldBack = try c.decodeIfPresent(Set<ModelID>.self, forKey: .networkHeldBack) ?? []
    }
}

/// `{duration, curve}`; the curve stays a string so a new curve does not break decoding.
struct FadeSpec: Hashable, Sendable, Codable {
    var duration: Double
    var curve: String
}

enum Upsert: Sendable, Decodable {
    case cue(list: ModelID, parent: ModelID?, index: Int, cue: Cue)
    case cueList(
        id: ModelID, name: String, number: String?, index: Int, timecode: JSONValue? = nil, cart: CartGrid? = nil,
        settings: JSONValue? = nil)
    case patch(index: Int, patch: ModelObject)
    case networkPatch(index: Int, patch: ModelObject)
    case midiPatch(index: Int, patch: ModelObject)
    case inputPatch(index: Int, patch: ModelObject)
    case stage(index: Int, stage: ModelObject)
    case route(index: Int, route: ModelObject)
    case settings(name: String, settings: JSONValue)
    /// A kind this client does not know: the model is now unreliable, so the caller resyncs.
    case unknown(String)

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        switch try c.decode(String.self, forKey: "type") {
        case "cue":
            self = .cue(
                list: try c.decode(ModelID.self, forKey: "list"),
                parent: try c.decodeIfPresent(ModelID.self, forKey: "parent"),
                index: try c.decode(Int.self, forKey: "index"), cue: try c.decode(Cue.self, forKey: "cue"))
        case "cue_list":
            self = .cueList(
                id: try c.decode(ModelID.self, forKey: "id"), name: try c.decode(String.self, forKey: "name"),
                number: try c.decodeIfPresent(String.self, forKey: "number"),
                index: try c.decode(Int.self, forKey: "index"),
                timecode: try c.decodeIfPresent(JSONValue.self, forKey: "timecode"),
                cart: try c.decodeIfPresent(CartGrid.self, forKey: "cart"),
                settings: try c.decodeIfPresent(JSONValue.self, forKey: "settings"))
        case "patch":
            self = .patch(
                index: try c.decode(Int.self, forKey: "index"), patch: try c.decode(ModelObject.self, forKey: "patch"))
        case "network_patch":
            self = .networkPatch(
                index: try c.decode(Int.self, forKey: "index"), patch: try c.decode(ModelObject.self, forKey: "patch"))
        case "midi_patch":
            self = .midiPatch(
                index: try c.decode(Int.self, forKey: "index"), patch: try c.decode(ModelObject.self, forKey: "patch"))
        case "input_patch":
            self = .inputPatch(
                index: try c.decode(Int.self, forKey: "index"), patch: try c.decode(ModelObject.self, forKey: "patch"))
        case "stage":
            self = .stage(
                index: try c.decode(Int.self, forKey: "index"), stage: try c.decode(ModelObject.self, forKey: "stage"))
        case "route":
            self = .route(
                index: try c.decode(Int.self, forKey: "index"), route: try c.decode(ModelObject.self, forKey: "route"))
        case "settings":
            self = .settings(
                name: try c.decode(String.self, forKey: "name"),
                settings: try c.decode(JSONValue.self, forKey: "settings"))
        case let other:
            self = .unknown(other)
        }
    }
}

enum Delete: Sendable, Decodable {
    case cue(ModelID)
    case cueList(ModelID)
    case patch(ModelID)
    case networkPatch(ModelID)
    case midiPatch(ModelID)
    case inputPatch(ModelID)
    case stage(ModelID)
    case route(ModelID)
    case unknown(String)

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        let id = try c.decode(ModelID.self, forKey: "id")
        switch try c.decode(String.self, forKey: "type") {
        case "cue": self = .cue(id)
        case "cue_list": self = .cueList(id)
        case "patch": self = .patch(id)
        case "network_patch": self = .networkPatch(id)
        case "midi_patch": self = .midiPatch(id)
        case "input_patch": self = .inputPatch(id)
        case "stage": self = .stage(id)
        case "route": self = .route(id)
        case let other: self = .unknown(other)
        }
    }
}
