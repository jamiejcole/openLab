// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// Both sides of a playlist's crossfade in one graph over its time: the cue that leaves in yellow and the
/// one that arrives in blue, each a `FadeCurveView` over the same ground. A press goes to the side whose
/// point, end or curve is under it; a press beside both chooses nothing.
final class CrossfadeGraphView: NSView {
    let fall = FadeCurveView(rising: false)
    let rise = FadeCurveView(rising: true)
    var sides: [FadeCurveView] { [fall, rise] }

    override init(frame: NSRect) {
        super.init(frame: frame)
        rise.hasGround = false
        rise.colour = .systemBlue
        for side in sides {
            side.margin = 6
            side.fillsUnder = true
            side.span = 0...1
            side.frame = bounds
            side.autoresizingMask = [.width, .height]
            addSubview(side)
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// The side a point or end is chosen on.
    var chosen: FadeCurveView? { sides.first { $0.chosenPlace != nil } }

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard super.hitTest(point) != nil else { return nil }
        let at = convert(point, from: superview)
        // Where both are as near, the side already chosen keeps the press, else the upper one takes it.
        let order = sides.sorted { a, _ in a === chosen }
        let reached = order.compactMap { side in side.reach(at).map { (side, $0) } }
        return reached.min { $0.1 < $1.1 }?.0 ?? self
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(nil)  // what is typed of the chosen point is taken before it is let go
        for side in sides { side.clearChosen() }
    }
}

/// A Playlist group's own tab (QLab 5 manual pp. 142-143): shuffle and loop, whether its children
/// crossfade and over how long, the curve of the one that leaves and of the one that arrives, and the graph
/// of both with the place of the chosen point at the foot of the column.
@MainActor
final class PlaylistPanel: NSObject, NSTextFieldDelegate {
    let view = NSStackView()
    let onCheck = NSButton(checkboxWithTitle: loc("playlist.crossfade"), target: nil, action: nil)
    let timeField = NSTextField()
    let resetButton = NSButton(title: loc("playlist.crossfade.reset"), target: nil, action: nil)
    let outPopup = NSPopUpButton()
    let inPopup = NSPopUpButton()
    let outLabel = NSTextField(labelWithString: "")
    let inLabel = NSTextField(labelWithString: "")
    /// The chosen point's time into the crossfade, and its level (hidden for an end of a curve).
    let pointTimeField = NSTextField()
    let pointLevelField = NSTextField()
    private let pointRow: NSStackView
    private let pointLevel: NSStackView
    let graph = CrossfadeGraphView()

    /// One change to a crossfade; `gesture` names the drag it belongs to (nil for a one-off change).
    var onEdit: ((_ gesture: Int?, _ change: @escaping (inout PlaylistCrossfade) -> Void) -> Void)?
    var onInvalid: ((String) -> Void)?
    /// A drag begins or ends: its edits are the cue's it began on, whatever is selected meanwhile.
    var onHold: ((Bool) -> Void)?
    /// A drag ended: the model may be shown again.
    var onGestureEnd: (() -> Void)?
    /// The crossfades shown, one a cue.
    private var shown: [PlaylistCrossfade] = []
    private var gesture: Int?
    var isDragging: Bool { gesture != nil }
    private static var gestureSeq = 0
    var isLocked = false {
        didSet { applyLock() }
    }

    static let kinds = FadeCurveSpec.Kind.allCases.map(\.rawValue)

