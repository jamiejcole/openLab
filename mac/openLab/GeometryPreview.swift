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

/// A turn read as three angles in degrees about the stage's axes, as the Rotation fields show it:
/// X first, then Y, then Z, each about the stage's own axes (so Z, turned last, spins the picture
/// on the stage as it stands, as a turn about Z always did). Read from a turn, X and Z are in
/// (-180, 180] and Y in [-90, 90]; some turns have more than one such reading, and one turned edge
/// on about Y (Y at 90 or -90) reads X as 0, since there X and Z turn about the same line.
struct AxisAngles: Equatable {
    var x: Double = 0
    var y: Double = 0
    var z: Double = 0

    init(x: Double, y: Double, z: Double) {
        (self.x, self.y, self.z) = (x, y, z)
    }

    /// The angles of `o` (from its rotation matrix, so either sign of the quaternion reads the same).
    init(_ o: Orientation) {
        let q = o.normalized
        let (w, x, y, z) = (q.w, q.x, q.y, q.z)
        let r00 = 1 - 2 * (y * y + z * z)
        let r01 = 2 * (x * y - w * z)
        let r10 = 2 * (x * y + w * z)
        let r11 = 1 - 2 * (x * x + z * z)
        let r20 = 2 * (x * z - w * y)
        let r21 = 2 * (y * z + w * x)
        let r22 = 1 - 2 * (x * x + y * y)
        // cos Y from the two terms that keep it exact near edge on (asin would lose it there).
        let cosY = (r21 * r21 + r22 * r22).squareRoot()
        let degrees = 180 / Double.pi
        self.y = atan2(-r20, cosY) * degrees
        if cosY < Self.edgeOn {
            // Edge on: X and Z turn about the same line, so Z takes all of it. The error either
            // way is about the size of `edgeOn` radians, far below a tenth of a degree.
            self.x = 0
            self.z = atan2(-r01, r11) * degrees
        } else {
            self.x = atan2(r21, r22) * degrees
            self.z = atan2(r10, r00) * degrees
        }
    }

    /// Below this cos Y the reading is taken as edge on.
    static let edgeOn = 1e-8

    /// The turn: about X, then Y, then Z, each about the stage's axes.
    var orientation: Orientation { Orientation.about(.x, x).then(.about(.y, y)).then(.about(.z, z)) }

    subscript(axis: StageAxis) -> Double {
        get { [x, y, z][axis.rawValue] }
        set {
            switch axis {
            case .x: x = newValue
            case .y: y = newValue
            case .z: z = newValue
            }
        }
    }

