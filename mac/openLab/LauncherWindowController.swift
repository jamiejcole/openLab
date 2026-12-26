// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

extension AX {
    static let launcherRecents = "launcher-recents"
    static let launcherStatus = "launcher-status"
    static let launcherEmpty = "launcher-empty"
    static let launcherRemove = "launcher-remove"
    static let launcherTabs = "launcher-tabs"
    static let launcherManage = "launcher-manage"
    static let launcherPrimary = "launcher-primary"
    static let launcherTemplates = "launcher-templates"
    static let launcherTemplatePrefix = "launcher-template-"
}

/// What the launcher says about the engine: New, Open and the recents work only once it is ready.
enum LauncherEngineState: Equatable {
    case starting
    case ready
    /// The engine did not start; the text is why.
    case failed(String)
}

/// A recent workspace as the launcher lists it.
struct LauncherRecent: Equatable {
    var url: URL
    /// The file's volume did not answer in time: it may still open once it does.
    var unreachable = false
    var name: String { url.deletingPathExtension().lastPathComponent }
}

/// Return opens the selected recent workspace, as a double-click does.
private final class RecentsTable: NSTableView {
    var onReturn: (() -> Void)?
    /// The right-click menu for the row at `row`; nil for the empty area (nothing to clear there).
    var menuForRow: ((Int) -> NSMenu?)?
    override func menu(for event: NSEvent) -> NSMenu? {
        let row = self.row(at: convert(event.locationInWindow, from: nil))
        guard row >= 0 else { return nil }
        return menuForRow?(row)
    }
    override func keyDown(with event: NSEvent) {
        if event.keyCode == 36 || event.keyCode == 76 { onReturn?() } else { super.keyDown(with: event) }
    }
}

/// One recent workspace: its name over the folder it is in.
private final class RecentCell: NSTableCellView {
    let name = NSTextField(labelWithString: "")
    let folder = NSTextField(labelWithString: "")
    let icon = NSImageView()
    private var unreachable = false

    override init(frame: NSRect) {
        super.init(frame: frame)
        name.font = .systemFont(ofSize: 13, weight: .medium)
        name.lineBreakMode = .byTruncatingTail
        folder.font = .systemFont(ofSize: 11)
        folder.lineBreakMode = .byTruncatingMiddle
        icon.imageScaling = .scaleProportionallyDown
        let texts = NSStackView(views: [name, folder])
        texts.orientation = .vertical
        texts.alignment = .leading
        texts.spacing = 1
        let row = NSStackView(views: [icon, texts])
        row.orientation = .horizontal
        row.alignment = .centerY
        row.spacing = 10
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        textField = name
        for field in [name, folder] { field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal) }
        NSLayoutConstraint.activate([
            icon.widthAnchor.constraint(equalToConstant: 20),
            icon.heightAnchor.constraint(equalToConstant: 20),
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            row.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    func configure(_ recent: LauncherRecent) {
        unreachable = recent.unreachable
        name.stringValue = recent.name
        let folderPath = (recent.url.deletingLastPathComponent().path as NSString).abbreviatingWithTildeInPath
        folder.stringValue =
            recent.unreachable ? String(format: loc("launcher.recent.unreachable"), folderPath) : folderPath
        let symbol = unreachable ? "exclamationmark.triangle" : "doc"
        icon.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        recolor()
    }

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet { recolor() }
    }

    /// A selected row draws white text (the selection's own colour); a recent on a disk that is not answering is dimmed.
    private func recolor() {
        let selected = backgroundStyle == .emphasized
        name.textColor =
            selected ? .alternateSelectedControlTextColor : (unreachable ? .secondaryLabelColor : .labelColor)
        folder.textColor = selected ? .alternateSelectedControlTextColor : .secondaryLabelColor
        icon.contentTintColor =
            selected ? .alternateSelectedControlTextColor : (unreachable ? .systemOrange : .secondaryLabelColor)
    }
}

/// A large borderless button: a symbol, a title and a line saying what it does. Its text is
/// dimmed by hand while it is disabled (an attributed title is not dimmed by AppKit).
private final class LauncherActionButton: NSButton {
    private let heading: String
    private var detail: String

    func setDetail(_ text: String) {
        guard text != detail else { return }
        detail = text
        refresh()
    }

