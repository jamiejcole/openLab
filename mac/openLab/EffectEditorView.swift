// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The controls of one parameter of an effect, kept to its value: a slider and a box for a number, a tick for
/// a switch, a pull-down for one of a few values. In a Fade's list of a picture's effects a number also has a
/// tick that says the Fade moves it (`fades`).
@MainActor
final class EffectParamControl: NSObject, NSTextFieldDelegate {
    let param: EffectParam
    let name: String
    let slider = EffectSlider()
    let field = GeometryField()
    let tick: NSButton
    let popup = NSPopUpButton(frame: .zero, pullsDown: false)
    /// The Fade moves this number; nil outside a Fade's picture effects, and for what is no number.
    let fades: NSButton?
    var onFade: ((EffectParam, Bool) -> Void)?
    var onSet: ((EffectParam, JSONValue, EffectDrag) -> Void)?
    /// Typed text that is no number.
    var onInvalid: ((String) -> Void)?
    private var value = 0.0
    private var dirty = false
    var isLocked = false { didSet { applyLock() } }
    /// Nothing for this setting to do as the effect stands (a ceiling with its limiter off).
    var isOff = false { didSet { applyLock() } }

    /// How far a drag up or down on the box goes along the range, for each point.
    static let scrubStep = 1.0 / 220

    init(kind: String, param: EffectParam, tickTitle: String? = nil, inFade: Bool = false) {
        self.param = param
        name = loc("effect.param.\(kind).\(param.key)")
        tick = NSButton(checkboxWithTitle: tickTitle ?? name, target: nil, action: nil)
        fades = inFade && param.isNumber ? NSButton(checkboxWithTitle: name, target: nil, action: nil) : nil
        super.init()
        let id = "effect-param-\(param.key)"
        if let fades {
            fades.setAX("effect-fades-\(param.key)", label: String(format: loc("fade.videoFx.tick"), name))
            fades.toolTip = String(format: loc("fade.videoFx.tick"), name)
            fades.controlSize = .small
            fades.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            fades.cell?.lineBreakMode = .byTruncatingTail
            fades.target = self
            fades.action = #selector(fadeTicked)
        }
        slider.setAX(id + "-slider", label: name)
        slider.onDrag = { [weak self] position, phase in self?.dragged(to: position, phase) }
        field.setAX(id, label: name)
        field.delegate = self
        field.usesSingleLineMode = true
        field.alignment = .right
        field.controlSize = .small
        field.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        field.widthAnchor.constraint(equalToConstant: 62).isActive = true
        field.toolTip = loc("effect.value.tip")
        field.scrub = GeometryField.Scrub(
            step: Self.scrubStep, range: 0...1, whole: false,
            start: { [weak self] in self.flatMap { $0.isLocked ? nil : $0.param.position(of: $0.value) } },
            moved: { [weak self] in self?.scrubbed(to: $0) },
            ended: { [weak self] in self?.scrubEnded() })
        // A value being typed in another box is taken first, as with a slider.
        field.scrub?.began = { [weak self] in _ = self?.field.window?.makeFirstResponder(nil) }
        tick.setAX(id, label: name)
        tick.controlSize = .small
        tick.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        tick.target = self
        tick.action = #selector(ticked)
        popup.setAX(id, label: name)
        popup.controlSize = .small
        popup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        if case .choice(let values, _, _) = param.range {
            for v in values {
                popup.addItem(withTitle: EffectText.choice(v, of: param, kind: kind))
                popup.lastItem?.representedObject = v
            }
        }
        popup.target = self
        popup.action = #selector(picked)
    }

    func show(_ effect: CueEffect) {
        value = effect.number(param)
        slider.position = param.position(of: value)
        let text = EffectText.number(value, unit: param.unit)
        slider.spoken = text + " " + EffectText.unit(param.unit)
        if field.currentEditor() == nil || !dirty { if field.stringValue != text { field.stringValue = text } }
        tick.state = effect.isTicked(param) ? .on : .off
        if case .choice(let values, _, _) = param.range {
            popup.selectItem(at: values.firstIndex { abs($0 - value) < 1e-9 } ?? -1)
        }
        applyLock()
    }

