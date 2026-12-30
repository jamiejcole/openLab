// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// One of a Fade cue's two curve graphs over its duration: a grid with the time along the top and
/// the curve in yellow, rising (a level fading up) or falling (a level fading down), as the engine
/// shapes it. A custom or straight-line shape shows its control points: a click on the graph adds
/// one and drags it, a drag moves one, Delete removes the chosen one (QLab 5 manual pp. 198-199).
/// With a `span` it is one side of a playlist's crossfade: the ends can be dragged in time too.
final class FadeCurveView: NSView {
    enum Phase {
        /// One step of a drag: `began` on the press, then `moved`, then `ended` on the release.
        case began, moved, ended
        /// A change in one go (a point removed).
        case once
    }

    let rising: Bool
    var shape = FadeCurveSpec.Shape() {
        didSet {
            guard shape != oldValue else { return }
            // The chosen point follows its time when the points are replaced from outside (an
            // undo, another client's edit), so Delete never removes whichever point now has its
            // old index. A press or drag here sets the points itself, with `dragging` set.
            if dragging == nil, let c = chosen, oldValue.points.indices.contains(c) {
                let t = oldValue.points[c].t
                chosen = shape.points.firstIndex { abs($0.t - t) < 1e-9 }
            }
            needsDisplay = true
        }
    }
    private static let columns = 10
    /// Seconds along the top; nil where the curve has no one length, and then no times are shown.
    var duration: Double? = 0 { didSet { if duration != oldValue { needsDisplay = true } } }
    /// Words for the curve's own height `v` at `t`. Set, they stand at the graph's foot while a point
    /// is chosen, with a dot on the curve above the point's time, in place of a drag's own readout.
    var readout: ((_ t: Double, _ v: Double) -> String)? { didSet { needsDisplay = true } }
    /// What a screen reader calls the graph, nil for a Fade cue's.
    var label: String?
    /// Points can be added, moved and removed (a custom or straight-line shape, not locked).
    var isEditable = false {
        didSet {
            if !isEditable { clearChosen() }
            needsDisplay = true
        }
    }
    /// The point last pressed, which Delete removes.
    private(set) var chosen: Int? { didSet { if chosen != oldValue { chosenChanged() } } }
    /// The point a drag moves.
    private var dragging: Int?
    /// The new points and how far the edit has got.
    var onEdit: (([FadeCurveSpec.Point], Phase) -> Void)?

    enum End { case start, end }
    /// The part of the graph's time the curve takes, its level held before and after; nil: all of it, and
    /// its ends cannot be moved.
    var span: ClosedRange<Double>? { didSet { if span != oldValue { needsDisplay = true } } }
    /// The end last pressed (with a `span`), in place of a point.
    private(set) var chosenEnd: End? { didSet { if chosenEnd != oldValue { chosenChanged() } } }
    private var draggingEnd = false
    var onSpan: ((ClosedRange<Double>, Phase) -> Void)?
    /// Another point or end is chosen, or none.
    var onChoose: (() -> Void)?
    /// The curve's colour, and whether the area under it is filled with it.
    var colour = NSColor.systemYellow
    var fillsUnder = false
    /// Off, only the curve is drawn, over the graph behind it.
    var hasGround = true { didSet { needsDisplay = true } }
    /// The curve is drawn dotted: a point of the other one in the picture is chosen.
    var isDotted = false { didSet { if isDotted != oldValue { needsDisplay = true } } }
    /// The room left around the graph, for the handles at its corners.
    var margin: CGFloat = 0
    private var plot: NSRect { bounds.insetBy(dx: margin, dy: margin) }

    /// How near (points) a press must be to a control point to take it.
    static let grab: CGFloat = 6

