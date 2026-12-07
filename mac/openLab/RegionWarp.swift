// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// How every region on one output route is warped (docs/file-format.md, a route's `warp`).
enum WarpKind: String, CaseIterable, Sendable {
    case perspective, linear, bezier

    /// A route's `warp` as the model holds it: absent is Perspective.
    init(json: JSONValue?) {
        self = json?.stringValue.flatMap(WarpKind.init(rawValue:)) ?? .perspective
    }
}

/// A region's warp (VID-08; docs/file-format.md, a region's `warp`): `columns` x `rows` mesh
/// splits held as a grid of bicubic Bézier patches, `3 * columns + 1` points across by
/// `3 * rows + 1` down, row by row from the top left, each a place on the route as fractions of
/// its width and height from its top left. Every third point each way is a node (a cell's corner),
/// the others handles. The engine holds them in millionths; this is the app's copy for drawing
/// and dragging, worked out the same way as core `video_warp.rs`.
struct RegionWarp: Equatable, Sendable {
    /// Millionths of the route: the engine's unit.
    static let unit = 1_000_000.0
    static let maxSplits = 32

    var columns: Int
    var rows: Int
    var points: [CGPoint]
    /// Points linked to the points of other regions on the route that sit exactly where they do.
    var linked: [Int] = []

    static func side(_ splits: Int) -> Int { 3 * splits + 1 }
    /// Points across and down.
    var width: Int { Self.side(columns) }
    var height: Int { Self.side(rows) }

    /// Mesh splits along a side: a power of two from 1 to 32.
    static func splitsOK(_ n: Int) -> Bool { (1...maxSplits).contains(n) && n & (n - 1) == 0 }

    /// The unwarped mesh: the region's picture filling the route.
    static func identity(columns: Int = 1, rows: Int = 1) -> RegionWarp {
        let w = side(columns)
        let h = side(rows)
        var points: [CGPoint] = []
        points.reserveCapacity(w * h)
        for y in 0..<h {
            for x in 0..<w {
                points.append(quantised(CGPoint(x: Double(x) / Double(w - 1), y: Double(y) / Double(h - 1))))
            }
        }
        return RegionWarp(columns: columns, rows: rows, points: points)
    }

    /// A place rounded to the engine's millionths and kept on the route's raster.
    static func quantised(_ p: CGPoint) -> CGPoint {
        func q(_ v: CGFloat) -> CGFloat { (min(1, max(0, v)) * unit).rounded() / unit }
        return CGPoint(x: q(p.x), y: q(p.y))
    }

    /// A region's `warp` as the model holds it: absent or null is unwarped; nil for a shape the
    /// engine never sends (drawn unwarped, edited from unwarped).
    init?(json: JSONValue?) {
        guard let json, json != .null else {
            self = Self.identity()
            return
        }
        guard let c = json["columns"]?.doubleValue.map(Int.init), let r = json["rows"]?.doubleValue.map(Int.init),
            Self.splitsOK(c), Self.splitsOK(r), let list = json["points"]?.arrayValue,
            list.count == Self.side(c) * Self.side(r)
        else { return nil }
        var points: [CGPoint] = []
        points.reserveCapacity(list.count)
        for p in list {
            guard let xy = p.arrayValue, xy.count == 2, let x = xy[0].doubleValue, let y = xy[1].doubleValue else {
                return nil
            }
            points.append(CGPoint(x: x / Self.unit, y: y / Self.unit))
        }
        let linked = (json["linked"]?.arrayValue ?? []).compactMap { $0.doubleValue.map(Int.init) }
        self.init(columns: c, rows: r, points: points, linked: linked.filter { points.indices.contains($0) })
    }

    init(columns: Int, rows: Int, points: [CGPoint], linked: [Int] = []) {
        self.columns = columns
        self.rows = rows
        self.points = points
        self.linked = linked
    }

    /// Whether drawing it changes nothing: one cell at the route's corners, straight, no links.
    var isIdentity: Bool { self == Self.identity() }

    /// As a region's `warp` property value: null when unwarped.
    var json: JSONValue {
        guard !isIdentity else { return .null }
        var object: [String: JSONValue] = [
            "columns": .int(Int64(columns)), "rows": .int(Int64(rows)),
            "points": .array(
                points.map {
                    .array([.int(Int64(($0.x * Self.unit).rounded())), .int(Int64(($0.y * Self.unit).rounded()))])
                }),
        ]
        if !linked.isEmpty { object["linked"] = .array(linked.sorted().map { .int(Int64($0)) }) }
        return .object(object)
    }

