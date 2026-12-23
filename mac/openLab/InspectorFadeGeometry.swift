// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A Fade cue's picture values (VID-05; QLab 5 manual pp. 242-243): what it does to a Video target,
/// as the kind's `geometry` holds it, each its default when the kind lacks it (the engine's).
/// A value moves only while its box is ticked; an unticked one keeps its number for later.
struct FadeGeometryValues: Equatable {
    var fadeOpacity = false
    var opacity: Double = 1
    var fadeTranslation = false
    var translation = CGPoint.zero
    var fadeScale = false
    var scale = CGPoint(x: 1, y: 1)
    var scaleLocked = true
    var fadeRotation = false
    /// `orientation` (3D) or a single axis `x`, `y`, `z`.
    var rotationType = "orientation"
    var orientation = Orientation.upright
    /// A single-axis turn's degrees.
    var rotation: Double = 0

    static let rotationTypes = ["orientation", "x", "y", "z"]

    init() {}

    init(kind: JSONValue?) {
        guard let g = kind?["geometry"] else { return }
        func flag(_ key: String, _ fallback: Bool) -> Bool {
            if case .bool(let b)? = g[key] { return b }
            return fallback
        }
        func pair(_ key: String, _ fallback: CGPoint) -> CGPoint {
            CGPoint(x: g[key]?["x"]?.doubleValue ?? fallback.x, y: g[key]?["y"]?.doubleValue ?? fallback.y)
        }
        fadeOpacity = flag("fade_opacity", false)
        opacity = g["opacity"]?.doubleValue ?? 1
        fadeTranslation = flag("fade_translation", false)
        translation = pair("translation", .zero)
        fadeScale = flag("fade_scale", false)
        scale = pair("scale", CGPoint(x: 1, y: 1))
        scaleLocked = flag("scale_locked", true)
        fadeRotation = flag("fade_rotation", false)
        rotationType = g["rotation_type"]?.stringValue ?? "orientation"
        orientation = Orientation(json: g["orientation"])
        rotation = g["rotation"]?.doubleValue ?? 0
    }

    /// The single axis a single-axis type turns about.
    var axis: StageAxis? {
        switch rotationType {
        case "x": return .x
        case "y": return .y
        case "z": return .z
        default: return nil
        }
    }

    /// Where the Fade leaves a picture whose geometry is `from` (the engine's rule, ticked values
    /// only): absolute, at the values; relative, opacity and scale times them and position plus
    /// them, each within its range (a multiplied value at 0 stays 0); the turn to its 3D
    /// orientation (relative: by it after the picture's own) or by its degrees about one axis.
    @MainActor func applied(to from: VideoGeometry, relative: Bool) -> VideoGeometry {
        var g = from
        func times(_ a: Double, _ b: Double, _ r: ClosedRange<Double>) -> Double { a == 0 ? 0 : (a * b).clamped(to: r) }
        let scaleRange = GeometryControls.scaleRange.range
        let positionRange = GeometryControls.position.range
        if fadeOpacity { g.opacity = relative ? times(from.opacity, opacity, 0...1) : opacity }
        if fadeTranslation {
            g.translation =
                relative
                ? CGPoint(
                    x: (from.translation.x + translation.x).clamped(to: positionRange),
                    y: (from.translation.y + translation.y).clamped(to: positionRange))
                : translation
        }
        if fadeScale {
            g.scale =
                relative
                ? CGPoint(x: times(from.scale.x, scale.x, scaleRange), y: times(from.scale.y, scale.y, scaleRange))
                : scale
        }
        // A target filling its stage is still drawn with the Fade's own placement (QLab 5's preview
        // does; the stage itself ignores it, Q520).
        if from.fillStage, fadeTranslation || fadeScale || fadeRotation { g.fillStage = false }
        if fadeRotation {
            if let axis {
                g.orientation = from.orientation.then(.about(axis, rotation))
            } else {
                g.orientation = relative ? from.orientation.then(orientation) : orientation
            }
        }
        return g
    }
}

