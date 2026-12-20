// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Levels as the inspector shows and types them (AUD-06, AUD-08). The wire holds dB with
/// -120 meaning silence (docs/file-format.md); the UI shows that as "-inf".
/// The workspace volume limits (PB-11, `settings.output_max_db` and `output_min_db`): a level above the
/// maximum is held at it, one at or below the minimum is silent.
struct VolumeLimits: Equatable {
    var max = 12.0
    var min = -60.0
    static let maxRange = -30.0...12.0
    static let minRange = -180.0...(-40.0)
}

enum LevelText {
    static let silence = -120.0
    static let maxDb = 12.0
    /// QLab 5's default lower limit: a level typed at or below it is silent (manual p. 200).
    static let floorDb = -60.0

    static func format(_ db: Double) -> String {
        if db.isNaN || db <= silence { return "-inf" }
        let text = String(format: "%.1f", db)
        return text == "-0.0" ? "0.0" : text
    }

    /// The level for typed text, as QLab reads it (manual pp. 181-182, 200): a number without a
    /// sign is negative (`6` is -6 dB, `+6` is +6 dB); a value at or below the lower limit, or text
    /// that is not a number, is -inf. Above +12 is held at +12 (QLab limits it to the workspace
    /// maximum). A decimal comma is read as a point.
    static func parse(_ text: String, limits: VolumeLimits = VolumeLimits()) -> Double {
        clamp(typedValue(text) ?? silence, limits: limits)
    }

    /// The level typed, signed as `parse` reads it, before any limit; nil for text that is not a number.
    static func typedValue(_ text: String) -> Double? {
        var t = text.trimmingCharacters(in: .whitespaces).lowercased().replacingOccurrences(of: ",", with: ".")
        t = t.replacingOccurrences(of: "db", with: "").trimmingCharacters(in: .whitespaces)
        guard !t.isEmpty, let v = Double(t), !v.isNaN else { return nil }
        let signed = t.hasPrefix("+") || t.hasPrefix("-")
        return signed || v == 0 ? v : -v
    }

    /// Text that is only white space, what a Space pressed in a selected level box leaves.
    static func isStraySpace(_ text: String) -> Bool {
        !text.isEmpty && text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// Held to what the engine accepts: at most the maximum, and at or below the minimum means silent,
    /// as does anything at or below our silence when the minimum is lower still.
    static func clamp(_ db: Double, limits: VolumeLimits = VolumeLimits()) -> Double {
        if db.isNaN || db <= Swift.max(limits.min, silence) { return silence }
        return min(db, limits.max)
    }
}

/// An Audio cue's levels (master, cue outputs, routing matrix, gangs), or the levels a Fade cue
/// moves its target to: the `levels` object of the cue's kind. In a Fade a value is only present
/// when it is "active" (set to fade), and nothing has a mute (a fade never changes mutes).
struct LevelSet: Equatable {
    struct Output: Equatable {
        /// nil: a Fade leaves this output alone.
        var db: Double?
        var mute = false
    }
    struct Point: Hashable, Comparable {
        var input: Int
        var output: Int
        static func < (a: Point, b: Point) -> Bool { (a.input, a.output) < (b.input, b.output) }
    }
    struct Cross: Equatable {
        var db: Double
        var mute = false
    }
    /// Which level of the matrix: the master, a cue output's, a crosspoint's, or a file channel's
    /// input level (an Audio or Video cue's, before its crosspoints).
    enum Slot: Hashable {
        case master
        case output(Int)
        case cross(input: Int, output: Int)
        case input(Int)
    }

    /// The most file channels (crosspoint inputs) a cue's levels name (AUD-03).
    static let maxInputs = 64
    /// The most cue outputs a cue's levels name: a patch has 1 to 128 (QLab 5, manual p. 189).
    static let maxCueOutputs = 128
    /// Most input channels one Mic cue takes, and the highest input it can start at (core's
    /// `MAX_MIC_CHANNELS`, `MAX_INPUT_CHANNEL`).
    static let maxMicChannels = 24
    static let maxInputChannel = 64

