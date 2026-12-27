// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A Video cue's geometry as the inspector shows it (VID-04; QLab 5 manual pp. 212-214): the
/// cue's kind fields, each its default when the kind lacks it (the engine's defaults).
struct VideoGeometry: Equatable {
    var fillStage = true
    var fillStyle = "fit"
    var translation = CGPoint.zero
    var scale = CGPoint(x: 1, y: 1)
    var scaleLocked = true
    var orientation = Orientation.upright
    /// Top, bottom, left, right, in picture pixels.
    var crop: [Double] = [0, 0, 0, 0]
    var anchor = CGPoint.zero
    var opacity: Double = 1
    var layer: Double = 1000
    var smooth = true

    static let styles = ["fit", "fill", "stretch"]
    /// Kind fields an edit may give only some parts of: each typed part goes alone, so two typed
    /// before the engine answers both hold (core's `merge_kind_fields`). `geometry` is a Fade
    /// cue's picture values, `path` its path.
    static let partialFields: Set<String> = ["translation", "scale", "anchor", "crop", "geometry", "path"]
    static let cropEdges = ["top", "bottom", "left", "right"]

    init() {}

    init(kind: JSONValue?) {
        guard let k = kind else { return }
        func pair(_ key: String, _ fallback: CGPoint) -> CGPoint {
            guard let x = k[key]?["x"]?.doubleValue, let y = k[key]?["y"]?.doubleValue else { return fallback }
            return CGPoint(x: x, y: y)
        }
        if case .bool(let b)? = k["fill_stage"] { fillStage = b }
        if let s = k["fill_style"]?.stringValue { fillStyle = s }
        translation = pair("translation", .zero)
        scale = pair("scale", CGPoint(x: 1, y: 1))
        if case .bool(let b)? = k["scale_locked"] { scaleLocked = b }
        orientation = Orientation(json: k["orientation"])
        crop = Self.cropEdges.map { k["crop"]?[$0]?.doubleValue ?? 0 }
        anchor = pair("anchor", .zero)
        opacity = k["opacity"]?.doubleValue ?? 1
        layer = k["layer"]?.doubleValue ?? 1000
        if case .bool(let b)? = k["smooth"] { smooth = b }
    }

    static func pairJSON(_ p: CGPoint) -> JSONValue { .object(["x": .double(p.x), "y": .double(p.y)]) }

    static func cropJSON(_ c: [Double]) -> JSONValue {
        .object(Dictionary(uniqueKeysWithValues: zip(cropEdges, c.map { JSONValue.double($0) })))
    }

    /// Where the anchor falls on the stage (stage pixels from its top left, y down).
    func anchorPoint(stage: CGSize) -> CGPoint {
        CGPoint(
            x: stage.width / 2 + anchor.x + translation.x, y: stage.height / 2 - (anchor.y + translation.y))
    }
}

extension Comparable {
    func clamped(to range: ClosedRange<Self>) -> Self { min(max(self, range.lowerBound), range.upperBound) }
}

/// What a Geometry tab's columns sit on: top-down, as a form reads.
final class GeometryFieldsView: InspectorPageContent {
    nonisolated override var isFlipped: Bool { true }
}

/// A one-point rule between a Geometry tab's columns, and under the left column's top rows.
final class GeometryRule: NSView {
    override func draw(_ dirtyRect: NSRect) {
        NSColor.separatorColor.setFill()
        bounds.fill()
    }
}

/// The Video cue's Geometry tab's controls. Typed values and choices go out through `onEdit` as kind
/// fields; a preview drag, a scroll and a rotation drag send each move with one coalesce key, so
/// each is one undo step.
@MainActor
final class GeometryControls: NSObject, NSTextFieldDelegate {
    let modePopup = NSPopUpButton()
    let stylePopup = NSPopUpButton()
    let layerField = GeometryField()
    let layerStepper = NSStepper()
    let opacityField = GeometryField()
    let opacityReset = GeometryControls.resetButton("opacity")
    let smoothCheck = NSButton(checkboxWithTitle: loc("inspector.geometry.smooth"), target: nil, action: nil)
    let xField = GeometryField()
    let yField = GeometryField()
    let positionReset = GeometryControls.resetButton("position")
    let scaleXField = GeometryField()
    let scaleYField = GeometryField()
    let scaleLock = NSButton()
    let scaleReset = GeometryControls.resetButton("scale")
    let rotation = AxisRotationControl(prefix: "inspector-geometry")
    let rotationReset = GeometryControls.resetButton("rotation")
    let cropFields: [GeometryField] = VideoGeometry.cropEdges.map { _ in GeometryField() }
    let cropReset = GeometryControls.resetButton("crop")
    let anchorXField = GeometryField()
    let anchorYField = GeometryField()
    let anchorReset = GeometryControls.resetButton("anchor")
    let thumbnail = GeometryThumbnail()
    /// The file whose frame the thumbnail holds or is being read for, so a render that keeps the
    /// file reads nothing.
    var shownMedia: String?
    /// The cue drawn last: a newly shown one drops what was typed in the rotation fields.
    var shownCue: ModelID?
    /// The scroll view the two columns sit in (set when the tab is built).
    weak var scroll: NSScrollView?
    /// The least width the preview keeps before it is hidden (Q869).
    static let thumbnailLeast: CGFloat = 96
    /// The columns' widths (QLab 5: 185 and 300 points, fixed; only the preview changes).
    static let leftWidth: CGFloat = 185
    static let middleWidth: CGFloat = 300
    /// The rows only custom mode has, and the style row only fill-stage mode has.
    var customRows: [NSView] = []
    var styleRow: NSView?

