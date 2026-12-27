// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A Fade cue's 2D path as the inspector shows it (VID-05; QLab 5 manual pp. 243-245): the kind's
/// `path`, each field its default when the kind lacks it (the engine's `FadePath`; docs/file-format.md
/// §5 `fade`).
struct FadePathModel: Equatable {
    var on = false
    /// What each axis moves: `none`, `translation_x`, `translation_y`, `rotation_x`, `rotation_y`,
    /// `rotation_z`, `scale_x`, `scale_y`.
    var x = "translation_x"
    var y = "translation_y"
    var points: [CGPoint] = []
    var width: Double = 1920
    var height: Double = 1080
    /// `centre`, `top_left`, `top_right`, `bottom_left`, `bottom_right`.
    var origin = "centre"
    /// 0 to 1.
    var merge: Double = 0
    var smooth = false
    var looped = false

    static let axes = [
        "none", "translation_x", "translation_y", "rotation_x", "rotation_y", "rotation_z", "scale_x", "scale_y",
    ]
    static let origins = ["centre", "top_left", "top_right", "bottom_left", "bottom_right"]
    /// The most points a path holds (core `MAX_PATH_POINTS`).
    static let maxPoints = 1000
    /// The largest value a point may have either way (core `MAX_PATH_VALUE`).
    static let maxValue = 10_000_000.0

    init() {}

    init(kind: JSONValue?) {
        guard let p = kind?["path"] else { return }
        if case .bool(let b)? = p["on"] { on = b }
        if let s = p["x"]?.stringValue { x = s }
        if let s = p["y"]?.stringValue { y = s }
        if case .array(let list)? = p["points"] {
            points = list.compactMap { q in
                guard let x = q["x"]?.doubleValue, let y = q["y"]?.doubleValue else { return nil }
                return CGPoint(x: x, y: y)
            }
        }
        width = p["width"]?.doubleValue ?? width
        height = p["height"]?.doubleValue ?? height
        if let s = p["origin"]?.stringValue { origin = s }
        merge = p["merge"]?.doubleValue ?? merge
        if case .bool(let b)? = p["smooth"] { smooth = b }
        if case .bool(let b)? = p["loop"] { looped = b }
    }

    static func pointsJSON(_ points: [CGPoint]) -> JSONValue {
        .array(points.map { VideoGeometry.pairJSON($0) })
    }

    /// The Parameters pop-up's choice: none, translation (x and y) or custom (anything else).
    var parameters: Int {
        switch (x, y) {
        case ("none", "none"): return 0
        case ("translation_x", "translation_y"): return 1
        default: return 2
        }
    }
}

/// A button of the canvas's tool strip: blue when its tool is on, its symbol drawn white.
final class PathToolButton: NSButton {
    static let on = NSColor(srgbRed: 0.086, green: 0.486, blue: 0.886, alpha: 1)
    static let off = NSColor(srgbRed: 0.2, green: 0.2, blue: 0.2, alpha: 1)

    var lit = false { didSet { needsDisplay = true } }

    /// The box drawn is the whole frame, so the strip's spacing is between the boxes (AppKit's own insets for a
    /// borderless button lay one over the next).
    override var alignmentRectInsets: NSEdgeInsets { NSEdgeInsetsZero }

    convenience init(symbol: String, id: String, tip: String) {
        self.init(frame: .zero)
        setAX(id, label: tip)
        toolTip = tip
        image = NSImage(systemSymbolName: symbol, accessibilityDescription: tip)
        if image == nil { title = String(tip.prefix(1)) }
        imagePosition = .imageOnly
        isBordered = false
        setButtonType(.momentaryChange)
        translatesAutoresizingMaskIntoConstraints = false
        widthAnchor.constraint(equalToConstant: 34).isActive = true
        let tall = heightAnchor.constraint(equalToConstant: 28)
        // The most gentle height: the tool column's own height (weaker than the inspector's 300) sets how far a
        // short canvas squeezes them.
        tall.priority = NSLayoutConstraint.Priority(200)
        tall.isActive = true
        heightAnchor.constraint(greaterThanOrEqualToConstant: 16).isActive = true
    }

