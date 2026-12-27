// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The settings of one picture effect (VID-10), a row for each the engine's catalogue lists: its name, the number's
/// box and its slider; a choice's menu stands where the boxes do. A colour's three numbers are one swatch. In a
/// Fade (`inFade`) each number has a tick of its own instead, the colour's too (what a relative Fade adds is no
/// colour), and a choice is the target's, read only.
@MainActor
final class EffectSettingsView: NSView {
    /// What the rows show.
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
        column.orientation = .vertical
        column.alignment = .leading
        column.spacing = 6
        column.translatesAutoresizingMaskIntoConstraints = false
        addSubview(column)
        NSLayoutConstraint.activate([
            column.topAnchor.constraint(equalTo: topAnchor), column.bottomAnchor.constraint(equalTo: bottomAnchor),
            column.leadingAnchor.constraint(equalTo: leadingAnchor),
            column.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Shows the settings of `shown`; nil: none.
    func show(_ shown: Shown?) {
        if key != shown?.key {
            letGo()
            for control in controls.values { control.dropTyped() }
            well?.deactivate()
            key = shown?.key
        }
        guard let shown else { return }
        if spec != shown.spec { build(shown.spec) }
        for (key, control) in controls {
            let choice = inFade && control.param.isChoice
            control.show(choice ? shown.target ?? shown.effect : shown.effect)
            // A Fade leaves its target's choices alone.
            control.isOff = choice
            guard inFade else { continue }
            let moves = shown.effect.ticks.contains(key)
            control.fades?.state = moves ? .on : .off
            let words = shown.effect.outOfRange(control.param).map {
                String(format: loc("fade.videoFx.uses"), EffectText.number($0, unit: control.param.unit))
            }
            control.mark(moves: moves, words)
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
        for control in controls.values { control.isLocked = isLocked }
        guard let well else { return }
        well.isEnabled = !isLocked && usesColour
        if !well.isEnabled { well.deactivate() }
    }

    /// The colour panel is the swatch's only while the swatch is on show: a tab not chosen, or not the cue's, is
    /// hidden or in no window.
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil { well?.deactivate() }
    }

    override func viewDidHide() {
        super.viewDidHide()
        well?.deactivate()
    }

    /// Ends the drag under way: what it set stays, and what comes later of the press does nothing.
    func letGo() { for control in controls.values { control.letGo() } }

    /// Takes what is typed in a box, as leaving it does.
    func commitTyping() {
        if controls.values.contains(where: { $0.field.currentEditor() != nil }) { window?.makeFirstResponder(nil) }
    }

    @objc private func colourChosen(_ sender: NSColorWell) {
        guard !isLocked, sender.isEnabled else { return }
        onColour?(zip(colourKeys, Self.channels(sender.color)).map { (key: $0, value: .double($1)) })
    }

    // MARK: Rows

    /// The width a setting's name has where there is room; all shrink together where there is not.
    private static let nameWidth: CGFloat = 110
    /// The widest a choice's menu is.
    private static let choiceWidth: CGFloat = 180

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
                if colourKeys.count == 1 {
                    add(Self.label(loc("effect.param.\(new.kind).colour")), [swatch(), Self.filler()])
                }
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
                add(head, [control.field, control.slider])
                if inFade { addFlag(param.key) }
            case .choice:
                control.popup.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(2), for: .horizontal)
                let width = control.popup.widthAnchor.constraint(equalToConstant: Self.choiceWidth)
                width.priority = NSLayoutConstraint.Priority(500)
                width.isActive = true
                if inFade { control.popup.toolTip = loc("fade.videoFx.choice") }
                add(Self.label(name), [control.popup, Self.filler()])
            case .toggle: add(control.tick, [])
            case .unknown: break
            }
        }
        applyLock()
    }

    private func swatch() -> NSView {
        let made = NSColorWell()
        made.setAX("effect-colour", label: loc("effect.param.tint.colour"))
        made.target = self
        made.action = #selector(colourChosen(_:))
        made.widthAnchor.constraint(equalToConstant: 44).isActive = true
        made.heightAnchor.constraint(equalToConstant: 20).isActive = true
        well = made
        return made
    }

    /// Takes the room a row leaves.
    private static func filler() -> NSView {
        let rest = NSView()
        rest.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        return rest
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

/// An outlined area whose column of rows scrolls when it is higher than the area.
@MainActor
final class EffectBoard: NSView {
    let scroll = NSScrollView()
    let column = NSStackView()
    /// The middle of the area says this while there is nothing in it.
    let note = NSTextField(labelWithString: "")

    init() {
        super.init(frame: .zero)
        column.orientation = .vertical
        column.alignment = .leading
        column.spacing = 6
        let rows = GeometryFieldsView()
        scroll.setAX("effect-controls-scroll")
        scroll.drawsBackground = false
        scroll.borderType = .noBorder
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.documentView = rows
        note.textColor = .secondaryLabelColor
        note.lineBreakMode = .byTruncatingTail
        note.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        note.isHidden = true
        for v in [rows, column, scroll, note] as [NSView] { v.translatesAutoresizingMaskIntoConstraints = false }
        rows.addSubview(column)
        addSubview(scroll)
        addSubview(note)
        let clip = scroll.contentView
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: topAnchor, constant: 1),
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 1),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -1),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -1),
            rows.topAnchor.constraint(equalTo: clip.topAnchor),
            rows.leadingAnchor.constraint(equalTo: clip.leadingAnchor),
            rows.widthAnchor.constraint(equalTo: clip.widthAnchor),
            column.topAnchor.constraint(equalTo: rows.topAnchor, constant: 7),
            column.bottomAnchor.constraint(equalTo: rows.bottomAnchor, constant: -7),
            column.leadingAnchor.constraint(equalTo: rows.leadingAnchor, constant: 9),
            column.trailingAnchor.constraint(equalTo: rows.trailingAnchor, constant: -9),
            note.centerXAnchor.constraint(equalTo: centerXAnchor),
            note.centerYAnchor.constraint(equalTo: centerYAnchor),
            note.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 8),
            note.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -8),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func draw(_ dirtyRect: NSRect) { EffectListView.drawOutline(of: self) }

    /// Puts `view` under what the column holds, across it.
    func add(_ view: NSView) {
        column.addArrangedSubview(view)
        view.widthAnchor.constraint(equalTo: column.widthAnchor).isActive = true
    }

    /// Says `words` in the middle in place of the rows; nil: shows the rows.
    func say(_ words: String?) {
        note.stringValue = words ?? ""
        note.isHidden = words == nil
        scroll.isHidden = words != nil
    }

    func scrollToTop() {
        scroll.contentView.scroll(to: .zero)
        scroll.reflectScrolledClipView(scroll.contentView)
    }
}

