// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The Paste Cue Properties sheet (ED-06; QLab 5, manual p. 154, surface `sheet.paste-cue-properties`):
/// the copied cue's properties by category, each with a tick box, and a box per category that ticks
/// or clears all of it. Apply (Return or Enter) hands back the ticked properties; Cancel (Esc) hands
/// back nil and nothing changes. Beside the list, presets (`PastePreset`) toggle sets of boxes by a key
/// or a click, and a Default pop-up, kept per Mac, says which boxes the sheet opens with.
/// The keys are the sheet's own, whatever the system's keyboard setting: Up and Down move a
/// highlighted row, Space ticks or clears it (a category row: the whole category).
@MainActor
final class PastePropertiesSheet: NSObject {
    /// Where the last applied set is kept (per Mac): the "previous set" preset.
    static let defaultsKey = "PastePropertiesTicked"

    let window: NSWindow
    /// One line: a long cue name is cut, never wrapped over the list.
    let titleLabel = NSTextField(labelWithString: "")
    let listScroll = NSScrollView()
    let applyButton = PasteSheetButton(title: loc("paste.apply"), target: nil, action: nil)
    let cancelButton = PasteSheetButton(title: loc("edit.cancel"), target: nil, action: nil)
    private(set) var categoryChecks: [PasteProperty.Category: NSButton] = [:]
    private(set) var propertyChecks: [PasteProperty: NSButton] = [:]
    private let offered: [(category: PasteProperty.Category, properties: [PasteProperty])]
    /// The boxes the sheet shows: a preset acts on these only.
    let visible: Set<PasteProperty>
    /// The last applied set, for the "previous set" preset.
    let previous: Set<PasteProperty>
    private let defaults: UserDefaults
    let defaultPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    private(set) var presetRows: [PastePreset: PastePresetRow] = [:]
    /// Every row in list order: a category's box, then its properties'.
    private(set) var rows: [PasteSheetRow] = []
    /// The row Up, Down and Space act on.
    private(set) var highlighted = 0 {
        didSet { showHighlight() }
    }
    /// Called once: the ticked properties on Apply, nil on Cancel.
    var onDone: ((Set<PasteProperty>?) -> Void)?

    /// The properties ticked now.
    var ticked: Set<PasteProperty> { Set(propertyChecks.filter { $0.value.state == .on }.map(\.key)) }

    init(
        title: String, offered: [(category: PasteProperty.Category, properties: [PasteProperty])],
        previous: Set<PasteProperty>, defaults: UserDefaults
    ) {
        self.offered = offered
        visible = Set(offered.flatMap(\.properties))
        self.previous = previous.intersection(visible)
        self.defaults = defaults
        window = PasteSheetWindow(
            contentRect: NSRect(x: 0, y: 0, width: Self.width, height: 440), styleMask: [.titled], backing: .buffered,
            defer: false)
        super.init()
        window.isReleasedWhenClosed = false
        window.setAccessibilityIdentifier("paste-properties-sheet")
        (window as? PasteSheetWindow)?.onKey = { [weak self] key in self?.handle(key) ?? false }
        build(
            title: title,
            ticked: PastePreset.stored(defaults).properties(visible: visible, previous: self.previous))
    }

    static let width: CGFloat = 700
    static let presetsWidth: CGFloat = 220