    init(rising: Bool) {
        self.rising = rising
        super.init(frame: .zero)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// The fraction of the way (0 bottom, 1 top) the drawn line is at `t`.
    func value(at t: Double) -> Double { FadeCurveSpec.drawn(shape, rising: rising, at: t) }

    /// Where the point `(t, v)` is drawn.
    func location(_ p: FadeCurveSpec.Point) -> NSPoint {
        let (from, to) = (span?.lowerBound ?? 0, span?.upperBound ?? 1)
        let at = plot
        return NSPoint(
            x: at.minX + at.width * CGFloat(from + (to - from) * p.t), y: at.minY + 1 + (at.height - 2) * CGFloat(p.v))
    }

    /// The point drawn at `location`, within the graph.
    func point(at location: NSPoint) -> FadeCurveSpec.Point {
        let (from, to) = (span?.lowerBound ?? 0, span?.upperBound ?? 1)
        let h = max(plot.height - 2, 1)
        return FadeCurveSpec.Point(
            t: min(max((graphTime(at: location) - from) / max(to - from, FadeCurveSpec.pointGap), 0), 1),
            v: min(max(Double((location.y - plot.minY - 1) / h), 0), 1))
    }

    /// How far across the graph `location` is, 0 to 1.
    private func graphTime(at location: NSPoint) -> Double {
        min(max(Double((location.x - plot.minX) / max(plot.width, 1)), 0), 1)
    }

    /// Where an end of the curve is drawn.
    func location(of end: End) -> NSPoint {
        let t = end == .start ? 0.0 : 1.0
        return location(FadeCurveSpec.Point(t: t, v: value(at: t)))
    }

    override var acceptsFirstResponder: Bool { isEditable }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        guard isEditable else { return super.mouseDown(with: event) }
        window?.makeFirstResponder(self)
        press(at: convert(event.locationInWindow, from: nil))
    }

    override func mouseDragged(with event: NSEvent) {
        guard dragging != nil || draggingEnd else { return }
        drag(to: convert(event.locationInWindow, from: nil))
    }

    override func mouseUp(with event: NSEvent) {
        release()
    }

    /// A press at `location`: takes the point there, else adds one there (a shape holds at most
    /// `FadeCurveSpec.maxPoints`), and starts a drag of it.
    func press(at location: NSPoint) {
        guard isEditable else { return }
        if let end = end(at: location) {
            (chosen, chosenEnd, draggingEnd) = (nil, end, true)
            if let span { onSpan?(span, .began) }
            return
        }
        guard span == nil || shape.kind.hasPoints else { return }
        chosenEnd = nil
        var points = shape.points
        let taken: Int
        if let near = points.indices.min(by: { distance(points[$0], location) < distance(points[$1], location) }),
            distance(points[near], location) <= Self.grab
        {
            taken = near
        } else {
            guard let added = FadeCurveSpec.adding(point(at: location), to: points) else { return }
            points = added.points
            taken = added.index
        }
        // A new point is in the curve before it is told as chosen: who hears of it asks where it is.
        dragging = taken
        shape.points = points
        chosen = taken
        onEdit?(points, .began)
    }

    /// The point being dragged goes to `location`, kept between its neighbours in time.
    func drag(to location: NSPoint) {
        if draggingEnd { return moveEnd(to: graphTime(at: location), .moved) }
        guard let i = dragging, let points = FadeCurveSpec.moving(i, to: point(at: location), in: shape.points)
        else { return }
        shape.points = points
        onEdit?(points, .moved)
    }

    func release() {
        if draggingEnd {
            draggingEnd = false
            if let span { onSpan?(span, .ended) }
            return
        }
        guard dragging != nil else { return }
        dragging = nil
        needsDisplay = true
        onEdit?(shape.points, .ended)
    }

    override func keyDown(with event: NSEvent) {
        let delete = event.charactersIgnoringModifiers.map { $0 == "\u{7F}" || $0 == "\u{F728}" } ?? false
        guard isEditable, delete, removeChosen() else { return super.keyDown(with: event) }
    }

    /// Removes the chosen point. Returns whether there was one.
    @discardableResult
    func removeChosen() -> Bool {
        guard isEditable, dragging == nil, let i = chosen, shape.points.indices.contains(i) else { return false }
        shape.points.remove(at: i)
        chosen = nil
        onEdit?(shape.points, .once)
        return true
    }

    func clearChosen() { (chosen, chosenEnd) = (nil, nil) }

    private func chosenChanged() {
        needsDisplay = true
        onChoose?()
    }

    /// The end of the curve a press at `location` takes: one with a `span`, no point of the curve nearer.
    private func end(at location: NSPoint) -> End? {
        guard span != nil else { return nil }
        func far(_ end: End) -> CGFloat {
            let at = self.location(of: end)
            return hypot(at.x - location.x, at.y - location.y)
        }
        let end: End = far(.start) <= far(.end) ? .start : .end
        let point = shape.kind.hasPoints ? shape.points.map { distance($0, location) }.min() : nil
        return far(end) <= Self.grab && far(end) <= point ?? .infinity ? end : nil
    }