    /// Sends kind fields; `coalesce` joins a drag's moves into one undo step.
    var onEdit: (([String: JSONValue], _ coalesce: String?) -> Void)?
    /// Says why a typed value was not taken.
    var onRefuse: ((String) -> Void)? {
        didSet { rotation.onRefuse = onRefuse }
    }
    /// A preview or rotation drag begins or ends: the inspector pins the cue it began on.
    var onHold: ((Bool) -> Void)? {
        didSet {
            thumbnail.onHold = onHold
            rotation.onHold = onHold
        }
    }
    private(set) var shown = VideoGeometry()
    /// The field being typed in: a redraw leaves its text alone.
    private var typing: NSTextField?
    private var drags = 0
    private var scrubbing = false
    private var scrollGesture: (key: Int, last: Date)?
    var isLocked = false {
        didSet {
            for c in controls { c.isEnabled = !isLocked }
            rotation.isLocked = isLocked
            thumbnail.isLocked = isLocked
            if isLocked { thumbnail.endDrag() }
        }
    }

    var numberFields: [NSTextField] {
        [layerField, opacityField, xField, yField, scaleXField, scaleYField, anchorXField, anchorYField] + cropFields
    }

    var controls: [NSControl] {
        numberFields + [
            modePopup, stylePopup, layerStepper, smoothCheck, scaleLock, opacityReset, positionReset, scaleReset,
            rotationReset, cropReset, anchorReset,
        ]
    }

    static func resetButton(_ what: String) -> NSButton {
        let b = NSButton()
        b.bezelStyle = .inline
        b.isBordered = false
        b.image = NSImage(
            systemSymbolName: "arrow.counterclockwise",
            accessibilityDescription: loc("inspector.geometry.reset.\(what)"))
        b.imagePosition = .imageOnly
        b.toolTip = loc("inspector.geometry.reset.\(what)")
        b.setAX("inspector-geometry-\(what)-reset", label: loc("inspector.geometry.reset.\(what)"))
        b.setContentHuggingPriority(.required, for: .horizontal)
        b.setContentCompressionResistancePriority(.required, for: .horizontal)
        return b
    }

