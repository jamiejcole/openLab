// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The maths of a Fade's path as the canvas draws and edits it, kept apart from the view so it can
/// be tested and so the drawing is the path the engine follows (core's `PathTrack`: straight pieces,
/// or a Catmull-Rom curve through the points in 16 steps a stretch).
enum PathShape {
    static let smoothSteps = 16

    /// The pieces the path is followed as: the points, or a curve through them when `smooth`.
    static func polyline(_ points: [CGPoint], smooth: Bool) -> [CGPoint] {
        guard smooth, points.count > 2, let first = points.first, let last = points.last else { return points }
        var out: [CGPoint] = []
        out.reserveCapacity(points.count * smoothSteps + 1)
        let before = [first] + points
        let after = Array(points.dropFirst(2)) + [last]
        for i in 0..<(points.count - 1) {
            let (p0, p1, p2, p3) = (before[i], points[i], points[i + 1], after[i])
            for s in 0..<smoothSteps {
                let t = Double(s) / Double(smoothSteps)
                let (t2, t3) = (t * t, t * t * t)
                func c(_ a: Double, _ b: Double, _ c: Double, _ d: Double) -> Double {
                    0.5 * (2 * b + (c - a) * t + (2 * a - 5 * b + 4 * c - d) * t2 + (3 * b - a - 3 * c + d) * t3)
                }
                out.append(CGPoint(x: c(p0.x, p1.x, p2.x, p3.x), y: c(p0.y, p1.y, p2.y, p3.y)))
            }
        }
        out.append(last)
        return out
    }

    /// The place `share` (0 to 1) of the way along `line` by length.
    static func position(_ line: [CGPoint], share: Double) -> CGPoint? {
        guard let first = line.first else { return nil }
        var total = 0.0
        for (a, b) in zip(line, line.dropFirst()) { total += hypot(b.x - a.x, b.y - a.y) }
        guard total > 0 else { return first }
        var want = total * min(max(share, 0), 1)
        for (a, b) in zip(line, line.dropFirst()) {
            let l = hypot(b.x - a.x, b.y - a.y)
            if want <= l, l > 0 {
                let f = want / l
                return CGPoint(x: a.x + (b.x - a.x) * f, y: a.y + (b.y - a.y) * f)
            }
            want -= l
        }
        return line.last
    }

    /// The nearest place on the path to `p` (in the path's own units scaled by `k` for the
    /// comparison), and the number of the point it goes in after (an insert there is `at + 1`).
    static func nearest(to p: CGPoint, points: [CGPoint], smooth: Bool) -> (place: CGPoint, after: Int)? {
        guard points.count >= 2 else { return nil }
        let line = polyline(points, smooth: smooth)
        let per = smooth && points.count > 2 ? smoothSteps : 1
        var best: (d: Double, place: CGPoint, after: Int)?
        for i in 0..<(line.count - 1) {
            let (a, b) = (line[i], line[i + 1])
            let (dx, dy) = (b.x - a.x, b.y - a.y)
            let l2 = dx * dx + dy * dy
            let f = l2 > 0 ? min(max(((p.x - a.x) * dx + (p.y - a.y) * dy) / l2, 0), 1) : 0
            let q = CGPoint(x: a.x + dx * f, y: a.y + dy * f)
            let d = hypot(p.x - q.x, p.y - q.y)
            if best == nil || d < best!.d { best = (d, q, min(i / per, points.count - 2)) }
        }
        return best.map { ($0.place, $0.after) }
    }

    /// A ring of 24 points drawn from `start`, the diameter running to `end`, closed back on the
    /// start (QLab 5: about 24 points, start and end the press point). `fromCentre`: `start` is the
    /// centre and the ring starts at `end`.
    static func circle(start: CGPoint, end: CGPoint, fromCentre: Bool = false) -> [CGPoint] {
        let centre = fromCentre ? start : CGPoint(x: (start.x + end.x) / 2, y: (start.y + end.y) / 2)
        let from = fromCentre ? end : start
        let (rx, ry) = (from.x - centre.x, from.y - centre.y)
        let n = 24
        return (0...n).map { k in
            let a = 2 * Double.pi * Double(k) / Double(n)
            return CGPoint(x: centre.x + rx * cos(a) - ry * sin(a), y: centre.y + rx * sin(a) + ry * cos(a))
        }
    }

    static func bounds(_ points: [CGPoint]) -> CGRect? {
        guard let f = points.first else { return nil }
        var (minX, maxX, minY, maxY) = (f.x, f.x, f.y, f.y)
        for p in points {
            minX = min(minX, p.x)
            maxX = max(maxX, p.x)
            minY = min(minY, p.y)
            maxY = max(maxY, p.y)
        }
        return CGRect(x: minX, y: minY, width: maxX - minX, height: maxY - minY)
    }