    init(symbol: String, title: String, detail: String) {
        heading = title
        self.detail = detail
        super.init(frame: .zero)
        image = Self.slot(symbol)
        imagePosition = .imageLeft
        imageHugsTitle = true
        isBordered = false
        alignment = .left
        (cell as? NSButtonCell)?.lineBreakMode = .byTruncatingTail
        refresh()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// The symbol centred in a fixed-size slot, so every button's text starts at the same place.
    private static func slot(_ symbol: String) -> NSImage? {
        guard
            let glyph = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)?
                .withSymbolConfiguration(.init(pointSize: 22, weight: .light))
        else { return nil }
        let size = NSSize(width: 36, height: 30)
        let canvas = NSImage(size: size, flipped: false) { _ in
            let g = glyph.size
            glyph.draw(
                in: NSRect(
                    x: (size.width - g.width) / 2, y: (size.height - g.height) / 2, width: g.width, height: g.height))
            return true
        }
        canvas.isTemplate = true
        return canvas
    }

    override var isEnabled: Bool {
        didSet { refresh() }
    }

    override var intrinsicContentSize: NSSize {
        NSSize(width: NSView.noIntrinsicMetric, height: 44)
    }

    /// `colour` at half strength: dimmed but still legible in light mode. Worked out as it is drawn:
    /// `withAlphaComponent` alone fixes the colour of the appearance current when it is called, which
    /// left white text on a light window.
    private static func half(_ colour: NSColor) -> NSColor {
        NSColor(name: nil) { look in
            var dimmed = colour
            look.performAsCurrentDrawingAppearance { dimmed = colour.withAlphaComponent(0.5) }
            return dimmed
        }
    }

    private func refresh() {
        let main: NSColor = isEnabled ? .labelColor : Self.half(.labelColor)
        let sub: NSColor = isEnabled ? .secondaryLabelColor : Self.half(.secondaryLabelColor)
        let text = NSMutableAttributedString(
            string: heading + "\n", attributes: [.font: NSFont.systemFont(ofSize: 15), .foregroundColor: main])
        text.append(
            NSAttributedString(
                string: detail, attributes: [.font: NSFont.systemFont(ofSize: 11), .foregroundColor: sub]))
        // The detail is cut in its middle: a template's name is told from others by its end.
        let headingLength = (heading + "\n" as NSString).length
        for (range, cut) in [
            (NSRange(location: 0, length: headingLength), NSLineBreakMode.byTruncatingTail),
            (NSRange(location: headingLength, length: text.length - headingLength), NSLineBreakMode.byTruncatingMiddle),
        ] {
            let style = NSMutableParagraphStyle()
            style.alignment = .left
            style.lineBreakMode = cut
            text.addAttribute(.paragraphStyle, value: style, range: range)
        }
        attributedTitle = text
        contentTintColor = isEnabled ? .secondaryLabelColor : Self.half(.secondaryLabelColor)
    }
}

/// Shown when no workspace is open, and from the Window menu: New, Open and the recent workspaces,
/// and whether the engine is ready for them.
@MainActor
final class LauncherWindowController: NSWindowController, NSTableViewDataSource, NSTableViewDelegate {
    var onNew: (() -> Void)?
    var onOpen: (() -> Void)?
    /// Connect to a show on another computer (NET-06).
    var onConnect: (() -> Void)?
    var onOpenRecent: ((URL) -> Void)?
    /// The notice's Clear Recent Show button: forget this recent workspace.
    var onForgetRecent: ((URL) -> Void)?
    var onNewFromTemplate: ((TemplateChoice) -> Void)?
    var onManageTemplates: (() -> Void)?
    /// Whether a window over this one, which takes no keys, has used a Return pressed on a list.
    var returnTaken: (() -> Bool)?
    /// The Templates tab was chosen: the app reads the list again.
    var onShowTemplates: (() -> Void)?

    let tabs = NSSegmentedControl(
        labels: [loc("launcher.recent"), loc("launcher.templates")], trackingMode: .selectOne, target: nil,
        action: nil)
    let manageButton = NSButton(title: loc("launcher.templates.manage"), target: nil, action: nil)
    /// Opens the selected recent workspace, or makes one from the selected template.
    let primaryButton = NSButton(title: "", target: nil, action: nil)
    private let templatesTable = RecentsTable()
    private let templatesScroll = BarredScrollView(frame: .zero)
    private var listing = TemplateListing()
    private(set) var templates: [TemplateItem] = TemplateItem.all(TemplateListing())
    /// The template the operator picked; the default is selected until then, and again once
    /// another is the default.
    private var pickedTemplate: TemplateChoice?
    /// A row is being selected by the launcher itself.
    private var selecting = false
    private var showingTemplates: Bool { tabs.selectedSegment == 1 }

