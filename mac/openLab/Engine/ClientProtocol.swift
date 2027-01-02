// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

// Client -> engine messages (docs/protocol.md section 3; Rust: openlab-core::protocol::client).
// Encode and decode, so the fixture tests can round-trip every sample. Adding a transport action
// or request is one case, one line in `wire`, one line in `init(from:)` and one fixture.

/// One encodable field of a tagged message. Optional values encode as `null` unless dropped.
private typealias Fields = [(String, any Encodable)]

private func encodeTagged(_ tag: String, _ fields: Fields, to encoder: Encoder) throws {
    var c = encoder.container(keyedBy: Key.self)
    try c.encode(tag, forKey: "type")
    for (k, v) in fields { try c.encode(v, forKey: Key(k)) }
}

/// A model edit: core's `Command`. Opaque until the editing tasks give it
/// types; it round-trips exactly.
struct Command: Hashable, Sendable, Codable {
    var json: JSONValue
    init(_ json: JSONValue) { self.json = json }
    init(from decoder: Decoder) throws { json = try JSONValue(from: decoder) }
    func encode(to encoder: Encoder) throws { try json.encode(to: encoder) }
}

/// What the seconds of a `scrub` count: into the cue's action, into the pass under way of a loop that
/// does not end, or into its post-wait.
enum ScrubOf: String, Hashable, Sendable, Codable {
    case action
    case pass
    case postWait = "post_wait"
}

enum TransportAction: Hashable, Sendable, Codable {
    /// `audition` (here, and in `goFrom`, `start` and `preview`): on the workspace's audition outputs,
    /// beside the show (PB-09).
    case go(list: ModelID, audition: Bool = false)
    case panic
    /// A panic over its own time (`panic` with `over`, 0 to 60 s), not the workspace's.
    case panicOver(seconds: Double)
    case pauseAll
    case resumeAll
    case resetAll
    case setPlayhead(list: ModelID, cue: ModelID?)
    case setPlayheadByNumber(list: ModelID, number: String)
    case playheadNext(list: ModelID)
    case playheadPrevious(list: ModelID)
    case playheadNextSequence(list: ModelID)
    case playheadPreviousSequence(list: ModelID)
    case start(cue: ModelID, audition: Bool = false)
    case stop(cue: ModelID, fadeOut: FadeSpec?)
    case hardStop(cue: ModelID)
    case pause(cue: ModelID)
    case resume(cue: ModelID)
    case load(cue: ModelID, at: Double)
    /// Moves an Audio cue to `position` seconds into its media file (a click in its waveform): an idle
    /// or loaded cue loads there, a playing or previewing one jumps there, a paused one moves there.
    case seek(cue: ModelID, position: Double)
    /// Moves a cue that runs to `to` seconds of what its row counts (the line of its row let go there).
    /// One that does not run, or counts no such time, is left as it is.
    case scrub(cue: ModelID, to: Double, of: ScrubOf)
    case reset(cue: ModelID)
    /// Revert Fade Action: the levels a Fade cue's last run changed go back, except those changed since.
    case revertFade(cue: ModelID)
    case triggerReleased(cue: ModelID)
    /// Starts the next child of a playing playlist, or the one before, with its crossfade.
    case playlistNext(cue: ModelID)
    case playlistPrevious(cue: ModelID)
    /// Makes `child` the cue the playlist is on: it starts at once.
    case playlistGo(cue: ModelID, child: ModelID)
    /// Starts a cue list (a GO on it, the active list unchanged) or cart (its cues load) itself, as its
    /// own triggers do.
    case startList(list: ModelID)
    case listTriggerReleased(list: ModelID)
    case preview(cue: ModelID, audition: Bool = false)
    case stopPreview(cue: ModelID?)
    case goFrom(list: ModelID, cue: ModelID, audition: Bool = false)
    /// GO on the cue the operator saw standing by (nil: none) since the playhead change `rev`, which other
    /// people may have changed since: that cue starts, or nothing does if a GO was for it since
    /// (`already_started`) or that cannot be told (`go_outdated`). `pending`: how many of the transport actions
    /// and cue hotkeys sent this workspace just before are not answered yet, or not shown: the GO is for what
    /// those left standing by.
    case goSeen(list: ModelID, cue: ModelID?, rev: UInt64, pending: UInt32 = 0, audition: Bool = false)
    case stopAll
    case hardStopAll
    case panicCue(cue: ModelID)
    /// Per-cue actions the engine carries out together, at one scheduling time (Start Selected
    /// and the like, NFR-21): 1 to `maxBatch`, no cue twice.
    indirect case batch(actions: [TransportAction])

    /// The engine's `MAX_BATCH_ACTIONS`: a longer batch is refused whole.
    static let maxBatch = 4096

    /// Everything in the workspace stops at once or fades out.
    var stopsEverything: Bool {
        switch self {
        case .panic, .panicOver, .stopAll, .hardStopAll, .resetAll: return true
        default: return false
        }
    }

    /// Moves a playhead and does no more.
    var movesPlayhead: Bool {
        switch self {
        case .setPlayhead, .setPlayheadByNumber, .playheadNext, .playheadPrevious, .playheadNextSequence,
            .playheadPreviousSequence:
            return true
        default: return false
        }
    }

    /// Can set a cue going that nothing had going before: read by the engine after a stop of everything, it
    /// would play on. (A resume, a seek or a key let go finds nothing left to act on.)
    var starts: Bool {
        switch self {
        case .go, .goFrom, .goSeen, .start, .startList, .preview, .playlistGo: return true
        case .batch(let actions): return actions.contains(where: \.starts)
        case .panic, .panicOver, .pauseAll, .resumeAll, .resetAll, .setPlayhead, .setPlayheadByNumber,
            .playheadNext, .playheadPrevious, .playheadNextSequence, .playheadPreviousSequence, .stop, .hardStop,
            .pause, .resume,
            .load, .seek, .scrub, .reset, .revertFade, .triggerReleased, .playlistNext,
            .playlistPrevious, .listTriggerReleased, .stopPreview, .stopAll,
            .hardStopAll, .panicCue:
            return false
        }
    }

    private var wire: (String, Fields) {
        /// `audition` is sent only when set, as the engine writes it.
        func auditioned(_ fields: Fields, _ audition: Bool) -> Fields {
            var f = fields
            if audition { f.append(("audition", true)) }
            return f
        }
        switch self {
        case .go(let l, let a): return ("go", auditioned([("list", l)], a))
        case .panic: return ("panic", [])
        case .panicOver(let s): return ("panic", [("over", s)])
        case .pauseAll: return ("pause_all", [])
        case .resumeAll: return ("resume_all", [])
        case .resetAll: return ("reset_all", [])
        case .setPlayhead(let l, let c): return ("set_playhead", [("list", l), ("cue", c)])
        case .setPlayheadByNumber(let l, let n): return ("set_playhead_by_number", [("list", l), ("number", n)])
        case .playheadNext(let l): return ("playhead_next", [("list", l)])
        case .playheadPrevious(let l): return ("playhead_previous", [("list", l)])
        case .playheadNextSequence(let l): return ("playhead_next_sequence", [("list", l)])
        case .playheadPreviousSequence(let l): return ("playhead_previous_sequence", [("list", l)])
        case .start(let c, let a): return ("start", auditioned([("cue", c)], a))
        case .stop(let c, let f): return ("stop", [("cue", c), ("fade_out", f)])
        case .hardStop(let c): return ("hard_stop", [("cue", c)])
        case .pause(let c): return ("pause", [("cue", c)])
        case .resume(let c): return ("resume", [("cue", c)])
        case .load(let c, let at): return ("load", [("cue", c), ("at", at)])
        case .seek(let c, let p): return ("seek", [("cue", c), ("position", p)])
        case .scrub(let c, let to, let of): return ("scrub", [("cue", c), ("to", to), ("of", of)])
        case .reset(let c): return ("reset", [("cue", c)])
        case .revertFade(let c): return ("revert_fade", [("cue", c)])
        case .triggerReleased(let c): return ("trigger_released", [("cue", c)])
        case .playlistNext(let c): return ("playlist_next", [("cue", c)])
        case .playlistPrevious(let c): return ("playlist_previous", [("cue", c)])
        case .playlistGo(let c, let child): return ("playlist_go", [("cue", c), ("child", child)])
        case .startList(let l): return ("start_list", [("list", l)])
        case .listTriggerReleased(let l): return ("list_trigger_released", [("list", l)])
        case .preview(let c, let a): return ("preview", auditioned([("cue", c)], a))
        case .stopPreview(let c): return ("stop_preview", [("cue", c)])
        case .goFrom(let l, let c, let a): return ("go_from", auditioned([("list", l), ("cue", c)], a))
        case .goSeen(let l, let c, let r, let p, let a):
            var f: Fields = [("list", l), ("cue", c), ("rev", r)]
            if p > 0 { f.append(("pending", p)) }
            return ("go_seen", auditioned(f, a))
        case .stopAll: return ("stop_all", [])
        case .hardStopAll: return ("hard_stop_all", [])
        case .panicCue(let c): return ("panic_cue", [("cue", c)])
        case .batch(let a): return ("batch", [("actions", a)])
        }
    }