    enum Change {
        case flipVertical, flipHorizontal
        case turn(clockwise: Bool)
        case reverse
    }

    /// `points` with `change` made to those of `indices` (every one when empty), about their
    /// bounding box's centre; y is up, so a clockwise quarter turn takes (x, y) to (y, -x).
    static func apply(_ change: Change, to points: [CGPoint], indices: [Int]) -> [CGPoint] {
        let chosen = indices.isEmpty ? Array(points.indices) : indices.filter { points.indices.contains($0) }.sorted()
        guard let box = bounds(chosen.map { points[$0] }) else { return points }
        let (cx, cy) = (box.midX, box.midY)
        var out = points
        switch change {
        case .flipVertical:
            for i in chosen { out[i].y = 2 * cy - points[i].y }
        case .flipHorizontal:
            for i in chosen { out[i].x = 2 * cx - points[i].x }
        case .turn(let clockwise):
            for i in chosen {
                let (dx, dy) = (points[i].x - cx, points[i].y - cy)
                out[i] = clockwise ? CGPoint(x: cx + dy, y: cy - dx) : CGPoint(x: cx - dy, y: cy + dx)
            }
        case .reverse:
            for (slot, from) in zip(chosen, chosen.reversed()) { out[slot] = points[from] }
        }
        return out.map { CGPoint(x: ($0.x * 10).rounded() / 10, y: ($0.y * 10).rounded() / 10) }
    }
}

/// Which tool the canvas has.
enum PathTool: Int, CaseIterable {
    case select, draw, circle
}

/// The path's canvas (QLab 5 manual pp. 244-245; `inspector.fade.geometry` path captures): the
/// stage's box with its axes, the path with its points and direction marks, and the tools that edit
/// it. The picture itself is not drawn. The look is the same in light and dark. Every edit goes out
/// through `onPoints` as the whole list (a drag's moves with one coalesce key).
@MainActor
final class FadePathCanvas: NSView {
    static let black = NSColor(srgbRed: 0, green: 0, blue: 0, alpha: 1)
    static let boxFill = NSColor(srgbRed: 0.075, green: 0.125, blue: 0.275, alpha: 1)
    static let boxEdge = NSColor(srgbRed: 0.365, green: 0.455, blue: 0.78, alpha: 1)
    static let boxText = NSColor(srgbRed: 0.42, green: 0.5, blue: 0.86, alpha: 1)
    static let line = NSColor(srgbRed: 1, green: 0.93, blue: 0, alpha: 1)
    static let start = NSColor(srgbRed: 0.1, green: 0.95, blue: 0.1, alpha: 1)
    static let end = NSColor(srgbRed: 1, green: 0.1, blue: 0.05, alpha: 1)
    static let homeMark = NSColor(srgbRed: 0.72, green: 0.74, blue: 0.78, alpha: 1)
    static let insertMark = NSColor(srgbRed: 0.35, green: 0.95, blue: 1, alpha: 1)
    static let mergeLine = NSColor(srgbRed: 0.1, green: 0.85, blue: 0.1, alpha: 1)
    /// How far a press may be from a point and still take it, in points.
    static let hitRadius: CGFloat = 8
    static let zoomRange: ClosedRange<CGFloat> = 0.25...16

    nonisolated override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    private(set) var points: [CGPoint] = []
    private(set) var model = FadePathModel()
    /// The target's place on the path's two axes (nil: no target).
    var home: CGPoint? { didSet { needsDisplay = true } }
    private(set) var selection: [Int] = []
    var tool = PathTool.select {
        didSet {
            guard tool != oldValue else { return }
            endDrag()
            needsDisplay = true
            onTool?(tool)
        }
    }
    var zoom: CGFloat = 1 { didSet { needsDisplay = true } }
    var pan = CGPoint.zero { didSet { needsDisplay = true } }
    var isLocked = false {
        didSet {
            if isLocked { endDrag() }
            needsDisplay = true
        }
    }
    var onPoints: (([CGPoint], _ coalesce: String?) -> Void)?
    var onSelection: (() -> Void)?
    var onTool: ((PathTool) -> Void)?
    var onRefuse: ((String) -> Void)?
    var onHold: ((Bool) -> Void)?

    /// What a drag's undo step is named by. Each canvas counts its own drags, so two canvases need two names,
    /// or a drag on each would be one step.
    var dragKey = "fade-path"

    /// What stands on the canvas that a coordinate readout must not lie over.
    var keepClear: [NSView] = []
    /// Another cue's path is to be shown: the view opens on it once the canvas has a size.
    private var opening = false