/// The controls of the effect chosen in the list beside them: its name with a button that puts every setting back,
/// over its settings.
@MainActor
final class EffectControlsView: NSView {
    let title = NSTextField(labelWithString: "")
    let reset = NSButton(title: loc("effect.reset"), target: nil, action: nil)
    /// Says why there are no controls.
    let note = NSTextField(wrappingLabelWithString: "")
    let board = EffectBoard()
    let settings = EffectSettingsView(inFade: false)
    var scroll: NSScrollView { board.scroll }
    var controls: [String: EffectParamControl] { settings.controls }
    var well: NSColorWell? { settings.well }
    var onReset: (() -> Void)?

    var isLocked = false {
        didSet {
            settings.isLocked = isLocked
            reset.isEnabled = !isLocked
        }
    }

    init() {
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
        board.add(settings)

        let header = NSStackView(views: [title, reset])
        header.spacing = 8
        header.distribution = .fill
        for v in [header, board, note] as [NSView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            addSubview(v)
        }
        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: topAnchor),
            header.leadingAnchor.constraint(equalTo: leadingAnchor),
            header.trailingAnchor.constraint(equalTo: trailingAnchor),
            board.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 6),
            board.leadingAnchor.constraint(equalTo: leadingAnchor),
            board.trailingAnchor.constraint(equalTo: trailingAnchor),
            board.bottomAnchor.constraint(equalTo: bottomAnchor),
            note.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            note.leadingAnchor.constraint(equalTo: leadingAnchor),
            note.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
        setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    private var key: String?

    /// Shows the settings of `shown`, or only `words` for no effect or one this openLab has no controls for.
    func show(_ shown: EffectSettingsView.Shown?, words: String) {
        if key != shown?.key { board.scrollToTop() }
        key = shown?.key
        note.stringValue = words
        note.isHidden = shown != nil
        for v in [title, reset, board] as [NSView] { v.isHidden = shown == nil }
        settings.show(shown)
        guard let shown else { return }
        title.stringValue = shown.effect.title
        title.toolTip = shown.effect.title
        setAccessibilityLabel(shown.effect.title)
    }

    func letGo() { settings.letGo() }
    func commitTyping() { settings.commitTyping() }

    @objc private func resetClicked() {
        commitTyping()
        if !isLocked { onReset?() }
    }
}

/// One effect of a Fade: its name, what is wrong with it, for one its target lacks a button that takes it off the
/// Fade, and its settings.
@MainActor
final class FadeEffectSection: NSView {
    struct Shown {
        var id: String
        var title: String
        var trouble: String?
        var canRemove: Bool
        /// Nil: this openLab has no settings for it.
        var settings: EffectSettingsView.Shown?
    }

    let title = NSTextField(labelWithString: "")
    let trouble = NSTextField(labelWithString: "")
    let remove = NSButton(title: "", target: nil, action: nil)
    let settings = EffectSettingsView(inFade: true)
    private var noSettings: NSLayoutConstraint?
    var onRemove: (() -> Void)?
    var isLocked = false {
        didSet {
            settings.isLocked = isLocked
            remove.isEnabled = !isLocked
        }
    }

    /// Its place on the tab, from 1.
    var place: Int { didSet { if place != oldValue { namePlace() } } }

