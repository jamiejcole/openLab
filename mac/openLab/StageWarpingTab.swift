// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The stage editor's Warping tab (VID-08; QLab 5 manual pp. 230-232, UI map
/// `window.video-stage-editor.warping.demo`): beside the region table a box with the selected
/// region's middle and chosen point on its output route (pixels from the route's centre, x to the
/// right and y upwards, as the Layout tab measures the stage), its mesh cells across and down
/// (steppers through 1, 2, 4, 8, 16 and 32) and the two resets; under it the route the canvas
/// shows, the route's warping type and the point-links menu; the canvas (`WarpCanvasView`); at
/// the foot the guide-line pop-up beside the scale.
///
/// Like the rest of the editor it holds nothing the engine does not: a drag is one undo step
/// (its steps share a coalesce key), a key press or a typed value one step each; a point linked to
/// other regions' points moves them in the same step.
@MainActor
final class StageWarpingTab: NSObject, NSTextFieldDelegate {
    private unowned let editor: StageEditorWindowController
    static let id = StageEditorWindowController.id

    let box = NSBox()
    let heading = NSTextField(labelWithString: "")
    let centreXField = NSTextField()
    let centreYField = NSTextField()
    let pointXField = NSTextField()
    let pointYField = NSTextField()
    let columnsLabel = NSTextField(labelWithString: "1")
    let rowsLabel = NSTextField(labelWithString: "1")
    let columnsStepper = NSStepper()
    let rowsStepper = NSStepper()
    let stageSizeButton = NSButton(title: loc("stageEditor.warp.stageSize"), target: nil, action: nil)
    let routeSizeButton = NSButton(title: loc("stageEditor.warp.routeSize"), target: nil, action: nil)
    /// The row under the box: the route shown, the warping type and the links menu.
    let tools = NSStackView()
    let routeLabel = NSTextField(labelWithString: "")
    let kindPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    let linkMenu = NSPopUpButton(frame: .zero, pullsDown: true)
    let guidesLabel = NSTextField(labelWithString: loc("stageEditor.warp.guides"))
    let guidesPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    let canvas = WarpCanvasView()
    let scroll = NSScrollView()

    /// The chosen control point of the selected region (an index into its points).
    private(set) var selectedPoint: Int?
    /// The region the chosen point belongs to: another region drops it.
    private var pointRegion: ModelID?
    /// The regions the canvas shows, in its order.
    private(set) var shown: [RegionRow] = []
    /// The route the canvas shows (the selected region's), nil when it has none.
    private(set) var route: ModelObject?
    var kind: WarpKind { WarpKind(json: route?.raw["warp"]) }
    private var dragCounter = 0
    private var dragKey: String?
    /// The shown regions' warps when the drag began: linked partners move from these.
    private var dragStart: [ModelID: RegionWarp] = [:]
    private var dragPending: (command: Command, key: String)?
    private var dragScheduled = false
    /// The selected region's warp as the last key press left it (a held key outruns the engine).
    private var nudgeBase: (region: ModelID, warps: [ModelID: RegionWarp])?
    private var nudgesSent = 0

    /// The guide-line choices: cells across by down, across counted first, 4 x 4 the default.
    static let guideChoices: [(Int, Int)] = (1...4).flatMap { r in (1...4).map { c in (c, r) } }

    init(editor: StageEditorWindowController) {
        self.editor = editor
        super.init()
        build()
    }

    // MARK: Building

    private func label(_ key: String) -> NSTextField {
        let l = NSTextField(labelWithString: loc(key))
        l.alignment = .right
        l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        l.setContentHuggingPriority(.required, for: .horizontal)
        l.setContentCompressionResistancePriority(.required, for: .horizontal)
        return l
    }

    private func number(_ field: NSTextField, _ id: String, _ label: String) {
        field.setAX("\(Self.id)-\(id)", label: label)
        field.controlSize = .small
        field.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        field.alignment = .right
        field.delegate = self
        field.widthAnchor.constraint(equalToConstant: 56).isActive = true
    }

