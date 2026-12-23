// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A template's picture over its name, in the grid of a template window.
final class TemplateTile: NSView {
    static let size = NSSize(width: 92, height: 124)
    let item: TemplateItem
    private let icon = NSImageView()
    let label = NSTextField(wrappingLabelWithString: "")
    /// The default and the unusable are marked under the name, on lines a long name never takes.
    let markLabel = NSTextField(wrappingLabelWithString: "")
    /// Told of a press; `true` for the second press of a double-click.
    var onPress: ((Bool) -> Void)?
    var selected = false {
        didSet {
            needsDisplay = true
            if icon.image?.isTemplate == true {
                icon.contentTintColor = selected ? .white : item.valid ? .secondaryLabelColor : .systemOrange
            }
        }
    }
    /// A tile the window's action cannot use: drawn faint, and a press does nothing.
    let usable: Bool

    init(item: TemplateItem, usable: Bool) {
        self.item = item
        self.usable = usable
        super.init(frame: NSRect(origin: .zero, size: Self.size))
        let picture: NSImage
        if !item.valid {
            picture = NSImage(systemSymbolName: "exclamationmark.triangle", accessibilityDescription: nil) ?? NSImage()
        } else if item.choice == .blank {
            picture = NSApp?.applicationIconImage ?? NSImage()
        } else {
            picture = NSImage(systemSymbolName: "doc.text", accessibilityDescription: nil) ?? NSImage()
        }
        icon.image = picture
        if picture.isTemplate {
            icon.symbolConfiguration = .init(pointSize: 40, weight: .light)
            icon.contentTintColor = item.valid ? .secondaryLabelColor : .systemOrange
        }
        icon.imageScaling = .scaleProportionallyDown
        label.stringValue = item.title
        label.maximumNumberOfLines = 3 - item.marks.count
        label.cell?.truncatesLastVisibleLine = true
        markLabel.stringValue = item.marks.joined(separator: "\n")
        markLabel.maximumNumberOfLines = item.marks.count
        icon.frame = NSRect(x: 20, y: 64, width: 52, height: 52)
        addSubview(icon)
        var top: CGFloat = 56
        for text in [label, markLabel] where !text.stringValue.isEmpty {
            text.alignment = .center
            text.font = .systemFont(ofSize: 12)
            text.isSelectable = false
            let width = Self.size.width - 4
            text.preferredMaxLayoutWidth = width
            let height = ceil(text.intrinsicContentSize.height)
            top -= height
            text.frame = NSRect(x: 2, y: top, width: width, height: height)
            addSubview(text)
        }
        alphaValue = usable ? 1 : 0.45
        toolTip = item.marked
        setAccessibilityElement(true)
        setAccessibilityRole(.button)
        setAccessibilityLabel(item.marked)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func draw(_ dirtyRect: NSRect) {
        guard selected else { return }
        NSColor.selectedContentBackgroundColor.setFill()
        NSBezierPath(roundedRect: bounds, xRadius: 8, yRadius: 8).fill()
    }

    override func viewWillDraw() {
        super.viewWillDraw()
        for text in [label, markLabel] {
            text.textColor = selected ? .alternateSelectedControlTextColor : .labelColor
        }
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        super.hitTest(point) == nil ? nil : self
    }

    /// The window takes no keys, so its first click must count.
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        guard usable else { return }
        onPress?(event.clickCount == 2)
    }

    override func accessibilityPerformPress() -> Bool {
        guard usable else { return false }
        onPress?(false)
        return true
    }
}

/// The tiles, wrapped to the width it is given and scrolled when they do not fit.
final class TemplateGrid: NSView {
    private(set) var tiles: [TemplateTile] = []
    private let spacing: CGFloat = 12

    nonisolated override var isFlipped: Bool { true }

    func set(_ new: [TemplateTile]) {
        for tile in tiles { tile.removeFromSuperview() }
        tiles = new
        for tile in new { addSubview(tile) }
        arrange()
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        arrange()
    }

    private func arrange() {
        let step = TemplateTile.size.width + spacing
        let columns = max(1, Int((bounds.width - spacing) / step))
        for (index, tile) in tiles.enumerated() {
            tile.setFrameOrigin(
                NSPoint(
                    x: spacing + CGFloat(index % columns) * step,
                    y: spacing + CGFloat(index / columns) * (TemplateTile.size.height + spacing)))
        }
        let rows = CGFloat((tiles.count + columns - 1) / columns)
        let height = max(spacing + rows * (TemplateTile.size.height + spacing), superview?.bounds.height ?? 0)
        if height != frame.height { super.setFrameSize(NSSize(width: frame.width, height: height)) }
    }
}