    override func draw(_ dirtyRect: NSRect) {
        (lit ? Self.on : Self.off).setFill()
        NSBezierPath(roundedRect: bounds, xRadius: 4, yRadius: 4).fill()
        guard let image else { return }
        let size = NSSize(width: 17, height: 17)
        let r = NSRect(
            x: bounds.midX - size.width / 2, y: bounds.midY - size.height / 2, width: size.width, height: size.height)
        let alpha: CGFloat = isEnabled ? 1 : 0.3
        // A symbol takes the colour it is filled with, so the strip looks the same in light and dark.
        let tinted = NSImage(size: size, flipped: false) { rect in
            image.draw(in: rect)
            NSColor.white.withAlphaComponent(alpha).setFill()
            rect.fill(using: .sourceAtop)
            return true
        }
        tinted.draw(in: r)
    }
}

/// The path editor, of a Fade's Path mode and of a Network cue's 2D fade. A Fade's (QLab 5 manual
/// pp. 243-245; UI map `inspector.fade.geometry`, its path demo captures): the Parameters pop-up the left column holds, and in the middle and right of the tab
/// the custom parameters' column when asked for, the canvas with its tool strip and the path's
/// settings. Each change goes out through `onEdit` as the parts of `path` it changed (a drag's moves
/// with one coalesce key). A Network cue's (manual pp. 368-369; UI map
/// `inspector.network.settings`, its 2D fade capture) is the canvas and the settings alone: its values
/// stand for nothing on a stage, so it has no parameters and no merge.
@MainActor
final class FadePathPanel: NSObject, NSTextFieldDelegate {
    enum Use {
        case fade, network

        /// What its controls' identifiers start with.
        var prefix: String { self == .fade ? "fade-path" : "network-path" }
    }

    let use: Use
    let view = GeometryFieldsView()
    let parametersPopup = NSPopUpButton()
    let xAxisPopup = NSPopUpButton()
    let yAxisPopup = NSPopUpButton()
    let canvas = FadePathCanvas()
    let toolButtons: [PathToolButton]
    let flipVerticalButton: PathToolButton
    let flipHorizontalButton: PathToolButton
    let turnButton: PathToolButton
    let reverseButton: PathToolButton
    let originPopup = NSPopUpButton()
    let helpButton = NSButton()
    let widthField = GeometryField()
    let heightField = GeometryField()
    let mergeField = GeometryField()
    let smoothCheck = NSButton(checkboxWithTitle: loc("inspector.fadePath.smooth"), target: nil, action: nil)
    let loopCheck = NSButton(checkboxWithTitle: loc("inspector.fadePath.loop"), target: nil, action: nil)
    let zoomOutButton = NSButton()
    let zoomInButton = NSButton()
    let resetPointsButton = NSButton()
    let pointXField = GeometryField()
    let pointYField = GeometryField()
    var onEdit: (([String: JSONValue], _ coalesce: String?) -> Void)?
    var onRefuse: ((String) -> Void)?
    var onHold: ((Bool) -> Void)? {
        didSet { canvas.onHold = onHold }
    }
    /// The cue shown; another one forgets the selection and a chosen "custom".
    var cueID: ModelID? {
        didSet {
            guard cueID != oldValue else { return }
            customChosen = false
            canvas.endDrag()
            canvas.select([])
            canvas.openView()
        }
    }
    private(set) var path = FadePathModel()
    private var customChosen = false
    /// The box being typed in: a redraw leaves its text alone until the edit ends.
    private var typing: NSTextField?
    /// The last typed value was not one its box can hold.
    private var refused = false
    private let customColumn = NSView()
    private var customWidth: NSLayoutConstraint?
    private(set) var helpPopover: NSPopover?
    static let customColumnWidth: CGFloat = 172
    static let settingsWidth: CGFloat = 148
    var isLocked = false {
        didSet {
            canvas.isLocked = isLocked
            applyEnabled()
        }
    }