    private func small(_ control: NSControl) {
        control.controlSize = .small
        control.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
    }

    private func caption(_ key: String) -> NSTextField {
        let l = NSTextField(labelWithString: loc(key))
        l.font = .systemFont(ofSize: NSFont.smallSystemFontSize - 1)
        l.textColor = .secondaryLabelColor
        l.alignment = .center
        return l
    }

    private func build() {
        heading.setAX("\(Self.id)-warp-heading")
        heading.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
        number(centreXField, "warp-centre-x", loc("stageEditor.warp.centreX"))
        number(centreYField, "warp-centre-y", loc("stageEditor.warp.centreY"))
        number(pointXField, "warp-point-x", loc("stageEditor.warp.pointX"))
        number(pointYField, "warp-point-y", loc("stageEditor.warp.pointY"))
        for (l, stepper, id, key) in [
            (columnsLabel, columnsStepper, "warp-columns", "stageEditor.warp.acrossStepper"),
            (rowsLabel, rowsStepper, "warp-rows", "stageEditor.warp.downStepper"),
        ] {
            l.setAX("\(Self.id)-\(id)")
            l.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
            l.alignment = .right
            l.widthAnchor.constraint(equalToConstant: 22).isActive = true
            stepper.setAX("\(Self.id)-\(id)-stepper", label: loc(key))
            stepper.controlSize = .small
            // The power of two: 0 is one cell, 5 is 32.
            stepper.minValue = 0
            stepper.maxValue = 5
            stepper.increment = 1
            stepper.valueWraps = false
            stepper.target = self
            stepper.action = #selector(meshStepped)
        }
        let times = NSTextField(labelWithString: "×")
        times.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        let across = NSStackView(views: [columnsLabel, columnsStepper])
        across.spacing = 2
        let down = NSStackView(views: [rowsLabel, rowsStepper])
        down.spacing = 2
        let meshGrid = NSGridView(views: [
            [across, times, down],
            [caption("stageEditor.warp.across"), NSGridCell.emptyContentView, caption("stageEditor.warp.down")],
        ])
        meshGrid.rowSpacing = 2
        meshGrid.columnSpacing = 4
        meshGrid.column(at: 0).xPlacement = .center
        meshGrid.column(at: 2).xPlacement = .center
        let meshTitle = label("stageEditor.warp.mesh")
        meshTitle.alignment = .center
        let mesh = NSStackView(views: [meshTitle, meshGrid])
        mesh.orientation = .vertical
        mesh.spacing = 4
        let fields = NSGridView(views: [
            [label("stageEditor.warp.centre"), centreXField, centreYField],
            [label("stageEditor.warp.point"), pointXField, pointYField],
        ])
        fields.rowSpacing = 10
        fields.columnSpacing = 6
        fields.rowAlignment = .firstBaseline
        let top = NSStackView(views: [fields, mesh])
        top.alignment = .top
        top.spacing = 14
        for (button, id, action, tip) in [
            (stageSizeButton, "warp-stage-size", #selector(resetToStage), "stageEditor.warp.stageSize.tip"),
            (routeSizeButton, "warp-route-size", #selector(resetToRoute), "stageEditor.warp.routeSize.tip"),
        ] {
            button.setAX("\(Self.id)-\(id)", label: button.title)
            small(button)
            button.bezelStyle = .rounded
            button.target = self
            button.action = action
            button.toolTip = loc(tip)
        }
        let separator = NSBox()
        separator.boxType = .separator
        let resets = NSStackView(views: [label("stageEditor.warp.reset"), stageSizeButton, routeSizeButton])
        resets.spacing = 8
        stageSizeButton.widthAnchor.constraint(equalTo: routeSizeButton.widthAnchor).isActive = true
        let stack = NSStackView(views: [heading, top, separator, resets])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 8
        stack.edgeInsets = NSEdgeInsets(top: 8, left: 10, bottom: 10, right: 10)
        separator.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -20).isActive = true
        box.boxType = .custom
        box.cornerRadius = 6
        box.borderWidth = 1
        box.borderColor = .separatorColor
        box.fillColor = .clear
        box.contentViewMargins = .zero
        box.contentView = stack
        box.setAX("\(Self.id)-warp-box")
        box.widthAnchor.constraint(equalToConstant: StageEditorWindowController.regionBoxWidth).isActive = true
        box.setContentCompressionResistancePriority(.required, for: .horizontal)

        // The row under the box.
        let viewing = NSTextField(labelWithString: loc("stageEditor.warp.viewing"))
        viewing.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        viewing.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(600), for: .horizontal)
        routeLabel.setAX("\(Self.id)-warp-route")
        routeLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .medium)
        routeLabel.lineBreakMode = .byTruncatingTail
        routeLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(500), for: .horizontal)
        kindPopup.setAX("\(Self.id)-warp-kind", label: loc("stageEditor.warp.kind"))
        small(kindPopup)
        for k in WarpKind.allCases {
            kindPopup.addItem(withTitle: loc("stageEditor.warp.kind.\(k.rawValue)"))
            kindPopup.lastItem?.representedObject = k.rawValue
        }
        kindPopup.target = self
        kindPopup.action = #selector(kindChosen)
        kindPopup.setContentCompressionResistancePriority(.required, for: .horizontal)
        linkMenu.setAX("\(Self.id)-warp-links", label: loc("stageEditor.warp.links"))
        small(linkMenu)
        let menu = NSMenu()
        let title = NSMenuItem(title: "", action: nil, keyEquivalent: "")
        title.image = NSImage(systemSymbolName: "gearshape", accessibilityDescription: loc("stageEditor.warp.links"))
        menu.addItem(title)
        menu.addItem(withTitle: loc("stageEditor.warp.link"), action: #selector(linkChosen), keyEquivalent: "")
        menu.addItem(withTitle: loc("stageEditor.warp.unlink"), action: #selector(unlinkChosen), keyEquivalent: "")
        for item in menu.items.dropFirst() { item.target = self }
        linkMenu.menu = menu
        linkMenu.setContentCompressionResistancePriority(.required, for: .horizontal)
        tools.setViews([viewing, routeLabel], in: .leading)
        tools.setViews([label("stageEditor.warp.kind"), kindPopup, linkMenu], in: .trailing)
        tools.spacing = 6
        tools.setAX("\(Self.id)-warp-tools")

        // The canvas, in a scroll view like the Layout tab's.
        canvas.setAX("\(Self.id)-warp-canvas", label: loc("stageEditor.warp.canvas"))
        canvas.translatesAutoresizingMaskIntoConstraints = true
        canvas.onSelect = { [weak self] i in self?.regionClicked(i) }
        canvas.onSelectPoint = { [weak self] i in self?.pointChosen(i) }
        canvas.onWarpChanged = { [weak self] i, w, moved, final in self?.dragged(i, w, moved: moved, final: final) }
        canvas.onNudge = { [weak self] dx, dy in self?.nudged(dx, dy) }
        scroll.documentView = canvas
        scroll.hasVerticalScroller = true
        scroll.hasHorizontalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = true
        scroll.backgroundColor = .underPageBackgroundColor
        scroll.borderType = .noBorder
        scroll.setAX("\(Self.id)-warp-scroll")
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        scroll.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .vertical)
        scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 120).isActive = true

        guidesLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        guidesLabel.setContentCompressionResistancePriority(.required, for: .horizontal)
        guidesPopup.setAX("\(Self.id)-warp-guides", label: loc("stageEditor.warp.guidesPopup"))
        small(guidesPopup)
        for (c, r) in Self.guideChoices {
            guidesPopup.addItem(withTitle: "\(c)×\(r)")
            guidesPopup.lastItem?.representedObject = [c, r]
        }
        guidesPopup.selectItem(at: Self.guideChoices.count - 1)
        guidesPopup.target = self
        guidesPopup.action = #selector(guidesChosen)
        guidesPopup.setContentCompressionResistancePriority(.required, for: .horizontal)
    }

    // MARK: Drawing

    /// Pixels of the route shown, nil with none.
    private var routeSize: (Int, Int)? {
        guard let raw = route?.raw else { return nil }
        return (Int(raw["width"]?.doubleValue ?? 0), Int(raw["height"]?.doubleValue ?? 0))
    }

    /// A place on the route (fractions) in pixels from its centre, y upwards.
    func pixels(_ p: CGPoint) -> (x: Double, y: Double) {
        let (w, h) = routeSize ?? (0, 0)
        return ((p.x - 0.5) * Double(w), (0.5 - p.y) * Double(h))
    }

    /// The warp of a region as the model holds it (a shape the engine never sends: unwarped).
    func warp(_ r: RegionRow) -> RegionWarp { RegionWarp(json: r.warp) ?? .identity() }

    /// Draws the tab for `regions` with `selected` chosen (its index).
    func render(regions: [RegionRow], selected index: Int?) {
        let region = index.map { regions[$0] }
        if region?.id != pointRegion {
            pointRegion = region?.id
            selectedPoint = nil
            canvas.cancelGesture()
            for f in [centreXField, centreYField, pointXField, pointYField] { f.abortEditing() }
        }
        route = region?.route.flatMap { id in editor.routes.first { $0.id == id } }
        let all = [centreXField, centreYField, pointXField, pointYField] as [NSControl]
        let controls =
            all + [columnsStepper, rowsStepper, stageSizeButton, routeSizeButton, kindPopup, linkMenu, guidesPopup]
        guard let region, let index, let route, let (w, h) = routeSize else {
            shown = []
            heading.stringValue =
                index.map { String(format: loc("stageEditor.regionHeading"), RegionColour.letter($0)) }
                ?? loc("stageEditor.noRegion")
            for c in controls { c.isEnabled = false }
            for l in [columnsLabel, rowsLabel] { l.textColor = .disabledControlTextColor }
            for f in [centreXField, centreYField, pointXField, pointYField] {
                editor.show(f, StageEditorWindowController.dash)
            }
            columnsLabel.stringValue = "1"
            rowsLabel.stringValue = "1"
            routeLabel.stringValue = StageEditorWindowController.dash
            canvas.regions = []
            canvas.selected = nil
            canvas.message =
                index.map { String(format: loc("stageEditor.warp.noRoute"), RegionColour.letter($0)) } ?? ""
            return
        }
        for c in controls { c.isEnabled = true }
        for l in [columnsLabel, rowsLabel] { l.textColor = .labelColor }
        heading.stringValue = String(format: loc("stageEditor.regionHeading"), RegionColour.letter(index))
        routeLabel.stringValue = VideoSettingsPane.routeTitle(route, outputs: editor.store.videoOutputs)
        let kind = self.kind
        kindPopup.selectItem(at: WarpKind.allCases.firstIndex(of: kind) ?? 0)
        shown = regions.filter { $0.route == route.id }
        let letters = Dictionary(uniqueKeysWithValues: regions.enumerated().map { ($1.id, $0) })
        var drawn = shown.map { r in
            WarpCanvasRegion(
                letter: RegionColour.letter(letters[r.id] ?? 0), colour: RegionColour.of(letters[r.id] ?? 0),
                warp: warp(r))
        }
        // A region under the pointer keeps the shape the drag shows until the engine has it.
        if let d = canvas.draggedIndex, drawn.indices.contains(d), canvas.regions.indices.contains(d),
            canvas.regions[d].letter == drawn[d].letter
        {
            drawn[d].warp = canvas.regions[d].warp
        }
        canvas.message = nil
        canvas.kind = kind
        canvas.routeSize = NSSize(width: w, height: h)
        canvas.regions = drawn
        let position = shown.firstIndex { $0.id == region.id }
        canvas.selected = position
        let current = position.map { drawn[$0].warp } ?? warp(region)
        if let p = selectedPoint, !current.editable(kind).contains(p) { selectedPoint = nil }
        canvas.selectedPoint = selectedPoint
        let centre = pixels(current.centre(kind))
        editor.show(centreXField, StageEditorWindowController.format(round1(centre.x)))
        editor.show(centreYField, StageEditorWindowController.format(round1(centre.y)))
        if let p = selectedPoint {
            let at = pixels(current.points[p])
            editor.show(pointXField, StageEditorWindowController.format(round1(at.x)))
            editor.show(pointYField, StageEditorWindowController.format(round1(at.y)))
        } else {
            editor.show(pointXField, StageEditorWindowController.dash)
            editor.show(pointYField, StageEditorWindowController.dash)
        }
        pointXField.isEnabled = selectedPoint != nil
        pointYField.isEnabled = selectedPoint != nil
        columnsLabel.stringValue = String(current.columns)
        rowsLabel.stringValue = String(current.rows)
        columnsStepper.integerValue = current.columns.trailingZeroBitCount
        rowsStepper.integerValue = current.rows.trailingZeroBitCount
    }

    private func round1(_ v: Double) -> Double { (v * 10).rounded() / 10 }

    /// The guide lines chosen at the foot.
    @objc func guidesChosen() {
        guard let pair = guidesPopup.selectedItem?.representedObject as? [Int], pair.count == 2 else { return }
        canvas.guides = (pair[0], pair[1])
    }

    // MARK: Selecting

    private func regionClicked(_ i: Int) {
        guard shown.indices.contains(i), let index = editor.regions.firstIndex(where: { $0.id == shown[i].id })
        else { return }
        editor.selectRegion(index: index)
    }

    private func pointChosen(_ i: Int?) {
        editor.endTyping()
        selectedPoint = i
        editor.redraw()
    }

    // MARK: Editing

    private var selectedRegion: RegionRow? { shown.first { $0.id == editor.selected } }

    /// The commands that set `region`'s warp to `w`, with every linked partner of the point that
    /// moved from `from` to `to` moved there too (from `starts`, the warps the gesture began with).
    private func commands(
        _ region: RegionRow, _ w: RegionWarp, moved: (from: CGPoint, to: CGPoint)?, starts: [ModelID: RegionWarp]
    ) -> Command? {
        let stage = editor.stageID
        var list: [Command] = [.setRegionWarp(stage: stage, region.id, w.json)]
        if let moved {
            let key = RegionWarp.quantised(moved.from)
            for other in shown where other.id != region.id {
                let start = starts[other.id] ?? warp(other)
                for i in start.linked where start.points.indices.contains(i) && start.points[i] == key {
                    // A region dragged earlier in this gesture moves on from where it began.
                    let moved = WarpGesture.move(start, kind, point: i, to: moved.to)
                    list.append(.setRegionWarp(stage: stage, other.id, moved.json))
                }
            }
        }
        return list.count == 1 ? list[0] : Command.transaction(list)
    }

    /// A drag on the canvas: each step one edit of the region's whole warp (and its linked
    /// partners'), all the steps of a drag with one key so they are one undo step. Steps that
    /// arrive while one is on its way are folded into the latest.
    private func dragged(_ i: Int, _ w: RegionWarp, moved: (from: CGPoint, to: CGPoint)?, final: Bool) {
        guard shown.indices.contains(i) else { return }
        // Another computer's show may only be looked at.
        if let code = editor.store.editRefusal {
            return editor.refuse(EngineError.engine(code: code, message: "").detailText)
        }
        let region = shown[i]
        if dragKey == nil {
            dragCounter += 1
            dragKey = "warp-drag-\(dragCounter)"
            dragStart = Dictionary(uniqueKeysWithValues: shown.map { ($0.id, warp($0)) })
        }
        let key = dragKey ?? ""
        let starts = dragStart
        if final { dragKey = nil }
        if let p = selectedPoint { canvas.selectedPoint = p }
        guard dragPending != nil || warp(region) != w, let command = commands(region, w, moved: moved, starts: starts)
        else { return }
        dragPending = (command, key)
        renderFields(w)
        guard !dragScheduled else { return }
        dragScheduled = true
        let store = editor.store
        editor.edit { [weak self] in
            self?.dragScheduled = false
            // Only this task clears the pending step: it is there unless the tab went.
            guard let self, let next = self.dragPending else { return .success(OkBody()) }
            self.dragPending = nil
            return await store.send(command: next.command, coalesce: next.key)
        }
    }

    /// The middle and point fields follow a drag at once.
    private func renderFields(_ w: RegionWarp) {
        let centre = pixels(w.centre(kind))
        editor.show(centreXField, StageEditorWindowController.format(round1(centre.x)))
        editor.show(centreYField, StageEditorWindowController.format(round1(centre.y)))
        if let p = selectedPoint, w.points.indices.contains(p) {
            let at = pixels(w.points[p])
            editor.show(pointXField, StageEditorWindowController.format(round1(at.x)))
            editor.show(pointYField, StageEditorWindowController.format(round1(at.y)))
        }
    }

    /// One edit of the selected region: its new warp from `make` (given its warp now, or as the
    /// last key press left it), with the point that moved for its linked partners.
    private func editSelected(
        nudge: Bool = false, _ make: (RegionWarp) -> (RegionWarp, moved: (from: CGPoint, to: CGPoint)?)?
    ) {
        guard let region = selectedRegion else { return }
        let base = nudge ? nudgeBase.flatMap { $0.region == region.id ? $0.warps : nil } : nil
        let starts = base ?? Dictionary(uniqueKeysWithValues: shown.map { ($0.id, warp($0)) })
        let start = starts[region.id] ?? warp(region)
        guard let (w, moved) = make(start), w != start, let command = commands(region, w, moved: moved, starts: starts)
        else { return }
        if nudge {
            var next = starts
            next[region.id] = w
            if let moved {
                for other in shown where other.id != region.id {
                    let s = starts[other.id] ?? warp(other)
                    let key = RegionWarp.quantised(moved.from)
                    for i in s.linked where s.points.indices.contains(i) && s.points[i] == key {
                        next[other.id] = WarpGesture.move(s, kind, point: i, to: moved.to)
                    }
                }
            }
            nudgeBase = (region.id, next)
            nudgesSent += 1
        }
        let store = editor.store
        editor.edit { [weak self] in
            let result = await store.send(command: command)
            if nudge {
                self?.nudgesSent -= 1
                if self?.nudgesSent == 0 { self?.nudgeBase = nil }
            }
            return result
        }
    }

    /// An arrow key: the chosen point moves a route pixel (Shift: ten); at the raster's edge it stops.
    private func nudged(_ dx: Int, _ dy: Int) {
        guard let p = selectedPoint, let (w, h) = routeSize, w > 0, h > 0 else { return }
        let kind = self.kind
        editSelected(nudge: true) { start in
            guard start.points.indices.contains(p) else { return nil }
            let from = start.points[p]
            let to = CGPoint(x: from.x + Double(dx) / Double(w), y: from.y + Double(dy) / Double(h))
            let out = WarpGesture.move(start, kind, point: p, to: to)
            return (out, (from, out.points[p]))
        }
    }

    @objc private func meshStepped(_ sender: NSStepper) {
        let typed = editor.endTyping()
        guard let region = selectedRegion else { return }
        let w = warp(region)
        let columns = 1 << columnsStepper.integerValue
        let rows = 1 << rowsStepper.integerValue
        guard (columns, rows) != (w.columns, w.rows) else { return }
        selectedPoint = nil
        let stage = editor.stageID
        let store = editor.store
        editor.edit(after: typed) {
            await store.send(command: .setRegionMeshSplits(stage: stage, region.id, columns: columns, rows: rows))
        }
    }

    /// Both resets give one mesh cell with the region filling its route: a region always fills
    /// its route (its place on the stage says what of the stage it shows), so its stage size on
    /// the route is the route's.
    @objc private func resetToStage() { reset() }
    @objc private func resetToRoute() { reset() }

    private func reset() {
        let typed = editor.endTyping()
        guard let region = selectedRegion, region.warp != nil else { return }
        selectedPoint = nil
        let stage = editor.stageID
        let store = editor.store
        editor.edit(after: typed) { await store.send(command: .setRegionWarp(stage: stage, region.id, .null)) }
    }

    @objc private func kindChosen() {
        let typed = editor.endTyping()
        guard let route, let raw = kindPopup.selectedItem?.representedObject as? String,
            let kind = WarpKind(rawValue: raw),
            kind != self.kind
        else { return }
        let store = editor.store
        editor.edit(after: typed) { await store.send(command: .setRouteWarpKind(route.id, kind)) }
    }

    /// Links the points of the route's regions that sit exactly where another's do: one step.
    @objc func linkChosen() {
        let typed = editor.endTyping()
        let warps = shown.map(warp)
        let linked = WarpGesture.linkIdentical(warps, kind)
        sendAll(zip(shown, zip(warps, linked)).compactMap { $1.0 == $1.1 ? nil : ($0, $1.1) }, after: typed)
    }

    /// Unlinks every point of the route's regions: one step.
    @objc func unlinkChosen() {
        let typed = editor.endTyping()
        let changed = shown.compactMap { r -> (RegionRow, RegionWarp)? in
            var w = warp(r)
            guard !w.linked.isEmpty else { return nil }
            w.linked = []
            return (r, w)
        }
        sendAll(changed, after: typed)
    }

    private func sendAll(_ changes: [(RegionRow, RegionWarp)], after typed: Bool) {
        let stage = editor.stageID
        guard let command = Command.transaction(changes.map { .setRegionWarp(stage: stage, $0.0.id, $0.1.json) })
        else { return }
        let store = editor.store
        editor.edit(after: typed) { await store.send(command: command) }
    }

    // MARK: Typing

    /// Whether `field` is one of the tab's.
    func owns(_ field: NSTextField) -> Bool {
        [centreXField, centreYField, pointXField, pointYField].contains { $0 === field }
    }

    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? NSTextField else { return }
        guard editor.committed(field) else { return }
        let text = field.stringValue.trimmingCharacters(in: .whitespaces)
        guard let v = Double(text), v.isFinite, abs(v) <= 100_000 else {
            return editor.refuse(loc("stageEditor.badNumber"))
        }
        guard let (w, h) = routeSize, w > 0, h > 0 else { return }
        let kind = self.kind
        // Typed pixels from the route's centre, y upwards, as a fraction of the route.
        let fx = v / Double(w) + 0.5
        let fy = 0.5 - v / Double(h)
        switch field {
        case centreXField, centreYField:
            editSelected { start in
                let c = start.centre(kind)
                let d = field === centreXField ? (fx - c.x, 0.0) : (0.0, fy - c.y)
                return (WarpGesture.translate(start, kind, dx: d.0, dy: d.1), nil)
            }
        case pointXField, pointYField:
            guard let p = selectedPoint else { return }
            editSelected { start in
                guard start.points.indices.contains(p) else { return nil }
                let from = start.points[p]
                let to = field === pointXField ? CGPoint(x: fx, y: from.y) : CGPoint(x: from.x, y: fy)
                let out = WarpGesture.move(start, kind, point: p, to: to)
                return (out, (from, out.points[p]))
            }
        default:
            break
        }
    }

    /// Return commits the field and keeps the window open; Esc drops what was typed.
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        editor.control(control, textView: textView, doCommandBy: selector)
    }
}