    private let table = RecentsTable()
    private let scroll = NSScrollView()
    private var nameLabel: NSTextField?
    /// Where the list starts: below the app name's line, level with the bottom of the icon.
    private static let listTop: CGFloat = 76
    private let emptyView = NSStackView()
    private let newButton = LauncherActionButton(
        symbol: "doc.badge.plus", title: loc("launcher.new"), detail: loc("launcher.new.detail.unknown"))
    private let openButton = LauncherActionButton(
        symbol: "folder", title: loc("launcher.open"), detail: loc("launcher.open.detail"))
    private let connectButton = LauncherActionButton(
        symbol: "network", title: loc("launcher.connect"), detail: loc("launcher.connect.detail"))
    private(set) var recents: [LauncherRecent] = []

    // Engine status (left column).
    private let statusBox = NSStackView()
    private let statusTitle = NSTextField(labelWithString: "")
    private let statusDetail = NSTextField(wrappingLabelWithString: "")
    private let spinner = NSProgressIndicator()
    private let statusIcon = NSImageView()

    // Notice (right column, under the list).
    private let noticeBox = NSStackView()
    private let removeButton = NSButton(title: loc("launcher.recent.clearOne"), target: nil, action: nil)
    private var missingURL: URL?
    /// `reload` has drawn a list at least once.
    private var listed = false
    /// Why something did not open (shown under the recents; empty: hidden).
    let noticeLabel = NSTextField(wrappingLabelWithString: "")

    /// At the window's foot, below it while hidden.
    let updateStrip = UpdateStrip()
    private var updateStripBottom: NSLayoutConstraint?

    private(set) var engineState = LauncherEngineState.ready

    static let defaultSize = NSSize(width: 640, height: 400)
    static let leastSize = NSSize(width: 560, height: 380)

