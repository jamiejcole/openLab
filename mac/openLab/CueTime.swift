// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Cue times as text, for the cue list, the inspector and the active-cues panel alike. QLab 5 shows
/// hundredths (manual pp. 126, 131: 100 s shows as `01:40.00`) but keeps milliseconds, so a stored
/// time with a millisecond digit shows it: an edit field must give back exactly what it shows.
/// `mm:ss.cc`, `h:mm:ss.cc` from an hour.
enum TimeShown {
    /// The cue's own time: its duration, also while it runs.
    case full
    /// The time left while it runs.
    case remaining
}

enum CueTime {
    /// Core's `MAX_TIME`: 24 hours.
    static let maxSeconds: Double = 24 * 60 * 60

    /// A stored time: hundredths, or milliseconds when the third digit is not zero.
    static func format(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds >= 0 else { return "" }
        let ms = Int(min(seconds, 1e9) * 1000 + 0.5)
        return ms % 10 == 0 ? text(ms / 10, perSecond: 100) : text(ms, perSecond: 1000)
    }

    /// A time in an inspector field: always milliseconds, as QLab's inspector shows them, so every field
    /// of the inspector reads the same and gives back exactly what it shows.
    static func precise(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds >= 0 else { return "" }
        return text(Int(min(seconds, 1e9) * 1000 + 0.5), perSecond: 1000)
    }

    /// A running time (elapsed, remaining): always hundredths, so the width does not flicker.
    static func running(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds >= 0 else { return "" }
        return text(Int(min(seconds, 1e9) * 100 + 0.5), perSecond: 100)
    }

    /// A running cue: `elapsed / total` when the end is known, else `elapsed`.
    static func progress(elapsed: Double, remaining: Double?) -> String {
        guard let remaining else { return running(elapsed) }
        return "\(running(elapsed)) / \(running(elapsed + remaining))"
    }

    private static func text(_ units: Int, perSecond: Int) -> String {
        let s = units / perSecond
        let (h, m, sec) = (s / 3600, s / 60 % 60, s % 60)
        let fraction = String(format: perSecond == 100 ? "%02d" : "%03d", units % perSecond)
        return (h > 0 ? String(format: "%d:%02d:%02d.", h, m, sec) : String(format: "%02d:%02d.", m, sec)) + fraction
    }

    /// `parse` with an optional leading minus: a negative time counts back from a cue's end (Load to
    /// Time, QLab manual p. 149). `-0` is zero.
    static func parseSigned(_ text: String) -> Double? {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        guard trimmed.hasPrefix("-") else { return parse(trimmed) }
        return parse(String(trimmed.dropFirst())).map { $0 == 0 ? 0 : -$0 }
    }

    /// Seconds from `s.sss`, `m:ss.sss` or `h:mm:ss.sss` (rounded to a millisecond), or nil for
    /// anything else: empty, signs, exponents, `nan`, a colon part of 60 or more, over 24 hours.
    static func parse(_ text: String) -> Double? {
        let parts = text.trimmingCharacters(in: .whitespaces).split(separator: ":", omittingEmptySubsequences: false)
        guard (1...3).contains(parts.count) else { return nil }
        func digits(_ p: Substring) -> Bool { !p.isEmpty && p.allSatisfy { $0 >= "0" && $0 <= "9" } }
        let secPart = parts[parts.count - 1].split(separator: ".", omittingEmptySubsequences: false)
        guard (1...2).contains(secPart.count), digits(secPart[0]), secPart.count == 1 || digits(secPart[1]),
            parts.dropLast().allSatisfy(digits), let sec = Double(parts[parts.count - 1])
        else { return nil }
        let lead = parts.dropLast().compactMap { Double($0) }
        var total = sec
        if parts.count > 1 {
            guard sec < 60 else { return nil }
            total += lead[lead.count - 1] * 60
            if parts.count == 3 {
                guard lead[1] < 60 else { return nil }
                total += lead[0] * 3600
            }
        }
        total = (total * 1000).rounded() / 1000
        return total <= maxSeconds ? total : nil
    }
}

/// Where a looping cue is in its pass: the cue list's Duration cell and Active Cues count the same time.
enum LoopPass {
    /// For a cue with no end whose voice is inside a slice: how far into the slice it is, and the
    /// slice's length, in seconds as they pass: the file's seconds over `rate`, the rate the cue plays
    /// at (`RateGauge`).
    static func of(
        _ cue: Cue, _ p: ProgressItem, fileDuration: Double?, rate: Double = 1
    ) -> (gone: Double, length: Double)? {
        guard p.remaining == nil, let position = p.position else { return nil }
        let kind = cue.raw["kind"] ?? .null
        switch cue.kindType {
        case "audio": break
        // A Video cue's loops are an Audio cue's; one held on its last frame has no end either,
        // but is in no pass: it counts up.
        case "video":
            let counts = [kind["last_slice_play_count"]] + (kind["slices"]?.arrayValue ?? []).map { $0["play_count"] }
            guard counts.contains(where: { $0?.doubleValue == 0 }) else { return nil }
        default: return nil
        }
        let start = kind["start_time"]?.doubleValue ?? 0
        let end = kind["end_time"]?.doubleValue ?? fileDuration ?? position
        let marks = (kind["slices"]?.arrayValue ?? []).compactMap { $0["time"]?.doubleValue }.sorted()
        let from = marks.last { $0 <= position } ?? start
        let to = marks.first { $0 > position } ?? end
        guard to > from else { return nil }
        // A Video cue devamped out of its loop and held on its last frame stands at the very end of
        // its last pass (the engine reports a hair before it): it is in no pass any more and counts up,
        // as a held cue that never looped does.
        if cue.kindType == "video", kind["hold_at_end"] == .bool(true), to - position < heldWithin {
            return nil
        }
        let r = rate.isFinite && rate > 0 ? rate : 1
        return (min(max(0, position - from), to - from) / r, (to - from) / r)
    }

    /// How near a pass's end a Video cue's position must be to count as held there (the engine's is
    /// a microsecond short of it).
    private static let heldWithin = 1e-4
}

/// The rate a playing cue's file goes at, read from its progress: the file seconds its position moved
/// over the seconds its elapsed time moved between two reports. The engine reports both for the same
/// sample, so at a steady rate (an edit while it plays changes nothing heard) the reading is exact,
/// and while a Fade cue glides the rate it follows the glide a report behind. A reading is taken only
/// when it agrees with the one before (a seek, a skipped slice or a loop's seam moves the position by
/// itself); until then the rate the cue had when its run was first seen holds.
struct RateGauge {
    /// The rate taken, or the cue's rate when its run was first seen.
    private(set) var rate: Double
    private var last: (elapsed: Double, position: Double)?
    private var reading: Double?

    init(seed: Double) { rate = seed }

    /// The elapsed time of the last report taken.
    var elapsed: Double? { last?.elapsed }

    /// Two readings this near (as a share) agree.
    static let agreement = 0.05

    mutating func take(elapsed: Double, position: Double?) {
        guard let position, elapsed.isFinite, position.isFinite else { return }
        defer { last = (elapsed, position) }
        guard let last else { return }
        let gone = elapsed - last.elapsed
        let moved = position - last.position
        // Paused, or moved back to a loop's start: no reading.
        guard gone > 0.001, moved > 0 else {
            reading = nil
            return
        }
        let r = moved / gone
        guard PlaybackRate.range.contains(r) else {
            reading = nil
            return
        }
        if let before = reading, abs(r / before - 1) < Self.agreement { rate = r }
        reading = r
    }
}