    override init() {
        super.init()
        modePopup.setAX("inspector-geometry-mode", label: loc("inspector.geometry.mode"))
        for key in ["fill", "custom"] {
            modePopup.addItem(withTitle: loc("inspector.geometry.mode.\(key)"))
        }
        stylePopup.setAX("inspector-geometry-style", label: loc("inspector.geometry.style"))
        for key in VideoGeometry.styles { stylePopup.addItem(withTitle: loc("inspector.geometry.style.\(key)")) }
        smoothCheck.setAX("inspector-geometry-smooth", label: loc("inspector.geometry.smooth"))
        scaleLock.setAX("inspector-geometry-scale-lock", label: loc("inspector.geometry.scaleLock"))
        scaleLock.bezelStyle = .inline
        scaleLock.isBordered = false
        scaleLock.imagePosition = .imageOnly
        scaleLock.setButtonType(.toggle)
        scaleLock.toolTip = loc("inspector.geometry.scaleLock")
        layerStepper.setAX("inspector-geometry-layer-stepper", label: loc("inspector.geometry.layer"))
        layerStepper.minValue = 0
        layerStepper.maxValue = 1000
        layerStepper.increment = 1
        layerStepper.controlSize = .small
        thumbnail.setAX("inspector-geometry-thumbnail", label: loc("inspector.geometry.thumbnail"))
        thumbnail.setAccessibilityElement(true)
        thumbnail.setAccessibilityRole(.image)
        let ids: [(NSTextField, String)] = [
            (layerField, "layer"), (opacityField, "opacity"), (xField, "x"), (yField, "y"), (scaleXField, "scale-x"),
            (scaleYField, "scale-y"), (anchorXField, "anchor-x"), (anchorYField, "anchor-y"),
        ]
        for (f, id) in ids {
            f.setAX("inspector-geometry-\(id)", label: loc("inspector.geometry.field.\(id)"))
            f.toolTip = loc("inspector.geometry.field.\(id)")
        }
        for (f, edge) in zip(cropFields, VideoGeometry.cropEdges) {
            f.setAX("inspector-geometry-crop-\(edge)", label: loc("inspector.geometry.crop.\(edge)"))
            f.toolTip = loc("inspector.geometry.crop.\(edge)")
        }
        // Dragging up and down: a pixel or a percent a point, a hundredth of a scale a point.
        for f in [opacityField, xField, yField, anchorXField, anchorYField] + cropFields {
            makeDraggable(f, step: 1)
        }
        for f in [scaleXField, scaleYField] { makeDraggable(f, step: 0.01) }
        for f in numberFields {
            f.delegate = self
            f.alignment = .right
            f.controlSize = .small
            f.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
            f.widthAnchor.constraint(equalToConstant: f === layerField ? 70 : 56).isActive = true
            f.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
        for p in [modePopup, stylePopup] {
            p.controlSize = .small
            p.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        smoothCheck.controlSize = .small
        smoothCheck.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        for c in controls where !(c is NSTextField) {
            c.target = self
            c.action = #selector(chosen(_:))
        }
        thumbnail.onDrag = { [weak self] moved, ended in self?.dragged(to: moved, ended: ended) }
        thumbnail.onScale = { [weak self] scale in self?.scrolled(to: scale) }
        rotation.onTurn = { [weak self] orientation, ended in self?.turned(orientation, ended: ended) }
    }

    // MARK: Showing

    /// Shows `g` for a picture of `picture` pixels (nil: not probed yet) on a stage of `stage`
    /// pixels (nil: none). A field being typed in keeps its text.
    func render(_ g: VideoGeometry, stage: CGSize?, picture: CGSize?) {
        shown = g
        modePopup.selectItem(at: g.fillStage ? 0 : 1)
        stylePopup.selectItem(at: VideoGeometry.styles.firstIndex(of: g.fillStyle) ?? 0)
        smoothCheck.state = g.smooth ? .on : .off
        scaleLock.state = g.scaleLocked ? .on : .off
        scaleLock.image = NSImage(
            systemSymbolName: g.scaleLocked ? "lock" : "lock.open",
            accessibilityDescription: loc("inspector.geometry.scaleLock"))
        layerStepper.doubleValue = g.layer
        let texts: [(NSTextField, String)] =
            [
                (layerField, Self.layerText(g.layer)), (opacityField, Self.number((g.opacity * 100).rounded())),
                (xField, Self.number(g.translation.x)), (yField, Self.number(g.translation.y)),
                (scaleXField, Self.number(g.scale.x)), (scaleYField, Self.number(g.scale.y)),
                (anchorXField, Self.number(g.anchor.x)), (anchorYField, Self.number(g.anchor.y)),
            ] + zip(cropFields, g.crop.map(Self.number)).map { ($0, $1) }
        for (f, text) in texts where f !== typing && f.stringValue != text { f.stringValue = text }
        for r in customRows { r.isHidden = g.fillStage }
        styleRow?.isHidden = !g.fillStage
        thumbnail.stage = stage ?? CGSize(width: 1920, height: 1080)
        thumbnail.hasStage = stage != nil
        thumbnail.picture = picture
        thumbnail.geometry = g
        rotation.show(g.orientation)
    }

    /// The range a field takes, as the engine enforces it (core `video_geometry.rs`; the app's
    /// `testEachGeometryRangeIsTheEnginesAtBothEnds` sends each end and just past it to the real
    /// engine, so the two cannot drift apart), and the line that says so when a value is not.
    struct FieldRange {
        let range: ClosedRange<Double>
        let whole: Bool
        let message: String

        func allows(_ v: Double) -> Bool { range.contains(v) && (!whole || v.rounded() == v) }
    }

    static let position = FieldRange(range: -65536...65536, whole: false, message: "inspector.geometry.range.position")
    /// A drag on a scale field stops here going down: small and drawn, not 0 (nothing) or negative.
    static let scaleDragFloor = 0.01
    static let scaleRange = FieldRange(range: -100...100, whole: false, message: "inspector.geometry.range.scale")
    /// A Fade's single-axis turn (core `MAX_ROTATION`).
    static let rotationRange = FieldRange(
        range: -100_000...100_000, whole: false, message: "inspector.geometry.range.rotation")
    /// The most one typed or dragged turn may be.
    static let turnLimit = 100_000.0
    static let cropRange = FieldRange(range: 0...16384, whole: false, message: "inspector.geometry.range.crop")
    static let anchorRange = FieldRange(range: -65536...65536, whole: false, message: "inspector.geometry.range.anchor")
    /// In percent, as the field shows it (the engine's 0 to 1).
    static let opacityRange = FieldRange(range: 0...100, whole: false, message: "inspector.geometry.range.opacity")
    static let layerRange = FieldRange(range: 0...1000, whole: true, message: "inspector.geometry.range.layer")

    func range(of f: NSTextField) -> FieldRange? {
        switch f {
        case layerField: return Self.layerRange
        case opacityField: return Self.opacityRange
        case xField, yField: return Self.position
        case scaleXField, scaleYField: return Self.scaleRange
        case anchorXField, anchorYField: return Self.anchorRange
        default: return cropFields.contains { $0 === f } ? Self.cropRange : nil
        }
    }

    /// A number as a field shows it: up to three decimals, trailing zeros dropped.
    nonisolated static func number(_ v: Double) -> String {
        guard v.isFinite else { return "" }
        var text = String(format: "%.3f", v)
        while text.hasSuffix("0") { text.removeLast() }
        if text.hasSuffix(".") { text.removeLast() }
        return text == "-0" ? "0" : text
    }

    /// The layer as its field shows it: the top and bottom layers by name (QLab 5 p. 213).
    nonisolated static func layerText(_ layer: Double) -> String {
        switch layer {
        case 1000: return loc("inspector.geometry.layer.top")
        case 0: return loc("inspector.geometry.layer.bottom")
        default: return number(layer)
        }
    }

    /// A typed layer: a whole number, or the top or bottom layer by name.
    nonisolated static func parseLayer(_ text: String) -> Double? {
        let t = text.trimmingCharacters(in: .whitespaces)
        if t.caseInsensitiveCompare(loc("inspector.geometry.layer.top")) == .orderedSame { return 1000 }
        if t.caseInsensitiveCompare(loc("inspector.geometry.layer.bottom")) == .orderedSame { return 0 }
        return Double(t)
    }

    // MARK: Editing

    func controlTextDidBeginEditing(_ obj: Notification) {
        typing = obj.object as? NSTextField
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        guard let f = obj.object as? NSTextField else { return }
        if typing === f { typing = nil }
        commit(f)
    }

    /// Esc puts the shown value back and gives the keys to the cue list, as in the other boxes.
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.cancelOperation(_:)) else {
            // Return commits and gives the field up, so the next press on it drags.
            return control.endTyping(by: selector)
        }
        typing = nil
        _ = control.endTyping(by: selector)
        render(shown, stage: thumbnail.stage, picture: thumbnail.picture)
        return true
    }