    func index(_ x: Int, _ y: Int) -> Int { y * width + x }
    func at(_ x: Int, _ y: Int) -> CGPoint { points[index(x, y)] }
    /// Column and row of point `i`.
    func place(_ i: Int) -> (x: Int, y: Int) { (i % width, i / width) }
    func isNode(_ i: Int) -> Bool {
        let p = place(i)
        return p.x % 3 == 0 && p.y % 3 == 0
    }
    /// The points a kind lets the operator move: every point for Bézier, the nodes otherwise.
    func editable(_ kind: WarpKind) -> [Int] {
        kind == .bezier ? Array(points.indices) : points.indices.filter(isNode)
    }

    /// Every handle put back on the straight lines between its cell's corners: what Perspective
    /// and Linear keep (they draw only the nodes), so a later Bézier starts from the same shape.
    mutating func straighten() {
        for cy in 0..<rows {
            for cx in 0..<columns {
                let (x0, y0) = (cx * 3, cy * 3)
                let tl = at(x0, y0)
                let tr = at(x0 + 3, y0)
                let bl = at(x0, y0 + 3)
                let br = at(x0 + 3, y0 + 3)
                for b in 0..<4 {
                    for a in 0..<4 where !((a == 0 || a == 3) && (b == 0 || b == 3)) {
                        let s = Double(a) / 3
                        let t = Double(b) / 3
                        points[index(x0 + a, y0 + b)] = Self.quantised(lerp(lerp(tl, tr, s), lerp(bl, br, s), t))
                    }
                }
            }
        }
    }

    /// Where the kind draws the picture's place `(u, v)` (0 to 1 from its top left) on the route.
    func map(_ kind: WarpKind, _ u: Double, _ v: Double) -> CGPoint {
        let fu = min(max(u, 0), 1) * Double(columns)
        let fv = min(max(v, 0), 1) * Double(rows)
        let cx = min(Int(fu), columns - 1)
        let cy = min(Int(fv), rows - 1)
        return cell(kind, cx, cy, fu - Double(cx), fv - Double(cy))
    }

    /// Cell `(cx, cy)`'s point `(s, t)` as the kind draws it.
    func cell(_ kind: WarpKind, _ cx: Int, _ cy: Int, _ s: Double, _ t: Double) -> CGPoint {
        let (x0, y0) = (cx * 3, cy * 3)
        let tl = at(x0, y0)
        let tr = at(x0 + 3, y0)
        let bl = at(x0, y0 + 3)
        let br = at(x0 + 3, y0 + 3)
        switch kind {
        case .bezier:
            let rows = (0..<4).map { b in cubic((0..<4).map { a in at(x0 + a, y0 + b) }, s) }
            return cubic(rows, t)
        case .perspective:
            // Continuous perspective, as the engine draws it: one projective map from the mesh's
            // outer corners, each node's distance from it spread bilinearly over its cells.
            let c0 = at(0, 0)
            let c1 = at(width - 1, 0)
            let c2 = at(0, height - 1)
            let c3 = at(width - 1, height - 1)
            let m = squareToQuad(c0, c1, c2, c3)
            func base(_ u: Double, _ v: Double) -> CGPoint {
                if let m, let p = project(m, u, v) { return p }
                return lerp(lerp(c0, c1, u), lerp(c2, c3, u), v)
            }
            func offset(_ nx: Int, _ ny: Int) -> CGPoint {
                let p = at(nx * 3, ny * 3)
                let b = base(Double(nx) / Double(columns), Double(ny) / Double(rows))
                return CGPoint(x: p.x - b.x, y: p.y - b.y)
            }
            let d = lerp(
                lerp(offset(cx, cy), offset(cx + 1, cy), s), lerp(offset(cx, cy + 1), offset(cx + 1, cy + 1), s), t)
            let b = base((Double(cx) + s) / Double(columns), (Double(cy) + t) / Double(rows))
            return CGPoint(x: b.x + d.x, y: b.y + d.y)
        case .linear:
            return lerp(lerp(tl, tr, s), lerp(bl, br, s), t)
        }
    }

    /// The region's outline on the route, clockwise from the top left, `per` samples a cell side.
    func outline(_ kind: WarpKind, per: Int = 8) -> [CGPoint] {
        edge(.top, kind, per: per) + edge(.right, kind, per: per).dropFirst()
            + edge(.bottom, kind, per: per).reversed().dropFirst() + edge(.left, kind, per: per).reversed().dropFirst()
    }

    enum Side: CaseIterable { case top, right, bottom, left }

