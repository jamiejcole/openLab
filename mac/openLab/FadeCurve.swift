// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// A Fade cue's curve as the engine stores it (`kind.curve`, docs/file-format.md §5.2): the audio
/// domain and a rising and a falling shape, each a type with its parameter and control points. The
/// drawing maths copy the engine's (`fade_curve.rs`), so a graph shows what the fade does.
struct FadeCurveSpec: Equatable {
    enum Kind: String, CaseIterable {
        case sCurve = "s_curve"
        case custom
        case parametric
        case linear

        /// The types whose control points are edited by hand.
        var hasPoints: Bool { self == .custom || self == .linear }
    }

    enum Domain: String, CaseIterable {
        case slider
        case decibel
        case linear
    }

    /// A control point as drawn: `t` from the fade's start (0) to its end (1), `v` from the bottom
    /// of the graph (0) to its top (1).
    struct Point: Equatable {
        var t: Double
        var v: Double
    }

    struct Shape: Equatable {
        var kind: Kind = .sCurve
        var parameter: Double = 1
        var points: [Point] = []

        var json: JSONValue {
            .object([
                "type": .string(kind.rawValue),
                "parameter": .double(parameter),
                "points": .array(points.map { .object(["t": .double($0.t), "v": .double($0.v)]) }),
            ])
        }
    }

    /// The engine's limits (`MAX_CURVE_POINTS`, `CURVE_PARAMETER_RANGE`).
    static let maxPoints = 64
    static let parameterRange = 0.01...100.0

    var domain: Domain = .slider
    var rising = Shape()
    var falling = Shape()

    init() {}

    /// The curve `json` holds; anything it does not say (or says wrongly) is the default's.
    init(json: JSONValue?) {
        domain = json?["audio_domain"]?.stringValue.flatMap(Domain.init(rawValue:)) ?? .slider
        rising = Self.shape(json?["rising"])
        falling = Self.shape(json?["falling"])
    }

    /// The one shape `json` holds, of kind `unset` when it does not say.
    static func shape(_ json: JSONValue?, unset: Kind = .sCurve) -> Shape {
        Shape(
            kind: json?["type"]?.stringValue.flatMap(Kind.init(rawValue:)) ?? unset,
            parameter: json?["parameter"]?.doubleValue ?? 1,
            points: (json?["points"]?.arrayValue ?? []).compactMap { p in
                guard let t = p["t"]?.doubleValue, let v = p["v"]?.doubleValue else { return nil }
                return Point(t: t, v: v)
            })
    }

    var json: JSONValue {
        .object(["audio_domain": .string(domain.rawValue), "rising": rising.json, "falling": falling.json])
    }

    /// The least distance in time between two points, so an edit never puts one on another.
    static let pointGap = 0.002

    /// `points` with `p` added in time order, kept `pointGap` off the ends, and where it went; nil
    /// when the shape holds `maxPoints` already or another point is that near in time.
    static func adding(_ p: Point, to points: [Point]) -> (points: [Point], index: Int)? {
        guard points.count < maxPoints else { return nil }
        var p = p
        p.t = min(max(p.t, pointGap), 1 - pointGap)
        p.v = min(max(p.v, 0), 1)
        guard !points.contains(where: { abs($0.t - p.t) < pointGap }) else { return nil }
        var out = points
        let i = out.firstIndex { $0.t > p.t } ?? out.count
        out.insert(p, at: i)
        return (out, i)
    }

    /// `points` with point `i` moved to `p`, kept `pointGap` from its neighbours in time (so the
    /// order never changes); nil when there is no such point or it does not move.
    static func moving(_ i: Int, to p: Point, in points: [Point]) -> [Point]? {
        guard points.indices.contains(i) else { return nil }
        var p = p
        let lo = (i > 0 ? points[i - 1].t : 0) + pointGap
        let hi = (i + 1 < points.count ? points[i + 1].t : 1) - pointGap
        p.t = min(max(p.t, lo), hi)
        p.v = min(max(p.v, 0), 1)
        guard points[i] != p else { return nil }
        var out = points
        out[i] = p
        return out
    }

    /// `points` of one graph as the other graph draws them mirrored (time reversed, same height).
    static func mirrored(_ points: [Point]) -> [Point] {
        points.reversed().map { Point(t: 1 - $0.t, v: $0.v) }
    }