    init() {
        let window = PanicKeyWindow(
            contentRect: NSRect(origin: .zero, size: Self.defaultSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
        window.title = loc("launcher.title")
        window.identifier = NSUserInterfaceItemIdentifier(AX.launcherWindow)
        window.isReleasedWhenClosed = false
        window.contentMinSize = Self.leastSize
        super.init(window: window)

        newButton.target = self
        newButton.action = #selector(newClicked)
        newButton.setAX(AX.launcherNew)
        openButton.target = self
        openButton.action = #selector(openClicked)
        openButton.setAX(AX.launcherOpen)
        connectButton.target = self
        connectButton.action = #selector(connectClicked)
        connectButton.setAX("launcher-connect")

        let left = leftColumn()
        let line = separator()
        let right = rightColumn()
        let content = NSView()
        content.addSubview(updateStrip)
        for v in [left, line, right] {
            v.translatesAutoresizingMaskIntoConstraints = false
            content.addSubview(v)
            v.topAnchor.constraint(equalTo: content.topAnchor).isActive = true
            v.bottomAnchor.constraint(equalTo: updateStrip.topAnchor).isActive = true
        }
        updateStrip.translatesAutoresizingMaskIntoConstraints = false
        let stripBottom = updateStrip.bottomAnchor.constraint(
            equalTo: content.bottomAnchor, constant: UpdateStrip.height)
        updateStripBottom = stripBottom
        NSLayoutConstraint.activate([
            left.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            line.leadingAnchor.constraint(equalTo: left.trailingAnchor),
            line.widthAnchor.constraint(equalToConstant: 1),
            right.leadingAnchor.constraint(equalTo: line.trailingAnchor),
            right.trailingAnchor.constraint(equalTo: content.trailingAnchor),
            updateStrip.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            updateStrip.trailingAnchor.constraint(equalTo: content.trailingAnchor),
            stripBottom,
        ])
        window.contentView = content
        // The list's tabs sit on the app name's line.
        if let name = nameLabel {
            tabs.centerYAnchor.constraint(equalTo: name.centerYAnchor).isActive = true
        }
        window.initialFirstResponder = table
        window.center()
        reload(recents: [])
        apply(state: .ready)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// The line that a newer openLab is out, or none. The list gives it its room; nothing else moves.
    func show(update version: AppVersion?) {
        updateStrip.show(version)
        let strip = updateStrip.isHidden ? 0 : UpdateStrip.height
        updateStripBottom?.constant = UpdateStrip.height - strip
        window?.contentMinSize = NSSize(width: Self.leastSize.width, height: Self.leastSize.height + strip)
    }

    // MARK: Layout

    private func separator() -> NSView {
        let line = NSBox()
        line.boxType = .custom
        line.borderWidth = 0
        line.fillColor = .separatorColor
        line.translatesAutoresizingMaskIntoConstraints = false
        return line
    }

    private func leftColumn() -> NSView {
        let icon = NSImageView(image: NSApp?.applicationIconImage ?? NSImage())
        icon.imageScaling = .scaleProportionallyUpOrDown
        let name = NSTextField(labelWithString: loc("launcher.title"))
        name.font = .systemFont(ofSize: 24, weight: .semibold)
        nameLabel = name
        let version = NSTextField(labelWithString: String(format: loc("launcher.version"), Self.version))
        version.font = .systemFont(ofSize: 11)
        version.textColor = .secondaryLabelColor
        version.setAX(AX.launcherVersion)
        let names = NSStackView(views: [name, version])
        names.orientation = .vertical
        names.alignment = .leading
        names.spacing = 2
        let header = NSStackView(views: [icon, names])
        header.orientation = .horizontal
        header.alignment = .centerY
        header.spacing = 12
        NSLayoutConstraint.activate([
            icon.widthAnchor.constraint(equalToConstant: 56),
            icon.heightAnchor.constraint(equalToConstant: 56),
        ])

        let actions = NSStackView(views: [newButton, openButton, connectButton])
        actions.orientation = .vertical
        actions.alignment = .leading
        actions.spacing = 10
        for b in [newButton, openButton, connectButton] {
            b.widthAnchor.constraint(equalTo: actions.widthAnchor).isActive = true
        }

        statusTitle.font = .systemFont(ofSize: 12, weight: .semibold)
        statusDetail.font = .systemFont(ofSize: 11)
        statusDetail.textColor = .secondaryLabelColor
        statusDetail.preferredMaxLayoutWidth = 190
        statusBox.setAX(AX.launcherStatus)
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.isIndeterminate = true
        spinner.isDisplayedWhenStopped = false
        statusIcon.image = NSImage(systemSymbolName: "exclamationmark.triangle.fill", accessibilityDescription: nil)
        statusIcon.contentTintColor = .systemOrange
        let marker = NSView()
        marker.translatesAutoresizingMaskIntoConstraints = false
        for v in [spinner, statusIcon] {
            v.translatesAutoresizingMaskIntoConstraints = false
            marker.addSubview(v)
            NSLayoutConstraint.activate([
                v.centerXAnchor.constraint(equalTo: marker.centerXAnchor),
                v.centerYAnchor.constraint(equalTo: marker.centerYAnchor),
            ])
        }
        NSLayoutConstraint.activate([
            marker.widthAnchor.constraint(equalToConstant: 16),
            marker.heightAnchor.constraint(equalToConstant: 16),
        ])
        let statusTexts = NSStackView(views: [statusTitle, statusDetail])
        statusTexts.orientation = .vertical
        statusTexts.alignment = .leading
        statusTexts.spacing = 2
        statusBox.setViews([marker, statusTexts], in: .leading)
        statusBox.orientation = .horizontal
        statusBox.alignment = .top
        statusBox.spacing = 8

        let column = NSView()
        for v in [header, actions, statusBox] {
            v.translatesAutoresizingMaskIntoConstraints = false
            column.addSubview(v)
        }
        NSLayoutConstraint.activate([
            column.widthAnchor.constraint(equalToConstant: 260),
            header.topAnchor.constraint(equalTo: column.topAnchor, constant: 28),
            header.leadingAnchor.constraint(equalTo: column.leadingAnchor, constant: 24),
            header.trailingAnchor.constraint(lessThanOrEqualTo: column.trailingAnchor, constant: -20),
            actions.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 28),
            actions.leadingAnchor.constraint(equalTo: column.leadingAnchor, constant: 24),
            actions.trailingAnchor.constraint(equalTo: column.trailingAnchor, constant: -20),
            statusBox.leadingAnchor.constraint(equalTo: column.leadingAnchor, constant: 24),
            statusBox.trailingAnchor.constraint(equalTo: column.trailingAnchor, constant: -20),
            statusBox.bottomAnchor.constraint(equalTo: column.bottomAnchor, constant: -20),
            statusBox.topAnchor.constraint(greaterThanOrEqualTo: actions.bottomAnchor, constant: 16),
            statusDetail.widthAnchor.constraint(lessThanOrEqualToConstant: 190),
        ])
        return column
    }

    private func rightColumn() -> NSView {
        tabs.selectedSegment = 0
        tabs.controlSize = .small
        tabs.font = .systemFont(ofSize: 11)
        tabs.target = self
        tabs.action = #selector(tabChanged)
        tabs.setAX(AX.launcherTabs)
        manageButton.controlSize = .small
        manageButton.bezelStyle = .rounded
        manageButton.font = .systemFont(ofSize: 11)
        manageButton.target = self
        manageButton.action = #selector(manageClicked)
        manageButton.setAX(AX.launcherManage)
        primaryButton.bezelStyle = .rounded
        primaryButton.target = self
        primaryButton.action = #selector(primaryClicked)
        primaryButton.setAX(AX.launcherPrimary)

        let named = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("template"))
        templatesTable.addTableColumn(named)
        templatesTable.headerView = nil
        templatesTable.style = .fullWidth
        templatesTable.rowHeight = 30
        templatesTable.intercellSpacing = NSSize(width: 0, height: 0)
        templatesTable.backgroundColor = .clear
        templatesTable.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        templatesTable.dataSource = self
        templatesTable.delegate = self
        templatesTable.target = self
        templatesTable.doubleAction = #selector(templateActivated)
        templatesTable.onReturn = { [weak self] in
            if self?.returnTaken?() != true { self?.openSelectedTemplate() }
        }
        templatesTable.setAX(AX.launcherTemplates)
        templatesScroll.documentView = templatesTable
        templatesScroll.drawsBackground = false

        let only = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("recent"))
        table.addTableColumn(only)
        table.headerView = nil
        // Rows run the list's whole width, as the reference's list does: the default (inset) style
        // pads the rows by about ten points, which put the last row's lower edge past the list's
        // height, so it was cut off.
        table.style = .fullWidth
        table.rowHeight = 44
        table.intercellSpacing = NSSize(width: 0, height: 0)
        table.allowsEmptySelection = true
        table.backgroundColor = .clear
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        table.dataSource = self
        table.delegate = self
        table.target = self
        table.doubleAction = #selector(rowActivated)
        table.onReturn = { [weak self] in
            if self?.returnTaken?() != true { self?.openSelected() }
        }
        table.menuForRow = { [weak self] row in self?.menu(forRow: row) }
        table.setAX(AX.launcherRecents)
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.drawsBackground = false
        scroll.autohidesScrollers = true

        let emptyTitle = NSTextField(labelWithString: loc("launcher.recent.none"))
        emptyTitle.font = .systemFont(ofSize: 13, weight: .medium)
        emptyTitle.textColor = .secondaryLabelColor
        let emptyHint = NSTextField(wrappingLabelWithString: loc("launcher.recent.none.detail"))
        emptyHint.font = .systemFont(ofSize: 11)
        emptyHint.textColor = .tertiaryLabelColor
        emptyHint.alignment = .center
        emptyHint.preferredMaxLayoutWidth = 240
        emptyView.setViews([emptyTitle, emptyHint], in: .center)
        emptyView.orientation = .vertical
        emptyView.alignment = .centerX
        emptyView.spacing = 4
        emptyView.setAX(AX.launcherEmpty)

        noticeLabel.font = .systemFont(ofSize: 12)
        noticeLabel.setAX(AX.launcherNotice)
        noticeLabel.isHidden = true
        let warn = NSImageView(
            image: NSImage(systemSymbolName: "exclamationmark.triangle.fill", accessibilityDescription: nil)
                ?? NSImage())
        warn.contentTintColor = .systemOrange
        warn.setContentHuggingPriority(.required, for: .horizontal)
        removeButton.target = self
        removeButton.action = #selector(removeClicked)
        removeButton.bezelStyle = .rounded
        removeButton.controlSize = .small
        removeButton.setAX(AX.launcherRemove)
        removeButton.isHidden = true
        removeButton.setContentHuggingPriority(.required, for: .horizontal)
        // The text beside its mark, the button under the text: a narrow window wraps the text and
        // still shows both whole.
        let message = NSStackView(views: [warn, noticeLabel])
        message.orientation = .horizontal
        message.alignment = .top
        message.spacing = 8
        noticeBox.setViews([message, removeButton], in: .leading)
        noticeBox.orientation = .vertical
        noticeBox.alignment = .leading
        noticeBox.spacing = 8
        noticeBox.edgeInsets = NSEdgeInsets(top: 12, left: 12, bottom: 12, right: 12)
        noticeBox.isHidden = true
        noticeLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        // The list fills the column above the notice, which sits directly under it: near the row it
        // is about. Its height never depends on the rows, so the window keeps its size and a long
        // list scrolls.
        let column = NSView()
        let background = NSBox()
        background.boxType = .custom
        background.borderWidth = 0
        background.fillColor = .controlBackgroundColor
        for v in [background, tabs, manageButton, scroll, templatesScroll, emptyView, noticeBox, primaryButton] {
            v.translatesAutoresizingMaskIntoConstraints = false
            column.addSubview(v)
        }
        NSLayoutConstraint.activate([
            column.widthAnchor.constraint(greaterThanOrEqualToConstant: 280),
            background.topAnchor.constraint(equalTo: column.topAnchor),
            background.bottomAnchor.constraint(equalTo: column.bottomAnchor),
            background.leadingAnchor.constraint(equalTo: column.leadingAnchor),
            background.trailingAnchor.constraint(equalTo: column.trailingAnchor),
            tabs.leadingAnchor.constraint(equalTo: column.leadingAnchor, constant: 8),
            manageButton.trailingAnchor.constraint(equalTo: column.trailingAnchor, constant: -8),
            manageButton.centerYAnchor.constraint(equalTo: tabs.centerYAnchor),
            manageButton.leadingAnchor.constraint(greaterThanOrEqualTo: tabs.trailingAnchor, constant: 4),
            templatesScroll.topAnchor.constraint(equalTo: scroll.topAnchor),
            templatesScroll.bottomAnchor.constraint(equalTo: scroll.bottomAnchor),
            templatesScroll.leadingAnchor.constraint(equalTo: scroll.leadingAnchor),
            templatesScroll.trailingAnchor.constraint(equalTo: scroll.trailingAnchor),
            primaryButton.trailingAnchor.constraint(equalTo: column.trailingAnchor, constant: -12),
            primaryButton.bottomAnchor.constraint(equalTo: column.bottomAnchor, constant: -12),
            scroll.topAnchor.constraint(equalTo: column.topAnchor, constant: Self.listTop),
            scroll.leadingAnchor.constraint(equalTo: column.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: column.trailingAnchor),
            noticeBox.topAnchor.constraint(equalTo: scroll.bottomAnchor),
            noticeBox.leadingAnchor.constraint(equalTo: column.leadingAnchor),
            noticeBox.trailingAnchor.constraint(equalTo: column.trailingAnchor),
            noticeBox.bottomAnchor.constraint(equalTo: primaryButton.topAnchor, constant: -8),
            emptyView.centerXAnchor.constraint(equalTo: column.centerXAnchor),
            emptyView.centerYAnchor.constraint(equalTo: column.centerYAnchor, constant: Self.listTop / 2),
            emptyView.leadingAnchor.constraint(greaterThanOrEqualTo: column.leadingAnchor, constant: 16),
            emptyView.trailingAnchor.constraint(lessThanOrEqualTo: column.trailingAnchor, constant: -16),
        ])
        return column
    }

