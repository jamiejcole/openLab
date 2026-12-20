// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// How a cue list follows incoming timecode (TRG-04; the list's `timecode` object, docs/file-format.md
/// §4.6): read with the engine's defaults for a key that is absent or unknown, and sent whole.
struct TimecodeSyncSettings: Equatable, Sendable {
    enum Kind: String, CaseIterable, Sendable { case mtc, ltc }

    /// The labels a list reads, each also at its video speed.
    enum Format: String, CaseIterable, Sendable {
        case fps24 = "fps_24"
        case fps25 = "fps_25"
        case fps30df = "fps_30_df"
        case fps30nd = "fps_30_nd"

        /// The label arithmetic (either speed has the same labels).
        var rate: TimecodeRate {
            switch self {
            case .fps24: return .fps24
            case .fps25: return .fps25
            case .fps30df: return .fps30df
            case .fps30nd: return .fps30nd
            }
        }

        /// Frames a second a Real Time trigger counts in, as the engine does: drop frame at 29.97.
        var realTimeFPS: Double { self == .fps30df ? 30_000 / 1001 : Double(rate.nominal) }

        var titleKey: String { "timecode.format.\(rawValue)" }
    }

    enum OnStart: String, CaseIterable, Sendable {
        case doNotStart = "do_not_start"
        case recentMinute = "recent_minute"
        case recentHour = "recent_hour"
        case lookback
        case allEarlier = "all_earlier"
    }

    enum OnStop: String, CaseIterable, Sendable { case pause, stop, nothing }

    static let maxChannel = 64
    static let maxLookback = 86_400.0
    static let maxFreewheel = 2.0

    var sync = false
    var kind = Kind.mtc
    var format = Format.fps30nd
    /// LTC: the audio input patch read; nil: none.
    var inputPatch: ModelID?
    /// LTC: the device channel read, from 1.
    var channel = 1
    /// MTC: the MIDI input read, by name; nil: none.
    var midiDevice: String?
    var onStart = OnStart.allEarlier
    var lookback = 5.0
    var onStop = OnStop.pause
    var freewheel = 0.25

    init() {}

    init(json: JSONValue?) {
        guard let o = json?.objectValue else { return }
        sync = o["sync"] == .bool(true)
        kind = o["kind"]?.stringValue.flatMap(Kind.init(rawValue:)) ?? .mtc
        format = o["format"]?.stringValue.flatMap(Format.init(rawValue:)) ?? .fps30nd
        inputPatch = o["input_patch"]?.stringValue.map { ModelID($0) }
        if let c = o["channel"]?.doubleValue, c.isFinite { channel = Int(min(max(c, 1), Double(Self.maxChannel))) }
        midiDevice = o["midi_device"]?.stringValue
        onStart = o["on_start"]?.stringValue.flatMap(OnStart.init(rawValue:)) ?? .allEarlier
        if let v = o["lookback"]?.doubleValue, v.isFinite { lookback = v }
        onStop = o["on_stop"]?.stringValue.flatMap(OnStop.init(rawValue:)) ?? .pause
        if let v = o["freewheel"]?.doubleValue, v.isFinite { freewheel = v }
    }

    var json: JSONValue {
        .object([
            "sync": .bool(sync), "kind": .string(kind.rawValue), "format": .string(format.rawValue),
            "input_patch": inputPatch.map { .string($0.raw) } ?? .null, "channel": .int(Int64(channel)),
            "midi_device": midiDevice.map { .string($0) } ?? .null, "on_start": .string(onStart.rawValue),
            "lookback": .double(lookback), "on_stop": .string(onStop.rawValue), "freewheel": .double(freewheel),
        ])
    }

    /// Whether the engine follows a source for it: synced, with one named for its kind.
    var follows: Bool { sync && (kind == .ltc ? inputPatch != nil : midiDevice != nil) }

    /// A number of seconds typed in the freewheel or lookback field, nil when it is not one in `0...max`.
    static func seconds(_ text: String, max: Double) -> Double? {
        let t = text.trimmingCharacters(in: .whitespaces)
        guard !t.isEmpty, let v = Double(t), v.isFinite, v >= 0, v <= max else { return nil }
        return v
    }

    /// How the freewheel and lookback fields show a number of seconds: no trailing zeros past two places.
    static func secondsText(_ v: Double) -> String {
        let f = NumberFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.minimumFractionDigits = 0
        f.maximumFractionDigits = 3
        f.minimumIntegerDigits = 1
        return f.string(from: NSNumber(value: v)) ?? String(v)
    }
}