    var isFade: Bool
    /// The cue's trims (its Trim tab), not its levels: `master` is the main trim and each output's
    /// level its trim, an output not listed being at 0 dB; mutes and gangs are the levels' own, so
    /// either tab sets the same ones. Crosspoints are held only for their mutes (Clear Mutes).
    private(set) var isTrim = false
    /// nil: a Fade leaves the master alone.
    var master: Double?
    var outputs: [Output]
    var crosspoints: [Point: Cross]
    var gangs: [[Int]]
    /// Each file channel's input level (`input_db`; an Audio or Video cue's), a channel not listed
    /// being at 0 dB.
    var inputs: [Double] = []
    /// The input levels a Fade moves its target's to (its `input_db`): nil, or a channel not listed,
    /// leaves that input alone. Never above 0 dB.
    var fadeInputs: [Double?] = []
    /// Crosspoints read that this set cannot hold (beyond its bounds or not well formed): written
    /// back untouched, so an edit never loses routing the app does not show. Only "set all silent"
    /// and "set defaults", which replace the whole matrix, drop them.
    var unread: [JSONValue] = []

    /// Reads `kind.levels` of an Audio, Mic, Video or Fade cue (a Video cue's and a Mic cue's are an
    /// Audio cue's, for its movie's sound or its inputs); nil for anything else or a malformed object.
    init?(kind: JSONValue) {
        guard let type = kind["type"]?.stringValue,
            type == "audio" || type == "mic" || type == "video" || type == "fade",
            let levels = kind["levels"], case .object = levels
        else { return nil }
        isFade = type == "fade"
        master = levels["master_db"]?.doubleValue
        outputs = []
        crosspoints = [:]
        gangs = (levels["gangs"]?.arrayValue ?? []).map {
            ($0.arrayValue ?? []).compactMap { $0.doubleValue.map(Int.init) }
        }
        if isFade {
            outputs = (levels["output_db"]?.arrayValue ?? []).map { Output(db: $0.doubleValue) }
            fadeInputs = (levels["input_db"]?.arrayValue ?? []).prefix(Self.maxInputs).map { $0.doubleValue }
        } else {
            outputs = (levels["outputs"]?.arrayValue ?? []).map {
                Output(db: $0["db"]?.doubleValue ?? LevelText.silence, mute: $0["mute"] == .bool(true))
            }
            inputs = (levels["input_db"]?.arrayValue ?? []).prefix(Self.maxInputs).map { $0.doubleValue ?? 0 }
        }
        for x in levels["crosspoints"]?.arrayValue ?? [] {
            guard let i = x["input"]?.doubleValue, let o = x["output"]?.doubleValue, let db = x["db"]?.doubleValue,
                i >= 0, o >= 0, i < Double(Self.maxInputs), o < Double(Self.maxCueOutputs)
            else {
                unread.append(x)
                continue
            }
            crosspoints[Point(input: Int(i), output: Int(o))] = Cross(db: db, mute: x["mute"] == .bool(true))
        }
    }

    /// The trims of an Audio or Video cue (`kind.levels.trim_db`, `output_trim_db`), with the mutes
    /// and gangs of its levels; nil for any other cue.
    init?(trim kind: JSONValue) {
        guard let base = LevelSet(kind: kind), !base.isFade else { return nil }
        self = base
        isTrim = true
        inputs = []
        unread = []
        let levels = kind["levels"] ?? .null
        master = levels["trim_db"]?.doubleValue ?? 0
        let trims = Array((levels["output_trim_db"]?.arrayValue ?? []).prefix(Self.maxCueOutputs))
        outputs = (0..<max(trims.count, base.outputs.count)).map { o in
            Output(
                db: trims.indices.contains(o) ? trims[o].doubleValue ?? 0 : 0,
                mute: base.outputs.indices.contains(o) && base.outputs[o].mute)
        }
    }

    /// The levels a Fade aimed at a patch moves (`kind.patch_levels`), laid out as the patch's own
    /// routing page is (QLab 5 manual p. 199): the main level and a device output per box of the top
    /// row, a cue output of the patch per crosspoint row. The cue outputs' own levels (`output_db`)
    /// are not in this set and are written back untouched. Nil for any cue but a Fade.
    init?(patchFade kind: JSONValue) {
        guard kind["type"]?.stringValue == "fade" else { return nil }
        let levels = kind["patch_levels"] ?? .object([:])
        isFade = true
        master = levels["master_db"]?.doubleValue
        outputs = (levels["device_output_db"]?.arrayValue ?? []).map { Output(db: $0.doubleValue) }
        crosspoints = [:]
        gangs = []
        for x in levels["crosspoints"]?.arrayValue ?? [] {
            guard let o = x["output"]?.doubleValue, let d = x["device_output"]?.doubleValue,
                let db = x["db"]?.doubleValue, o >= 0, d >= 0, o < Double(Self.maxInputs),
                d < Double(Self.maxCueOutputs)
            else {
                unread.append(x)
                continue
            }
            crosspoints[Point(input: Int(o), output: Int(d))] = Cross(db: db)
        }
    }