    func encode(to encoder: Encoder) throws { try encodeTagged(wire.0, wire.1, to: encoder) }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        func list() throws -> ModelID { try c.decode(ModelID.self, forKey: "list") }
        func cue() throws -> ModelID { try c.decode(ModelID.self, forKey: "cue") }
        func audition() throws -> Bool { try c.decodeIfPresent(Bool.self, forKey: "audition") ?? false }
        switch try c.decode(String.self, forKey: "type") {
        case "go": self = .go(list: try list(), audition: try audition())
        case "panic":
            self = try c.decodeIfPresent(Double.self, forKey: "over").map(Self.panicOver) ?? .panic
        case "pause_all": self = .pauseAll
        case "resume_all": self = .resumeAll
        case "reset_all": self = .resetAll
        case "set_playhead":
            self = .setPlayhead(list: try list(), cue: try c.decodeIfPresent(ModelID.self, forKey: "cue"))
        case "set_playhead_by_number":
            self = .setPlayheadByNumber(list: try list(), number: try c.decode(String.self, forKey: "number"))
        case "playhead_next": self = .playheadNext(list: try list())
        case "playhead_previous": self = .playheadPrevious(list: try list())
        case "playhead_next_sequence": self = .playheadNextSequence(list: try list())
        case "playhead_previous_sequence": self = .playheadPreviousSequence(list: try list())
        case "start": self = .start(cue: try cue(), audition: try audition())
        case "stop": self = .stop(cue: try cue(), fadeOut: try c.decodeIfPresent(FadeSpec.self, forKey: "fade_out"))
        case "hard_stop": self = .hardStop(cue: try cue())
        case "pause": self = .pause(cue: try cue())
        case "resume": self = .resume(cue: try cue())
        case "load": self = .load(cue: try cue(), at: try c.decode(Double.self, forKey: "at"))
        case "seek": self = .seek(cue: try cue(), position: try c.decode(Double.self, forKey: "position"))
        case "scrub":
            self = .scrub(
                cue: try cue(), to: try c.decode(Double.self, forKey: "to"),
                of: try c.decode(ScrubOf.self, forKey: "of"))
        case "reset": self = .reset(cue: try cue())
        case "revert_fade": self = .revertFade(cue: try cue())
        case "trigger_released": self = .triggerReleased(cue: try cue())
        case "playlist_next": self = .playlistNext(cue: try cue())
        case "playlist_previous": self = .playlistPrevious(cue: try cue())
        case "playlist_go":
            self = .playlistGo(cue: try cue(), child: try c.decode(ModelID.self, forKey: "child"))
        case "start_list": self = .startList(list: try list())
        case "list_trigger_released": self = .listTriggerReleased(list: try list())
        case "preview": self = .preview(cue: try cue(), audition: try audition())
        case "stop_preview": self = .stopPreview(cue: try c.decodeIfPresent(ModelID.self, forKey: "cue"))
        case "go_from": self = .goFrom(list: try list(), cue: try cue(), audition: try audition())
        case "go_seen":
            self = .goSeen(
                list: try list(), cue: try c.decodeIfPresent(ModelID.self, forKey: "cue"),
                rev: try c.decode(UInt64.self, forKey: "rev"),
                pending: try c.decodeIfPresent(UInt32.self, forKey: "pending") ?? 0, audition: try audition())
        case "stop_all": self = .stopAll
        case "hard_stop_all": self = .hardStopAll
        case "panic_cue": self = .panicCue(cue: try cue())
        case "batch": self = .batch(actions: try c.decode([TransportAction].self, forKey: "actions"))
        case let other:
            throw DecodingError.dataCorrupted(
                .init(codingPath: c.codingPath, debugDescription: "transport action \(other)"))
        }
    }
}

/// Where a patch plays on this machine: a named device, or (`system`) the system output, the Mac's
/// default output device whichever it is (then `device` is empty).
struct PatchMapping: Hashable, Sendable, Codable {
    var device: String
    var channels: [UInt32]
    var system: Bool = false

    init(device: String, channels: [UInt32]) {
        self.device = device
        self.channels = channels
    }

    /// On the system output, output i on channel `channels[i]`.
    static func systemOutput(channels: [UInt32]) -> PatchMapping {
        var m = PatchMapping(device: "", channels: channels)
        m.system = true
        return m
    }

    private enum CodingKeys: String, CodingKey { case device, channels, system }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        device = try c.decode(String.self, forKey: .device)
        channels = try c.decode([UInt32].self, forKey: .channels)
        system = try c.decodeIfPresent(Bool.self, forKey: .system) ?? false
    }

    /// `system` is sent only when set, as the engine writes it.
    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(device, forKey: .device)
        try c.encode(channels, forKey: .channels)
        if system { try c.encode(true, forKey: .system) }
    }
}

enum RecoveryChoice: String, Hashable, Sendable, Codable { case restore, ignore }

/// Where a workspace's lists stood by, for the engine that opens it after the one it was open in is gone:
/// they stand there from the start, before any GO. What the workspace no longer has is passed over.
struct Standby: Hashable, Sendable, Codable {
    /// The most lists one may name (Rust: `MAX_STANDBY_LISTS`); more and the show is not opened.
    static let maxLists = 4096

    var playheads: [StandbyHead]
    /// The list a console's GO acts on.
    var activeList: ModelID?
    /// When the engine that is gone was last heard from (UTC, ms since 1970): the operator is told which
    /// cues' time of day came since.
    var lastHeardMs: Int64?
    enum CodingKeys: String, CodingKey {
        case playheads
        case activeList = "active_list"
        case lastHeardMs = "last_heard_ms"
    }
}

/// Where a list stood (`Standby`).
struct StandbyHead: Hashable, Sendable, Codable {
    let list: ModelID
    /// Nil: past the list's last cue.
    let cue: ModelID?
    enum CodingKeys: String, CodingKey { case list, cue }
}

extension StandbyHead {
    /// `cue` is written as null when there is none, as the engine writes it.
    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(list, forKey: .list)
        try c.encode(cue, forKey: .cue)
    }
}

/// What becomes of one unsupported QLab cue in `importQlab`; Rust: `QlabCueAction`.
enum QlabCueAction: String, Hashable, Sendable, Codable { case delete, placeholder }

/// Rust: `QlabCueChoice`.
struct QlabCueChoice: Hashable, Sendable, Codable {
    var qlabId: String
    var action: QlabCueAction
    enum CodingKeys: String, CodingKey {
        case action
        case qlabId = "qlab_id"
    }
}

