// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// One region as the Warping tab's canvas draws it.
struct WarpCanvasRegion: Equatable {
    var letter: String
    var colour: NSColor
    var warp: RegionWarp
}

/// The stage editor's Warping canvas (VID-08; QLab 5 manual p. 231): the output route of the
/// selected region as a grey rectangle with a thin violet border, its warping guidelines dashed
/// over it, and every region of the stage sent to that route drawn warped in its colour, its mesh
/// lines in a darker shade; the selected region has a yellow outline, its centre marked and its
/// control points drawn (a circle, or a diamond when linked; Bézier handles smaller, joined to
/// their node; the selected point filled). A region sent to no route shows a line saying so and
/// takes no edit.
///
/// A drag on a point warps the region by it (Option: moves the whole region by it); inside the
/// region it moves the whole region; on an edge it moves the edge, just inside an edge only across
/// it. Points snap to the route's edges and the guidelines unless Command is held; Shift makes the
/// move a tenth as large. W, A, S and D pick the point above, left, below or right; the arrows
/// move the selected point a pixel (Shift: ten).
@MainActor
final class WarpCanvasView: NSView {
    /// The route's raster in pixels.
    var routeSize = NSSize(width: 1920, height: 1080) { didSet { needsDisplay = true } }
    var kind = WarpKind.perspective { didSet { needsDisplay = true } }
    var regions: [WarpCanvasRegion] = [] { didSet { needsDisplay = true } }
    /// Which of `regions` is the selected region.
    var selected: Int? { didSet { needsDisplay = true } }
    /// The selected control point of the selected region.
    var selectedPoint: Int? { didSet { needsDisplay = true } }
    /// The guidelines: cells across and down.
    var guides = (columns: 4, rows: 4) { didSet { needsDisplay = true } }
    /// Shown instead of the route (the selected region has none); nothing can be edited.
    var message: String? { didSet { needsDisplay = true } }
    /// A region was clicked (its index in `regions`).
    var onSelect: ((Int) -> Void)?
    /// A point was picked (nil: none).
    var onSelectPoint: ((Int?) -> Void)?
    /// A region's warp changed by a drag (`final`: the mouse went up); the point moved, if the
    /// drag was of one point, for its linked partners.
    var onWarpChanged: ((Int, RegionWarp, _ moved: (from: CGPoint, to: CGPoint)?, _ final: Bool) -> Void)?
    /// An arrow key: route pixels across and down.
    var onNudge: ((Int, Int) -> Void)?

    static let margin: CGFloat = 16
    /// How close a pointer must be to a point or an edge to take it, in points.
    static let grab: CGFloat = 6
    /// How far inside an edge a drag still moves that edge (across it only), in points.
    static let insideGrab: CGFloat = 14
    /// How close a dragged point must come to an edge or a guideline to snap to it, in points.
    static let snapDistance: CGFloat = 8

    private enum Gesture {
        case point(region: Int, index: Int, start: RegionWarp, from: NSPoint)
        case whole(region: Int, start: RegionWarp, from: NSPoint, by: Int?)
        case side(region: Int, start: RegionWarp, side: RegionWarp.Side, axisOnly: Bool, from: NSPoint)
    }
    private var gesture: Gesture?
    /// The region being dragged, if one is.
    var draggedIndex: Int? {
        switch gesture {
        case .point(let r, _, _, _), .whole(let r, _, _, _), .side(let r, _, _, _, _): return r
        case nil: return nil
        }
    }

    nonisolated override var isFlipped: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override var acceptsFirstResponder: Bool { true }

    /// The route's rectangle in the view: fitted inside the margin, its shape kept, centred.
    var routeFrame: NSRect {
        let room = bounds.insetBy(dx: Self.margin, dy: Self.margin)
        guard routeSize.width > 0, routeSize.height > 0, room.width > 0, room.height > 0 else { return .zero }
        let scale = min(room.width / routeSize.width, room.height / routeSize.height)
        let size = NSSize(width: routeSize.width * scale, height: routeSize.height * scale)
        return NSRect(
            x: (room.midX - size.width / 2).rounded(), y: (room.midY - size.height / 2).rounded(), width: size.width,
            height: size.height)
    }

