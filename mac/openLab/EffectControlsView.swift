// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The controls of the effect chosen in the list beside them (a picture's: VID-10): its name with a button that
/// puts every setting back, and under it, scrolling, a row for each setting the engine's catalogue lists. A
/// colour's three numbers are one swatch. In a Fade (`inFade`) each number has a tick of its own instead, the
/// colour's too (what a relative Fade adds is no colour), and a choice is the target's, read only.
@MainActor
final class EffectControlsView: NSView {
    /// What the controls show.
    struct Shown {
        /// The cue and the effect: another one drops what is typed and ends a drag.
        var key: String
        var effect: CueEffect
        /// Its settings, in a relative Fade as amounts.
        var spec: EffectSpec
        /// The target's effect in a Fade, whose choices are shown.
        var target: CueEffect?
    }

    let inFade: Bool
    let title = NSTextField(labelWithString: "")
    let reset = NSButton(title: loc("effect.reset"), target: nil, action: nil)
    /// Says why there are no controls.
    let note = NSTextField(wrappingLabelWithString: "")
    let scroll = NSScrollView()
    private(set) var controls: [String: EffectParamControl] = [:]
    /// The swatch of an effect with a colour.
    private(set) var well: NSColorWell?
    /// Under each number of a Fade: what a value out of range does.
    private(set) var flags: [String: NSTextField] = [:]
    private var colourKeys: [String] = []
    private let column = NSStackView()
    private var spec: EffectSpec?
    private var key: String?

    /// The values one change sets, by setting, and how far its drag has got.
    var onEdit: (([(key: String, value: JSONValue)], EffectDrag) -> Void)?
    /// The colour chosen in the swatch, at each step of the colour panel.
    var onColour: (([(key: String, value: JSONValue)]) -> Void)?
    /// A number's tick in a Fade.
    var onFade: ((String, Bool) -> Void)?
    var onReset: (() -> Void)?
    var onInvalid: ((String) -> Void)?

    var isLocked = false {
        didSet {
            guard isLocked != oldValue else { return }
            if isLocked { letGo() }
            applyLock()
        }
    }