    // MARK: State

    /// What the launcher says and allows while the engine starts, is ready or did not start.
    func apply(state: LauncherEngineState) {
        engineState = state
        let ready = state == .ready
        for b in [newButton, openButton, connectButton] { b.isEnabled = ready }
        table.isEnabled = ready
        // The window may have become key while the list was disabled and so could not take the keys:
        // once it is enabled it takes them, unless a button or other control already has them.
        if ready, let window, window.firstResponder === window || window.firstResponder == nil {
            window.makeFirstResponder(table)
        }
        table.selectionHighlightStyle = ready ? .regular : .none
        scroll.alphaValue = ready ? 1 : 0.5
        statusBox.isHidden = ready
        templatesTable.isEnabled = ready
        templatesTable.selectionHighlightStyle = ready ? .regular : .none
        templatesScroll.alphaValue = ready ? 1 : 0.5
        manageButton.isEnabled = ready
        refreshPrimary()
        switch state {
        case .ready: spinner.stopAnimation(nil)
        case .starting:
            statusTitle.stringValue = loc("launcher.starting")
            statusDetail.stringValue = loc("launcher.starting.detail")
            statusIcon.isHidden = true
            spinner.startAnimation(nil)
        case .failed(let reason):
            statusTitle.stringValue = loc("launcher.failed")
            statusDetail.stringValue = reason
            statusIcon.isHidden = false
            spinner.stopAnimation(nil)
        }
        statusDetail.isHidden = statusDetail.stringValue.isEmpty
    }

