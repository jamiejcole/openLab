// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

// Engine -> client messages (docs/protocol.md section 4; Rust: openlab-core::protocol::server).
// Decode only. Adding a message is one case here plus one fixture; an unknown `type` decodes to
// `.unknown` so a newer engine cannot kill the connection.

/// `MAX_SERVER_FRAME_BYTES`: the largest frame the engine sends (a whole snapshot).
let maxServerFrameBytes = 32 * 1024 * 1024

/// A tagged object the UI shows but does not branch on yet (warnings, problems, resolutions).
/// Kept as data so a new variant is displayed, not fatal.
struct WireVariant: Hashable, Sendable, Decodable {
    let type: String
    let json: JSONValue
    init(from decoder: Decoder) throws {
        json = try JSONValue(from: decoder)
        guard let t = json["type"]?.stringValue else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "no type"))
        }
        type = t
    }
}
typealias WireWarning = WireVariant
typealias WireProblem = WireVariant

extension WireProblem {
    /// The cue plays in spite of it (core's `lets_play`): a mistake that takes nothing from what it does.
    var letsPlay: Bool { type == "continue_in_timeline" }
}

/// A list in an engine message without the items this app cannot read (a cue state or a wait of another
/// version): one of them must not cost the message, or every row, playhead and time beside it would stand
/// still while the show runs. What is left out is told in the log, once.
@propertyWrapper struct Known<Item: Decodable & Sendable>: Decodable, Sendable {
    var wrappedValue: [Item]

    init(wrappedValue: [Item]) { self.wrappedValue = wrappedValue }

    init(from decoder: Decoder) throws {
        var list = try decoder.unkeyedContainer()
        wrappedValue = []
        while !list.isAtEnd {
            do { wrappedValue.append(try list.decode(Item.self)) } catch {
                // An item that failed is still the next one: reading it as it is steps over it.
                LeftOut.note(try list.decode(JSONValue.self))
            }
        }
    }
}

private enum LeftOut {
    private static let lock = NSLock()
    /// Each told once: a wait's countdown comes many times a second.
    nonisolated(unsafe) private static var told: Set<String> = []

    static func note(_ item: JSONValue) {
        let words = ["type", "state", "wait", "level", "kind"].compactMap { key in
            item[key]?.stringValue.map { "\(key) \($0.prefix(100))" }
        }
        let what = words.joined(separator: ", ")
        lock.lock()
        let isNew = told.count < 100 && told.insert(what).inserted
        lock.unlock()
        if isNew {
            engineLog.notice("left out of an engine message, not known here: \(what, privacy: .public)")
        }
    }
}

enum WireCueState: String, Hashable, Sendable, Codable, CaseIterable {
    case idle, loaded, running, paused, fading, stopping, broken
    case preWaiting = "pre_waiting"
    case postWaiting = "post_waiting"

    /// A live cue: the Active Cues panel lists it and closing or quitting asks first. QLab shows a
    /// cue as active while it plays or is paused; waiting and stopping cues are live too.
    var isActive: Bool {
        switch self {
        case .running, .paused, .fading, .preWaiting, .postWaiting, .stopping: return true
        case .idle, .loaded, .broken: return false
        }
    }
}

enum WireBrokenReason: String, Hashable, Sendable, Codable, CaseIterable {
    case voiceRejected = "voice_rejected"
    case streamFailed = "stream_failed"
    case deviceLost = "device_lost"
    /// A Video cue's picture could not be decoded or drawn.
    case decodeFailed = "decode_failed"
}

enum RuntimeChange: Sendable, Decodable {
    /// `tailing`: the cue's effects still sound after it ended, whatever its state is now (absent: false).
    /// `crossfade`: `out` while the cue falls in its playlist's crossfade (absent: nil).
    case cueState(cue: ModelID, state: WireCueState, reason: WireBrokenReason?, tailing: Bool, crossfade: String? = nil)
    case problems(cue: ModelID, problems: [WireProblem])
    case groupWarning(group: ModelID, warning: Bool)
    /// `active`: the move made its list the one GO acts on (absent: false, the active list stays).
    /// `rev`: the number of the change, higher than any before it; a GO has one also where it leaves the playhead.
    case playhead(list: ModelID, cue: ModelID?, rev: UInt64, active: Bool = false, by: HeadMover? = nil)
    /// `fading`: a panic is fading it out, so it still sounds and can be previewed afresh.
    case preview(cue: ModelID, active: Bool, fading: Bool = false)
    /// The cue was started since it was last reset (`true`) or a reset undid that: a played cue shows
    /// its second colour.
    case played(cue: ModelID, played: Bool)
    /// The child a Playlist group plays next (nil: none), marked on the group's box.
    case playlistNext(group: ModelID, cue: ModelID?)
    /// Double-GO protection began (a GO now is ignored) or ended.
    case goProtection(active: Bool)
    case warning(WireWarning)
    /// Every field nil: the cue's lengths are not known now (drop what is held).
    case mediaDuration(CueMediaDuration)
    /// What a group or a playlist's child shows now; both fields nil: nothing (drop what is held).
    case shownTimes(CueShownTimes)
    /// TRG-04: what a cue list following timecode reads now.
    case timecodeInput(TimecodeInputStatus)
    /// PB-09: the cue started or stopped running or previewing on the audition outputs.
    case auditioning(cue: ModelID, active: Bool)
    case unknown(String)

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        switch try c.decode(String.self, forKey: "type") {
        case "cue_state":
            let reason = try c.decodeIfPresent(String.self, forKey: "reason")
            self = .cueState(
                cue: try c.decode(ModelID.self, forKey: "cue"), state: try c.decode(WireCueState.self, forKey: "state"),
                reason: reason.flatMap(WireBrokenReason.init(rawValue:)),
                tailing: try c.decodeIfPresent(Bool.self, forKey: "tailing") ?? false,
                crossfade: try c.decodeIfPresent(String.self, forKey: "crossfade"))
        case "problems":
            self = .problems(
                cue: try c.decode(ModelID.self, forKey: "cue"),
                problems: try c.decode([WireProblem].self, forKey: "problems"))
        case "group_warning":
            self = .groupWarning(
                group: try c.decode(ModelID.self, forKey: "group"), warning: try c.decode(Bool.self, forKey: "warning"))
        case "playhead":
            self = .playhead(
                list: try c.decode(ModelID.self, forKey: "list"),
                cue: try c.decodeIfPresent(ModelID.self, forKey: "cue"),
                rev: try c.decodeIfPresent(UInt64.self, forKey: "rev") ?? 0,
                active: try c.decodeIfPresent(Bool.self, forKey: "active") ?? false,
                by: try c.decodeIfPresent(HeadMover.self, forKey: "by"))
        case "preview":
            self = .preview(
                cue: try c.decode(ModelID.self, forKey: "cue"), active: try c.decode(Bool.self, forKey: "active"),
                fading: try c.decodeIfPresent(Bool.self, forKey: "fading") ?? false)
        case "played":
            self = .played(
                cue: try c.decode(ModelID.self, forKey: "cue"), played: try c.decode(Bool.self, forKey: "played"))
        case "playlist_next":
            self = .playlistNext(
                group: try c.decode(ModelID.self, forKey: "group"),
                cue: try c.decodeIfPresent(ModelID.self, forKey: "cue"))
        case "go_protection":
            self = .goProtection(active: try c.decode(Bool.self, forKey: "active"))
        case "warning":
            self = .warning(try c.decode(WireWarning.self, forKey: "warning"))
        case "media_duration":
            self = .mediaDuration(try CueMediaDuration(from: decoder))
        case "shown_times":
            self = .shownTimes(try CueShownTimes(from: decoder))
        case "timecode_input":
            self = .timecodeInput(try TimecodeInputStatus(from: decoder))
        case "auditioning":
            self = .auditioning(
                cue: try c.decode(ModelID.self, forKey: "cue"), active: try c.decode(Bool.self, forKey: "active"))
        case let other:
            self = .unknown(other)
        }
    }
}

/// A cue list's incoming timecode (`timecode_input`): its state, the frame now (an index at the list's
/// format's labels; nil while waiting), the freewheel time left, the format the stream says it has (nil:
/// not known) and why no code locks (nil: no problem). An unknown state or problem reads as nil.
struct TimecodeInputStatus: Hashable, Sendable, Decodable {
    enum State: String, Hashable, Sendable, Decodable {
        case off, waiting, running, freewheel
    }

    enum Problem: String, Hashable, Sendable, Decodable {
        case sourceMissing = "source_missing"
        case unreadable, backwards
    }

    let list: ModelID
    let state: State?
    let frame: UInt32?
    let freewheelLeft: Double?
    /// `fps_24`, `fps_25`, `fps_30_df` or `fps_30_nd`.
    let formatSeen: String?
    let problem: Problem?