/// Where a QLab audio patch plays on this machine; nil `mapping` leaves it unmapped. Rust:
/// `QlabPatchChoice`.
struct QlabPatchChoice: Hashable, Sendable, Codable {
    var qlabId: String
    var mapping: PatchMapping?
    enum CodingKeys: String, CodingKey {
        case mapping
        case qlabId = "qlab_id"
    }
}

/// The display (`listDisplays` id) a QLab video output is shown on; nil: none. Rust:
/// `QlabOutputChoice`.
struct QlabOutputChoice: Hashable, Sendable, Codable {
    var qlabId: String
    var display: String?
    enum CodingKeys: String, CodingKey {
        case display
        case qlabId = "qlab_id"
    }
}

/// `new`, `open` and `open_recovery` open another workspace beside the ones open (protocol 2): the
/// result carries `opened { doc }` and a connection bound to that doc gets its snapshot.
enum Request: Hashable, Sendable, Codable {
    case new
    case open(path: String, recovery: RecoveryChoice? = nil, standby: Standby? = nil)
    case openRecovery(
        workspaceId: ModelID, pathHash: String? = nil, modifiedMs: Int64? = nil, standby: Standby? = nil)
    case scanRecovery
    /// The workspace templates on this machine (`ResultData.templates`).
    case listTemplates
    /// Saves this workspace as the template `name`; `replace` false refuses an existing one.
    case saveTemplate(name: String, replace: Bool)
    /// A new workspace copied from a template, nil for a blank one (`opened`).
    case newFromTemplate(name: String?)
    case renameTemplate(name: String, newName: String)
    case deleteTemplate(name: String)
    /// The template `new` copies; nil for blank.
    case setDefaultTemplate(name: String?)
    /// Reads a QLab 5 workspace file for its report (`ResultData.qlabReport`); opens nothing.
    case inspectQlab(path: String)
    /// Opens a new, unsaved workspace converted from a QLab 5 workspace file (`opened`). An
    /// unsupported cue not in `cues` gets `otherCues`; a patch not in `audioPatches` is mapped as a
    /// new workspace's is; an output not in `videoOutputs` has no display.
    case importQlab(
        path: String, cues: [QlabCueChoice] = [], otherCues: QlabCueAction = .placeholder,
        audioPatches: [QlabPatchChoice] = [], videoOutputs: [QlabOutputChoice] = [])
    /// Deletes the one autosave file `openRecovery` would open for these fields (not undoable).
    case discardRecovery(workspaceId: ModelID, pathHash: String? = nil, modifiedMs: Int64? = nil)
    case save
    case saveAs(path: String)
    /// `preview`: walk and list the matches, change nothing.
    case relink(folder: String, preview: Bool = false)
    /// WS-04: copies every file the workspace's cues target that is not in its show folder into
    /// it; answered as it starts (`mediaCopyProgress`, `mediaCopied` follow).
    case copyMedia
    case listDevices
    /// Chooses the primary output device the engine opens at its next start (nil: the system
    /// default). App-scope; the engine keeps its primary device for its whole run.
    case setOutputDevice(device: String?)
    /// The app preferences kept on this machine. App-scope.
    case preferences
    /// Changes the app preferences given (autosave interval 5 to 600 s, log level 0 to 3, duplicate
    /// OSC window 0 to 1000 ms); one out of range refuses all. App-scope.
    case setPreferences(autosaveInterval: UInt32?, logLevel: UInt8?, duplicateOscMs: UInt32?)
    /// The OSC port of the workspace the connection is bound to and whether it is open. Doc-scope.
    case oscState
    /// The stage on the display with the menu bar stands back under the app's windows while `on`.
    case setStandBack(on: Bool)
    /// AUD-21: frames per callback asked of an output device on this machine, 16 to 1024. A
    /// device the engine plays on reopens at that size. App-scope.
    case setBufferSize(device: String, frames: UInt32)
    /// Where each of the workspace's patches plays on this machine (WS-07).
    case listPatchMappings
    case preshowCheck
    case logTail(max: UInt32? = nil)
    /// PB-10: Network cues still run but send nothing, to other devices, to the engine's own computer or to
    /// both (`networkDisabled` alone is what a client with one switch sends). Engine-wide, in memory only.
    /// `midi`: the MIDI overrides, each kind of input and output on its own.
    case setOutputOverrides(
        networkDisabled: Bool, network: NetworkOutputOverrides? = nil, timecodeDisabled: Bool = false,
        midi: MidiOverrides = MidiOverrides())
    /// The timecode input override: while `disabled`, incoming LTC and MTC start, pause and stop nothing.
    /// Engine-wide, in memory only; no other request changes it.
    case setTimecodeInputOverride(disabled: Bool)
    /// The network input overrides: while one is `disabled`, OSC and plain text from other devices
    /// (`external`) or from the engine's own computer (`local`) act on nothing but a stop of everything and
    /// the overrides. Engine-wide, in memory only; no other request changes them.
    case setNetworkInputOverrides(externalDisabled: Bool, localDisabled: Bool)
    /// TRG-02: the MIDI input and output devices this machine has. App-scope.
    case listMidiDevices
    /// CT-02: the audio input devices this machine has and the microphone access. App-scope.
    case listInputDevices
    /// Starts or ends a wait for the next MIDI voice message on the workspace's MIDI channel
    /// (Controls, MIDI, Capture); refused in Show Mode.
    case setMidiCapture(on: Bool)
    /// SM-01/SM-07: the engine keeps Show Mode per workspace and holds off sleep while one is in it.
    case setShowMode(on: Bool)
    /// Live fade preview (QLab 5 Tools menu): per workspace, runtime only; an edit of a Fade is heard on its target.
    case setLiveFadePreview(on: Bool)
    /// PB-09: the workspace's always audition; reported in `DocumentState.alwaysAudition`, not saved.
    case setAlwaysAudition(on: Bool)
    /// PB-09: opens or closes the workspace's audition windows, one per stage auditioned in a window.
    /// `every`: those of all its stages.
    case setAuditionWindows(open: Bool, every: Bool = false)
    /// Starts or ends a wait for the next OSC message to the workspace (Controls, OSC, Capture).
    case setOscCapture(on: Bool)
    /// WS-07: sets, or with nil clears, where the workspace's patch plays on this machine. Kept in
    /// the engine's machine settings, not the show file. A clear travels as an explicit `null`.
    case setPatchMapping(patch: ModelID, mapping: PatchMapping?)
    /// As `setPatchMapping` for a mapping brought from another machine: a device this Mac lacks is
    /// kept, so the patch is unavailable rather than moved to another device.
    case storePatchMapping(patch: ModelID, mapping: PatchMapping)
    /// As `setRouteDisplay` for a display chosen on another machine: one this Mac lacks is kept, so
    /// the route is shown on nothing and says which display is missing.
    case storeRouteDisplay(route: ModelID, choice: RouteDisplayChoice)
    /// AUD-14: an Audio cue's file peaks over file seconds `start..<end` in `buckets` parts (1 to 8192).
    case waveform(cue: ModelID, start: Double, end: Double, buckets: UInt32)
    case snapshot
    /// VID-01: the displays this machine can show output routes on, as the stage host lists them.
    case listDisplays
    /// VID-01: where each of the workspace's output routes is shown on this machine and where it is
    /// now, and each stage's black and monitor.
    case listRouteDisplays
    /// VID-01: shows the workspace's output route on a display (`listDisplays` id) on this machine;
    /// nil leaves it on none. Kept in the engine's machine settings, not the show file; no undo step.
    case setRouteDisplay(route: ModelID, display: String?, partial: DisplayPart? = nil)
    /// Opens (or brings to the front) or closes the workspace's stage's monitor window: a live
    /// copy of the stage the stage host draws in a window of its own.
    case setStageMonitor(stage: ModelID, open: Bool)
    /// Shows or hides the alignment guides of the workspace's output routes (at most 64): a view
    /// aid the engine keeps while the workspace is open, never saved and no undo step.
    case setRouteGuides(routes: [ModelID], show: Bool)
    /// Shows or hides the test grid of `regions` of `stage`: a view aid like the guides.
    case setRegionGrids(stage: ModelID, regions: [ModelID], show: Bool)
    /// Sets the shade of the stage's grids: "dark" (white lines) or "light" (black lines).
    case setGridShade(stage: ModelID, shade: String)
    /// Turns the stage's edge blends on (`blends`) or off while one of its grids shows: a view aid
    /// like the guides.
    case setGridBlends(stage: ModelID, blends: Bool)
    /// How long the sequence that starts at `cue` lasts (its auto-continue and auto-follow chain),
    /// for the Load to Time slider.
    case sequenceSpan(cue: ModelID)
    /// NET-06: the media files in a remote show's folder that a cue of `kind` ("audio" or "video") plays
    /// (`ResultData.showFiles`). Refused for a show of this computer.
    case listShowFiles(kind: String)
    /// NET-06: the piece from byte `from` of the small picture of a remote show's Video cue's file
    /// (`ResultData.cueStill`); `have`: the picture that is here already. Refused for a show of this computer.
    case cueStill(cue: ModelID, have: String?, from: UInt32)
    /// NET-06: who may join the workspace from another computer (`ResultData.collaboration`).
    case collaboration
    /// Shares the workspace with other computers, or stops; kept on this machine, not in the show file.
    case setSharing(on: Bool)
    /// Changes what the computer `key` may do in shows shared here, only the rights named; Edit and Control need
    /// View. App-scope.
    case setGuestRights(key: String, rights: RightsChange)
    /// Forgets the computer `key`: it needs a new code to join again. App-scope.
    case forgetGuest(key: String)
    /// Whether a new computer with the right code waits until it is let in (`answerGuest`). App-scope.
    case setAskFirst(on: Bool)
    /// Lets the computer `key`, one of `CollaborationState.asking`, in with `rights`; nil turns it away. App-scope.
    case answerGuest(key: String, rights: CollabRights?)
    /// The cues selected in the window in front, for the others on a shared show: at most `mostSelected`.
    case setSelection(cues: [ModelID])
    /// Gives up the `joinShow` sent with the id `join`: it is answered `cancelled`. App-scope.
    case cancelJoin(join: UInt64)
    /// What may be done from here in the joined show of the connection: at most what its computer gave.
    case setRemoteRights(CollabRights)
    /// Joins a show another computer shares: `opened`, or `sharedShows` when `workspace` has to say
    /// which. `code`: that computer's join code, needed the first time only. `found`: the tag of the entry of
    /// `findShows` it was chosen by. App-scope.
    case joinShow(address: String, code: String? = nil, workspace: ModelID? = nil, found: String? = nil)
    /// The computers whose shows this one has joined (`ResultData.hosts`). App-scope.
    case listHosts
    case forgetHost(key: String)
    /// The shows other computers announce on the local network (`ResultData.foundShows`), which the engine
    /// looks for as long as this is asked every second or so; `again`: the network is asked at once.
    /// App-scope.
    case findShows(again: Bool = false)
    #if DEBUG
        /// Test support only: an engine built with test-support on its virtual device
        /// (docs/protocol.md "Test support"). `advance` moves a stepped engine's device time by
        /// `frames`; `loseDevice` / `restoreDevice` take a virtual device away and plug it in (its id
        /// as `listDevices` gives it; nil: the first); `setDefaultDevice` makes one the system's output.
        case advance(frames: UInt64)
        case loseDevice(device: String? = nil)
        case restoreDevice(device: String? = nil)
        case setDefaultDevice(device: String)
        /// Test support only: the virtual device's stream reports `count` dropouts at its next block.
        case dropOut(device: String? = nil, count: UInt32)
        /// Test support only: the stage host draws its test card for `frame` on `stage`, and
        /// `stageProbe` reads the stage's colours at points (fractions of the stage).
        case stageTestCard(stage: ModelID, frame: UInt16)
        case stageProbe(stage: ModelID, points: [[Double]])
        /// Test support only: what a virtual display shows at points (fractions of the display),
        /// all its stages composited.
        case displayProbe(display: String, points: [[Double]])
        /// Test support only: what the stage's monitor window shows at a content size of
        /// `width` x `height` pixels, at points (fractions of the window); no colours when the
        /// stage host has no monitor window open for it.
        case monitorProbe(stage: ModelID, width: UInt32, height: UInt32, points: [[Double]])
        /// Test support only: the engine's virtual MIDI devices. `midiPlug` lists one (`output`
        /// false: an input), `midiUnplug` takes every device of the name away, `midiPlay` plays bytes
        /// from an open input, each answered once the engine has the change; `midiSent` answers what
        /// the outputs were sent since the last.
        case midiPlug(name: String, output: Bool)
        case midiUnplug(name: String)
        case midiPlay(device: String, bytes: [UInt8])
        case midiSent
        /// Test support only: the engine's virtual audio inputs. `inputPlug` lists one with `channels`
        /// inputs (fed a steady level while a Mic cue has it open), `inputUnplug` takes it away,
        /// `inputAccess` sets the microphone access they report; each answered once the engine has it.
        case inputPlug(name: String, channels: Int)
        case inputUnplug(name: String)
        case inputAccess(MicrophoneAccess)
        /// Test support only: channel `channel` (1-based) of a virtual input `inputPlug` listed carries
        /// `code` from now on, moving on with device time at each `advance`; nil puts the steady level
        /// back. Answered at once (`not_found` with no such input or channel).
        case inputLtc(name: String, channel: Int, code: InputLtcCode?)
    #endif