    /// A place on the route (fractions) as a view point.
    func viewPoint(_ p: CGPoint) -> NSPoint {
        let f = routeFrame
        return NSPoint(x: f.minX + p.x * f.width, y: f.minY + p.y * f.height)
    }

    /// A route pixel position (from its top left) as a view point.
    func viewPoint(x: Double, y: Double) -> NSPoint {
        viewPoint(CGPoint(x: x / max(routeSize.width, 1), y: y / max(routeSize.height, 1)))
    }

    /// A view point as a place on the route (fractions; outside 0 to 1 off the route).
    func routePoint(_ p: NSPoint) -> CGPoint {
        let f = routeFrame
        guard f.width > 0, f.height > 0 else { return .zero }
        return CGPoint(x: (p.x - f.minX) / f.width, y: (p.y - f.minY) / f.height)
    }

    private func path(_ points: [CGPoint], closed: Bool) -> NSBezierPath {
        let path = NSBezierPath()
        for (n, p) in points.enumerated() {
            if n == 0 { path.move(to: viewPoint(p)) } else { path.line(to: viewPoint(p)) }
        }
        if closed { path.close() }
        return path
    }

    /// Region `i`'s outline in the view.
    func outline(_ i: Int) -> NSBezierPath { path(regions[i].warp.outline(kind), closed: true) }

    /// The points drawn for the selected region: those the kind lets the operator move.
    var shownPoints: [Int] {
        guard let s = selected, regions.indices.contains(s) else { return [] }
        return regions[s].warp.editable(kind)
    }

    /// The radius a point is drawn at and its outline's width, for points `spacing` apart on the
    /// canvas: full size where there is room, smaller on a fine mesh so neighbours never run into
    /// a solid band.
    static func pointSize(node: Bool, spacing: CGFloat) -> (radius: CGFloat, line: CGFloat) {
        let full: CGFloat = node ? 4.5 : 3
        let radius = min(full, max(1, spacing * 0.3))
        return (radius, min(1.5, radius * 0.4))
    }

