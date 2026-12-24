// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// One region as the stage editor draws it.
struct CanvasRegion: Equatable {
    /// Its letter (A for the first region of the stage).
    var letter: String
    var colour: NSColor
    /// The name of the route it is sent to; nil: none (drawn dashed).
    var route: String?
    /// Where it is on the stage, in stage pixels from the top left.
    var bounds: RegionBounds
    /// Its test grid shows (the Grid box ticked).
    var grid = false
    /// Its blend widths in force (top, left, right, bottom, stage pixels).
    var blend = [0, 0, 0, 0]
    /// Its widths come from its overlaps (Auto): it blends where other blended regions cover it,
    /// rather than across its typed bands.
    var autoBlend = true
}

/// What a drag on the canvas does.
enum StageCanvasMode {
    /// Drag a region to move it, or one of its edges to resize it.
    case move
    /// Drag over the stage to draw a new region.
    case draw
}

/// The stage editor's canvas (QLab 5 manual p. 229): the stage as a light rectangle with grid lines
/// (openLab's own simple grid), fitted to the view, its name and size in a box at its centre, and
/// each region on it as a rectangle of its colour labelled "A → route"; the selected region is
/// filled darker, a region with no route is lighter with a dashed outline and labelled by its letter
/// alone, and where a region blends its blend area is hatched. A click on a region selects it (the
/// topmost under the pointer, the last in the list).
@MainActor
final class StageCanvasView: NSView {
    var stageSize = NSSize(width: 1920, height: 1080) { didSet { needsDisplay = true } }
    var stageName = "" { didSet { needsDisplay = true } }
    var regions: [CanvasRegion] = [] { didSet { needsDisplay = true } }
    var selected: Int? { didSet { needsDisplay = true } }
    /// A region was clicked.
    var onSelect: ((Int) -> Void)?
    var mode = StageCanvasMode.move { didSet { if mode != oldValue { cancelGesture() } } }
    /// The grids are drawn black on white (light) rather than white on black (dark).
    var gridLight = false { didSet { needsDisplay = true } }
    /// Blend areas are hatched (off while the stage's blends are switched off for its grids).
    var hatchesOverlaps = true { didSet { needsDisplay = true } }
    /// A region was dragged to `bounds` (`final`: the mouse went up).
    var onRegionChanged: ((Int, RegionBounds, Bool) -> Void)?
    /// A rectangle was drawn (stage pixels, inside the stage).
    var onDrawn: ((RegionBounds) -> Void)?
    /// An arrow key: (dx, dy) pixels, and whether it resizes (Option) rather than moves.
    var onNudge: ((Int, Int, Bool) -> Void)?
    /// How close a pointer must be to a region's edge to take it, in points.
    static let edgeGrab: CGFloat = 5
    private enum Gesture {
        case move(index: Int, start: RegionBounds, from: NSPoint)
        case resize(index: Int, start: RegionBounds, edges: RegionGesture.Edges, from: NSPoint)
        case draw(from: NSPoint, to: NSPoint)
    }
    private var gesture: Gesture?
    /// The region being dragged, if one is.
    var draggedIndex: Int? {
        switch gesture {
        case .move(let i, _, _), .resize(let i, _, _, _): return i
        default: return nil
        }
    }
    /// The rectangle being drawn, in stage pixels.
    var draft: RegionBounds? {
        guard case .draw(let a, let b) = gesture else { return nil }
        return RegionGesture.drawn(
            from: stagePoint(a), to: stagePoint(b), stageWidth: Int(stageSize.width), stageHeight: Int(stageSize.height)
        )
    }

    static let margin: CGFloat = 12

    nonisolated override var isFlipped: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// The stage's rectangle in the view: fitted inside the margin, its shape kept, centred.
    var stageFrame: NSRect {
        let room = bounds.insetBy(dx: Self.margin, dy: Self.margin)
        guard stageSize.width > 0, stageSize.height > 0, room.width > 0, room.height > 0 else { return .zero }
        let scale = min(room.width / stageSize.width, room.height / stageSize.height)
        let size = NSSize(width: stageSize.width * scale, height: stageSize.height * scale)
        return NSRect(
            x: (room.midX - size.width / 2).rounded(), y: (room.midY - size.height / 2).rounded(), width: size.width,
            height: size.height)
    }