    /// `kind` with the `patch_levels` this set holds (see `init(patchFade:)`); the rest of
    /// `patch_levels` and of the kind stays.
    func patchJSON(into kind: JSONValue) -> JSONValue {
        var kind = kind
        var levels = kind["patch_levels"] ?? .object([:])
        levels.set("master_db", master.map { .double($0) } ?? .null)
        var out = outputs
        while out.last?.db == nil, !out.isEmpty { out.removeLast() }
        levels.set("device_output_db", .array(out.map { $0.db.map { .double($0) } ?? .null }))
        let points = crosspoints.keys.sorted().map { p -> JSONValue in
            .object([
                "output": .int(Int64(p.input)), "device_output": .int(Int64(p.output)),
                "db": .double(crosspoints[p]?.db ?? LevelText.silence),
            ])
        }
        levels.set("crosspoints", .array(points + unread))
        kind.set("patch_levels", levels)
        return kind
    }

    /// `kind` with its `levels` replaced by this set. Other fields of `levels` and of the kind stay.
    func json(into kind: JSONValue) -> JSONValue {
        if isTrim { return trimJSON(into: kind) }
        var kind = kind
        var levels = kind["levels"] ?? .object([:])
        func num(_ d: Double) -> JSONValue { .double(d) }
        if !isFade {
            var given = inputs
            while given.last == 0 { given.removeLast() }
            // Left out when the cue never had any, so an edit elsewhere sends no key the engine drops.
            if !given.isEmpty || levels["input_db"] != nil { levels.set("input_db", .array(given.map(num))) }
        } else {
            var given = fadeInputs
            while given.last == .some(nil) { given.removeLast() }
            if !given.isEmpty || levels["input_db"] != nil {
                levels.set("input_db", .array(given.map { $0.map(num) ?? .null }))
            }
        }
        levels.set("master_db", master.map(num) ?? (isFade ? .null : num(LevelText.silence)))
        let points = crosspoints.keys.sorted().map { p -> JSONValue in
            let c = crosspoints[p] ?? Cross(db: LevelText.silence)
            var o: [String: JSONValue] = [
                "input": .int(Int64(p.input)), "output": .int(Int64(p.output)), "db": num(c.db),
            ]
            if !isFade { o["mute"] = .bool(c.mute) }
            return .object(o)
        }
        levels.set("crosspoints", .array(points + unread))
        if isFade {
            var out = outputs
            while out.last?.db == nil, !out.isEmpty { out.removeLast() }
            levels.set("output_db", .array(out.map { $0.db.map(num) ?? .null }))
        } else {
            levels.set(
                "outputs",
                .array(outputs.map { .object(["db": num($0.db ?? LevelText.silence), "mute": .bool($0.mute)]) }))
        }
        // A Fade's file leaves the key out while it has none (as the engine writes it).
        if !isFade || !gangs.isEmpty || levels["gangs"] != nil {
            levels.set("gangs", .array(gangs.map { .array($0.map { .int(Int64($0)) }) }))
        }
        kind.set("levels", levels)
        return kind
    }

    /// A trim set (`init(trim:)`) written into `kind`: the trims, and the mutes and gangs into the
    /// levels, which keep everything else.
    private func trimJSON(into kind: JSONValue) -> JSONValue {
        guard var base = LevelSet(kind: kind) else { return kind }
        for o in outputs.indices { base.setMute(.output(o), outputs[o].mute) }
        for (p, c) in crosspoints { base.setMute(.cross(input: p.input, output: p.output), c.mute) }
        base.gangs = gangs
        var kind = base.json(into: kind)
        var levels = kind["levels"] ?? .object([:])
        let main = master ?? 0
        if main != 0 || levels["trim_db"] != nil { levels.set("trim_db", .double(main)) }
        var trims = outputs.map { $0.db ?? 0 }
        while trims.last == 0 { trims.removeLast() }
        if !trims.isEmpty || levels["output_trim_db"] != nil {
            levels.set("output_trim_db", .array(trims.map { .double($0) }))
        }
        kind.set("levels", levels)
        return kind
    }

    /// The highest file channel the routing (or a Fade's input levels) mentions, plus one.
    var inputExtent: Int {
        let fading = (fadeInputs.lastIndex { $0 != nil } ?? -1) + 1
        return max((crosspoints.keys.map(\.input).max() ?? -1) + 1, fading)
    }
    /// The highest cue output mentioned, plus one.
    var outputExtent: Int {
        max(outputs.count, (crosspoints.keys.map(\.output).max() ?? -1) + 1)
    }