    init(inFade: Bool) {
        self.inFade = inFade
        super.init(frame: .zero)
        title.font = .boldSystemFont(ofSize: NSFont.smallSystemFontSize)
        title.lineBreakMode = .byTruncatingTail
        title.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        title.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        reset.setAX("effect-reset")
        reset.toolTip = loc("effect.reset.tip")
        reset.controlSize = .small
        reset.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        reset.target = self
        reset.action = #selector(resetClicked)
        reset.setContentCompressionResistancePriority(.required, for: .horizontal)
        reset.setContentHuggingPriority(.required, for: .horizontal)
        note.textColor = .secondaryLabelColor
        note.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        note.isSelectable = false
        note.setAX("effect-controls-note")

        let header = NSStackView(views: [title, reset])
        header.spacing = 8
        header.distribution = .fill
        column.orientation = .vertical
        column.alignment = .leading
        column.spacing = 6
        let board = GeometryFieldsView()
        scroll.setAX("effect-controls-scroll")
        scroll.drawsBackground = false
        scroll.borderType = .noBorder
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.documentView = board
        for v in [board, column] as [NSView] { v.translatesAutoresizingMaskIntoConstraints = false }
        board.addSubview(column)
        for v in [header, scroll, note] as [NSView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            addSubview(v)
        }
        let clip = scroll.contentView
        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: topAnchor),
            header.leadingAnchor.constraint(equalTo: leadingAnchor),
            header.trailingAnchor.constraint(equalTo: trailingAnchor),
            scroll.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 6),
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            note.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            note.leadingAnchor.constraint(equalTo: leadingAnchor),
            note.trailingAnchor.constraint(equalTo: trailingAnchor),
            board.topAnchor.constraint(equalTo: clip.topAnchor),
            board.leadingAnchor.constraint(equalTo: clip.leadingAnchor),
            board.widthAnchor.constraint(equalTo: clip.widthAnchor),
            column.topAnchor.constraint(equalTo: board.topAnchor, constant: 2),
            column.bottomAnchor.constraint(equalTo: board.bottomAnchor, constant: -4),
            column.leadingAnchor.constraint(equalTo: board.leadingAnchor, constant: 2),
            column.trailingAnchor.constraint(equalTo: board.trailingAnchor, constant: -6),
        ])
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
        setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Shows the settings of `shown`, or only `words` for no effect or one this openLab has no controls for.
    func show(_ shown: Shown?, words: String) {
        if key != shown?.key {
            letGo()
            controls.values.forEach { $0.dropTyped() }
            well?.deactivate()
            key = shown?.key
        }
        note.stringValue = words
        note.isHidden = shown != nil
        for v in [title, reset, scroll] as [NSView] { v.isHidden = shown == nil }
        guard let shown else { return }
        if spec != shown.spec { build(shown.spec) }
        title.stringValue = shown.effect.title
        title.toolTip = shown.effect.title
        setAccessibilityLabel(shown.effect.title)
        for (key, control) in controls {
            let choice = inFade && control.param.isChoice
            control.show(choice ? shown.target ?? shown.effect : shown.effect)
            // A Fade leaves its target's choices alone.
            control.isOff = choice
            control.fades?.state = shown.effect.ticks.contains(key) ? .on : .off
            let out = inFade ? shown.effect.outOfRange(control.param) : nil
            let words = out.map {
                String(format: loc("fade.videoFx.uses"), EffectText.number($0, unit: control.param.unit))
            }
            control.flag(words)
            flags[key]?.stringValue = words ?? ""
            flags[key]?.isHidden = words == nil
        }
        showColour(shown)
        applyLock()
    }

    /// Whether the effect uses the colour of its swatch: a tint does not while it is sepia.
    private var usesColour = true

    private func showColour(_ shown: Shown) {
        guard let well, colourKeys.count == 3 else { return }
        let rgb = colourKeys.map { key in shown.spec.param(key).map(shown.effect.number) ?? 0 }
        let now = Self.channels(well.color)
        // Set only when it differs, so the colour panel being dragged is not set back by its own steps.
        if zip(rgb, now).contains(where: { abs($0 - $1) > 0.002 }) {
            well.color = NSColor(srgbRed: rgb[0], green: rgb[1], blue: rgb[2], alpha: 1)
        }
        usesColour = shown.spec.kind != "tint" || shown.spec.param("mode").map(shown.effect.number) != 0
    }

    private static func channels(_ colour: NSColor) -> [Double] {
        guard let c = colour.usingColorSpace(.sRGB) else { return [0, 0, 0] }
        return [c.redComponent, c.greenComponent, c.blueComponent].map { (Double($0) * 1000).rounded() / 1000 }
    }

    private func applyLock() {
        controls.values.forEach { $0.isLocked = isLocked }
        reset.isEnabled = !isLocked
        guard let well else { return }
        well.isEnabled = !isLocked && usesColour
        if !well.isEnabled { well.deactivate() }
    }

    /// The colour panel is the swatch's only while the swatch is on show: a tab not chosen, or not the cue's, is
    /// in no window.
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil { well?.deactivate() }
    }

    override func viewDidHide() {
        super.viewDidHide()
        well?.deactivate()
    }

    /// Ends the drag under way: what it set stays, and what comes later of the press does nothing.
    func letGo() { controls.values.forEach { $0.letGo() } }

    /// Takes what is typed in a box, as leaving it does.
    func commitTyping() {
        if controls.values.contains(where: { $0.field.currentEditor() != nil }) { window?.makeFirstResponder(nil) }
    }

    @objc private func resetClicked() {
        commitTyping()
        if !isLocked { onReset?() }
    }

    @objc private func colourChosen(_ sender: NSColorWell) {
        guard !isLocked, sender.isEnabled else { return }
        onColour?(zip(colourKeys, Self.channels(sender.color)).map { (key: $0, value: .double($1)) })
    }

    // MARK: Rows

    /// The width a setting's name has where there is room; all shrink together where there is not.
    private static let nameWidth: CGFloat = 110

    private func build(_ new: EffectSpec) {
        letGo()
        well?.deactivate()
        well = nil
        spec = new
        (controls, flags, colourKeys) = ([:], [:], [])
        for row in column.arrangedSubviews { row.removeFromSuperview() }
        var names: [NSView] = []
        func add(_ name: NSView, _ rest: [NSView]) {
            name.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
            name.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
            let row = NSStackView(views: [name] + rest)
            row.spacing = 6
            row.distribution = .fill
            column.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: column.widthAnchor).isActive = true
            if let first = names.first {
                name.widthAnchor.constraint(equalTo: first.widthAnchor).isActive = true
            } else {
                let width = name.widthAnchor.constraint(equalToConstant: Self.nameWidth)
                width.priority = NSLayoutConstraint.Priority(600)
                width.isActive = true
            }
            names.append(name)
        }
        for param in new.params {
            if !inFade, param.group == "colour" {
                colourKeys.append(param.key)
                if colourKeys.count == 1 { add(Self.label(loc("effect.param.\(new.kind).colour")), swatch()) }
                continue
            }
            if case .unknown = param.range { continue }
            let control = EffectParamControl(kind: new.kind, param: param, inFade: inFade)
            control.onSet = { [weak self] param, value, phase in self?.onEdit?([(param.key, value)], phase) }
            control.onFade = { [weak self] param, on in self?.onFade?(param.key, on) }
            control.onInvalid = { [weak self] in self?.onInvalid?($0) }
            controls[param.key] = control
            let unit = EffectText.unit(param.unit)
            let name = unit.isEmpty ? control.name : "\(control.name) (\(unit))"
            switch param.range {
            case .number:
                control.fades?.title = name
                control.slider.widthAnchor.constraint(greaterThanOrEqualToConstant: 36).isActive = true
                var head: NSView = Self.label(name)
                if let fades = control.fades { head = fades }
                add(head, [control.slider, control.field])
                if inFade { addFlag(param.key) }
            case .choice:
                control.popup.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(2), for: .horizontal)
                if inFade { control.popup.toolTip = loc("fade.videoFx.choice") }
                add(Self.label(name), [control.popup])
            case .toggle: add(control.tick, [])
            case .unknown: break
            }
        }
        applyLock()
    }

    private func swatch() -> [NSView] {
        let made = NSColorWell()
        made.setAX("effect-colour", label: loc("effect.param.tint.colour"))
        made.target = self
        made.action = #selector(colourChosen(_:))
        made.widthAnchor.constraint(equalToConstant: 44).isActive = true
        made.heightAnchor.constraint(equalToConstant: 20).isActive = true
        well = made
        let rest = NSView()
        rest.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        return [made, rest]
    }

    private func addFlag(_ key: String) {
        let flag = NSTextField(wrappingLabelWithString: "")
        flag.setAX("effect-flag-\(key)")
        flag.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        flag.textColor = MarkColour.caution
        flag.isSelectable = false
        flag.isHidden = true
        flag.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        flags[key] = flag
        column.addArrangedSubview(flag)
        flag.widthAnchor.constraint(equalTo: column.widthAnchor).isActive = true
    }

    private static func label(_ text: String) -> NSTextField {
        let label = NSTextField(labelWithString: text)
        label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        label.lineBreakMode = .byTruncatingTail
        label.toolTip = text
        return label
    }
}

extension CueEffect {
    /// What a Fade uses in place of the number this entry holds for `param` (as the Fade's mode has it), where
    /// the Fade moves it and it is out of range; nil: it uses the number held.
    func outOfRange(_ param: EffectParam) -> Double? {
        guard isOn, ticks.contains(param.key), let limits = param.limits else { return nil }
        let held = number(param)
        return limits.contains(held) ? nil : held.clamped(to: limits)
    }
}
