// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// What a Network cue's Settings tab shows beside or under its message (CT-30; QLab 5 manual pp.
/// 366-369; UI map `inspector.network.settings`, its 1D and 2D fade captures).
enum NetworkFadeLayout: Equatable {
    /// The message over the tab's whole width: no fade, or selected cues whose fades differ.
    case message
    /// A 1D fade: the curve's graph, and From, To and the curve's shape at the right.
    case curve
    /// A 2D fade: the path's canvas and settings, with the live preview switch at the foot.
    case path
}

/// The Settings tab's fade controls and the tab's layout for each kind of fade. The From and To boxes
/// are the inspector's own fields (`InspectorField.networkFrom`, `.networkTo`); every other change goes
/// out through `onCurve` or `onPath`.
@MainActor
final class NetworkFadePanel: NSObject {
    /// An edit of a 1D fade's curve.
    enum CurveEdit: Equatable {
        case shape(FadeCurveSpec.Kind)
        /// The points of the curve shown, custom; `gesture` names the drag it belongs to.
        case points([FadeCurveSpec.Point], gesture: Int?)
        /// Back to the straight line: the points go, whatever each cue's shape.
        case reset
    }

    /// The shapes the pop-up offers, in its order; then a line and the reset.
    static let shapes: [FadeCurveSpec.Kind] = [.custom, .linear]
    /// The reset's place in the pop-up, after the shapes and a line.
    static let resetItem = shapes.count + 1
    static let numberTypes = ["floats", "integers"]
    /// The height of the row under the message that holds the help line.
    static let footHeight: CGFloat = 36
    static let messageWidth: CGFloat = 324

    let view = NSView()
    let numberLabel = NSTextField(labelWithString: loc("inspector.network.as"))
    let numberPopup = NSPopUpButton()
    let fromField = NSTextField()
    let toField = NSTextField()
    let curvePopup = NSPopUpButton()
    let graph = FadeCurveView(rising: true)
    let path = FadePathPanel(use: .network)
    let previewButton = NSButton(title: loc("inspector.preview"), target: nil, action: nil)
    /// In place of the graph or the canvas while the selected cues' curves or paths differ.
    let differLabel = NSTextField(wrappingLabelWithString: "")
    var onCurve: ((CurveEdit) -> Void)?
    var onPath: (([String: JSONValue], _ coalesce: String?) -> Void)?
    var onHold: ((Bool) -> Void)?
    private let curveColumn = NSView()
    private let footRule = GeometryRule()
    private(set) var layout = NetworkFadeLayout.message
    private var layouts: [NetworkFadeLayout: [NSLayoutConstraint]] = [:]
    /// The curve shown, nil while the selected cues' differ.
    private(set) var curve: FadeCurveSpec.Shape?
    private var curveCue: ModelID?
    /// The drag of a curve point under way, whose edits share an undo step.
    private var gesture: Int?
    private static var gestures = 0
    var isLocked = false {
        didSet {
            if isLocked { endDrag() }
            path.isLocked = isLocked
            applyEnabled()
        }
    }