    /// Replies with a `snapshot` (the `workspaces` list on the app connection), so the engine
    /// holds this connection's broadcasts until the `result`.
    var answersWithSnapshot: Bool {
        switch self {
        case .snapshot: return true
        default: return false
        }
    }

    private var wire: (String, Fields) {
        func opt(_ f: inout Fields, _ k: String, _ v: (any Encodable)?) { if let v { f.append((k, v)) } }
        var f: Fields = []
        switch self {
        case .new: return ("new", [])
        case .open(let p, let r, let s):
            f.append(("path", p))
            opt(&f, "recovery", r)
            opt(&f, "standby", s)
            return ("open", f)
        case .openRecovery(let w, let h, let m, let s):
            f.append(("workspace_id", w))
            opt(&f, "path_hash", h)
            opt(&f, "modified_ms", m)
            opt(&f, "standby", s)
            return ("open_recovery", f)
        case .scanRecovery: return ("scan_recovery", [])
        case .listTemplates: return ("list_templates", [])
        case .saveTemplate(let n, let r): return ("save_template", [("name", n), ("replace", r)])
        case .newFromTemplate(let n):
            opt(&f, "name", n)
            return ("new_from_template", f)
        case .renameTemplate(let n, let to): return ("rename_template", [("name", n), ("new_name", to)])
        case .deleteTemplate(let n): return ("delete_template", [("name", n)])
        case .setDefaultTemplate(let n):
            opt(&f, "name", n)
            return ("set_default_template", f)
        case .inspectQlab(let p): return ("inspect_qlab", [("path", p)])
        case .importQlab(let p, let cues, let others, let patches, let outputs):
            f.append(("path", p))
            if !cues.isEmpty { f.append(("cues", cues)) }
            if others != .placeholder { f.append(("other_cues", others)) }
            if !patches.isEmpty { f.append(("audio_patches", patches)) }
            if !outputs.isEmpty { f.append(("video_outputs", outputs)) }
            return ("import_qlab", f)
        case .discardRecovery(let w, let h, let m):
            f.append(("workspace_id", w))
            opt(&f, "path_hash", h)
            opt(&f, "modified_ms", m)
            return ("discard_recovery", f)
        case .save: return ("save", [])
        case .saveAs(let p): return ("save_as", [("path", p)])
        case .relink(let folder, let preview):
            f.append(("folder", folder))
            if preview { f.append(("preview", true)) }
            return ("relink", f)
        case .copyMedia: return ("copy_media", [])
        case .listDevices: return ("list_devices", [])
        case .setOutputDevice(let device):
            opt(&f, "device", device)
            return ("set_output_device", f)
        case .preferences: return ("preferences", [])
        case .setPreferences(let autosave, let level, let window):
            opt(&f, "autosave_interval", autosave.map { Int($0) })
            opt(&f, "log_level", level.map { Int($0) })
            opt(&f, "duplicate_osc_ms", window.map { Int($0) })
            return ("set_preferences", f)
        case .oscState: return ("osc_state", [])
        case .setStandBack(let on): return ("set_stand_back", [("on", on)])
        case .listPatchMappings: return ("list_patch_mappings", [])
        case .preshowCheck: return ("preshow_check", [])
        case .logTail(let max):
            opt(&f, "max", max)
            return ("log_tail", f)
        case .setBufferSize(let device, let frames):
            return ("set_buffer_size", [("device", device), ("frames", frames)])
        case .setOutputOverrides(let disabled, let network, let timecode, let midi):
            f = [("network_disabled", disabled)]
            opt(&f, "network", network)
            f.append(("timecode_disabled", timecode))
            if !midi.isOff { f.append(("midi", midi)) }
            return ("set_output_overrides", f)
        case .setTimecodeInputOverride(let disabled):
            return ("set_timecode_input_override", [("disabled", disabled)])
        case .setNetworkInputOverrides(let external, let local):
            return (
                "set_network_input_overrides", [("external_disabled", external), ("local_disabled", local)]
            )
        case .listMidiDevices: return ("list_midi_devices", [])
        case .listInputDevices: return ("list_input_devices", [])
        case .setMidiCapture(let on): return ("set_midi_capture", [("on", on)])
        case .setShowMode(let on): return ("set_show_mode", [("on", on)])
        case .setLiveFadePreview(let on): return ("set_live_fade_preview", [("on", on)])
        case .setOscCapture(let on): return ("set_osc_capture", [("on", on)])
        case .setAlwaysAudition(let on): return ("set_always_audition", [("on", on)])
        case .setAuditionWindows(let open, let every):
            f = [("open", open)]
            if every { f.append(("every", true)) }
            return ("set_audition_windows", f)
        case .setPatchMapping(let patch, let mapping):
            return ("set_patch_mapping", [("patch", patch), ("mapping", mapping as PatchMapping?)])
        case .storePatchMapping(let patch, let mapping):
            return ("store_patch_mapping", [("patch", patch), ("mapping", mapping)])
        case .storeRouteDisplay(let route, let choice):
            return ("store_route_display", [("route", route), ("choice", choice.json)])
        case .snapshot: return ("snapshot", [])
        case .waveform(let cue, let start, let end, let buckets):
            return ("waveform", [("cue", cue), ("start", start), ("end", end), ("buckets", buckets)])
        case .listDisplays: return ("list_displays", [])
        case .listRouteDisplays: return ("list_route_displays", [])
        case .setRouteDisplay(let route, let display, let partial):
            f.append(("route", route))
            opt(&f, "display", display)
            opt(&f, "partial", partial)
            return ("set_route_display", f)
        case .setStageMonitor(let stage, let open): return ("set_stage_monitor", [("stage", stage), ("open", open)])
        case .setRouteGuides(let routes, let show): return ("set_route_guides", [("routes", routes), ("show", show)])
        case .setRegionGrids(let stage, let regions, let show):
            return ("set_region_grids", [("stage", stage), ("regions", regions), ("show", show)])
        case .setGridShade(let stage, let shade): return ("set_grid_shade", [("stage", stage), ("shade", shade)])
        case .setGridBlends(let stage, let blends):
            return ("set_grid_blends", [("stage", stage), ("blends", blends)])
        case .sequenceSpan(let cue): return ("sequence_span", [("cue", cue)])
        case .listShowFiles(let kind): return ("list_show_files", [("kind", kind)])
        case .cueStill(let cue, let have, let from):
            f.append(("cue", cue))
            opt(&f, "have", have)
            f.append(("from", from))
            return ("cue_still", f)
        case .collaboration: return ("collaboration", [])
        case .setSharing(let on): return ("set_sharing", [("on", on)])
        case .setGuestRights(let key, let rights): return ("set_guest_rights", [("key", key), ("rights", rights)])
        case .forgetGuest(let key): return ("forget_guest", [("key", key)])
        case .setAskFirst(let on): return ("set_ask_first", [("on", on)])
        case .answerGuest(let key, let rights):
            f.append(("key", key))
            opt(&f, "rights", rights)
            return ("answer_guest", f)
        case .setSelection(let cues): return ("set_selection", [("cues", cues)])
        case .cancelJoin(let join): return ("cancel_join", [("join", join)])
        case .setRemoteRights(let rights): return ("set_remote_rights", [("rights", rights)])
        case .joinShow(let address, let code, let workspace, let found):
            f.append(("address", address))
            opt(&f, "code", code)
            opt(&f, "workspace", workspace)
            opt(&f, "found", found)
            return ("join_show", f)
        case .listHosts: return ("list_hosts", [])
        case .forgetHost(let key): return ("forget_host", [("key", key)])
        case .findShows(let again):
            if again { f.append(("again", again)) }
            return ("find_shows", f)
        #if DEBUG
            case .advance(let frames): return ("advance", [("frames", frames)])
            case .loseDevice(let device):
                opt(&f, "device", device)
                return ("lose_device", f)
            case .restoreDevice(let device):
                opt(&f, "device", device)
                return ("restore_device", f)
            case .setDefaultDevice(let device): return ("set_default_device", [("device", device)])
            case .dropOut(let device, let count):
                opt(&f, "device", device)
                f.append(("count", count))
                return ("drop_out", f)
            case .stageTestCard(let stage, let frame): return ("stage_test_card", [("stage", stage), ("frame", frame)])
            case .stageProbe(let stage, let points): return ("stage_probe", [("stage", stage), ("points", points)])
            case .displayProbe(let display, let points):
                return ("display_probe", [("display", display), ("points", points)])
            case .monitorProbe(let stage, let width, let height, let points):
                return (
                    "monitor_probe",
                    [("stage", stage), ("width", width), ("height", height), ("points", points)]
                )
            case .midiPlug(let name, let output): return ("midi_plug", [("name", name), ("output", output)])
            case .midiUnplug(let name): return ("midi_unplug", [("name", name)])
            case .midiPlay(let device, let bytes): return ("midi_play", [("device", device), ("bytes", bytes)])
            case .midiSent: return ("midi_sent", [])
            case .inputPlug(let name, let channels): return ("input_plug", [("name", name), ("channels", channels)])
            case .inputUnplug(let name): return ("input_unplug", [("name", name)])
            case .inputAccess(let access): return ("input_access", [("access", access.rawValue)])
            case .inputLtc(let name, let channel, let code):
                f = [("name", name), ("channel", channel)]
                opt(&f, "code", code)
                return ("input_ltc", f)
        #endif
        }
    }