    /// Sends what `f` holds when it differs from what is shown; text that is not a number is not
    /// sent and the shown value comes back. A value outside its field's range (`FieldRange`, the
    /// engine's) is not sent either: the message line says the range.
    func commit(_ f: NSTextField) {
        guard !isLocked else { return }
        let text = f.stringValue.trimmingCharacters(in: .whitespaces)
        let g = shown
        let value = f === layerField ? Self.parseLayer(text) : Double(text)
        guard var v = value, v.isFinite else {
            // An emptied field is no change; other text is said to be no number.
            if !text.isEmpty { onRefuse?(loc("inspector.geometry.notANumber")) }
            render(g, stage: thumbnail.stage, picture: thumbnail.picture)
            return
        }
        // Whole percents, as QLab 5 takes them (findings: 12.5 becomes 13).
        if f === opacityField { v = v.rounded() }
        if let range = range(of: f), !range.allows(v) {
            onRefuse?(loc(range.message))
            render(g, stage: thumbnail.stage, picture: thumbnail.picture)
            return
        }
        let fields = fields(for: f, value: v, in: g)
        if fields.isEmpty {
            render(g, stage: thumbnail.stage, picture: thumbnail.picture)
            return
        }
        onEdit?(fields, nil)
    }

    /// The kind fields that make `f` read `v` (a value already in range), none when it does.
    func fields(for f: NSTextField, value v: Double, in g: VideoGeometry) -> [String: JSONValue] {
        var fields: [String: JSONValue] = [:]
        switch f {
        case layerField where v != g.layer:
            fields["layer"] = v.rounded() == v ? .int(Int64(v)) : .double(v)
        case opacityField where v / 100 != g.opacity:
            fields["opacity"] = .double(v / 100)
        case xField where v != g.translation.x:
            fields["translation"] = .object(["x": .double(v)])
        case yField where v != g.translation.y:
            fields["translation"] = .object(["y": .double(v)])
        case scaleXField where v != g.scale.x || (g.scaleLocked && v != g.scale.y):
            fields["scale"] = g.scaleLocked ? VideoGeometry.pairJSON(CGPoint(x: v, y: v)) : .object(["x": .double(v)])
        case scaleYField where v != g.scale.y || (g.scaleLocked && v != g.scale.x):
            fields["scale"] = g.scaleLocked ? VideoGeometry.pairJSON(CGPoint(x: v, y: v)) : .object(["y": .double(v)])
        case anchorXField where v != g.anchor.x:
            fields["anchor"] = .object(["x": .double(v)])
        case anchorYField where v != g.anchor.y:
            fields["anchor"] = .object(["y": .double(v)])
        default:
            if let i = cropFields.firstIndex(where: { $0 === f }), v != g.crop[i] {
                fields["crop"] = .object([VideoGeometry.cropEdges[i]: .double(v)])
            }
        }
        return fields
    }

    // MARK: Dragging a field

    /// The value of `f` as the model holds it, for a drag to start from.
    func value(of f: NSTextField, in g: VideoGeometry) -> Double? {
        switch f {
        case opacityField: return (g.opacity * 100).rounded()
        case xField: return g.translation.x
        case yField: return g.translation.y
        case scaleXField: return g.scale.x
        case scaleYField: return g.scale.y
        case anchorXField: return g.anchor.x
        case anchorYField: return g.anchor.y
        default: return cropFields.firstIndex { $0 === f }.map { g.crop[$0] }
        }
    }

    /// Makes `f` change by dragging up and down (live, one undo step per drag, held by `onHold`).
    private func makeDraggable(_ f: GeometryField, step: Double) {
        let range = (self.range(of: f))?.range
        f.scrub = GeometryField.Scrub(
            step: step, range: range, whole: f === opacityField,
            start: { [weak self, weak f] in
                guard let self, let f, !self.isLocked, self.typing == nil else { return nil }
                return self.value(of: f, in: self.shown)
            },
            moved: { [weak self, weak f] v in
                guard let self, let f else { return }
                self.scrubbed(f, to: v)
            },
            ended: { [weak self] in self?.endScrub() },
            began: { [weak self] in self?.beginScrub() },
            floor: [scaleXField, scaleYField].contains { $0 === f } ? GeometryControls.scaleDragFloor : nil)
    }

    /// A press on a draggable field takes the drag's hold.
    private func beginScrub() {
        guard !isLocked, !scrubbing else { return }
        scrubbing = true
        onHold?(true)
    }

    /// A drag's move: the value goes out at once (one coalesce key per drag), the field and the
    /// preview follow it.
    func scrubbed(_ f: NSTextField, to value: Double) {
        guard !isLocked else { return }
        beginScrub()
        let fields = fields(for: f, value: value, in: shown)
        guard !fields.isEmpty else { return }
        onEdit?(fields, "geometry:scrub:\(InspectorViewController.launchToken):\(drags)")
    }

    /// The drag ended: the next one is its own undo step.
    func endScrub() {
        guard scrubbing else { return }
        scrubbing = false
        drags += 1
        onHold?(false)
    }

