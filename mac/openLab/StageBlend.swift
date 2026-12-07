// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A region's edge blends as the show file holds them (docs/file-format.md §4.8): `auto` takes
/// each width from where other routed regions of its stage overlap it; otherwise the typed widths,
/// in stage pixels, each at most the side it runs across.
struct EdgeBlend: Equatable {
    var auto = true
    var top = 0
    var left = 0
    var right = 0
    var bottom = 0

    /// The sides in the order the boxes and the engine use: top, left, right, bottom.
    var sides: [Int] {
        get { [top, left, right, bottom] }
        set {
            guard newValue.count == 4 else { return }
            (top, left, right, bottom) = (newValue[0], newValue[1], newValue[2], newValue[3])
        }
    }

    /// The most `side` (0 top, 1 left, 2 right, 3 bottom) may be on a region of `bounds`: the
    /// side it runs across.
    static func most(_ side: Int, _ bounds: RegionBounds) -> Int {
        side == 1 || side == 2 ? bounds.width : bounds.height
    }

    /// Its widths cut to a region of `bounds` (a crop or resize keeps what still fits).
    func cut(to bounds: RegionBounds) -> EdgeBlend {
        var b = self
        b.sides = sides.enumerated().map { i, w in min(max(w, 0), Self.most(i, bounds)) }
        return b
    }

    /// The model's form; nil for the default (auto, no widths), which the file leaves out.
    var json: JSONValue? {
        guard self != EdgeBlend() else { return nil }
        return .object([
            "auto": .bool(auto), "top": .int(Int64(top)), "left": .int(Int64(left)),
            "right": .int(Int64(right)), "bottom": .int(Int64(bottom)),
        ])
    }

    init(auto: Bool = true, top: Int = 0, left: Int = 0, right: Int = 0, bottom: Int = 0) {
        (self.auto, self.top, self.left, self.right, self.bottom) = (auto, top, left, right, bottom)
    }

    /// From the model's form (absent: the default).
    init(_ raw: JSONValue?) {
        guard let raw, raw != .null else {
            self.init()
            return
        }
        let n = { (key: String) in max(0, Int(raw[key]?.doubleValue ?? 0)) }
        self.init(
            auto: raw["auto"] != .bool(false), top: n("top"), left: n("left"), right: n("right"), bottom: n("bottom"))
    }

    /// Each region's widths in force (top, left, right, bottom), as the engine sends them to the
    /// stage host: a typed region's own widths cut to its size, an auto region's the overlap with
    /// each other region that `routed` marks, on the side the overlap reaches (it runs to that
    /// edge and not the opposite one, so a region inside another blends no side).
    static func inForce(_ regions: [RegionRow], routed: (RegionRow) -> Bool) -> [[Int]] {
        func edges(_ b: RegionBounds) -> [Int] { [b.x, b.y, b.x + b.width, b.y + b.height] }
        return regions.enumerated().map { i, region in
            guard region.blend.auto else { return region.blend.cut(to: region.bounds).sides }
            let e = edges(region.bounds)
            var sides = [0, 0, 0, 0]
            for (j, other) in regions.enumerated() where j != i && routed(other) {
                let o = edges(other.bounds)
                let (il, it, ir, ib) = (max(e[0], o[0]), max(e[1], o[1]), min(e[2], o[2]), min(e[3], o[3]))
                guard ir > il, ib > it else { continue }
                let (w, h) = (ir - il, ib - it)
                if it == e[1], ib < e[3] { sides[0] = max(sides[0], h) }
                if il == e[0], ir < e[2] { sides[1] = max(sides[1], w) }
                if ir == e[2], il > e[0] { sides[2] = max(sides[2], w) }
                if ib == e[3], it > e[1] { sides[3] = max(sides[3], h) }
            }
            return sides
        }
    }
}

/// A stage's blend gamma (docs/file-format.md §4.7): one value per stage, 0.1 to 5.
enum BlendGamma {
    static let standard = 0.8
    static let least = 0.1
    static let most = 5.0

    /// The gamma typed as `text`, or nil when it is not a number in range.
    static func typed(_ text: String) -> Double? {
        let t = text.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: ",", with: ".")
        guard let v = Double(t), v.isFinite, v >= least, v <= most else { return nil }
        return v
    }

    /// How a gamma is shown: at most three decimals, no trailing zeros.
    static func text(_ v: Double) -> String {
        var s = String(format: "%.3f", v)
        while s.hasSuffix("0") { s.removeLast() }
        if s.hasSuffix(".") { s.removeLast() }
        return s
    }
}