    func encode(to encoder: Encoder) throws { try encodeTagged(wire.0, wire.1, to: encoder) }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        switch try c.decode(String.self, forKey: "type") {
        case "new": self = .new
        case "open":
            self = .open(
                path: try c.decode(String.self, forKey: "path"),
                recovery: try c.decodeIfPresent(RecoveryChoice.self, forKey: "recovery"),
                standby: try c.decodeIfPresent(Standby.self, forKey: "standby"))
        case "open_recovery":
            self = .openRecovery(
                workspaceId: try c.decode(ModelID.self, forKey: "workspace_id"),
                pathHash: try c.decodeIfPresent(String.self, forKey: "path_hash"),
                modifiedMs: try c.decodeIfPresent(Int64.self, forKey: "modified_ms"),
                standby: try c.decodeIfPresent(Standby.self, forKey: "standby"))
        case "scan_recovery": self = .scanRecovery
        case "list_templates": self = .listTemplates
        case "save_template":
            self = .saveTemplate(
                name: try c.decode(String.self, forKey: "name"),
                replace: try c.decode(Bool.self, forKey: "replace"))
        case "new_from_template":
            self = .newFromTemplate(name: try c.decodeIfPresent(String.self, forKey: "name"))
        case "rename_template":
            self = .renameTemplate(
                name: try c.decode(String.self, forKey: "name"),
                newName: try c.decode(String.self, forKey: "new_name"))
        case "delete_template": self = .deleteTemplate(name: try c.decode(String.self, forKey: "name"))
        case "set_default_template":
            self = .setDefaultTemplate(name: try c.decodeIfPresent(String.self, forKey: "name"))
        case "inspect_qlab": self = .inspectQlab(path: try c.decode(String.self, forKey: "path"))
        case "import_qlab":
            self = .importQlab(
                path: try c.decode(String.self, forKey: "path"),
                cues: try c.decodeIfPresent([QlabCueChoice].self, forKey: "cues") ?? [],
                otherCues: try c.decodeIfPresent(QlabCueAction.self, forKey: "other_cues") ?? .placeholder,
                audioPatches: try c.decodeIfPresent([QlabPatchChoice].self, forKey: "audio_patches") ?? [],
                videoOutputs: try c.decodeIfPresent([QlabOutputChoice].self, forKey: "video_outputs") ?? [])
        case "discard_recovery":
            self = .discardRecovery(
                workspaceId: try c.decode(ModelID.self, forKey: "workspace_id"),
                pathHash: try c.decodeIfPresent(String.self, forKey: "path_hash"),
                modifiedMs: try c.decodeIfPresent(Int64.self, forKey: "modified_ms"))
        case "save": self = .save
        case "save_as": self = .saveAs(path: try c.decode(String.self, forKey: "path"))
        case "relink":
            self = .relink(
                folder: try c.decode(String.self, forKey: "folder"),
                preview: try c.decodeIfPresent(Bool.self, forKey: "preview") ?? false)
        case "copy_media": self = .copyMedia
        case "list_devices": self = .listDevices
        case "set_output_device":
            self = .setOutputDevice(device: try c.decodeIfPresent(String.self, forKey: "device"))
        case "preferences": self = .preferences
        case "set_preferences":
            self = .setPreferences(
                autosaveInterval: try c.decodeIfPresent(UInt32.self, forKey: "autosave_interval"),
                logLevel: try c.decodeIfPresent(UInt8.self, forKey: "log_level"),
                duplicateOscMs: try c.decodeIfPresent(UInt32.self, forKey: "duplicate_osc_ms"))
        case "osc_state": self = .oscState
        case "set_stand_back": self = .setStandBack(on: try c.decode(Bool.self, forKey: "on"))
        case "list_patch_mappings": self = .listPatchMappings
        case "preshow_check": self = .preshowCheck
        case "log_tail": self = .logTail(max: try c.decodeIfPresent(UInt32.self, forKey: "max"))
        case "set_buffer_size":
            self = .setBufferSize(
                device: try c.decode(String.self, forKey: "device"),
                frames: try c.decode(UInt32.self, forKey: "frames"))
        case "set_output_overrides":
            self = .setOutputOverrides(
                networkDisabled: try c.decode(Bool.self, forKey: "network_disabled"),
                network: try c.decodeIfPresent(NetworkOutputOverrides.self, forKey: "network"),
                timecodeDisabled: try c.decodeIfPresent(Bool.self, forKey: "timecode_disabled") ?? false,
                midi: try c.decodeIfPresent(MidiOverrides.self, forKey: "midi") ?? MidiOverrides())
        case "set_timecode_input_override":
            self = .setTimecodeInputOverride(disabled: try c.decode(Bool.self, forKey: "disabled"))
        case "set_network_input_overrides":
            self = .setNetworkInputOverrides(
                externalDisabled: try c.decode(Bool.self, forKey: "external_disabled"),
                localDisabled: try c.decode(Bool.self, forKey: "local_disabled"))
        case "list_midi_devices": self = .listMidiDevices
        case "list_input_devices": self = .listInputDevices
        case "set_midi_capture": self = .setMidiCapture(on: try c.decode(Bool.self, forKey: "on"))
        case "set_show_mode": self = .setShowMode(on: try c.decode(Bool.self, forKey: "on"))
        case "set_live_fade_preview": self = .setLiveFadePreview(on: try c.decode(Bool.self, forKey: "on"))
        case "set_osc_capture": self = .setOscCapture(on: try c.decode(Bool.self, forKey: "on"))
        case "set_always_audition": self = .setAlwaysAudition(on: try c.decode(Bool.self, forKey: "on"))
        case "set_audition_windows":
            self = .setAuditionWindows(
                open: try c.decode(Bool.self, forKey: "open"),
                every: try c.decodeIfPresent(Bool.self, forKey: "every") ?? false)
        case "set_patch_mapping":
            self = .setPatchMapping(
                patch: try c.decode(ModelID.self, forKey: "patch"),
                mapping: try c.decodeIfPresent(PatchMapping.self, forKey: "mapping"))
        case "store_patch_mapping":
            self = .storePatchMapping(
                patch: try c.decode(ModelID.self, forKey: "patch"),
                mapping: try c.decode(PatchMapping.self, forKey: "mapping"))
        case "store_route_display":
            guard let choice = RouteDisplayChoice(try c.decode(JSONValue.self, forKey: "choice")) else {
                throw DecodingError.dataCorruptedError(
                    forKey: "choice", in: c, debugDescription: "not a display choice")
            }
            self = .storeRouteDisplay(route: try c.decode(ModelID.self, forKey: "route"), choice: choice)
        case "snapshot": self = .snapshot
        case "waveform":
            self = .waveform(
                cue: try c.decode(ModelID.self, forKey: "cue"), start: try c.decode(Double.self, forKey: "start"),
                end: try c.decode(Double.self, forKey: "end"), buckets: try c.decode(UInt32.self, forKey: "buckets"))
        case "list_displays": self = .listDisplays
        case "list_route_displays": self = .listRouteDisplays
        case "set_route_display":
            self = .setRouteDisplay(
                route: try c.decode(ModelID.self, forKey: "route"),
                display: try c.decodeIfPresent(String.self, forKey: "display"),
                partial: try c.decodeIfPresent(DisplayPart.self, forKey: "partial"))
        case "set_stage_monitor":
            self = .setStageMonitor(
                stage: try c.decode(ModelID.self, forKey: "stage"), open: try c.decode(Bool.self, forKey: "open"))
        case "set_route_guides":
            self = .setRouteGuides(
                routes: try c.decode([ModelID].self, forKey: "routes"), show: try c.decode(Bool.self, forKey: "show"))
        case "set_region_grids":
            self = .setRegionGrids(
                stage: try c.decode(ModelID.self, forKey: "stage"),
                regions: try c.decode([ModelID].self, forKey: "regions"), show: try c.decode(Bool.self, forKey: "show"))
        case "set_grid_shade":
            self = .setGridShade(
                stage: try c.decode(ModelID.self, forKey: "stage"), shade: try c.decode(String.self, forKey: "shade"))
        case "set_grid_blends":
            self = .setGridBlends(
                stage: try c.decode(ModelID.self, forKey: "stage"), blends: try c.decode(Bool.self, forKey: "blends"))
        case "sequence_span": self = .sequenceSpan(cue: try c.decode(ModelID.self, forKey: "cue"))
        case "list_show_files": self = .listShowFiles(kind: try c.decode(String.self, forKey: "kind"))
        case "cue_still":
            self = .cueStill(
                cue: try c.decode(ModelID.self, forKey: "cue"),
                have: try c.decodeIfPresent(String.self, forKey: "have"),
                from: try c.decode(UInt32.self, forKey: "from"))
        case "collaboration": self = .collaboration
        case "set_sharing": self = .setSharing(on: try c.decode(Bool.self, forKey: "on"))
        case "set_guest_rights":
            self = .setGuestRights(
                key: try c.decode(String.self, forKey: "key"),
                rights: try c.decode(RightsChange.self, forKey: "rights"))
        case "forget_guest": self = .forgetGuest(key: try c.decode(String.self, forKey: "key"))
        case "set_ask_first": self = .setAskFirst(on: try c.decode(Bool.self, forKey: "on"))
        case "answer_guest":
            self = .answerGuest(
                key: try c.decode(String.self, forKey: "key"),
                rights: try c.decodeIfPresent(CollabRights.self, forKey: "rights"))
        case "set_selection": self = .setSelection(cues: try c.decode([ModelID].self, forKey: "cues"))
        case "cancel_join": self = .cancelJoin(join: try c.decode(UInt64.self, forKey: "join"))
        case "set_remote_rights":
            self = .setRemoteRights(try c.decode(CollabRights.self, forKey: "rights"))
        case "join_show":
            self = .joinShow(
                address: try c.decode(String.self, forKey: "address"),
                code: try c.decodeIfPresent(String.self, forKey: "code"),
                workspace: try c.decodeIfPresent(ModelID.self, forKey: "workspace"),
                found: try c.decodeIfPresent(String.self, forKey: "found"))
        case "find_shows": self = .findShows(again: try c.decodeIfPresent(Bool.self, forKey: "again") ?? false)
        case "list_hosts": self = .listHosts
        case "forget_host": self = .forgetHost(key: try c.decode(String.self, forKey: "key"))
        #if DEBUG
            case "advance": self = .advance(frames: try c.decode(UInt64.self, forKey: "frames"))
            case "lose_device": self = .loseDevice(device: try c.decodeIfPresent(String.self, forKey: "device"))
            case "restore_device":
                self = .restoreDevice(device: try c.decodeIfPresent(String.self, forKey: "device"))
            case "set_default_device": self = .setDefaultDevice(device: try c.decode(String.self, forKey: "device"))
            case "drop_out":
                self = .dropOut(
                    device: try c.decodeIfPresent(String.self, forKey: "device"),
                    count: try c.decode(UInt32.self, forKey: "count"))
            case "stage_test_card":
                self = .stageTestCard(
                    stage: try c.decode(ModelID.self, forKey: "stage"),
                    frame: try c.decode(UInt16.self, forKey: "frame"))
            case "stage_probe":
                self = .stageProbe(
                    stage: try c.decode(ModelID.self, forKey: "stage"),
                    points: try c.decode([[Double]].self, forKey: "points"))
            case "display_probe":
                self = .displayProbe(
                    display: try c.decode(String.self, forKey: "display"),
                    points: try c.decode([[Double]].self, forKey: "points"))
            case "midi_plug":
                self = .midiPlug(
                    name: try c.decode(String.self, forKey: "name"), output: try c.decode(Bool.self, forKey: "output"))
            case "midi_unplug": self = .midiUnplug(name: try c.decode(String.self, forKey: "name"))
            case "midi_play":
                self = .midiPlay(
                    device: try c.decode(String.self, forKey: "device"),
                    bytes: try c.decode([UInt8].self, forKey: "bytes"))
            case "midi_sent": self = .midiSent
            case "input_plug":
                self = .inputPlug(
                    name: try c.decode(String.self, forKey: "name"),
                    channels: try c.decode(Int.self, forKey: "channels"))
            case "input_unplug": self = .inputUnplug(name: try c.decode(String.self, forKey: "name"))
            case "input_access": self = .inputAccess(try c.decode(MicrophoneAccess.self, forKey: "access"))
            case "input_ltc":
                self = .inputLtc(
                    name: try c.decode(String.self, forKey: "name"), channel: try c.decode(Int.self, forKey: "channel"),
                    code: try c.decodeIfPresent(InputLtcCode.self, forKey: "code"))
            case "monitor_probe":
                self = .monitorProbe(
                    stage: try c.decode(ModelID.self, forKey: "stage"),
                    width: try c.decode(UInt32.self, forKey: "width"),
                    height: try c.decode(UInt32.self, forKey: "height"),
                    points: try c.decode([[Double]].self, forKey: "points"))
        #endif
        case let other:
            throw DecodingError.dataCorrupted(.init(codingPath: c.codingPath, debugDescription: "request \(other)"))
        }
    }
}