    /// How far a press at `location` is from what it would take of this curve, a point or an end before the
    /// curve itself (where a point would be added); nil when it is near none of them.
    func reach(_ location: NSPoint) -> CGFloat? {
        guard isEditable else { return nil }
        let marks =
            [self.location(of: .start), self.location(of: .end)]
            + (shape.kind.hasPoints ? shape.points.map(self.location) : [])
        func far(_ at: NSPoint) -> CGFloat { hypot(at.x - location.x, at.y - location.y) }
        if let near = marks.map(far).min(), near <= Self.grab { return near }
        guard shape.kind.hasPoints else { return nil }
        let line = stride(from: -Self.grab, through: Self.grab, by: 1).map { dx -> CGFloat in
            let t = point(at: NSPoint(x: location.x + dx, y: location.y)).t
            return far(self.location(FadeCurveSpec.Point(t: t, v: value(at: t))))
        }.min()
        return line.flatMap { $0 <= Self.grab ? Self.grab + $0 : nil }
    }

    /// Where the chosen point or end is: `t` across the whole graph, and the height of a point (nil for an
    /// end, whose height is fixed).
    var chosenPlace: (t: Double, v: Double?)? {
        let (from, to) = (span?.lowerBound ?? 0, span?.upperBound ?? 1)
        if let chosenEnd { return (chosenEnd == .start ? from : to, nil) }
        guard let i = chosen, shape.points.indices.contains(i) else { return nil }
        return (from + (to - from) * shape.points[i].t, shape.points[i].v)
    }

    /// Moves the chosen point or end to `t` across the whole graph, and a point to the height `v`, kept
    /// where a drag would keep it.
    func moveChosen(t: Double? = nil, v: Double? = nil) {
        guard isEditable, dragging == nil, !draggingEnd else { return }
        if chosenEnd != nil {
            if let t { moveEnd(to: t, .once) }
            return
        }
        guard let i = chosen, shape.points.indices.contains(i) else { return }
        let (from, to) = (span?.lowerBound ?? 0, span?.upperBound ?? 1)
        var p = shape.points[i]
        if let t { p.t = (t - from) / max(to - from, FadeCurveSpec.pointGap) }
        if let v { p.v = v }
        guard let points = FadeCurveSpec.moving(i, to: p, in: shape.points) else { return }
        dragging = i  // the choice stays on the point
        shape.points = points
        dragging = nil
        onEdit?(points, .once)
    }

    private func moveEnd(to t: Double, _ phase: Phase) {
        guard let now = span, let chosenEnd else { return }
        let gap = FadeCurveSpec.pointGap
        let new =
            chosenEnd == .start
            ? min(max(t, 0), max(now.upperBound - gap, 0))...now.upperBound
            : now.lowerBound...max(min(t, 1), min(now.lowerBound + gap, 1))
        guard new != now else { return }
        span = new
        onSpan?(new, phase)
    }

    private func distance(_ p: FadeCurveSpec.Point, _ location: NSPoint) -> CGFloat {
        let at = self.location(p)
        return hypot(at.x - location.x, at.y - location.y)
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        if hasGround { drawGround() }
        if shape.kind == .custom { Self.drawGuide(shape, rising: rising, at: location) }
        var line = NSBezierPath()
        let steps = max(2, Int(bounds.width))
        for i in 0...steps {
            let t = Double(i) / Double(steps)
            let p = location(FadeCurveSpec.Point(t: t, v: value(at: t)))
            if i == 0 { line.move(to: p) } else { line.line(to: p) }
        }
        if span != nil {
            // The level stands before the curve starts and after it ends.
            let held = NSBezierPath()
            held.move(to: NSPoint(x: plot.minX, y: location(of: .start).y))
            held.line(to: location(of: .start))
            held.append(line)
            held.move(to: location(of: .end))
            held.line(to: NSPoint(x: plot.maxX, y: location(of: .end).y))
            if fillsUnder { fillUnder() }
            line = held
        }
        if isDotted { line.setLineDash([1.5, 3], count: 2, phase: 0) }
        colour.setStroke()
        line.lineWidth = 1.5
        line.stroke()
        if span != nil { drawEnds() }
        guard shape.kind.hasPoints else { return }
        Self.drawPoints(shape.points.map(location), chosen: chosen, colour: colour)
        if span != nil { return }  // the panel shows a point's place in its own fields
        if readout != nil {
            drawReadout()
        } else if let i = dragging, shape.points.indices.contains(i) {
            // While a point is dragged: where it is, as a share of the change and a time into the fade.
            let p = shape.points[i]
            let share = String(format: "%.1f", p.v * 100)
            let text =
                duration.map { String(format: loc("fade.curve.readout"), share, CueTime.running(p.t * $0)) }
                ?? "\(share)%"
            let label: [NSAttributedString.Key: Any] = [
                .font: NSFont.monospacedDigitSystemFont(ofSize: 10, weight: .semibold),
                .foregroundColor: NSColor.systemYellow,
            ]
            let size = text.size(withAttributes: label)
            let at = location(p)
            let x = min(max(at.x - size.width / 2, 2), bounds.width - size.width - 2)
            let y = at.y - 8 - size.height >= 2 ? at.y - 8 - size.height : at.y + 8
            text.draw(at: NSPoint(x: x, y: y), withAttributes: label)
        }
    }

