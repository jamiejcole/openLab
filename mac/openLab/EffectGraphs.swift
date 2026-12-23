// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A graph in an effect window: dark in a light window too, as the app's other graphs are, with a caption
/// for each line of its grid.
class EffectGraph: NSView {
    var effect = CueEffect(raw: .null) { didSet { if effect != oldValue { needsDisplay = true } } }
    let spec: EffectSpec
    var isEnabled = true { didSet { if isEnabled != oldValue { needsDisplay = true } } }

    static let line = NSColor(red: 1, green: 0.82, blue: 0.2, alpha: 1)
    static let grid = NSColor(white: 1, alpha: 0.10)
    static let strongGrid = NSColor(white: 1, alpha: 0.24)

    init(spec: EffectSpec) {
        self.spec = spec
        super.init(frame: .zero)
        setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        setAccessibilityElement(true)
        setAccessibilityRole(.image)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    func number(_ key: String) -> Double { spec.param(key).map(effect.number) ?? 0 }
    func ticked(_ key: String) -> Bool { spec.param(key).map(effect.isTicked) ?? false }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        NSColor(white: 0.11, alpha: 1).setFill()
        bounds.fill()
        drawGraph()
        NSColor(white: 1, alpha: 0.16).setStroke()
        NSBezierPath.defaultLineWidth = 1
        NSBezierPath.stroke(bounds.insetBy(dx: 0.5, dy: 0.5))
    }

    func drawGraph() {}

    /// Ends a drag under way: what it set stays.
    func letGo() {}

    func rule(from: NSPoint, to: NSPoint, _ colour: NSColor) {
        colour.setStroke()
        let path = NSBezierPath()
        path.move(to: from)
        path.line(to: to)
        path.lineWidth = 1
        path.stroke()
    }

    func caption(_ text: String, at point: NSPoint) {
        text.draw(
            at: point,
            withAttributes: [
                .font: NSFont.monospacedDigitSystemFont(ofSize: 9, weight: .regular),
                .foregroundColor: NSColor(white: 1, alpha: 0.5),
            ])
    }

    /// Strokes the curve through `points`, and fills between it and `base` faintly.
    func curve(_ points: [NSPoint], base: CGFloat, colour: NSColor = EffectGraph.line) {
        guard let first = points.first, let last = points.last else { return }
        let path = NSBezierPath()
        path.move(to: first)
        for p in points.dropFirst() { path.line(to: p) }
        if let area = path.copy() as? NSBezierPath {
            area.line(to: NSPoint(x: last.x, y: base))
            area.line(to: NSPoint(x: first.x, y: base))
            area.close()
            colour.withAlphaComponent(0.12).setFill()
            area.fill()
        }
        colour.setStroke()
        path.lineWidth = 2
        path.lineJoinStyle = .round
        path.stroke()
    }
}

/// The EQ's curve with a handle for each of its filters: a drag sideways sets the filter's frequency, up and
/// down its gain (a cut has none). A filter that is off has a faint handle, and dragging it switches it on.
final class EqGraph: EffectGraph {
    /// The gains drawn, in dB either side of 0: the most a band can be turned.
    static let span = 27.0
    static let handle: CGFloat = 9
    /// The filter and its new frequency and gain (nil: it has none).
    var onDrag: ((_ filter: String, _ freq: Double, _ gain: Double?, EffectDrag) -> Void)?
    private var dragging: (filter: String, grip: NSPoint)?
    var isDragging: Bool { dragging != nil }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    func x(_ freq: Double) -> CGFloat { bounds.width * CGFloat(EqResponse.place(freq)) }
    func y(_ db: Double) -> CGFloat { bounds.height * CGFloat(0.5 + db / (2 * Self.span)) }