#if DEBUG
    /// The LTC an `inputLtc` request plays: at `rate` from the label `startFrame` (a frame index at
    /// that rate, as a Timecode cue's), its peak `level` (0 to 1).
    struct InputLtcCode: Hashable, Sendable, Codable {
        var rate: String
        var startFrame: Int
        var level: Double

        init(rate: TimecodeRate, startFrame: Int, level: Double = 0.5) {
            self.rate = rate.rawValue
            self.startFrame = startFrame
            self.level = level
        }

        enum CodingKeys: String, CodingKey {
            case rate, level
            case startFrame = "start_frame"
        }
    }
#endif

// A doc id is a JSON number on the wire (the engine's `DocId`, u64); the app keys stores and
// windows by it as a `ModelID` holding its decimal digits (`ModelID(doc:)`, `docNumber`).
extension ModelID {
    /// A doc id as the engine sends it.
    init(doc: UInt64) { self.init(String(doc)) }

    /// The wire form of a doc id; nil when this is not one.
    var docNumber: UInt64? { UInt64(raw) }

    /// Encodes this doc id as the engine's number, or fails (a doc id is never anything else).
    func encodeDoc<K: CodingKey>(in c: inout KeyedEncodingContainer<K>, forKey key: K) throws {
        guard let n = docNumber else {
            throw EncodingError.invalidValue(
                raw, .init(codingPath: c.codingPath + [key], debugDescription: "not a doc id"))
        }
        try c.encode(n, forKey: key)
    }
}