    init(use: Use = .fade) {
        self.use = use
        func tool(_ symbol: String, _ key: String) -> PathToolButton {
            PathToolButton(symbol: symbol, id: "\(use.prefix)-tool-\(key)", tip: loc("inspector.fadePath.tool.\(key)"))
        }
        toolButtons = [tool("rectangle.dashed", "select"), tool("pencil", "draw"), tool("circle", "circle")]
        flipVerticalButton = tool("arrow.up.and.down.righttriangle.up.righttriangle.down", "flipVertical")
        flipHorizontalButton = tool("arrow.left.and.right.righttriangle.left.righttriangle.right", "flipHorizontal")
        turnButton = tool("arrow.clockwise", "turn")
        reverseButton = tool("arrow.left.and.right", "reverse")
        super.init()
        view.onHide = { [weak self] in self?.helpPopover?.close() }
        canvas.dragKey = use.prefix
        canvas.keepClear = [pointXField, pointYField]
        canvas.setAX("\(use.prefix)-canvas", label: loc("inspector.fadePath.canvas"))
        parametersPopup.setAX("\(use.prefix)-parameters", label: loc("inspector.fadePath.parameters"))
        parametersPopup.controlSize = .small
        parametersPopup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        for key in ["none", "translation", "custom"] {
            parametersPopup.addItem(withTitle: loc("inspector.fadePath.parameters.\(key)"))
        }
        parametersPopup.target = self
        parametersPopup.action = #selector(parametersChosen)
        buildPieces()
        layOut()
        applyEnabled()
    }

