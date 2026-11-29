// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import CoreImage

/// One of the stage's axes: x to the right, y up, z toward the audience.
enum StageAxis: Int, CaseIterable {
    case x, y, z

    var vector: (Double, Double, Double) {
        switch self {
        case .x: return (1, 0, 0)
        case .y: return (0, 1, 0)
        case .z: return (0, 0, 1)
        }
    }

    var key: String { ["x", "y", "z"][rawValue] }
}

/// How a picture is turned: a unit quaternion of a rotation in stage space (right-handed, z toward
/// the audience), as the engine stores it (core `Orientation`; file format §5 `video`).
struct Orientation: Equatable {
    var w: Double = 1
    var x: Double = 0
    var y: Double = 0
    var z: Double = 0

    static let upright = Orientation()

    init() {}

    init(w: Double, x: Double, y: Double, z: Double) {
        (self.w, self.x, self.y, self.z) = (w, x, y, z)
    }

    /// Read from a kind field (`nil`, or not four numbers: upright).
    init(json: JSONValue?) {
        guard let j = json, let w = j["w"]?.doubleValue, let x = j["x"]?.doubleValue,
            let y = j["y"]?.doubleValue, let z = j["z"]?.doubleValue
        else {
            self.init()
            return
        }
        self.init(w: w, x: x, y: y, z: z)
    }

    var json: JSONValue { .object(["w": .double(w), "x": .double(x), "y": .double(y), "z": .double(z)]) }

    /// A turn of `degrees` about `axis`.
    static func about(_ axis: StageAxis, _ degrees: Double) -> Orientation {
        let half = degrees * .pi / 360
        let (s, c) = (sin(half), cos(half))
        let v = axis.vector
        return Orientation(w: c, x: v.0 * s, y: v.1 * s, z: v.2 * s)
    }

    /// `self`, then `after` (both about the stage's own axes), of length 1: the engine's `then`.
    func then(_ after: Orientation) -> Orientation {
        let (a, b) = (after, self)
        return Orientation(
            w: a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
            x: a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
            y: a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
            z: a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w
        ).normalized
    }

    var normalized: Orientation {
        let n = (w * w + x * x + y * y + z * z).squareRoot()
        guard n.isFinite, n > 1e-12 else { return .upright }
        return Orientation(w: w / n, x: x / n, y: y / n, z: z / n)
    }

    var isUpright: Bool { abs(abs(w) - 1) < 1e-9 }

    /// Nearly the same turn: each part within `tolerance`, either sign of the quaternion.
    func near(_ o: Orientation, tolerance: Double = 1e-6) -> Bool {
        let close = { (s: Double) in
            abs(w - s * o.w) <= tolerance && abs(x - s * o.x) <= tolerance && abs(y - s * o.y) <= tolerance
                && abs(z - s * o.z) <= tolerance
        }
        return close(1) || close(-1)
    }

    /// Where it takes the point `v`.
    func rotate(_ v: (Double, Double, Double)) -> (Double, Double, Double) {
        let c = (y * v.2 - z * v.1, z * v.0 - x * v.2, x * v.1 - y * v.0)
        let cc = (y * c.2 - z * c.1, z * c.0 - x * c.2, x * c.1 - y * c.0)
        return (v.0 + 2 * (w * c.0 + cc.0), v.1 + 2 * (w * c.1 + cc.1), v.2 + 2 * (w * c.2 + cc.2))
    }
}

/// Where a picture is drawn on its stage, as the engine works it out (core `quad`): its corners
/// as the eye sees them in stage pixels from the stage's top left, y down (top left, top right,
/// bottom left, bottom right of the picture) and the part of the picture they show (fractions from
/// its top left).
struct PlacedPicture: Equatable {
    var corners: [CGPoint]
    var uv: CGRect
}

/// The eye is this many stage heights in front of the stage's centre (core `EYE_DISTANCE_HEIGHTS`).
let eyeDistanceHeights = 2.0
/// A corner nearer the eye than this share of its distance: nothing drawn (core `NEAREST_DEPTH`).
let nearestDepth = 0.05