    /// Each region's rectangle in the view, in list order.
    var regionFrames: [NSRect] {
        let stage = stageFrame
        guard stageSize.width > 0, stageSize.height > 0 else { return [] }
        let sx = stage.width / stageSize.width
        let sy = stage.height / stageSize.height
        return regions.map { r in
            NSRect(
                x: stage.minX + CGFloat(r.bounds.x) * sx, y: stage.minY + CGFloat(r.bounds.y) * sy,
                width: CGFloat(r.bounds.width) * sx, height: CGFloat(r.bounds.height) * sy)
        }
    }

    /// The label drawn in a region: its letter and its route's name, or the letter alone with no route.
    static func label(_ r: CanvasRegion) -> String {
        guard let route = r.route else { return r.letter }
        return String(format: loc("stageEditor.canvasLabel"), r.letter, route)
    }

    /// The stage's own label at its centre: its name over its size.
    var stageLabel: String {
        "\(stageName)\n\(String(format: loc("settings.video.resolution"), String(Int(stageSize.width)), String(Int(stageSize.height))))"
    }

    /// `stageLabel` with the name cut short, ending in an ellipsis, so the tag fits `width` (the
    /// stage's width): a long name must not make the whole label drop out, the size stays.
    func stageLabel(fitting width: CGFloat) -> String {
        let size = String(
            format: loc("settings.video.resolution"), String(Int(stageSize.width)), String(Int(stageSize.height)))
        let font = NSFont.systemFont(ofSize: 11, weight: .medium)
        let room = width - 2 - 10
        func wide(_ t: String) -> CGFloat { (t as NSString).size(withAttributes: [.font: font]).width }
        var name = stageName
        guard wide(name) > room else { return "\(name)\n\(size)" }
        while !name.isEmpty, wide(name + "…") > room { name.removeLast() }
        return "\(name)…\n\(size)"
    }

    /// A region's typed blend bands in view coordinates (the view is flipped, so the stage's top
    /// is the frame's least y).
    func blendBands(_ r: CanvasRegion, _ frame: NSRect) -> [NSRect] {
        guard stageSize.width > 0, stageSize.height > 0, r.blend.count == 4 else { return [] }
        let sx = stageFrame.width / stageSize.width
        let sy = stageFrame.height / stageSize.height
        let (top, left, right, bottom) = (
            CGFloat(r.blend[0]) * sy, CGFloat(r.blend[1]) * sx, CGFloat(r.blend[2]) * sx, CGFloat(r.blend[3]) * sy
        )
        var out: [NSRect] = []
        if top > 0 { out.append(NSRect(x: frame.minX, y: frame.minY, width: frame.width, height: top)) }
        if left > 0 { out.append(NSRect(x: frame.minX, y: frame.minY, width: left, height: frame.height)) }
        if right > 0 { out.append(NSRect(x: frame.maxX - right, y: frame.minY, width: right, height: frame.height)) }
        if bottom > 0 { out.append(NSRect(x: frame.minX, y: frame.maxY - bottom, width: frame.width, height: bottom)) }
        return out
    }

    /// Where the regions blend, in view coordinates: an Auto region where another blended region
    /// covers it (where its picture fades), a typed one across its bands.
    var blendAreas: [NSRect] {
        let frames = regionFrames
        var out: [NSRect] = []
        for (i, (r, frame)) in zip(regions, frames).enumerated() where r.blend.contains(where: { $0 > 0 }) {
            guard r.autoBlend else {
                out += blendBands(r, frame)
                continue
            }
            for (j, (o, other)) in zip(regions, frames).enumerated()
            where j != i && o.blend.contains(where: { $0 > 0 }) {
                let both = frame.intersection(other)
                if both.width > 0, both.height > 0, !out.contains(both) { out.append(both) }
            }
        }
        return out
    }