    private func buildPieces() {
        for (popup, id, key) in [(xAxisPopup, "\(use.prefix)-x-axis", "x"), (yAxisPopup, "\(use.prefix)-y-axis", "y")] {
            popup.setAX(id, label: loc("inspector.fadePath.\(key)Axis"))
            popup.controlSize = .small
            popup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            for a in FadePathModel.axes { popup.addItem(withTitle: loc("inspector.fadePath.axis.\(a)")) }
            popup.target = self
            popup.action = #selector(axisChosen(_:))
        }
        originPopup.setAX("\(use.prefix)-origin", label: loc("inspector.fadePath.origin"))
        originPopup.controlSize = .mini
        originPopup.font = .systemFont(ofSize: NSFont.systemFontSize(for: .mini))
        for o in FadePathModel.origins { originPopup.addItem(withTitle: loc("inspector.fadePath.origin.\(o)")) }
        originPopup.target = self
        originPopup.action = #selector(originChosen)
        for (i, b) in toolButtons.enumerated() {
            b.tag = i
            b.target = self
            b.action = #selector(toolChosen(_:))
        }
        let actions: [(PathToolButton, Selector)] = [
            (flipVerticalButton, #selector(flipVertical)), (flipHorizontalButton, #selector(flipHorizontal)),
            (turnButton, #selector(turnPressed)), (reverseButton, #selector(reversePressed)),
        ]
        for (b, action) in actions {
            b.target = self
            b.action = action
        }
        helpButton.bezelStyle = .helpButton
        helpButton.title = ""
        helpButton.setAX("\(use.prefix)-help", label: loc("inspector.fadePath.help"))
        helpButton.toolTip = loc("inspector.fadePath.help")
        helpButton.target = self
        helpButton.action = #selector(helpPressed)
        let fields: [(GeometryField, String, String)] = [
            (widthField, "\(use.prefix)-width", "width"), (heightField, "\(use.prefix)-height", "height"),
            (mergeField, "\(use.prefix)-merge", "merge"), (pointXField, "\(use.prefix)-point-x", "pointX"),
            (pointYField, "\(use.prefix)-point-y", "pointY"),
        ]
        for (f, id, key) in fields {
            f.setAX(id, label: loc("inspector.fadePath.\(key)"))
            f.delegate = self
            f.alignment = .right
            f.controlSize = .small
            f.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        }
        let checks: [(NSButton, String, Selector)] = [
            (smoothCheck, "\(use.prefix)-smooth", #selector(smoothToggled)),
            (loopCheck, "\(use.prefix)-loop", #selector(loopToggled)),
        ]
        for (c, id, action) in checks {
            c.setAX(id, label: c.title)
            c.controlSize = .small
            c.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            c.target = self
            c.action = action
        }
        let buttons: [(NSButton, String, String, String, Selector)] = [
            (zoomOutButton, "minus.circle", "\(use.prefix)-zoom-out", "zoomOut", #selector(zoomOut)),
            (zoomInButton, "plus.circle", "\(use.prefix)-zoom-in", "zoomIn", #selector(zoomIn)),
            (
                resetPointsButton, "arrow.counterclockwise", "\(use.prefix)-reset-points", "resetPoints",
                #selector(resetPoints)
            ),
        ]
        for (b, symbol, id, key, action) in buttons {
            let tip = loc("inspector.fadePath.\(key)")
            b.image = NSImage(systemSymbolName: symbol, accessibilityDescription: tip)
            b.imagePosition = .imageOnly
            b.isBordered = false
            b.bezelStyle = .inline
            b.toolTip = tip
            b.setAX(id, label: tip)
            b.target = self
            b.action = action
        }
        canvas.onPoints = { [weak self] points, coalesce in
            self?.onEdit?(["points": FadePathModel.pointsJSON(points)], coalesce)
            self?.refreshPointFields()
            self?.applyEnabled()
        }
        canvas.onSelection = { [weak self] in self?.refreshPointFields() }
        canvas.onTool = { [weak self] _ in self?.refreshTools() }
        canvas.onRefuse = { [weak self] message in self?.onRefuse?(message) }
        refreshTools()
    }

    private func layOut() {
        view.translatesAutoresizingMaskIntoConstraints = false
        let settingsRule = GeometryRule()
        let customRule = GeometryRule()
        // Like the tools below, the settings scroll in a short tab: their foot keeps under the boxes.
        let settings = FlippedView()
        let settingsScroll = Self.scrolling(settings, id: "\(use.prefix)-settings-scroll", width: Self.settingsWidth)
        for v in [customColumn, canvas, settingsScroll, settingsRule] as [NSView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(v)
        }
        // The custom parameters' column: a heading and a pop-up each for the two axes.
        let heading = GeometryColumns.label("inspector.fadePath.custom.title")
        heading.alignment = .left
        let xRow = GeometryColumns.line([GeometryColumns.label("inspector.fadePath.xAxis"), xAxisPopup])
        let yRow = GeometryColumns.line([GeometryColumns.label("inspector.fadePath.yAxis"), yAxisPopup])
        let customStack = GeometryColumns.stack([heading, xRow, yRow])
        customStack.translatesAutoresizingMaskIntoConstraints = false
        customRule.translatesAutoresizingMaskIntoConstraints = false
        customColumn.addSubview(customStack)
        customColumn.addSubview(customRule)
        customColumn.clipsToBounds = true
        for p in [xAxisPopup, yAxisPopup] { p.widthAnchor.constraint(equalToConstant: 96).isActive = true }
        let cw = customColumn.widthAnchor.constraint(equalToConstant: 0)
        customWidth = cw
        // The settings column.
        let label = GeometryColumns.label
        let percent = label("inspector.fadePath.merge.percent")
        percent.alignment = .left
        for f in [widthField, heightField] { f.widthAnchor.constraint(equalToConstant: 66).isActive = true }
        mergeField.widthAnchor.constraint(equalToConstant: 49).isActive = true
        var lines: [[NSView]] = [
            [label("inspector.fadePath.width"), widthField],
            [label("inspector.fadePath.height"), heightField],
        ]
        if use == .fade {
            lines.append([label("inspector.fadePath.merge"), GeometryColumns.line([mergeField, percent])])
        }
        let rows = NSGridView(views: lines)
        rows.rowSpacing = 8
        rows.columnSpacing = 6
        rows.rowAlignment = .firstBaseline
        rows.column(at: 0).xPlacement = .trailing
        let checks = NSStackView(views: [smoothCheck, loopCheck])
        checks.orientation = .vertical
        checks.alignment = .leading
        checks.spacing = 6
        // A Network cue's boxes stand at the column's foot over the buttons, a Fade's under its merge.
        let top = GeometryColumns.stack(use == .fade ? [rows, checks] : [rows])
        let buttons =
            use == .fade
            ? [zoomOutButton, zoomInButton, NSView(), resetPointsButton]
            : [resetPointsButton, NSView(), zoomOutButton, zoomInButton]
        let footButtons = NSStackView(views: buttons)
        footButtons.spacing = 4
        let foot = NSStackView(views: use == .fade ? [footButtons] : [checks, footButtons])
        foot.orientation = .vertical
        foot.alignment = .leading
        foot.spacing = 12
        for v in [top, foot] as [NSView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            settings.addSubview(v)
        }
        footButtons.widthAnchor.constraint(equalTo: foot.widthAnchor).isActive = true
        settingsRule.translatesAutoresizingMaskIntoConstraints = false
        // The canvas's overlays: the tool strip, the origin pop-up, help, and the selected point's boxes.
        let strip = NSStackView(
            views: toolButtons + [flipVerticalButton, flipHorizontalButton, turnButton, reverseButton])
        strip.orientation = .vertical
        strip.spacing = 3
        // A short canvas squeezes the strip's buttons rather than let it run under the help button.
        strip.distribution = .fillEqually
        let pointFields = NSStackView(views: [pointXField, pointYField])
        pointFields.spacing = 8
        for f in [pointXField, pointYField] { f.widthAnchor.constraint(equalToConstant: 64).isActive = true }
        // The strip and help stand in a scroll view of their own: dragged to the inspector's least height, the
        // column scrolls instead of holding the inspector open or drawing outside the canvas.
        let tools = FlippedView()
        let toolScroll = Self.scrolling(tools, id: "\(use.prefix)-tools-scroll", width: FadePathCanvas.toolColumnWidth)
        for v in [strip, helpButton] as [NSView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            tools.addSubview(v)
        }
        for v in [toolScroll, originPopup, pointFields] as [NSView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            canvas.addSubview(v)
        }
        NSLayoutConstraint.activate([
            customColumn.topAnchor.constraint(equalTo: view.topAnchor),
            customColumn.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            customColumn.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            cw,
            customStack.topAnchor.constraint(equalTo: customColumn.topAnchor, constant: 12),
            customStack.leadingAnchor.constraint(equalTo: customColumn.leadingAnchor, constant: 12),
            customRule.topAnchor.constraint(equalTo: customColumn.topAnchor),
            customRule.bottomAnchor.constraint(equalTo: customColumn.bottomAnchor),
            customRule.trailingAnchor.constraint(equalTo: customColumn.trailingAnchor),
            customRule.widthAnchor.constraint(equalToConstant: 1),
            canvas.topAnchor.constraint(equalTo: view.topAnchor),
            // Under a Network cue's canvas is the tab's help line.
            canvas.bottomAnchor.constraint(
                equalTo: view.bottomAnchor, constant: use == .fade ? 0 : -NetworkFadePanel.footHeight),
            canvas.leadingAnchor.constraint(equalTo: customColumn.trailingAnchor),
            canvas.trailingAnchor.constraint(equalTo: settingsRule.leadingAnchor),
            settingsRule.topAnchor.constraint(equalTo: view.topAnchor),
            settingsRule.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            settingsRule.widthAnchor.constraint(equalToConstant: 1),
            settingsRule.trailingAnchor.constraint(equalTo: settingsScroll.leadingAnchor),
            settingsScroll.topAnchor.constraint(equalTo: view.topAnchor),
            settingsScroll.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            settingsScroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            top.topAnchor.constraint(equalTo: settings.topAnchor, constant: 12),
            top.leadingAnchor.constraint(equalTo: settings.leadingAnchor, constant: 8),
            foot.leadingAnchor.constraint(equalTo: settings.leadingAnchor, constant: 10),
            foot.trailingAnchor.constraint(equalTo: settings.trailingAnchor, constant: -10),
            foot.bottomAnchor.constraint(equalTo: settings.bottomAnchor, constant: -10),
            foot.topAnchor.constraint(greaterThanOrEqualTo: top.bottomAnchor, constant: 8),
            // The tools stand in a column of their own at the canvas's left; the box is fitted
            // to the room beside it (`FadePathCanvas.drawingRoom`), so they never cover it.
            toolScroll.topAnchor.constraint(equalTo: canvas.topAnchor),
            toolScroll.bottomAnchor.constraint(equalTo: canvas.bottomAnchor),
            toolScroll.leadingAnchor.constraint(equalTo: canvas.leadingAnchor),
            strip.topAnchor.constraint(equalTo: tools.topAnchor, constant: 3),
            strip.centerXAnchor.constraint(equalTo: tools.leadingAnchor, constant: FadePathCanvas.toolColumnWidth / 2),
            strip.bottomAnchor.constraint(lessThanOrEqualTo: helpButton.topAnchor, constant: -4),
            originPopup.topAnchor.constraint(equalTo: canvas.topAnchor, constant: 4),
            originPopup.trailingAnchor.constraint(equalTo: canvas.trailingAnchor, constant: -8),
            helpButton.centerXAnchor.constraint(
                equalTo: tools.leadingAnchor, constant: FadePathCanvas.toolColumnWidth / 2),
            helpButton.bottomAnchor.constraint(equalTo: tools.bottomAnchor, constant: -8),
            pointFields.trailingAnchor.constraint(equalTo: canvas.trailingAnchor, constant: -8),
            pointFields.bottomAnchor.constraint(equalTo: canvas.bottomAnchor, constant: -8),
            canvas.widthAnchor.constraint(greaterThanOrEqualToConstant: 120),
        ])
        canvas.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
    }

    /// `content` in a scroll view `width` wide: as tall as the view shows, or as its own rows need. The first is
    /// weaker than the inspector's height (300), so `content` never holds the inspector open.
    private static func scrolling(_ content: NSView, id: String, width: CGFloat) -> NSScrollView {
        let scroll = NSScrollView()
        scroll.setAX(id)
        scroll.drawsBackground = false
        scroll.borderType = .noBorder
        scroll.hasVerticalScroller = true
        scroll.scrollerStyle = .overlay
        scroll.autohidesScrollers = true
        scroll.documentView = content
        content.translatesAutoresizingMaskIntoConstraints = false
        let tall = content.heightAnchor.constraint(equalTo: scroll.contentView.heightAnchor)
        tall.priority = NSLayoutConstraint.Priority(250)
        NSLayoutConstraint.activate([
            scroll.widthAnchor.constraint(equalToConstant: width),
            content.topAnchor.constraint(equalTo: scroll.contentView.topAnchor),
            content.leadingAnchor.constraint(equalTo: scroll.contentView.leadingAnchor),
            content.widthAnchor.constraint(equalToConstant: width),
            tall,
        ])
        return scroll
    }

    // MARK: Showing

    /// Shows a cue's `kind`, a Fade's aimed at a picture of geometry `target` (nil: no Video target) on a
    /// stage of `stage` pixels.
    func show(kind: JSONValue, target: VideoGeometry?, stage: CGSize?) {
        path = FadePathModel(kind: kind)
        let relative = kind["mode"]?.stringValue == "relative"
        let custom = customChosen || path.parameters == 2
        parametersPopup.selectItem(at: custom ? 2 : path.parameters)
        showCustomColumn(custom)
        xAxisPopup.selectItem(at: FadePathModel.axes.firstIndex(of: path.x) ?? 0)
        yAxisPopup.selectItem(at: FadePathModel.axes.firstIndex(of: path.y) ?? 0)
        originPopup.selectItem(at: FadePathModel.origins.firstIndex(of: path.origin) ?? 0)
        canvas.show(path)
        // A relative Fade adds the path to the target's values, so its place on the canvas is the
        // origin; an absolute one starts from the target's own values on the two axes.
        canvas.home = target.map { t in
            relative ? .zero : CGPoint(x: Self.value(of: path.x, in: t), y: Self.value(of: path.y, in: t))
        }
        for f in [widthField, heightField, mergeField] where f !== typing && f.stringValue != reading(f) {
            f.stringValue = reading(f)
        }
        smoothCheck.state = path.smooth ? .on : .off
        loopCheck.state = path.looped ? .on : .off
        refreshPointFields()
        applyEnabled()
    }

    /// The target's value the path's `axis` stands for (a turn is not read back: 0).
    static func value(of axis: String, in g: VideoGeometry) -> Double {
        switch axis {
        case "translation_x": return g.translation.x
        case "translation_y": return g.translation.y
        case "scale_x": return g.scale.x
        case "scale_y": return g.scale.y
        default: return 0
        }
    }

    private func showCustomColumn(_ on: Bool) {
        customWidth?.constant = on ? Self.customColumnWidth : 0
        customColumn.isHidden = !on
        view.needsLayout = true
    }

    private func refreshTools() {
        for b in toolButtons { b.lit = PathTool(rawValue: b.tag) == canvas.tool }
    }

    /// The selected points' boxes: x and y ("(mixed)" for points that differ); none with nothing selected.
    private func refreshPointFields() {
        let chosen = canvas.selection.compactMap { canvas.points.indices.contains($0) ? canvas.points[$0] : nil }
        pointXField.isHidden = chosen.isEmpty
        pointYField.isHidden = chosen.isEmpty
        func text(_ values: [CGFloat]) -> String {
            guard let f = values.first else { return "" }
            return values.allSatisfy({ $0 == f }) ? String(format: "%.1f", f) : loc("inspector.fadePath.mixed")
        }
        for (f, t) in [(pointXField, text(chosen.map(\.x))), (pointYField, text(chosen.map(\.y)))]
        where f !== typing { f.stringValue = t }
    }

    private func applyEnabled() {
        let on = !isLocked
        let controls: [NSControl] = [
            parametersPopup, xAxisPopup, yAxisPopup, originPopup, widthField, heightField, mergeField, smoothCheck,
            loopCheck, zoomOutButton, zoomInButton, resetPointsButton, pointXField, pointYField,
        ]
        for c in controls { c.isEnabled = on }
        let shapes = [flipVerticalButton, flipHorizontalButton, turnButton, reverseButton]
        for b in toolButtons { b.isEnabled = on }
        for b in shapes { b.isEnabled = on && !canvas.points.isEmpty }
        for b in toolButtons + shapes { b.needsDisplay = true }
    }

    // MARK: Actions

    @objc private func parametersChosen() {
        guard !isLocked else { return }
        switch parametersPopup.indexOfSelectedItem {
        case 0:
            customChosen = false
            onEdit?(["x": .string("none"), "y": .string("none")], nil)
        case 1:
            customChosen = false
            onEdit?(["x": .string("translation_x"), "y": .string("translation_y")], nil)
        default:
            // Custom: the axes' own pop-ups come up, with what the axes are now.
            customChosen = true
            showCustomColumn(true)
        }
    }

    @objc private func axisChosen(_ sender: NSPopUpButton) {
        guard !isLocked else { return }
        let i = sender.indexOfSelectedItem
        guard FadePathModel.axes.indices.contains(i) else { return }
        onEdit?([sender === xAxisPopup ? "x" : "y": .string(FadePathModel.axes[i])], nil)
    }

    @objc private func originChosen() {
        guard !isLocked else { return }
        let i = originPopup.indexOfSelectedItem
        guard FadePathModel.origins.indices.contains(i), FadePathModel.origins[i] != path.origin else { return }
        onEdit?(["origin": .string(FadePathModel.origins[i])], nil)
    }

    @objc private func toolChosen(_ sender: NSButton) {
        guard !isLocked, let t = PathTool(rawValue: sender.tag) else { return }
        canvas.tool = t
    }

    @objc private func flipVertical() { canvas.apply(.flipVertical) }
    @objc private func flipHorizontal() { canvas.apply(.flipHorizontal) }
    @objc private func reversePressed() { canvas.apply(.reverse) }
    @objc private func zoomOut() { canvas.zoomBy(1 / 1.25) }
    @objc private func zoomIn() { canvas.zoomBy(1.25) }
    @objc private func resetPoints() { canvas.resetPoints() }

    /// A quarter turn clockwise; with Option held, the other way.
    @objc private func turnPressed() {
        let other = NSApp?.currentEvent?.modifierFlags.contains(.option) ?? false
        canvas.apply(.turn(clockwise: !other))
    }

    @objc private func smoothToggled() {
        guard !isLocked else { return }
        onEdit?(["smooth": .bool(smoothCheck.state == .on)], nil)
    }

    @objc private func loopToggled() {
        guard !isLocked else { return }
        onEdit?(["loop": .bool(loopCheck.state == .on)], nil)
    }

    /// The keys, in a popover (QLab 5 has one too; ours lists what this canvas does).
    @objc private func helpPressed() {
        if let p = helpPopover, p.isShown {
            p.close()
            return
        }
        let lines = NSTextField(wrappingLabelWithString: loc("inspector.fadePath.help.text"))
        lines.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        lines.preferredMaxLayoutWidth = 300
        lines.setAX("\(use.prefix)-help-text")
        let title = NSTextField(labelWithString: loc("inspector.fadePath.help.title"))
        title.font = .boldSystemFont(ofSize: NSFont.smallSystemFontSize)
        let stack = NSStackView(views: [title, lines])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 8
        stack.edgeInsets = NSEdgeInsets(top: 12, left: 12, bottom: 12, right: 12)
        let controller = NSViewController()
        controller.view = stack
        let popover = NSPopover()
        popover.contentViewController = controller
        popover.behavior = .transient
        popover.show(relativeTo: helpButton.bounds, of: helpButton, preferredEdge: .maxY)
        helpPopover = popover
    }

    // MARK: Typed values

    /// Commits the box being typed in, before Save, Close, Quit or Show Mode. False: it was refused, so the
    /// caller must stop.
    func commitTyping() -> Bool {
        guard let typing else { return true }
        refused = false
        typing.window?.makeFirstResponder(nil)
        return !refused
    }

    func controlTextDidBeginEditing(_ obj: Notification) { typing = obj.object as? NSTextField }

    /// Return commits and gives the keys back, as in the tab's other boxes; Esc puts the shown value back.
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        // An aborted edit posts no end of editing.
        if selector == #selector(NSResponder.cancelOperation(_:)) { typing = nil }
        guard control.endTyping(by: selector) else { return false }
        if selector == #selector(NSResponder.cancelOperation(_:)), let f = control as? NSTextField {
            if [pointXField, pointYField].contains(f) { refreshPointFields() } else { f.stringValue = reading(f) }
        }
        return true
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        typing = nil
        guard let f = obj.object as? NSTextField, !isLocked else { return }
        let text = f.stringValue.trimmingCharacters(in: .whitespaces)
        let number = Double(text)
        // Left as it reads (clicked into and out of, "---" included) is no edit.
        if [widthField, heightField, mergeField].contains(f), text == reading(f) { return }
        func refuse(_ key: String) {
            refused = true
            onRefuse?(loc(key))
            f.stringValue = reading(f)
        }
        switch f {
        case widthField, heightField:
            guard let v = number, v.isFinite, (1...FadePathModel.maxValue).contains(v) else {
                return refuse("inspector.fadePath.badSize")
            }
            onEdit?([f === widthField ? "width" : "height": .double(v)], nil)
        case mergeField:
            guard let v = number, v.isFinite, (0...100).contains(v) else {
                return refuse("inspector.fadePath.badMerge")
            }
            onEdit?(["merge": .double(v / 100)], nil)
        case pointXField, pointYField:
            // "(mixed)" left as it is is no edit.
            if number == nil, text == loc("inspector.fadePath.mixed") || text.isEmpty { return refreshPointFields() }
            guard let v = number, v.isFinite, abs(v) <= FadePathModel.maxValue else {
                refused = true
                onRefuse?(loc("inspector.fadePath.badPoint"))
                return refreshPointFields()
            }
            if f === pointXField { canvas.moveSelected(x: v) } else { canvas.moveSelected(y: v) }
        default: break
        }
    }

    /// What `field` shows for the path as it is.
    private func reading(_ f: NSTextField) -> String {
        switch f {
        case widthField: return GeometryControls.number(path.width)
        case heightField: return GeometryControls.number(path.height)
        default:
            return path.points.count < 2
                ? loc("inspector.fadePath.merge.none") : GeometryControls.number((path.merge * 100).rounded())
        }
    }
}