/// A picture's place by `g` for a picture of `picture` pixels on a stage of `stage` pixels: the
/// same rules as the engine's, nil where it draws nothing.
func placePicture(_ g: VideoGeometry, picture: CGSize, stage: CGSize) -> PlacedPicture? {
    let (pw, ph, sw, sh) = (Double(picture.width), Double(picture.height), Double(stage.width), Double(stage.height))
    guard pw > 0, ph > 0, sw > 0, sh > 0 else { return nil }
    let whole = CGRect(x: 0, y: 0, width: 1, height: 1)
    if g.fillStage {
        var (w, h) = (sw, sh)
        if g.fillStyle != "stretch" {
            let s = g.fillStyle == "fill" ? max(sw / pw, sh / ph) : min(sw / pw, sh / ph)
            (w, h) = (pw * s, ph * s)
        }
        let (x0, y0) = ((sw - w) / 2, (sh - h) / 2)
        return PlacedPicture(
            corners: [
                CGPoint(x: x0, y: y0), CGPoint(x: x0 + w, y: y0), CGPoint(x: x0, y: y0 + h),
                CGPoint(x: x0 + w, y: y0 + h),
            ], uv: whole)
    }
    let crop = g.crop
    let (left, right) = (-pw / 2 + max(crop[2], 0), pw / 2 - max(crop[3], 0))
    let (bottom, top) = (-ph / 2 + max(crop[1], 0), ph / 2 - max(crop[0], 0))
    guard right > left, top > bottom else { return nil }
    let eye = eyeDistanceHeights * sh
    var placed: [CGPoint] = []
    for (px, py) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
        let (dx, dy) = ((px - g.anchor.x) * g.scale.x, (py - g.anchor.y) * g.scale.y)
        let (rx, ry, rz) = g.orientation.rotate((dx, dy, 0))
        let (x, y) = (rx + g.anchor.x + g.translation.x, ry + g.anchor.y + g.translation.y)
        let depth = (eye - rz) / eye
        guard depth >= nearestDepth else { return nil }
        let point = CGPoint(x: sw / 2 + x / depth, y: sh / 2 - y / depth)
        guard point.x.isFinite, point.y.isFinite else { return nil }
        placed.append(point)
    }
    let uv = CGRect(
        x: (left + pw / 2) / pw, y: (ph / 2 - top) / ph, width: (right - left) / pw, height: (top - bottom) / ph)
    return PlacedPicture(corners: placed, uv: uv)
}

/// The preview of a picture on its stage (UI map `inspector.video.geometry`): the stage's box and the
/// picture placed on it as the stage host draws it, turned in perspective, never dimmed by its
/// opacity (QLab 5 shows it at full strength), parts off the stage darker. A drag moves the picture
/// (custom mode) and a scroll scales it.
final class GeometryThumbnail: NSView {
    var geometry = VideoGeometry() { didSet { needsDisplay = true } }
    var stage = CGSize(width: 1920, height: 1080) { didSet { needsDisplay = true } }
    var picture: CGSize? { didSet { needsDisplay = true } }
    /// The cue's media drawn in the picture's place (a still, or a movie's first frame); nil: the
    /// picture's outline alone, labelled with `label`.
    var image: NSImage? {
        didSet {
            source = image?.cgImage(forProposedRect: nil, context: nil, hints: nil).map { CIImage(cgImage: $0) }
            needsDisplay = true
        }
    }
    /// Names a picture drawn as its outline alone.
    var label = "" { didSet { needsDisplay = true } }
    /// The cue is on a stage (false: on none, and the preview says so instead of drawing one).
    var hasStage = true { didSet { needsDisplay = true } }
    /// Nothing to show (a Fade with no target): a plain area, no stage.
    var plain = false { didSet { needsDisplay = true } }
    var isLocked = false
    /// A drag or scroll may move or scale the picture (a Fade's preview only where the value is ticked).
    var movable = true
    var scalable = true
    /// A drag moved the picture to this position (stage pixels); `ended` once at its release.
    var onDrag: ((CGPoint, _ ended: Bool) -> Void)?
    /// A scroll scaled the picture to this scale.
    var onScale: ((CGPoint) -> Void)?
    /// A drag begins (true) or ends (false, after its last `onDrag`).
    var onHold: ((Bool) -> Void)?
    private var dragFrom: (mouse: NSPoint, translation: CGPoint)?
    private var source: CIImage?