    override init() {
        super.init()
        numberPopup.setAX("inspector-network-number-type", label: loc("inspector.network.numberType"))
        for key in Self.numberTypes {
            numberPopup.menu?.addItem(
                NSMenuItem(title: loc("inspector.network.numberType.\(key)"), action: nil, keyEquivalent: ""))
        }
        curvePopup.setAX("inspector-network-curve", label: loc("inspector.network.curve"))
        curvePopup.autoenablesItems = false
        for shape in Self.shapes {
            curvePopup.menu?.addItem(
                NSMenuItem(
                    title: loc("inspector.network.curve.\(shape.rawValue)"), action: nil, keyEquivalent: ""))
        }
        curvePopup.menu?.addItem(.separator())
        curvePopup.menu?.addItem(
            NSMenuItem(title: loc("inspector.network.curve.reset"), action: nil, keyEquivalent: ""))
        curvePopup.target = self
        curvePopup.action = #selector(curveChosen)
        for popup in [numberPopup, curvePopup] {
            popup.controlSize = .small
            popup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        for f in [fromField, toField] {
            f.controlSize = .small
            f.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        }
        graph.setAX("inspector-network-graph")
        graph.label = loc("inspector.network.graph")
        graph.onEdit = { [weak self] points, phase in self?.pointsEdited(points, phase) }
        path.onEdit = { [weak self] parts, coalesce in self?.onPath?(parts, coalesce) }
        path.onHold = { [weak self] on in self?.onHold?(on) }
        previewButton.bezelStyle = .rounded
        previewButton.controlSize = .small
        previewButton.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        previewButton.setAX("inspector-network-preview", label: loc("inspector.preview"))
        differLabel.setAX("inspector-network-differ")
        differLabel.alignment = .center
        differLabel.textColor = .secondaryLabelColor
    }

    // MARK: Layout

    /// Lays the tab out under `top` (the destination row): the message, what its fade needs, and the
    /// help line.
    func layOut(top: NSView, message: NSView, hint: NSView) {
        let topRule = GeometryRule()
        let columnRule = GeometryRule()
        for v in [message, graph, curveColumn, path.view, differLabel, topRule, footRule, hint, previewButton, top]
            as [NSView]
        {
            v.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(v)
        }
        let rows = NSGridView(views: [
            [GeometryColumns.label("inspector.network.from"), fromField],
            [GeometryColumns.label("inspector.network.to"), toField],
        ])
        rows.rowSpacing = 8
        rows.columnSpacing = 6
        rows.rowAlignment = .firstBaseline
        rows.column(at: 0).xPlacement = .trailing
        for v in [columnRule, rows, curvePopup] as [NSView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            curveColumn.addSubview(v)
        }
        curveColumn.clipsToBounds = true
        let side = FadePathPanel.settingsWidth
        for v in [message, hint, graph, differLabel] {
            v.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
            v.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .vertical)
            v.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        }
        message.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        // Weaker than the inspector's own height (300), so the message never holds the inspector open.
        let tall = message.heightAnchor.constraint(greaterThanOrEqualToConstant: 48)
        tall.priority = NSLayoutConstraint.Priority(250)
        // The column's boxes never lie over one another: in a tab shorter than they need, it clips.
        let popupFoot = curvePopup.bottomAnchor.constraint(equalTo: curveColumn.bottomAnchor, constant: -10)
        popupFoot.priority = NSLayoutConstraint.Priority(250)
        NSLayoutConstraint.activate([
            top.topAnchor.constraint(equalTo: view.topAnchor, constant: 8),
            top.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
            top.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -12),
            topRule.topAnchor.constraint(equalTo: top.bottomAnchor, constant: 8),
            topRule.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            topRule.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            topRule.heightAnchor.constraint(equalToConstant: 1),
            message.topAnchor.constraint(equalTo: topRule.bottomAnchor, constant: 8),
            message.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
            message.bottomAnchor.constraint(equalTo: footRule.topAnchor, constant: -8),
            message.heightAnchor.constraint(greaterThanOrEqualToConstant: 20),
            tall,
            footRule.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            footRule.heightAnchor.constraint(equalToConstant: 1),
            footRule.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -Self.footHeight),
            hint.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
            hint.centerYAnchor.constraint(equalTo: view.bottomAnchor, constant: -Self.footHeight / 2),
            hint.heightAnchor.constraint(lessThanOrEqualToConstant: Self.footHeight - 4),
            previewButton.centerYAnchor.constraint(equalTo: hint.centerYAnchor),
            previewButton.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -side - 10),
            graph.topAnchor.constraint(equalTo: topRule.bottomAnchor),
            graph.bottomAnchor.constraint(equalTo: footRule.topAnchor),
            graph.leadingAnchor.constraint(equalTo: message.trailingAnchor, constant: 12),
            graph.trailingAnchor.constraint(equalTo: curveColumn.leadingAnchor),
            differLabel.leadingAnchor.constraint(equalTo: graph.leadingAnchor, constant: 12),
            differLabel.trailingAnchor.constraint(equalTo: graph.trailingAnchor, constant: -12),
            differLabel.centerYAnchor.constraint(equalTo: graph.centerYAnchor),
            curveColumn.topAnchor.constraint(equalTo: topRule.bottomAnchor),
            curveColumn.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            curveColumn.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            curveColumn.widthAnchor.constraint(equalToConstant: side),
            columnRule.topAnchor.constraint(equalTo: curveColumn.topAnchor),
            columnRule.bottomAnchor.constraint(equalTo: curveColumn.bottomAnchor),
            columnRule.leadingAnchor.constraint(equalTo: curveColumn.leadingAnchor),
            columnRule.widthAnchor.constraint(equalToConstant: 1),
            rows.topAnchor.constraint(equalTo: curveColumn.topAnchor, constant: 10),
            rows.trailingAnchor.constraint(equalTo: curveColumn.trailingAnchor, constant: -10),
            fromField.widthAnchor.constraint(equalToConstant: 94),
            toField.widthAnchor.constraint(equalToConstant: 94),
            curvePopup.topAnchor.constraint(greaterThanOrEqualTo: rows.bottomAnchor, constant: 6),
            curvePopup.leadingAnchor.constraint(equalTo: curveColumn.leadingAnchor, constant: 10),
            curvePopup.trailingAnchor.constraint(equalTo: curveColumn.trailingAnchor, constant: -10),
            popupFoot,
            path.view.topAnchor.constraint(equalTo: topRule.bottomAnchor),
            path.view.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            path.view.leadingAnchor.constraint(equalTo: message.trailingAnchor, constant: 12),
            path.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
        ])
        // Beside a fade the message keeps its width in a wide window and gives way in a narrow one: weaker
        // than the window's own size, or choosing a cue that fades would widen the window.
        let width = message.widthAnchor.constraint(equalToConstant: Self.messageWidth)
        width.priority = NSLayoutConstraint.Priority(240)
        let share = message.widthAnchor.constraint(lessThanOrEqualTo: view.widthAnchor, multiplier: 0.28)
        let besideColumn = footRule.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -side)
        layouts = [
            .message: [
                message.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -12),
                footRule.trailingAnchor.constraint(equalTo: view.trailingAnchor),
                hint.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -12),
            ],
            .curve: [
                width, share, besideColumn,
                hint.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -side - 10),
            ],
            .path: [
                width, share, besideColumn,
                hint.trailingAnchor.constraint(equalTo: previewButton.leadingAnchor, constant: -10),
            ],
        ]
        NSLayoutConstraint.activate(layouts[layout] ?? [])
        showPieces(differ: false)
    }

    private func change(to new: NetworkFadeLayout) {
        guard new != layout else { return }
        endDrag()
        NSLayoutConstraint.deactivate(layouts[layout] ?? [])
        layout = new
        NSLayoutConstraint.activate(layouts[layout] ?? [])
    }

    private func showPieces(differ: Bool) {
        graph.isHidden = layout != .curve || differ
        curveColumn.isHidden = layout != .curve
        path.view.isHidden = layout != .path || differ
        previewButton.isHidden = layout != .path
        differLabel.isHidden = !differ
    }

    // MARK: Showing

    /// Shows the fades of `cues` (one, or a selection): their own controls when all fade alike. A
    /// graph or a canvas stands for every cue shown, so where theirs differ a line says so instead.
    func show(_ cues: [(id: ModelID, kind: JSONValue)]) {
        let types = Set(cues.map { $0.kind["fade_type"]?.stringValue ?? "none" })
        switch types.count == 1 ? types.first : nil {
        case "fade_1d": change(to: .curve)
        case "fade_2d": change(to: .path)
        default: change(to: .message)
        }
        let fades = !types.isSubset(of: ["none"])
        numberLabel.isHidden = !fades
        numberPopup.isHidden = !fades
        switch layout {
        case .message:
            showPieces(differ: false)
        case .curve:
            let curves = cues.map { FadeCurveSpec.shape($0.kind["fade_curve"], unset: .linear) }
            let same = curves.allSatisfy { $0 == curves.first }
            showCurve(same ? curves.first : nil, cue: cues.first?.id)
            curvePopup.item(at: Self.resetItem)?.isEnabled = curves.contains { !$0.points.isEmpty }
            showScale(cues.map(\.kind))
            differLabel.stringValue = loc("inspector.network.differ.curve")
            showPieces(differ: !same)
        case .path:
            let paths = cues.map { $0.kind["path"] ?? .null }
            let same = paths.allSatisfy { $0 == paths.first }
            path.cueID = same ? cues.first?.id : nil
            if same, let first = cues.first { path.show(kind: first.kind, target: nil, stage: nil) }
            differLabel.stringValue = loc("inspector.network.differ.path")
            showPieces(differ: !same)
        }
        applyEnabled()
    }

    private func showCurve(_ shape: FadeCurveSpec.Shape?, cue: ModelID?) {
        // Another cue's curve starts with no point chosen, so Delete never takes one the user did not press.
        if cue != curveCue || shape == nil {
            endDrag()
            graph.isEditable = false
            curveCue = cue
        }
        // A drag under way keeps the curve it has made: the model's may be a step behind.
        guard gesture == nil else { return }
        curve = shape
        if let shape { graph.shape = shape }
    }

    /// The graph's time labels, and its readout: the chosen point's time and the value sent then.
    private func showScale(_ kinds: [JSONValue]) {
        func common(_ field: String) -> Double? {
            let values = Set(kinds.map { $0[field]?.doubleValue })
            return values.count == 1 ? values.first ?? nil : nil
        }
        let duration = common("duration").flatMap { $0 > 0 ? $0 : nil }
        graph.duration = duration
        let ends = common("fade_from").flatMap { from in common("fade_to").map { (from, $0) } }
        graph.readout = ends.map { from, to in
            { t, v in
                let value = String(format: "%.3f", from + (to - from) * v)
                guard let duration else { return value }
                return String(format: loc("inspector.network.readout"), value, CueTime.running(t * duration))
            }
        }
    }

    private func applyEnabled() {
        for c in [numberPopup, curvePopup, fromField, toField] as [NSControl] { c.isEnabled = !isLocked }
        graph.isEditable = !isLocked && curve?.kind == .custom
    }

    // MARK: Editing

    @objc private func curveChosen() {
        guard !isLocked else { return }
        let i = curvePopup.indexOfSelectedItem
        if Self.shapes.indices.contains(i) {
            onCurve?(.shape(Self.shapes[i]))
        } else if i == Self.resetItem {
            onCurve?(.reset)
        }
    }

    private func pointsEdited(_ points: [FadeCurveSpec.Point], _ phase: FadeCurveView.Phase) {
        // Whatever becomes of the edit, a drag's end ends it: Show Mode locks the panel before it ends a drag,
        // and one left standing would hold this curve over every cue shown after.
        defer {
            if phase == .ended {
                gesture = nil
                onHold?(false)
            }
        }
        guard !isLocked, let shown = curve else { return }
        if phase == .began {
            Self.gestures += 1
            gesture = Self.gestures
            onHold?(true)
        }
        curve?.points = points
        if points != shown.points { onCurve?(.points(points, gesture: phase == .once ? nil : gesture)) }
    }

    /// Ends a drag whose release will not come here (another tab, Show Mode, the window closing).
    func endDrag() {
        graph.release()
        path.canvas.endDrag()
    }
}