    /// How far apart the selected region's shown points lie on the canvas, unwarped.
    var pointSpacing: CGFloat {
        guard let s = selected, regions.indices.contains(s) else { return 0 }
        let warp = regions[s].warp
        let per: CGFloat = kind == .bezier ? 3 : 1
        let route = routeFrame
        return min(
            route.width / (CGFloat(warp.columns) * per), route.height / (CGFloat(warp.rows) * per))
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        if let message {
            let attributes: [NSAttributedString.Key: Any] = [
                .font: NSFont.systemFont(ofSize: 13), .foregroundColor: NSColor.secondaryLabelColor,
            ]
            let size = (message as NSString).size(withAttributes: attributes)
            (message as NSString).draw(
                at: NSPoint(x: bounds.midX - size.width / 2, y: bounds.midY - size.height / 2),
                withAttributes: attributes)
            return
        }
        let route = routeFrame
        guard route.width > 0 else { return }
        NSColor(white: 0.5, alpha: 1).setFill()
        route.fill()
        // The regions, the selected one last (on top), never past the route's raster.
        NSGraphicsContext.saveGraphicsState()
        NSBezierPath.clip(route)
        let order = regions.indices.filter { $0 != selected } + (selected.map { [$0] } ?? [])
        for i in order where regions.indices.contains(i) {
            let r = regions[i]
            let shape = outline(i)
            r.colour.withAlphaComponent(i == selected ? 0.7 : 0.45).setFill()
            shape.fill()
            let darker = r.colour.blended(withFraction: 0.45, of: .black) ?? r.colour
            darker.withAlphaComponent(0.9).setStroke()
            for line in r.warp.meshLines(kind) {
                let p = path(line, closed: false)
                p.lineWidth = 0.75
                p.stroke()
            }
            shape.lineWidth = 1
            shape.stroke()
        }
        NSGraphicsContext.restoreGraphicsState()
        // The guidelines and the route's border, over the regions.
        let dashes = NSBezierPath()
        for c in 1..<max(guides.columns, 1) {
            let x = (route.minX + route.width * CGFloat(c) / CGFloat(guides.columns)).rounded() + 0.5
            dashes.move(to: NSPoint(x: x, y: route.minY))
            dashes.line(to: NSPoint(x: x, y: route.maxY))
        }
        for r in 1..<max(guides.rows, 1) {
            let y = (route.minY + route.height * CGFloat(r) / CGFloat(guides.rows)).rounded() + 0.5
            dashes.move(to: NSPoint(x: route.minX, y: y))
            dashes.line(to: NSPoint(x: route.maxX, y: y))
        }
        dashes.setLineDash([4, 4], count: 2, phase: 0)
        dashes.lineWidth = 1
        NSColor(white: 1, alpha: 0.55).setStroke()
        dashes.stroke()
        NSColor(srgbRed: 0.55, green: 0.45, blue: 0.9, alpha: 1).setStroke()
        let border = NSBezierPath(rect: route.insetBy(dx: 0.5, dy: 0.5))
        border.lineWidth = 1
        border.stroke()
        guard let s = selected, regions.indices.contains(s) else { return }
        let warp = regions[s].warp
        NSColor.systemYellow.setStroke()
        let edge = outline(s)
        edge.lineWidth = 1.5
        edge.stroke()
        // Its centre, a small crossed square.
        let c = viewPoint(warp.centre(kind))
        let mark = NSBezierPath(rect: NSRect(x: c.x - 5, y: c.y - 5, width: 10, height: 10))
        mark.move(to: NSPoint(x: c.x - 5, y: c.y))
        mark.line(to: NSPoint(x: c.x + 5, y: c.y))
        mark.move(to: NSPoint(x: c.x, y: c.y - 5))
        mark.line(to: NSPoint(x: c.x, y: c.y + 5))
        mark.lineWidth = 1
        mark.stroke()
        let linked = Set(warp.linked)
        let spacing = pointSpacing
        if kind == .bezier {
            // Each handle joined to the node of its cell corner nearest it.
            let joins = NSBezierPath()
            for i in warp.points.indices where !warp.isNode(i) {
                let (x, y) = warp.place(i)
                let nx = (x + 1) / 3 * 3
                let ny = (y + 1) / 3 * 3
                guard x % 3 == 0 || y % 3 == 0 else { continue }
                joins.move(to: viewPoint(warp.points[i]))
                joins.line(to: viewPoint(warp.at(min(nx, warp.width - 1), min(ny, warp.height - 1))))
            }
            joins.lineWidth = 0.5
            NSColor.systemYellow.withAlphaComponent(0.6).setStroke()
            joins.stroke()
        }
        for i in shownPoints {
            let p = viewPoint(warp.points[i])
            let (radius, line) = Self.pointSize(node: warp.isNode(i), spacing: spacing)
            let shape: NSBezierPath
            if linked.contains(i) {
                shape = NSBezierPath()
                shape.move(to: NSPoint(x: p.x, y: p.y - radius - 1))
                shape.line(to: NSPoint(x: p.x + radius + 1, y: p.y))
                shape.line(to: NSPoint(x: p.x, y: p.y + radius + 1))
                shape.line(to: NSPoint(x: p.x - radius - 1, y: p.y))
                shape.close()
            } else {
                shape = NSBezierPath(
                    ovalIn: NSRect(x: p.x - radius, y: p.y - radius, width: radius * 2, height: radius * 2))
            }
            (i == selectedPoint ? NSColor.systemYellow : NSColor(white: 0.2, alpha: 0.6)).setFill()
            shape.fill()
            NSColor.systemYellow.setStroke()
            shape.lineWidth = line
            shape.stroke()
        }
    }