    init(shuffle: NSButton, loop: NSButton) {
        let small = NSFont.systemFont(ofSize: NSFont.smallSystemFontSize)
        func label(_ key: String) -> NSTextField {
            let l = NSTextField(labelWithString: loc(key))
            l.font = small
            return l
        }
        pointLevel = NSStackView(views: [label("playlist.crossfade.point.level"), pointLevelField])
        pointRow = NSStackView(views: [label("playlist.crossfade.point.time"), pointTimeField, pointLevel])
        super.init()
        onCheck.setAX("playlist-crossfade")
        timeField.setAX("playlist-crossfade-time", label: loc("playlist.crossfade.time"))
        resetButton.setAX("playlist-crossfade-reset")
        outPopup.setAX("playlist-crossfade-out", label: loc("playlist.crossfade.out"))
        inPopup.setAX("playlist-crossfade-in", label: loc("playlist.crossfade.in"))
        pointTimeField.setAX("playlist-crossfade-point-time", label: loc("playlist.crossfade.point.time.label"))
        pointLevelField.setAX("playlist-crossfade-point-level", label: loc("playlist.crossfade.point.level.label"))
        graph.setAX("playlist-crossfade-graph")
        graph.fall.setAccessibilityIdentifier("playlist-crossfade-graph-out")
        graph.rise.setAccessibilityIdentifier("playlist-crossfade-graph-in")
        graph.fall.label = loc("playlist.crossfade.out")
        graph.rise.label = loc("playlist.crossfade.in")
        for c in [onCheck, shuffle, loop] {
            c.imagePosition = .imageRight
            c.controlSize = .small
            c.font = small
        }
        resetButton.bezelStyle = .rounded
        for c in [resetButton, outPopup, inPopup] as [NSControl] {
            c.controlSize = .small
            c.font = small
        }
        for p in [outPopup, inPopup] {
            for kind in Self.kinds {
                p.menu?.addItem(NSMenuItem(title: loc("fade.shape.\(kind)"), action: nil, keyEquivalent: ""))
            }
        }
        for (control, action) in [
            (onCheck as NSControl, #selector(onChanged)), (resetButton, #selector(resetClicked)),
            (outPopup, #selector(shapeChanged(_:))), (inPopup, #selector(shapeChanged(_:))),
        ] {
            control.target = self
            control.action = action
        }
        for f in [timeField, pointTimeField, pointLevelField] { f.delegate = self }
        for side in graph.sides {
            side.onEdit = { [weak self, weak side] points, phase in
                guard let self, let side else { return }
                self.dragged(phase) {
                    $0[keyPath: Self.path(side)].shape.points = points.map { .init(t: $0.t, v: $0.v) }
                }
            }
            side.onSpan = { [weak self, weak side] span, phase in
                guard let self, let side else { return }
                self.dragged(phase) {
                    $0[keyPath: Self.path(side)].start = span.lowerBound
                    $0[keyPath: Self.path(side)].end = span.upperBound
                }
            }
            side.onChoose = { [weak self, weak side] in
                guard let self, let side else { return }
                // One point is chosen in the whole graph.
                if side.chosenPlace != nil {
                    for other in self.graph.sides where other !== side { other.clearChosen() }
                }
                self.showPoint()
            }
        }
        lay(out: shuffle, loop, small)
    }

    private func lay(out shuffle: NSButton, _ loop: NSButton, _ small: NSFont) {
        let ticks = NSStackView(views: [shuffle, loop])
        ticks.spacing = 16
        func row(_ label: NSView, _ views: [NSView]) -> NSStackView {
            label.widthAnchor.constraint(equalToConstant: Self.labelWidth).isActive = true
            let r = NSStackView(views: [label] + views)
            r.spacing = 8
            return r
        }
        onCheck.alignment = .right
        for l in [outLabel, inLabel] {
            l.font = small
            l.alignment = .right
        }
        for c in [timeField, outPopup, inPopup] as [NSView] {
            c.widthAnchor.constraint(equalToConstant: 112).isActive = true
        }
        timeField.alignment = .center
        for (field, width) in [(pointTimeField, 76), (pointLevelField, 50)] as [(NSTextField, CGFloat)] {
            field.widthAnchor.constraint(equalToConstant: width).isActive = true
            field.controlSize = .small
            field.font = small
        }
        for s in [pointRow, pointLevel] { s.spacing = 6 }
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        let side = NSStackView(views: [
            ticks, row(onCheck, [timeField, resetButton]), row(outLabel, [outPopup]), row(inLabel, [inPopup]), spacer,
            pointRow,
        ])
        side.orientation = .vertical
        side.distribution = .fill
        side.alignment = .leading
        side.spacing = 8
        side.widthAnchor.constraint(equalToConstant: Self.sideWidth).isActive = true
        // The graph is gone while there is no crossfade; its place stays, so nothing moves.
        let place = NSView()
        graph.translatesAutoresizingMaskIntoConstraints = false
        place.addSubview(graph)
        NSLayoutConstraint.activate([
            graph.topAnchor.constraint(equalTo: place.topAnchor),
            graph.bottomAnchor.constraint(equalTo: place.bottomAnchor),
            graph.leadingAnchor.constraint(equalTo: place.leadingAnchor),
            graph.trailingAnchor.constraint(equalTo: place.trailingAnchor),
        ])
        place.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        view.orientation = .horizontal
        view.alignment = .top
        view.distribution = .fill
        view.spacing = 12
        for v in [side, place] {
            view.addArrangedSubview(v)
            v.heightAnchor.constraint(equalTo: view.heightAnchor).isActive = true
        }
    }

    static let labelWidth: CGFloat = 112
    static let sideWidth: CGFloat = 336

    private static func path(_ side: FadeCurveView) -> WritableKeyPath<PlaylistCrossfade, PlaylistCrossfade.Side> {
        side.rising ? \.fadeIn : \.fadeOut
    }

    /// Shows the crossfades of the cues selected (the tick and the curve menus are the inspector's to fill,
    /// which knows how it shows several values). What a drag is making stays until it ends, and so does a
    /// text being typed. The graph is drawn while every crossfade is on and their curves are the same.
    func show(_ all: [PlaylistCrossfade]) {
        shown = all
        guard gesture == nil else { return }
        if timeField.currentEditor() == nil {
            timeField.stringValue = shownTime
            timeField.placeholderString = shownTime.isEmpty ? loc("inspector.mixed") : nil
        }
        for side in graph.sides {
            let own = Set(all.map { $0[keyPath: Self.path(side)] })
            guard own.count == 1, let one = own.first else { continue }
            side.shape = one.curve
            side.span = one.start...max(one.end, one.start)
        }
        for side in graph.sides { side.duration = Set(all.map(\.duration)).count == 1 ? all.first?.duration : nil }
        applyLock()
        showLengths()
        showPoint()
    }

    /// Another cue is shown: no point of it is chosen.
    func forgetChosen() {
        for side in graph.sides { side.clearChosen() }
    }

    private var isOn: Bool { !shown.isEmpty && shown.allSatisfy(\.on) }

    private var shownTime: String {
        Set(shown.map(\.duration)).count == 1 ? CueTime.precise(shown.first?.duration ?? 0) : ""
    }

    private func applyLock() {
        onCheck.isEnabled = !isLocked
        for c in [timeField, resetButton, outPopup, inPopup, pointTimeField, pointLevelField] as [NSControl] {
            c.isEnabled = !isLocked && isOn
        }
        for l in [outLabel, inLabel] { l.textColor = isOn ? .labelColor : .disabledControlTextColor }
        graph.isHidden =
            !isOn || graph.sides.contains { side in Set(shown.map { $0[keyPath: Self.path(side)] }).count > 1 }
        for side in graph.sides {
            side.isEditable = !isLocked && !graph.isHidden
            // A shape without points draws none: a chosen one is let go, so Delete cannot take it.
            if side.chosen != nil, !side.shape.kind.hasPoints { side.clearChosen() }
        }
    }

    /// How long each side takes, beside its curve menu; without a time where the cues differ.
    private func showLengths() {
        for (side, label, key) in [(graph.fall, outLabel, "out"), (graph.rise, inLabel, "in")] {
            var lengths = Set(
                shown.map { c -> Double in
                    let s = c[keyPath: Self.path(side)]
                    return (s.end - s.start) * c.duration
                })
            if gesture != nil, let span = side.span, let time = side.duration {
                lengths = [(span.upperBound - span.lowerBound) * time]
            }
            label.stringValue =
                lengths.count == 1
                ? String(format: loc("playlist.crossfade.\(key).length"), String(format: "%.1f", lengths.first ?? 0))
                : loc("playlist.crossfade.\(key)")
        }
    }

    private func showPoint() {
        let side = graph.chosen
        for s in graph.sides { s.isDotted = side != nil && s !== side }
        let place = side?.chosenPlace
        pointRow.isHidden = place == nil || side?.duration == nil
        pointLevel.isHidden = place?.v == nil
        guard let place, let time = side?.duration else { return }
        if pointTimeField.currentEditor() == nil { pointTimeField.stringValue = CueTime.precise(place.t * time) }
        if let v = place.v, pointLevelField.currentEditor() == nil { pointLevelField.stringValue = Self.percent(v) }
    }

    private static func percent(_ v: Double) -> String {
        String(format: loc("playlist.crossfade.percent"), FadeSettingsPanel.number((v * 1000).rounded() / 10))
    }

    /// One step of a drag, or a change to a point made in one go.
    private func dragged(_ phase: FadeCurveView.Phase, _ change: @escaping (inout PlaylistCrossfade) -> Void) {
        if phase == .began {
            Self.gestureSeq += 1
            gesture = Self.gestureSeq
            onHold?(true)
        }
        onEdit?(gesture, change)
        showLengths()
        showPoint()
        if phase == .ended {
            gesture = nil
            // Before the end is told, which draws: the tab then shows the cue chosen now.
            onHold?(false)
            onGestureEnd?()
        }
    }

    /// Ends a drag whose release will not come here (another tab, Show Mode, the window closing).
    func endDrag() {
        for side in graph.sides { side.release() }
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        control.endTyping(by: selector)
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        guard let field = obj.object as? NSTextField else { return }
        if field === timeField { timeTyped() } else { pointTyped(field) }
    }

    private func timeTyped() {
        guard !isLocked, timeField.stringValue != shownTime else { return }
        guard let seconds = CueTime.parse(timeField.stringValue) else {
            timeField.stringValue = shownTime
            onInvalid?(loc("inspector.invalid.time"))
            return
        }
        onEdit?(nil) { $0.duration = seconds }
    }

    /// The chosen point's time or level typed: it goes there, as near as a drag could take it.
    private func pointTyped(_ field: NSTextField) {
        defer { showPoint() }
        guard !isLocked, let side = graph.chosen, let place = side.chosenPlace, let time = side.duration else { return }
        if field === pointTimeField {
            guard field.stringValue != CueTime.precise(place.t * time) else { return }
            guard let seconds = CueTime.parse(field.stringValue) else {
                onInvalid?(loc("inspector.invalid.time"))
                return
            }
            if time > 0 { side.moveChosen(t: seconds / time) }
        } else if let v = place.v {
            guard field.stringValue != Self.percent(v) else { return }
            let text = field.stringValue.replacingOccurrences(of: "%", with: "").trimmingCharacters(in: .whitespaces)
            let f = NumberFormatter()
            f.numberStyle = .decimal
            guard let level = f.number(from: text)?.doubleValue ?? Double(text), (0...100).contains(level) else {
                onInvalid?(loc("playlist.crossfade.invalid.level"))
                return
            }
            side.moveChosen(v: level / 100)
        }
    }

    @objc private func onChanged() {
        // A click on a mixed box turns every one on; the box takes two states from then on.
        let on = onCheck.state != .off
        onCheck.allowsMixedState = false
        onCheck.state = on ? .on : .off
        onEdit?(nil) { $0.on = on }
    }

    @objc private func shapeChanged(_ sender: NSPopUpButton) {
        let i = sender.indexOfSelectedItem
        guard Self.kinds.indices.contains(i) else { return }
        let side = sender === inPopup ? \PlaylistCrossfade.fadeIn : \PlaylistCrossfade.fadeOut
        onEdit?(nil) { $0[keyPath: side].shape.type = Self.kinds[i] }
    }

    /// The time and both sides are as a new playlist's; the crossfade stays on.
    @objc private func resetClicked() {
        forgetChosen()
        onEdit?(nil) { c in
            c = PlaylistCrossfade()
            c.on = true
        }
    }
}

extension Cue {
    /// A group in the playlist mode.
    var isPlaylist: Bool { kindType == "group" && raw["kind"]?["mode"]?["type"]?.stringValue == "playlist" }
}

extension PlaylistCrossfade.Side {
    /// Its shape as the graph draws it.
    var curve: FadeCurveSpec.Shape {
        FadeCurveSpec.Shape(
            kind: FadeCurveSpec.Kind(rawValue: shape.type) ?? .sCurve, parameter: shape.parameter,
            points: shape.points.map { FadeCurveSpec.Point(t: $0.t, v: $0.v) })
    }
}

extension InspectorViewController {
    func playlistTab() -> NSTabViewItem {
        groupLoopCheck.setAX(AX.inspectorGroupLoop)
        groupShuffleCheck.setAX(AX.inspectorGroupShuffle)
        playlist.onEdit = { [weak self] gesture, change in self?.sendCrossfade(gesture: gesture, change) }
        playlist.onInvalid = { [weak self] message in self?.showRefusal(message) }
        playlist.onHold = { [weak self] in self?.gestureHold($0) }
        playlist.onGestureEnd = { [weak self] in self?.render() }
        let item = NSTabViewItem(identifier: "playlist")
        item.label = loc("inspector.tab.playlist")
        item.view = Self.padded(playlist.view)
        return item
    }

    /// The Playlist tab of `cues`, every one a playlist (else the tab is not there and nothing is drawn).
    func renderPlaylist(_ cues: [Cue]) {
        guard !cues.isEmpty, cues.allSatisfy(\.isPlaylist) else { return }
        let ids = cues.map(\.id)
        if !playlist.isDragging {
            if ids != playlistShown { playlist.forgetChosen() }
            playlistShown = ids
        }
        let kinds = cues.map { $0.raw["kind"] }
        showTicks(groupLoopCheck, kinds.map { $0?["mode"]?["loop"] == .bool(true) })
        showTicks(groupShuffleCheck, kinds.map { $0?["mode"]?["shuffle"] == .bool(true) })
        let crossfades = kinds.map { PlaylistCrossfade(json: $0?["crossfade"]) }
        showTicks(playlist.onCheck, crossfades.map(\.on))
        showChoice(playlist.outPopup, PlaylistPanel.kinds, crossfades.map(\.fadeOut.shape.type))
        showChoice(playlist.inPopup, PlaylistPanel.kinds, crossfades.map(\.fadeIn.shape.type))
        playlist.show(crossfades)
    }

    /// Makes `change` to the crossfade of every playlist selected, each keeping the rest of its own. Every step
    /// of one drag shares a coalesce key: the drag is one undo step.
    private func sendCrossfade(gesture: Int?, _ change: (inout PlaylistCrossfade) -> Void) {
        let cues = isBatch ? batchCues : (cueForKindEdit.map { [$0] } ?? [])
        let first = cues.first?.id.raw ?? ""
        sendGroupField(
            "crossfade", of: cues,
            coalesce: gesture.map { "crossfade:\(isBatch ? "batch" : first):\(Self.launchToken):\($0)" }
        ) { cue in
            guard cue.isPlaylist else { return nil }
            let now = PlaylistCrossfade(json: cue.raw["kind"]?["crossfade"])
            var new = now
            change(&new)
            return new == now ? nil : .crossfade(new)
        }
        if gesture == nil { render() }
    }

    /// Sets a field of the groups' kind that has a property of its own (`mode`, `crossfade`). Each group's new
    /// kind is what its next edit starts from, and what is shown, until the engine answers.
    func sendGroupField(
        _ field: String, of cues: [Cue], coalesce: String? = nil, _ make: (Cue) -> CueProperty?
    ) {
        guard !isLocked else { return }
        var commands: [Command] = []
        var kinds: [ModelID: JSONValue] = [:]
        for cue in cues {
            guard var kind = cue.raw["kind"], let property = make(cue), let value = property.json["value"] else {
                continue
            }
            kind.set(field, value)
            commands.append(.setProperty(cue.id, property))
            kinds[cue.id] = kind
        }
        guard let first = cues.first(where: { kinds[$0.id] != nil }), let command = Command.transaction(commands)
        else { return }
        messageLabel.stringValue = ""
        send(command, cue: first.id, key: "group.\(field)", revert: [], coalesce: coalesce, kinds: kinds)
    }
}