extension InspectorViewController {
    /// Shows the fades of the Network cues `cues`.
    func renderNetworkFade(_ cues: [Cue]) {
        // On a patch that sends text or hex nothing fades: the message has the tab to itself.
        let osc = cues.allSatisfy { $0.sends == .osc }
        let shown = cues.compactMap { cue in
            cue.raw["kind"].map { (id: cue.id, kind: osc ? $0 : Self.kind($0, with: ["fade_type": .string("none")])) }
        }
        showChoice(
            networkFade.numberPopup, NetworkFadePanel.numberTypes,
            shown.map { $0.kind["number_type"]?.stringValue ?? "floats" })
        networkFade.show(shown)
        showChoice(
            networkFade.curvePopup, NetworkFadePanel.shapes.map(\.rawValue),
            shown.map { FadeCurveSpec.shape($0.kind["fade_curve"], unset: .linear).kind.rawValue })
        networkFade.isLocked = isLocked
    }

    @objc func networkNumberTypeChosen() {
        let i = networkFade.numberPopup.indexOfSelectedItem
        guard NetworkFadePanel.numberTypes.indices.contains(i) else { return }
        let type = NetworkFadePanel.numberTypes[i]
        sendNetworkFade(key: "number_type") { _ in ["number_type": .string(type)] }
    }