    private func applyLock() {
        let enabled = !isLocked && !isOff
        slider.isEnabled = enabled
        field.isEnabled = enabled
        tick.isEnabled = enabled
        popup.isEnabled = enabled
        fades?.isEnabled = enabled
    }

    /// Draws the value as one a Fade moves (`moves`) in a box that stands out; `words` say what it does with one
    /// out of range.
    func mark(moves: Bool, _ words: String?) {
        field.drawsBackground = true
        field.backgroundColor = moves ? FadeGeometryPanel.tickedFill : .textBackgroundColor
        field.textColor = moves ? .white : .controlTextColor
        field.toolTip = words ?? loc("effect.value.tip")
    }

    private func set(_ v: Double, _ phase: EffectDrag) { onSet?(param, .double(v), phase) }

    private func dragged(to position: Double, _ phase: EffectDrag) {
        switch phase {
        case .began, .ended: set(value, phase)
        case .moved, .once: set(param.value(at: position), phase)
        }
    }

    private var scrubbing = false
    private func scrubbed(to position: Double) {
        if !scrubbing {
            scrubbing = true
            set(value, .began)
        }
        set(param.value(at: position), .moved)
    }

    private func scrubEnded() {
        guard scrubbing else { return }
        scrubbing = false
        set(value, .ended)
    }

    /// Drops what is typed and not entered: the box is to show another effect.
    func dropTyped() {
        dirty = false
        if field.currentEditor() != nil { field.abortEditing() }
    }

    /// Ends a drag of the slider or the box: what it set stays.
    func letGo() {
        slider.letGo()
        field.endScrub()
    }

    // A tick or a choice leaves the keys with the window: what is typed in a box is taken first. The control's
    // value is read before that, as taking the typed one draws every control again.
    @objc private func ticked() {
        let on = tick.state == .on
        tick.window?.makeFirstResponder(nil)
        if !isLocked { onSet?(param, .bool(on), .once) }
    }
    @objc private func fadeTicked() {
        let on = fades?.state == .on
        fades?.window?.makeFirstResponder(nil)
        if !isLocked { onFade?(param, on) }
    }
    @objc private func picked() {
        let chosen = popup.selectedItem?.representedObject as? Double
        popup.window?.makeFirstResponder(nil)
        if !isLocked, let chosen { set(chosen, .once) }
    }

    func controlTextDidChange(_ obj: Notification) { dirty = true }

    /// Return, Tab or a click elsewhere takes the value typed: one beyond the range is held at its end, one
    /// that is no number puts the old value back and says so.
    func controlTextDidEndEditing(_ obj: Notification) {
        let typed = dirty
        dirty = false
        defer { field.stringValue = EffectText.number(value, unit: param.unit) }
        guard typed, !isLocked, let limits = param.limits else { return }
        guard let v = EffectText.typed(field.stringValue, unit: param.unit) else {
            onInvalid?(String(format: loc("effect.value.invalid"), name))
            return
        }
        let held = v.clamped(to: limits)
        if held != value { set(held, .once) }
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard selector == #selector(NSResponder.cancelOperation(_:)) else { return control.endTyping(by: selector) }
        // Esc drops what was typed. Laying the window out has already put that text in the box's cell, so
        // ending the editing alone would leave it on show.
        dirty = false
        let took = control.endTyping(by: selector)
        field.stringValue = EffectText.number(value, unit: param.unit)
        return took
    }
}

/// The inside of an effect window: a graph of what the effect does and every parameter the engine's
/// catalogue lists for its kind.
@MainActor
final class EffectEditorView: NSView {
    let spec: EffectSpec
    let graph: EffectGraph
    private(set) var controls: [String: EffectParamControl] = [:]
    /// The values one change sets, by parameter, and how far its drag has got.
    var onEdit: (([(key: String, value: JSONValue)], EffectDrag) -> Void)?
    var onInvalid: ((String) -> Void)?
    private var effect = CueEffect(raw: .null)