    private func build(title: String, ticked: Set<PasteProperty>) {
        titleLabel.stringValue = title
        titleLabel.setAX("paste-properties-title")
        titleLabel.font = .systemFont(ofSize: NSFont.systemFontSize, weight: .semibold)
        titleLabel.lineBreakMode = .byTruncatingMiddle
        titleLabel.maximumNumberOfLines = 1
        titleLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        titleLabel.toolTip = title
        let list = NSStackView()
        list.orientation = .vertical
        list.alignment = .leading
        list.spacing = 2
        list.edgeInsets = NSEdgeInsets(top: 6, left: 8, bottom: 6, right: 8)
        for (category, properties) in offered {
            let head = PasteSheetButton(
                checkboxWithTitle: loc(category.titleKey), target: self, action: #selector(categoryClicked))
            head.font = .boldSystemFont(ofSize: NSFont.systemFontSize)
            head.setAX("paste-category-\(category.rawValue)")
            categoryChecks[category] = head
            if let last = list.arrangedSubviews.last { list.setCustomSpacing(10, after: last) }
            add(head, indent: 0, to: list)
            for property in properties {
                let box = PasteSheetButton(
                    checkboxWithTitle: loc(property.titleKey), target: self, action: #selector(propertyClicked))
                box.setAX("paste-property-\(property.rawValue)")
                box.state = ticked.contains(property) ? .on : .off
                propertyChecks[property] = box
                add(box, indent: 20, to: list)
            }
        }
        refreshCategories()
        showHighlight()
        let flipped = FlippedView()
        flipped.addSubview(list)
        list.translatesAutoresizingMaskIntoConstraints = false
        let scroll = listScroll
        scroll.setAccessibilityIdentifier("paste-properties-list")
        scroll.hasVerticalScroller = true
        // A list longer than the sheet shows its scroller whatever the system's scroll bar setting.
        scroll.scrollerStyle = .legacy
        scroll.autohidesScrollers = true
        scroll.borderType = .bezelBorder
        scroll.drawsBackground = false
        scroll.documentView = flipped
        flipped.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            list.topAnchor.constraint(equalTo: flipped.topAnchor),
            list.leadingAnchor.constraint(equalTo: flipped.leadingAnchor),
            list.trailingAnchor.constraint(equalTo: flipped.trailingAnchor),
            list.bottomAnchor.constraint(equalTo: flipped.bottomAnchor),
            flipped.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor),
        ])
        applyButton.setAX("paste-properties-apply")
        applyButton.keyEquivalent = "\r"
        applyButton.target = self
        applyButton.action = #selector(apply)
        cancelButton.setAX("paste-properties-cancel")
        cancelButton.keyEquivalent = "\u{1b}"
        cancelButton.target = self
        cancelButton.action = #selector(cancel)
        let side = buildPresets()
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let buttons = NSStackView(views: [cancelButton, spacer, applyButton])
        for b in [cancelButton, applyButton] {
            b.widthAnchor.constraint(greaterThanOrEqualToConstant: 90).isActive = true
        }
        let content = NSView()
        for v in [titleLabel, scroll, side, buttons] {
            v.translatesAutoresizingMaskIntoConstraints = false
            content.addSubview(v)
        }
        NSLayoutConstraint.activate([
            titleLabel.topAnchor.constraint(equalTo: content.topAnchor, constant: 16),
            titleLabel.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 20),
            titleLabel.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -20),
            scroll.topAnchor.constraint(equalTo: titleLabel.bottomAnchor, constant: 10),
            scroll.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 20),
            scroll.trailingAnchor.constraint(equalTo: side.leadingAnchor, constant: -10),
            side.topAnchor.constraint(equalTo: scroll.topAnchor),
            side.bottomAnchor.constraint(equalTo: scroll.bottomAnchor),
            side.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -20),
            side.widthAnchor.constraint(equalToConstant: Self.presetsWidth),
            buttons.topAnchor.constraint(equalTo: scroll.bottomAnchor, constant: 14),
            buttons.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 20),
            buttons.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -20),
            buttons.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -16),
            content.widthAnchor.constraint(equalToConstant: Self.width),
            content.heightAnchor.constraint(equalToConstant: 440),
        ])
        window.contentView = content
        // The sheet takes the keys itself (no box needs the focus).
        window.initialFirstResponder = nil
    }

    /// The right column: a hint, the presets list and the Default pop-up at its foot.
    private func buildPresets() -> NSView {
        let hint = NSTextField(labelWithString: loc("paste.spaceHint"))
        let heading = NSTextField(labelWithString: loc("paste.presets"))
        for l in [hint, heading] {
            l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            l.lineBreakMode = .byTruncatingTail
            l.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        }
        hint.setAX("paste-presets-hint")
        heading.setAX("paste-presets-heading")
        let list = NSStackView()
        list.orientation = .vertical
        list.alignment = .leading
        list.spacing = 0
        for preset in PastePreset.allCases {
            let row = PastePresetRow(preset: preset)
            row.onPress = { [weak self] in self?.press(preset: preset) }
            presetRows[preset] = row
            list.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: list.widthAnchor).isActive = true
        }
        let defaultLabel = NSTextField(labelWithString: loc("paste.default"))
        defaultLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        defaultPopup.controlSize = .small
        defaultPopup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        defaultPopup.setAX("paste-default-popup")
        for preset in PastePreset.allCases {
            let item = NSMenuItem(title: loc(preset.titleKey), action: nil, keyEquivalent: "")
            item.representedObject = preset.rawValue
            defaultPopup.menu?.addItem(item)
        }
        defaultPopup.selectItem(at: PastePreset.allCases.firstIndex(of: PastePreset.stored(defaults)) ?? 1)
        defaultPopup.target = self
        defaultPopup.action = #selector(defaultChosen)
        // The label keeps its words; a long choice is cut in the pop-up instead.
        defaultLabel.setContentCompressionResistancePriority(.required, for: .horizontal)
        defaultPopup.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let foot = NSStackView(views: [defaultLabel, defaultPopup])
        foot.spacing = 6
        // The foot rides at the bottom of the column, whatever the list's length.
        let gap = NSView()
        gap.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        let side = NSStackView(views: [hint, heading, list, gap, foot])
        side.orientation = .vertical
        side.alignment = .leading
        side.spacing = 6
        side.edgeInsets = NSEdgeInsets(top: 6, left: 8, bottom: 6, right: 8)
        side.setCustomSpacing(10, after: heading)
        for v in [hint, heading, list, foot] {
            v.widthAnchor.constraint(equalTo: side.widthAnchor, constant: -16).isActive = true
        }
        return side
    }

    /// The pop-up chose the Default for the next sheets; this one's boxes stay as they are.
    @objc private func defaultChosen(_ sender: NSPopUpButton) {
        guard let raw = sender.selectedItem?.representedObject as? String, let preset = PastePreset(rawValue: raw)
        else { return }
        preset.store(in: defaults)
    }

    /// A preset's key or row: its boxes toggle (see `PastePreset.toggled`).
    func press(preset: PastePreset) {
        let after = preset.toggled(ticked, visible: visible, previous: previous)
        for (p, box) in propertyChecks { box.state = after.contains(p) ? .on : .off }
        refreshCategories()
    }

    private func add(_ box: NSButton, indent: CGFloat, to list: NSStackView) {
        let row = PasteSheetRow(box: box, indent: indent)
        rows.append(row)
        list.addArrangedSubview(row)
        row.widthAnchor.constraint(equalTo: list.widthAnchor, constant: -16).isActive = true
    }

    private func showHighlight() {
        for (i, row) in rows.enumerated() { row.isHighlighted = i == highlighted }
        if rows.indices.contains(highlighted) { rows[highlighted].scrollToVisible(rows[highlighted].bounds) }
    }

    /// The sheet's keys; true when the key was one of them.
    func handle(_ key: PasteSheetWindow.Key) -> Bool {
        switch key {
        case .up: highlighted = max(0, highlighted - 1)
        case .down: highlighted = min(rows.count - 1, highlighted + 1)
        case .preset(let preset): press(preset: preset)
        case .toggle:
            guard rows.indices.contains(highlighted) else { return true }
            toggle(rows[highlighted].box)
        case .apply: apply()
        case .cancel: cancel()
        }
        return true
    }

    /// What a click on `box` does, from the keyboard.
    private func toggle(_ box: NSButton) {
        if categoryChecks.values.contains(where: { $0 === box }) {
            categoryClicked(box)
        } else {
            box.state = box.state == .on ? .off : .on
            refreshCategories()
        }
    }

    /// A category's box is on when all of its properties are ticked, mixed when some are.
    private func refreshCategories() {
        for (category, properties) in offered {
            let on = properties.filter { propertyChecks[$0]?.state == .on }.count
            let head = categoryChecks[category]
            head?.allowsMixedState = on > 0 && on < properties.count
            head?.state = on == 0 ? .off : on == properties.count ? .on : .mixed
        }
    }

    /// A category's box ticks all of its properties, or clears them when all were ticked.
    @objc private func categoryClicked(_ sender: NSButton) {
        highlight(sender)
        guard let (_, properties) = offered.first(where: { categoryChecks[$0.category] === sender }) else { return }
        let all = properties.allSatisfy { propertyChecks[$0]?.state == .on }
        for p in properties { propertyChecks[p]?.state = all ? .off : .on }
        refreshCategories()
    }

    @objc private func propertyClicked(_ sender: NSButton) {
        highlight(sender)
        refreshCategories()
    }

    /// A click on a row's box highlights that row, so the keys go on from there.
    private func highlight(_ box: NSButton) {
        if let i = rows.firstIndex(where: { $0.box === box }) { highlighted = i }
    }

    @objc func apply() { finish(ticked) }

    @objc func cancel() { finish(nil) }

    private func finish(_ result: Set<PasteProperty>?) {
        guard let done = onDone else { return }
        onDone = nil
        window.sheetParent?.endSheet(window)
        window.orderOut(nil)
        done(result)
    }

    // MARK: Remembered ticks

    static func remembered(_ defaults: UserDefaults) -> Set<PasteProperty> {
        Set((defaults.stringArray(forKey: defaultsKey) ?? []).compactMap(PasteProperty.init(rawValue:)))
    }

    /// What is remembered after an Apply: exactly the set applied, the next "last applied set".
    static func remember(_ ticked: Set<PasteProperty>, in defaults: UserDefaults) {
        defaults.set(ticked.map(\.rawValue).sorted(), forKey: defaultsKey)
    }
}