    // Fixed colours: the preview is a picture of the stage, the same in light and dark.
    static let surround = NSColor(srgbRed: 0, green: 0, blue: 0.055, alpha: 1)
    static let stageFill = NSColor(srgbRed: 0.063, green: 0.11, blue: 0.196, alpha: 1)
    static let stageEdge = NSColor(srgbRed: 0.35, green: 0.49, blue: 0.62, alpha: 1)
    static let pictureEdge = NSColor(srgbRed: 0.85, green: 0.8, blue: 0.15, alpha: 1)
    static let anchorMark = NSColor(srgbRed: 0.75, green: 0.99, blue: 1, alpha: 1)
    static let plainFill = NSColor(srgbRed: 0.36, green: 0.36, blue: 0.36, alpha: 1)

    nonisolated override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// The stage drawn inside the view: shape kept, 80 % of the view's limiting side (as QLab 5
    /// draws it), centred, so a picture moved off it can still be seen.
    var stageRect: NSRect {
        guard stage.width > 0, stage.height > 0, bounds.width > 0, bounds.height > 0 else { return .zero }
        let s = min(bounds.width / stage.width, bounds.height / stage.height) * 0.8
        let (w, h) = (stage.width * s, stage.height * s)
        return NSRect(x: bounds.midX - w / 2, y: bounds.midY - h / 2, width: w, height: h)
    }

    /// View points per stage pixel.
    private var pointsPerPixel: CGFloat { stage.width > 0 ? stageRect.width / stage.width : 0 }

    private func viewPoint(_ p: CGPoint) -> NSPoint {
        let r = stageRect
        return NSPoint(x: r.minX + p.x * pointsPerPixel, y: r.minY + p.y * pointsPerPixel)
    }

