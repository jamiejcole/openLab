// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// What an EQ does to each frequency, worked out as the engine's filters do it (`effects/filter.rs` and
/// `effects/eq.rs` of its audio crate), so the drawn curve is the one heard.
struct EqResponse {
    static let filters = [
        "high_pass", "low_shelf", "band_1", "band_2", "band_3", "band_4", "high_shelf", "low_pass",
    ]
    static let lowest = 20.0
    static let highest = 20_000.0
    /// The engine's most common rate; at another the curve differs only near the top of the range.
    static let rate = 48_000.0

    /// One stage of the engine's state-variable filter.
    private struct Stage {
        var g: Double
        var k: Double
        var drive = 1.0
        var m0: Double
        var m1: Double
        var m2: Double

        /// How much louder a tone of `freq` leaves than it came, squared.
        func power(at freq: Double) -> Double {
            // s = i·w: the denominator is (1 − w²) + i·k·w.
            let w = tan(.pi * min(freq, EqResponse.rate * 0.499) / EqResponse.rate) / g
            let (dr, di) = (1 - w * w, k * w)
            let down = dr * dr + di * di
            guard down > 0 else { return 0 }
            // drive·(m1·i·w + m2) divided by the denominator, plus m0.
            let (nr, ni) = (drive * m2, drive * m1 * w)
            let real = m0 + (nr * dr + ni * di) / down
            let imaginary = (ni * dr - nr * di) / down
            return real * real + imaginary * imaginary
        }
    }

    private var stages: [Stage] = []
    private var output = 0.0

    init(_ effect: CueEffect, spec: EffectSpec) {
        func number(_ key: String) -> Double { spec.param(key).map(effect.number) ?? 0 }
        for name in Self.filters {
            guard let tick = spec.param("\(name).on"), effect.isTicked(tick) else { continue }
            let freq = number("\(name).freq")
            let g = tan(.pi * min(freq, Self.rate * 0.45) / Self.rate)
            guard g > 0 else { continue }
            let a = pow(10, number("\(name).gain") / 40)
            switch name {
            case "high_pass", "low_pass":
                let steep = number("\(name).slope") > 12
                for k in steep ? [1.8477590650225735, 0.7653668647301795] : [Double(2).squareRoot()] {
                    stages.append(
                        name == "low_pass"
                            ? Stage(g: g, k: k, m0: 0, m1: 0, m2: 1) : Stage(g: g, k: k, m0: 1, m1: -k, m2: -1))
                }
            case "low_shelf":
                let k = Double(2).squareRoot()
                stages.append(Stage(g: g / a.squareRoot(), k: k, m0: 1, m1: k * (a - 1), m2: a * a - 1))
            case "high_shelf":
                let k = Double(2).squareRoot()
                stages.append(
                    Stage(g: g * a.squareRoot(), k: k, m0: a * a, m1: k * (1 - a) * a, m2: 1 - a * a))
            default:
                let q = max(number("\(name).q"), 0.01)
                let k = 1 / (q * a)
                stages.append(Stage(g: g, k: k, m0: 1, m1: k * (a * a - 1), m2: 0))
            }
        }
        output = number("output")
    }

    /// The change in dB at `freq`.
    func db(at freq: Double) -> Double {
        let power = stages.reduce(1.0) { $0 * $1.power(at: freq) }
        return output + 10 * log10(max(power, 1e-12))
    }

    /// How far across the graph `freq` is drawn, 0 to 1, each octave as wide as the next.
    static func place(_ freq: Double) -> Double { log(freq / lowest) / log(highest / lowest) }
    static func freq(at place: Double) -> Double { lowest * pow(highest / lowest, place.clamped(to: 0...1)) }
}

/// How loud a sound leaves the compressor for how loud it comes, as its engine works it out.
struct CompressorResponse {
    var threshold = 0.0
    var ratio = 1.0
    var knee = 0.0
    var makeup = 0.0
    /// The limiter's ceiling; nil while it is off.
    var ceiling: Double?

    init(_ effect: CueEffect, spec: EffectSpec) {
        func number(_ key: String) -> Double { spec.param(key).map(effect.number) ?? 0 }
        threshold = number("threshold")
        ratio = max(number("ratio"), 1)
        knee = number("knee")
        makeup = number("makeup")
        if let tick = spec.param("limiter_on"), effect.isTicked(tick) { ceiling = number("ceiling") }
    }

    func out(for level: Double) -> Double {
        let over = level - threshold
        let slope = 1 - 1 / ratio
        let half = knee / 2
        let less: Double
        if over <= -half {
            less = 0
        } else if over < half {
            less = slope * (over + half) * (over + half) / (4 * half)
        } else {
            less = slope * over
        }
        let out = level - less + makeup
        return ceiling.map { min(out, $0) } ?? out
    }
}