    enum CodingKeys: String, CodingKey {
        case list, state, frame, problem
        case freewheelLeft = "freewheel_left"
        case formatSeen = "format_seen"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        list = try c.decode(ModelID.self, forKey: .list)
        state = (try c.decodeIfPresent(String.self, forKey: .state)).flatMap(State.init(rawValue:))
        frame = try c.decodeIfPresent(UInt32.self, forKey: .frame)
        freewheelLeft = try c.decodeIfPresent(Double.self, forKey: .freewheelLeft)
        formatSeen = try c.decodeIfPresent(String.self, forKey: .formatSeen)
        problem = (try c.decodeIfPresent(String.self, forKey: .problem)).flatMap(Problem.init(rawValue:))
    }
}

struct CueStateEntry: Sendable, Decodable {
    let cue: ModelID
    let state: WireCueState
    let reason: WireBrokenReason?
    /// As in the `cue_state` runtime change (absent: nil, false).
    let tailing: Bool?
    let crossfade: String?
}

extension CueStateEntry {
    private enum CodingKeys: String, CodingKey { case cue, state, reason, tailing, crossfade }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        cue = try c.decode(ModelID.self, forKey: .cue)
        state = try c.decode(WireCueState.self, forKey: .state)
        reason = (try c.decodeIfPresent(String.self, forKey: .reason)).flatMap(WireBrokenReason.init(rawValue:))
        tailing = try c.decodeIfPresent(Bool.self, forKey: .tailing)
        crossfade = try c.decodeIfPresent(String.self, forKey: .crossfade)
    }
}

/// The effects this engine has, of sound (AUD-16) and of pictures (VID-10) (core's `EffectCatalogue`), sent in `welcome`: the only
/// source of their parameters, ranges, units and defaults. Keys, never words to show.
struct EffectCatalogue: Hashable, Sendable, Decodable {
    let maxPerCue: Int
    let maxPerOutput: Int
    let kinds: [EffectSpec]
    enum CodingKeys: String, CodingKey {
        case kinds
        case maxPerCue = "max_per_cue"
        case maxPerOutput = "max_per_output"
    }
}

/// One kind of effect (`eq`, `reverb`, `colour`, `key`, ...) with its parameters, in order.
struct EffectSpec: Hashable, Sendable, Decodable {
    let kind: String
    /// What it works on: `sound` or `picture`.
    let medium: String
    let params: [EffectParam]
}

/// One parameter of an effect. A dot in `key` is a nested object in the stored `params`:
/// `band_1.freq` is `params.band_1.freq`.
struct EffectParam: Hashable, Sendable, Decodable {
    enum Range: Hashable, Sendable {
        case toggle(initial: Bool)
        /// Any number from `min` to `max`.
        case number(min: Double, max: Double, initial: Double, unit: String)
        /// One of `values`, ascending.
        case choice(values: [Double], initial: Double, unit: String)
        /// A type this app does not know: the parameter is not offered.
        case unknown(String)
    }

    let key: String
    /// Numbers that share one are one control (`colour`: red, green, blue, drawn as a swatch).
    let group: String?
    var range: Range

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        func number(_ name: Key) throws -> Double { try c.decode(Double.self, forKey: name) }
        func unit() throws -> String { try c.decode(String.self, forKey: "unit") }
        key = try c.decode(String.self, forKey: "key")
        group = try c.decodeIfPresent(String.self, forKey: "group")
        switch try c.decode(String.self, forKey: "type") {
        case "switch":
            range = .toggle(initial: try c.decode(Bool.self, forKey: "default"))
        case "number":
            range = .number(
                min: try number("min"), max: try number("max"), initial: try number("default"), unit: try unit())
        case "choice":
            range = .choice(
                values: try c.decode([Double].self, forKey: "values"), initial: try number("default"),
                unit: try unit())
        case let other:
            range = .unknown(other)
        }
    }
}

struct CueProblems: Sendable, Decodable {
    let cue: ModelID
    let problems: [WireProblem]
}

struct PlaylistNextEntry: Sendable, Decodable {
    let group: ModelID
    let cue: ModelID
}

struct PlayheadEntry: Sendable, Decodable {
    let list: ModelID
    /// Nil: past the list's last cue.
    let cue: ModelID?
    /// The number of the change that put it there.
    let rev: UInt64
}

struct Snapshot: Sendable, Decodable {
    var revision: UInt64
    var runtimeSeq: UInt64
    var document: DocumentState
    var workspace: WorkspaceModel
    @Known var cueStates: [CueStateEntry]
    var problems: [CueProblems]
    var groupWarnings: [ModelID]
    var playheads: [PlayheadEntry]
    /// The list GO acts on (absent: the first that is not a cart).
    var activeList: ModelID?
    var previewing: [ModelID]
    /// Those of `previewing` a panic is fading out (absent: none).
    var previewsFading: [ModelID]?
    /// Cues started since they were last reset (absent: none).
    var played: [ModelID]?
    /// Each Playlist group's next child (absent: none).
    var playlistNext: [PlaylistNextEntry]?
    var warnings: [WireWarning]
    /// Absent (none known): nil.
    var mediaDurations: [CueMediaDuration]?
    /// What each group and playlist child shows (absent: none).
    var shownTimes: [CueShownTimes]?
    /// Cues on the audition outputs (PB-09; absent: none).
    var auditioning: [ModelID]?
    enum CodingKeys: String, CodingKey {
        case revision, document, workspace, problems, playheads, previewing, played, warnings, auditioning
        case runtimeSeq = "runtime_seq"
        case previewsFading = "previews_fading"
        case cueStates = "cue_states"
        case activeList = "active_list"
        case groupWarnings = "group_warnings"
        case playlistNext = "playlist_next"
        case mediaDurations = "media_durations"
        case shownTimes = "shown_times"
    }
}

/// What the cue list shows for a group and for a playlist's child, in seconds, as the engine
/// worked it out for display (`shown_times`).
struct CueShownTimes: Hashable, Sendable, Decodable {
    let cue: ModelID
    /// A group's length (nil: it has none).
    let length: Double?
    /// A playlist child's time to the next one, shown as its Post-Wait (nil: not such a child).
    let postWait: Double?

    enum CodingKeys: String, CodingKey {
        case cue, length
        case postWait = "post_wait"
    }
}

struct ProgressItem: Hashable, Sendable, Decodable {
    let cue: ModelID
    let elapsed: Double
    let remaining: Double?
    /// Seconds into the media file an audio cue's voice is at, slices, loop passes and devamps
    /// applied by the engine. Absent: nil.
    let position: Double?
}

/// The levels of an output patch a Fade cue aimed at it has moved, as they are now (CT-10). A level
/// not listed is at the patch's saved value, which such a Fade never changes.
struct PatchLiveLevels: Hashable, Sendable, Decodable {
    let patch: ModelID
    let levels: [PatchLiveLevel]
}

extension PatchLiveLevels {
    private enum CodingKeys: String, CodingKey { case patch, levels }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        patch = try c.decode(ModelID.self, forKey: .patch)
        levels = try c.decode(Known<PatchLiveLevel>.self, forKey: .levels).wrappedValue
    }
}

/// One moved level of a patch: its main level, a cue output's, a crosspoint's or a device output's
/// (0-based), in dB (-120 silent).
struct PatchLiveLevel: Hashable, Sendable, Decodable {
    enum Level: String, Hashable, Sendable, Decodable {
        case master
        case output
        case crosspoint
        case deviceOutput = "device_output"
    }
    let level: Level
    let output: Int?
    let deviceOutput: Int?
    let db: Double

    enum CodingKeys: String, CodingKey {
        case level, output, db
        case deviceOutput = "device_output"
    }
}

/// A pre-wait or post-wait counting down, in seconds; it always has an end.
struct WaitProgress: Hashable, Sendable, Decodable {
    enum Kind: String, Hashable, Sendable, Decodable {
        case preWait = "pre_wait"
        case postWait = "post_wait"
    }
    let cue: ModelID
    let wait: Kind
    let elapsed: Double
    let remaining: Double
}

struct OutputMeter: Sendable, Decodable {
    let patch: ModelID
    /// One per cue output: the device output this machine maps it to.
    let peaks: [Float]
    /// One per cue output: the cue output itself after its level and mute in the patch, before
    /// the crosspoints (empty from an engine that predates it).
    let cueOutputs: [Float]

    init(patch: ModelID, peaks: [Float], cueOutputs: [Float] = []) {
        self.patch = patch
        self.peaks = peaks
        self.cueOutputs = cueOutputs
    }

    private enum CodingKeys: String, CodingKey {
        case patch, peaks
        case cueOutputs = "cue_outputs"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        patch = try c.decode(ModelID.self, forKey: .patch)
        peaks = try c.decode([Float].self, forKey: .peaks)
        cueOutputs = try c.decodeIfPresent([Float].self, forKey: .cueOutputs) ?? []
    }
}

struct CueMeter: Sendable, Decodable {
    let cue: ModelID
    let peaks: [Float]
}

enum LogLevel: String, Sendable, Decodable { case error, warn, info, debug }