    init(place: Int) {
        self.place = place
        super.init(frame: .zero)
        namePlace()
        title.font = .boldSystemFont(ofSize: NSFont.smallSystemFontSize)
        trouble.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        trouble.textColor = MarkColour.caution
        for label in [title, trouble] { label.lineBreakMode = .byTruncatingTail }
        // The name is cut before what is wrong is, and the button never.
        title.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        trouble.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(2), for: .horizontal)
        remove.target = self
        remove.action = #selector(removeClicked)
        remove.isBordered = false
        remove.imagePosition = .imageOnly
        remove.image = Icon.fieldClear.image(loc("effect.remove"))
        remove.contentTintColor = .secondaryLabelColor
        remove.toolTip = loc("effect.remove")
        remove.setContentCompressionResistancePriority(.required, for: .horizontal)
        remove.setContentHuggingPriority(.required, for: .horizontal)
        let filler = NSView()
        filler.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let header = NSStackView(views: [title, trouble, filler, remove])
        header.spacing = 8
        header.distribution = .fill
        for v in [header, settings] as [NSView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            addSubview(v)
        }
        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: topAnchor),
            header.leadingAnchor.constraint(equalTo: leadingAnchor),
            header.trailingAnchor.constraint(equalTo: trailingAnchor),
            header.heightAnchor.constraint(greaterThanOrEqualToConstant: 18),
            settings.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 6),
            settings.leadingAnchor.constraint(equalTo: leadingAnchor),
            settings.trailingAnchor.constraint(equalTo: trailingAnchor),
            settings.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
        noSettings = settings.heightAnchor.constraint(equalToConstant: 0)
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    private func namePlace() {
        setAX("effect-section-\(place)")
        remove.setAX("effect-section-remove-\(place)")
    }

    func show(_ shown: Shown) {
        title.stringValue = shown.title
        title.toolTip = shown.title
        trouble.stringValue = shown.trouble ?? ""
        trouble.isHidden = shown.trouble == nil
        remove.isHidden = !shown.canRemove
        remove.setAccessibilityLabel(String(format: loc("effect.row.remove"), shown.title))
        setAccessibilityLabel(shown.title)
        settings.isHidden = shown.settings == nil
        noSettings?.isActive = shown.settings == nil
        settings.show(shown.settings)
    }

    /// The button leaves the keys with the window: what is typed in any box of the tab is taken first.
    @objc private func removeClicked() {
        remove.window?.makeFirstResponder(nil)
        if !isLocked { onRemove?() }
    }
}

/// Every effect a Fade can move, one under the other, so that all it changes is seen at once.
@MainActor
final class FadeEffectsView: NSView {
    let board = EffectBoard()
    private(set) var sections: [FadeEffectSection] = []
    /// The effect each section is of, in order, and the cue they are the Fade's of.
    private var shown: [String] = []
    private var cue: String?
    /// Gives a section just made what its controls do for the effect of that id.
    var onMade: ((FadeEffectSection, String) -> Void)?
    var isLocked = false { didSet { for section in sections { section.isLocked = isLocked } } }

    init() {
        super.init(frame: .zero)
        board.column.spacing = 14
        board.translatesAutoresizingMaskIntoConstraints = false
        addSubview(board)
        NSLayoutConstraint.activate([
            board.topAnchor.constraint(equalTo: topAnchor), board.bottomAnchor.constraint(equalTo: bottomAnchor),
            board.leadingAnchor.constraint(equalTo: leadingAnchor),
            board.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
        setAX("fade-video-fx-effects", label: loc("inspector.tab.videoFx"))
        setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Shows `new`, the effects of the Fade `cue`. An effect keeps its section, wherever it moves to, while it is
    /// listed, so a drag or typing under way in it is not lost to a change of the others.
    func show(cue: String, _ new: [FadeEffectSection.Shown]) {
        if self.cue != cue { board.scrollToTop() }
        self.cue = cue
        var gone: [FadeEffectSection] = []
        if shown != new.map(\.id) {
            var left = Dictionary(zip(shown, sections), uniquingKeysWith: { first, _ in first })
            let old = sections
            sections = new.enumerated().map { n, effect in
                if let kept = left.removeValue(forKey: effect.id) {
                    kept.place = n + 1
                    return kept
                }
                let made = FadeEffectSection(place: n + 1)
                made.isLocked = isLocked
                onMade?(made, effect.id)
                board.add(made)
                return made
            }
            shown = new.map(\.id)
            // Moved within the column, never taken out of it: a view taken out loses the keys and its drag.
            for (n, section) in sections.enumerated() where board.column.arrangedSubviews[n] !== section {
                board.column.insertArrangedSubview(section, at: n)
            }
            gone = old.filter { section in !sections.contains { $0 === section } }
        }
        for (section, effect) in zip(sections, new) { section.show(effect) }
        board.say(new.isEmpty ? loc("inspector.videoFx.none") : nil)
        // Last: a drag that ends with its section shows the tab again, with what it has by then.
        for section in gone {
            section.settings.show(nil)
            section.removeFromSuperview()
        }
    }

    func letGo() { for section in sections { section.settings.letGo() } }
    func commitTyping() { for section in sections { section.settings.commitTyping() } }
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