    /// Ends a drag under way, whatever field holds it.
    func endScrubbing() {
        for f in numberFields { (f as? GeometryField)?.endScrub() }
        rotation.endDrag()
    }

    @objc func chosen(_ sender: NSControl) {
        guard !isLocked else { return }
        let g = shown
        let d = VideoGeometry()
        var fields: [String: JSONValue] = [:]
        // A reset drops a typed angle not yet applied, whether or not the picture was turned.
        if sender === rotationReset { rotation.dropTyped() }
        switch sender {
        case modePopup:
            let fill = modePopup.indexOfSelectedItem == 0
            if fill != g.fillStage { fields["fill_stage"] = .bool(fill) }
        case stylePopup:
            let i = stylePopup.indexOfSelectedItem
            if VideoGeometry.styles.indices.contains(i), VideoGeometry.styles[i] != g.fillStyle {
                fields["fill_style"] = .string(VideoGeometry.styles[i])
            }
        case layerStepper:
            let v = layerStepper.doubleValue.rounded().clamped(to: 0...1000)
            if v != g.layer { fields["layer"] = .int(Int64(v)) }
        case smoothCheck:
            fields["smooth"] = .bool(smoothCheck.state == .on)
        case scaleLock:
            fields["scale_locked"] = .bool(!g.scaleLocked)
        case opacityReset where g.opacity != d.opacity:
            fields["opacity"] = .double(d.opacity)
        case positionReset where g.translation != d.translation:
            fields["translation"] = VideoGeometry.pairJSON(d.translation)
        case scaleReset where g.scale != d.scale:
            fields["scale"] = VideoGeometry.pairJSON(d.scale)
        case rotationReset where g.orientation != d.orientation:
            fields["orientation"] = d.orientation.json
        case cropReset where g.crop != d.crop:
            fields["crop"] = VideoGeometry.cropJSON(d.crop)
        case anchorReset where g.anchor != d.anchor:
            fields["anchor"] = VideoGeometry.pairJSON(d.anchor)
        default: break
        }
        if fields.isEmpty {
            render(g, stage: thumbnail.stage, picture: thumbnail.picture)
            return
        }
        onEdit?(fields, nil)
    }

    /// A preview drag's move: the position fields follow at once, and every move of one drag
    /// shares a coalesce key, so the drag is one undo step.
    func dragged(to moved: CGPoint, ended: Bool) {
        guard !isLocked else { return }
        if shown.translation == moved, !ended { return }
        var g = shown
        g.translation = moved
        render(g, stage: thumbnail.stage, picture: thumbnail.picture)
        onEdit?(
            ["translation": VideoGeometry.pairJSON(moved)],
            "geometry:drag:\(InspectorViewController.launchToken):\(drags)")
        if ended { drags += 1 }
    }

    /// A scroll on the preview: the scale, one undo step per burst of scrolling.
    func scrolled(to scale: CGPoint) {
        guard !isLocked else { return }
        let now = Date()
        if scrollGesture.map({ now.timeIntervalSince($0.last) > 0.5 }) ?? true {
            drags += 1
            scrollGesture = (drags, now)
        } else {
            scrollGesture?.last = now
        }
        var g = shown
        g.scale = scale
        render(g, stage: thumbnail.stage, picture: thumbnail.picture)
        onEdit?(
            ["scale": VideoGeometry.pairJSON(scale)],
            "geometry:scroll:\(InspectorViewController.launchToken):\(scrollGesture?.key ?? 0)")
    }

    /// A rotation drag's move, or a typed angle: the picture's new orientation; a drag's moves are
    /// one undo step.
    func turned(_ orientation: Orientation, ended: Bool) {
        guard !isLocked else { return }
        var g = shown
        g.orientation = orientation
        render(g, stage: thumbnail.stage, picture: thumbnail.picture)
        onEdit?(["orientation": g.orientation.json], "geometry:turn:\(InspectorViewController.launchToken):\(drags)")
        if ended { drags += 1 }
    }
}