    private enum Drag {
        case move(origin: [CGPoint], from: CGPoint, started: Bool)
        case box(from: CGPoint, base: [Int])
        case circle(from: CGPoint, fromCentre: Bool)
        case pan(from: CGPoint, pan: CGPoint)
    }
    private var drag: Drag?
    /// Counts drags, so each is its own undo step (one coalesce key a drag, not one for all).
    private var drags = 0
    private var boxRect: CGRect?
    private var ring: [CGPoint] = []
    private var pointer: CGPoint?
    private var optionDown = false

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAccessibilityRole(.group)
        // The canvas is black in either appearance, so what stands on it (help, the origin pop-up,
        // the point boxes) is drawn as on dark: in light the help button did not show.
        appearance = NSAppearance(named: .darkAqua)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        for a in trackingAreas { removeTrackingArea(a) }
        addTrackingArea(
            NSTrackingArea(
                rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self,
                userInfo: nil))
    }

    // MARK: State

    /// Shows the Fade's path; a drag in progress keeps the points it is moving.
    func show(_ model: FadePathModel) {
        self.model = model
        if !isDragging {
            points = model.points
            selection = selection.filter { points.indices.contains($0) }
        }
        openIfReady()
        needsDisplay = true
    }

    /// The view is made anew for the next path shown; until then, and while it is edited, it stays.
    func openView() { opening = true }

    override func layout() {
        super.layout()
        openIfReady()
    }

    /// The view as a path opens: the box fitted, and where the path runs outside what that shows, far
    /// enough out and across to hold the box and the whole path.
    private func openIfReady() {
        guard opening, bounds.width > Self.toolColumnWidth, bounds.height > Self.topStripHeight else { return }
        opening = false
        zoom = 1
        pan = .zero
        let line = PathShape.polyline(points, smooth: model.smooth)
        let room = drawingRoom
        guard !line.allSatisfy({ room.insetBy(dx: 6, dy: 6).contains(viewPoint($0)) }) else { return }
        let c = boxCentre
        var all = CGRect(x: c.x - model.width / 2, y: c.y - model.height / 2, width: model.width, height: model.height)
        for p in line { all = all.union(CGRect(origin: p, size: .zero)) }
        let fit = scale
        zoom = min(1, room.width * 0.8 / max(all.width, 1) / fit, room.height * 0.89 / max(all.height, 1) / fit)
        pan = CGPoint(x: (c.x - all.midX) * scale, y: (all.midY - c.y) * scale)
    }

    var isDragging: Bool { drag != nil }

    func select(_ indices: [Int]) {
        let next = Array(Set(indices.filter { points.indices.contains($0) })).sorted()
        guard next != selection else { return }
        selection = next
        needsDisplay = true
        onSelection?()
    }

    /// Sets every selected point's x and/or y (typed in the boxes at the foot).
    func moveSelected(x: Double? = nil, y: Double? = nil) {
        guard !isLocked, !selection.isEmpty else { return }
        var next = points
        for i in selection where next.indices.contains(i) {
            if let x { next[i].x = Self.tidy(x) }
            if let y { next[i].y = Self.tidy(y) }
        }
        commit(next, coalesce: nil)
    }

    func resetPoints() {
        guard !isLocked else { return }
        select([])
        commit([], coalesce: nil)
    }

    func apply(_ change: PathShape.Change) {
        guard !isLocked, !points.isEmpty else { return }
        commit(PathShape.apply(change, to: points, indices: selection), coalesce: nil)
    }

    /// A path opened further out than the least zoom steps back in from where it is.
    func zoomBy(_ factor: CGFloat) {
        zoom = (zoom * factor).clamped(to: min(Self.zoomRange.lowerBound, zoom)...Self.zoomRange.upperBound)
    }

    private func commit(_ next: [CGPoint], coalesce: String?) {
        points = next
        needsDisplay = true
        onPoints?(next, coalesce)
    }

    // MARK: Coordinates

    /// The box's centre in the path's own values: the origin is a corner or the middle of it.
    private var boxCentre: CGPoint {
        let (w, h) = (model.width / 2, model.height / 2)
        switch model.origin {
        case "top_left": return CGPoint(x: w, y: -h)
        case "top_right": return CGPoint(x: -w, y: -h)
        case "bottom_left": return CGPoint(x: w, y: h)
        case "bottom_right": return CGPoint(x: -w, y: h)
        default: return .zero
        }
    }

    /// Width at the left the tool strip stands in: the box is fitted to the room right of it.
    static let toolColumnWidth: CGFloat = 40

    /// Height at the top the origin pop-up stands in, above the box, so it never covers the box's
    /// corner label.
    static let topStripHeight: CGFloat = 24

    /// The room the box is fitted and centred in: the canvas right of its tool column and below the
    /// pop-up's strip.
    var drawingRoom: CGRect {
        var r = bounds
        r.origin.x += min(Self.toolColumnWidth, r.width)
        r.size.width = max(r.width - Self.toolColumnWidth, 1)
        let strip = min(Self.topStripHeight, r.height * 0.5)
        r.origin.y += strip
        r.size.height = max(r.height - strip, 1)
        return r
    }

    /// Where a label of `size` goes beside `anchor` (`dx`, `dy` away): flipped to the other side of the
    /// anchor when it would cross the canvas's right edge, then kept inside the canvas.
    static func labelOrigin(anchor: CGPoint, size: CGSize, in bounds: CGRect, dx: CGFloat, dy: CGFloat) -> CGPoint {
        var x = anchor.x + dx
        if x + size.width > bounds.maxX - 2 { x = anchor.x - dx - size.width }
        x = min(max(x, bounds.minX + 2), max(bounds.maxX - size.width - 2, bounds.minX + 2))
        let y = min(max(anchor.y + dy, bounds.minY + 1), max(bounds.maxY - size.height - 1, bounds.minY + 1))
        return CGPoint(x: x, y: y)
    }

    /// The readout drawn beside a point: the label text and its frame.
    func readout(_ p: CGPoint, at anchor: CGPoint, dx: CGFloat, dy: CGFloat) -> (NSAttributedString, CGRect) {
        let t = Self.text(Self.coordinates(p), size: 10, colour: Self.line, bold: true)
        let size = t.size()
        var frame = CGRect(
            origin: Self.labelOrigin(anchor: anchor, size: size, in: bounds, dx: dx, dy: dy), size: size)
        for v in keepClear where !v.isHiddenOrHasHiddenAncestor {
            let taken = convert(v.bounds, from: v).insetBy(dx: -2, dy: -2)
            if frame.intersects(taken) { frame.origin.y = max(taken.minY - size.height, bounds.minY + 1) }
        }
        return (t, frame)
    }

    /// Points per path unit: the box fits the canvas with some room, then the zoom.
    var scale: CGFloat {
        let room = drawingRoom
        let fit = min(room.height * 0.89 / max(model.height, 1), room.width * 0.8 / max(model.width, 1))
        return max(fit * zoom, 1e-6)
    }

    func viewPoint(_ p: CGPoint) -> CGPoint {
        let (s, c) = (scale, boxCentre)
        return CGPoint(
            x: drawingRoom.midX + pan.x + (p.x - c.x) * s, y: drawingRoom.midY + pan.y - (p.y - c.y) * s)
    }

    func value(at v: CGPoint) -> CGPoint {
        let (s, c) = (scale, boxCentre)
        let room = drawingRoom
        let p = CGPoint(x: c.x + (v.x - room.midX - pan.x) / s, y: c.y - (v.y - room.midY - pan.y) / s)
        return CGPoint(x: Self.tidy(p.x), y: Self.tidy(p.y))
    }

    /// One decimal, within the range a point may have.
    static func tidy(_ v: Double) -> Double {
        let limit = FadePathModel.maxValue
        return min(max((v * 10).rounded() / 10, -limit), limit)
    }

    private func hit(_ v: CGPoint) -> Int? {
        var best: (Int, CGFloat)?
        for (i, p) in points.enumerated() {
            let q = viewPoint(p)
            let d = hypot(q.x - v.x, q.y - v.y)
            if d <= Self.hitRadius, best == nil || d <= best!.1 { best = (i, d) }
        }
        return best?.0
    }

    private func at(_ event: NSEvent) -> CGPoint { convert(event.locationInWindow, from: nil) }

    // MARK: Mouse

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        guard !isLocked else { return }
        endDrag()
        let v = at(event)
        pointer = v
        switch tool {
        case .select:
            let extend = event.modifierFlags.contains(.shift) || event.modifierFlags.contains(.command)
            if let i = hit(v) {
                if extend {
                    select(selection.contains(i) ? selection.filter { $0 != i } : selection + [i])
                    return
                }
                if !selection.contains(i) { select([i]) }
                drag = .move(origin: points, from: v, started: false)
            } else {
                let base = extend ? selection : []
                if !extend { select([]) }
                drag = .box(from: v, base: base)
            }
        case .draw:
            if event.clickCount >= 2 {
                // The first click of the pair added the final point.
                tool = .select
                return
            }
            if points.count >= FadePathModel.maxPoints {
                onRefuse?(loc("inspector.fadePath.tooMany"))
                return
            }
            if event.modifierFlags.contains(.option),
                let near = PathShape.nearest(to: value(at: v), points: points, smooth: model.smooth)
            {
                var next = points
                let place = CGPoint(x: Self.tidy(near.place.x), y: Self.tidy(near.place.y))
                next.insert(place, at: near.after + 1)
                commit(next, coalesce: nil)
                select([near.after + 1])
            } else {
                commit(points + [value(at: v)], coalesce: nil)
                select([points.count - 1])
            }
        case .circle:
            drag = .circle(from: v, fromCentre: event.modifierFlags.contains(.option))
            ring = []
        }
    }

    override func mouseDragged(with event: NSEvent) {
        guard !isLocked, let drag else { return }
        let v = at(event)
        pointer = v
        switch drag {
        case .move(let origin, let from, _):
            if case .move(_, _, false) = drag { onHold?(true) }
            self.drag = .move(origin: origin, from: from, started: true)
            var (dx, dy) = ((v.x - from.x) / scale, -(v.y - from.y) / scale)
            if event.modifierFlags.contains(.shift) {
                if abs(dx) >= abs(dy) { dy = 0 } else { dx = 0 }
            }
            var next = origin
            for i in selection where next.indices.contains(i) {
                next[i] = CGPoint(x: Self.tidy(origin[i].x + dx), y: Self.tidy(origin[i].y + dy))
            }
            commit(next, coalesce: "\(dragKey):drag:\(InspectorViewController.launchToken):\(drags)")
        case .box(let from, let base):
            let r = CGRect(
                x: min(from.x, v.x), y: min(from.y, v.y), width: abs(v.x - from.x), height: abs(v.y - from.y))
            boxRect = r
            let inside = points.indices.filter { r.contains(viewPoint(points[$0])) }
            select(base + inside)
            needsDisplay = true
        case .circle(let from, let fromCentre):
            ring = PathShape.circle(start: value(at: from), end: value(at: v), fromCentre: fromCentre)
            needsDisplay = true
        case .pan(let from, let was):
            pan = CGPoint(x: was.x + v.x - from.x, y: was.y + v.y - from.y)
        }
    }

    override func mouseUp(with event: NSEvent) {
        guard let drag else { return }
        let v = at(event)
        self.drag = nil
        boxRect = nil
        let made = ring
        ring = []
        switch drag {
        case .move(_, _, let started):
            drags += 1
            if started { onHold?(false) }
        case .circle(let from, _):
            if hypot(v.x - from.x, v.y - from.y) >= 3, !isLocked {
                select([])
                commit(made.map { CGPoint(x: Self.tidy($0.x), y: Self.tidy($0.y)) }, coalesce: nil)
            }
        default: break
        }
        needsDisplay = true
    }

    override func otherMouseDown(with event: NSEvent) {
        drag = .pan(from: at(event), pan: pan)
    }

    override func otherMouseDragged(with event: NSEvent) { mouseDragged(with: event) }
    override func otherMouseUp(with event: NSEvent) { drag = nil }

    /// A press whose release never came (Show Mode, the tab going): the drag ends where it is.
    func endDrag() {
        guard let d = drag else { return }
        drag = nil
        boxRect = nil
        ring = []
        drags += 1
        if case .move(_, _, true) = d { onHold?(false) }
        needsDisplay = true
    }

    override func mouseMoved(with event: NSEvent) {
        pointer = at(event)
        optionDown = event.modifierFlags.contains(.option)
        needsDisplay = true
    }

    override func mouseExited(with event: NSEvent) {
        pointer = nil
        needsDisplay = true
    }

    override func flagsChanged(with event: NSEvent) {
        optionDown = event.modifierFlags.contains(.option)
        needsDisplay = true
        super.flagsChanged(with: event)
    }

    /// Pinch: spreading the fingers zooms in (QLab 5 manual p. 369).
    override func magnify(with event: NSEvent) {
        let m = event.magnification
        guard m.isFinite, m > -0.9 else { return }
        zoomBy(1 + m)
    }

    /// Scroll pans; Option-scroll zooms.
    override func scrollWheel(with event: NSEvent) {
        if event.modifierFlags.contains(.option) {
            zoomBy(CGFloat(exp(Double(event.scrollingDeltaY) * 0.02)))
        } else {
            pan = CGPoint(x: pan.x + event.scrollingDeltaX, y: pan.y + event.scrollingDeltaY)
        }
    }

    // MARK: Keys

    override func selectAll(_ sender: Any?) {
        guard !isLocked else { return }
        select(Array(points.indices))
    }

    override func keyDown(with event: NSEvent) {
        guard !isLocked else { return super.keyDown(with: event) }
        let step: Double = event.modifierFlags.contains(.shift) ? 10 : 1
        switch event.keyCode {
        case 51, 117:  // delete, forward delete
            guard !selection.isEmpty else { return }
            let gone = Set(selection)
            let next = points.enumerated().filter { !gone.contains($0.offset) }.map(\.element)
            select([])
            commit(next, coalesce: nil)
        case 53:  // escape
            if selection.isEmpty { super.keyDown(with: event) } else { select([]) }
        case 123, 124:  // left, right: the previous or next point; Option nudges
            if event.modifierFlags.contains(.option) {
                nudge(dx: event.keyCode == 123 ? -step : step, dy: 0)
            } else if !points.isEmpty {
                let at = (selection.last ?? (event.keyCode == 124 ? -1 : points.count))
                let next = min(max(at + (event.keyCode == 124 ? 1 : -1), 0), points.count - 1)
                select([next])
            }
        case 125, 126:  // down, up
            nudge(dx: 0, dy: event.keyCode == 126 ? step : -step)
        default: super.keyDown(with: event)
        }
    }

    private func nudge(dx: Double, dy: Double) {
        guard !selection.isEmpty else { return }
        var next = points
        for i in selection { next[i] = CGPoint(x: Self.tidy(next[i].x + dx), y: Self.tidy(next[i].y + dy)) }
        commit(next, coalesce: nil)
    }

    // MARK: Drawing

    private static func text(_ s: String, size: CGFloat, colour: NSColor, bold: Bool = false) -> NSAttributedString {
        NSAttributedString(
            string: s,
            attributes: [
                .font: NSFont.monospacedDigitSystemFont(ofSize: size, weight: bold ? .semibold : .regular),
                .foregroundColor: colour,
            ])
    }

    static func coordinates(_ p: CGPoint) -> String { String(format: "(%.1f, %.1f)", p.x, p.y) }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        Self.black.setFill()
        bounds.fill()
        openIfReady()
        drawBox()
        drawPath()
        drawMarks()
        drawOverlays()
    }

    private func drawBox() {
        let (w, h) = (model.width, model.height)
        let c = boxCentre
        let (a, b) = (
            viewPoint(CGPoint(x: c.x - w / 2, y: c.y + h / 2)), viewPoint(CGPoint(x: c.x + w / 2, y: c.y - h / 2))
        )
        let box = CGRect(x: a.x, y: a.y, width: b.x - a.x, height: b.y - a.y)
        Self.boxFill.setFill()
        box.fill()
        Self.boxEdge.setStroke()
        let edge = NSBezierPath(rect: box)
        edge.lineWidth = 1.5
        edge.stroke()
        let corner = { (p: CGPoint) in Self.text(Self.coordinates(p), size: 9, colour: Self.boxText) }
        let top = corner(CGPoint(x: c.x + w / 2, y: c.y + h / 2))
        top.draw(at: CGPoint(x: box.maxX - top.size().width - 4, y: box.minY + 3))
        let bottom = corner(CGPoint(x: c.x - w / 2, y: c.y - h / 2))
        bottom.draw(at: CGPoint(x: box.minX + 4, y: box.maxY - bottom.size().height - 3))
        // The axes through the origin run a little past the box.
        let o = viewPoint(.zero)
        NSColor.white.setStroke()
        let axes = NSBezierPath()
        axes.lineWidth = 1.5
        axes.move(to: CGPoint(x: box.minX - 14, y: o.y))
        axes.line(to: CGPoint(x: box.maxX + 14, y: o.y))
        axes.move(to: CGPoint(x: o.x, y: box.minY - 14))
        axes.line(to: CGPoint(x: o.x, y: box.maxY + 14))
        axes.stroke()
    }

    private func drawPath() {
        guard points.count >= 2 else { return }
        let line = PathShape.polyline(points, smooth: model.smooth).map(viewPoint)
        Self.line.setStroke()
        let path = NSBezierPath()
        path.lineWidth = 1.5
        path.lineJoinStyle = .round
        path.move(to: line[0])
        for p in line.dropFirst() { path.line(to: p) }
        path.stroke()
        chevrons(line)
    }

    /// Small arrows along the path that show its direction.
    private func chevrons(_ line: [CGPoint]) {
        Self.line.withAlphaComponent(0.75).setStroke()
        let arrow = NSBezierPath()
        arrow.lineWidth = 1.2
        for (a, b, f) in Self.chevronPlaces(line, smooth: model.smooth && points.count > 2, in: bounds) {
            let (dx, dy) = (b.x - a.x, b.y - a.y)
            let l = hypot(dx, dy)
            guard l > 0 else { continue }
            let (ux, uy) = (dx / l, dy / l)
            let c = CGPoint(x: a.x + dx * f, y: a.y + dy * f)
            let (px, py) = (-uy, ux)
            arrow.move(to: CGPoint(x: c.x - ux * 4 + px * 3.5, y: c.y - uy * 4 + py * 3.5))
            arrow.line(to: CGPoint(x: c.x + ux * 1, y: c.y + uy * 1))
            arrow.line(to: CGPoint(x: c.x - ux * 4 - px * 3.5, y: c.y - uy * 4 - py * 3.5))
        }
        arrow.stroke()
    }

    /// Most arrows drawn in one redraw: a path zoomed far in past its limits stays cheap to draw.
    static let maxChevrons = 400

    /// Where the direction arrows go along `line` (view points): each `(a, b, f)` a share `f` of the
    /// way along the piece from `a` to `b`. Straight: a few to each piece, by its length; smooth:
    /// one every 70 points along the whole line. Only the parts of pieces inside `rect` (with a
    /// margin) are walked, and at most `maxChevrons`, so a piece millions of points long costs no
    /// more than one on screen.
    static func chevronPlaces(_ line: [CGPoint], smooth: Bool, in rect: CGRect) -> [(CGPoint, CGPoint, CGFloat)] {
        let room = rect.insetBy(dx: -10, dy: -10)
        var places: [(CGPoint, CGPoint, CGFloat)] = []
        var carried: CGFloat = 35
        for (a, b) in zip(line, line.dropFirst()) {
            guard places.count < maxChevrons else { break }
            let l = hypot(b.x - a.x, b.y - a.y)
            guard l.isFinite, l > 0 else { continue }
            let seen = visibleShare(a, b, in: room)
            if smooth {
                var at = carried
                if let (t0, t1) = seen {
                    // Straight to the first arrow in view, keeping the spacing.
                    if at < t0 * l { at += ((t0 * l - at) / 70).rounded(.up) * 70 }
                    while at <= min(l, t1 * l), places.count < maxChevrons {
                        places.append((a, b, at / l))
                        at += 70
                    }
                }
                carried = 70 - (l - carried).truncatingRemainder(dividingBy: 70)
                if carried > 70 { carried -= 70 }
            } else {
                guard l >= 16, let (t0, t1) = seen else { continue }
                let n = max(1, (l / 80).rounded())
                // Arrow k sits at (k + 0.5) / n.
                var k = max(0, (t0 * n - 0.5).rounded(.up))
                let last = min(n - 1, (t1 * n - 0.5).rounded(.down))
                while k <= last, places.count < maxChevrons {
                    places.append((a, b, (k + 0.5) / n))
                    k += 1
                }
            }
        }
        return places
    }

    /// The share of the way from `a` to `b` that lies inside `rect` (Liang-Barsky), or nil.
    static func visibleShare(_ a: CGPoint, _ b: CGPoint, in rect: CGRect) -> (CGFloat, CGFloat)? {
        var (t0, t1): (CGFloat, CGFloat) = (0, 1)
        let (dx, dy) = (b.x - a.x, b.y - a.y)
        for (p, q) in [
            (-dx, a.x - rect.minX), (dx, rect.maxX - a.x), (-dy, a.y - rect.minY), (dy, rect.maxY - a.y),
        ] {
            if p == 0 {
                if q < 0 { return nil }
            } else {
                let r = q / p
                if p < 0 { t0 = max(t0, r) } else { t1 = min(t1, r) }
            }
        }
        return t0 <= t1 ? (t0, t1) : nil
    }

    private func drawMarks() {
        // Home: where the target is now; the dashed line shows where merge brings it onto the path.
        if let home {
            let h = viewPoint(home)
            if model.merge > 0, points.count >= 2,
                let join = PathShape.position(PathShape.polyline(points, smooth: model.smooth), share: model.merge)
            {
                let j = viewPoint(join)
                Self.mergeLine.setStroke()
                let dash = NSBezierPath()
                dash.lineWidth = 1.2
                dash.setLineDash([5, 3], count: 2, phase: 0)
                dash.move(to: h)
                dash.line(to: j)
                dash.stroke()
            }
            Self.homeMark.setStroke()
            let ring = NSBezierPath(ovalIn: CGRect(x: h.x - 5, y: h.y - 5, width: 10, height: 10))
            ring.lineWidth = 1.2
            for (dx, dy) in [(0.0, 1.0), (0, -1), (1, 0), (-1, 0)] {
                ring.move(to: CGPoint(x: h.x + dx * 5, y: h.y + dy * 5))
                ring.line(to: CGPoint(x: h.x + dx * 8, y: h.y + dy * 8))
            }
            ring.stroke()
        }
        for (i, p) in points.enumerated() {
            let v = viewPoint(p)
            let selected = selection.contains(i)
            if i == points.count - 1, points.count > 1 {
                mark(square: v, selected: selected)
            } else if i == 0 {
                mark(triangle: v, selected: selected)
            } else {
                let r = CGRect(x: v.x - 4.5, y: v.y - 4.5, width: 9, height: 9)
                let o = NSBezierPath(ovalIn: r)
                o.lineWidth = 1.4
                if selected {
                    Self.line.setFill()
                    o.fill()
                }
                Self.line.setStroke()
                o.stroke()
            }
        }
        // A start with an end on top of it (a circle) shows the square over the triangle.
        if points.count == 1, let v = points.first.map(viewPoint) { mark(triangle: v, selected: selection.contains(0)) }
    }

    private func mark(triangle v: CGPoint, selected: Bool) {
        let t = NSBezierPath()
        t.move(to: CGPoint(x: v.x - 5, y: v.y - 4))
        t.line(to: CGPoint(x: v.x + 5, y: v.y - 4))
        t.line(to: CGPoint(x: v.x, y: v.y + 5))
        t.close()
        t.lineWidth = 1.4
        if selected {
            Self.start.setFill()
            t.fill()
        }
        Self.start.setStroke()
        t.stroke()
    }

    private func mark(square v: CGPoint, selected: Bool) {
        let r = NSBezierPath(rect: CGRect(x: v.x - 4.5, y: v.y - 4.5, width: 9, height: 9))
        r.lineWidth = 1.4
        if selected {
            Self.end.setFill()
            r.fill()
        }
        Self.end.setStroke()
        r.stroke()
    }

    private func drawOverlays() {
        if let box = boxRect {
            NSColor.white.withAlphaComponent(0.8).setStroke()
            let p = NSBezierPath(rect: box)
            p.setLineDash([4, 3], count: 2, phase: 0)
            p.lineWidth = 1
            p.stroke()
        }
        if ring.count > 1 {
            Self.line.withAlphaComponent(0.7).setStroke()
            let p = NSBezierPath()
            p.move(to: viewPoint(ring[0]))
            for q in ring.dropFirst() { p.line(to: viewPoint(q)) }
            p.setLineDash([3, 3], count: 2, phase: 0)
            p.stroke()
        }
        // Several selected: their bounding box with corner handles.
        if selection.count > 1, let b = PathShape.bounds(selection.map { points[$0] }) {
            let (a, c) = (viewPoint(CGPoint(x: b.minX, y: b.maxY)), viewPoint(CGPoint(x: b.maxX, y: b.minY)))
            let r = CGRect(x: a.x, y: a.y, width: c.x - a.x, height: c.y - a.y).insetBy(dx: -8, dy: -8)
            NSColor(srgbRed: 0.75, green: 0.72, blue: 0.4, alpha: 0.9).setStroke()
            let p = NSBezierPath(rect: r)
            p.setLineDash([4, 3], count: 2, phase: 0)
            p.lineWidth = 1
            p.stroke()
            for corner in [
                CGPoint(x: r.minX, y: r.minY), CGPoint(x: r.maxX, y: r.minY), CGPoint(x: r.minX, y: r.maxY),
                CGPoint(x: r.maxX, y: r.maxY),
            ] {
                NSBezierPath(rect: CGRect(x: corner.x - 3, y: corner.y - 3, width: 6, height: 6)).fill()
            }
        }
        if selection.count == 1, let i = selection.first, points.indices.contains(i) {
            let v = viewPoint(points[i])
            let (t, f) = readout(points[i], at: v, dx: 12, dy: -6)
            t.draw(at: f.origin)
        }
        // The pointer's own readout gives way to a lone selected point's, which says the same.
        let near =
            selection.count == 1
            && selection.first.map {
                points.indices.contains($0)
                    && hypot(
                        viewPoint(points[$0]).x - (pointer?.x ?? -1e9), viewPoint(points[$0]).y - (pointer?.y ?? -1e9))
                        < 80
            } == true
        if let pointer, !isLocked, !near, NSMouseInRect(pointer, bounds, true) {
            if tool == .draw, optionDown,
                let near = PathShape.nearest(to: value(at: pointer), points: points, smooth: model.smooth)
            {
                let v = viewPoint(near.place)
                Self.insertMark.setStroke()
                let cross = NSBezierPath()
                cross.move(to: CGPoint(x: v.x - 6, y: v.y))
                cross.line(to: CGPoint(x: v.x + 6, y: v.y))
                cross.move(to: CGPoint(x: v.x, y: v.y - 6))
                cross.line(to: CGPoint(x: v.x, y: v.y + 6))
                cross.stroke()
            }
            let (t, f) = readout(value(at: pointer), at: pointer, dx: 14, dy: -18)
            t.draw(at: f.origin)
        }
    }
}