    /// The region under `point` (view coordinates): the last drawn, so the one on top.
    func region(at point: NSPoint) -> Int? {
        regionFrames.indices.last { regionFrames[$0].contains(point) }
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        let stage = stageFrame
        guard stage.width > 0 else { return }
        NSColor(white: 0.96, alpha: 1).setFill()
        stage.fill()
        // Grid lines: eighths of the stage each way, the centre lines a little darker.
        for i in 1..<8 {
            let x = (stage.minX + stage.width * CGFloat(i) / 8).rounded() + 0.5
            let y = (stage.minY + stage.height * CGFloat(i) / 8).rounded() + 0.5
            NSColor(white: i == 4 ? 0.62 : 0.8, alpha: 1).setStroke()
            let path = NSBezierPath()
            path.move(to: NSPoint(x: x, y: stage.minY))
            path.line(to: NSPoint(x: x, y: stage.maxY))
            path.move(to: NSPoint(x: stage.minX, y: y))
            path.line(to: NSPoint(x: stage.maxX, y: y))
            path.lineWidth = 1
            path.stroke()
        }
        NSColor(white: 0.3, alpha: 1).setStroke()
        let edge = NSBezierPath(rect: stage.insetBy(dx: 0.5, dy: 0.5))
        edge.lineWidth = 1
        edge.stroke()
        let frames = regionFrames
        for (i, (r, frame)) in zip(regions, frames).enumerated() {
            let selected = i == self.selected
            // No route: lighter, and dashed.
            let alpha: CGFloat = r.route == nil ? (selected ? 0.4 : 0.16) : (selected ? 0.62 : 0.3)
            r.colour.withAlphaComponent(alpha).setFill()
            frame.fill()
            let outline = NSBezierPath(rect: frame.insetBy(dx: 1, dy: 1))
            outline.lineWidth = selected ? 2.5 : 1.5
            if r.route == nil { outline.setLineDash([6, 4], count: 2, phase: 0) }
            r.colour.setStroke()
            outline.stroke()
        }
        // Blend areas hatched over the regions' fills, as one shape so where they cross the
        // lines are drawn once.
        let areas = hatchesOverlaps ? blendAreas : []
        if let whole = areas.first.map({ areas.dropFirst().reduce($0) { $0.union($1) } }) {
            NSGraphicsContext.saveGraphicsState()
            let shape = NSBezierPath()
            shape.windingRule = .nonZero
            for a in areas { shape.appendRect(a) }
            shape.addClip()
            NSColor(white: 0.15, alpha: 0.45).setStroke()
            let hatch = NSBezierPath()
            hatch.lineWidth = 1
            // Lines every 8 points from the stage's corner, so the areas' hatches line up.
            var x = stage.minX + ((whole.minX - whole.height - stage.minX) / 8).rounded(.down) * 8
            while x < whole.maxX {
                hatch.move(to: NSPoint(x: x, y: whole.minY))
                hatch.line(to: NSPoint(x: x + whole.height, y: whole.maxY))
                x += 8
            }
            hatch.stroke()
            NSGraphicsContext.restoreGraphicsState()
        }
        for (r, frame) in zip(regions, frames) where r.grid {
            NSGraphicsContext.saveGraphicsState()
            NSBezierPath.clip(frame)
            (gridLight ? NSColor.black : NSColor.white).setFill()
            let sx = stage.width / stageSize.width
            let sy = stage.height / stageSize.height
            for bar in StageGrid.bars(
                stageWidth: Int(stageSize.width), stageHeight: Int(stageSize.height), region: r.bounds)
            {
                NSRect(
                    x: stage.minX + bar.minX * sx, y: stage.minY + bar.minY * sy, width: max(1, bar.width * sx),
                    height: max(1, bar.height * sy)
                ).fill()
            }
            NSGraphicsContext.restoreGraphicsState()
        }
        if let d = draft {
            let sx = stage.width / stageSize.width
            let sy = stage.height / stageSize.height
            let f = NSRect(
                x: stage.minX + CGFloat(d.x) * sx, y: stage.minY + CGFloat(d.y) * sy, width: CGFloat(d.width) * sx,
                height: CGFloat(d.height) * sy)
            NSColor.controlAccentColor.withAlphaComponent(0.15).setFill()
            f.fill()
            let outline = NSBezierPath(rect: f.insetBy(dx: 0.5, dy: 0.5))
            outline.setLineDash([6, 4], count: 2, phase: 0)
            NSColor.controlAccentColor.setStroke()
            outline.stroke()
        }
        drawTag(stageLabel(fitting: stage.width), at: NSPoint(x: stage.midX, y: stage.midY), within: stage, bold: false)
        for (i, (r, frame)) in zip(regions, frames).enumerated() {
            let selected = i == self.selected
            // A region covering the stage's middle has its label under the stage's own.
            let middle = frame.contains(NSPoint(x: stage.midX, y: stage.midY)) && frame.height > 60
            let y = middle ? frame.midY + 26 : frame.midY
            drawTag(Self.label(r), at: NSPoint(x: frame.midX, y: y), within: frame, bold: selected)
        }
    }