extension InspectorViewController {
    /// The Geometry tab (QLab 5 manual pp. 212-214; UI map `inspector.video.geometry`, its demo
    /// captures): three columns as QLab lays them out. Left: mode over layer, and in custom mode
    /// the crop as four boxes in a cross. Middle: opacity, its reset and smoothing; under them the
    /// style (fill stage) or translation, scale with its lock, rotation's X, Y and Z fields and anchor,
    /// each with a reset (custom). Right: the preview, taking what is left.
    func geometryTab() -> NSTabViewItem {
        let g = geometry
        g.onEdit = { [weak self] fields, coalesce in self?.sendGeometry(fields, coalesce: coalesce) }
        g.onRefuse = { [weak self] message in self?.showRefusal(message) }
        g.onHold = { [weak self] on in self?.gestureHold(on) }
        let percent = GeometryColumns.label("inspector.geometry.percent")
        percent.alignment = .left
        let layerLine = GeometryColumns.line([g.layerField, g.layerStepper])
        let left = NSGridView(views: [
            [GeometryColumns.label("inspector.geometry.mode"), g.modePopup],
            [GeometryColumns.label("inspector.geometry.layer"), layerLine],
        ])
        g.modePopup.widthAnchor.constraint(equalToConstant: 94).isActive = true
        // Crop, custom mode only: a cross of top, left and right, bottom, the top and bottom boxes
        // centred over the gap between left and right, the reset beside the bottom box.
        let cropRule = GeometryRule()
        let crop = GeometryColumns.cross(
            top: g.cropFields[0], left: g.cropFields[2], right: g.cropFields[3], bottom: g.cropFields[1],
            reset: g.cropReset)
        let cropLabel = GeometryColumns.label("inspector.geometry.crop")
        let cropRow = NSStackView(views: [cropLabel, crop])
        cropRow.alignment = .centerY
        cropRow.spacing = 8
        let leftColumn = GeometryColumns.stack([left, cropRule, cropRow])
        cropRule.heightAnchor.constraint(equalToConstant: 1).isActive = true
        cropRule.widthAnchor.constraint(equalTo: leftColumn.widthAnchor).isActive = true
        let opacityLine = GeometryColumns.line([g.opacityField, percent, g.opacityReset, g.smoothCheck])
        let middle = NSGridView(views: [
            [GeometryColumns.label("inspector.geometry.opacity"), opacityLine],
            [GeometryColumns.label("inspector.geometry.style"), g.stylePopup],
            [
                GeometryColumns.label("inspector.geometry.position"),
                GeometryColumns.line([g.xField, g.yField, g.positionReset]),
            ],
            [
                GeometryColumns.label("inspector.geometry.scale"),
                GeometryColumns.line([g.scaleXField, g.scaleLock, g.scaleYField, g.scaleReset]),
            ],
            [
                GeometryColumns.label("inspector.geometry.rotation"),
                GeometryColumns.line([g.rotation.row, g.rotationReset]),
            ],
            [
                GeometryColumns.label("inspector.geometry.anchor"),
                GeometryColumns.line([g.anchorXField, g.anchorYField, g.anchorReset]),
            ],
        ])
        g.stylePopup.widthAnchor.constraint(equalToConstant: 88).isActive = true
        for grid in [left, middle] {
            grid.rowSpacing = 12
            grid.columnSpacing = 8
            grid.rowAlignment = .firstBaseline
            grid.column(at: 0).xPlacement = .trailing
        }
        middle.column(at: 0).width = 78
        left.column(at: 0).width = 58
        let rows = (0..<middle.numberOfRows).map { middle.row(at: $0) }
        let styleGridRow = rows[1]
        let customGridRows = Array(rows[2...])
        let fields = GeometryColumns.build(
            left: leftColumn, middle: middle, preview: g.thumbnail, root: "inspector-geometry",
            leftWidth: GeometryControls.leftWidth, middleWidth: GeometryControls.middleWidth)
        g.scroll = fields.scroll
        // A grid row hides its views but keeps its height; the row itself is hidden instead.
        g.styleRow = RowHider(rows: [styleGridRow])
        g.customRows = [RowHider(rows: customGridRows), cropRule, cropRow]
        let item = NSTabViewItem(identifier: "geometry")
        item.label = loc("inspector.tab.geometry")
        item.view = fields.view
        return item
    }

    /// A Video cue's geometry: the cue as edits see it (an unanswered edit included, so a drag
    /// shows where it is), its stage's size and its picture's, as probed.
    func renderGeometry(_ cue: Cue, model: WorkspaceModel) {
        guard cue.hasPicture else {
            mediaFrameTask?.cancel()
            mediaFrameTask = nil
            geometry.shownMedia = nil
            return
        }
        let stageID = cue.raw["kind"]?["stage"]?.stringValue
        let stage = model.stages.first { $0.id.raw == stageID }.flatMap { s -> CGSize? in
            guard let w = s.raw["width"]?.doubleValue, let h = s.raw["height"]?.doubleValue else { return nil }
            return CGSize(width: w, height: h)
        }
        let text = cue.kindType == "text" ? TextSpec(kind: cue.raw["kind"]) : nil
        let picture =
            text.map { $0.pictureSize() }
            ?? store.mediaDurations[cue.id]?.picture.map { CGSize(width: $0.width, height: $0.height) }
        if geometry.shownCue != cue.id {
            geometry.shownCue = cue.id
            geometry.rotation.dropTyped()
        }
        geometry.render(VideoGeometry(kind: cue.raw["kind"]), stage: stage, picture: picture)
        // A picture not probed yet (no file, missing) is drawn as the stage's shape, named.
        if picture == nil, let stage { geometry.thumbnail.picture = stage }
        geometry.thumbnail.label = previewLabel(cue)
        geometry.isLocked = isLocked
        if let text {
            // No file to read: the preview is the text drawn.
            mediaFrameTask?.cancel()
            mediaFrameTask = nil
            geometry.shownMedia = nil
            geometry.thumbnail.image = text.image()
        } else {
            loadMediaFrame(for: cue, into: geometry.thumbnail, shown: \.geometry.shownMedia)
        }
    }

    /// What stands in a preview for a picture that is not here: the cue's name, and in another computer's show
    /// its file's, whose place there is not told.
    func previewLabel(_ cue: Cue) -> String {
        guard store.isRemote, let media = cue.raw["kind"]?["media"]?.stringValue, !media.isEmpty else {
            return cue.displayName
        }
        return (RemoteText.fileName(media) as NSString).lastPathComponent
    }

    /// The Geometry tab is the one shown.
    var geometryTabShown: Bool {
        ["geometry", "fadeGeometry"].contains(tabView.selectedTabViewItem?.identifier as? String)
    }

    /// A volume the engine reports as not answering: its files are not opened for a picture.
    var mediaVolumeStalled: Bool {
        (store.warnings + store.runtimeWarnings).contains {
            let code = $0.json["code"]?.stringValue
            return code == "media_volume_not_responding" || code == "media_watch_stopped"
        }
    }