/// The windows that open a copy of a template, manage the templates and save one. The first two have
/// no text field, so they never take the keys: GO, Space and Esc go on reaching the workspace. The
/// last is a sheet with a name field.
@MainActor
final class TemplateWindowController: NSWindowController, NSWindowDelegate, NSTextFieldDelegate {
    enum Mode { case new, manage, save }

    let mode: Mode
    var onAccept: ((TemplateChoice) -> Void)?
    var onCancel: (() -> Void)?
    var onSetDefault: ((TemplateChoice) -> Void)?
    var onDelete: ((String) -> Void)?
    var onRename: ((String) -> Void)?
    var onSave: ((String) -> Void)?
    var onClosed: (() -> Void)?

    let grid = TemplateGrid()
    let scroll = NSScrollView()
    let nameField = NSTextField()
    let messageLabel = NSTextField(wrappingLabelWithString: "")
    /// Select (new) or Save.
    private(set) var acceptButton: NSButton?
    private(set) var cancelButton = NSButton()
    private(set) var defaultButton: NSButton?
    private(set) var deleteButton: NSButton?
    private(set) var renameButton: NSButton?

    private(set) var items: [TemplateItem] = []
    private(set) var selection: TemplateChoice?
    private var available = true
    private var busy = false
    private var said: String?
    private var untilConnected = false
    /// The last listing's.
    private var warning: String?