    /// Where the picture's corners fall in the view (nil: nothing drawn).
    var pictureCorners: [NSPoint]? {
        guard let picture, let placed = placePicture(geometry, picture: picture, stage: stage) else { return nil }
        return placed.corners.map(viewPoint)
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        if plain {
            Self.plainFill.setFill()
            bounds.fill()
            return
        }
        Self.surround.setFill()
        bounds.fill()
        guard hasStage else {
            let text = NSAttributedString(
                string: loc("inspector.geometry.noStage"),
                attributes: [
                    .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize), .foregroundColor: NSColor.lightGray,
                ])
            let size = text.size()
            text.draw(at: NSPoint(x: bounds.midX - size.width / 2, y: bounds.midY - size.height / 2))
            return
        }
        let stageBox = stageRect
        Self.stageFill.setFill()
        stageBox.fill()
        if let picture, let placed = placePicture(geometry, picture: picture, stage: stage) {
            let pts = placed.corners.map(viewPoint)
            let shape = NSBezierPath()
            shape.move(to: pts[0])
            shape.line(to: pts[1])
            shape.line(to: pts[3])
            shape.line(to: pts[2])
            shape.close()
            if let source {
                drawPicture(source, uv: placed.uv, corners: pts)
                // What falls off the stage is drawn darker, as the stage does not show it.
                NSGraphicsContext.saveGraphicsState()
                let outside = NSBezierPath(rect: bounds)
                outside.append(NSBezierPath(rect: stageBox))
                outside.windingRule = .evenOdd
                outside.addClip()
                NSColor.black.withAlphaComponent(0.55).setFill()
                shape.fill()
                NSGraphicsContext.restoreGraphicsState()
            } else {
                // No picture to show (no file, missing, not read yet): its outline, named.
                let text = NSAttributedString(
                    string: label,
                    attributes: [
                        .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
                        .foregroundColor: Self.pictureEdge,
                    ])
                let size = text.size()
                let mid = NSPoint(x: pts.map(\.x).reduce(0, +) / 4, y: pts.map(\.y).reduce(0, +) / 4)
                text.draw(at: NSPoint(x: mid.x - size.width / 2, y: mid.y - size.height / 2))
            }
            if !geometry.fillStage || source == nil {
                Self.pictureEdge.setStroke()
                shape.lineWidth = 1
                shape.stroke()
            }
            if !geometry.fillStage {
                let a = viewPoint(geometry.anchorPoint(stage: stage))
                let cross = NSBezierPath()
                cross.move(to: NSPoint(x: a.x - 5, y: a.y))
                cross.line(to: NSPoint(x: a.x + 5, y: a.y))
                cross.move(to: NSPoint(x: a.x, y: a.y - 5))
                cross.line(to: NSPoint(x: a.x, y: a.y + 5))
                Self.anchorMark.setStroke()
                cross.lineWidth = 1
                cross.stroke()
            }
        }
        Self.stageEdge.setStroke()
        let outline = NSBezierPath(rect: stageBox.insetBy(dx: 0.75, dy: 0.75))
        outline.lineWidth = 1.5
        outline.stroke()
    }

    /// The picture through its four corners (view points, y down) in perspective: a homography of
    /// the image onto the quad, as the stage host's GPU spreads it.
    private func drawPicture(_ image: CIImage, uv: CGRect, corners: [NSPoint]) {
        guard let cg = NSGraphicsContext.current?.cgContext else { return }
        let e = image.extent
        // The part a crop leaves, in Core Image's coordinates (y up).
        let part = CGRect(
            x: e.minX + uv.minX * e.width, y: e.minY + (1 - uv.maxY) * e.height, width: uv.width * e.width,
            height: uv.height * e.height)
        let flip = { (p: NSPoint) in CIVector(x: p.x, y: self.bounds.height - p.y) }
        guard let filter = CIFilter(name: "CIPerspectiveTransform") else { return }
        filter.setValue(image.cropped(to: part), forKey: kCIInputImageKey)
        filter.setValue(flip(corners[0]), forKey: "inputTopLeft")
        filter.setValue(flip(corners[1]), forKey: "inputTopRight")
        filter.setValue(flip(corners[2]), forKey: "inputBottomLeft")
        filter.setValue(flip(corners[3]), forKey: "inputBottomRight")
        guard let out = filter.outputImage else { return }
        let area = CGRect(origin: .zero, size: bounds.size)
        cg.saveGState()
        // Core Image draws y up; the view is y down.
        cg.translateBy(x: 0, y: bounds.height)
        cg.scaleBy(x: 1, y: -1)
        let drawn = out.extent.intersection(area)
        if !drawn.isNull, !drawn.isEmpty {
            let ci = CIContext(cgContext: cg, options: nil)
            ci.draw(out, in: drawn, from: drawn)
        }
        cg.restoreGState()
    }

    /// A drag can move the picture: custom mode, a picture to move, not locked.
    var canDrag: Bool { !isLocked && movable && hasStage && !plain && !geometry.fillStage && pointsPerPixel > 0 }

    override func mouseDown(with event: NSEvent) {
        guard canDrag else { return }
        endDrag()
        dragFrom = (convert(event.locationInWindow, from: nil), geometry.translation)
        onHold?(true)
    }

    override func mouseDragged(with event: NSEvent) {
        drag(to: convert(event.locationInWindow, from: nil), ended: false)
    }

    override func mouseUp(with event: NSEvent) { drag(to: convert(event.locationInWindow, from: nil), ended: true) }

    /// Moves the picture by the pointer's travel since the press (y up on the stage), whole pixels.
    func drag(to point: NSPoint, ended: Bool) {
        guard let from = dragFrom else { return }
        guard canDrag else {
            dragFrom = nil
            onHold?(false)
            return
        }
        let k = pointsPerPixel
        // Held within the position's range, so a long drag on a small preview stops at the limit
        // instead of being refused.
        let r = GeometryControls.position.range
        let limit = CGFloat(r.lowerBound)...CGFloat(r.upperBound)
        let moved = CGPoint(
            x: (from.translation.x + (point.x - from.mouse.x) / k).rounded().clamped(to: limit),
            y: (from.translation.y - (point.y - from.mouse.y) / k).rounded().clamped(to: limit))
        if ended { dragFrom = nil }
        geometry.translation = moved
        onDrag?(moved, ended)
        if ended { onHold?(false) }
    }

    /// A press whose release is lost, the tab or window going, Show Mode: the drag ends where it is
    /// (under Show Mode's lock nothing more is sent).
    func endDrag() {
        guard dragFrom != nil else { return }
        dragFrom = nil
        onDrag?(geometry.translation, true)
        onHold?(false)
    }

    /// A scroll scales the picture about its anchor (QLab 5: up shrinks it, down grows it, about
    /// 1.3 % a line), custom mode only, within the scale's range.
    override func scrollWheel(with event: NSEvent) {
        guard !isLocked, scalable, hasStage, !plain, !geometry.fillStage, event.scrollingDeltaY != 0 else {
            return super.scrollWheel(with: event)
        }
        let lines = event.hasPreciseScrollingDeltas ? event.scrollingDeltaY / 10 : event.scrollingDeltaY
        scale(byLines: Double(lines))
    }

    /// Scales by `lines` scroll lines (up, positive: smaller).
    func scale(byLines lines: Double) {
        let factor = pow(0.987, lines)
        let r = GeometryControls.scaleRange.range
        let s = geometry.scale
        let scaled = CGPoint(
            x: (Double(s.x) * factor).clamped(to: r), y: (Double(s.y) * factor).clamped(to: r))
        guard scaled != s else { return }
        geometry.scale = scaled
        onScale?(scaled)
    }
}