/// A cue's timecode trigger (`triggers.timecode`, docs/file-format.md §5.1): on or off, written as
/// timecode (frames at the list's labels) or as real time (hundredths since 0:00:00:00). Absent from a
/// cue: a new cue's (off at 0:00:00:00).
struct TimecodeTriggerSpec: Equatable, Sendable {
    var enabled = false
    var realTime = false
    var hours = 0
    var minutes = 0
    var seconds = 0
    /// Frames, or hundredths of a second for real time.
    var fraction = 0

    init() {}

    init(json: JSONValue?) {
        guard let o = json?.objectValue else { return }
        enabled = o["enabled"] == .bool(true)
        realTime = o["format"] == .string("real_time")
        func int(_ key: String) -> Int {
            guard let d = o[key]?.doubleValue, d.isFinite else { return 0 }
            return Int(min(max(d, 0), 99))
        }
        hours = int("hours")
        minutes = int("minutes")
        seconds = int("seconds")
        fraction = int("fraction")
    }

    var json: JSONValue {
        .object([
            "enabled": .bool(enabled), "format": .string(realTime ? "real_time" : "timecode"),
            "hours": .int(Int64(hours)), "minutes": .int(Int64(minutes)), "seconds": .int(Int64(seconds)),
            "fraction": .int(Int64(fraction)),
        ])
    }

    /// The time as the field shows it: `1:00:00:00` (`;` before the frames at a drop-frame format), or
    /// `1:00:00.00` for real time.
    func display(_ format: TimecodeSyncSettings.Format) -> String {
        if realTime { return String(format: "%d:%02d:%02d.%02d", hours, minutes, seconds, fraction) }
        let mark = format.rate.isDropFrame ? ";" : ":"
        return String(format: "%d:%02d:%02d%@%02d", hours, minutes, seconds, mark, fraction)
    }

    /// The parts of a time typed in the field, read from the right as the other time fields are: `10:00`
    /// is ten seconds, `5` five frames; digits alone fill from the right two at a time (`1000000` is
    /// 1:00:00:00). In real time a decimal point is the seconds' as in the other time fields: `1:00:00.5`
    /// is half a second past the hour (rounded to a hundredth). Nil for anything else or a part out of
    /// range (frames below the list's rate, hundredths below 100).
    static func parse(_ text: String, realTime: Bool, format: TimecodeSyncSettings.Format)
        -> (hours: Int, minutes: Int, seconds: Int, fraction: Int)?
    {
        let t = text.trimmingCharacters(in: .whitespaces)
        guard !t.isEmpty, t.count <= 16 else { return nil }
        if realTime, let dot = t.lastIndex(of: ".") {
            return decimal(whole: t[..<dot], fraction: t[t.index(after: dot)...])
        }
        var parts: [Substring]
        if t.allSatisfy({ $0.isASCII && $0.isNumber }) {
            guard t.count <= 8 else { return nil }
            let padded = t.count % 2 == 0 ? t : "0" + t
            parts = stride(from: 0, to: padded.count, by: 2).map { i in
                let a = padded.index(padded.startIndex, offsetBy: i)
                return padded[a..<padded.index(a, offsetBy: 2)]
            }
        } else {
            parts = t.split(omittingEmptySubsequences: false, whereSeparator: { ":;.".contains($0) })
        }
        guard (1...4).contains(parts.count) else { return nil }
        var values: [Int] = []
        for p in parts {
            guard !p.isEmpty, p.count <= 2, p.allSatisfy({ $0.isASCII && $0.isNumber }), let n = Int(p) else {
                return nil
            }
            values.append(n)
        }
        while values.count < 4 { values.insert(0, at: 0) }
        let (h, m, s, f) = (values[0], values[1], values[2], values[3])
        guard h < 24, m < 60, s < 60, f < (realTime ? 100 : format.rate.nominal) else { return nil }
        return (h, m, s, f)
    }