/// The sheet's window. Its keys go to the sheet before any control (a tick box may hold the focus
/// when the system lets buttons take it): Up, Down, Space, Return and the keypad's Enter, Esc.
final class PasteSheetWindow: NSWindow {
    enum Key: Equatable {
        case up, down, toggle, apply, cancel
        case preset(PastePreset)
    }
    var onKey: ((Key) -> Bool)?

    static func key(_ event: NSEvent) -> Key? {
        let mods = event.modifierFlags.intersection([.command, .option, .control, .shift])
        guard mods.isEmpty else { return nil }
        switch event.keyCode {
        case 126: return .up
        case 125: return .down
        case 49: return .toggle
        case 36, 76: return .apply
        case 53: return .cancel
        default:
            // A preset's key, unless text is being typed in the sheet.
            guard !(event.window?.firstResponder is NSText), let chars = event.charactersIgnoringModifiers,
                let preset = PastePreset.forKey(chars)
            else { return nil }
            return .preset(preset)
        }
    }

    override func sendEvent(_ event: NSEvent) {
        if event.type == .keyDown, let key = Self.key(event), onKey?(key) == true { return }
        super.sendEvent(event)
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if event.type == .keyDown, let key = Self.key(event), onKey?(key) == true { return true }
        return super.performKeyEquivalent(with: event)
    }