    /// Where the handle of `filter` is drawn, always whole inside the graph.
    func place(of filter: String) -> NSPoint {
        let gain = spec.param("\(filter).gain") == nil ? 0 : number("\(filter).gain")
        let inside = bounds.insetBy(dx: Self.handle, dy: Self.handle)
        return NSPoint(
            x: x(number("\(filter).freq")).clamped(to: inside.minX...max(inside.minX, inside.maxX)),
            y: y(gain).clamped(to: inside.minY...max(inside.minY, inside.maxY)))
    }

    /// The filter whose handle is under `point`: the nearest, one that is on before one that is off.
    func filter(at point: NSPoint) -> String? {
        func near(_ on: Bool) -> String? {
            EqResponse.filters.filter { ticked("\($0).on") == on }
                .map { ($0, hypot(place(of: $0).x - point.x, place(of: $0).y - point.y)) }
                .filter { $0.1 <= Self.handle + 2 }.min { $0.1 < $1.1 }?.0
        }
        return near(true) ?? near(false)
    }

    override func mouseDown(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        window?.makeFirstResponder(nil)
        guard isEnabled, let filter = filter(at: point) else { return }
        let at = place(of: filter)
        dragging = (filter, NSPoint(x: point.x - at.x, y: point.y - at.y))
        needsDisplay = true
        report(at: at, .began)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let dragging else { return }
        let point = convert(event.locationInWindow, from: nil)
        report(at: NSPoint(x: point.x - dragging.grip.x, y: point.y - dragging.grip.y), .moved)
    }

    override func mouseUp(with event: NSEvent) { letGo() }

    private func report(at point: NSPoint, _ phase: EffectDrag) {
        guard let filter = dragging?.filter, bounds.width > 0, bounds.height > 0 else { return }
        var freq = EffectText.rounded(EqResponse.freq(at: Double(point.x / bounds.width)), unit: "hz")
        if let limits = spec.param("\(filter).freq")?.limits { freq = freq.clamped(to: limits) }
        var gain: Double?
        if let limits = spec.param("\(filter).gain")?.limits {
            let db = (Double(point.y / bounds.height) - 0.5) * 2 * Self.span
            gain = EffectText.rounded(db, unit: "db").clamped(to: limits)
        }
        onDrag?(filter, freq, gain, phase)
    }

    override func letGo() {
        guard let filter = dragging?.filter else { return }
        dragging = nil
        needsDisplay = true
        onDrag?(filter, 0, nil, .ended)
    }

    override func drawGraph() {
        for decade in [10.0, 100, 1000, 10_000] {
            for n in 1...9 {
                let freq = decade * Double(n)
                guard freq > EqResponse.lowest, freq < EqResponse.highest else { continue }
                let at = x(freq).rounded() + 0.5
                rule(
                    from: NSPoint(x: at, y: 0), to: NSPoint(x: at, y: bounds.height),
                    n == 1 ? Self.strongGrid : Self.grid)
            }
        }
        for db in stride(from: -24.0, through: 24, by: 6) {
            let at = y(db).rounded() + 0.5
            rule(from: NSPoint(x: 0, y: at), to: NSPoint(x: bounds.width, y: at), db == 0 ? Self.strongGrid : Self.grid)
        }
        let response = EqResponse(effect, spec: spec)
        let points = stride(from: CGFloat(0), through: bounds.width, by: 1).map { px in
            NSPoint(x: px, y: y(response.db(at: EqResponse.freq(at: Double(px / max(bounds.width, 1))))))
        }
        curve(points, base: y(0), colour: isEnabled ? Self.line : Self.line.withAlphaComponent(0.6))
        for (freq, text) in [(100.0, "100"), (1000, "1k"), (10_000, "10k")] {
            caption(text, at: NSPoint(x: x(freq) + 4, y: 3))
        }
        for db in [-18.0, -12, -6, 6, 12, 18] {
            caption(db > 0 ? "+\(Int(db))" : "\u{2212}\(Int(-db))", at: NSPoint(x: 4, y: y(db) - 6))
        }
        // The ones that are on over the ones that are off.
        for filter in EqResponse.filters.sorted(by: { !ticked("\($0).on") && ticked("\($1).on") }) { draw(filter) }
    }