    /// A real time with a decimal point: `h:mm:ss` read from the right before it, a decimal fraction of a
    /// second after it.
    private static func decimal(whole: Substring, fraction: Substring)
        -> (hours: Int, minutes: Int, seconds: Int, fraction: Int)?
    {
        func digits(_ p: Substring) -> Bool { !p.isEmpty && p.allSatisfy { $0.isASCII && $0.isNumber } }
        guard digits(fraction) else { return nil }
        let lead =
            whole.isEmpty ? [] : whole.split(omittingEmptySubsequences: false, whereSeparator: { ":;".contains($0) })
        guard lead.count <= 3, lead.allSatisfy({ digits($0) && $0.count <= 2 }) else { return nil }
        var values = lead.compactMap { Int($0) }
        while values.count < 3 { values.insert(0, at: 0) }
        guard values[1] < 60, values[2] < 60, let thousandths = Int((fraction + "00").prefix(3)) else { return nil }
        let total = ((values[0] * 60 + values[1]) * 60 + values[2]) * 100 + (thousandths + 5) / 10
        guard total < 24 * 360_000 else { return nil }
        return (total / 360_000, total / 6000 % 60, total / 100 % 60, total % 100)
    }

    /// The trigger's time set to frame `frame` (an index at `format`'s labels, as the engine reports the
    /// code): its label, or for real time the hundredths at or just before it, so the trigger fires on
    /// that frame.
    mutating func take(frame: Int, format: TimecodeSyncSettings.Format) {
        if realTime {
            let hundredths = Int((Double(frame) / format.realTimeFPS * 100 + 1e-6).rounded(.down))
            hours = min(hundredths / 360_000, 23)
            minutes = hundredths / 6000 % 60
            seconds = hundredths / 100 % 60
            fraction = hundredths % 100
            return
        }
        let numbers = format.rate.label(of: frame)
            .split(whereSeparator: { ":;".contains($0) }).compactMap { Int($0) }
        guard numbers.count == 4 else { return }
        (hours, minutes, seconds, fraction) = (numbers[0], numbers[1], numbers[2], numbers[3])
    }
}

extension CueList {
    var timecodeSettings: TimecodeSyncSettings { TimecodeSyncSettings(json: timecode) }
}

extension WorkspaceModel {
    /// The list holding cue `id`, at any depth.
    func list(holding id: ModelID) -> CueList? {
        func has(_ cues: [Cue]) -> Bool { cues.contains { $0.id == id || has($0.children) } }
        return cueLists.first { has($0.cues) }
    }
}

/// What the app says about a list's incoming timecode: the Timecode tab's status line, the status
/// window's rows and the Warnings list share these words.
enum TimecodeInputText {
    /// The code `status` reads, at the list's labels; a dashed label while none is read.
    static func frame(_ status: TimecodeInputStatus?, format: TimecodeSyncSettings.Format) -> String {
        guard let frame = status?.frame else { return loc("timecode.noFrame") }
        return format.rate.label(of: Int(frame))
    }

    /// The format the code says it has, when it is not the list's; nil when it agrees or is not known.
    static func mismatch(_ status: TimecodeInputStatus?, format: TimecodeSyncSettings.Format)
        -> TimecodeSyncSettings.Format?
    {
        guard let seen = status?.formatSeen.flatMap(TimecodeSyncSettings.Format.init(rawValue:)), seen != format
        else { return nil }
        return seen
    }

    /// The warning for a mismatch: what arrives and what the list reads.
    static func mismatchLine(seen: TimecodeSyncSettings.Format, list: TimecodeSyncSettings.Format) -> String {
        String(format: loc("timecode.mismatch"), loc(seen.titleKey), loc(list.titleKey))
    }

    static func problem(_ p: TimecodeInputStatus.Problem) -> String {
        switch p {
        case .sourceMissing: return loc("timecode.problem.source_missing")
        case .unreadable: return loc("timecode.problem.unreadable")
        case .backwards: return loc("timecode.problem.backwards")
        }
    }

    /// The list's state in a few words: not in sync (not following, no source, or waiting), in sync, or
    /// freewheeling with the time left; a problem is said in its place.
    static func state(_ status: TimecodeInputStatus?, settings: TimecodeSyncSettings) -> String {
        guard settings.sync else { return loc("timecode.state.notSynced") }
        guard settings.follows else { return loc("timecode.state.noSource") }
        if let p = status?.problem { return problem(p) }
        switch status?.state {
        case .running: return loc("timecode.state.running")
        case .freewheel:
            return String(format: loc("timecode.state.freewheel"), status?.freewheelLeft ?? 0)
        default: return loc("timecode.state.notSynced")
        }
    }
}

/// A count shared by every workspace's store, so the stream that began running last can be found
/// among all of them.
@MainActor
enum TimecodeInputOrder {
    private static var last: UInt64 = 0
    static func next() -> UInt64 {
        last += 1
        return last
    }
}