/// An engine error code. A string so a code added later still decodes.
struct ErrorCode: Hashable, Sendable, Codable, ExpressibleByStringLiteral, CustomStringConvertible {
    let raw: String
    init(stringLiteral value: String) { raw = value }
    init(from decoder: Decoder) throws { raw = try decoder.singleValueContainer().decode(String.self) }
    func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(raw)
    }
    var description: String { raw }

    static let protocolVersionMismatch: ErrorCode = "protocol_version_mismatch"
    static let badToken: ErrorCode = "bad_token"
    static let badRequest: ErrorCode = "bad_request"
    static let unknownMessage: ErrorCode = "unknown_message"
    static let commandRefused: ErrorCode = "command_refused"
    static let notFound: ErrorCode = "not_found"
    static let noWorkspace: ErrorCode = "no_workspace"
    static let unsavedChanges: ErrorCode = "unsaved_changes"
    static let io: ErrorCode = "io"
    /// A template of that name is there already.
    static let alreadyExists: ErrorCode = "already_exists"
    static let badShowFile: ErrorCode = "bad_show_file"
    /// A show file saved by a newer openLab: not opened, not damaged.
    static let showFileTooNew: ErrorCode = "show_file_too_new"
    static let unsupported: ErrorCode = "unsupported"
    static let `internal`: ErrorCode = "internal"
    /// `inspectQlab` / `importQlab` of a file that is not a QLab workspace.
    static let notQlabWorkspace: ErrorCode = "not_qlab_workspace"
    /// A QLab workspace saved by QLab 4 or earlier.
    static let qlabTooOld: ErrorCode = "qlab_too_old"
    /// A QLab workspace that needs a newer QLab than openLab reads.
    static let qlabTooNew: ErrorCode = "qlab_too_new"
}

/// Collaboration (NET-06).
extension ErrorCode {
    // What a guest sent is refused by the show computer.
    /// Only the show computer may do it, whatever the guest's rights.
    static let hostOnly: ErrorCode = "host_only"
    /// No View right, or the show is not shared; also an answer to `joinShow`.
    static let noAccess: ErrorCode = "no_access"
    static let needsEdit: ErrorCode = "needs_edit"
    static let needsControl: ErrorCode = "needs_control"
    static let showModeViewOnly: ErrorCode = "show_mode_view_only"
    /// A start or playhead move took over a second to arrive.
    static let tooLate: ErrorCode = "too_late"
    /// It had its turn after this app had stopped waiting for it, and would have started something.
    static let overdue: ErrorCode = "overdue"
    static let fileOutsideShow: ErrorCode = "file_outside_show"
    // `joinShow` is refused.
    static let hostUnreachable: ErrorCode = "host_unreachable"
    static let wrongCode: ErrorCode = "wrong_code"
    static let codeNeeded: ErrorCode = "code_needed"
    /// The show computer's operator turned this computer away,
    static let notLetIn: ErrorCode = "not_let_in"
    /// or did not answer in time.
    static let nobodyAnswered: ErrorCode = "nobody_answered"
    static let alreadyStarted: ErrorCode = "already_started"
    /// The cue seen to stand by cannot be gone to any more, or it is not known what came since.
    static let goOutdated: ErrorCode = "go_outdated"
    /// `cancelJoin` gave it up.
    static let cancelled: ErrorCode = "cancelled"
    /// Too many wrong codes: wait and try again.
    static let joinLocked: ErrorCode = "join_locked"
    /// Another computer than the one joined before answers at that address.
    static let hostChanged: ErrorCode = "host_changed"
    /// The other computer has another openLab version (`ErrorBody.version`).
    static let otherVersion: ErrorCode = "other_version"
    /// The link dropped before the show computer answered: it may have been done or not. (Down
    /// already, what was asked is `hostUnreachable`: not sent.)
    static let outcomeUnknown: ErrorCode = "outcome_unknown"
}

struct ErrorBody: Hashable, Sendable, Decodable {
    let code: ErrorCode
    let message: String
    /// With `otherVersion`: the openLab version of the other computer.
    var version: String? = nil
}

/// One patch's place on this machine; nil `mapping`: never mapped, or cleared.
struct PatchMappingEntry: Hashable, Sendable, Decodable {
    let patch: ModelID
    let mapping: PatchMapping?
    /// Where the patch plays now (the device and channels), or why it cannot; nil from an engine
    /// that predates it.
    let resolution: WireVariant?
}

/// VID-01: a display the stage host can show an output route on. `id` is stable across restarts
/// (on macOS the display's UUID); sizes are pixels.
struct StageDisplay: Hashable, Sendable, Decodable {
    let id: String
    let name: String
    let width: UInt32
    let height: UInt32
    /// The display's fastest refresh rate in frames a second; 0 when unknown.
    let fps: UInt32
    /// The main display (the one with the menu bar): a new workspace's route goes there.
    let main: Bool

    init(id: String, name: String, width: UInt32, height: UInt32, fps: UInt32 = 0, main: Bool = false) {
        self.id = id
        self.name = name
        self.width = width
        self.height = height
        self.fps = fps
        self.main = main
    }

    private enum CodingKeys: String, CodingKey { case id, name, width, height, fps, main }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        width = try c.decode(UInt32.self, forKey: .width)
        height = try c.decode(UInt32.self, forKey: .height)
        fps = try c.decodeIfPresent(UInt32.self, forKey: .fps) ?? 0
        main = try c.decodeIfPresent(Bool.self, forKey: .main) ?? false
    }
}

/// The display one output route is shown on, on this machine, as it was when chosen.
struct DisplayChoice: Hashable, Sendable, Decodable {
    let display: String
    let name: String
    let width: UInt32
    let height: UInt32
    /// The part of the display the route is shown on (a splitter's output); nil: the whole display.
    var partial: DisplayPart?

    /// The pixel size the route is shown on: the part's, or the whole display's.
    var shownSize: (width: UInt32, height: UInt32) {
        partial?.size(ofWidth: width, height: height) ?? (width, height)
    }
}

/// One part of a display cut into `columns` x `rows` equal parts, as a display splitter makes one
/// large display of several outputs; `index` counts from 0 along the first row, then the next.
struct DisplayPart: Hashable, Sendable, Codable {
    let columns: Int
    let rows: Int
    let index: Int

    /// The layouts the route layout pop-up offers, QLab 5's: 2 to 4 wide, 2 to 4 high, and the
    /// grids of 2 to 4 columns by 2 to 4 rows.
    static let wide = (2...4).map { (columns: $0, rows: 1) }
    static let high = (2...4).map { (columns: 1, rows: $0) }
    static func grids(rows: Int) -> [(columns: Int, rows: Int)] { (2...4).map { (columns: $0, rows: rows) } }

    /// The part's size in pixels on a display of `width` x `height`: edges shared with its
    /// neighbours at their share of the side, rounded down, as the engine places it.
    func size(ofWidth width: UInt32, height: UInt32) -> (width: UInt32, height: UInt32) {
        guard columns >= 1, rows >= 1, index >= 0, index < columns * rows else { return (width, height) }
        let (col, row) = (index % columns, index / columns)
        func edge(_ n: Int, _ of: Int, _ side: UInt32) -> UInt32 { UInt32(UInt64(n) * UInt64(side) / UInt64(of)) }
        return (
            edge(col + 1, columns, width) - edge(col, columns, width),
            edge(row + 1, rows, height) - edge(row, rows, height)
        )
    }
}

/// Where an output route is: `shown` (on `display`), `hidden`, `no_display`, `display_missing`
/// (its `display`), `failed` (with `reason`).
struct RouteState: Hashable, Sendable, Decodable {
    let state: String
    let display: String?
    let reason: String?
}

/// WS-04: a copy of media into the show folder under way (`media_copy_progress`).
struct MediaCopyProgress: Hashable, Sendable, Decodable {
    let cues: [ModelID]
    let filesDone: UInt64
    let filesTotal: UInt64
    let bytesDone: UInt64
    let bytesTotal: UInt64
    let onDemand: Bool

    enum CodingKeys: String, CodingKey {
        case cues
        case filesDone = "files_done"
        case filesTotal = "files_total"
        case bytesDone = "bytes_done"
        case bytesTotal = "bytes_total"
        case onDemand = "on_demand"
    }
}

/// WS-04: how a copy of media into the show folder ended (`media_copied`).
struct MediaCopyReport: Hashable, Sendable, Decodable {
    let onDemand: Bool
    let copied: UInt64
    let reused: UInt64
    let inFolder: UInt64
    let failed: [MediaCopyFailure]
    let failedCount: UInt64
    let cancelled: Bool

    enum CodingKeys: String, CodingKey {
        case onDemand = "on_demand"
        case copied, reused
        case inFolder = "in_folder"
        case failed
        case failedCount = "failed_count"
        case cancelled
    }
}

struct MediaCopyFailure: Hashable, Sendable, Decodable {
    let cue: ModelID
    /// The file as the cue holds it.
    let file: String
    /// `missing`, `unreadable`, `disk_full`, `read_only`, `not_responding`, `bad_name`, `other`.
    let reason: String
    let message: String
}