    /// The dark ground with its grid and the times along the top.
    private func drawGround() {
        let plot = plot
        NSColor(white: 0.12, alpha: 1).setFill()
        plot.fill()
        let columns = Self.columns
        let rows = 4
        NSColor(white: 0, alpha: 1).setStroke()
        let grid = NSBezierPath()
        for c in 0...columns {
            let x = plot.minX + (plot.width * CGFloat(c) / CGFloat(columns)).rounded() + 0.5
            grid.move(to: NSPoint(x: x, y: plot.minY))
            grid.line(to: NSPoint(x: x, y: plot.maxY))
        }
        for r in 0...rows {
            let y = plot.minY + (plot.height * CGFloat(r) / CGFloat(rows)).rounded() + 0.5
            grid.move(to: NSPoint(x: plot.minX, y: y))
            grid.line(to: NSPoint(x: plot.maxX, y: y))
        }
        grid.lineWidth = 1
        grid.stroke()
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 9, weight: .regular),
            .foregroundColor: NSColor(white: 0.85, alpha: 1),
        ]
        for (c, text) in timeLabels.enumerated() where plot.width / CGFloat(columns) >= 28 {
            text.draw(
                at: NSPoint(x: plot.minX + plot.width * CGFloat(c) / CGFloat(columns) + 3, y: plot.maxY - 14),
                withAttributes: attrs)
        }
    }

    /// The area under the curve and the level held on either side of it, lightly in the curve's colour.
    private func fillUnder() {
        let plot = plot
        let area = NSBezierPath()
        area.move(to: NSPoint(x: plot.minX, y: plot.minY))
        area.line(to: NSPoint(x: plot.minX, y: location(of: .start).y))
        let points = max(2, Int(bounds.width))
        for i in 0...points {
            let t = Double(i) / Double(points)
            area.line(to: location(FadeCurveSpec.Point(t: t, v: value(at: t))))
        }
        area.line(to: NSPoint(x: plot.maxX, y: location(of: .end).y))
        area.line(to: NSPoint(x: plot.maxX, y: plot.minY))
        area.close()
        colour.withAlphaComponent(0.18).setFill()
        area.fill()
    }

    /// A ring at each end of the curve, filled while it is chosen.
    private func drawEnds() {
        for end in [End.start, .end] {
            let at = location(of: end)
            let ring = NSBezierPath(ovalIn: NSRect(x: at.x - 4, y: at.y - 4, width: 8, height: 8))
            (end == chosenEnd ? colour : NSColor(white: 0.12, alpha: 1)).setFill()
            ring.fill()
            colour.setStroke()
            ring.lineWidth = 2
            ring.stroke()
        }
    }

    /// The times drawn along the top, one a column.
    var timeLabels: [String] {
        guard let duration else { return [] }
        return (0..<Self.columns).map { String(format: "%.1f", duration * Double($0) / Double(Self.columns)) }
    }

    /// The words the graph's foot shows, nil with no point chosen.
    var readoutText: String? {
        guard let readout, let i = chosen, shape.points.indices.contains(i) else { return nil }
        let t = shape.points[i].t
        return readout(t, value(at: t))
    }

    private func drawReadout() {
        guard let text = readoutText, let i = chosen else { return }
        let t = shape.points[i].t
        let on = location(FadeCurveSpec.Point(t: t, v: value(at: t)))
        NSColor.systemYellow.setFill()
        NSBezierPath(ovalIn: NSRect(x: on.x - 3.5, y: on.y - 3.5, width: 7, height: 7)).fill()
        let words: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 10, weight: .semibold),
            .foregroundColor: NSColor.systemYellow,
        ]
        let size = text.size(withAttributes: words)
        let at = NSPoint(x: max(bounds.midX - size.width / 2, 2), y: 2)
        NSColor(white: 0, alpha: 0.75).setFill()
        NSRect(x: at.x - 2, y: at.y, width: size.width + 4, height: size.height).fill()
        text.draw(at: at, withAttributes: words)
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .image }
    override func accessibilityLabel() -> String? {
        label ?? loc(rising ? "fade.curve.rising" : "fade.curve.falling")
    }
    override func accessibilityValue() -> Any? { readoutText }

    /// A custom curve passes near its points, not through them: a dashed line joins the fixed ends
    /// and the points in order (each placed by `at`), so each point's pull on the curve shows. Also
    /// drawn over an Audio cue's waveform for its built-in fades.
    static func drawGuide(_ shape: FadeCurveSpec.Shape, rising: Bool, at: (FadeCurveSpec.Point) -> NSPoint) {
        guard !shape.points.isEmpty else { return }
        let ends = rising ? (0.0, 1.0) : (1.0, 0.0)
        let knots = [FadeCurveSpec.Point(t: 0, v: ends.0)] + shape.points + [FadeCurveSpec.Point(t: 1, v: ends.1)]
        let polygon = NSBezierPath()
        for (i, p) in knots.enumerated() {
            if i == 0 { polygon.move(to: at(p)) } else { polygon.line(to: at(p)) }
        }
        polygon.setLineDash([3, 3], count: 2, phase: 0)
        polygon.lineWidth = 1
        NSColor.systemIndigo.withAlphaComponent(0.8).setStroke()
        polygon.stroke()
    }

    /// The control points as dots of the curve's colour, the chosen one larger and ringed.
    static func drawPoints(_ points: [NSPoint], chosen: Int?, colour: NSColor = .systemYellow) {
        for (i, at) in points.enumerated() {
            let r: CGFloat = i == chosen ? 4.5 : 3.5
            let dot = NSBezierPath(ovalIn: NSRect(x: at.x - r, y: at.y - r, width: 2 * r, height: 2 * r))
            colour.setFill()
            dot.fill()
            if i == chosen {
                NSColor.white.setStroke()
                dot.lineWidth = 1
                dot.stroke()
            }
        }
    }
}

