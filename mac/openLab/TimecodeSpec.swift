// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A Timecode cue's frame rates and its frame index <-> label arithmetic, as the engine counts them: an index is
/// the number of real frames since 00:00:00:00 at the nominal rate, and a drop-frame rate's dropped labels (frames
/// 0 and 1 of each minute except every tenth) are not counted.
enum TimecodeRate: String, CaseIterable, Sendable {
    case fps23976 = "fps_23_976"
    case fps24 = "fps_24"
    case fps24975 = "fps_24_975"
    case fps25 = "fps_25"
    case fps2997df = "fps_29_97_df"
    case fps2997nd = "fps_29_97_nd"
    case fps30df = "fps_30_df"
    case fps30nd = "fps_30_nd"

    /// The frames a label counts to in a second.
    var nominal: Int {
        switch self {
        case .fps23976, .fps24: return 24
        case .fps24975, .fps25: return 25
        default: return 30
        }
    }

    var isDropFrame: Bool { self == .fps2997df || self == .fps30df }

    /// Frames really played in a second.
    var realFPS: Double {
        switch self {
        case .fps23976, .fps24975, .fps2997df, .fps2997nd: return Double(nominal) * 1000 / 1001
        default: return Double(nominal)
        }
    }

    var titleKey: String { "inspector.timecode.rate.\(rawValue)" }

    /// The largest index: the last frame of 23:59:59, as the engine counts.
    var maxFrame: Int {
        let all = 24 * 3600 * nominal
        // Drop frame skips 2 labels in each minute but every tenth.
        return (isDropFrame ? all - 2 * (24 * 60 - 24 * 6) : all) - 1
    }

    /// The label of frame `index` (clamped to the day): "H:MM:SS:FF", with ';' before the frames when drop frame.
    func label(of index: Int) -> String {
        var n = min(max(index, 0), maxFrame)
        if isDropFrame {
            let tenMinutes = 17982
            let tens = n / tenMinutes
            let rest = n % tenMinutes
            n += 18 * tens + (rest < 2 ? 0 : 2 * ((rest - 2) / 1798))
        }
        let frames = n % nominal
        let seconds = (n / nominal) % 60
        let minutes = (n / (nominal * 60)) % 60
        let hours = n / (nominal * 3600)
        return String(format: "%d:%02d:%02d%@%02d", hours, minutes, seconds, isDropFrame ? ";" : ":", frames)
    }

    /// The frame index a typed label names, nil if it is not one: four numbers split by ':', ';' or '.', a frame
    /// count below the rate's, no dropped label, and not past 24 hours.
    func index(of text: String) -> Int? {
        let parts = text.trimmingCharacters(in: .whitespaces)
            .split(omittingEmptySubsequences: false, whereSeparator: { ":;.".contains($0) })
        guard parts.count == 4 else { return nil }
        var numbers: [Int] = []
        for part in parts {
            guard !part.isEmpty, part.count <= 3, part.allSatisfy({ $0.isASCII && $0.isNumber }), let n = Int(part)
            else { return nil }
            numbers.append(n)
        }
        let (h, m, s, f) = (numbers[0], numbers[1], numbers[2], numbers[3])
        guard m < 60, s < 60, f < nominal else { return nil }
        var n = ((h * 60 + m) * 60 + s) * nominal + f
        if isDropFrame {
            if s == 0, f < 2, m % 10 != 0 { return nil }
            let minutes = h * 60 + m
            n -= 2 * (minutes - minutes / 10)
        }
        return n <= maxFrame ? n : nil
    }

    /// Seconds from `start` to `end`.
    func duration(start: Int, end: Int) -> Double { Double(end - start) / realFPS }

    /// The frames in `seconds`, rounded.
    func frames(forSeconds seconds: Double) -> Int { Int((seconds * realFPS).rounded()) }
}

/// What a Timecode cue holds, read from its kind.
struct TimecodeSpec: Equatable, Sendable {
    var rate: TimecodeRate
    var start: Int
    var end: Int?
    var channel: Int

    /// The defaults of a new cue (29.97 non-drop, 1:00:00:00 to 2:00:00:00).
    static let newStart = 108_000
    static let newEnd = 216_000

    init?(kind: JSONValue?) {
        guard let kind, let rate = kind["rate"]?.stringValue.flatMap(TimecodeRate.init(rawValue:)) else { return nil }
        self.rate = rate
        start = Int(kind["start_frame"]?.doubleValue ?? 0)
        end = kind["end_frame"]?.doubleValue.map { Int($0) }
        channel = Int(kind["channel"]?.doubleValue ?? 0)
    }

    var startLabel: String { rate.label(of: start) }
    /// With no end the cue runs until stopped and the End field shows the start (QLab 5 manual p. 379).
    var endLabel: String { rate.label(of: end ?? start) }

    /// Seconds the cue runs; nil when it runs until stopped.
    var duration: Double? { end.map { rate.duration(start: start, end: $0) } }
}