    /// The cue's media for a Geometry preview: read only while a Geometry tab is shown, when the
    /// shown file changes, on a queue of its own and never from a volume known to be stalled; a
    /// read for a file no longer shown is cancelled and never drawn. Until it is in (or when it
    /// cannot be read) the preview draws the picture's outline alone.
    func loadMediaFrame(
        for cue: Cue, into thumbnail: GeometryThumbnail,
        shown: ReferenceWritableKeyPath<InspectorViewController, String?>
    ) {
        guard geometryTabShown else { return }
        // Another computer's file is not here, and a file of the same path would be another.
        if store.isRemote { return loadRemoteStill(for: cue, into: thumbnail, shown: shown) }
        let media = cue.raw["kind"]?["media"]?.stringValue
        let url = CueRowMenu.mediaURL(media, showPath: store.document?.path)
        let probe = store.mediaDurations[cue.id]?.picture
        let still = probe?.type == "still"
        let key = probe != nil ? url.map { "\($0.path)|\(still)" } : nil
        guard key != self[keyPath: shown] else { return }
        mediaFrameTask?.cancel()
        mediaFrameTask = nil
        self[keyPath: shown] = key
        thumbnail.image = nil
        guard let key, let url, !mediaVolumeStalled else { return }
        mediaFrameTask = Task { @MainActor [weak self, weak thumbnail] in
            let image = await MediaFrame.load(url: url, still: still)
            guard !Task.isCancelled, let self, self[keyPath: shown] == key else { return }
            thumbnail?.image = image
        }
    }

    /// Sends geometry fields for the shown Video cue, or during a drag the cue the drag began on
    /// whatever is selected now: one undo step each, a drag's moves one.
    func sendGeometry(_ fields: [String: JSONValue], coalesce: String?) {
        guard let cue = cueForKindEdit, cue.hasPicture else { return }
        // A refusal is said until the next accepted edit.
        messageLabel.stringValue = ""
        send(
            .setProperty(cue.id, .kindFields(fields)), cue: cue.id,
            key: "geometry.\(fields.keys.sorted().joined(separator: ","))", revert: [], coalesce: coalesce,
            refusedAs: loc("inspector.geometry.refused"))
        // Shown with the edit before the engine answers, so the next field typed (y after x)
        // builds on it, not on the value the model still holds.
        if let cue = cueForKindEdit, let model = store.model { renderGeometry(cue, model: model) }
    }
}

/// Grid rows shown or hidden together (an `NSGridRow` is no view).
final class RowHider: NSView {
    let rows: [NSGridRow]
    init(rows: [NSGridRow]) {
        self.rows = rows
        super.init(frame: .zero)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    override var isHidden: Bool {
        get { rows.first?.isHidden ?? true }
        set { for r in rows { r.isHidden = newValue } }
    }
}

/// How a Geometry tab is laid out (the Video cue's and the Fade cue's): a left and a middle column
/// of fixed widths with a rule between them, scrolled together when the tab is too short or
/// narrow, and the preview to their right taking the rest of the width, hidden when under its
/// least width (Q869).
@MainActor
enum GeometryColumns {
    struct Built {
        let view: NSView
        let scroll: NSScrollView
    }

    static func label(_ key: String) -> NSTextField {
        let l = NSTextField(labelWithString: loc(key))
        l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        l.textColor = .secondaryLabelColor
        l.alignment = .right
        l.setContentCompressionResistancePriority(.required, for: .horizontal)
        return l
    }

    static func line(_ views: [NSView]) -> NSStackView {
        let s = NSStackView(views: views)
        s.spacing = 4
        s.alignment = .firstBaseline
        return s
    }

    /// Four boxes in a cross: `left` and `right` side by side, `top` over and `bottom` under the
    /// gap between them, `reset` just right of `bottom` (never moving it off centre).
    static func cross(top: NSView, left: NSView, right: NSView, bottom: NSView, reset: NSView) -> NSView {
        let cross = NSView()
        for v in [top, left, right, bottom, reset] {
            v.translatesAutoresizingMaskIntoConstraints = false
            cross.addSubview(v)
        }
        let (gap, line): (CGFloat, CGFloat) = (6, 3)
        NSLayoutConstraint.activate([
            left.leadingAnchor.constraint(equalTo: cross.leadingAnchor),
            right.leadingAnchor.constraint(equalTo: left.trailingAnchor, constant: gap),
            right.trailingAnchor.constraint(equalTo: cross.trailingAnchor),
            right.widthAnchor.constraint(equalTo: left.widthAnchor),
            top.centerXAnchor.constraint(equalTo: cross.centerXAnchor),
            bottom.centerXAnchor.constraint(equalTo: cross.centerXAnchor),
            reset.leadingAnchor.constraint(equalTo: bottom.trailingAnchor, constant: 4),
            reset.trailingAnchor.constraint(lessThanOrEqualTo: cross.trailingAnchor),
            top.topAnchor.constraint(equalTo: cross.topAnchor),
            left.topAnchor.constraint(equalTo: top.bottomAnchor, constant: line),
            right.centerYAnchor.constraint(equalTo: left.centerYAnchor),
            bottom.topAnchor.constraint(equalTo: left.bottomAnchor, constant: line),
            bottom.bottomAnchor.constraint(equalTo: cross.bottomAnchor),
            reset.centerYAnchor.constraint(equalTo: bottom.centerYAnchor),
        ])
        return cross
    }