    // MARK: Reading a slot

    func db(_ slot: Slot) -> Double? {
        switch slot {
        case .master: return master
        case .output(let o):
            return outputs.indices.contains(o) ? outputs[o].db : (isFade ? nil : isTrim ? 0 : LevelText.silence)
        case .cross(let i, let o):
            return crosspoints[Point(input: i, output: o)]?.db ?? (isFade ? nil : LevelText.silence)
        case .input(let i):
            if isTrim { return nil }
            if isFade { return fadeInputs.indices.contains(i) ? fadeInputs[i] : nil }
            return inputs.indices.contains(i) ? inputs[i] : 0
        }
    }

    func isMuted(_ slot: Slot) -> Bool {
        switch slot {
        case .master: return false
        case .output(let o): return outputs.indices.contains(o) && outputs[o].mute
        case .cross(let i, let o): return crosspoints[Point(input: i, output: o)]?.mute ?? false
        case .input: return false
        }
    }

    /// Whether a Fade moves this level; an Audio cue's levels are always live (a trim set has no
    /// input levels).
    func isActive(_ slot: Slot) -> Bool { isFade || isTrim ? db(slot) != nil : true }

    /// The gang (index into `gangs`) holding cue output `o`.
    func gang(of o: Int) -> Int? { gangs.firstIndex { $0.contains(o) } }

    // MARK: Editing

    /// Sets a level. A cue output in a gang moves its whole gang by the same amount, each member
    /// held to the limits on its own (QLab, manual p. 181). In a Fade a member it does not move yet
    /// joins in at the level set (QLab 5 manual p. 200: its gangs work as an Audio cue's).
    mutating func set(_ slot: Slot, db: Double, drag: Bool = false, limits: VolumeLimits = VolumeLimits()) {
        let db = LevelText.clamp(db, limits: limits)
        switch slot {
        case .master: master = db
        case .output(let o):
            guard o >= 0, o < Self.maxCueOutputs else { return }
            // Levels move on the fader's travel, where -inf is the bottom (the minimum limit): a member
            // at -inf is at the floor, not far below it, so the delta is what the control moved.
            func travel(_ x: Double) -> Double { max(x, limits.min) }
            let old = travel(self.db(slot) ?? db)
            padOutputs(to: o + 1)
            if let g = gang(of: o), gangs[g].count > 1 {
                let delta = travel(db) - old
                if isFade { padOutputs(to: (gangs[g].max() ?? o) + 1) }
                for m in gangs[g] where m != o && outputs.indices.contains(m) {
                    if isFade, outputs[m].db == nil {
                        outputs[m].db = db
                        continue
                    }
                    let was = outputs[m].db ?? LevelText.silence
                    var moved = travel(was) + delta
                    // A drag never takes a member past 0 dB (a member already above stays where it is).
                    if drag { moved = min(moved, max(0, was)) }
                    outputs[m].db = LevelText.clamp(moved, limits: limits)
                }
            }
            outputs[o].db = db
        case .cross(let i, let o):
            guard i >= 0, o >= 0, i < Self.maxInputs, o < Self.maxCueOutputs else { return }
            let p = Point(input: i, output: o)
            if !isFade, db <= LevelText.silence, crosspoints[p]?.mute != true {
                crosspoints[p] = nil  // absent is silent
            } else {
                crosspoints[p] = Cross(db: db, mute: crosspoints[p]?.mute ?? false)
            }
        case .input(let i):
            guard !isTrim, i >= 0, i < Self.maxInputs else { return }
            if isFade {
                // A Fade's input level is never above 0 dB, whatever the limits allow.
                while fadeInputs.count <= i { fadeInputs.append(nil) }
                fadeInputs[i] = min(db, 0)
                return
            }
            while inputs.count <= i { inputs.append(0) }
            inputs[i] = db
        }
    }

    /// Mute keeps the level. Only an Audio cue's outputs and listed crosspoints have one. An output
    /// the levels do not list yet (one of its patch's, silent) is listed first, as a typed level
    /// lists it, so the mute is kept.
    mutating func setMute(_ slot: Slot, _ mute: Bool) {
        guard !isFade else { return }
        switch slot {
        case .master: return
        case .output(let o):
            // An unlisted output is unmuted already.
            guard o >= 0, o < Self.maxCueOutputs, mute || outputs.indices.contains(o) else { return }
            padOutputs(to: o + 1)
            outputs[o].mute = mute
        case .cross(let i, let o):
            let p = Point(input: i, output: o)
            if crosspoints[p] != nil { crosspoints[p]?.mute = mute }
        case .input: return
        }
    }