/// The Fade cue's Geometry tab, laid out as QLab's (UI map `inspector.fade.geometry`, its demo
/// captures): on the left the Curve/Path switch and Set Geometry from Target, at its foot the stop
/// flag, how the values are read and Preview; in the middle a tick box per value with its fields
/// and a reset, the rotation's X, Y and Z fields (or a single axis's degrees) and its type under them;
/// on the right the target's picture where the Fade leaves it. In Path mode the middle and right
/// hold the path's canvas and settings (`FadePathPanel`). Each change goes out through `onEdit` as
/// the parts of `geometry` it changed.
@MainActor
final class FadeGeometryPanel: NSObject, NSTextFieldDelegate {
    private(set) var view = NSView()
    let modeSwitch = NSSegmentedControl(
        labels: [loc("inspector.fadeGeometry.curve"), loc("inspector.fadeGeometry.path")], trackingMode: .selectOne,
        target: nil, action: nil)
    let setFromTargetButton = NSButton(title: loc("inspector.fadeGeometry.setFromTarget"), target: nil, action: nil)
    let opacityCheck = NSButton(checkboxWithTitle: loc("inspector.geometry.opacity"), target: nil, action: nil)
    let translationCheck = NSButton(checkboxWithTitle: loc("inspector.geometry.position"), target: nil, action: nil)
    let scaleCheck = NSButton(checkboxWithTitle: loc("inspector.geometry.scale"), target: nil, action: nil)
    let rotationCheck = NSButton(checkboxWithTitle: loc("inspector.geometry.rotation"), target: nil, action: nil)
    let opacityField = GeometryField()
    let xField = GeometryField()
    let yField = GeometryField()
    let scaleXField = GeometryField()
    let scaleYField = GeometryField()
    /// A single-axis turn's degrees (shown in place of the X, Y and Z fields).
    let rotationField = GeometryField()
    let rotation = AxisRotationControl(prefix: "fade-geometry", spacing: 6)
    let rotationTypePopup = NSPopUpButton()
    let scaleLock = NSButton()
    let opacityReset = GeometryControls.resetButton("opacity")
    let positionReset = GeometryControls.resetButton("position")
    let scaleReset = GeometryControls.resetButton("scale")
    let rotationReset = GeometryControls.resetButton("rotation")
    let stopCheck = NSButton(checkboxWithTitle: loc("fade.stopTarget"), target: nil, action: nil)
    let modePopup = NSPopUpButton()
    let previewButton = NSButton(title: loc("inspector.preview"), target: nil, action: nil)
    /// The Fade's duration, shown in Path mode (QLab 5 adds it there).
    let durationField = NSTextField()
    let thumbnail = GeometryThumbnail()
    let path = FadePathPanel()
    /// The file whose frame the preview holds or is being read for.
    var shownMedia: String?
    /// The parts only Curve mode shows, and those only Path mode shows.
    private var curveViews: [NSView] = []
    private var pathViews: [NSView] = []

    /// Sends the parts of `geometry` an edit changed; `coalesce` joins a drag's moves.
    var onEdit: (([String: JSONValue], _ coalesce: String?) -> Void)?
    /// Sends the parts of `path` an edit changed.
    var onPathEdit: (([String: JSONValue], _ coalesce: String?) -> Void)? {
        get { path.onEdit }
        set { path.onEdit = newValue }
    }
    /// The stop flag, the mode or the duration changed (as on the Curve and Levels tabs).
    var onChange: ((FadeSettingsPanel.Change) -> Void)?
    /// Set Geometry from Target was pressed.
    var onSetFromTarget: (() -> Void)?
    /// Curve or Path chosen: the inspector greys the tabs Path mode leaves off.
    var onPathMode: ((Bool) -> Void)?
    /// Says why a typed value was not taken.
    var onRefuse: ((String) -> Void)? {
        didSet {
            rotation.onRefuse = onRefuse
            path.onRefuse = onRefuse
        }
    }
    var onHold: ((Bool) -> Void)? {
        didSet {
            rotation.onHold = onHold
            path.onHold = onHold
        }
    }
    private(set) var shown = FadeGeometryValues()
    private(set) var pathOn = false
    /// The page as tall as its rows, so none is scrolled out of sight.
    private var wholeRows: NSLayoutConstraint?
    /// In the popped-out inspector the page keeps its rows whole, as the other tabs do; docked it gives its height
    /// up to the cue list and scrolls.
    var isPoppedOut = false { didSet { wholeRows?.isActive = isPoppedOut } }
    private var relative = false
    private var target: VideoGeometry?
    /// The field being typed in: a redraw leaves its text alone.
    private var typing: NSTextField?
    private var drags = 0
    var isLocked = false { didSet { applyLock() } }