    /// The live fade preview switch; it sends nothing itself.
    @objc func networkPreviewClicked() { store.setLiveFadePreview(!store.liveFadePreview) }

    func sendNetworkCurve(_ edit: NetworkFadePanel.CurveEdit) {
        var coalesce: String?
        if case .points(_, let gesture?) = edit {
            coalesce = "networkCurve:drag:\(Self.launchToken):\(gesture)"
        }
        sendNetworkFade(key: "fade_curve", coalesce: coalesce) { kind in
            let was = FadeCurveSpec.shape(kind["fade_curve"], unset: .linear)
            var curve = was
            switch edit {
            case .shape(let shape):
                curve.kind = shape
                // A straight line has no points of its own.
                if shape == .linear { curve.points = [] }
            case .points(let points, _): curve.points = points
            case .reset: curve.points = []
            }
            return curve == was ? [:] : ["fade_curve": curve.json]
        }
    }

    func sendNetworkPath(_ parts: [String: JSONValue], coalesce: String?) {
        sendNetworkFade(key: "path.\(parts.keys.sorted().joined(separator: ","))", coalesce: coalesce) { _ in
            ["path": .object(parts)]
        }
    }

    /// Sends the kind fields `make` gives for each Network cue shown (the drag's cue while there is
    /// one): one undo step, or one for a whole drag.
    private func sendNetworkFade(
        key: String, coalesce: String? = nil, _ make: (JSONValue) -> [String: JSONValue]
    ) {
        guard !isLocked else { return }
        let cues = isBatch ? batchCues : (cueForKindEdit.map { [$0] } ?? [])
        var commands: [Command] = []
        var kinds: [ModelID: JSONValue] = [:]
        for cue in cues where cue.kindType == "network" {
            guard let kind = cue.raw["kind"] else { continue }
            let fields = make(kind)
            guard !fields.isEmpty else { continue }
            commands.append(.setProperty(cue.id, .kindFields(fields)))
            kinds[cue.id] = Self.kind(kind, with: fields)
        }
        guard let first = cues.first, let command = Command.transaction(commands) else {
            // Nothing to change: a pop-up goes back to what the cues hold.
            return renderNetworkSend(cues)
        }
        messageLabel.stringValue = ""
        send(command, cue: first.id, key: key, revert: [], coalesce: coalesce, kinds: kinds)
        // Shown with the edit before the engine answers, so the next one builds on it.
        renderNetworkSend(isBatch ? batchCues : (cueForKindEdit.map { [$0] } ?? []))
    }
}