    /// A label on a small white tag centred on `point`, inside `room`; nothing where it does not fit.
    private func drawTag(_ text: String, at point: NSPoint, within room: NSRect, bold: Bool) {
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 11, weight: bold ? .bold : .medium),
            .foregroundColor: NSColor.black,
        ]
        let string = text as NSString
        let size = string.boundingRect(
            with: NSSize(width: 10_000, height: 10_000), options: [.usesLineFragmentOrigin], attributes: attributes
        ).size
        let tag = NSRect(
            x: (point.x - size.width / 2 - 5).rounded(), y: (point.y - size.height / 2 - 2).rounded(),
            width: ceil(size.width) + 10, height: ceil(size.height) + 4)
        guard tag.width <= room.width - 2, tag.height <= room.height - 2 else { return }
        NSColor(white: 1, alpha: 0.92).setFill()
        tag.fill()
        NSColor(white: 0.25, alpha: 1).setStroke()
        NSBezierPath(rect: tag.insetBy(dx: 0.5, dy: 0.5)).stroke()
        let paragraph = NSMutableParagraphStyle()
        paragraph.alignment = .center
        var centred = attributes
        centred[.paragraphStyle] = paragraph
        string.draw(with: tag.insetBy(dx: 5, dy: 2), options: [.usesLineFragmentOrigin], attributes: centred)
    }

    override var acceptsFirstResponder: Bool { true }

    /// A view point as a stage point (pixels, not rounded; outside the stage when the pointer is).
    func stagePoint(_ p: NSPoint) -> (x: Double, y: Double) {
        let f = stageFrame
        guard f.width > 0, f.height > 0 else { return (0, 0) }
        return (
            Double((p.x - f.minX) / f.width * stageSize.width), Double((p.y - f.minY) / f.height * stageSize.height)
        )
    }

    /// A stage pixel position as a view point.
    func viewPoint(x: Double, y: Double) -> NSPoint {
        let f = stageFrame
        return NSPoint(
            x: f.minX + CGFloat(x) / stageSize.width * f.width, y: f.minY + CGFloat(y) / stageSize.height * f.height)
    }

    /// The stage pixels one view point spans.
    private var pixelsPerPoint: Double {
        let f = stageFrame
        return f.width > 0 ? Double(stageSize.width / f.width) : 1
    }

    /// The edges of region `i` a pointer at `p` is on (none: its inside, or off it).
    private func edges(of i: Int, at p: NSPoint) -> RegionGesture.Edges {
        let f = regionFrames[i]
        guard f.insetBy(dx: -Self.edgeGrab, dy: -Self.edgeGrab).contains(p) else { return [] }
        // A region too small to have an inside is moved, not resized, by its middle.
        let g = min(Self.edgeGrab, f.width / 3, f.height / 3)
        var e: RegionGesture.Edges = []
        if abs(p.x - f.minX) <= g { e.insert(.left) }
        if abs(p.x - f.maxX) <= g { e.insert(.right) }
        if abs(p.y - f.minY) <= g { e.insert(.top) }
        if abs(p.y - f.maxY) <= g { e.insert(.bottom) }
        return e
    }

    /// The mouse went down at view point `p`: in Draw mode a rectangle starts; in Move mode the
    /// region under the pointer is selected and an edge or the inside is taken to drag.
    func pointerDown(at p: NSPoint) {
        window?.makeFirstResponder(self)
        switch mode {
        case .draw:
            gesture = .draw(from: p, to: p)
        case .move:
            // The selected region's edges first: they can lie under a region drawn above it.
            var hit: Int?
            if let s = selected, s < regions.count, !edges(of: s, at: p).isEmpty { hit = s }
            hit = hit ?? region(at: p)
            guard let i = hit else { return }
            onSelect?(i)
            let start = regions[i].bounds
            let e = edges(of: i, at: p)
            gesture =
                e.isEmpty ? .move(index: i, start: start, from: p) : .resize(index: i, start: start, edges: e, from: p)
        }
        needsDisplay = true
    }

    /// The pointer moved to `p` with the mouse down; `snapping` is off while Command is held.
    func pointerDragged(to p: NSPoint, snapping: Bool) {
        guard let g = gesture else { return }
        let w = Int(stageSize.width)
        let h = Int(stageSize.height)
        let within = Double(Self.edgeGrab) * pixelsPerPoint
        switch g {
        case .draw(let from, _):
            gesture = .draw(from: from, to: p)
        case .move(let i, let start, let from):
            let others = regions.indices.filter { $0 != i }.map { regions[$0].bounds }
            let b = RegionGesture.move(
                start, dx: Double(p.x - from.x) * pixelsPerPoint, dy: Double(p.y - from.y) * pixelsPerPoint,
                stageWidth: w, stageHeight: h, others: others, within: within, snapping: snapping)
            changed(i, b)
        case .resize(let i, let start, let edges, let from):
            let others = regions.indices.filter { $0 != i }.map { regions[$0].bounds }
            let b = RegionGesture.resize(
                start, edges: edges, dx: Double(p.x - from.x) * pixelsPerPoint,
                dy: Double(p.y - from.y) * pixelsPerPoint, stageWidth: w, stageHeight: h, others: others,
                within: within, snapping: snapping)
            changed(i, b)
        }
        needsDisplay = true
    }

    /// The mouse went up: a drag ends with its last place, a drawn rectangle is handed on (nothing
    /// when it was a click or under a pixel).
    func pointerUp(at p: NSPoint, snapping: Bool) {
        pointerDragged(to: p, snapping: snapping)
        let ended = gesture
        gesture = nil
        needsDisplay = true
        switch ended {
        case .move(let i, _, _), .resize(let i, _, _, _):
            if regions.indices.contains(i) { onRegionChanged?(i, regions[i].bounds, true) }
        case .draw(let a, let b):
            if let r = RegionGesture.drawn(
                from: stagePoint(a), to: stagePoint(b), stageWidth: Int(stageSize.width),
                stageHeight: Int(stageSize.height))
            {
                onDrawn?(r)
            }
        case nil:
            break
        }
    }

    private func cancelGesture() {
        gesture = nil
        needsDisplay = true
    }

    /// Shows a dragged region at `b` at once and tells the editor, which sends it to the engine.
    private func changed(_ i: Int, _ b: RegionBounds) {
        guard regions.indices.contains(i), regions[i].bounds != b else { return }
        regions[i].bounds = b
        onRegionChanged?(i, b, false)
    }

    override func mouseDown(with event: NSEvent) {
        pointerDown(at: convert(event.locationInWindow, from: nil))
    }

    override func mouseDragged(with event: NSEvent) {
        pointerDragged(
            to: convert(event.locationInWindow, from: nil), snapping: !event.modifierFlags.contains(.command))
    }

    override func mouseUp(with event: NSEvent) {
        pointerUp(at: convert(event.locationInWindow, from: nil), snapping: !event.modifierFlags.contains(.command))
    }

    /// Arrow keys step the selected region (Shift: ten pixels; Option: resize, not move). The
    /// stage's edge stops it silently.
    override func keyDown(with event: NSEvent) {
        let step = event.modifierFlags.contains(.shift) ? 10 : 1
        let delta: (Int, Int)
        switch event.keyCode {
        case 123: delta = (-step, 0)
        case 124: delta = (step, 0)
        case 125: delta = (0, step)
        case 126: delta = (0, -step)
        default:
            super.keyDown(with: event)
            return
        }
        onNudge?(delta.0, delta.1, event.modifierFlags.contains(.option))
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .group }
    override func accessibilityLabel() -> String? {
        ([stageName] + regions.map(Self.label)).joined(separator: ", ")
    }
}