/// VID-01: what `video_outputs` carries (and `list_displays` with `list_route_displays`): the
/// displays, whether this machine has video output (nil: the stage host has not said), each
/// output route's display choice and state, and each stage's black and monitor.
struct VideoOutputs: Hashable, Sendable {
    var displays: [StageDisplay] = []
    var video: Bool?
    var routes: [RouteEntry] = []
    var stages: [StageEntry] = []

    func route(_ id: ModelID) -> RouteEntry? { routes.first { $0.route == id } }
    func stage(_ id: ModelID) -> StageEntry? { stages.first { $0.stage == id } }
}

/// One output route on this machine.
struct RouteEntry: Hashable, Sendable, Decodable {
    let route: ModelID
    let mapping: DisplayChoice?
    /// Nil while the stage host has not said.
    let state: RouteState?
    /// Its alignment guides show (absent: false).
    var guides: Bool = false
    /// The colour its guides are drawn in, `#rrggbb`: the route's own, picked or given when it
    /// was added or loaded (nil only from an engine that predates guides).
    var guideColour: String?

    init(
        route: ModelID, mapping: DisplayChoice?, state: RouteState?, guides: Bool = false, guideColour: String? = nil
    ) {
        self.route = route
        self.mapping = mapping
        self.state = state
        self.guides = guides
        self.guideColour = guideColour
    }

    private enum CodingKeys: String, CodingKey {
        case route, mapping, state, guides
        case guideColour = "guide_colour"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        route = try c.decode(ModelID.self, forKey: .route)
        mapping = try c.decodeIfPresent(DisplayChoice.self, forKey: .mapping)
        state = try c.decodeIfPresent(RouteState.self, forKey: .state)
        guides = try c.decodeIfPresent(Bool.self, forKey: .guides) ?? false
        guideColour = try c.decodeIfPresent(String.self, forKey: .guideColour)
    }
}

/// One stage on this machine.
struct StageEntry: Hashable, Sendable, Decodable {
    let stage: ModelID
    /// Its black is down (a panic took it down, or nothing has played on it since the workspace
    /// opened), whether or not it keeps black now; a keep-black stage draws nothing between cues
    /// until a cue plays on it again (absent: false).
    var panicked: Bool = false
    /// Its monitor window is open (absent: false).
    var monitor: Bool = false
    /// The window its pictures are auditioned in is open (absent: false).
    var auditionWindow = false
    /// The regions whose test grid shows (absent: none).
    var grids: [ModelID] = []
    /// The shade of the stage's grids: "dark" (white lines) or "light" (absent: dark).
    var gridShade: String = "dark"
    /// Its edge blends are off while one of its grids shows (absent: false).
    var gridBlendsOff = false
    /// Why its mask cannot be used (absent: none set, or in use).
    var maskProblem: String?
    /// The mask's problem is that its file is not there (absent: false).
    var maskMissing = false

    init(
        stage: ModelID, panicked: Bool = false, monitor: Bool = false, grids: [ModelID] = [],
        gridShade: String = "dark", gridBlendsOff: Bool = false, maskProblem: String? = nil, maskMissing: Bool = false,
        auditionWindow: Bool = false
    ) {
        self.stage = stage
        self.panicked = panicked
        self.monitor = monitor
        self.grids = grids
        self.gridShade = gridShade
        self.gridBlendsOff = gridBlendsOff
        self.maskProblem = maskProblem
        self.maskMissing = maskMissing
        self.auditionWindow = auditionWindow
    }

    private enum CodingKeys: String, CodingKey {
        case stage, panicked, monitor, grids
        case auditionWindow = "audition_window"
        case gridShade = "grid_shade"
        case gridBlendsOff = "grid_blends_off"
        case maskProblem = "mask_problem"
        case maskMissing = "mask_missing"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        stage = try c.decode(ModelID.self, forKey: .stage)
        panicked = try c.decodeIfPresent(Bool.self, forKey: .panicked) ?? false
        monitor = try c.decodeIfPresent(Bool.self, forKey: .monitor) ?? false
        auditionWindow = try c.decodeIfPresent(Bool.self, forKey: .auditionWindow) ?? false
        grids = try c.decodeIfPresent([ModelID].self, forKey: .grids) ?? []
        gridShade = try c.decodeIfPresent(String.self, forKey: .gridShade) ?? "dark"
        gridBlendsOff = try c.decodeIfPresent(Bool.self, forKey: .gridBlendsOff) ?? false
        maskProblem = try c.decodeIfPresent(String.self, forKey: .maskProblem)
        maskMissing = try c.decodeIfPresent(Bool.self, forKey: .maskMissing) ?? false
    }
}

/// CT-02: an audio input device this machine lists.
struct InputDeviceEntry: Hashable, Sendable, Decodable {
    let name: String
    /// Input channels openLab can read from it.
    let channels: Int
    /// The system's input device.
    let isDefault: Bool
    enum CodingKeys: String, CodingKey {
        case name, channels
        case isDefault = "is_default"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decode(String.self, forKey: .name)
        channels = try c.decode(Int.self, forKey: .channels)
        isDefault = try c.decodeIfPresent(Bool.self, forKey: .isDefault) ?? false
    }
}

/// CT-02: whether the engine may use the microphone and other audio inputs.
enum MicrophoneAccess: String, Hashable, Sendable, Codable {
    case granted, undetermined, denied
}

struct DeviceEntry: Hashable, Sendable, Decodable {
    let name: String
    let outputChannels: Int
    /// The system default device: what an engine with no chosen device opens at start.
    let isDefault: Bool
    /// AUD-21: frames per callback this device is asked for on this machine.
    let bufferFrames: Int
    /// AUD-02: where the engine's output on this device is; nil when it has never opened one there.
    let state: OutputState?
    /// The engine's primary device (opened at start; its clock is the show's).
    let primary: Bool
    enum CodingKeys: String, CodingKey {
        case name, state, primary
        case outputChannels = "output_channels"
        case isDefault = "is_default"
        case bufferFrames = "buffer_frames"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decode(String.self, forKey: .name)
        outputChannels = try c.decode(Int.self, forKey: .outputChannels)
        isDefault = try c.decodeIfPresent(Bool.self, forKey: .isDefault) ?? false
        bufferFrames = try c.decode(Int.self, forKey: .bufferFrames)
        state = try c.decodeIfPresent(OutputState.self, forKey: .state)
        primary = try c.decodeIfPresent(Bool.self, forKey: .primary) ?? false
    }
}

/// AUD-02: where an open output device is. A string so a state added later still decodes.
struct OutputState: Hashable, Sendable, Decodable, ExpressibleByStringLiteral {
    let raw: String
    init(stringLiteral value: String) { raw = value }
    init(from decoder: Decoder) throws { raw = try decoder.singleValueContainer().decode(String.self) }
    static let up: OutputState = "up"
    static let opening: OutputState = "opening"
    static let lost: OutputState = "lost"
    static let reconfiguring: OutputState = "reconfiguring"
    static let closed: OutputState = "closed"
    static let failed: OutputState = "failed"
}

/// AUD-02: one output device the engine has opened, in `status.outputs`; `channels` is 0 and
/// `blockFrames` nil until its first open answers.
struct OutputStatus: Hashable, Sendable, Decodable {
    let name: String
    let state: OutputState
    let primary: Bool
    let sampleRate: UInt32
    let channels: UInt32
    let blockFrames: UInt32?
    let latencyMs: Double?
    enum CodingKeys: String, CodingKey {
        case name, state, primary, channels
        case sampleRate = "sample_rate"
        case blockFrames = "block_frames"
        case latencyMs = "latency_ms"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decode(String.self, forKey: .name)
        state = try c.decode(OutputState.self, forKey: .state)
        primary = try c.decodeIfPresent(Bool.self, forKey: .primary) ?? false
        sampleRate = try c.decode(UInt32.self, forKey: .sampleRate)
        channels = try c.decode(UInt32.self, forKey: .channels)
        blockFrames = try c.decodeIfPresent(UInt32.self, forKey: .blockFrames)
        latencyMs = try c.decodeIfPresent(Double.self, forKey: .latencyMs)
    }
}

/// What a show-log record is about. A string so a kind added later still decodes.
struct LogKind: Hashable, Sendable, Decodable, ExpressibleByStringLiteral {
    let raw: String
    init(stringLiteral value: String) { raw = value }
    init(from decoder: Decoder) throws { raw = try decoder.singleValueContainer().decode(String.self) }
    static let go: LogKind = "go"
    static let transport: LogKind = "transport"
    static let trigger: LogKind = "trigger"
    static let cueStart: LogKind = "cue_start"
    static let cueStop: LogKind = "cue_stop"
    static let cueFail: LogKind = "cue_fail"
    static let oscIn: LogKind = "osc_in"
    static let oscOut: LogKind = "osc_out"
    static let midiIn: LogKind = "midi_in"
    static let midiOut: LogKind = "midi_out"
    static let device: LogKind = "device"
    static let document: LogKind = "document"
    static let engine: LogKind = "engine"
}