    init(mode: Mode) {
        self.mode = mode
        let rect = NSRect(x: 0, y: 0, width: 634, height: mode == .save ? 440 : 470)
        let window: NSWindow
        if mode == .save {
            window = NSWindow(contentRect: rect, styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        } else {
            let panel = NonKeyPanel(
                contentRect: rect, styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
            panel.isFloatingPanel = true
            panel.hidesOnDeactivate = false
            window = panel
        }
        window.isReleasedWhenClosed = false
        window.contentMinSize = NSSize(width: 440, height: 320)
        super.init(window: window)
        window.delegate = self
        switch mode {
        case .new:
            window.title = loc("template.new.title")
            window.identifier = NSUserInterfaceItemIdentifier(AX.templateChooser)
        case .manage:
            window.title = loc("template.manage.title")
            window.identifier = NSUserInterfaceItemIdentifier(AX.templateManager)
        case .save:
            window.title = loc("template.save.title")
            window.identifier = NSUserInterfaceItemIdentifier(AX.templateSaver)
        }
        build()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    private func button(_ key: String, _ id: String, _ action: Selector) -> NSButton {
        let b = NSButton(title: loc(key), target: self, action: action)
        b.setAX(id)
        return b
    }

    private func build() {
        let content = NSView()
        scroll.documentView = grid
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .lineBorder
        grid.autoresizingMask = [.width]
        messageLabel.textColor = .systemRed
        messageLabel.font = .systemFont(ofSize: 12)
        messageLabel.setAX(AX.templateMessage)
        messageLabel.isHidden = true
        messageLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        cancelButton = button(
            mode == .manage ? "template.done" : "template.cancel",
            mode == .manage ? AX.templateDone : AX.templateCancel, #selector(cancelClicked))
        let spacer = NSView()
        spacer.setContentHuggingPriority(.init(1), for: .horizontal)
        var bottom: [NSView] = []
        var top: [NSView] = []
        var above: [NSView] = []
        switch mode {
        case .new:
            let select = button("template.select", AX.templateSelect, #selector(acceptClicked))
            acceptButton = select
            bottom = [spacer, cancelButton, select]
        case .manage:
            let make = button("template.setDefault", AX.templateSetDefault, #selector(defaultClicked))
            let delete = button("template.delete", AX.templateDelete, #selector(deleteClicked))
            let rename = button("template.rename", AX.templateRename, #selector(renameClicked))
            defaultButton = make
            deleteButton = delete
            renameButton = rename
            bottom = [make, spacer, delete, rename, cancelButton]
        case .save:
            top = [NSTextField(labelWithString: loc("template.save.replaceLabel"))]
            let caption = NSTextField(labelWithString: loc("template.save.nameLabel"))
            let field = NSTextField(labelWithString: loc("template.save.name"))
            field.setContentHuggingPriority(.required, for: .horizontal)
            nameField.delegate = self
            nameField.usesSingleLineMode = true
            nameField.cell?.wraps = false
            nameField.cell?.isScrollable = true
            nameField.setAX(AX.templateName)
            nameField.setContentHuggingPriority(.init(1), for: .horizontal)
            let save = button("template.save", AX.templateSave, #selector(acceptClicked))
            save.keyEquivalent = "\r"
            cancelButton.keyEquivalent = "\u{1b}"
            acceptButton = save
            above = [caption]
            bottom = [field, nameField, cancelButton, save]
        }
        let row = NSStackView(views: bottom)
        row.orientation = .horizontal
        row.spacing = 10
        let column = NSStackView(views: top + [scroll, messageLabel] + above + [row])
        column.orientation = .vertical
        column.alignment = .leading
        column.spacing = 8
        column.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(column)
        NSLayoutConstraint.activate([
            column.topAnchor.constraint(equalTo: content.topAnchor, constant: 16),
            column.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 20),
            column.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -20),
            column.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -16),
            scroll.widthAnchor.constraint(equalTo: column.widthAnchor),
            messageLabel.widthAnchor.constraint(equalTo: column.widthAnchor),
            row.widthAnchor.constraint(equalTo: column.widthAnchor),
        ])
        window?.contentView = content
        if mode == .save { window?.initialFirstResponder = nameField }
        refreshButtons()
    }

    // MARK: State

    func show(_ listing: TemplateListing, available: Bool, busy: Bool) {
        self.available = available
        self.busy = busy
        let new = TemplateItem.all(listing)
        let redraw = new != items || grid.tiles.isEmpty
        items = new
        if let chosen = selection, !items.contains(where: { $0.choice == chosen }) { selection = nil }
        if redraw {
            window?.contentView?.layoutSubtreeIfNeeded()
            grid.setFrameSize(NSSize(width: scroll.contentSize.width, height: grid.frame.height))
            grid.set(
                items.enumerated().map { index, item in
                    let tile = TemplateTile(item: item, usable: usable(item))
                    tile.setAX(AX.templateTilePrefix + String(index))
                    tile.onPress = { [weak self] double in self?.pressed(item.choice, double: double) }
                    return tile
                })
        }
        warning = listing.warning
        if available, untilConnected { say(nil) } else { showMessage() }
        refreshButtons()
    }

    /// An unusable file can be renamed or deleted, never opened; Blank cannot be replaced.
    private func usable(_ item: TemplateItem) -> Bool {
        switch mode {
        case .new: return item.valid
        case .manage: return true
        case .save: return item.choice != .blank
        }
    }

    var selectedItem: TemplateItem? { items.first { $0.choice == selection } }

    func select(_ choice: TemplateChoice) {
        selection = choice
        refreshButtons()
    }

    private func pressed(_ choice: TemplateChoice, double: Bool) {
        select(choice)
        if mode == .save {
            nameField.stringValue = choice.name ?? ""
            refreshButtons()
        }
        if double, mode == .new { acceptClicked() }
    }

    private func refreshButtons() {
        for tile in grid.tiles { tile.selected = tile.item.choice == selection }
        let ready = available && !busy
        let item = selectedItem
        switch mode {
        case .new: acceptButton?.isEnabled = ready && item?.valid == true
        case .save: acceptButton?.isEnabled = ready && !nameField.stringValue.isEmpty
        case .manage:
            defaultButton?.isEnabled = ready && item.map { $0.valid && !$0.isDefault } == true
            deleteButton?.isEnabled = ready && item?.choice.name != nil
            renameButton?.isEnabled = ready && item?.choice.name != nil
        }
    }

    /// Why something was not done; nil clears it. `untilConnected`: it goes once the engine is back.
    func say(_ text: String?, untilConnected: Bool = false) {
        said = text
        self.untilConnected = untilConnected
        showMessage()
    }

    /// What was refused, else what is wrong with the listing, for as long as it is.
    private func showMessage() {
        let text = said ?? warning
        messageLabel.stringValue = text ?? ""
        messageLabel.isHidden = text == nil
    }

    // MARK: Actions

    func controlTextDidChange(_ notification: Notification) {
        say(nil)
        selection = items.first { $0.choice.name == nameField.stringValue }?.choice
        refreshButtons()
    }

    @objc private func acceptClicked() {
        guard acceptButton?.isEnabled == true else { return }
        if mode == .save {
            onSave?(nameField.stringValue)
        } else if let selection {
            onAccept?(selection)
        }
    }

    @objc private func cancelClicked() { onCancel?() }
    @objc private func defaultClicked() { selection.map { onSetDefault?($0) } }
    @objc private func deleteClicked() { selection?.name.map { onDelete?($0) } }
    @objc private func renameClicked() { selection?.name.map { onRename?($0) } }

    func windowWillClose(_ notification: Notification) { onClosed?() }

    func windowDidResize(_ notification: Notification) {
        window?.contentView?.layoutSubtreeIfNeeded()
        grid.setFrameSize(NSSize(width: scroll.contentSize.width, height: 0))
    }
}

/// The small box that renames a template: it has a text field, so it takes the keys.
@MainActor
final class TemplateRenameController: NSWindowController, NSWindowDelegate, NSTextFieldDelegate {
    var onRename: ((String) -> Void)?
    var onCancel: (() -> Void)?
    var onClosed: (() -> Void)?
    let field: NSTextField
    let messageLabel = NSTextField(wrappingLabelWithString: "")
    private(set) var renameButton = NSButton()
    private(set) var cancelButton = NSButton()
    private var untilConnected = false

    init(name: String) {
        field = NSTextField(string: name)
        let window = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 390, height: 90), styleMask: [.titled, .closable],
            backing: .buffered, defer: false)
        window.isFloatingPanel = true
        window.becomesKeyOnlyIfNeeded = true
        window.hidesOnDeactivate = false
        window.isReleasedWhenClosed = false
        window.title = String(format: loc("template.rename.title"), name)
        window.identifier = NSUserInterfaceItemIdentifier(AX.templateRenamer)
        super.init(window: window)
        window.delegate = self
        field.delegate = self
        field.setAX(AX.templateRenameField)
        cancelButton = NSButton(title: loc("template.cancel"), target: self, action: #selector(cancelClicked))
        cancelButton.keyEquivalent = "\u{1b}"
        cancelButton.setAX(AX.templateCancel)
        renameButton = NSButton(title: loc("template.rename"), target: self, action: #selector(renameClicked))
        renameButton.keyEquivalent = "\r"
        renameButton.setAX(AX.templateRenameOK)
        messageLabel.textColor = .systemRed
        messageLabel.font = .systemFont(ofSize: 12)
        messageLabel.setAX(AX.templateMessage)
        messageLabel.isHidden = true
        messageLabel.preferredMaxLayoutWidth = 350
        let buttons = NSStackView(views: [cancelButton, renameButton])
        buttons.spacing = 10
        let column = NSStackView(views: [field, messageLabel, buttons])
        column.orientation = .vertical
        column.alignment = .trailing
        column.spacing = 10
        column.translatesAutoresizingMaskIntoConstraints = false
        let content = NSView()
        content.addSubview(column)
        NSLayoutConstraint.activate([
            column.topAnchor.constraint(equalTo: content.topAnchor, constant: 16),
            column.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -14),
            column.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 20),
            column.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -20),
            column.widthAnchor.constraint(equalToConstant: 350),
            field.widthAnchor.constraint(equalToConstant: 350),
            messageLabel.widthAnchor.constraint(equalToConstant: 350),
        ])
        window.contentView = content
        window.setContentSize(content.fittingSize)
        window.initialFirstResponder = field
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// `untilConnected`: it goes once the engine is back.
    func say(_ text: String?, untilConnected: Bool = false) {
        self.untilConnected = untilConnected
        messageLabel.stringValue = text ?? ""
        messageLabel.isHidden = text == nil
        if let content = window?.contentView { window?.setContentSize(content.fittingSize) }
    }

    func reconnected() {
        if untilConnected { say(nil) }
    }

    func controlTextDidChange(_ notification: Notification) {
        renameButton.isEnabled = !field.stringValue.isEmpty
    }

    @objc private func renameClicked() {
        guard !field.stringValue.isEmpty else { return }
        onRename?(field.stringValue)
    }

    @objc private func cancelClicked() { onCancel?() }

    func windowWillClose(_ notification: Notification) { onClosed?() }
}