    /// A line under the list; `nil` hides it. `removing`: the recent workspace the Clear Recent Show
    /// button forgets.
    func showNotice(_ text: String?, removing url: URL? = nil) {
        noticeLabel.stringValue = text ?? ""
        noticeLabel.isHidden = text == nil
        noticeBox.isHidden = text == nil
        missingURL = text == nil ? nil : url
        removeButton.isHidden = missingURL == nil
    }

    /// The recent workspace's disk is not answering: say so and offer to forget it.
    func showUnreachable(_ url: URL) {
        let name = url.deletingPathExtension().lastPathComponent
        showNotice(String(format: loc("launcher.unreachable"), name), removing: url)
    }

    /// Hides an unreachable-disk notice (one that offers Clear Recent Show); any other notice stays.
    func clearMissingNotice() {
        if missingURL != nil { showNotice(nil) }
    }

    func reload(recents urls: [URL], unreachable: Set<URL> = []) {
        let next = urls.prefix(10).map { LauncherRecent(url: $0, unreachable: unreachable.contains($0)) }
        // A late answer that changes nothing leaves the list, its selection and its notice alone.
        if listed, next == recents { return }
        listed = true
        // An unreachable-disk notice is about the list as it was.
        clearMissingNotice()
        recents = next
        table.reloadData()
        if !recents.isEmpty, table.selectedRow < 0 { table.selectRowIndexes([0], byExtendingSelection: false) }
        showTab()
    }