/// One show-log record (DX-02), as in `log_tail` and the engine's log file.
struct ShowLogEntry: Hashable, Sendable, Decodable {
    let timeMs: Int64
    let showTime: Double?
    let level: LogLevel
    let kind: LogKind
    let message: String
    let cue: ModelID?
    let source: String?
    enum CodingKeys: String, CodingKey {
        case level, kind, message, cue, source
        case timeMs = "time_ms"
        case showTime = "show_time"
    }
}

/// The output device's state. A string so a state added later still decodes.
struct DeviceState: Hashable, Sendable, Decodable, ExpressibleByStringLiteral {
    let raw: String
    init(stringLiteral value: String) { raw = value }
    init(from decoder: Decoder) throws { raw = try decoder.singleValueContainer().decode(String.self) }
    static let ok: DeviceState = "ok"
    static let lost: DeviceState = "lost"
    static let failed: DeviceState = "failed"
    static let absent: DeviceState = "absent"
}

struct DiskStatus: Hashable, Sendable, Decodable {
    let streams: UInt32
    let underrunFrames: UInt64
    let healthy: Bool
    enum CodingKeys: String, CodingKey {
        case streams, healthy
        case underrunFrames = "underrun_frames"
    }
}

struct DeviceStatus: Hashable, Sendable, Decodable {
    let name: String?
    let state: DeviceState
    let sampleRate: UInt32
    let blockFrames: UInt32?
    let channels: UInt32
    let latencyMs: Double?
    enum CodingKeys: String, CodingKey {
        case name, state, channels
        case sampleRate = "sample_rate"
        case blockFrames = "block_frames"
        case latencyMs = "latency_ms"
    }
}

/// The `status` message body (DX-03).
struct SystemStatus: Hashable, Sendable, Decodable {
    let cpuPercent: Double?
    let engineLoad: Double?
    let xruns: UInt64
    let disk: DiskStatus
    let device: DeviceStatus
    /// AUD-02: every output device the engine has opened since start (closed ones included), the
    /// primary first; empty from an engine that predates it.
    let outputs: [OutputStatus]
    let logDropped: UInt64
    /// The newest show-log record's `seq`; above the last `log_entry` received means a push was
    /// lost. 0 when absent (an engine from before the field).
    let logSeq: UInt64
    /// PB-10: the network output overrides on: Network cues send nothing to that kind of address.
    let networkOutput: NetworkOutputOverrides
    /// The timecode output override is on: Timecode cues run but send no LTC.
    let timecodeOutputDisabled: Bool
    /// The timecode input override is on: incoming LTC and MTC act on nothing.
    let timecodeInputDisabled: Bool
    /// The network input override for other devices is on: OSC and plain text from them are held back.
    let networkExternalInputDisabled: Bool
    /// The same for senders on the engine's own computer.
    let networkLocalInputDisabled: Bool
    /// The MIDI overrides on (all off when absent).
    let midiOverrides: MidiOverrides
    enum CodingKeys: String, CodingKey {
        case xruns, disk, device, outputs
        case cpuPercent = "cpu_percent"
        case engineLoad = "engine_load"
        case logDropped = "log_dropped"
        case logSeq = "log_seq"
        case networkOutputDisabled = "network_output_disabled"
        case networkExternalOutputDisabled = "network_external_output_disabled"
        case networkLocalOutputDisabled = "network_local_output_disabled"
        case timecodeOutputDisabled = "timecode_output_disabled"
        case timecodeInputDisabled = "timecode_input_disabled"
        case networkExternalInputDisabled = "network_external_input_disabled"
        case networkLocalInputDisabled = "network_local_input_disabled"
        case midiOverrides = "midi_overrides"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        cpuPercent = try c.decodeIfPresent(Double.self, forKey: .cpuPercent)
        engineLoad = try c.decodeIfPresent(Double.self, forKey: .engineLoad)
        xruns = try c.decode(UInt64.self, forKey: .xruns)
        disk = try c.decode(DiskStatus.self, forKey: .disk)
        device = try c.decode(DeviceStatus.self, forKey: .device)
        outputs = try c.decodeIfPresent([OutputStatus].self, forKey: .outputs) ?? []
        logDropped = try c.decode(UInt64.self, forKey: .logDropped)
        logSeq = try c.decodeIfPresent(UInt64.self, forKey: .logSeq) ?? 0
        // The first alone is what an engine with one switch sends: both kinds.
        let both = try c.decodeIfPresent(Bool.self, forKey: .networkOutputDisabled) ?? false
        let external = try c.decodeIfPresent(Bool.self, forKey: .networkExternalOutputDisabled) ?? false
        let local = try c.decodeIfPresent(Bool.self, forKey: .networkLocalOutputDisabled) ?? false
        networkOutput = NetworkOutputOverrides(externalDisabled: both || external, localDisabled: both || local)
        timecodeOutputDisabled = try c.decodeIfPresent(Bool.self, forKey: .timecodeOutputDisabled) ?? false
        timecodeInputDisabled = try c.decodeIfPresent(Bool.self, forKey: .timecodeInputDisabled) ?? false
        networkExternalInputDisabled =
            try c.decodeIfPresent(Bool.self, forKey: .networkExternalInputDisabled) ?? false
        networkLocalInputDisabled = try c.decodeIfPresent(Bool.self, forKey: .networkLocalInputDisabled) ?? false
        midiOverrides = try c.decodeIfPresent(MidiOverrides.self, forKey: .midiOverrides) ?? MidiOverrides()
    }
}

struct AmbiguousMatch: Hashable, Sendable, Decodable {
    let cue: ModelID
    let candidates: [String]
}

/// A `relink` preview's single match: `file` in show-file form (relative to the show's folder when
/// inside it).
struct RelinkMatch: Hashable, Sendable, Decodable {
    let cue: ModelID
    let file: String
}

/// A stage whose mask file is missing and the files of its name a `relink` found (show-file form;
/// none: not found).
struct MaskMatch: Hashable, Sendable, Decodable {
    let stage: ModelID
    let files: [String]
}

/// The answer to `relink`: what was applied (none for a preview), what was found, and how the
/// walk ended.
struct RelinkResult: Hashable, Sendable {
    let relinked: Int
    let ambiguous: [AmbiguousMatch]
    let unmatched: [ModelID]
    /// A scan limit ended the walk early.
    let truncated: Bool
    let skipped: Int
    let matches: [RelinkMatch]
    /// The lists stopped at the engine's byte cap; the cues left out are found by the next search.
    let capped: Bool
    /// Missing stage masks: every one for a preview, those left for a relink.
    var masks: [MaskMatch] = []
}

/// One template in the Templates folder; `valid` false: it can only be renamed or deleted.
struct TemplateEntry: Hashable, Sendable, Decodable {
    let name: String
    let valid: Bool
}

struct RecoveryEntryInfo: Hashable, Sendable, Decodable {
    let workspaceId: ModelID
    let pathHash: String?
    let showName: String?
    let modifiedMs: Int64?
    let stale: Bool
    enum CodingKeys: String, CodingKey {
        case stale
        case workspaceId = "workspace_id"
        case pathHash = "path_hash"
        case showName = "show_name"
        case modifiedMs = "modified_ms"
    }
}

/// What a QLab 5 workspace converts to (`inspectQlab`); Rust: `QlabReport`.
struct QlabReport: Hashable, Sendable, Decodable {
    /// The QLab workspace's name without `.qlab5`: the new workspace's name.
    let workspaceName: String
    let qlabVersion: String
    let cueCount: UInt32
    /// Cues (and carts) that become a placeholder or are deleted, in workspace order.
    let unsupported: [QlabUnsupported]
    /// Properties dropped or changed; `notesOmitted` more were left out.
    let notes: [QlabNote]
    let notesOmitted: UInt32
    let audioPatches: [QlabAudioPatch]
    let videoOutputs: [QlabVideoOutput]
    let stages: [QlabStage]

    enum CodingKeys: String, CodingKey {
        case unsupported, notes, stages
        case workspaceName = "workspace_name"
        case qlabVersion = "qlab_version"
        case cueCount = "cue_count"
        case notesOmitted = "notes_omitted"
        case audioPatches = "audio_patches"
        case videoOutputs = "video_outputs"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        workspaceName = try c.decode(String.self, forKey: .workspaceName)
        qlabVersion = try c.decode(String.self, forKey: .qlabVersion)
        cueCount = try c.decode(UInt32.self, forKey: .cueCount)
        unsupported = try c.decode([QlabUnsupported].self, forKey: .unsupported)
        notes = try c.decode([QlabNote].self, forKey: .notes)
        notesOmitted = try c.decodeIfPresent(UInt32.self, forKey: .notesOmitted) ?? 0
        audioPatches = try c.decode([QlabAudioPatch].self, forKey: .audioPatches)
        videoOutputs = try c.decode([QlabVideoOutput].self, forKey: .videoOutputs)
        stages = try c.decode([QlabStage].self, forKey: .stages)
    }
}