/// The Fade cue's Curve tab (CT-10, AUD-09; QLab 5 manual pp. 198-199), laid out as QLab's: a column
/// on the left with the shape, its strength (parametric only), the level scale (audio domain), the
/// duration, the reset of a hand-drawn shape and the stop flag; the curve drawn for a level going up
/// and for one going down on the right, with a lock between that mirrors an edit of either onto the
/// other.
@MainActor
final class FadeSettingsPanel: NSObject, NSTextFieldDelegate {
    enum Change: Equatable {
        case duration(Double)
        /// The whole curve; `gesture` names the drag it belongs to (nil for a one-off change).
        case curve(JSONValue, gesture: Int?)
        case stopTarget(Bool)
        case mode(String)
        /// The rate fade: the box (`on`) or the rate to fade to (`to`); nil keeps what the cue has.
        case rate(on: Bool?, to: Double?)
    }

    /// core's `FadeMode`, in the order of the menu.
    static let modes = ["absolute", "relative"]
    /// How the levels are read; the inspector puts it on the Levels tab, under the levels' buttons.
    let modePopup = NSPopUpButton()

    let view = NSStackView()
    /// The left column; the inspector adds the Preview button at its foot.
    let side = NSStackView()
    let durationField = NSTextField()
    /// The shape of both graphs.
    let curvePopup = NSPopUpButton()
    let intensityField = NSTextField()
    private let intensityRow: NSStackView
    let domainPopup = NSPopUpButton()
    let resetButton = NSButton(title: loc("fade.curve.reset"), target: nil, action: nil)
    let stopCheck = NSButton(checkboxWithTitle: loc("fade.stopTarget"), target: nil, action: nil)
    /// The same setting on the Levels tab, above the mode pop-up, as QLab shows it on every tab of
    /// a Fade but Basics and Triggers (manual p. 199). The inspector places it.
    let levelsStopCheck = NSButton(checkboxWithTitle: loc("fade.stopTarget"), target: nil, action: nil)
    /// And on the Audio FX and Video FX tabs, at the foot of their columns.
    let fxStopCheck = NSButton(checkboxWithTitle: loc("fade.stopTarget"), target: nil, action: nil)
    let videoFxStopCheck = NSButton(checkboxWithTitle: loc("fade.stopTarget"), target: nil, action: nil)
    let risingView = FadeCurveView(rising: true)
    let fallingView = FadeCurveView(rising: false)
    /// On: an edit of either graph's points is made to the other too, mirrored.
    let lockButton = NSButton()
    var onChange: ((Change) -> Void)?
    /// The duration or strength text was not one it can be.
    var onInvalid: ((String) -> Void)?
    /// A drag of a point ended: the model may be shown again.
    var onGestureEnd: (() -> Void)?
    /// A drag of a point begins or ends: its edits are the cue's it began on, whatever is selected meanwhile.
    var onHold: ((Bool) -> Void)?
    private var kind: JSONValue = .null
    /// The curve shown: the model's, or the one a drag in progress has made.
    private(set) var curve = FadeCurveSpec()
    /// The drag in progress, whose edits share an undo step; the model's curve is not shown meanwhile.
    private(set) var gesture: Int?
    private static var gestureSeq = 0
    var isLocked = false {
        didSet { applyLock() }
    }