/// The colour of region `index` of its stage (A, B, ...): sixteen of openLab's own, as many as a
/// stage may have regions.
enum RegionColour {
    static let all: [NSColor] = [
        NSColor(srgbRed: 0.18, green: 0.33, blue: 0.80, alpha: 1),
        NSColor(srgbRed: 0.90, green: 0.45, blue: 0.10, alpha: 1),
        NSColor(srgbRed: 0.20, green: 0.62, blue: 0.30, alpha: 1),
        NSColor(srgbRed: 0.60, green: 0.25, blue: 0.70, alpha: 1),
        NSColor(srgbRed: 0.82, green: 0.20, blue: 0.25, alpha: 1),
        NSColor(srgbRed: 0.10, green: 0.60, blue: 0.65, alpha: 1),
        NSColor(srgbRed: 0.75, green: 0.62, blue: 0.05, alpha: 1),
        NSColor(srgbRed: 0.85, green: 0.35, blue: 0.60, alpha: 1),
        NSColor(srgbRed: 0.40, green: 0.45, blue: 0.20, alpha: 1),
        NSColor(srgbRed: 0.35, green: 0.50, blue: 0.90, alpha: 1),
        NSColor(srgbRed: 0.55, green: 0.35, blue: 0.20, alpha: 1),
        NSColor(srgbRed: 0.30, green: 0.70, blue: 0.55, alpha: 1),
        NSColor(srgbRed: 0.70, green: 0.30, blue: 0.45, alpha: 1),
        NSColor(srgbRed: 0.45, green: 0.30, blue: 0.85, alpha: 1),
        NSColor(srgbRed: 0.55, green: 0.55, blue: 0.55, alpha: 1),
        NSColor(srgbRed: 0.95, green: 0.60, blue: 0.40, alpha: 1),
    ]