    /// Un-mutes every cue output and crosspoint (an Audio cue only); levels are kept.
    mutating func clearMutes() {
        guard !isFade else { return }
        for o in outputs.indices { outputs[o].mute = false }
        for p in crosspoints.keys { crosspoints[p]?.mute = false }
    }

    /// Whether any cue output or crosspoint is muted.
    var hasMute: Bool { outputs.contains { $0.mute } || crosspoints.values.contains { $0.mute } }

    /// A Fade stops moving this level (grey). Not for an Audio cue.
    mutating func deactivate(_ slot: Slot) {
        guard isFade else { return }
        switch slot {
        case .master: master = nil
        case .output(let o): if outputs.indices.contains(o) { outputs[o].db = nil }
        case .cross(let i, let o): crosspoints[Point(input: i, output: o)] = nil
        case .input(let i): if fadeInputs.indices.contains(i) { fadeInputs[i] = nil }
        }
    }

    /// "Set all silent": an Audio cue's levels all to -inf; a Fade back to fading nothing.
    mutating func silenceAll() {
        crosspoints = [:]
        unread = []
        if isFade {
            master = nil
            outputs = []
            fadeInputs = []
        } else {
            master = LevelText.silence
            for o in outputs.indices { outputs[o].db = LevelText.silence }
        }
    }

    /// An Audio cue's levels as a new cue has them: main, input levels and outputs at 0 dB, unmuted, and file
    /// channel n routed to cue output n at 0 dB (for the first 64). Gangs are kept. Nothing for a Fade.
    ///
    /// With a `template` (the workspace's Audio cue template's levels, CUE-10), the levels are the template's
    /// instead: its main level, its input levels (none listed: all at 0 dB) and, for each cue output this set
    /// has, its output (a later one: 0 dB) and the crosspoints between channels and outputs this set has.
    mutating func setDefaults(template: LevelSet? = nil) {
        guard !isFade else { return }
        if let template, !template.isFade {
            master = template.master
            inputs = Array(template.inputs.prefix(Self.maxInputs))
            outputs = outputs.indices.map {
                template.outputs.indices.contains($0) ? template.outputs[$0] : Output(db: 0)
            }
            crosspoints = template.crosspoints.filter {
                $0.key.input < Self.maxInputs && outputs.indices.contains($0.key.output)
            }
            unread = []
            return
        }
        master = 0
        for o in outputs.indices { outputs[o] = Output(db: 0) }
        crosspoints = [:]
        unread = []
        inputs = []
        // Only the channels a file can have: a route from a later one is refused by the engine,
        // and with it the whole edit.
        for n in outputs.indices.prefix(Self.maxInputs) { crosspoints[.init(input: n, output: n)] = Cross(db: 0) }
    }

    /// Puts cue output `o` in the gang lettered `letter` (gangs are lettered A, B, ... in array
    /// order; a letter with no gang starts a new one), or in none for an empty `letter`. An output
    /// is in at most one gang; emptied gangs are dropped (so the letters of later gangs may move up).
    mutating func setGang(of o: Int, letter: String) {
        // A Fade lists only the outputs it moves: any of a patch's can be ganged.
        guard isFade ? (0..<Self.maxCueOutputs).contains(o) : outputs.indices.contains(o) else { return }
        let named = letter.trimmingCharacters(in: .whitespaces).uppercased().unicodeScalars.first
        let target = named.flatMap { Self.gangIndex(letter: $0) }
        gangs = gangs.map { $0.filter { $0 != o } }
        if let target {
            if target < gangs.count, !gangs[target].isEmpty {
                gangs[target] = (gangs[target] + [o]).sorted()
            } else {
                gangs.append([o])
            }
        }
        gangs = gangs.filter { !$0.isEmpty }
    }

    static func gangLetter(_ index: Int) -> String {
        guard let a = Unicode.Scalar(UInt32(65 + index % 26)) else { return "?" }
        return String(Character(a))
    }

    private static func gangIndex(letter: Unicode.Scalar) -> Int? {
        let v = Int(letter.value) - 65
        return (0..<26).contains(v) ? v : nil
    }

    private mutating func padOutputs(to n: Int) {
        while outputs.count < n { outputs.append(Output(db: isFade ? nil : isTrim ? 0 : LevelText.silence)) }

    }
}