    /// An angle as its field shows it: within (-180, 180], to a tenth of a degree.
    static func text(_ degrees: Double) -> String {
        guard degrees.isFinite else { return "0" }
        var d = degrees.truncatingRemainder(dividingBy: 360)
        if d > 180 { d -= 360 } else if d <= -180 { d += 360 }
        var tenths = (d * 10).rounded() / 10
        if tenths == -180 { tenths = 180 }
        return GeometryControls.number(tenths)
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

/// A Rotation row's three number fields, X, Y and Z (owner decision 2026-11-30; QLab 5 has axis
/// buttons, manual p. 213). Each field shows the cue's angle about its axis (`AxisAngles`, owner
/// decision 2026-12-01); a number typed in one sets that angle, the other two kept as they read,
/// and a vertical drag on one (up positive, about 0.22 degrees a point) changes it live from where
/// it was at the press, one undo step.
@MainActor
final class AxisRotationControl: NSObject, NSTextFieldDelegate {
    let fields: [GeometryField]
    /// The X, Y and Z names beside the fields.
    private(set) var labels: [NSTextField] = []
    let row: NSStackView
    /// Degrees a point of vertical drag turns.
    static let degreesPerPoint = 0.22
    /// Wide enough for "-179.9" (an angle read to a tenth) with the field's bezel.
    static let fieldWidth: CGFloat = 50
    /// A drag's or a typed field's new orientation; `ended` at its release (or the field's commit).
    var onTurn: ((Orientation, _ ended: Bool) -> Void)?
    var onHold: ((Bool) -> Void)?
    var onRefuse: ((String) -> Void)?
    var isLocked = false {
        didSet { for f in fields { f.isEnabled = !isLocked } }
    }
    /// The orientation the fields read: the cue's as last shown, or a drag's while it is under way.
    private(set) var orientation = Orientation.upright
    /// The cue's orientation as last shown (during a drag too).
    private var cueOrientation = Orientation.upright

    /// The field of `axis`.
    func field(_ axis: StageAxis) -> GeometryField { fields[axis.rawValue] }

    private func axis(of f: Any?) -> StageAxis? {
        fields.firstIndex { $0 === f as AnyObject }.flatMap { StageAxis(rawValue: $0) }
    }

    /// `spacing`: between one field and the next name.
    init(prefix: String, spacing: CGFloat = 2) {
        fields = StageAxis.allCases.map { _ in GeometryField() }
        row = NSStackView()
        super.init()
        for (f, axis) in zip(fields, StageAxis.allCases) {
            f.setAX("\(prefix)-rotation-\(axis.key)", label: loc("inspector.geometry.rotation.\(axis.key)"))
            f.toolTip = loc("inspector.geometry.rotation.\(axis.key).tip")
            f.delegate = self
            f.alignment = .right
            f.controlSize = .small
            f.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
            f.widthAnchor.constraint(equalToConstant: Self.fieldWidth).isActive = true
            f.setContentCompressionResistancePriority(.required, for: .horizontal)
            f.stringValue = "0"
            f.scrub = GeometryField.Scrub(
                step: Self.degreesPerPoint, range: -GeometryControls.turnLimit...GeometryControls.turnLimit,
                whole: false,
                start: { [weak self] in self?.pressed(axis) },
                moved: { [weak self] degrees in self?.dragged(axis, degrees: degrees) },
                ended: { [weak self] in self?.dragEnded() },
                began: { [weak self] in self?.begin() })
            let label = NSTextField(labelWithString: axis.key.uppercased())
            label.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .medium)
            label.textColor = .secondaryLabelColor
            label.setContentCompressionResistancePriority(.required, for: .horizontal)
            labels.append(label)
            let pair = NSStackView(views: [label, f])
            pair.spacing = 0
            pair.alignment = .firstBaseline
            row.addArrangedSubview(pair)
        }
        row.spacing = spacing
        row.alignment = .firstBaseline
    }

    /// Fields with text typed since it was last applied or dropped: applied once, on Return or on
    /// leaving the field, never again when it is left after Return.
    private var typed: Set<Int> = []
    /// A press on a field: the angles at the press (the other two kept while it drags), and the
    /// last turn it sent.
    private var press: (from: AxisAngles, last: Orientation?)?
    private var holding = false

    /// Shows `o`'s angles in every field with nothing typed in it. While a drag is under way its own
    /// turn is shown instead (an answer to an earlier move would set the fields back).
    func show(_ o: Orientation) {
        cueOrientation = o
        guard press == nil else { return }
        orientation = o
        let angles = AxisAngles(o)
        for a in StageAxis.allCases where !typed.contains(a.rawValue) { show(a, AxisAngles.text(angles[a])) }
    }

    /// Drops what was typed and not yet applied, and reads the angles again: a newly shown cue, a
    /// reset, Take Geometry from Target.
    func dropTyped() {
        typed = []
        show(orientation)
    }

    /// A press on the field of `axis`: the drag starts from its angle (nil: locked, nothing to drag).
    private func pressed(_ axis: StageAxis) -> Double? {
        guard !isLocked else { return nil }
        var from = AxisAngles(orientation)
        // A picture turned past edge on about Y reads X and Z near 180 and Y on the near side; the
        // same turn read the other way round has Y growing with the picture's turn, so up always
        // turns it on.
        if axis == .y, abs(from.x) > 90 { from = AxisAngles(x: from.x + 180, y: 180 - from.y, z: from.z + 180) }
        press = (from, nil)
        return from[axis]
    }

    private func dragged(_ axis: StageAxis, degrees: Double) {
        guard !isLocked, var angles = press?.from else { return }
        begin()
        angles[axis] = (degrees * 10).rounded() / 10
        let turned = angles.orientation
        press?.last = turned
        typed.remove(axis.rawValue)
        orientation = turned
        let read = AxisAngles(turned)
        for a in StageAxis.allCases { show(a, AxisAngles.text(read[a])) }
        onTurn?(turned, false)
    }

    private func dragEnded() {
        let last = press?.last
        press = nil
        // The closing turn goes out while the drag still holds its cue.
        // A press that turned nothing reads the cue as it is now.
        if let last { onTurn?(last, true) } else { show(cueOrientation) }
        if holding {
            holding = false
            onHold?(false)
        }
    }

    private func begin() {
        guard !isLocked, !holding else { return }
        holding = true
        onHold?(true)
    }

    /// Ends a drag under way, whichever field holds it.
    func endDrag() { for f in fields { f.endScrub() } }

    func controlTextDidChange(_ obj: Notification) {
        if let a = axis(of: obj.object) { typed.insert(a.rawValue) }
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        if let a = axis(of: obj.object) { commit(a) }
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        // Return commits and gives the field up, so the next press on it drags.
        guard selector == #selector(NSResponder.cancelOperation(_:)), let a = axis(of: control) else {
            return control.endTyping(by: selector)
        }
        // Esc leaves the picture as it is, the field reads its angle again and the keys go to the cue list.
        typed.remove(a.rawValue)
        _ = control.endTyping(by: selector)
        show(a, AxisAngles.text(AxisAngles(orientation)[a]))
        return true
    }

    /// Typed degrees set the angle about the field's axis, the other two as they read (any finite
    /// amount up to the turn limit, read back within (-180, 180]; QLab 5 takes 400), once: leaving
    /// the field after Return applies nothing more. The same turn again sends nothing. A number past
    /// the limit, or no number, is refused and the field reads the angle again.
    func commit(_ axis: StageAxis) {
        guard !isLocked, typed.contains(axis.rawValue) else { return }
        typed.remove(axis.rawValue)
        let text = field(axis).stringValue.trimmingCharacters(in: .whitespaces)
        guard let v = Double(text), v.isFinite, abs(v) <= GeometryControls.turnLimit else {
            if !text.isEmpty { onRefuse?(loc("inspector.geometry.notANumber")) }
            show(orientation)
            return
        }
        var angles = AxisAngles(orientation)
        angles[axis] = v
        let turned = angles.orientation
        guard !turned.near(orientation, tolerance: 1e-9) else {
            show(orientation)
            return
        }
        onTurn?(turned, true)
    }

    /// `text` in the field of `axis`, in its editor too while it is typed in.
    private func show(_ axis: StageAxis, _ text: String) {
        let f = field(axis)
        guard f.stringValue != text || f.currentEditor().map({ $0.string != text }) == true else { return }
        if let editor = f.currentEditor() {
            editor.string = text
            editor.selectAll(nil)
        }
        f.stringValue = text
    }
}