    var isLocked = false {
        didSet {
            if isLocked { letGo() }
            controls.values.forEach { $0.isLocked = isLocked }
            graph.isEnabled = !isLocked
        }
    }

    init(spec: EffectSpec) {
        self.spec = spec
        switch spec.kind {
        case "eq": graph = EqGraph(spec: spec)
        case "compressor": graph = CompressorGraph(spec: spec)
        case "delay": graph = DelayGraph(spec: spec)
        default: graph = ReverbGraph(spec: spec)
        }
        super.init(frame: .zero)
        graph.setAX("effect-graph", label: loc("effect.graph.\(spec.kind)"))
        for param in spec.params {
            if case .unknown = param.range { continue }
            let onSwitch = param.key.hasSuffix(".on")
            let control = EffectParamControl(
                kind: spec.kind, param: param,
                tickTitle: onSwitch ? loc("effect.eq.filter.\(param.key.dropLast(3))") : nil)
            control.onSet = { [weak self] param, value, phase in self?.onEdit?([(param.key, value)], phase) }
            control.onInvalid = { [weak self] in self?.onInvalid?($0) }
            controls[param.key] = control
        }
        let content = spec.kind == "eq" ? eqLayout() : rowsLayout()
        content.translatesAutoresizingMaskIntoConstraints = false
        addSubview(content)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: topAnchor),
            content.leadingAnchor.constraint(equalTo: leadingAnchor),
            content.trailingAnchor.constraint(equalTo: trailingAnchor),
            content.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
        if let eq = graph as? EqGraph {
            eq.onDrag = { [weak self] filter, freq, gain, phase in
                guard let self else { return }
                guard phase == .moved else { return onEdit?([], phase) ?? () }
                var values: [(String, JSONValue)] = [("\(filter).freq", .double(freq))]
                if let gain { values.append(("\(filter).gain", .double(gain))) }
                values.append(("\(filter).on", .bool(true)))
                onEdit?(values, phase)
            }
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    func show(_ effect: CueEffect) {
        self.effect = effect
        graph.effect = effect
        if let limiter = spec.param("limiter_on") { controls["ceiling"]?.isOff = !effect.isTicked(limiter) }
        for control in controls.values { control.show(effect) }
        guard spec.kind == "eq" else { return }
        // A filter that is off keeps its values in sight, faint.
        for filter in EqResponse.filters {
            let on = spec.param("\(filter).on").map(effect.isTicked) ?? true
            for part in ["freq", "gain", "q"] {
                controls["\(filter).\(part)"]?.field.textColor = on ? .controlTextColor : .tertiaryLabelColor
            }
        }
    }

    /// Ends every drag under way in the window: what was set stays, and what comes later of the press does
    /// nothing.
    func letGo() {
        graph.letGo()
        controls.values.forEach { $0.letGo() }
    }

    private static func label(_ text: String, dim: Bool = false) -> NSTextField {
        let label = NSTextField(labelWithString: text)
        label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        if dim { label.textColor = .secondaryLabelColor }
        label.setContentCompressionResistancePriority(.required, for: .horizontal)
        label.setContentHuggingPriority(.required, for: .horizontal)
        return label
    }

    /// One row of cells for a parameter: its name, its least value, a slider, its most, its box and its unit.
    /// A switch has its tick under the sliders.
    private func cells(_ control: EffectParamControl) -> [NSView] {
        let empty = NSGridCell.emptyContentView
        guard let limits = control.param.limits else {
            if case .choice = control.param.range { return [Self.label(control.name), empty, control.popup] }
            return [empty, empty, control.tick]
        }
        let unit = control.param.unit
        return [
            Self.label(control.name), Self.label(EffectText.number(limits.lowerBound, unit: unit), dim: true),
            control.slider, Self.label(EffectText.number(limits.upperBound, unit: unit), dim: true), control.field,
            Self.label(EffectText.unit(unit), dim: true),
        ]
    }

    private static let rowHeight: CGFloat = 23

    /// A grid of rows of one height, each view in the middle of its row. A grid view stretches or squeezes the
    /// views of a row to the height of one that has its own (a label then draws its words at the top), so every
    /// cell holds its view in a holder of the row's height.
    private static func grid(_ rows: [[NSView]]) -> NSGridView {
        let grid = NSGridView(
            views: rows.map { row in
                row.map { view in
                    guard view !== NSGridCell.emptyContentView else { return view }
                    let holder = NSView()
                    view.translatesAutoresizingMaskIntoConstraints = false
                    holder.addSubview(view)
                    NSLayoutConstraint.activate([
                        holder.heightAnchor.constraint(equalToConstant: rowHeight),
                        view.centerYAnchor.constraint(equalTo: holder.centerYAnchor),
                        view.leadingAnchor.constraint(equalTo: holder.leadingAnchor),
                        view.trailingAnchor.constraint(equalTo: holder.trailingAnchor),
                    ])
                    return holder
                }
            })
        grid.rowSpacing = 6
        grid.columnSpacing = 8
        grid.column(at: 0).xPlacement = .trailing
        if grid.numberOfColumns > 1 { grid.column(at: 1).xPlacement = .trailing }
        return grid
    }

    /// The compressor's graph is square and stands beside its settings: more height would show nothing more.
    var graphIsBeside: Bool { spec.kind == "compressor" }

    private func rowsLayout() -> NSView {
        let rows = Self.grid(spec.params.compactMap { controls[$0.key].map(cells) })
        for control in controls.values where control.param.limits != nil {
            control.slider.widthAnchor.constraint(greaterThanOrEqualToConstant: 180).isActive = true
        }
        rows.setContentHuggingPriority(.required, for: .vertical)
        let side = graphIsBeside
        let stack = NSStackView(views: [graph, rows])
        stack.orientation = side ? .horizontal : .vertical
        stack.alignment = side ? .centerY : .leading
        stack.spacing = 14
        stack.distribution = .fill
        if side {
            graph.widthAnchor.constraint(equalToConstant: 220).isActive = true
            graph.heightAnchor.constraint(equalToConstant: 220).isActive = true
        } else {
            graph.heightAnchor.constraint(greaterThanOrEqualToConstant: 110).isActive = true
            graph.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
            rows.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
            graph.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        }
        return stack
    }

    /// The EQ: the curve, then a column for each filter in the order of its frequency, then its output level.
    private func eqLayout() -> NSView {
        let empty = NSGridCell.emptyContentView
        func row(_ title: String, _ cell: (String) -> NSView?) -> [NSView] {
            [Self.label(title, dim: true)] + EqResponse.filters.map { cell($0) ?? empty }
        }
        let filters = Self.grid([
            [empty] + EqResponse.filters.map { controls["\($0).on"]?.tick ?? empty },
            row(loc("effect.eq.row.freq")) { controls["\($0).freq"]?.field },
            row(loc("effect.eq.row.gain")) { controls["\($0).gain"]?.field ?? controls["\($0).slope"]?.popup },
            row(loc("effect.eq.row.width")) { controls["\($0).q"]?.field },
        ])
        filters.columnSpacing = 6
        for (n, filter) in EqResponse.filters.enumerated() {
            let column = filters.column(at: n + 1)
            column.xPlacement = .leading
            column.width = 84
            controls["\(filter).slope"]?.popup.widthAnchor.constraint(equalToConstant: 84).isActive = true
        }
        let stack = NSStackView(views: [graph, filters])
        if let output = controls["output"] {
            let row = NSStackView(views: cells(output))
            row.spacing = 8
            stack.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
            row.setContentHuggingPriority(.required, for: .vertical)
        }
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 14
        stack.distribution = .fill
        graph.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        graph.heightAnchor.constraint(greaterThanOrEqualToConstant: 220).isActive = true
        graph.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        filters.setContentHuggingPriority(.required, for: .vertical)
        return stack
    }
}