    /// The templates tab's rows, and what New Workspace says it starts from.
    func reload(templates new: TemplateListing) {
        if listing.known, listing.defaultName != new.defaultName { pickedTemplate = nil }
        listing = new
        let next = TemplateItem.all(new)
        // A default that is gone or damaged is not copied: New opens a blank workspace then.
        let usable = next.first { $0.isDefault && $0.valid }
        let copied = usable?.choice.name.map { String(format: loc("launcher.new.detail.template"), $0) }
        newButton.setDetail(copied ?? loc(new.known ? "launcher.new.detail" : "launcher.new.detail.unknown"))
        newButton.toolTip = copied
        if next != templates {
            templates = next
            selecting = true
            templatesTable.reloadData()
            selecting = false
        }
        selectTemplate()
        showTab()
    }

    /// Selects the template picked, else the default one; before the engine has listed them, none.
    private func selectTemplate() {
        let row =
            templates.firstIndex { $0.choice == pickedTemplate } ?? templates.firstIndex(where: \.isDefault)
            ?? (listing.known ? 0 : -1)
        guard row != templatesTable.selectedRow else { return }
        selecting = true
        defer { selecting = false }
        if row < 0 { return templatesTable.deselectAll(nil) }
        templatesTable.selectRowIndexes([row], byExtendingSelection: false)
        templatesTable.scrollRowToVisible(row)
    }

    private var selectedTemplate: TemplateItem? {
        templates.indices.contains(templatesTable.selectedRow) ? templates[templatesTable.selectedRow] : nil
    }

    /// Which list, Manage and bottom button the chosen tab shows.
    private func showTab() {
        let lists = showingTemplates
        scroll.isHidden = lists || recents.isEmpty
        emptyView.isHidden = lists || !recents.isEmpty
        templatesScroll.isHidden = !lists
        manageButton.isHidden = !lists
        primaryButton.title = loc(lists ? "launcher.templates.create" : "launcher.recent.open")
        refreshPrimary()
    }

    private func refreshPrimary() {
        let ready = engineState == .ready
        primaryButton.isEnabled =
            ready && (showingTemplates ? selectedTemplate?.valid == true : recents.indices.contains(table.selectedRow))
    }

    /// Chooses a tab as a click on it does.
    func show(tab: Int) {
        tabs.selectedSegment = tab
        tabChanged()
    }

    func openSelectedTemplate() {
        guard engineState == .ready, let template = selectedTemplate, template.valid else { return }
        onNewFromTemplate?(template.choice)
    }

    @objc private func tabChanged() {
        showTab()
        if showingTemplates {
            if templatesTable.selectedRow < 0 { selectTemplate() }
            window?.makeFirstResponder(templatesTable)
            onShowTemplates?()
        } else {
            window?.makeFirstResponder(table)
        }
        refreshPrimary()
    }