/// Rust: `QlabUnsupported`.
struct QlabUnsupported: Hashable, Sendable, Decodable {
    enum Reason: String, Hashable, Sendable, Decodable {
        case cueType = "cue_type"
        case cart
        case networkMessage = "network_message"
        case patchTarget = "patch_target"
        case damaged
    }
    /// What `QlabCueChoice` names the cue by.
    let qlabId: String
    let number: String
    let name: String
    /// QLab's kind of cue in the engine's words (`Light`, `MIDI File`, `Cart`, ...).
    let qlabType: String
    let reason: Reason
    enum CodingKeys: String, CodingKey {
        case number, name, reason
        case qlabId = "qlab_id"
        case qlabType = "qlab_type"
    }
}

/// A property dropped or changed; Rust: `QlabNote`. `detail` is the engine's one plain sentence.
struct QlabNote: Hashable, Sendable, Decodable {
    enum Kind: String, Hashable, Sendable, Decodable {
        case effects, rate, trigger, crossfade, video, hotkey, setting, truncated, structure, target
        case audioObjects = "audio_objects"
        case integratedFade = "integrated_fade"
        case levelFolded = "level_folded"
        case levelDropped = "level_dropped"
        case playCount = "play_count"
        case fadeCurve = "fade_curve"
    }
    /// Rust: `QlabNoteSeverity`.
    enum Severity: String, Hashable, Sendable, Decodable { case error, warning }
    /// nil for the workspace's own settings.
    let qlabId: String?
    let number: String
    let name: String
    let kind: Kind
    let severity: Severity
    let detail: String
    enum CodingKeys: String, CodingKey {
        case number, name, kind, severity, detail
        case qlabId = "qlab_id"
    }
}

/// A QLab audio patch as QLab knew its device; Rust: `QlabAudioPatch`.
struct QlabAudioPatch: Hashable, Sendable, Decodable {
    let qlabId: String
    let name: String
    /// Cue outputs: the new patch's output count.
    let outputs: UInt32
    /// On the system output rather than a named device.
    let system: Bool
    /// Core Audio's device UID; empty when QLab saved none.
    let deviceUid: String
    let deviceName: String
    let deviceOutputs: UInt32
    enum CodingKeys: String, CodingKey {
        case name, outputs, system
        case qlabId = "qlab_id"
        case deviceUid = "device_uid"
        case deviceName = "device_name"
        case deviceOutputs = "device_outputs"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        qlabId = try c.decode(String.self, forKey: .qlabId)
        name = try c.decode(String.self, forKey: .name)
        outputs = try c.decode(UInt32.self, forKey: .outputs)
        system = try c.decodeIfPresent(Bool.self, forKey: .system) ?? false
        deviceUid = try c.decode(String.self, forKey: .deviceUid)
        deviceName = try c.decode(String.self, forKey: .deviceName)
        deviceOutputs = try c.decode(UInt32.self, forKey: .deviceOutputs)
    }
}

/// A QLab video output route; Rust: `QlabVideoOutput`. `screen`: the display's name (may be empty).
struct QlabVideoOutput: Hashable, Sendable, Decodable {
    let qlabId: String
    let name: String
    let screen: String
    let width: UInt32
    let height: UInt32
    enum CodingKeys: String, CodingKey {
        case name, screen, width, height
        case qlabId = "qlab_id"
    }
}

/// A QLab video stage; Rust: `QlabStage`.
struct QlabStage: Hashable, Sendable, Decodable {
    let qlabId: String
    let name: String
    let width: UInt32
    let height: UInt32
    enum CodingKeys: String, CodingKey {
        case name, width, height
        case qlabId = "qlab_id"
    }
}

/// The pre-show check (SM-06, NFR-07); Rust: `PreshowReport`. Every list is sorted for display.
struct PreshowSummary: Hashable, Sendable, Decodable {
    let brokenCues: UInt64
    /// Missing or unsupported files: causes of broken cues, not counted in `total`.
    let media: UInt64
    /// Patches with no device that some cue uses (spare patches are listed but not counted); not in `total`.
    let patches: UInt64
    /// Destinations with status `missing`; `networkUnchecked` ones are neither a problem nor known fine.
    let network: UInt64
    let networkUnchecked: UInt64
    /// `system` entries that are problems (`preload_over_budget` is information and not counted).
    let system: UInt64
    /// `brokenCues + system`: the problem rows a list shows.
    let total: UInt64
    enum CodingKeys: String, CodingKey {
        case media, patches, network, system, total
        case brokenCues = "broken_cues"
        case networkUnchecked = "network_unchecked"
    }
}

struct PreshowCue: Hashable, Sendable, Decodable {
    let cue: ModelID
    let list: ModelID
    let number: String?
    let name: String
    let problems: [WireProblem]
}

/// `missing` or `unsupported`. A string so a status added later still decodes.
struct PreshowStatus: Hashable, Sendable, Decodable, ExpressibleByStringLiteral {
    let raw: String
    init(stringLiteral value: String) { raw = value }
    init(from decoder: Decoder) throws { raw = try decoder.singleValueContainer().decode(String.self) }
    static let missing: PreshowStatus = "missing"
    static let unsupported: PreshowStatus = "unsupported"
    /// Network destinations only: the destination exists, reachability is not probed.
    static let notChecked: PreshowStatus = "not_checked"
}

struct PreshowMedia: Hashable, Sendable, Decodable {
    let path: String
    let status: PreshowStatus
    let reason: String?
    let cues: [ModelID]
}

struct PreshowPatch: Hashable, Sendable, Decodable {
    let patch: ModelID
    /// Nil when the workspace has no such patch.
    let name: String?
    let device: String?
    let mapped: Bool
    let resolution: WireVariant?
    let cues: [ModelID]
}

struct PreshowTarget: Hashable, Sendable, Decodable {
    let patch: ModelID
    let name: String?
    let host: String?
    let port: UInt16?
    let `protocol`: String?
    let status: PreshowStatus
    let cues: [ModelID]
}

struct PreshowReport: Hashable, Sendable, Decodable {
    let ok: Bool
    let summary: PreshowSummary
    let brokenCues: [PreshowCue]
    let media: [PreshowMedia]
    let patches: [PreshowPatch]
    let network: [PreshowTarget]
    let system: [WireWarning]
    enum CodingKeys: String, CodingKey {
        case ok, summary, media, patches, network, system
        case brokenCues = "broken_cues"
    }
}