/// A Rotation row's axis buttons and the box beside them (QLab 5 manual p. 213; findings: a
/// vertical drag on a button turns about its axis, up positive, about 0.22 degrees a point; the box
/// shows the degrees turned since the press, and a number typed there turns that much more).
@MainActor
final class AxisRotationControl: NSObject, NSTextFieldDelegate {
    let buttons: [AxisButton]
    let field = GeometryField()
    let row: NSStackView
    /// Degrees a point of vertical drag turns.
    static let degreesPerPoint = 0.22
    /// The axis the box turns about: the last button pressed.
    private(set) var axis: StageAxis = .z
    /// A drag's or the box's turn: `degrees` about `axis` since the press; `ended` at its release
    /// (or the box's commit).
    var onTurn: ((StageAxis, Double, _ ended: Bool) -> Void)?
    var onHold: ((Bool) -> Void)?
    var isLocked = false {
        didSet {
            for b in buttons { b.isEnabled = !isLocked }
            field.isEnabled = !isLocked
        }
    }

    init(prefix: String) {
        buttons = StageAxis.allCases.map { AxisButton(axis: $0) }
        row = NSStackView()
        super.init()
        for b in buttons {
            b.setAX("\(prefix)-rotation-\(b.axis.key)", label: loc("inspector.geometry.rotation.\(b.axis.key)"))
            b.toolTip = loc("inspector.geometry.rotation.\(b.axis.key).tip")
            b.onPress = { [weak self] axis in self?.pressed(axis) }
            b.onDrag = { [weak self] axis, points, ended in self?.dragged(axis, points: points, ended: ended) }
        }
        field.setAX("\(prefix)-rotation", label: loc("inspector.geometry.field.rotation"))
        field.toolTip = loc("inspector.geometry.rotation.box.tip")
        field.delegate = self
        field.alignment = .right
        field.controlSize = .small
        field.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        field.widthAnchor.constraint(equalToConstant: 44).isActive = true
        field.stringValue = "0"
        for v in buttons as [NSView] + [field] { row.addArrangedSubview(v) }
        row.spacing = 4
    }