/// `hello`. `workspace` binds the connection to one open workspace; absent (and omitted from the
/// JSON) it is the unbound app connection. `pid` is this process: while it runs, an engine that
/// lost the app connection waits for it to reconnect instead of relaunching the app (#168).
struct Hello: Hashable, Sendable, Codable {
    var protocolVersion: UInt32
    var token: String
    var clientName: String
    var workspace: ModelID?
    var pid: UInt32?

    enum CodingKeys: String, CodingKey {
        case type, token, workspace, pid
        case protocolVersion = "protocol_version"
        case clientName = "client_name"
    }

    init(
        protocolVersion: UInt32, token: String, clientName: String, workspace: ModelID? = nil, pid: UInt32? = nil
    ) {
        self.protocolVersion = protocolVersion
        self.token = token
        self.clientName = clientName
        self.workspace = workspace
        self.pid = pid
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        protocolVersion = try c.decode(UInt32.self, forKey: .protocolVersion)
        token = try c.decode(String.self, forKey: .token)
        clientName = try c.decode(String.self, forKey: .clientName)
        workspace = try c.decodeIfPresent(UInt64.self, forKey: .workspace).map(ModelID.init(doc:))
        pid = try c.decodeIfPresent(UInt32.self, forKey: .pid)
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode("hello", forKey: .type)
        try c.encode(protocolVersion, forKey: .protocolVersion)
        try c.encode(token, forKey: .token)
        try c.encode(clientName, forKey: .clientName)
        try workspace?.encodeDoc(in: &c, forKey: .workspace)
        try c.encodeIfPresent(pid, forKey: .pid)
    }
}

/// The modifier keys of a `hotkey` message (all four always on the wire).
struct HotkeyModifiers: Hashable, Sendable, Codable {
    var shift = false
    var control = false
    /// Option.
    var alt = false
    var command = false
}