    override func cancelOperation(_ sender: Any?) { _ = onKey?(.cancel) }
}

/// One row of the sheet: a tick box, indented under its category, drawn highlighted when the keys
/// act on it.
final class PasteSheetRow: NSView {
    let box: NSButton
    var isHighlighted = false {
        didSet { if isHighlighted != oldValue { needsDisplay = true } }
    }

    init(box: NSButton, indent: CGFloat) {
        self.box = box
        super.init(frame: .zero)
        box.translatesAutoresizingMaskIntoConstraints = false
        addSubview(box)
        NSLayoutConstraint.activate([
            box.leadingAnchor.constraint(equalTo: leadingAnchor, constant: indent + 4),
            box.topAnchor.constraint(equalTo: topAnchor, constant: 2),
            box.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -2),
            box.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -4),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        guard isHighlighted else { return }
        // The selection colour at a strength the box and its title stay readable on, light or dark.
        NSColor.selectedContentBackgroundColor.withAlphaComponent(0.45).setFill()
        NSBezierPath(roundedRect: bounds, xRadius: 4, yRadius: 4).fill()
    }
}

/// A box or button of the sheet: the first click on it acts, whether or not the sheet is the key
/// window yet (it is a sheet over the window the operator was using).
final class PasteSheetButton: NSButton {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

/// One preset of the list: its key, then "Toggle <name>"; a click does what the key does.
final class PastePresetRow: NSView {
    let preset: PastePreset
    var onPress: (() -> Void)?

    init(preset: PastePreset) {
        self.preset = preset
        super.init(frame: .zero)
        setAccessibilityIdentifier("paste-preset-\(preset.key)")
        setAccessibilityRole(.button)
        let keyLabel = NSTextField(labelWithString: preset.key)
        let name = loc(preset.titleKey)
        // "every box" does not flip each box: it ticks all, or clears all when all are ticked.
        let text: String
        switch preset {
        case .clear: text = name.prefix(1).uppercased() + name.dropFirst()
        case .all: text = loc("paste.preset.allRow")
        default: text = String(format: loc("paste.preset.toggle"), name)
        }
        let title = NSTextField(labelWithString: text)
        setAccessibilityLabel(title.stringValue)
        for l in [keyLabel, title] {
            l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            l.translatesAutoresizingMaskIntoConstraints = false
            addSubview(l)
        }
        title.lineBreakMode = .byTruncatingTail
        title.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        NSLayoutConstraint.activate([
            heightAnchor.constraint(equalToConstant: 22),
            keyLabel.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 6),
            keyLabel.centerYAnchor.constraint(equalTo: centerYAnchor),
            title.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 28),
            title.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -4),
            title.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) { onPress?() }

    override func accessibilityPerformPress() -> Bool {
        onPress?()
        return true
    }
}