    private func draw(_ filter: String) {
        let on = ticked("\(filter).on")
        let at = place(of: filter)
        let circle = NSBezierPath(
            ovalIn: NSRect(
                x: at.x - Self.handle, y: at.y - Self.handle, width: Self.handle * 2, height: Self.handle * 2
            ).insetBy(dx: 0.5, dy: 0.5))
        let held = dragging?.filter == filter
        (on ? (held ? NSColor.white : Self.line) : NSColor(white: 0.24, alpha: 0.9)).setFill()
        circle.fill()
        (on ? NSColor(white: 0, alpha: 0.6) : NSColor(white: 1, alpha: 0.4)).setStroke()
        circle.lineWidth = 1
        circle.stroke()
        let text = loc("effect.eq.mark.\(filter)") as NSString
        let look: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 9, weight: .bold),
            .foregroundColor: on ? NSColor.black : NSColor(white: 1, alpha: 0.7),
        ]
        let size = text.size(withAttributes: look)
        text.draw(at: NSPoint(x: at.x - size.width / 2, y: at.y - size.height / 2), withAttributes: look)
    }
}

/// How loud a sound leaves the compressor (up) for how loud it comes (across), both from -60 to 0 dB.
final class CompressorGraph: EffectGraph {
    static let floor = -60.0
    func place(_ level: Double) -> CGFloat { CGFloat((level - Self.floor) / -Self.floor) }

    override func drawGraph() {
        for db in stride(from: -48.0, through: -12, by: 12) {
            let (x, y) = ((bounds.width * place(db)).rounded() + 0.5, (bounds.height * place(db)).rounded() + 0.5)
            rule(from: NSPoint(x: x, y: 0), to: NSPoint(x: x, y: bounds.height), Self.grid)
            rule(from: NSPoint(x: 0, y: y), to: NSPoint(x: bounds.width, y: y), Self.grid)
            caption("\u{2212}\(Int(-db))", at: NSPoint(x: x + 3, y: 3))
        }
        // In as it comes out, for comparison.
        let plain = NSBezierPath()
        plain.move(to: .zero)
        plain.line(to: NSPoint(x: bounds.width, y: bounds.height))
        plain.setLineDash([3, 3], count: 2, phase: 0)
        Self.strongGrid.setStroke()
        plain.stroke()
        let threshold = (bounds.width * place(number("threshold"))).rounded() + 0.5
        rule(
            from: NSPoint(x: threshold, y: 0), to: NSPoint(x: threshold, y: bounds.height),
            NSColor(white: 1, alpha: 0.45))
        let response = CompressorResponse(effect, spec: spec)
        curve(
            stride(from: CGFloat(0), through: bounds.width, by: 1).map { x in
                let level = Self.floor * (1 - Double(x / max(bounds.width, 1)))
                return NSPoint(x: x, y: bounds.height * place(response.out(for: level)))
            }, base: 0, colour: isEnabled ? Self.line : Self.line.withAlphaComponent(0.6))
    }
}

/// The delay's echoes after a short sound, each at its time and as loud as it returns: on one side of the
/// middle line then the other while they go from side to side.
final class DelayGraph: EffectGraph {
    /// The seconds drawn: enough for the first echoes at any time set, in whole steps so the graph's scale
    /// does not crawl while the time is dragged.
    var seconds: Double {
        let wanted = number("time") / 1000 * 6
        return [0.25, 0.5, 1, 2, 4, 8, 16].first { $0 >= wanted } ?? 16
    }

    /// Each echo: when (seconds) and how loud (0 to 1).
    var echoes: [(at: Double, level: Double)] {
        let time = number("time") / 1000
        guard time > 0 else { return [] }
        let feedback = number("feedback") / 100
        let wet = min(number("mix") / 50, 1)
        var out: [(Double, Double)] = []
        var level = wet
        var at = time
        while at <= seconds, level > 0.003, out.count < 400 {
            out.append((at, level))
            level *= feedback
            at += time
        }
        return out
    }