    override init() {
        let intensityLabel = NSTextField(labelWithString: loc("fade.intensity"))
        intensityRow = NSStackView(views: [intensityLabel, intensityField])
        super.init()
        durationField.setAX("fade-duration")
        curvePopup.setAX("fade-curve", label: loc("fade.shape"))
        domainPopup.setAX("fade-audio-domain", label: loc("fade.domain"))
        intensityField.setAX("fade-curve-intensity", label: loc("fade.intensity"))
        resetButton.setAX("fade-curve-reset")
        lockButton.setAX("fade-curve-lock", label: loc("fade.curve.lock"))
        stopCheck.setAX("fade-stop-target")
        levelsStopCheck.setAX("fade-levels-stop-target")
        fxStopCheck.setAX("fade-fx-stop-target")
        videoFxStopCheck.setAX("fade-video-fx-stop-target")
        durationField.delegate = self
        intensityField.delegate = self
        durationField.widthAnchor.constraint(equalToConstant: 90).isActive = true
        intensityField.widthAnchor.constraint(equalToConstant: 90).isActive = true
        for key in FadeCurveSpec.Kind.allCases {
            curvePopup.menu?.addItem(
                NSMenuItem(title: loc("fade.shape.\(key.rawValue)"), action: nil, keyEquivalent: ""))
        }
        for key in FadeCurveSpec.Domain.allCases {
            domainPopup.menu?.addItem(
                NSMenuItem(title: loc("fade.domain.\(key.rawValue)"), action: nil, keyEquivalent: ""))
        }
        modePopup.setAX("fade-mode", label: loc("fade.mode"))
        for key in Self.modes {
            modePopup.menu?.addItem(NSMenuItem(title: loc("fade.mode.\(key)"), action: nil, keyEquivalent: ""))
        }
        modePopup.action = #selector(modeChanged)
        for p in [modePopup, curvePopup, domainPopup] {
            p.controlSize = .small
            p.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        for c in [
            curvePopup as NSControl, domainPopup, stopCheck, levelsStopCheck, fxStopCheck, videoFxStopCheck, modePopup,
            resetButton,
        ] {
            c.target = self
        }
        curvePopup.action = #selector(curveChanged)
        domainPopup.action = #selector(domainChanged)
        resetButton.action = #selector(resetClicked)
        stopCheck.action = #selector(stopChanged)
        levelsStopCheck.action = #selector(stopChanged)
        fxStopCheck.action = #selector(stopChanged)
        videoFxStopCheck.action = #selector(stopChanged)
        risingView.setAccessibilityIdentifier("fade-curve-rising")
        fallingView.setAccessibilityIdentifier("fade-curve-falling")
        for v in [risingView, fallingView] {
            v.onEdit = { [weak self, weak v] points, phase in
                guard let self, let v else { return }
                self.pointsEdited(points, phase, rising: v.rising)
            }
        }
        lockButton.setButtonType(.toggle)
        lockButton.isBordered = false
        lockButton.imagePosition = .imageOnly
        lockButton.image = NSImage(systemSymbolName: "lock.open", accessibilityDescription: loc("fade.curve.lock"))
        lockButton.alternateImage = NSImage(systemSymbolName: "lock", accessibilityDescription: loc("fade.curve.lock"))
        lockButton.contentTintColor = .secondaryLabelColor
        lockButton.state = .on
        lockButton.toolTip = loc("fade.curve.lock")
        resetButton.controlSize = .small
        resetButton.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        resetButton.bezelStyle = .rounded

        func label(_ key: String) -> NSTextField {
            let l = NSTextField(labelWithString: loc(key))
            l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            l.textColor = .secondaryLabelColor
            return l
        }
        intensityLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        intensityLabel.textColor = .secondaryLabelColor
        intensityRow.spacing = 6
        let domainRow = NSStackView(views: [label("fade.domain"), domainPopup])
        domainRow.spacing = 6
        let durationRow = NSStackView(views: [label("fade.duration"), durationField])
        durationRow.spacing = 6
        for c in [stopCheck, levelsStopCheck, fxStopCheck, videoFxStopCheck] {
            c.controlSize = .small
            c.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        for v in [curvePopup, intensityRow, domainRow, durationRow, spacer, resetButton, stopCheck] {
            side.addArrangedSubview(v)
        }
        side.orientation = .vertical
        side.distribution = .fill
        side.alignment = .leading
        side.spacing = 8  // the most rows a shape shows fit the least inspector
        side.widthAnchor.constraint(equalToConstant: LevelsPanel.sideWidth).isActive = true
        curvePopup.widthAnchor.constraint(equalTo: side.widthAnchor).isActive = true
        view.orientation = .horizontal
        view.alignment = .top
        view.spacing = 12
        view.distribution = .fill
        // The lock sits in a narrow gutter between the graphs, half way down.
        let gutter = NSView()
        lockButton.translatesAutoresizingMaskIntoConstraints = false
        gutter.addSubview(lockButton)
        NSLayoutConstraint.activate([
            gutter.widthAnchor.constraint(equalToConstant: 18),
            lockButton.centerXAnchor.constraint(equalTo: gutter.centerXAnchor),
            lockButton.centerYAnchor.constraint(equalTo: gutter.centerYAnchor),
        ])
        for v in [side, risingView, gutter, fallingView] as [NSView] {
            view.addArrangedSubview(v)
            v.heightAnchor.constraint(equalTo: view.heightAnchor).isActive = true
        }
        view.setCustomSpacing(4, after: risingView)
        view.setCustomSpacing(4, after: gutter)
        risingView.widthAnchor.constraint(equalTo: fallingView.widthAnchor).isActive = true
        risingView.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        risingView.heightAnchor.constraint(greaterThanOrEqualToConstant: 60).isActive = true
    }

    /// Whether an edit of one graph's points is made to the other too.
    var mirrors: Bool { lockButton.state == .on }

    /// Shows the Fade cue's `kind`. A duration or strength being typed keeps its text, and the curve a
    /// drag is making stays until the drag ends.
    func show(kind: JSONValue) {
        self.kind = kind
        if durationField.currentEditor() == nil {
            durationField.stringValue = CueTime.precise(kind["duration"]?.doubleValue ?? 0)
        }
        if gesture == nil { curve = FadeCurveSpec(json: kind["curve"]) }
        for v in [risingView, fallingView] { v.duration = kind["duration"]?.doubleValue ?? 0 }
        let stops: NSControl.StateValue = kind["stop_target_when_done"] == .bool(true) ? .on : .off
        stopCheck.state = stops
        levelsStopCheck.state = stops
        fxStopCheck.state = stops
        videoFxStopCheck.state = stops
        let mode = Self.modes.firstIndex(of: kind["mode"]?.stringValue ?? "") ?? 0
        modePopup.selectItem(at: mode)
        showCurve()
    }

    private func showCurve() {
        curvePopup.selectItem(at: FadeCurveSpec.Kind.allCases.firstIndex(of: curve.rising.kind) ?? 0)
        domainPopup.selectItem(at: FadeCurveSpec.Domain.allCases.firstIndex(of: curve.domain) ?? 0)
        if intensityField.currentEditor() == nil { intensityField.stringValue = Self.number(curve.rising.parameter) }
        intensityRow.isHidden = curve.rising.kind != .parametric
        resetButton.isHidden = !curve.rising.kind.hasPoints
        risingView.shape = curve.rising
        fallingView.shape = curve.falling
        applyLock()
    }

    static func number(_ x: Double) -> String {
        let f = NumberFormatter()
        f.minimumFractionDigits = 0
        f.maximumFractionDigits = 2
        f.minimumIntegerDigits = 1
        return f.string(from: NSNumber(value: x)) ?? "\(x)"
    }

    private func applyLock() {
        for c in [
            durationField, curvePopup, domainPopup, intensityField, resetButton, stopCheck, levelsStopCheck,
            fxStopCheck, videoFxStopCheck, modePopup, lockButton,
        ]
            as [NSControl]
        {
            c.isEnabled = !isLocked
        }
        risingView.isEditable = !isLocked && curve.rising.kind.hasPoints
        fallingView.isEditable = !isLocked && curve.falling.kind.hasPoints
    }

    /// Makes `change` to the curve shown and sends the whole curve.
    private func edit(gesture: Int? = nil, _ change: (inout FadeCurveSpec) -> Void) {
        guard !isLocked else { return }
        var c = curve
        change(&c)
        guard c != curve else { return }
        curve = c
        showCurve()
        onChange?(.curve(c.json, gesture: gesture))
    }

    private func pointsEdited(_ points: [FadeCurveSpec.Point], _ phase: FadeCurveView.Phase, rising: Bool) {
        if phase == .began {
            Self.gestureSeq += 1
            gesture = Self.gestureSeq
            onHold?(true)
        }
        let step = phase == .once ? nil : gesture
        edit(gesture: step) { c in
            if rising { c.rising.points = points } else { c.falling.points = points }
            if mirrors {
                if rising {
                    c.falling.points = FadeCurveSpec.mirrored(points)
                } else {
                    c.rising.points = FadeCurveSpec.mirrored(points)
                }
            }
        }
        if phase == .ended {
            gesture = nil
            // Before the end is told, which draws: the tab then shows the cue chosen now.
            onHold?(false)
            onGestureEnd?()
        }
    }

    /// Ends a drag whose release will not come here (another tab, Show Mode, the window closing).
    func endDrag() {
        risingView.release()
        fallingView.release()
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        control.endTyping(by: selector)
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        guard !isLocked else { return }
        if (obj.object as? NSTextField) === intensityField {
            return intensityTyped()
        }
        let shown = CueTime.precise(kind["duration"]?.doubleValue ?? 0)
        guard durationField.stringValue != shown else { return }
        guard let seconds = CueTime.parse(durationField.stringValue) else {
            durationField.stringValue = shown
            onInvalid?(loc("inspector.invalid.time"))
            return
        }
        onChange?(.duration(seconds))
        durationField.stringValue = CueTime.precise(seconds)  // what will be stored, until the model answers
    }

    private func intensityTyped() {
        let text = intensityField.stringValue.trimmingCharacters(in: .whitespaces)
        let shown = Self.number(curve.rising.parameter)
        guard text != shown else { return }
        let f = NumberFormatter()
        f.numberStyle = .decimal
        guard let value = f.number(from: text)?.doubleValue ?? Double(text),
            FadeCurveSpec.parameterRange.contains(value)
        else {
            intensityField.stringValue = shown
            onInvalid?(loc("inspector.invalid.intensity"))
            return
        }
        intensityField.stringValue = Self.number(value)
        edit { c in
            c.rising.parameter = value
            c.falling.parameter = value
        }
    }

    @objc private func curveChanged() {
        let all = FadeCurveSpec.Kind.allCases
        let i = curvePopup.indexOfSelectedItem
        guard !isLocked, all.indices.contains(i) else { return }
        edit { c in
            c.rising.kind = all[i]
            c.falling.kind = all[i]
        }
    }

    @objc private func domainChanged() {
        let all = FadeCurveSpec.Domain.allCases
        let i = domainPopup.indexOfSelectedItem
        guard !isLocked, all.indices.contains(i) else { return }
        edit { $0.domain = all[i] }
    }

    @objc private func resetClicked() {
        edit { c in
            c.rising.points = []
            c.falling.points = []
        }
    }

    @objc private func modeChanged(_ sender: NSPopUpButton) {
        let i = sender.indexOfSelectedItem
        guard !isLocked, Self.modes.indices.contains(i) else { return }
        onChange?(.mode(Self.modes[i]))
    }

    @objc private func stopChanged(_ sender: NSButton) {
        guard !isLocked else { return }
        onChange?(.stopTarget(sender.state == .on))
    }
}