    /// One side of the outline, left to right or top to bottom.
    func edge(_ side: Side, _ kind: WarpKind, per: Int = 8) -> [CGPoint] {
        let n = (side == .top || side == .bottom ? columns : rows) * per
        return (0...n).map { i in
            let f = Double(i) / Double(n)
            switch side {
            case .top: return map(kind, f, 0)
            case .bottom: return map(kind, f, 1)
            case .left: return map(kind, 0, f)
            case .right: return map(kind, 1, f)
            }
        }
    }

    /// The cells' inner boundaries as lines on the route.
    func meshLines(_ kind: WarpKind, per: Int = 6) -> [[CGPoint]] {
        var lines: [[CGPoint]] = []
        for c in 1..<max(columns, 1) {
            let u = Double(c) / Double(columns)
            lines.append((0...(rows * per)).map { map(kind, u, Double($0) / Double(rows * per)) })
        }
        for r in 1..<max(rows, 1) {
            let v = Double(r) / Double(rows)
            lines.append((0...(columns * per)).map { map(kind, Double($0) / Double(columns * per), v) })
        }
        return lines
    }

    /// The region's functional centre: where the middle of its picture lands.
    func centre(_ kind: WarpKind) -> CGPoint { map(kind, 0.5, 0.5) }

    /// The points of side `side` of the mesh (its outer row or column).
    func sidePoints(_ side: Side) -> [Int] {
        switch side {
        case .top: return (0..<width).map { index($0, 0) }
        case .bottom: return (0..<width).map { index($0, height - 1) }
        case .left: return (0..<height).map { index(0, $0) }
        case .right: return (0..<height).map { index(width - 1, $0) }
        }
    }
}

private func lerp(_ a: CGPoint, _ b: CGPoint, _ t: Double) -> CGPoint {
    CGPoint(x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t)
}

private func cubic(_ p: [CGPoint], _ t: Double) -> CGPoint {
    let a = lerp(p[0], p[1], t)
    let b = lerp(p[1], p[2], t)
    let c = lerp(p[2], p[3], t)
    return lerp(lerp(a, b, t), lerp(b, c, t), t)
}

/// The projective map taking the unit square's corners to `tl tr bl br` (Heckbert's
/// square-to-quad), as core `video_warp.rs` has it; nil for a quad with three corners in a line.
private func squareToQuad(_ tl: CGPoint, _ tr: CGPoint, _ bl: CGPoint, _ br: CGPoint) -> [Double]? {
    let (x0, y0, x1, y1) = (tl.x, tl.y, tr.x, tr.y)
    let (x2, y2, x3, y3) = (br.x, br.y, bl.x, bl.y)
    let sx = x0 - x1 + x2 - x3
    let sy = y0 - y1 + y2 - y3
    if abs(sx) < 1e-12 && abs(sy) < 1e-12 {
        return [x1 - x0, x2 - x1, x0, y1 - y0, y2 - y1, y0, 0, 0, 1]
    }
    let (dx1, dx2, dy1, dy2) = (x1 - x2, x3 - x2, y1 - y2, y3 - y2)
    let det = dx1 * dy2 - dx2 * dy1
    guard abs(det) >= 1e-15 else { return nil }
    let g = (sx * dy2 - dx2 * sy) / det
    let h = (dx1 * sy - sx * dy1) / det
    return [x1 - x0 + g * x1, x3 - x0 + h * x3, x0, y1 - y0 + g * y1, y3 - y0 + h * y3, y0, g, h, 1]
}

private func project(_ m: [Double], _ u: Double, _ v: Double) -> CGPoint? {
    let w = m[6] * u + m[7] * v + m[8]
    guard abs(w) >= 1e-12 else { return nil }
    return CGPoint(x: (m[0] * u + m[1] * v + m[2]) / w, y: (m[3] * u + m[4] * v + m[5]) / w)
}

/// The warp edits a drag, a key or a menu makes (QLab 5 manual p. 231), each from the warp as it
/// was when the gesture began, every point kept on the route's raster.
enum WarpGesture {
    /// Point `i` moved to `p`. A Bézier node takes its handles with it, so the curves keep their
    /// shape around it; Perspective and Linear keep their handles straight.
    static func move(_ w: RegionWarp, _ kind: WarpKind, point i: Int, to p: CGPoint) -> RegionWarp {
        guard w.points.indices.contains(i) else { return w }
        var out = w
        let target = RegionWarp.quantised(p)
        let d = CGPoint(x: target.x - w.points[i].x, y: target.y - w.points[i].y)
        out.points[i] = target
        if kind == .bezier, w.isNode(i) {
            let (x, y) = w.place(i)
            for dy in -1...1 {
                for dx in -1...1 where dx != 0 || dy != 0 {
                    let (nx, ny) = (x + dx, y + dy)
                    guard (0..<w.width).contains(nx), (0..<w.height).contains(ny) else { continue }
                    let j = w.index(nx, ny)
                    out.points[j] = RegionWarp.quantised(CGPoint(x: w.points[j].x + d.x, y: w.points[j].y + d.y))
                }
            }
        }
        if kind != .bezier { out.straighten() }
        return out
    }

