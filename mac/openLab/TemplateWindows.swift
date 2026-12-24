// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A template's name on two lines.
enum TemplateName {
    /// `name` on two lines of what `fits`: broken after a space, `-` or `_` where that holds all of
    /// it, else with both lines filled. What is too long loses its middle, so that its end tells it
    /// from others that start alike.
    static func twoLines(_ name: String, fits: (String) -> Bool) -> [String] {
        if name.isEmpty || fits(name) { return [name] }
        let all = Array(name)
        func text(_ range: Range<Int>) -> String { String(all[range]).trimmingCharacters(in: .whitespaces) }
        let anywhere = Array(1...all.count)
        let breaks = anywhere.filter { " -_".contains(all[$0 - 1]) }
        func head(_ places: [Int]) -> Int { places.last(where: { fits(text(0..<$0)) }) ?? 0 }
        for places in [breaks, anywhere] {
            let cut = head(places)
            let rest = text(cut..<all.count)
            if cut > 0, fits(rest) { return [text(0..<cut), rest] }
        }
        let cut = head(anywhere)
        for at in anywhere where at > cut && at < all.count {
            let end = "…" + text(at..<all.count)
            if fits(end) { return [text(0..<cut), end] }
        }
        return [text(0..<cut), "…"]
    }
}

/// A scroll bar drawn here: AppKit's own is not seen in a window that is not in front, or fades.
final class SeenScroller: NSScroller {
    /// With one that is not, a scroll view keeps its bars beside what they scroll.
    override class var isCompatibleWithOverlayScrollers: Bool { false }

    override func draw(_ dirtyRect: NSRect) {
        guard knobProportion < 1 else { return }
        let knob = rect(for: .knob)
        guard knob.width > 0, knob.height > 0 else { return }
        NSColor.tertiaryLabelColor.setFill()
        let bar = knob.insetBy(dx: max(0, (knob.width - 7) / 2), dy: 2)
        NSBezierPath(roundedRect: bar, xRadius: bar.width / 2, yRadius: bar.width / 2).fill()
    }
}