    // MARK: Gestures

    /// The selected region's shown point under `p`, nearest first.
    func point(at p: NSPoint) -> Int? {
        guard let s = selected, regions.indices.contains(s) else { return nil }
        let warp = regions[s].warp
        let near = shownPoints.map { i -> (Int, CGFloat) in
            let v = viewPoint(warp.points[i])
            return (i, hypot(v.x - p.x, v.y - p.y))
        }.filter { $0.1 <= Self.grab }
        return near.min { $0.1 < $1.1 }?.0
    }

    /// The side of region `i` under `p` and whether `p` is just inside it (not on it).
    func side(of i: Int, at p: NSPoint) -> (RegionWarp.Side, axisOnly: Bool)? {
        let warp = regions[i].warp
        var best: (RegionWarp.Side, CGFloat)?
        for side in RegionWarp.Side.allCases {
            let line = warp.edge(side, kind).map(viewPoint)
            let d = zip(line, line.dropFirst()).map { distance(p, $0, $1) }.min() ?? .infinity
            if d < (best?.1 ?? .infinity) { best = (side, d) }
        }
        guard let (side, d) = best else { return nil }
        if d <= Self.grab { return (side, false) }
        if d <= Self.insideGrab, outline(i).contains(p) { return (side, true) }
        return nil
    }

    /// The region under `p`, the selected one first, then the topmost.
    func region(at p: NSPoint) -> Int? {
        if let s = selected, regions.indices.contains(s), outline(s).contains(p) { return s }
        return regions.indices.last { outline($0).contains(p) }
    }

    /// The mouse went down at view point `p`; `option`: a point moves the whole region.
    func pointerDown(at p: NSPoint, option: Bool = false) {
        window?.makeFirstResponder(self)
        guard message == nil else { return }
        if let s = selected, regions.indices.contains(s), let i = point(at: p) {
            selectedPoint = i
            onSelectPoint?(i)
            gesture =
                option
                ? .whole(region: s, start: regions[s].warp, from: p, by: i)
                : .point(region: s, index: i, start: regions[s].warp, from: p)
            return
        }
        if let s = selected, regions.indices.contains(s), let (side, axisOnly) = side(of: s, at: p) {
            gesture = .side(region: s, start: regions[s].warp, side: side, axisOnly: axisOnly, from: p)
            return
        }
        guard let r = region(at: p) else { return }
        if r != selected {
            onSelect?(r)
            selected = r
        }
        gesture = .whole(region: r, start: regions[r].warp, from: p, by: nil)
    }

    /// The pointer moved to `p` with the mouse down; `snapping` is off while Command is held,
    /// `fine` (Shift) makes the move a tenth as large.
    func pointerDragged(to p: NSPoint, snapping: Bool = true, fine: Bool = false) {
        guard let g = gesture else { return }
        let f = routeFrame
        guard f.width > 0, f.height > 0 else { return }
        let scale: CGFloat = fine ? 0.1 : 1
        func delta(_ from: NSPoint) -> CGPoint {
            CGPoint(x: (p.x - from.x) / f.width * scale, y: (p.y - from.y) / f.height * scale)
        }
        let within = CGSize(width: Self.snapDistance / f.width, height: Self.snapDistance / f.height)
        switch g {
        case .point(let r, let i, let start, let from):
            let d = delta(from)
            var to = CGPoint(x: start.points[i].x + d.x, y: start.points[i].y + d.y)
            if snapping { to = WarpGesture.snap(to, guides: guides, within: within) }
            let w = WarpGesture.move(start, kind, point: i, to: to)
            changed(r, w, moved: (start.points[i], w.points[i]))
        case .whole(let r, let start, let from, let by):
            var d = delta(from)
            if snapping, let i = by {
                let to = CGPoint(x: start.points[i].x + d.x, y: start.points[i].y + d.y)
                let snapped = WarpGesture.snap(to, guides: guides, within: within)
                d = CGPoint(x: snapped.x - start.points[i].x, y: snapped.y - start.points[i].y)
            }
            changed(r, WarpGesture.translate(start, kind, dx: d.x, dy: d.y), moved: nil)
        case .side(let r, let start, let side, let axisOnly, let from):
            let d = delta(from)
            changed(
                r, WarpGesture.moveSide(start, kind, side, dx: d.x, dy: d.y, axisOnly: axisOnly), moved: nil)
        }
    }