    /// The height (0 bottom, 1 top) `shape` is drawn at at `t` in the rising or the falling graph:
    /// a rising graph runs from the bottom left to the top right, a falling one from the top left to
    /// the bottom right.
    static func drawn(_ shape: Shape, rising: Bool, at t: Double) -> Double {
        let t = t.isNaN ? 0 : min(max(t, 0), 1)
        let u = rising ? t : 1 - t
        let v: Double
        switch shape.kind {
        case .sCurve: v = (1 - cos(u * .pi)) * 0.5
        case .parametric: v = pow(sin(u * .pi / 2), shape.parameter)
        case .linear, .custom:
            let ts = [0] + shape.points.map(\.t) + [1]
            let vs = [rising ? 0.0 : 1.0] + shape.points.map(\.v) + [rising ? 1.0 : 0.0]
            v = shape.kind == .linear ? lines(ts, vs, t) : spline(ts, vs, t)
        }
        return min(max(v, 0), 1)
    }

    private static func interval(_ ts: [Double], _ t: Double) -> Int {
        let i = ts.firstIndex { $0 > t } ?? ts.count
        return min(max(i - 1, 0), max(ts.count - 2, 0))
    }

    private static func lines(_ ts: [Double], _ vs: [Double], _ t: Double) -> Double {
        let i = interval(ts, t)
        guard i + 1 < ts.count, ts[i + 1] > ts[i] else { return t }
        return vs[i] + (vs[i + 1] - vs[i]) * ((t - ts[i]) / (ts[i + 1] - ts[i]))
    }

    /// The custom curve, as the engine's `spline`: a quadratic B-spline on the knots, ends kept.
    /// Each knot between the ends shapes one quadratic Bezier piece, from the midpoint with the knot
    /// before it (the start, for the first) to the midpoint with the knot after it (the end, for the
    /// last); the piece's time is solved for its parameter.
    private static func spline(_ ts: [Double], _ vs: [Double], _ t: Double) -> Double {
        let n = ts.count
        guard n >= 3, vs.count == n else { return lines(ts, vs, t) }
        func knot(_ k: Int) -> (Double, Double) { (ts[k], vs[k]) }
        func mid(_ k: Int) -> (Double, Double) { ((ts[k] + ts[k + 1]) * 0.5, (vs[k] + vs[k + 1]) * 0.5) }
        let j = interval(ts, t)
        let i = min(max(t >= mid(j).0 ? j + 1 : j, 1), n - 2)
        let (ax, ay) = i == 1 ? knot(0) : mid(i - 1)
        let (bx, by) = knot(i)
        let (cx, cy) = i == n - 2 ? knot(n - 1) : mid(i)
        let dt = max(min(t - ax, cx - ax), 0)
        let (aa, bb) = (ax - 2 * bx + cx, 2 * (bx - ax))
        let den = bb + max(bb * bb + 4 * aa * dt, 0).squareRoot()
        let s = den > 0 ? min(max(2 * dt / den, 0), 1) : 0
        let r = 1 - s
        return r * r * ay + 2 * s * r * by + s * s * cy
    }
}

/// An Audio cue's own shape for its built-in fades (`kind.fade_shape`, docs/file-format.md §5.3;
/// QLab 5 manual p. 180): the fade in follows `rising` and the fade out `falling`, each linear or
/// custom with its points, drawn and edited with a Fade cue curve's maths and rules; `lock` keeps
/// the fades to the cue's start and end times, off to the file's start and end. A cue with none
/// follows its fades' own curves, kept to the trims.
struct BuiltInFadeShape: Equatable {
    /// The two kinds the built-in fades offer.
    static let kinds: [FadeCurveSpec.Kind] = [.linear, .custom]

    var rising = FadeCurveSpec.Shape(kind: .linear)
    var falling = FadeCurveSpec.Shape(kind: .linear)
    var lock = true

    init() {}

    /// The shape `json` holds; nil for none (`null` or absent). A kind the built-in fades do not
    /// offer reads as linear (the engine refuses one, so only a damaged message holds it).
    init?(json: JSONValue?) {
        guard let json, json.objectValue != nil else { return nil }
        let whole = FadeCurveSpec(
            json: .object(["rising": json["rising"] ?? .null, "falling": json["falling"] ?? .null]))
        rising = whole.rising
        falling = whole.falling
        if !Self.kinds.contains(rising.kind) { rising.kind = .linear }
        if !Self.kinds.contains(falling.kind) { falling.kind = .linear }
        lock = json["lock"] != .bool(false)
    }

    /// Both fades' kind: the fade in's, which the menu sets for both.
    var kind: FadeCurveSpec.Kind { rising.kind }

    /// The fade in's shape (`rising`) or the fade out's.
    func side(rising: Bool) -> FadeCurveSpec.Shape { rising ? self.rising : falling }

    var json: JSONValue { .object(["rising": rising.json, "falling": falling.json, "lock": .bool(lock)]) }
}