enum ResultData: Sendable, Equatable, Decodable {
    /// `selected`: the device chosen for the next engine start (nil: none chosen). The device
    /// playing now is the status message's `device`.
    case devices([DeviceEntry], selected: String?)
    /// `listMidiDevices`: the MIDI input and output devices by name.
    case midiDevices(inputs: [String], outputs: [String])
    /// `listInputDevices`: the audio input devices and the microphone access.
    case inputDevices([InputDeviceEntry], access: MicrophoneAccess)
    case patchMappings([PatchMappingEntry])
    /// `osc_state`: the workspace's OSC listening port (the one in use while open), whether its
    /// sockets are open, and why the last start or change failed; `text` is its plain-text UDP port
    /// the same way, nil when the engine has none (a test engine on the app-wide port).
    case osc(port: UInt16, open: Bool, error: String?, text: OscListening?)
    /// `preferences` and `set_preferences`: the app preferences.
    case preferences(autosaveInterval: UInt32, logLevel: UInt8, duplicateOscMs: UInt32)
    case relink(RelinkResult)
    case recoveryOffer(path: String, workspaceName: String, modifiedMs: Int64)
    case recoveryEntries([RecoveryEntryInfo])
    /// `listTemplates`: by name, without the built-in blank one. `defaultName` nil: blank.
    case templates([TemplateEntry], defaultName: String?, folder: String, warning: String?)
    /// `inspectQlab`: what a QLab workspace converts to.
    case qlabReport(QlabReport)
    /// `seq`: the number of the newest record when it was answered (0: none, or an older engine).
    case logTail(entries: [ShowLogEntry], dropped: UInt64, seq: UInt64)
    case preshowCheck(PreshowReport)
    /// AUD-14: a `waveform` answer.
    case waveform(WaveformPeaks)
    /// The doc a `new` / `open` / `open_recovery` opened.
    case opened(doc: ModelID)
    /// VID-01: `video` is false where this machine has no video output, nil before the stage host started.
    case displays([StageDisplay], video: Bool?)
    case routeDisplays(routes: [RouteEntry], stages: [StageEntry])
    /// Seconds a cue's sequence lasts; nil when its end is not known.
    case sequenceSpan(Double?)
    /// A transport action's answer: the workspace's runtime `seq` once it was handled; a client
    /// that has applied that `seq` has seen every change the action made.
    case transport(seq: UInt64)
    /// The same for a `panic` or a `hotkey`, of every open workspace. Of two actions in one, the one with the
    /// higher `seq` was carried out later, in whatever order the answers come.
    case acted([DocSeq])
    /// NET-06: who may join the workspace from another computer.
    case collaboration(CollaborationState)
    /// `joinShow` reached a computer sharing several shows, and joined none: ask again with one.
    case sharedShows([SharedShow])
    /// The files a cue of a remote show can be given, each by its path in the show folder. `cut`: there are more.
    case showFiles([String], cut: Bool)
    /// A part of the small picture of a remote show's cue's file.
    case cueStill(StillPiece)
    /// The computers whose shows this one has joined, the latest first.
    case hosts([CollabHost])
    /// The shows found on the local network by now, and how the search goes.
    case foundShows([FoundShow], ShowFindState)
    #if DEBUG
        /// Test support: the test card's frame number the stage shows, and the RGBA colour at each point.
        case stageProbe(frame: UInt16?, colours: [[UInt8]])
        /// Test support: what the virtual MIDI outputs were sent, in order: the device and the bytes.
        case midiSent([MidiSentMessage])
    #endif
    /// A data type this client does not know; the raw object is kept.
    case other(type: String, json: JSONValue)

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        let type = try c.decode(String.self, forKey: "type")
        switch type {
        case "midi_devices":
            self = .midiDevices(
                inputs: try c.decode([String].self, forKey: "inputs"),
                outputs: try c.decode([String].self, forKey: "outputs"))
        case "input_devices":
            self = .inputDevices(
                try c.decode([InputDeviceEntry].self, forKey: "devices"),
                access: try c.decode(MicrophoneAccess.self, forKey: "access"))
        case "devices":
            self = .devices(
                try c.decode([DeviceEntry].self, forKey: "devices"),
                selected: try c.decodeIfPresent(String.self, forKey: "selected"))
        case "preferences":
            self = .preferences(
                autosaveInterval: try c.decode(UInt32.self, forKey: "autosave_interval"),
                logLevel: try c.decode(UInt8.self, forKey: "log_level"),
                duplicateOscMs: try c.decode(UInt32.self, forKey: "duplicate_osc_ms"))
        case "osc":
            self = .osc(
                port: try c.decode(UInt16.self, forKey: "port"), open: try c.decode(Bool.self, forKey: "open"),
                error: try c.decodeIfPresent(String.self, forKey: "error"),
                text: try c.decodeIfPresent(OscListening.self, forKey: "text"))
        case "patch_mappings": self = .patchMappings(try c.decode([PatchMappingEntry].self, forKey: "patches"))
        case "relink":
            self = .relink(
                RelinkResult(
                    relinked: try c.decode(Int.self, forKey: "relinked"),
                    ambiguous: try c.decode([AmbiguousMatch].self, forKey: "ambiguous"),
                    unmatched: try c.decode([ModelID].self, forKey: "unmatched"),
                    truncated: try c.decode(Bool.self, forKey: "truncated"),
                    skipped: try c.decode(Int.self, forKey: "skipped"),
                    matches: try c.decodeIfPresent([RelinkMatch].self, forKey: "matches") ?? [],
                    capped: try c.decodeIfPresent(Bool.self, forKey: "capped") ?? false,
                    masks: try c.decodeIfPresent([MaskMatch].self, forKey: "masks") ?? []))
        case "recovery_offer":
            self = .recoveryOffer(
                path: try c.decode(String.self, forKey: "path"),
                workspaceName: try c.decode(String.self, forKey: "workspace_name"),
                modifiedMs: try c.decode(Int64.self, forKey: "modified_ms"))
        case "recovery_entries": self = .recoveryEntries(try c.decode([RecoveryEntryInfo].self, forKey: "entries"))
        case "templates":
            self = .templates(
                try c.decode([TemplateEntry].self, forKey: "templates"),
                defaultName: try c.decodeIfPresent(String.self, forKey: "default"),
                folder: try c.decode(String.self, forKey: "folder"),
                warning: try c.decodeIfPresent(String.self, forKey: "warning"))
        case "qlab_report": self = .qlabReport(try QlabReport(from: decoder))
        case "log_tail":
            self = .logTail(
                entries: try c.decode(Known<ShowLogEntry>.self, forKey: "entries").wrappedValue,
                dropped: try c.decode(UInt64.self, forKey: "dropped"),
                seq: try c.decodeIfPresent(UInt64.self, forKey: "seq") ?? 0)
        case "preshow_check": self = .preshowCheck(try PreshowReport(from: decoder))
        case "waveform": self = .waveform(try WaveformPeaks(from: decoder))
        case "opened": self = .opened(doc: ModelID(doc: try c.decode(UInt64.self, forKey: "doc")))
        case "displays":
            self = .displays(
                try c.decode([StageDisplay].self, forKey: "displays"),
                video: try c.decodeIfPresent(Bool.self, forKey: "video"))
        case "route_displays":
            self = .routeDisplays(
                routes: try c.decode([RouteEntry].self, forKey: "routes"),
                stages: try c.decode([StageEntry].self, forKey: "stages"))
        case "sequence_span": self = .sequenceSpan(try c.decodeIfPresent(Double.self, forKey: "span"))
        case "acted": self = .acted(try c.decode([DocSeq].self, forKey: "docs"))
        case "transport": self = .transport(seq: try c.decode(UInt64.self, forKey: "seq"))
        case "collaboration": self = .collaboration(try CollaborationState(from: decoder))
        case "shared_shows": self = .sharedShows(try c.decode([SharedShow].self, forKey: "shows"))
        case "show_files":
            self = .showFiles(
                try c.decode([String].self, forKey: "files"),
                cut: try c.decodeIfPresent(Bool.self, forKey: "cut") ?? false)
        case "cue_still": self = .cueStill(try StillPiece(from: decoder))
        case "hosts": self = .hosts(try c.decode([CollabHost].self, forKey: "hosts"))
        case "found_shows":
            self = .foundShows(
                try c.decode([FoundShow].self, forKey: "shows"), try c.decode(ShowFindState.self, forKey: "state"))
        #if DEBUG
            case "stage_probe":
                self = .stageProbe(
                    frame: try c.decodeIfPresent(UInt16.self, forKey: "frame"),
                    colours: try c.decode([[UInt8]].self, forKey: "colours"))
            case "midi_sent": self = .midiSent(try c.decode([MidiSentMessage].self, forKey: "messages"))
        #endif
        default: self = .other(type: type, json: try JSONValue(from: decoder))
        }
    }
}

/// An Audio cue's file waveform over file seconds `start..<end` (AUD-14): per file channel, each
/// bucket's minimum and maximum, ±`fullScale` being full scale. `duration` is the whole file's.
struct WaveformPeaks: Hashable, Sendable, Decodable {
    struct Channel: Hashable, Sendable, Decodable {
        let min: [Int16]
        let max: [Int16]
    }
    static let fullScale: Float = 32767
    let cue: ModelID
    let duration: Double
    let start: Double
    let end: Double
    let channels: [Channel]
}

/// The start of a `waveform` answer sent while its file is still being read (`waveform_partial`):
/// `channels` hold the first columns of the answer's `buckets`, from `start`.
struct WaveformPartial: Hashable, Sendable, Decodable {
    /// The request it belongs to.
    let id: UInt64
    let cue: ModelID
    let duration: Double
    let start: Double
    let end: Double
    /// The columns per channel the finished answer will have.
    let buckets: Int
    let channels: [WaveformPeaks.Channel]

    /// What is drawn from it: the columns it holds, over the stretch they cover. Nil for a message
    /// that does not hold together (the finished answer is what counts, so a bad one is dropped):
    /// no columns, more than the answer will have, channels of different lengths, or a stretch
    /// that is not finite and in order.
    var peaks: WaveformPeaks? {
        let counts = channels.flatMap { [$0.min.count, $0.max.count] }
        guard let n = counts.first, n > 0, counts.allSatisfy({ $0 == n }), buckets >= n, buckets <= 8192,
            duration.isFinite, start.isFinite, end.isFinite, start >= 0, end > start, end <= duration + 1e-6
        else { return nil }
        let covered = start + (end - start) * Double(n) / Double(buckets)
        return WaveformPeaks(cue: cue, duration: duration, start: start, end: covered, channels: channels)
    }
}

/// One open workspace as the app connection lists it.
struct WorkspaceInfo: Hashable, Sendable, Decodable {
    let doc: ModelID
    let workspaceId: ModelID
    let name: String
    let path: String?
    let dirty: Bool
    /// The hash the engine names this doc's autosave by (a `recovery_entries` entry's
    /// `path_hash`); nil for a doc never saved, or from an engine that does not send it.
    let pathHash: String?
    /// Never saved and made from a template: no show file holds what is in it, dirty or not.
    let fromTemplate: Bool
    /// NET-06: the show computer's name, for a workspace that is another computer's; nil: ours.
    let host: String?
    enum CodingKeys: String, CodingKey {
        case doc, name, path, dirty, host
        case workspaceId = "workspace_id"
        case pathHash = "path_hash"
        case fromTemplate = "from_template"
    }