    /// Text typed in the box since it was last applied or cleared: applied once, on Return or on
    /// leaving the box, never again when the box is left after Return.
    private(set) var typed = false

    private func pressed(_ axis: StageAxis) {
        guard !isLocked else { return }
        self.axis = axis
        typed = false
        show("0")
    }

    private func dragged(_ axis: StageAxis, points: CGFloat, ended: Bool) {
        guard !isLocked else { return }
        let degrees = (Double(points) * Self.degreesPerPoint * 10).rounded() / 10
        typed = false
        show(GeometryControls.number(degrees))
        onTurn?(axis, degrees, ended)
    }

    func controlTextDidChange(_ obj: Notification) { typed = true }

    func controlTextDidEndEditing(_ obj: Notification) { commit() }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.cancelOperation(_:)) else { return false }
        // Esc leaves the picture as it is.
        typed = false
        show("0")
        field.currentEditor()?.selectAll(nil)
        return true
    }

    /// Typed degrees turn that much more about the box's axis (any finite amount; QLab 5 takes
    /// 400), once: the box keeps showing them, and leaving it after Return applies nothing more.
    func commit() {
        guard !isLocked, typed else { return }
        typed = false
        let text = field.stringValue.trimmingCharacters(in: .whitespaces)
        guard let v = Double(text), v.isFinite, abs(v) <= GeometryControls.turnLimit else {
            if !text.isEmpty, Double(text) == nil { onRefuse?(loc("inspector.geometry.notANumber")) }
            show("0")
            return
        }
        guard v != 0 else { return }
        onTurn?(axis, v, true)
    }

    var onRefuse: ((String) -> Void)?

    /// Shows 0 with nothing pending, while it is typed in too, and no button held down: a newly
    /// shown cue, a reset, Take Geometry from Target. The box's axis goes back to Z.
    func clear() {
        typed = false
        axis = .z
        show("0")
        for b in buttons { b.highlight(false) }
    }

    /// `text` in the box, in its editor too while it is typed in.
    private func show(_ text: String) {
        if let editor = field.currentEditor() {
            editor.string = text
            editor.selectAll(nil)
        }
        field.stringValue = text
    }
}

/// An axis button: a press picks its axis; a vertical drag on it turns about it (up positive).
final class AxisButton: NSButton {
    let axis: StageAxis
    var onPress: ((StageAxis) -> Void)?
    /// Points dragged up since the press; `ended` at the release.
    var onDrag: ((StageAxis, CGFloat, _ ended: Bool) -> Void)?
    private var from: NSPoint?

    init(axis: StageAxis) {
        self.axis = axis
        super.init(frame: .zero)
        title = axis.key.uppercased()
        bezelStyle = .rounded
        controlSize = .small
        font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .medium)
        widthAnchor.constraint(equalToConstant: 36).isActive = true
        setContentCompressionResistancePriority(.required, for: .horizontal)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override func mouseDown(with event: NSEvent) {
        guard isEnabled else { return }
        from = event.locationInWindow
        onPress?(axis)
        highlight(true)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let from else { return }
        onDrag?(axis, event.locationInWindow.y - from.y, false)
    }

    override func mouseUp(with event: NSEvent) {
        highlight(false)
        guard let start = from else { return }
        from = nil
        let moved = event.locationInWindow.y - start.y
        if moved != 0 { onDrag?(axis, moved, true) }
    }

    /// A drag by script (tests, scenarios): `points` up in steps, then the release.
    func drag(points: [CGFloat]) {
        onPress?(axis)
        for p in points.dropLast() { onDrag?(axis, p, false) }
        if let last = points.last { onDrag?(axis, last, true) }
    }
}