    @objc private func manageClicked() { onManageTemplates?() }
    @objc private func primaryClicked() {
        if showingTemplates { openSelectedTemplate() } else { openSelected() }
    }
    @objc private func templateActivated() {
        guard templatesTable.clickedRow >= 0 else { return }
        templatesTable.selectRowIndexes([templatesTable.clickedRow], byExtendingSelection: false)
        openSelectedTemplate()
    }

    /// The app's version as the bundle says it (`dev` for a bundle that says none, as a test's).
    static var version: String { AboutWindowController.version }

    // MARK: Actions

    /// Opens the selected recent workspace (double-click, or Return).
    func openSelected() {
        guard engineState == .ready, recents.indices.contains(table.selectedRow) else { return }
        onOpenRecent?(recents[table.selectedRow].url)
    }

    /// Selects row `row` as a click would.
    func select(row: Int) {
        guard recents.indices.contains(row) else { return }
        table.selectRowIndexes([row], byExtendingSelection: false)
    }

    var selectedRow: Int { table.selectedRow }

    @objc private func newClicked() { onNew?() }
    @objc private func openClicked() { onOpen?() }
    @objc private func connectClicked() { onConnect?() }
    @objc private func rowActivated() {
        guard table.clickedRow >= 0 else { return }
        select(row: table.clickedRow)
        openSelected()
    }
    @objc private func removeClicked() {
        guard let url = missingURL else { return }
        onForgetRecent?(url)
        showNotice(nil)
    }

    var recentsTable: NSTableView { table }

    /// The row's right-click menu: Clear Recent Show forgets only that workspace.
    private func menu(forRow row: Int) -> NSMenu? {
        guard recents.indices.contains(row) else { return nil }
        let menu = NSMenu()
        let item = NSMenuItem(
            title: loc("launcher.recent.clearOne"), action: #selector(clearOneClicked(_:)), keyEquivalent: "")
        item.target = self
        item.representedObject = recents[row].url
        menu.addItem(item)
        return menu
    }

    @objc private func clearOneClicked(_ sender: NSMenuItem) {
        guard let url = sender.representedObject as? URL else { return }
        onForgetRecent?(url)
    }

    // MARK: Table

    func numberOfRows(in tableView: NSTableView) -> Int {
        tableView === templatesTable ? templates.count : recents.count
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        if notification.object as? NSTableView === templatesTable, !selecting {
            pickedTemplate = selectedTemplate?.choice
        }
        refreshPrimary()
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        if tableView === templatesTable { return templateCell(row) }
        guard recents.indices.contains(row) else { return nil }
        let cell =
            (tableView.makeView(withIdentifier: NSUserInterfaceItemIdentifier("recentCell"), owner: nil) as? RecentCell)
            ?? RecentCell()
        cell.identifier = NSUserInterfaceItemIdentifier("recentCell")
        cell.configure(recents[row])
        cell.toolTip = recents[row].url.path
        return cell
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        let rowView = NSTableRowView()
        rowView.setAX(
            (tableView === templatesTable ? AX.launcherTemplatePrefix : AX.launcherRecentPrefix) + String(row))
        return rowView
    }

    private func templateCell(_ row: Int) -> NSView? {
        guard templates.indices.contains(row) else { return nil }
        let template = templates[row]
        // The name gives way to the mark beside it, which is always whole; its end tells it from
        // others that start alike.
        let name = NSTextField(labelWithString: template.title)
        name.lineBreakMode = .byTruncatingMiddle
        name.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let mark = NSTextField(labelWithString: template.marks.joined(separator: " "))
        mark.setContentCompressionResistancePriority(.required, for: .horizontal)
        let cell = NSTableCellView()
        for text in [name, mark] {
            text.textColor = template.valid ? .labelColor : .secondaryLabelColor
            text.translatesAutoresizingMaskIntoConstraints = false
            cell.addSubview(text)
            text.centerYAnchor.constraint(equalTo: cell.centerYAnchor).isActive = true
        }
        cell.textField = name
        cell.toolTip = template.marked
        NSLayoutConstraint.activate([
            name.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 12),
            mark.leadingAnchor.constraint(equalTo: name.trailingAnchor, constant: template.marks.isEmpty ? 0 : 2),
            mark.trailingAnchor.constraint(lessThanOrEqualTo: cell.trailingAnchor, constant: -12),
        ])
        return cell
    }
}