    var checks: [NSButton] { [opacityCheck, translationCheck, scaleCheck, rotationCheck] }
    var numberFields: [NSTextField] { [opacityField, xField, yField, scaleXField, scaleYField, rotationField] }

    /// A ticked value's boxes (QLab 5 draws them olive-yellow).
    static let tickedFill = NSColor(srgbRed: 0.52, green: 0.51, blue: 0.13, alpha: 1)

    override init() {
        super.init()
        let ids: [(NSControl, String, String)] = [
            (opacityCheck, "fade-geometry-opacity-tick", "inspector.fadeGeometry.tick.opacity"),
            (translationCheck, "fade-geometry-position-tick", "inspector.fadeGeometry.tick.position"),
            (scaleCheck, "fade-geometry-scale-tick", "inspector.fadeGeometry.tick.scale"),
            (rotationCheck, "fade-geometry-rotation-tick", "inspector.fadeGeometry.tick.rotation"),
            (opacityField, "fade-geometry-opacity", "inspector.geometry.field.opacity"),
            (xField, "fade-geometry-x", "inspector.geometry.field.x"),
            (yField, "fade-geometry-y", "inspector.geometry.field.y"),
            (scaleXField, "fade-geometry-scale-x", "inspector.geometry.field.scale-x"),
            (scaleYField, "fade-geometry-scale-y", "inspector.geometry.field.scale-y"),
            (rotationField, "fade-geometry-degrees", "inspector.fadeGeometry.degrees"),
            (rotationTypePopup, "fade-geometry-rotation-type", "inspector.fadeGeometry.rotationType"),
            (scaleLock, "fade-geometry-scale-lock", "inspector.geometry.scaleLock"),
            (stopCheck, "fade-geometry-stop-target", "fade.stopTarget"),
            (modePopup, "fade-geometry-mode", "fade.mode"),
            (previewButton, "fade-geometry-preview", "inspector.preview"),
            (modeSwitch, "fade-geometry-curve-path", "inspector.fadeGeometry.curvePath"),
            (setFromTargetButton, "fade-geometry-set-from-target", "inspector.fadeGeometry.setFromTarget"),
            (durationField, "fade-geometry-duration", "fade.duration"),
        ]
        for (c, id, label) in ids {
            c.setAX(id, label: loc(label))
            c.controlSize = .small
            c.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        for (f, key) in zip(numberFields, ["opacity", "x", "y", "scale-x", "scale-y", "rotation"]) {
            f.toolTip = loc("inspector.geometry.field.\(key)")
            f.delegate = self
            f.alignment = .right
            f.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
            f.widthAnchor.constraint(equalToConstant: 56).isActive = true
            f.setContentCompressionResistancePriority(.required, for: .horizontal)
        }
        // Flat boxes (as QLab 5 draws them), so a ticked value's fill shows; a bezelled box draws
        // its own background over the fill.
        for f in numberFields + rotation.fields {
            f.isBezeled = false
            f.isBordered = false
            f.drawsBackground = true
            // A faint edge, so an unticked box still reads as a box in a light window.
            f.wantsLayer = true
            f.layer?.borderWidth = 1
            f.layer?.cornerRadius = 2
            f.focusRingType = .exterior
        }
        durationField.delegate = self
        durationField.alignment = .right
        durationField.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        durationField.widthAnchor.constraint(equalToConstant: 90).isActive = true
        // The reset buttons are told apart from the Video cue's own.
        for (b, what) in [
            (opacityReset, "opacity"), (positionReset, "position"), (scaleReset, "scale"),
            (rotationReset, "rotation"),
        ] {
            b.setAX("fade-geometry-\(what)-reset", label: loc("inspector.geometry.reset.\(what)"))
        }
        scaleLock.bezelStyle = .inline
        scaleLock.isBordered = false
        scaleLock.imagePosition = .imageOnly
        scaleLock.setButtonType(.toggle)
        scaleLock.toolTip = loc("inspector.geometry.scaleLock")
        for key in FadeSettingsPanel.modes {
            modePopup.menu?.addItem(NSMenuItem(title: loc("fade.mode.\(key)"), action: nil, keyEquivalent: ""))
        }
        for key in FadeGeometryValues.rotationTypes {
            rotationTypePopup.addItem(withTitle: loc("inspector.fadeGeometry.rotationType.\(key)"))
        }
        rotationField.toolTip = loc("inspector.fadeGeometry.degrees")
        modeSwitch.selectedSegment = 0
        modeSwitch.setWidth(76, forSegment: 0)
        modeSwitch.setWidth(76, forSegment: 1)
        thumbnail.setAX("fade-geometry-thumbnail", label: loc("inspector.fadeGeometry.thumbnail"))
        thumbnail.setAccessibilityRole(.image)
        // Shows where the Fade leaves the picture; never dragged.
        thumbnail.movable = false
        thumbnail.scalable = false
        for c in checks + [scaleLock, opacityReset, positionReset, scaleReset, rotationReset] as [NSControl] {
            c.target = self
            c.action = #selector(chosen(_:))
        }
        for (c, action) in [
            (stopCheck, #selector(stopChanged)), (modePopup, #selector(modeChanged)),
            (rotationTypePopup, #selector(rotationTypeChanged)), (modeSwitch, #selector(curveOrPath)),
            (setFromTargetButton, #selector(setFromTarget)),
        ] as [(NSControl, Selector)] {
            c.target = self
            c.action = action
        }
        rotation.onTurn = { [weak self] orientation, ended in self?.turned(orientation, ended: ended) }
        // Dragging up and down, as on the Video cue's tab.
        for f in [opacityField, xField, yField] { makeDraggable(f, step: 1) }
        for f in [scaleXField, scaleYField] { makeDraggable(f, step: 0.01) }
        makeDraggable(rotationField, step: AxisRotationControl.degreesPerPoint)
        layOut()
    }

    private func layOut() {
        let label = GeometryColumns.label
        let line = GeometryColumns.line
        let percent = label("inspector.geometry.percent")
        percent.alignment = .left
        let parameters = NSStackView(views: [label("inspector.fadePath.parameters"), path.parametersPopup])
        parameters.spacing = 6
        let duration = NSStackView(views: [label("fade.duration"), durationField])
        duration.spacing = 6
        let top = GeometryColumns.stack([modeSwitch, setFromTargetButton, parameters, duration])
        let modeAndPreview = NSStackView(views: [modePopup, previewButton])
        modeAndPreview.spacing = 8
        let foot = GeometryColumns.stack([stopCheck, modeAndPreview])
        foot.spacing = 10
        let middle = NSGridView(views: [
            [opacityCheck, line([opacityField, percent, opacityReset])],
            [translationCheck, line([xField, yField, positionReset])],
            [scaleCheck, line([scaleXField, scaleLock, scaleYField, scaleReset])],
            [rotationCheck, line([rotation.row, rotationField, rotationReset])],
            [NSGridCell.emptyContentView, rotationTypePopup],
        ])
        middle.rowSpacing = 12
        middle.columnSpacing = 6
        middle.rowAlignment = .firstBaseline
        // Wide enough for the longest tick box ("Rotation") and no more, so the rotation row's three
        // named fields and its reset fit the middle column whole.
        middle.column(at: 0).width = 78
        rotationTypePopup.widthAnchor.constraint(equalToConstant: 120).isActive = true
        let built = GeometryColumns.build(
            left: top, foot: foot, middle: middle, preview: thumbnail, root: "fade-geometry",
            leftWidth: GeometryControls.leftWidth, middleWidth: GeometryControls.middleWidth + 14)
        view = built.view
        // Path mode: the path's canvas and settings over the middle and the preview.
        path.view.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(path.view)
        NSLayoutConstraint.activate([
            path.view.topAnchor.constraint(equalTo: view.topAnchor),
            path.view.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            path.view.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: GeometryControls.leftWidth + 1),
            path.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
        ])
        let fields = built.scroll.documentView ?? middle
        wholeRows = view.heightAnchor.constraint(greaterThanOrEqualTo: fields.heightAnchor)
        curveViews = [setFromTargetButton, middle]
        pathViews = [parameters, duration, path.view]
        (view as? GeometryContainer)?.pathMode = { [weak self] in self?.pathOn ?? false }
        showMode()
    }

    private func showMode() {
        for v in curveViews { v.isHidden = pathOn }
        for v in pathViews { v.isHidden = !pathOn }
        view.needsLayout = true
    }

    // MARK: Showing

    /// Shows a Fade's `kind` aimed at a picture of geometry `target` (its own; nil: no Video target)
    /// on a stage of `stage` pixels (nil: none) whose file is `picture` pixels (nil: not probed). A
    /// field being typed in keeps its text.
    func show(kind: JSONValue, target: VideoGeometry?, stage: CGSize?, picture: CGSize?) {
        let v = FadeGeometryValues(kind: kind)
        shown = v
        self.target = target
        relative = kind["mode"]?.stringValue == "relative"
        let wasPath = pathOn
        pathOn = kind["path"]?["on"] == .bool(true)
        modeSwitch.selectedSegment = pathOn ? 1 : 0
        if wasPath != pathOn { showMode() }
        for (check, on) in zip(checks, [v.fadeOpacity, v.fadeTranslation, v.fadeScale, v.fadeRotation]) {
            check.state = on ? .on : .off
        }
        let texts: [(NSTextField, String)] = [
            (opacityField, GeometryControls.number((v.opacity * 100).rounded())),
            (xField, GeometryControls.number(v.translation.x)), (yField, GeometryControls.number(v.translation.y)),
            (scaleXField, GeometryControls.number(v.scale.x)), (scaleYField, GeometryControls.number(v.scale.y)),
            (rotationField, GeometryControls.number(v.rotation)),
            (durationField, CueTime.precise(kind["duration"]?.doubleValue ?? 0)),
        ]
        for (f, text) in texts where f !== typing && f.stringValue != text { f.stringValue = text }
        // A ticked value's boxes stand out (QLab 5); an unticked one is drawn as usual and still
        // editable.
        let ticked: [NSTextField: Bool] = [
            opacityField: v.fadeOpacity, xField: v.fadeTranslation, yField: v.fadeTranslation,
            scaleXField: v.fadeScale, scaleYField: v.fadeScale, rotationField: v.fadeRotation,
        ]
        for f in numberFields + rotation.fields {
            f.effectiveAppearance.performAsCurrentDrawingAppearance {
                f.layer?.borderColor = NSColor.separatorColor.cgColor
            }
        }
        for f in numberFields {
            let on = ticked[f] == true
            f.drawsBackground = true
            f.backgroundColor = on ? Self.tickedFill : .textBackgroundColor
            f.textColor = on ? .white : .controlTextColor
        }
        for f in rotation.fields {
            f.drawsBackground = true
            f.backgroundColor = v.fadeRotation ? Self.tickedFill : .textBackgroundColor
            f.textColor = v.fadeRotation ? .white : .controlTextColor
        }
        rotation.show(v.orientation)
        let single = v.axis != nil
        rotation.row.isHidden = single
        rotationField.isHidden = !single
        rotationTypePopup.selectItem(at: FadeGeometryValues.rotationTypes.firstIndex(of: v.rotationType) ?? 0)
        scaleLock.state = v.scaleLocked ? .on : .off
        scaleLock.image = NSImage(
            systemSymbolName: v.scaleLocked ? "lock" : "lock.open",
            accessibilityDescription: loc("inspector.geometry.scaleLock"))
        stopCheck.state = kind["stop_target_when_done"] == .bool(true) ? .on : .off
        modePopup.selectItem(at: FadeSettingsPanel.modes.firstIndex(of: kind["mode"]?.stringValue ?? "") ?? 0)
        // No Video target: a plain preview (QLab 5 draws no stage then).
        thumbnail.plain = target == nil
        thumbnail.stage = stage ?? CGSize(width: 1920, height: 1080)
        thumbnail.hasStage = stage != nil
        thumbnail.picture = picture ?? (target != nil ? stage : nil)
        thumbnail.geometry = v.applied(to: target ?? VideoGeometry(), relative: relative)
        path.show(kind: kind, target: target, stage: stage)
        applyLock()
    }

    private func applyLock() {
        for c in checks + numberFields + [scaleLock, opacityReset, positionReset, scaleReset, rotationReset]
            + [stopCheck, modePopup, rotationTypePopup, modeSwitch, setFromTargetButton, durationField] as [NSControl]
        {
            c.isEnabled = !isLocked
        }
        rotation.isLocked = isLocked
        path.isLocked = isLocked
    }

    // MARK: Editing

    func controlTextDidBeginEditing(_ obj: Notification) { typing = obj.object as? NSTextField }

    func controlTextDidEndEditing(_ obj: Notification) {
        guard let f = obj.object as? NSTextField else { return }
        if typing === f { typing = nil }
        if f === durationField { return commitDuration() }
        commit(f)
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.cancelOperation(_:)) else {
            return control.endTyping(by: selector)
        }
        // Esc puts the shown value back and gives the keys to the cue list.
        typing = nil
        _ = control.endTyping(by: selector)
        redraw()
        return true
    }

    /// Makes `f` change by dragging up and down (live, one undo step per drag, held by `onHold`).
    private func makeDraggable(_ f: GeometryField, step: Double) {
        f.scrub = GeometryField.Scrub(
            step: step, range: range(of: f)?.range, whole: false,
            start: { [weak self, weak f] in
                guard let self, let f, !self.isLocked, self.typing == nil else { return nil }
                return self.value(of: f)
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

    /// The value of `f` as the Fade holds it, for a drag to start from.
    private func value(of f: NSTextField) -> Double? {
        switch f {
        case opacityField: return (shown.opacity * 100).rounded()
        case xField: return shown.translation.x
        case yField: return shown.translation.y
        case scaleXField: return shown.scale.x
        case scaleYField: return shown.scale.y
        case rotationField: return shown.rotation
        default: return nil
        }
    }

    private var scrubbing = false

    /// A drag's move: the value goes out at once (one coalesce key per drag).
    private func scrubbed(_ f: NSTextField, to v: Double) {
        guard !isLocked else { return }
        beginScrub()
        // The single angle drags in tenths, as the three fields read.
        let v = f === rotationField ? (v * 10).rounded() / 10 : v
        let parts = parts(for: f, value: v)
        guard !parts.isEmpty else { return }
        onEdit?(parts, "fadeGeometry:scrub:\(InspectorViewController.launchToken):\(drags)")
    }

    private func endScrub() {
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

    private func redraw() {
        let texts: [(NSTextField, Double)] = [
            (opacityField, (shown.opacity * 100).rounded()), (xField, shown.translation.x),
            (yField, shown.translation.y), (scaleXField, shown.scale.x), (scaleYField, shown.scale.y),
            (rotationField, shown.rotation),
        ]
        for (f, v) in texts { f.stringValue = GeometryControls.number(v) }
    }

    /// The range a field takes, as the engine enforces it (the Video cue's ranges; a single-axis
    /// turn up to 100000 degrees either way, as QLab 5 takes).
    func range(of f: NSTextField) -> GeometryControls.FieldRange? {
        switch f {
        case opacityField: return GeometryControls.opacityRange
        case xField, yField: return GeometryControls.position
        case scaleXField, scaleYField: return GeometryControls.scaleRange
        case rotationField: return GeometryControls.rotationRange
        default: return nil
        }
    }

    /// Sends what `f` holds when it differs from what is shown; text that is not a number, or a
    /// number outside the field's range, is not sent and the shown value comes back.
    func commit(_ f: NSTextField) {
        guard !isLocked else { return }
        let text = f.stringValue.trimmingCharacters(in: .whitespaces)
        let g = shown
        guard let v = Double(text), v.isFinite else {
            if !text.isEmpty { onRefuse?(loc("inspector.geometry.notANumber")) }
            redraw()
            return
        }
        if let range = range(of: f), !range.allows(v) {
            onRefuse?(loc(range.message))
            redraw()
            return
        }
        let parts = parts(for: f, value: v)
        if parts.isEmpty { return redraw() }
        onEdit?(parts, nil)
    }

    /// The parts of `geometry` that make `f` read `v` (a value already in range), none when it does.
    private func parts(for f: NSTextField, value v: Double) -> [String: JSONValue] {
        let g = shown
        func pair(_ p: CGPoint) -> JSONValue { VideoGeometry.pairJSON(p) }
        var parts: [String: JSONValue] = [:]
        switch f {
        // Whole percents, as QLab takes them (p. 243).
        case opacityField where v.rounded() / 100 != g.opacity: parts["opacity"] = .double(v.rounded() / 100)
        case xField where v != g.translation.x: parts["translation"] = .object(["x": .double(v)])
        case yField where v != g.translation.y: parts["translation"] = .object(["y": .double(v)])
        case scaleXField where v != g.scale.x || (g.scaleLocked && v != g.scale.y):
            parts["scale"] = g.scaleLocked ? pair(CGPoint(x: v, y: v)) : .object(["x": .double(v)])
        case scaleYField where v != g.scale.y || (g.scaleLocked && v != g.scale.x):
            parts["scale"] = g.scaleLocked ? pair(CGPoint(x: v, y: v)) : .object(["y": .double(v)])
        case rotationField where v != g.rotation: parts["rotation"] = .double(v)
        default: break
        }
        return parts
    }

    private func commitDuration() {
        guard !isLocked else { return }
        guard let seconds = CueTime.parse(durationField.stringValue) else {
            onRefuse?(loc("inspector.geometry.notANumber"))
            return
        }
        onChange?(.duration(seconds))
    }

    @objc func chosen(_ sender: NSControl) {
        guard !isLocked else { return }
        let g = shown
        let d = FadeGeometryValues()
        var parts: [String: JSONValue] = [:]
        // A reset drops a typed angle not yet applied, whether or not the picture was turned.
        if sender === rotationReset { rotation.dropTyped() }
        switch sender {
        case opacityCheck: parts["fade_opacity"] = .bool(opacityCheck.state == .on)
        case translationCheck: parts["fade_translation"] = .bool(translationCheck.state == .on)
        case scaleCheck: parts["fade_scale"] = .bool(scaleCheck.state == .on)
        case rotationCheck: parts["fade_rotation"] = .bool(rotationCheck.state == .on)
        case scaleLock: parts["scale_locked"] = .bool(!g.scaleLocked)
        case opacityReset where g.opacity != d.opacity: parts["opacity"] = .double(d.opacity)
        case positionReset where g.translation != d.translation:
            parts["translation"] = VideoGeometry.pairJSON(d.translation)
        case scaleReset where g.scale != d.scale: parts["scale"] = VideoGeometry.pairJSON(d.scale)
        case rotationReset where g.orientation != d.orientation || g.rotation != d.rotation:
            parts["orientation"] = d.orientation.json
            parts["rotation"] = .double(d.rotation)
        default: break
        }
        if parts.isEmpty { return }
        onEdit?(parts, nil)
    }

    /// A rotation field's drag or typed angle: the Fade's 3D orientation (where it turns its target
    /// to, or by in a relative Fade) becomes `turned`; a drag's moves are one undo step.
    func turned(_ turned: Orientation, ended: Bool) {
        guard !isLocked else { return }
        shown.orientation = turned
        thumbnail.geometry = shown.applied(to: target ?? VideoGeometry(), relative: relative)
        onEdit?(["orientation": turned.json], "fadeGeometry:turn:\(InspectorViewController.launchToken):\(drags)")
        if ended { drags += 1 }
    }

    @objc private func stopChanged() {
        guard !isLocked else { return }
        onChange?(.stopTarget(stopCheck.state == .on))
    }

    @objc private func modeChanged() {
        let i = modePopup.indexOfSelectedItem
        guard !isLocked, FadeSettingsPanel.modes.indices.contains(i) else { return }
        onChange?(.mode(FadeSettingsPanel.modes[i]))
    }

    @objc private func rotationTypeChanged() {
        let i = rotationTypePopup.indexOfSelectedItem
        guard !isLocked, FadeGeometryValues.rotationTypes.indices.contains(i) else { return }
        let type = FadeGeometryValues.rotationTypes[i]
        guard type != shown.rotationType else { return }
        onEdit?(["rotation_type": .string(type)], nil)
    }

    @objc private func curveOrPath() {
        guard !isLocked else { return }
        let on = modeSwitch.selectedSegment == 1
        guard on != pathOn else { return }
        path.onEdit?(["on": .bool(on)], nil)
    }

    @objc private func setFromTarget() {
        guard !isLocked else { return }
        onSetFromTarget?()
    }
}

extension InspectorViewController {
    /// The Fade cue's Geometry tab (`fadeGeometry`), shown for a Fade aimed at a Video cue or at
    /// nothing yet (as QLab shows every tab a Fade can have until it has a target).
    func fadeGeometryTab() -> NSTabViewItem {
        let p = fadeGeometry
        p.onEdit = { [weak self] parts, coalesce in
            self?.sendFadeGeometry(["geometry": .object(parts)], coalesce: coalesce)
        }
        p.onPathEdit = { [weak self] parts, coalesce in
            self?.sendFadeGeometry(["path": .object(parts)], coalesce: coalesce)
        }
        p.onChange = { [weak self] change in self?.sendFade(change) }
        p.onRefuse = { [weak self] message in self?.showRefusal(message) }
        p.onHold = { [weak self] on in self?.gestureHold(on) }
        p.onSetFromTarget = { [weak self] in self?.setFadeGeometryFromTarget() }
        p.previewButton.target = self
        p.previewButton.action = #selector(previewClicked)
        let item = NSTabViewItem(identifier: "fadeGeometry")
        item.label = loc("inspector.tab.geometry")
        item.view = p.view
        return item
    }

    /// The Fade's target when it is a Video cue.
    func fadeVideoTarget(_ cue: Cue, model: WorkspaceModel) -> Cue? {
        cue.raw["kind"]?["target"]?.stringValue.flatMap { model.cue(ModelID($0)) }.flatMap {
            $0.hasPicture ? $0 : nil
        }
    }

    /// A Fade cue's picture values, with its target's stage and picture drawn where the Fade leaves
    /// it (the target's own values where nothing is ticked).
    func renderFadeGeometry(_ cue: Cue, model: WorkspaceModel) {
        guard cue.kindType == "fade" else { return }
        let kind = cue.raw["kind"] ?? .null
        let target = fadeVideoTarget(cue, model: model)
        let stageID = target?.raw["kind"]?["stage"]?.stringValue
        let stage = model.stages.first { $0.id.raw == stageID }.flatMap { s -> CGSize? in
            guard let w = s.raw["width"]?.doubleValue, let h = s.raw["height"]?.doubleValue else { return nil }
            return CGSize(width: w, height: h)
        }
        let picture = target.flatMap { store.mediaDurations[$0.id]?.picture }.map {
            CGSize(width: $0.width, height: $0.height)
        }
        if fadeGeometry.path.cueID != cue.id { fadeGeometry.rotation.dropTyped() }
        fadeGeometry.path.cueID = cue.id
        fadeGeometry.show(
            kind: kind, target: target.map { VideoGeometry(kind: $0.raw["kind"]) }, stage: stage, picture: picture)
        fadeGeometry.thumbnail.label = target.map(previewLabel) ?? ""
        fadeGeometry.isLocked = isLocked
        // Path mode leaves the Fade's curve and levels off (QLab 5).
        let pathOn = fadeGeometry.pathOn
        for b in tabBar.buttons where ["curve", "fadeLevels"].contains(b.tabID) { b.isEnabled = !pathOn }
        if let target {
            loadMediaFrame(for: target, into: fadeGeometry.thumbnail, shown: \.fadeGeometry.shownMedia)
        } else {
            fadeGeometry.shownMedia = nil
            fadeGeometry.thumbnail.image = nil
        }
    }

    /// Sends the parts of the shown Fade's `geometry` or `path` an edit changed: one undo step each
    /// (a drag's moves one).
    func sendFadeGeometry(_ fields: [String: JSONValue], coalesce: String? = nil) {
        guard let cue = cueForKindEdit, cue.kindType == "fade" else { return }
        messageLabel.stringValue = ""
        var parts: [String] = []
        if case .object(let o)? = fields.values.first { parts = Array(o.keys) }
        send(
            .setProperty(cue.id, .kindFields(fields)), cue: cue.id,
            key: "fadeGeometry.\(fields.keys.sorted().joined()).\(parts.sorted().joined(separator: ","))", revert: [],
            coalesce: coalesce, refusedAs: loc("inspector.geometry.refused"))
        // Shown with the edit before the engine answers, so the next field typed builds on it.
        if let cue = cueForKindEdit, let model = store.model { renderFadeGeometry(cue, model: model) }
    }

    /// Whether Tools > Take Geometry from Target applies: a Fade whose target is a Video cue.
    var canSetFadeGeometryFromTarget: Bool {
        guard !isLocked, let cue = cueForKindEdit, cue.kindType == "fade", let model = store.model else { return false }
        return fadeVideoTarget(cue, model: model) != nil
    }

    /// Set Geometry from Target (QLab 5 manual p. 242; findings: ticks untouched, one undo step): the
    /// Fade's opacity, translation, scale with its lock and 3D orientation become the target's
    /// stored ones. With no Video target it does nothing.
    func setFadeGeometryFromTarget() {
        guard !isLocked, let cue = cueForKindEdit, cue.kindType == "fade", let model = store.model,
            let target = fadeVideoTarget(cue, model: model)
        else { return }
        let g = VideoGeometry(kind: target.raw["kind"])
        fadeGeometry.rotation.dropTyped()
        sendFadeGeometry([
            "geometry": .object([
                "opacity": .double(g.opacity), "translation": VideoGeometry.pairJSON(g.translation),
                "scale": VideoGeometry.pairJSON(g.scale), "scale_locked": .bool(g.scaleLocked),
                "orientation": g.orientation.json,
            ])
        ])
    }
}