    static func of(_ index: Int) -> NSColor { all[index % all.count] }

    /// "A" for the first region, then B and on; past Z (never: at most 16 regions) two letters.
    static func letter(_ index: Int) -> String {
        let letters = Array("ABCDEFGHIJKLMNOPQRSTUVWXYZ")
        return index < letters.count ? String(letters[index]) : "\(letters[index / 26 % 26])\(letters[index % 26])"
    }
}

/// A region's colour as a dot in the region table, beside its letter; a click selects the region,
/// and the selected one is ringed.
@MainActor
final class RegionChip: NSControl {
    var letter = "A" { didSet { needsDisplay = true } }
    var colour = NSColor.systemBlue { didSet { needsDisplay = true } }
    var isSelected = false { didSet { needsDisplay = true } }

    override var intrinsicContentSize: NSSize { NSSize(width: 16, height: 16) }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        let side = min(bounds.width, bounds.height) - 4
        let dot = NSRect(x: bounds.midX - side / 2, y: bounds.midY - side / 2, width: side, height: side)
        colour.setFill()
        NSBezierPath(ovalIn: dot).fill()
        if isSelected {
            NSColor.controlAccentColor.setStroke()
            let ring = NSBezierPath(ovalIn: dot.insetBy(dx: -1.5, dy: -1.5))
            ring.lineWidth = 1.5
            ring.stroke()
        }
    }

    override func mouseDown(with event: NSEvent) {
        guard isEnabled else { return }
        sendAction(action, to: target)
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .button }
    override func accessibilityPerformPress() -> Bool {
        guard isEnabled, !isUnderQuestion else { return false }
        return sendAction(action, to: target)
    }
}