    /// `points` moved by `(dx, dy)`, the move held so that none leaves the raster: the shape is
    /// kept, stopped at the route's edge.
    static func shift(_ w: RegionWarp, _ kind: WarpKind, points: [Int], dx: Double, dy: Double) -> RegionWarp {
        let moved = points.filter { w.points.indices.contains($0) }
        guard !moved.isEmpty else { return w }
        let xs = moved.map { w.points[$0].x }
        let ys = moved.map { w.points[$0].y }
        let cdx = min(max(dx, -(xs.min() ?? 0)), 1 - (xs.max() ?? 1))
        let cdy = min(max(dy, -(ys.min() ?? 0)), 1 - (ys.max() ?? 1))
        var out = w
        for i in moved {
            out.points[i] = RegionWarp.quantised(CGPoint(x: w.points[i].x + cdx, y: w.points[i].y + cdy))
        }
        if kind != .bezier { out.straighten() }
        return out
    }

    /// The whole region moved.
    static func translate(_ w: RegionWarp, _ kind: WarpKind, dx: Double, dy: Double) -> RegionWarp {
        shift(w, kind, points: Array(w.points.indices), dx: dx, dy: dy)
    }

    /// A whole side moved; `axisOnly`: only across it (a top edge up or down).
    static func moveSide(
        _ w: RegionWarp, _ kind: WarpKind, _ side: RegionWarp.Side, dx: Double, dy: Double, axisOnly: Bool
    ) -> RegionWarp {
        let across = side == .top || side == .bottom
        return shift(
            w, kind, points: w.sidePoints(side), dx: axisOnly && across ? 0 : dx, dy: axisOnly && !across ? 0 : dy)
    }

    /// `p` pulled onto the route's edges and the guidelines (`guides` cells across and down) that
    /// lie within `within` (fractions of the route each way).
    static func snap(_ p: CGPoint, guides: (columns: Int, rows: Int), within: CGSize) -> CGPoint {
        func pull(_ v: CGFloat, _ n: Int, _ tolerance: CGFloat) -> CGFloat {
            let lines = (0...max(n, 1)).map { CGFloat($0) / CGFloat(max(n, 1)) }
            guard let near = lines.min(by: { abs($0 - v) < abs($1 - v) }), abs(near - v) <= tolerance else { return v }
            return near
        }
        return CGPoint(x: pull(p.x, guides.columns, within.width), y: pull(p.y, guides.rows, within.height))
    }

    /// The point next to `i` that the W, A, S or D key picks (up, left, down, right) among those
    /// the kind lets the operator move; nil at the mesh's side.
    static func neighbour(_ w: RegionWarp, _ kind: WarpKind, of i: Int, key: Character) -> Int? {
        guard w.points.indices.contains(i) else { return nil }
        let step = kind == .bezier ? 1 : 3
        var (x, y) = w.place(i)
        if kind != .bezier {
            // From a handle (left selected by a Bézier type), start at its cell's corner.
            x -= x % 3
            y -= y % 3
        }
        switch key {
        case "w": y -= step
        case "s": y += step
        case "a": x -= step
        case "d": x += step
        default: return nil
        }
        guard (0..<w.width).contains(x), (0..<w.height).contains(y) else { return nil }
        return w.index(x, y)
    }

    /// Every region's points that sit exactly where a point of another region on the route does,
    /// linked; the regions' other links kept.
    static func linkIdentical(_ warps: [RegionWarp], _ kind: WarpKind) -> [RegionWarp] {
        func key(_ p: CGPoint) -> [Int] {
            [Int((p.x * RegionWarp.unit).rounded()), Int((p.y * RegionWarp.unit).rounded())]
        }
        var owners: [[Int]: Set<Int>] = [:]
        for (n, w) in warps.enumerated() {
            for i in w.editable(kind) { owners[key(w.points[i]), default: []].insert(n) }
        }
        return warps.map { w in
            var out = w
            let shared = w.editable(kind).filter { (owners[key(w.points[$0])]?.count ?? 0) > 1 }
            out.linked = Array(Set(w.linked).union(shared)).sorted()
            return out
        }
    }
}