extension HotkeyModifiers {
    /// Those of a show-file hotkey.
    init(of hotkey: JSONValue) {
        let m = hotkey["modifiers"]
        self.init(
            shift: m?["shift"] == .bool(true), control: m?["control"] == .bool(true),
            alt: m?["alt"] == .bool(true), command: m?["command"] == .bool(true))
    }
}

enum ClientMessage: Hashable, Sendable, Codable {
    case hello(Hello)
    /// `coalesce`: edits sent with the same key join one undo step;
    /// absent on the wire when nil.
    case command(id: UInt64, Command, coalesce: String? = nil)
    case transport(id: UInt64, TransportAction)
    case undo(id: UInt64)
    case redo(id: UInt64)
    case request(id: UInt64, Request)
    case goodbye(shutdown: Bool)
    /// Close a workspace: the bound one, or `doc` from any connection. Refused with
    /// `unsaved_changes` unless `discardChanges`.
    case close(id: UInt64, doc: ModelID?, discardChanges: Bool)
    /// The app-scope Panic (Esc): every open workspace, on any connection.
    case panic(id: UInt64)
    /// A cue hotkey went down (`up` false) or up, app-scope: the engine matches it against every
    /// open workspace's cue hotkeys and starts those cues (or sends them their release).
    case hotkey(id: UInt64, key: String, modifiers: HotkeyModifiers, up: Bool)

    func encode(to encoder: Encoder) throws {
        switch self {
        case .hello(let h): try h.encode(to: encoder)
        case .command(let id, let cmd, let coalesce):
            var fields: Fields = [("id", id), ("command", cmd)]
            if let coalesce { fields.append(("coalesce", coalesce)) }
            try encodeTagged("command", fields, to: encoder)
        case .transport(let id, let a): try encodeTagged("transport", [("id", id), ("action", a)], to: encoder)
        case .undo(let id): try encodeTagged("undo", [("id", id)], to: encoder)
        case .redo(let id): try encodeTagged("redo", [("id", id)], to: encoder)
        case .request(let id, let r): try encodeTagged("request", [("id", id), ("request", r)], to: encoder)
        case .goodbye(let s): try encodeTagged("goodbye", [("shutdown", s)], to: encoder)
        case .close(let id, let doc, let discard):
            var c = encoder.container(keyedBy: Key.self)
            try c.encode("close", forKey: "type")
            try c.encode(id, forKey: "id")
            try doc?.encodeDoc(in: &c, forKey: "doc")
            if discard { try c.encode(true, forKey: "discard_changes") }
        case .panic(let id): try encodeTagged("panic", [("id", id)], to: encoder)
        case .hotkey(let id, let key, let modifiers, let up):
            try encodeTagged(
                "hotkey", [("id", id), ("key", key), ("modifiers", modifiers), ("phase", up ? "up" : "down")],
                to: encoder)
        }
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        func id() throws -> UInt64 { try c.decode(UInt64.self, forKey: "id") }
        switch try c.decode(String.self, forKey: "type") {
        case "hello": self = .hello(try Hello(from: decoder))
        case "command":
            self = .command(
                id: try id(), try c.decode(Command.self, forKey: "command"),
                coalesce: try c.decodeIfPresent(String.self, forKey: "coalesce"))
        case "transport": self = .transport(id: try id(), try c.decode(TransportAction.self, forKey: "action"))
        case "undo": self = .undo(id: try id())
        case "redo": self = .redo(id: try id())
        case "request": self = .request(id: try id(), try c.decode(Request.self, forKey: "request"))
        case "goodbye": self = .goodbye(shutdown: try c.decodeIfPresent(Bool.self, forKey: "shutdown") ?? false)
        case "close":
            self = .close(
                id: try id(), doc: try c.decodeIfPresent(UInt64.self, forKey: "doc").map(ModelID.init(doc:)),
                discardChanges: try c.decodeIfPresent(Bool.self, forKey: "discard_changes") ?? false)
        case "panic": self = .panic(id: try id())
        case "hotkey":
            self = .hotkey(
                id: try id(), key: try c.decode(String.self, forKey: "key"),
                modifiers: try c.decodeIfPresent(HotkeyModifiers.self, forKey: "modifiers") ?? HotkeyModifiers(),
                up: try c.decodeIfPresent(String.self, forKey: "phase") == "up")
        case let other:
            throw DecodingError.dataCorrupted(
                .init(codingPath: c.codingPath, debugDescription: "client message \(other)"))
        }
    }

    /// `timing` goes with a transport action or a hotkey only.
    func text(timing: Timing? = nil) throws -> String {
        let enc = JSONEncoder()
        enc.outputFormatting = [.withoutEscapingSlashes]
        switch self {
        case .transport, .hotkey:
            return String(decoding: try enc.encode(TimedMessage(message: self, timing: timing)), as: UTF8.self)
        default: return String(decoding: try enc.encode(self), as: UTF8.self)
        }
    }
}

/// When a transport action or a hotkey was sent, and until when its answer is waited for, on the computer's
/// steady clock in milliseconds: what would start something is not carried out after that.
struct Timing: Hashable, Sendable, Codable {
    let sentMs: UInt64
    let untilMs: UInt64

    enum CodingKeys: String, CodingKey {
        case sentMs = "sent_ms"
        case untilMs = "until_ms"
    }
}

/// A message with its `timing` beside its own fields.
struct TimedMessage: Codable {
    let message: ClientMessage
    let timing: Timing?

    private enum CodingKeys: String, CodingKey { case timing }

    init(message: ClientMessage, timing: Timing?) {
        self.message = message
        self.timing = timing
    }

    init(from decoder: Decoder) throws {
        message = try ClientMessage(from: decoder)
        timing = try decoder.container(keyedBy: CodingKeys.self).decodeIfPresent(Timing.self, forKey: .timing)
    }

    func encode(to encoder: Encoder) throws {
        try message.encode(to: encoder)
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encodeIfPresent(timing, forKey: .timing)
    }
}

/// PB-10: the MIDI overrides (`set_output_overrides` `midi`, the status's `midi_overrides`): each
/// kind of MIDI input and output switched off on its own. A field left out is off.
struct MidiOverrides: Hashable, Sendable, Codable {
    var voiceInputDisabled = false
    var mscInputDisabled = false
    var sysexInputDisabled = false
    var voiceOutputDisabled = false
    var mscOutputDisabled = false
    var sysexOutputDisabled = false

    enum CodingKeys: String, CodingKey {
        case voiceInputDisabled = "voice_input_disabled"
        case mscInputDisabled = "msc_input_disabled"
        case sysexInputDisabled = "sysex_input_disabled"
        case voiceOutputDisabled = "voice_output_disabled"
        case mscOutputDisabled = "msc_output_disabled"
        case sysexOutputDisabled = "sysex_output_disabled"
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func flag(_ k: CodingKeys) throws -> Bool { try c.decodeIfPresent(Bool.self, forKey: k) ?? false }
        voiceInputDisabled = try flag(.voiceInputDisabled)
        mscInputDisabled = try flag(.mscInputDisabled)
        sysexInputDisabled = try flag(.sysexInputDisabled)
        voiceOutputDisabled = try flag(.voiceOutputDisabled)
        mscOutputDisabled = try flag(.mscOutputDisabled)
        sysexOutputDisabled = try flag(.sysexOutputDisabled)
    }

    /// No override on: MIDI in and out as set.
    var isOff: Bool { self == MidiOverrides() }
}

/// A MIDI voice message as the engine names it (`midi_captured`): `command` a wire name
/// (`note_on`, `control_change`, ...), `channel` 1 to 16.
struct MidiVoiceMessage: Hashable, Sendable, Decodable {
    let command: String
    let channel: UInt8
    let data1: UInt8
    let data2: UInt8
}