/// A scroll view whose bar is seen for as long as there is more than fits, whatever the system's
/// setting: a bar that shows only while scrolling says nothing of what is below.
final class BarredScrollView: NSScrollView {
    override init(frame: NSRect) {
        super.init(frame: frame)
        verticalScroller = SeenScroller()
        hasVerticalScroller = true
        autohidesScrollers = true
        scrollerStyle = .legacy
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// AppKit sets the system's style again when that changes.
    override var scrollerStyle: NSScroller.Style {
        get { super.scrollerStyle }
        set { super.scrollerStyle = .legacy }
    }
}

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
    /// Its right-click menu.
    var makeMenu: (() -> NSMenu?)?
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
        let font = NSFont.systemFont(ofSize: 12)
        let width = Self.size.width - 4
        // Two marks leave it one line.
        if item.marks.count < 2 {
            // The cell keeps 2 points at each side; one more for rounding.
            let room = width - 5
            let lines = TemplateName.twoLines(item.title) {
                ($0 as NSString).size(withAttributes: [.font: font]).width <= room
            }
            label.stringValue = lines.joined(separator: "\n")
            label.maximumNumberOfLines = 2
        } else {
            label.stringValue = item.title
            label.maximumNumberOfLines = 1
            label.lineBreakMode = .byTruncatingMiddle
        }
        markLabel.stringValue = item.marks.joined(separator: "\n")
        markLabel.maximumNumberOfLines = item.marks.count
        icon.frame = NSRect(x: 20, y: 64, width: 52, height: 52)
        addSubview(icon)
        var top: CGFloat = 56
        for text in [label, markLabel] where !text.stringValue.isEmpty {
            text.alignment = .center
            text.font = font
            text.isSelectable = false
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

    override func menu(for event: NSEvent) -> NSMenu? { makeMenu?() }

    override func accessibilityPerformPress() -> Bool {
        guard usable, !isUnderQuestion else { return false }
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
        setFrameSize(frame.size)
    }

    /// As high as the tiles need at that width, and at least as what shows it.
    override func setFrameSize(_ newSize: NSSize) {
        let height = arrange(width: newSize.width)
        super.setFrameSize(NSSize(width: newSize.width, height: max(height, superview?.bounds.height ?? 0)))
    }

    /// Places the tiles and gives the height they take.
    private func arrange(width: CGFloat) -> CGFloat {
        let step = TemplateTile.size.width + spacing
        // The bar's room is kept free of tiles without it too, so its coming moves none.
        let bar = NSScroller.scrollerWidth(for: .regular, scrollerStyle: .legacy)
        let room = enclosingScrollView.map { $0.frame.width - 2 - bar } ?? width
        let columns = max(1, Int((room - spacing) / step))
        for (index, tile) in tiles.enumerated() {
            tile.setFrameOrigin(
                NSPoint(
                    x: spacing + CGFloat(index % columns) * step,
                    y: spacing + CGFloat(index / columns) * (TemplateTile.size.height + spacing)))
        }
        let rows = CGFloat((tiles.count + columns - 1) / columns)
        return spacing + rows * (TemplateTile.size.height + spacing)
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
    var onReveal: ((String) -> Void)?
    var onExport: ((String) -> Void)?
    /// Whether a copy can be asked for now.
    var canExport: () -> Bool = { true }
    var onClosed: (() -> Void)?

    let grid = TemplateGrid()
    let scroll = BarredScrollView(frame: .zero)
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
            fitGrid()
            grid.set(
                items.enumerated().map { index, item in
                    let tile = TemplateTile(item: item, usable: usable(item))
                    tile.setAX(AX.templateTilePrefix + String(index))
                    tile.onPress = { [weak self] double in self?.pressed(item.choice, double: double) }
                    tile.makeMenu = { [weak self] in self?.menu(for: item) }
                    return tile
                })
            // A bar that came or went with them took or left room.
            fitGrid()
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
        let item = selectedItem
        switch mode {
        case .new: acceptButton?.isEnabled = ready && item?.valid == true
        case .save: acceptButton?.isEnabled = ready && !nameField.stringValue.isEmpty
        case .manage:
            defaultButton?.isEnabled = item.map { canBeDefault($0) } == true
            deleteButton?.isEnabled = ready && item?.choice.name != nil
            renameButton?.isEnabled = ready && item?.choice.name != nil
        }
    }

    private var ready: Bool { available && !busy }
    private func canBeDefault(_ item: TemplateItem) -> Bool { ready && item.valid && !item.isDefault }

    /// A tile's right-click menu: what the window can do with that template, and its file. The save
    /// sheet's tiles have none.
    private func menu(for item: TemplateItem) -> NSMenu? {
        guard mode != .save else { return nil }
        if usable(item) { select(item.choice) }
        let menu = NSMenu()
        menu.autoenablesItems = false
        func add(_ key: String, _ id: String, _ on: Bool, _ action: Selector) {
            let entry = NSMenuItem(title: loc(key), action: action, keyEquivalent: "")
            entry.identifier = NSUserInterfaceItemIdentifier(id)
            entry.target = self
            entry.representedObject = item.choice.name
            entry.isEnabled = on
            menu.addItem(entry)
        }
        let named = item.choice.name != nil
        add("launcher.templates.create", AX.templateMenuOpen, ready && item.valid, #selector(menuOpened(_:)))
        menu.addItem(.separator())
        if mode == .manage {
            add("template.setDefault", AX.templateMenuDefault, canBeDefault(item), #selector(menuDefault(_:)))
            add("template.rename", AX.templateMenuRename, ready && named, #selector(menuRename(_:)))
            add("template.delete", AX.templateMenuDelete, ready && named, #selector(menuDelete(_:)))
            menu.addItem(.separator())
        }
        add("template.reveal", AX.templateMenuReveal, named, #selector(menuReveal(_:)))
        add(
            "template.export", AX.templateMenuExport, named && item.valid && canExport(), #selector(menuExport(_:)))
        return menu
    }

    /// The template a menu item was made for.
    private func choice(of sender: NSMenuItem) -> TemplateChoice {
        (sender.representedObject as? String).map(TemplateChoice.template) ?? .blank
    }

    @objc private func menuOpened(_ sender: NSMenuItem) { onAccept?(choice(of: sender)) }
    @objc private func menuDefault(_ sender: NSMenuItem) { onSetDefault?(choice(of: sender)) }
    @objc private func menuRename(_ sender: NSMenuItem) { choice(of: sender).name.map { onRename?($0) } }
    @objc private func menuDelete(_ sender: NSMenuItem) { choice(of: sender).name.map { onDelete?($0) } }
    @objc private func menuReveal(_ sender: NSMenuItem) { choice(of: sender).name.map { onReveal?($0) } }
    @objc private func menuExport(_ sender: NSMenuItem) { choice(of: sender).name.map { onExport?($0) } }

    /// Why something was not done; nil clears it. `untilConnected`: it goes once the engine is back.
    func say(_ text: String?, untilConnected: Bool = false) {
        said = text
        self.untilConnected = untilConnected
        showMessage()
    }

    /// What was refused, else what is wrong with the listing, for as long as it is.
    private func showMessage() {
        let text = said ?? warning
        guard messageLabel.stringValue != text ?? "" || messageLabel.isHidden != (text == nil) else { return }
        messageLabel.stringValue = text ?? ""
        messageLabel.isHidden = text == nil
        // It takes its room from the tiles.
        fitGrid()
    }

    /// Lays the tiles out for what now shows them.
    private func fitGrid() {
        window?.contentView?.layoutSubtreeIfNeeded()
        grid.setFrameSize(NSSize(width: scroll.contentSize.width, height: 0))
        // The bar is told at once how much there is, in a window not drawn yet too.
        scroll.tile()
        scroll.reflectScrolledClipView(scroll.contentView)
        scroll.verticalScroller?.needsDisplay = true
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

    func windowDidResize(_ notification: Notification) { fitGrid() }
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