    init(
        doc: ModelID, workspaceId: ModelID, name: String, path: String?, dirty: Bool, pathHash: String? = nil,
        fromTemplate: Bool = false,
        host: String? = nil
    ) {
        self.doc = doc
        self.workspaceId = workspaceId
        self.name = Self.shownName(stored: name, path: path)
        self.path = path
        self.dirty = dirty
        self.pathHash = pathHash
        self.fromTemplate = fromTemplate
        self.host = host
    }

    /// The name the app shows (window title, prompts, lists): a saved workspace is named after its
    /// file, as in QLab, whatever name the show stores inside; a never-saved one keeps the stored name.
    static func shownName(stored: String, path: String?) -> String {
        guard let path, !path.isEmpty else { return stored }
        let stem = URL(fileURLWithPath: path).deletingPathExtension().lastPathComponent
        return stem.isEmpty ? stored : stem
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        doc = ModelID(doc: try c.decode(UInt64.self, forKey: .doc))
        workspaceId = try c.decode(ModelID.self, forKey: .workspaceId)
        let stored = try c.decode(String.self, forKey: .name)
        path = try c.decodeIfPresent(String.self, forKey: .path)
        name = Self.shownName(stored: stored, path: path)
        dirty = try c.decode(Bool.self, forKey: .dirty)
        pathHash = try c.decodeIfPresent(String.self, forKey: .pathHash)
        fromTemplate = try c.decodeIfPresent(Bool.self, forKey: .fromTemplate) ?? false
        host = try c.decodeIfPresent(String.self, forKey: .host)
    }
}

extension ResultData {
    /// The doc a `new` / `open` / `open_recovery` opened; nil for any other result.
    var openedDoc: ModelID? {
        if case .opened(let doc) = self { return doc }
        return nil
    }
}

extension ErrorCode {
    /// `open` of a path that is already open.
    static let alreadyOpen: ErrorCode = "already_open"
}

struct OkBody: Sendable, Equatable, Decodable {
    var revision: UInt64?
    var data: ResultData?
}

enum Outcome: Sendable {
    case ok(OkBody)
    case error(ErrorBody)
}

enum ServerMessage: Sendable, Decodable {
    /// `effects`: the audio effects this engine has (nil from an engine without any).
    case welcome(protocolVersion: UInt32, snapshot: Snapshot, effects: EffectCatalogue?)
    case snapshot(Snapshot)
    case modelChanged(revision: UInt64, upserts: [Upsert], deletes: [Delete])
    case document(DocumentState)
    case runtime(seq: UInt64, changes: [RuntimeChange])
    /// Actions in progress, pre-wait / post-wait countdowns (`waits`, absent: none) and the patch
    /// levels Fade cues have moved (`patches`, absent: none).
    case progress([ProgressItem], waits: [WaitProgress], patches: [PatchLiveLevels])
    case meters(outputs: [OutputMeter], cues: [CueMeter])
    case log(LogLevel, String)
    /// One new show-log record. Lossy and rate-limited: a gap in `seq` means records to
    /// read with `log_tail`.
    case logEntry(seq: UInt64, ShowLogEntry)
    case status(SystemStatus)
    case warnings([WireWarning])
    case result(id: UInt64, Outcome)
    case error(code: ErrorCode, message: String, protocolVersion: UInt32)
    /// `welcome` on the app (unbound) connection: the open workspaces, in open order.
    case appWelcome(protocolVersion: UInt32, workspaces: [WorkspaceInfo])
    /// The list changed (a workspace opened, closed, renamed, saved or became dirty).
    case workspaces([WorkspaceInfo])
    /// The engine closed this connection's workspace; it closes the connection next.
    case closed(doc: ModelID)
    /// VID-01: the displays and where each of the workspace's routes is, whenever that changes.
    case videoOutputs(VideoOutputs)
    /// WS-04: media is being copied into the show folder.
    case mediaCopyProgress(MediaCopyProgress)
    /// WS-04: the copy ended.
    case mediaCopied(MediaCopyReport)
    /// The address of the OSC message a capture wait took (Workspace Settings, Controls, OSC).
    case oscCaptured(address: String)
    /// The MIDI voice message a capture wait took (`setMidiCapture`).
    case midiCaptured(MidiVoiceMessage)
    /// TRG-02: the MIDI devices, whenever the list changes.
    case midiDevices(inputs: [String], outputs: [String])
    /// CT-02: the audio input devices and the microphone access, whenever they change.
    case inputDevices([InputDeviceEntry], access: MicrophoneAccess)
    /// AUD-14: the start of a `waveform` answer, sent while its file is still being read.
    case waveformPartial(WaveformPartial)
    /// NET-06: who may join this workspace from another computer changed.
    case collaboration(CollaborationState)
    /// NET-06: this workspace is another computer's: what we may do in it and how the link is.
    case remoteShow(RemoteShowState)
    /// NET-06: the `joinShow` with the id `join` waits: the operator of `host` is asked whether to let us in.
    case joinWaiting(join: UInt64, host: String)
    /// NET-06: what everybody else on this show has selected now, whoever has nothing left out.
    case selections([PersonSelection])
    /// A `type` this client does not know: logged and dropped by the client.
    case unknown(type: String)

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        let type = try c.decode(String.self, forKey: "type")
        func d<T: Decodable>(_ key: Key) throws -> T { try c.decode(T.self, forKey: key) }
        func known<T: Decodable & Sendable>(_ key: Key) throws -> [T] {
            try c.decode(Known<T>.self, forKey: key).wrappedValue
        }
        switch type {
        case "welcome":
            if c.contains("snapshot") {
                self = .welcome(
                    protocolVersion: try d("protocol_version"), snapshot: try d("snapshot"),
                    effects: try c.decodeIfPresent(EffectCatalogue.self, forKey: "effects"))
            } else {
                self = .appWelcome(protocolVersion: try d("protocol_version"), workspaces: try d("workspaces"))
            }
        case "snapshot": self = .snapshot(try d("snapshot"))
        case "model_changed":
            self = .modelChanged(revision: try d("revision"), upserts: try d("upserts"), deletes: try d("deletes"))
        case "document": self = .document(try d("document"))
        case "runtime": self = .runtime(seq: try d("seq"), changes: try known("changes"))
        case "progress":
            self = .progress(
                try known("items"), waits: try c.contains("waits") ? known("waits") : [],
                patches: try c.contains("patches") ? known("patches") : [])
        case "meters": self = .meters(outputs: try d("outputs"), cues: try d("cues"))
        case "log": self = .log(try d("level"), try d("message"))
        case "log_entry": self = .logEntry(seq: try d("seq"), try d("entry"))
        case "status": self = .status(try d("status"))
        case "warnings": self = .warnings(try d("warnings"))
        case "result":
            let id: UInt64 = try d("id")
            if c.contains("ok") {
                self = .result(id: id, .ok(try d("ok")))
            } else {
                self = .result(id: id, .error(try d("error")))
            }
        case "error":
            self = .error(code: try d("code"), message: try d("message"), protocolVersion: try d("protocol_version"))
        case "workspaces": self = .workspaces(try d("workspaces"))
        case "closed": self = .closed(doc: ModelID(doc: try d("doc")))
        case "video_outputs":
            self = .videoOutputs(
                VideoOutputs(
                    displays: try d("displays"), video: try c.decodeIfPresent(Bool.self, forKey: "video"),
                    routes: try d("routes"), stages: try d("stages")))
        case "media_copy_progress": self = .mediaCopyProgress(try MediaCopyProgress(from: decoder))
        case "media_copied": self = .mediaCopied(try d("report"))
        case "osc_captured": self = .oscCaptured(address: try d("address"))
        case "midi_captured": self = .midiCaptured(try d("message"))
        case "midi_devices": self = .midiDevices(inputs: try d("inputs"), outputs: try d("outputs"))
        case "input_devices": self = .inputDevices(try d("devices"), access: try d("access"))
        case "waveform_partial": self = .waveformPartial(try WaveformPartial(from: decoder))
        case "collaboration": self = .collaboration(try d("state"))
        case "remote_show": self = .remoteShow(try d("state"))
        case "selections": self = .selections(try d("people"))
        case "join_waiting": self = .joinWaiting(join: try d("join"), host: try d("host"))
        default: self = .unknown(type: type)
        }
    }

    /// Decodes one text frame. Throws only for a frame that is not a protocol message at all;
    /// the caller logs and drops it.
    static func decode(_ text: String) throws -> ServerMessage {
        try JSONDecoder().decode(ServerMessage.self, from: Data(text.utf8))
    }
}

#if DEBUG
    /// Test support: one message a virtual MIDI output was sent (`midi_sent`).
    struct MidiSentMessage: Hashable, Sendable, Decodable {
        let device: String
        let bytes: [UInt8]
    }
#endif