    override func drawGraph() {
        let across = seconds
        let room = bounds.insetBy(dx: 10, dy: 0)
        for n in 0...4 {
            let x = (room.minX + room.width * CGFloat(n) / 4).rounded() + 0.5
            rule(from: NSPoint(x: x, y: 0), to: NSPoint(x: x, y: bounds.height), Self.grid)
            let text = EffectText.number(across * Double(n) / 4, unit: "s") + " " + loc("effect.unit.s")
            if n < 4 { caption(text, at: NSPoint(x: x + 3, y: 3)) }
        }
        let middle = (bounds.height / 2).rounded() + 0.5
        rule(from: NSPoint(x: 0, y: middle), to: NSPoint(x: bounds.width, y: middle), Self.strongGrid)
        let most = bounds.height / 2 - 8
        func bar(_ at: Double, _ level: Double, up: Bool, down: Bool, _ colour: NSColor) {
            let x = room.minX + room.width * CGFloat(at / across)
            let height = most * CGFloat(level)
            colour.setFill()
            NSBezierPath(
                roundedRect: NSRect(
                    x: x - 1.5, y: middle - (down ? height : 0), width: 3,
                    height: (up ? height : 0) + (down ? height : 0)), xRadius: 1.5, yRadius: 1.5
            ).fill()
        }
        let dry = min(2 - number("mix") / 50, 1)
        bar(0, dry, up: true, down: true, NSColor(white: 1, alpha: 0.75))
        let sides = ticked("ping_pong")
        let colour = isEnabled ? Self.line : Self.line.withAlphaComponent(0.6)
        for (n, echo) in echoes.enumerated() {
            bar(echo.at, echo.level, up: !sides || n % 2 == 0, down: !sides || n % 2 == 1, colour)
        }
    }
}

/// How the reverb dies away after a short sound: nothing until its pre-delay, then 60 dB down over its decay.
final class ReverbGraph: EffectGraph {
    var seconds: Double {
        let wanted = number("pre_delay") / 1000 + number("decay")
        return [0.5, 1, 2, 4, 8, 16, 24].first { $0 >= wanted } ?? 24
    }

    override func drawGraph() {
        let across = seconds
        let room = bounds.insetBy(dx: 10, dy: 0)
        for n in 0...4 {
            let x = (room.minX + room.width * CGFloat(n) / 4).rounded() + 0.5
            rule(from: NSPoint(x: x, y: 0), to: NSPoint(x: x, y: bounds.height), Self.grid)
            let text = EffectText.number(across * Double(n) / 4, unit: "s") + " " + loc("effect.unit.s")
            if n < 4 { caption(text, at: NSPoint(x: x + 3, y: 3)) }
        }
        let start = number("pre_delay") / 1000
        let wet = min(number("mix") / 50, 1)
        let dry = min(2 - number("mix") / 50, 1)
        let most = bounds.height - 12
        let colour = isEnabled ? Self.line : Self.line.withAlphaComponent(0.6)
        let first = room.minX + room.width * CGFloat(start / across)
        curve(
            [NSPoint(x: first, y: 0)]
                + stride(from: first, through: room.maxX, by: 1).map { x in
                    let t = Double((x - first) / room.width) * across
                    // Drawn against dB, so the fall is a straight line down to where the decay ends.
                    let left = max(1 - t / max(number("decay"), 0.01), 0)
                    return NSPoint(x: x, y: most * CGFloat(left * (wet > 0 ? 0.25 + 0.75 * wet : 0)))
                }, base: 0, colour: colour)
        NSColor(white: 1, alpha: 0.75).setFill()
        NSBezierPath(
            roundedRect: NSRect(x: room.minX - 1.5, y: 0, width: 3, height: most * CGFloat(dry)), xRadius: 1.5,
            yRadius: 1.5
        ).fill()
    }
}