    static func stack(_ views: [NSView]) -> NSStackView {
        let s = NSStackView(views: views)
        s.orientation = .vertical
        s.alignment = .leading
        s.spacing = 12
        return s
    }

    /// `left` (its foot, if any, pinned to the bottom of the visible tab) and `middle` side by side
    /// at their widths in a scroll view, `preview` beyond them.
    static func build(
        left: NSView, foot: NSView? = nil, middle: NSView, preview: NSView, root: String, leftWidth: CGFloat,
        middleWidth: CGFloat
    ) -> Built {
        let fields = GeometryFieldsView()
        let rule = GeometryRule()
        let edge = GeometryRule()
        for v in [left, rule, middle] {
            v.translatesAutoresizingMaskIntoConstraints = false
            fields.addSubview(v)
        }
        let scroll = NSScrollView()
        scroll.setAX("\(root)-scroll")
        scroll.documentView = fields
        scroll.hasVerticalScroller = true
        scroll.hasHorizontalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.borderType = .noBorder
        let content = GeometryContainer()
        content.preview = preview
        for v in [scroll, edge, preview] as [NSView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            content.addSubview(v)
        }
        fields.translatesAutoresizingMaskIntoConstraints = false
        let clip = scroll.contentView
        let width = leftWidth + middleWidth + 1
        // The fields fill the visible height (the foot sits at its bottom) unless they need more. Weaker than the
        // inspector's own height (300), so the fields never hold the inspector open: dragged to its least height,
        // the fields scroll.
        let tall = fields.heightAnchor.constraint(equalTo: clip.heightAnchor)
        tall.priority = NSLayoutConstraint.Priority(250)
        var constraints = [
            fields.topAnchor.constraint(equalTo: clip.topAnchor),
            fields.leadingAnchor.constraint(equalTo: clip.leadingAnchor),
            fields.widthAnchor.constraint(equalToConstant: width),
            tall,
            left.topAnchor.constraint(equalTo: fields.topAnchor, constant: 12),
            left.leadingAnchor.constraint(equalTo: fields.leadingAnchor, constant: 12),
            left.trailingAnchor.constraint(lessThanOrEqualTo: rule.leadingAnchor, constant: -8),
            left.bottomAnchor.constraint(lessThanOrEqualTo: fields.bottomAnchor, constant: -10),
            rule.topAnchor.constraint(equalTo: fields.topAnchor),
            rule.bottomAnchor.constraint(equalTo: fields.bottomAnchor),
            rule.leadingAnchor.constraint(equalTo: fields.leadingAnchor, constant: leftWidth),
            rule.widthAnchor.constraint(equalToConstant: 1),
            middle.topAnchor.constraint(equalTo: fields.topAnchor, constant: 12),
            middle.leadingAnchor.constraint(equalTo: rule.trailingAnchor, constant: 12),
            middle.trailingAnchor.constraint(lessThanOrEqualTo: fields.trailingAnchor, constant: -6),
            middle.bottomAnchor.constraint(lessThanOrEqualTo: fields.bottomAnchor, constant: -10),
            scroll.topAnchor.constraint(equalTo: content.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: content.bottomAnchor),
            scroll.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            edge.topAnchor.constraint(equalTo: content.topAnchor),
            edge.bottomAnchor.constraint(equalTo: content.bottomAnchor),
            edge.leadingAnchor.constraint(equalTo: scroll.trailingAnchor),
            edge.widthAnchor.constraint(equalToConstant: 1),
            preview.topAnchor.constraint(equalTo: content.topAnchor),
            preview.bottomAnchor.constraint(equalTo: content.bottomAnchor),
            preview.leadingAnchor.constraint(equalTo: edge.trailingAnchor),
            preview.trailingAnchor.constraint(equalTo: content.trailingAnchor),
        ]
        if let foot {
            foot.translatesAutoresizingMaskIntoConstraints = false
            fields.addSubview(foot)
            constraints += [
                foot.leadingAnchor.constraint(equalTo: fields.leadingAnchor, constant: 12),
                foot.trailingAnchor.constraint(lessThanOrEqualTo: rule.leadingAnchor, constant: -8),
                foot.bottomAnchor.constraint(equalTo: fields.bottomAnchor, constant: -10),
                foot.topAnchor.constraint(greaterThanOrEqualTo: left.bottomAnchor, constant: 16),
            ]
        }
        // The columns keep their width while the preview can give way; past its least width the
        // preview goes and the columns scroll sideways (Q869).
        let full = scroll.widthAnchor.constraint(equalToConstant: width)
        full.priority = NSLayoutConstraint.Priority(NSLayoutConstraint.Priority.windowSizeStayPut.rawValue - 10)
        constraints += [full, scroll.widthAnchor.constraint(lessThanOrEqualToConstant: width)]
        NSLayoutConstraint.activate(constraints)
        content.columnsWidth = width
        preview.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        preview.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        preview.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .vertical)
        return Built(view: content, scroll: scroll)
    }
}

/// A Geometry tab's view: hides its preview when the tab leaves it less than its least width.
final class GeometryContainer: NSView {
    weak var preview: NSView?
    var columnsWidth: CGFloat = 0
    /// Whether a Fade's tab shows Path mode, where its path's panel stands in the preview's place.
    var pathMode: (() -> Bool)?

    override func layout() {
        super.layout()
        let room = bounds.width - columnsWidth - 1
        preview?.isHidden = room < GeometryControls.thumbnailLeast || pathMode?() == true
    }
}