    /// The mouse went up: the drag ends with its last place.
    func pointerUp(at p: NSPoint, snapping: Bool = true, fine: Bool = false) {
        pointerDragged(to: p, snapping: snapping, fine: fine)
        let ended = gesture
        gesture = nil
        switch ended {
        case .point(let r, let i, let start, _):
            if regions.indices.contains(r) {
                onWarpChanged?(r, regions[r].warp, (start.points[i], regions[r].warp.points[i]), true)
            }
        case .whole(let r, _, _, _), .side(let r, _, _, _, _):
            if regions.indices.contains(r) { onWarpChanged?(r, regions[r].warp, nil, true) }
        case nil:
            break
        }
    }

    /// Drops a drag under way (the tab or the region changed).
    func cancelGesture() { gesture = nil }

    private func changed(_ r: Int, _ w: RegionWarp, moved: (from: CGPoint, to: CGPoint)?) {
        guard regions.indices.contains(r), regions[r].warp != w else { return }
        regions[r].warp = w
        onWarpChanged?(r, w, moved, false)
    }

    override func mouseDown(with event: NSEvent) {
        pointerDown(at: convert(event.locationInWindow, from: nil), option: event.modifierFlags.contains(.option))
    }

    override func mouseDragged(with event: NSEvent) {
        pointerDragged(
            to: convert(event.locationInWindow, from: nil), snapping: !event.modifierFlags.contains(.command),
            fine: event.modifierFlags.contains(.shift))
    }

    override func mouseUp(with event: NSEvent) {
        pointerUp(
            at: convert(event.locationInWindow, from: nil), snapping: !event.modifierFlags.contains(.command),
            fine: event.modifierFlags.contains(.shift))
    }

    override func keyDown(with event: NSEvent) {
        let step = event.modifierFlags.contains(.shift) ? 10 : 1
        switch event.keyCode {
        case 123: onNudge?(-step, 0)
        case 124: onNudge?(step, 0)
        case 125: onNudge?(0, step)
        case 126: onNudge?(0, -step)
        default:
            guard let key = event.charactersIgnoringModifiers?.lowercased().first, "wasd".contains(key),
                let s = selected, regions.indices.contains(s)
            else { return super.keyDown(with: event) }
            let warp = regions[s].warp
            // No point picked yet: the top-left corner first.
            guard let from = selectedPoint else {
                selectedPoint = 0
                onSelectPoint?(0)
                return
            }
            if let next = WarpGesture.neighbour(warp, kind, of: from, key: key) {
                selectedPoint = next
                onSelectPoint?(next)
            }
        }
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .group }
    override func accessibilityLabel() -> String? { message ?? regions.map(\.letter).joined(separator: ", ") }
}

/// The distance from `p` to the segment `a b`.
private func distance(_ p: NSPoint, _ a: NSPoint, _ b: NSPoint) -> CGFloat {
    let dx = b.x - a.x
    let dy = b.y - a.y
    let length = dx * dx + dy * dy
    let t = length > 0 ? min(1, max(0, ((p.x - a.x) * dx + (p.y - a.y) * dy) / length)) : 0
    return hypot(p.x - (a.x + t * dx), p.y - (a.y + t * dy))
}
