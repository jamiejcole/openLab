// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// A button that remembers which cue its row shows (rows are reused and move, so no row index).
final class ActiveCueButton: NSButton {
    var cue: ModelID?
    /// The cue the button showed when it was pressed: the row's cell may be reused for another cue
    /// while the button is held, and letting go acts on the cue that was pressed.
    private var pressedCue: ModelID?
    /// The cue an action of this button is for.
    var actionCue: ModelID? { pressedCue ?? cue }

    override func mouseDown(with event: NSEvent) {
        pressedCue = cue
        defer { pressedCue = nil }
        super.mouseDown(with: event)
    }
}

/// The thin bar across the foot of an Active Cues row: filled from the left to `doubleValue` (0 to 1), green
/// while the cue plays and yellow while it is paused (`fill`), as QLab colours its progress. It draws the value
/// it is given at once; a system progress indicator eases toward it, so it lags a cue whose pass starts again.
final class ActiveCueBar: NSView {
    static let height: CGFloat = 4

    var doubleValue: Double = 0 {
        didSet { if doubleValue != oldValue { needsDisplay = true } }
    }
    var fill: NSColor = .systemGreen {
        didSet { if fill != oldValue { needsDisplay = true } }
    }

    override var intrinsicContentSize: NSSize { NSSize(width: NSView.noIntrinsicMetric, height: Self.height) }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        let radius = bounds.height / 2
        let track = NSBezierPath(roundedRect: bounds, xRadius: radius, yRadius: radius)
        NSColor.quaternaryLabelColor.setFill()
        track.fill()
        let width = bounds.width * CGFloat(min(1, max(0, doubleValue)))
        guard width >= 1 else { return }
        track.addClip()
        fill.setFill()
        NSBezierPath(rect: NSRect(x: bounds.minX, y: bounds.minY, width: width, height: bounds.height)).fill()
    }
}

/// An Active Cues row's line of words and times. Where the word and both times do not fit (a long word, a
/// narrow sidebar), it reads `brief`, never a time cut short: the word and the time left, or, while the row
/// is held, both times.
final class ActiveCueTimes: NSTextField {
    private var whole = ""
    private var brief: String?

    func show(_ whole: String, brief: String?) {
        (self.whole, self.brief) = (whole, brief)
        fit()
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        fit()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        fit()
    }

    private func fit() {
        var text = whole
        // Only a field on screen has a width to judge by.
        if let brief, window != nil, bounds.width > 0, let font {
            // The field keeps 2 pt each side of its words.
            let need = (whole as NSString).size(withAttributes: [.font: font]).width + 4
            if need > bounds.width { text = brief }
        }
        if stringValue != text { stringValue = text }
    }
}

/// One Active Cues row, as QLab lays it out: pause/resume on the left, number and name with the
/// times below, panic on the right, a progress bar across the bottom, a colour stripe on the edge.
/// The row's whole width is the whole of what it counts: the bar fills it, and a press off the buttons
/// takes hold of the cue there (`SidebarViewController.scrubPress`).
final class ActiveCueCell: NSTableCellView {
    let pauseButton = ActiveCueButton()
    let panicButton = ActiveCueButton()
    let title = NSTextField(labelWithString: "")
    let times = ActiveCueTimes(labelWithString: "")
    let bar = ActiveCueBar()
    let stripe = NSView()
    let line = ActiveCueScrubLine()
    /// The cue the row shows now.
    var cue: ModelID?
    weak var scrubber: SidebarViewController?
    /// Where the line stands along the row, 0 to 1; nil: no line.
    var lineFraction: Double? {
        didSet {
            line.isHidden = lineFraction == nil
            if lineFraction != oldValue { needsLayout = true }
        }
    }

    init() {
        super.init(frame: .zero)
        identifier = NSUserInterfaceItemIdentifier("active-cue")
        for b in [pauseButton, panicButton] {
            b.bezelStyle = .texturedRounded
            b.imageScaling = .scaleProportionallyDown
            b.setContentHuggingPriority(.required, for: .horizontal)
        }
        panicButton.image = Icon.activeCuePanic.image(loc("activeCue.panic"))
        panicButton.toolTip = loc("activeCue.panic")
        panicButton.setAccessibilityLabel(loc("activeCue.panic"))
        panicButton.setAccessibilityIdentifier(AX.activeCuePanic)
        pauseButton.setAccessibilityIdentifier(AX.activeCuePause)
        title.lineBreakMode = .byTruncatingTail
        title.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        times.font = .monospacedDigitSystemFont(ofSize: 11, weight: .regular)
        times.textColor = .secondaryLabelColor
        times.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        times.setAccessibilityIdentifier(AX.activeCueTimes)
        bar.setAccessibilityElement(false)
        bar.translatesAutoresizingMaskIntoConstraints = false
        line.isHidden = true
        line.setAccessibilityElement(false)
        line.setAccessibilityIdentifier(AX.activeCueScrub)
        stripe.wantsLayer = true
        stripe.translatesAutoresizingMaskIntoConstraints = false

        let text = NSStackView(views: [title, times])
        text.orientation = .vertical
        text.alignment = .leading
        text.spacing = 1
        for v in [title, times] { v.widthAnchor.constraint(equalTo: text.widthAnchor).isActive = true }
        let row = NSStackView(views: [pauseButton, text, panicButton])
        // The name and times take the row's width between the two buttons.
        text.setHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        row.spacing = 6
        // Filled: the name and times column takes all the room between the buttons. With the default
        // gravity areas it was only as wide as its widest text, so a lone time cut the name short and
        // the panic button sat beside the text instead of at the row's edge.
        row.distribution = .fill
        row.translatesAutoresizingMaskIntoConstraints = false
        // The line stands over the bar and the edge's stripe, under the words and buttons.
        addSubview(bar)
        addSubview(stripe)
        addSubview(line)
        addSubview(row)
        NSLayoutConstraint.activate([
            bar.leadingAnchor.constraint(equalTo: leadingAnchor),
            bar.trailingAnchor.constraint(equalTo: trailingAnchor),
            bar.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -4),
            bar.heightAnchor.constraint(equalToConstant: ActiveCueBar.height),
            stripe.leadingAnchor.constraint(equalTo: leadingAnchor),
            stripe.topAnchor.constraint(equalTo: topAnchor),
            stripe.bottomAnchor.constraint(equalTo: bottomAnchor),
            stripe.widthAnchor.constraint(equalToConstant: 4),
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -4),
            row.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func layout() {
        super.layout()
        let width = ActiveCueScrubLine.width
        // Whole at both ends.
        let at = CGFloat(lineFraction ?? 0) * bounds.width - width / 2
        line.frame = NSRect(
            x: min(max(0, at), max(0, bounds.width - width)), y: 0, width: width, height: bounds.height)
    }

    /// Anywhere on the row but on its buttons is the row's.
    override func hitTest(_ point: NSPoint) -> NSView? {
        guard let hit = super.hitTest(point) else { return nil }
        return hit is ActiveCueButton ? hit : self
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        for area in trackingAreas { removeTrackingArea(area) }
        addTrackingArea(
            NSTrackingArea(
                rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeAlways, .inVisibleRect],
                owner: self))
    }

    override func mouseEntered(with event: NSEvent) { scrubber?.scrubHover(self, inside: true) }
    override func mouseMoved(with event: NSEvent) { scrubber?.scrubMoved(self) }
    override func mouseExited(with event: NSEvent) { scrubber?.scrubHover(self, inside: false) }

    override func mouseDown(with event: NSEvent) {
        // A Control-click asks for a menu; it moves nothing.
        guard !event.modifierFlags.contains(.control) else { return }
        // A disabled button passes its press up to the row; it takes no hold either.
        let at = convert(event.locationInWindow, from: nil)
        guard ![pauseButton, panicButton].contains(where: { $0.convert($0.bounds, to: self).contains(at) })
        else { return }
        scrubber?.scrubPress(self, with: event)
    }
}

/// One Cue Lists row: a list's name with a triangle that opens it, or under an open list one of its
/// cues (number, then name), set in by its depth. A status column at the row's left edge holds a cue's
/// state mark, the one the cue list draws (`showState`), so every row's mark lines up whatever its depth.
/// Text is cut short when the sidebar is narrow.
final class CueListNameCell: NSTableCellView {
    /// The mark's side, as the cue list draws it; the status column is the mark and a margin each side.
    static let markWidth: CGFloat = 16
    static let statusWidth: CGFloat = markWidth + 8

    let name = NSTextField(labelWithString: "")
    let disclosure = NSButton()
    /// The cue's state mark; hidden for a list row and an idle cue.
    let stateMark = NSImageView()
    /// The shown mark's picture and colour, kept so a highlighted row can draw it in its text colour.
    private var tint: (image: NSImage, colour: NSColor, label: String)?
    private var leading: NSLayoutConstraint?
    /// How far a cue row is set in: past the triangle, then by its depth in groups.
    var indent: CGFloat = 0 { didSet { leading?.constant = Self.statusWidth + indent } }

    init() {
        super.init(frame: .zero)
        identifier = NSUserInterfaceItemIdentifier("cue-list-name")
        name.lineBreakMode = .byTruncatingTail
        name.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        name.translatesAutoresizingMaskIntoConstraints = false
        disclosure.bezelStyle = .disclosure
        disclosure.setButtonType(.pushOnPushOff)
        disclosure.title = ""
        disclosure.translatesAutoresizingMaskIntoConstraints = false
        disclosure.setAccessibilityIdentifier("cue-list-disclosure")
        stateMark.imageScaling = .scaleProportionallyDown
        stateMark.isHidden = true
        stateMark.translatesAutoresizingMaskIntoConstraints = false
        stateMark.setAccessibilityIdentifier("cue-list-mark")
        addSubview(stateMark)
        addSubview(disclosure)
        addSubview(name)
        textField = name
        let lead = disclosure.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Self.statusWidth)
        leading = lead
        NSLayoutConstraint.activate([
            stateMark.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 4),
            stateMark.widthAnchor.constraint(equalToConstant: Self.markWidth),
            stateMark.heightAnchor.constraint(equalToConstant: Self.markWidth),
            stateMark.centerYAnchor.constraint(equalTo: centerYAnchor),
            lead,
            disclosure.centerYAnchor.constraint(equalTo: centerYAnchor),
            disclosure.widthAnchor.constraint(equalToConstant: 14),
            name.leadingAnchor.constraint(equalTo: disclosure.trailingAnchor, constant: 4),
            name.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -4),
            name.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Shows `style`'s mark (nothing for an idle cue or a list row: nil), its label and tooltip.
    func showState(_ style: CueStateStyle?, tooltip: String? = nil) {
        guard let style, let icon = style.icon else {
            tint = nil
            stateMark.image = nil
            stateMark.isHidden = true
            stateMark.toolTip = nil
            stateMark.setAccessibilityLabel(nil)
            return
        }
        let image = icon.image(style.label, compact: true)
        tint = (image, style.tint ?? .labelColor, style.label)
        stateMark.isHidden = false
        stateMark.setAccessibilityLabel(style.label)
        stateMark.toolTip = tooltip ?? style.label
        drawMark()
    }

    /// The colour the mark is drawn in now: its own, or the selection's text colour on a highlighted row, as
    /// the cue list draws a highlighted row's marks. Nil with no mark.
    var markColour: NSColor? {
        guard let tint else { return nil }
        return backgroundStyle == .emphasized ? NSColor.alternateSelectedControlTextColor : tint.colour
    }

    override var backgroundStyle: NSView.BackgroundStyle {
        didSet { if backgroundStyle != oldValue { drawMark() } }
    }

    private func drawMark() {
        guard let tint, let colour = markColour else { return }
        stateMark.image = TimeHeaderCell.tinted(tint.image, colour, size: tint.image.size, description: tint.label)
    }
}

/// A transport button that can carry a colour behind its picture (Pause yellow while a cue plays,
/// Resume green while one is held). Coloured, it draws its own plate and no bezel, so the colour is
/// the button's whole face; uncoloured, it is the plain bezel button.
final class TransportButton: NSButton {
    /// The plate's colour; nil: none. Drawn only while the button is enabled.
    var plate: NSColor? {
        didSet {
            guard plate != oldValue else { return }
            isBordered = plate == nil || !isEnabled
            needsDisplay = true
        }
    }

    override var isEnabled: Bool {
        didSet {
            guard isEnabled != oldValue else { return }
            isBordered = plate == nil || !isEnabled
            needsDisplay = true
        }
    }

    override func draw(_ dirtyRect: NSRect) {
        if let plate, isEnabled {
            plate.setFill()
            NSBezierPath(roundedRect: bounds.insetBy(dx: 1, dy: 1), xRadius: 6, yRadius: 6).fill()
        }
        super.draw(dirtyRect)
    }
}

/// Collapsible right sidebar: transport strip, then QLab's tabs. "Cue Lists" picks the list the
/// window shows (and GO addresses); "Active Cues" lists every cue that is running, paused, waiting or
/// fading, in the order they started, with pause/resume and panic per cue. It reads the store and
/// reports intents through closures; it never talks to the engine.
@MainActor
final class SidebarViewController: NSViewController, NSTableViewDataSource, NSTableViewDelegate, NSMenuDelegate {
    private static let transport: [(id: String, icon: Icon, key: String)] = [
        (AX.transportReset, .transportReset, "transport.reset"),
        (AX.transportPause, .transportPause, "transport.pause"),
        (AX.transportResume, .transportResume, "transport.resume"),
        (AX.transportPanic, .transportPanic, "transport.panic"),
    ]

    /// The transport icons' side, the size Panic All's own picture is drawn at: well inside the 44 pt button.
    static let transportIconSize: CGFloat = 20

    /// A Cue Lists row's height: a state mark at its legible 16 pt with room above and below.
    static let listRowHeight: CGFloat = 20

    /// The least the sidebar may be dragged to: the transport icons keep a margin in their buttons (they
    /// need about 230 pt here, and a newer macOS draws its bezels wider); the tabs' labels are cut short.
    static let minWidth: CGFloat = 250

    static var icons: [Icon] { transport.map(\.icon) + [.activeCuePause, .activeCueResume, .activeCuePanic] }

    let store: WorkspaceStore
    let tabs = NSSegmentedControl(
        labels: [loc("sidebar.tab.cueLists"), loc("sidebar.tab.activeCues")],
        trackingMode: .selectOne, target: nil, action: nil)
    let newListButton = NSButton(title: loc("sidebar.newList"), target: nil, action: nil)
    /// Adds an empty cart (CL-04), beside New List.
    let newCartButton = NSButton(title: loc("sidebar.newCart"), target: nil, action: nil)
    /// Opens the list that is shown in a window of its own; at the right of New List.
    let openInWindowButton = NSButton(title: loc("sidebar.openInWindow"), target: nil, action: nil)
    /// The row under the tables that holds New List; only the Cue Lists tab has it.
    private let bottom = NSStackView()
    let listTable = NSTableView()
    let activeTable: NSTableView

    /// The user picked a list.
    var onSelectList: ((ModelID) -> Void)?
    /// The user asked for a list in a window of its own (the button, or the list menu's item).
    var onOpenInWindow: ((ModelID) -> Void)?
    /// The user chose a list row (or made a new list): the list itself, not a cue in it.
    var onChooseList: ((ModelID) -> Void)?
    /// A per-cue control was used (pause, resume, panic).
    var onCueAction: ((TransportAction) -> Void)?
    /// A cue of an open list was chosen: show and select that cue.
    var onSelectCue: ((ModelID) -> Void)?
    /// Show Mode: adding, renaming and deleting lists change the workspace, so New List and the
    /// list menu are off. A stray New List mid-show would also switch the window to an empty list
    /// where GO fires nothing. Choosing an existing list stays on.
    var listEditLocked = false {
        didSet {
            newListButton.isEnabled = !listEditLocked
            newCartButton.isEnabled = !listEditLocked
        }
    }
    /// Another computer's show takes no transport from here now: the four buttons are greyed.
    var transportLocked = false {
        didSet {
            for id in [AX.transportReset, AX.transportPanic] { transportButtons[id]?.isEnabled = !transportLocked }
            updateTransport()
            checkScrub()
            redraw(Set(activeCues))
        }
    }
    /// The link to the show computer is down: the lists and the active cues are drawn as they last were.
    var isStale = false {
        didSet {
            guard isStale != oldValue else { return }
            for table in [listTable, activeTable] { table.alphaValue = isStale ? RemoteStrip.staleAlpha : 1 }
            redraw(Set(activeCues))
            var shown = Set<ModelID>()
            for case .cue(_, let id, _) in listRows { shown.insert(id) }
            redrawTree(shown)
            markLists()
        }
    }
    /// The list GO is on while the window shows another: its row has the playhead's pointer.
    var goElsewhere: ModelID? {
        didSet { if goElsewhere != oldValue { markLists() } }
    }
    /// Why a list edit was refused (the window shows it as a sheet).
    var onNotice: ((String) -> Void)?

    private(set) var transportButtons: [String: NSButton] = [:]
    private(set) var lists: [CueList] = [] {
        didSet {
            rebuildListRows()
            updateTabTitles()
        }
    }

    /// The first two tabs say how many lists and active cues there are, as QLab's do.
    /// Pause is on, yellow, while a cue plays (or waits, or fades); Resume is on, green, while one is
    /// held; with nothing to pause or resume both are greyed, as QLab's are. Pause All and Resume All
    /// act on the whole workspace, so the strip reads every cue of every list.
    func updateTransport() {
        guard isViewLoaded else { return }
        let playing = store.anyPlaying() && !transportLocked
        let held = store.anyPaused() && !transportLocked
        if let pause = transportButtons[AX.transportPause] as? TransportButton {
            pause.isEnabled = playing
            pause.plate = playing ? MarkColour.caution : nil
            // White on yellow cannot be read: the picture is dark while the face is yellow.
            pause.contentTintColor = playing ? MarkColour.onCaution : nil
        }
        if let resume = transportButtons[AX.transportResume] as? TransportButton {
            resume.isEnabled = held
            resume.plate = held ? NSColor.systemGreen : nil
            // A pale picture on the bright green face reads as greyed out, so it is dark as on the yellow one.
            resume.contentTintColor = held ? MarkColour.onCaution : nil
        }
    }

    func updateTabTitles() {
        func title(_ key: String, _ n: Int) -> String {
            n == 1 ? loc("\(key).one") : String(format: loc("\(key).count"), n)
        }
        let carts = lists.filter(\.isCart).count
        if carts == 0 {
            tabs.setLabel(title("sidebar.tab.cueLists", lists.count), forSegment: 0)
        } else {
            // "1 List and 1 Cart", as QLab's tab names both.
            tabs.setLabel(
                String(
                    format: loc("sidebar.tab.listsAndCarts"), title("sidebar.tab.lists", lists.count - carts),
                    title("sidebar.tab.carts", carts)), forSegment: 0)
        }
        tabs.setLabel(title("sidebar.tab.activeCues", activeCues.count), forSegment: 1)
    }
    /// The list the window shows; asked for whenever the selection is drawn, never cached.
    var shownProvider: () -> ModelID? = { nil }
    var shownList: ModelID? { shownProvider() }
    /// The cues selected in the shown list: one of them, in an open list, is highlighted in the tree too.
    var selectedProvider: () -> [ModelID] = { [] }
    /// The Active Cues row whose line is held, and the one the pointer is over.
    var scrubHold: ScrubHold?
    var hoveredCue: ModelID?
    /// Active cues in the order they started; a snapshot starts them in list order.
    /// The Display setting: the newest active cue is the first row. `activeCues` is kept in the order
    /// shown, so a change of the setting reverses it.
    private var newestTop = false

    private(set) var activeCues: [ModelID] = [] {
        didSet {
            updateTabTitles()
            updateActiveEmptyNote()
        }
    }
    /// Shown over the Active Cues tab while nothing plays.
    let activeEmptyNote = NSTextField(wrappingLabelWithString: loc("sidebar.active.empty"))

    private func updateActiveEmptyNote() {
        guard isViewLoaded else { return }
        activeEmptyNote.isHidden = activeScroll.isHidden || !activeCues.isEmpty
    }
    /// Rows redrawn in place by updates, oldest first (tests check that only the rows that
    /// changed were touched).
    private(set) var updatedActiveRows: [ModelID] = []
    private var settingSelection = false
    private var sub: AnyCancellable?
    private let listScroll = NSScrollView()
    private let activeScroll = ActiveCueScrollView()

    init(store: WorkspaceStore, activeTable: NSTableView = NSTableView()) {
        self.store = store
        self.activeTable = activeTable
        super.init(nibName: nil, bundle: nil)
        lists = store.model?.cueLists ?? []
        rebuildListRows()  // no observer runs for an assignment in init
        newestTop = Self.newestTop(store)
        activeCues = Self.ordered(store: store)
        if newestTop { activeCues.reverse() }
        updateTabTitles()
        sub = store.changes.sink { [weak self] change in
            MainActor.assumeIsolated { self?.handle(change) }
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func loadView() {
        let root = NSView()
        root.setAX(AX.sidebar)

        let strip = NSStackView()
        strip.distribution = .fillEqually
        strip.spacing = 6
        for entry in Self.transport {
            let name = loc(entry.key)
            let image = entry.icon.image(name)
            // A vector drawing, so it stays sharp at the strip's size.
            image.size = NSSize(width: Self.transportIconSize, height: Self.transportIconSize)
            let button = TransportButton(image: image, target: nil, action: nil)
            button.setAX(entry.id, label: name)
            button.toolTip = name
            // A square bezel is drawn at the button's full height (a textured-rounded one stays
            // about 24 pt tall), so the strip is made of large buttons the glyph fills.
            button.bezelStyle = .regularSquare
            button.imageScaling = .scaleNone
            button.heightAnchor.constraint(equalToConstant: 44).isActive = true
            transportButtons[entry.id] = button
            strip.addArrangedSubview(button)
        }

        tabs.selectedSegment = 0
        tabs.setAX(AX.sidebarTabs, label: loc("sidebar.tabs.label"))
        tabs.target = self
        tabs.action = #selector(tabChanged)
        // The tabs fit the sidebar, not the other way round: their labels ask for more than the column at
        // 280 pt with two-digit counts, or on a macOS whose segmented controls measure wider, and resisting
        // at the default would widen the sidebar past its 280 pt and squeeze the cue list and inspector.
        // Below the sidebar's preferred width and the splits' holding priorities, they give up their spare
        // padding first and truncate only after that.
        tabs.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(240), for: .horizontal)

        configure(listTable, id: AX.sidebarList, label: loc("sidebar.list.label"), scroll: listScroll)
        listTable.rowHeight = Self.listRowHeight
        activeScroll.scrubber = self
        configure(activeTable, id: AX.sidebarActive, label: loc("sidebar.active.label"), scroll: activeScroll)
        activeTable.rowHeight = 64
        activeTable.selectionHighlightStyle = .none
        activeScroll.isHidden = true

        newListButton.setAX(AX.newListButton)
        newListButton.bezelStyle = .rounded
        newListButton.target = self
        newListButton.action = #selector(newListClicked)
        newCartButton.setAX(AX.newCartButton)
        newCartButton.bezelStyle = .rounded
        newCartButton.target = self
        newCartButton.action = #selector(newCartClicked)
        openInWindowButton.setAX(AX.openListWindowButton)
        openInWindowButton.bezelStyle = .rounded
        openInWindowButton.target = self
        openInWindowButton.action = #selector(openInWindowClicked)
        // Mini buttons: QLab's sidebar draws these three small; at any larger size the three titles need more
        // than the column has at the sidebar's least width and would hold it wider.
        for button in [newListButton, newCartButton, openInWindowButton] {
            button.controlSize = .mini
            button.font = .systemFont(ofSize: NSFont.systemFontSize(for: .mini))
        }
        bottom.spacing = 3
        bottom.setViews([newListButton, newCartButton], in: .leading)
        bottom.setViews([openInWindowButton], in: .trailing)
        bottom.distribution = .gravityAreas

        let column = NSStackView(views: [strip, tabs, listScroll, activeScroll, bottom])
        column.orientation = .vertical
        column.spacing = 8
        column.edgeInsets = NSEdgeInsets(top: 10, left: 10, bottom: 10, right: 10)
        column.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(column)
        NSLayoutConstraint.activate([
            column.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            column.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            column.topAnchor.constraint(equalTo: root.topAnchor),
            column.bottomAnchor.constraint(equalTo: root.bottomAnchor),
            root.widthAnchor.constraint(greaterThanOrEqualToConstant: Self.minWidth),
        ])
        for v in [strip, tabs, listScroll, activeScroll, bottom] {
            v.widthAnchor.constraint(equalTo: column.widthAnchor, constant: -20).isActive = true
        }
        activeEmptyNote.setAX("sidebar-active-empty")
        activeEmptyNote.textColor = .secondaryLabelColor
        activeEmptyNote.alignment = .center
        activeEmptyNote.isSelectable = false
        activeEmptyNote.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(activeEmptyNote)
        // As wide as the pane less a margin and as many lines as that takes, so the sentence wraps at the
        // sidebar's least width instead of running past its edges.
        NSLayoutConstraint.activate([
            activeEmptyNote.leadingAnchor.constraint(equalTo: activeScroll.leadingAnchor, constant: 12),
            activeEmptyNote.trailingAnchor.constraint(equalTo: activeScroll.trailingAnchor, constant: -12),
            activeEmptyNote.centerYAnchor.constraint(equalTo: activeScroll.centerYAnchor),
        ])
        view = root
        updateTransport()
        updateActiveEmptyNote()
        listTable.reloadData()
        activeTable.reloadData()
        syncSelection()
    }

    /// A click on a row (the table's action, after any selection change).
    @objc func listClicked() { rowClicked(listTable.clickedRow) }

    /// A click on `row` of the Cue Lists tab: a list row chooses that list, a cue row chooses that cue.
    /// The click is passed on whether or not it changed the table's highlight: a row that already looks
    /// chosen must still choose (the list's selection or playhead may have moved under it since).
    func rowClicked(_ row: Int) {
        guard listRows.indices.contains(row) else { return }
        switch listRows[row] {
        case .list: chooseList(atRow: row)
        case .cue(_, let id, _): onSelectCue?(id)
        }
    }

    func chooseList(atRow row: Int) {
        guard listRows.indices.contains(row), case .list(let i) = listRows[row], lists.indices.contains(i) else {
            return
        }
        let id = lists[i].id
        if shownList != id { onSelectList?(id) }
        onChooseList?(id)
    }

    // MARK: Dragging a list: onto a cue's Target cell (QLab 5, manual pp. 94, 134), or among the lists

    static let listDragType = NSPasteboard.PasteboardType("dev.openlab.cue-list-id")

    /// A list's row can be dragged onto a cue's Target cell in the cue list, and up or down the lists; a
    /// cue's row cannot, nor any in Show Mode.
    func tableView(_ tableView: NSTableView, pasteboardWriterForRow row: Int) -> NSPasteboardWriting? {
        guard tableView === listTable, !listEditLocked, let list = list(atRow: row) else { return nil }
        let item = NSPasteboardItem()
        item.setString(list.id.raw, forType: Self.listDragType)
        return item
    }

    /// The press that began the drag may have moved the highlight: it goes back to the list on screen, and
    /// the tab stays scrolled where the drag left it.
    func tableView(
        _ tableView: NSTableView, draggingSession session: NSDraggingSession, endedAt screenPoint: NSPoint,
        operation: NSDragOperation
    ) {
        syncSelection(scrolling: false)
    }

    /// The place among the lists nearest `y` (in the table): how many lists stand above it, and its row. A
    /// list goes with the cues shown under it, so no place is between those. Nil where that place is out of
    /// view: no line could show it.
    func listPlace(atY y: CGFloat) -> (gap: Int, row: Int)? {
        var tops = listRows.indices.filter { if case .list = listRows[$0] { return true } else { return false } }
        tops.append(listRows.count)
        func edge(_ row: Int) -> CGFloat {
            row < listTable.numberOfRows ? listTable.rect(ofRow: row).minY : listTable.rect(ofRow: row - 1).maxY
        }
        let places = tops.enumerated().map { (gap: $0.offset, row: $0.element, y: edge($0.element)) }
        guard let near = places.min(by: { abs($0.y - y) < abs($1.y - y) }) else { return nil }
        let seen = listTable.visibleRect
        guard near.y >= seen.minY - 0.5, near.y <= seen.maxY + 0.5 else { return nil }
        return (near.gap, near.row)
    }

    /// The list a drag from this very table carries, while the lists can be edited and it is still there
    /// (another person may have deleted it); nil for any other drag, another workspace's lists included.
    private func reorderedList(_ info: NSDraggingInfo) -> ModelID? {
        guard !listEditLocked, (info.draggingSource as? NSTableView) === listTable,
            let raw = info.draggingPasteboard.string(forType: Self.listDragType)
        else { return nil }
        return lists.first { $0.id.raw == raw }?.id
    }

    private func dropPlace(_ info: NSDraggingInfo) -> (gap: Int, row: Int)? {
        listPlace(atY: listTable.convert(info.draggingLocation, from: nil).y)
    }

    func tableView(
        _ tableView: NSTableView, validateDrop info: NSDraggingInfo, proposedRow row: Int,
        proposedDropOperation operation: NSTableView.DropOperation
    ) -> NSDragOperation {
        guard tableView === listTable, reorderedList(info) != nil, let place = dropPlace(info) else { return [] }
        // The table draws its line where the drop is set.
        tableView.setDropRow(place.row, dropOperation: .above)
        return .move
    }

    /// The place is worked out again from the lists there are now: they may have changed since it was shown.
    func tableView(
        _ tableView: NSTableView, acceptDrop info: NSDraggingInfo, row: Int,
        dropOperation operation: NSTableView.DropOperation
    ) -> Bool {
        guard tableView === listTable, let id = reorderedList(info), let place = dropPlace(info),
            let index = Self.index(movingTo: place.gap, from: lists.firstIndex { $0.id == id })
        else { return false }
        Task { [weak self] in
            guard let self else { return }
            report(await store.send(command: .moveCueList(id: id, index: index)))
        }
        return true
    }

    /// The index the list at `from` has once put at the place `gap` lists down; nil where it stands already,
    /// which is no edit.
    static func index(movingTo gap: Int, from: Int?) -> Int? {
        guard let from else { return nil }
        let to = gap > from ? gap - 1 : gap
        return to == from ? nil : to
    }

    private func configure(_ table: NSTableView, id: String, label: String, scroll: NSScrollView) {
        table.addTableColumn(NSTableColumn(identifier: NSUserInterfaceItemIdentifier("sidebar")))
        table.headerView = nil
        table.dataSource = self
        table.delegate = self
        if table === listTable {
            let menu = NSMenu()
            menu.delegate = self
            table.menu = menu
            // A click on the list already highlighted changes no selection: it still chooses the list.
            table.target = self
            table.action = #selector(listClicked)
            table.setDraggingSourceOperationMask(.move, forLocal: true)
            table.registerForDraggedTypes([Self.listDragType])
        }
        table.setAX(id, label: label)
        // A choice in the tree moves the playhead, so a typed letter or digit must not jump it there.
        table.allowsTypeSelect = false
        // Bands of alternating colour down the pane, rows or none, as the cue list draws them (QLab's sidebar
        // shows the same bands with no border round them).
        table.usesAlternatingRowBackgroundColors = true
        // The bands reach both edges of the pane, as the cue list's do, not inset rounded rows.
        if #available(macOS 11.0, *) { table.style = .fullWidth }
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        // A scroll bar only while the rows overflow, whatever the system's scroll bar setting.
        scroll.autohidesScrollers = true
        scroll.borderType = .noBorder
    }

    /// Adds an empty list after the last one and shows it. The id is the client's; the engine
    /// may refuse; then nothing changes and no list is selected.
    @objc private func newListClicked() { if !view.isUnderQuestion { addNew(false) } }
    @objc private func newCartClicked() { if !view.isUnderQuestion { addNew(true) } }
    /// What New List and New Cart (`true`) do when pressed; a test counts them.
    lazy var addNew: (_ isCart: Bool) -> Void = { [weak self] isCart in
        if isCart { self?.addCart() } else { self?.addList() }
    }

    /// The button opens the list the window shows, which is the one picked here.
    @objc private func openInWindowClicked() {
        if let id = shownProvider() { onOpenInWindow?(id) }
    }

    @objc private func openListMenuItemClicked() {
        if let id = menuListID { onOpenInWindow?(id) }
    }

    /// Shows a list just added, once the engine has accepted it: not when the operator has gone from `shown`
    /// (the list on screen when they asked) to another list meanwhile, whose cue the next GO is for.
    private func showAdded(_ id: ModelID, askedOver shown: ModelID?) {
        guard shownList == shown else { return }
        onSelectList?(id)
        onChooseList?(id)
    }

    /// Adds an empty list after the last and shows it once the engine accepts; nothing in Show Mode.
    func addList() {
        guard !listEditLocked else { return }
        let id = ModelID(UUID().uuidString.lowercased())
        let index = lists.count
        let name = String(format: loc("sidebar.newList.name"), index + 1)
        let shown = shownList
        Task { [weak self] in
            guard let self else { return }
            let sent = await store.send(command: .addCueList(id: id, name: name, index: index))
            if case .success = sent {
                showAdded(id, askedOver: shown)
            }
        }
    }

    /// Adds an empty cart of 4 by 4 tiles after the last list and shows it once the engine accepts (the
    /// sidebar's New Cart, QLab 5 manual p. 136); nothing in Show Mode.
    func addCart() {
        guard !listEditLocked else { return }
        let id = ModelID(UUID().uuidString.lowercased())
        let index = lists.count
        let carts = lists.filter(\.isCart).count
        let name = carts == 0 ? loc("sidebar.newCart.name") : String(format: loc("sidebar.newCart.numbered"), carts + 1)
        let shown = shownList
        Task { [weak self] in
            guard let self else { return }
            let sent = await store.send(
                command: .addCart(id: id, name: name, index: index, grid: CartGrid(rows: 4, columns: 4)))
            if case .success = sent {
                showAdded(id, askedOver: shown)
            } else {
                report(sent)
            }
        }
    }

    /// Whether `list` may be deleted or cut: a cart always, a cue list while another cue list stays (the
    /// engine keeps one list that is not a cart).
    func canRemove(_ list: CueList) -> Bool {
        list.isCart || lists.contains { !$0.isCart && $0.id != list.id }
    }

    // MARK: List menu (right-click a list row)

    /// The list the menu was opened on: what its items act on, wherever the pointer or the
    /// selection has gone by the time one is chosen.
    private var menuListID: ModelID?
    private var menuList: CueList? { menuListID.flatMap(current(list:)) }

    /// The list as the store has it now. `lists` is redrawn when the lists' ids or names change, so
    /// a cue added or removed since does not show in it.
    private func current(list id: ModelID) -> CueList? {
        store.model?.cueLists.first { $0.id == id } ?? lists.first { $0.id == id }
    }

    /// The list at table row `row`; nil when the click missed every row or hit a cue row.
    private func list(atRow row: Int) -> CueList? {
        guard listRows.indices.contains(row), case .list(let i) = listRows[row], lists.indices.contains(i) else {
            return nil
        }
        return current(list: lists[i].id)
    }

    // MARK: Rows of the Cue Lists tab

    /// A row of the Cue Lists tab: a list, or under an open list one of its cues.
    enum ListRow: Equatable {
        case list(Int)
        case cue(list: Int, id: ModelID, depth: Int)
    }
    private(set) var listRows: [ListRow] = []
    /// The lists opened to show their cues. Closed until the operator opens one.
    private(set) var openLists: Set<ModelID> = []

    private func rebuildListRows() {
        var rows: [ListRow] = []
        for (i, list) in lists.enumerated() {
            rows.append(.list(i))
            guard openLists.contains(list.id) else { continue }
            // Iterative: a deep show must not overflow the stack.
            var stack: [(cues: [Cue], next: Int, depth: Int)] = [(list.cues, 0, 1)]
            while var top = stack.popLast() {
                guard top.next < top.cues.count else { continue }
                let cue = top.cues[top.next]
                top.next += 1
                stack.append(top)
                rows.append(.cue(list: i, id: cue.id, depth: top.depth))
                if !cue.children.isEmpty { stack.append((cue.children, 0, top.depth + 1)) }
            }
        }
        listRows = rows
    }

    /// Opens or closes a list in the Cue Lists tab (its triangle).
    func setOpen(_ open: Bool, list id: ModelID) {
        guard open != openLists.contains(id) else { return }
        if open { openLists.insert(id) } else { openLists.remove(id) }
        lists = store.model?.cueLists ?? []
        rebuildListRows()
        guard isViewLoaded else { return }
        listTable.reloadData()
        syncSelection()
    }

    @objc private func disclosureClicked(_ sender: NSButton) {
        let row = listTable.row(for: sender)
        guard listRows.indices.contains(row), case .list(let i) = listRows[row], lists.indices.contains(i) else {
            return
        }
        setOpen(sender.state == .on, list: lists[i].id)
    }

    /// What the list menu's items do, in menu order (items after the header).
    enum ListMenuItem: Int, CaseIterable {
        case rename, cut, copy, paste, pasteProperties, delete, warnings, openInWindow
    }

    /// Where Paste and Cut look: the same pasteboard the cue list's copy writes (tests use a private one).
    var pasteboard: NSPasteboard = .general
    /// The list menu's Warnings item: the status window on its Warnings page.
    var onWarnings: (() -> Void)?
    /// Shows `alert` and answers what was pressed. The window's sheet; tests answer it themselves.
    lazy var presentAlert: @MainActor (NSAlert) async -> NSApplication.ModalResponse = { @MainActor [weak self] alert in
        guard let window = self?.view.window else { return .cancel }
        return await withCheckedContinuation {
            (continuation: CheckedContinuation<NSApplication.ModalResponse, Never>) in
            StandBack.beginSheet(alert, for: window) { continuation.resume(returning: $0) }
        }
    }

    /// The cues a list holds, groups' children included.
    static func cueCount(_ list: CueList) -> Int {
        var count = 0
        var stack = [list.cues]
        while let cues = stack.popLast() {
            count += cues.count
            for cue in cues where !cue.children.isEmpty { stack.append(cue.children) }
        }
        return count
    }

    /// The confirmation before a list goes (QLab 5 asks for every list): names the list and how many
    /// cues go with it; an empty list says no count. Delete is the default button.
    /// `final`: another person can edit the show now, so the list cannot be brought back: it says so, and
    /// Cancel comes first, so a stray Return deletes nothing. `confirms` reads the answer.
    static func deleteAlert(name: String, cues: Int, final: Bool = false) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = String(format: loc("sidebar.list.delete.prompt"), name)
        alert.informativeText =
            cues == 0
            ? loc("sidebar.list.delete.empty")
            : cues == 1 ? loc("sidebar.list.delete.one") : String(format: loc("sidebar.list.delete.many"), cues)
        if final { alert.informativeText = loc("collab.delete.list") }
        alert.alertStyle = .warning
        if final { alert.addButton(withTitle: loc("edit.cancel")) }
        alert.addButton(withTitle: loc("sidebar.list.delete.ok"))
        if !final { alert.addButton(withTitle: loc("edit.cancel")) }
        return alert
    }

    /// Whether `answer` to a `deleteAlert` was its Delete.
    static func confirms(_ answer: NSApplication.ModalResponse, final: Bool) -> Bool {
        answer == (final ? .alertSecondButtonReturn : .alertFirstButtonReturn)
    }

    /// Asks before `list` goes; true for Delete.
    private func confirmDelete(_ list: CueList) async -> Bool {
        let shared = store.sharesEditing
        let alert = Self.deleteAlert(name: list.name, cues: Self.cueCount(list), final: shared)
        return Self.confirms(await presentAlert(alert), final: shared)
    }

    /// The cue ids of the list's warnings: broken cues and the like inside it.
    private func warningCount(in list: CueList) -> Int {
        var ids = Set<ModelID>()
        var stack = [list.cues]
        while let cues = stack.popLast() {
            for cue in cues {
                ids.insert(cue.id)
                if !cue.children.isEmpty { stack.append(cue.children) }
            }
        }
        return WarningRows.make(store: store).filter { $0.cue.map(ids.contains) == true }.count
    }

    func menuNeedsUpdate(_ menu: NSMenu) { prepareListMenu(menu, row: listTable.clickedRow) }

    /// Fills `menu` for the list at table row `row` (a click that missed a list row: an empty menu,
    /// which does not show).
    func prepareListMenu(_ menu: NSMenu, row: Int) {
        menu.removeAllItems()
        menuListID = nil
        guard let list = list(atRow: row) else { return }
        menuListID = list.id
        menu.autoenablesItems = false
        let header = menu.addItem(withTitle: list.name, action: nil, keyEquivalent: "")
        header.isEnabled = false
        func add(_ item: ListMenuItem, _ title: String, _ action: Selector?) {
            let entry = menu.addItem(withTitle: title, action: action, keyEquivalent: "")
            entry.target = self
            entry.tag = item.rawValue
            entry.isEnabled = isEnabled(item, list: list)
        }
        // A list's flag, colour and arming are on its inspector's Basics tab, so the submenu holds Rename.
        let edit = NSMenuItem(title: loc("cuelist.menu.edit"), action: nil, keyEquivalent: "")
        let editMenu = NSMenu()
        editMenu.autoenablesItems = false
        let rename = editMenu.addItem(
            withTitle: loc("sidebar.list.rename"), action: #selector(renameListClicked), keyEquivalent: "")
        rename.target = self
        rename.tag = ListMenuItem.rename.rawValue
        rename.isEnabled = isEnabled(.rename, list: list)
        edit.submenu = editMenu
        menu.addItem(edit)
        add(.openInWindow, loc("sidebar.list.openInWindow"), #selector(openListMenuItemClicked))
        menu.addItem(.separator())
        add(.cut, loc("menu.edit.cut"), #selector(cutListClicked))
        add(.copy, loc("menu.edit.copy"), #selector(copyListClicked))
        add(.paste, loc("menu.edit.paste"), #selector(pasteIntoListClicked))
        add(.pasteProperties, loc("menu.edit.pasteProperties"), nil)
        add(.delete, loc("sidebar.list.delete"), #selector(deleteListClicked))
        menu.addItem(.separator())
        add(
            .warnings, String(format: loc("sidebar.list.warnings"), warningCount(in: list)),
            #selector(listWarningsClicked))
    }

    /// The rules for the list menu's items. Show Mode locks the editing ones; the last list cannot go.
    func isEnabled(_ item: ListMenuItem, list: CueList) -> Bool {
        switch item {
        case .rename: return !listEditLocked
        case .copy: return !list.cues.isEmpty
        case .cut: return !listEditLocked && !list.cues.isEmpty && canRemove(list)
        case .paste:
            return !listEditLocked
                && pasteboard.string(forType: CueEditor.pasteType).flatMap(CueEditor.decodeClipboard) != nil
        // A list has no cue properties of its own to paste onto.
        case .pasteProperties: return false
        case .delete: return !listEditLocked && canRemove(list)
        case .warnings, .openInWindow: return true
        }
    }

    @objc private func renameListClicked() {
        guard let list = menuList, let window = view.window else { return }
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 240, height: 22))
        field.stringValue = list.name
        let alert = NSAlert()
        alert.messageText = loc("sidebar.list.rename.prompt")
        alert.accessoryView = field
        alert.addButton(withTitle: loc("sidebar.list.rename.ok"))
        alert.addButton(withTitle: loc("edit.cancel"))
        StandBack.beginSheet(alert, for: window) { [weak self] response in
            guard response == .alertFirstButtonReturn else { return }
            Task { await self?.rename(list: list.id, to: field.stringValue) }
        }
    }

    @objc private func deleteListClicked() {
        guard let list = menuList else { return }
        Task { await confirmAndDelete(list: list.id) }
    }

    @objc private func copyListClicked() {
        guard let list = menuList else { return }
        copy(list: list.id)
    }

    @objc private func cutListClicked() {
        guard let list = menuList else { return }
        Task { await cut(list: list.id) }
    }

    @objc private func pasteIntoListClicked() {
        guard let list = menuList else { return }
        Task { await paste(into: list.id) }
    }

    @objc private func listWarningsClicked() { onWarnings?() }

    /// Renames a list. Empty text and an unchanged name send nothing.
    func rename(list id: ModelID, to name: String) async {
        guard !listEditLocked, let list = current(list: id), !name.isEmpty, name != list.name else {
            return
        }
        report(await store.send(command: .renameCueList(id: id, name: name)))
    }

    /// Delete in the list menu: asks first, for an empty list too, then deletes the list with its cues
    /// as one undo step. Cancel changes nothing.
    func confirmAndDelete(list id: ModelID) async {
        guard !listEditLocked, let list = current(list: id), canRemove(list) else { return }
        guard await confirmDelete(list) else { return }
        await delete(list: id)
    }

    /// Deletes a list and its cues, one undo step; a cue playing in it stops. The only list stays.
    func delete(list id: ModelID) async {
        guard !listEditLocked, let list = lists.first(where: { $0.id == id }), canRemove(list) else { return }
        report(await store.send(command: .removeCueList(id: id)))
    }

    /// Copy in the list menu: the list's cues go on the cue pasteboard as a copy of them would,
    /// ready to paste into any list. False when there is nothing to copy.
    @discardableResult
    func copy(list id: ModelID) -> Bool {
        guard let list = current(list: id) else { return false }
        return CueEditor.copyCues(
            list.cues, showPath: store.document?.path, to: pasteboard, from: CueEditor.farShow(store))
    }

    /// Cut in the list menu: asks as Delete does, then copies the cues and deletes the list.
    func cut(list id: ModelID) async {
        guard !listEditLocked, let list = current(list: id), canRemove(list),
            !list.cues.isEmpty
        else { return }
        guard await confirmDelete(list), copy(list: id) else { return }
        await delete(list: id)
    }

    /// Paste in the list menu: the pasteboard's cues go at the end of the list, as one undo step.
    func paste(into id: ModelID) async {
        guard !listEditLocked, let list = current(list: id) else { return }
        guard let text = pasteboard.string(forType: CueEditor.pasteType),
            let clipboard = CueEditor.decodeClipboard(text)
        else { return NSSound.beep() }
        if CueEditor.isForeignFiles(text, in: store) { return onNotice?(loc("collab.paste.files")) ?? () }
        let at = Command.position(list: id, parent: nil, index: list.cues.count)
        report(
            await store.send(
                command: .pasteClipboard(at: at, cues: clipboard, sourceDir: CueEditor.clipboardSourceDir(text))))
    }

    private func report(_ result: Result<OkBody, EngineError>) {
        guard case .failure(let error) = result else { return }
        if case .engine = error {
            onNotice?(String(format: loc("edit.error.refused"), FailureText.editReason(error)))
        } else {
            onNotice?(loc("edit.error.notConnected"))
        }
    }

    /// The user chose a tab (not a restored one).
    var onTabChange: (() -> Void)?

    @objc private func tabChanged() {
        showTab(tabs.selectedSegment)
        onTabChange?()
    }

    func showTab(_ index: Int) {
        tabs.selectedSegment = index
        if index != 1 { endScrub() }
        listScroll.isHidden = index != 0
        activeScroll.isHidden = index != 1
        bottom.isHidden = index != 0
        updateActiveEmptyNote()
    }

    // MARK: Cue lists

    /// Redraws the selection from `shownProvider`; the window calls this after the cue list has
    /// switched (a click here, a deleted list, a new snapshot).
    func syncSelection(scrolling: Bool = true) {
        guard isViewLoaded else { return }
        // This may run before the sidebar's own store subscription has: draw from the store's lists.
        // Only ids and names are compared: a cue edit must not deep-compare every cue tree.
        let current = store.model?.cueLists ?? []
        if lists.map(\.id) != current.map(\.id) || lists.map(\.name) != current.map(\.name) {
            lists = current
            rebuildListRows()
            listTable.reloadData()
        }
        drawSelection(scrolling: scrolling)
    }

    /// The list or cue highlighted last.
    private var highlighted: ModelID?

    /// Highlights the row of what the window shows, and with `scrolling` brings it into view when it is
    /// another list or cue than before. Its row number says nothing of that: lists put in another order move
    /// it, and the tab then stays scrolled where it is, at the list just dropped.
    private func drawSelection(scrolling: Bool) {
        settingSelection = true
        defer { settingSelection = false }
        // The cue list falls back to the first cue list (not a cart) when the shown one is gone; so does the
        // highlight.
        let shown =
            lists.firstIndex(where: { $0.id == shownList }) ?? lists.firstIndex { !$0.isCart }
            ?? (lists.isEmpty ? nil : 0)
        // One cue selected in the shown list, which is open here: its row is the highlighted one.
        let chosen = selectedProvider()
        if let shown, chosen.count == 1,
            let row = listRows.firstIndex(where: {
                if case .cue(let inList, let id, _) = $0 { return inList == shown && id == chosen[0] }
                return false
            })
        {
            highlight(row, chosen[0], scrolling: scrolling)
            return
        }
        if let shown, let row = listRows.firstIndex(of: .list(shown)) {
            // A list just made (New List) may be below the rows in view.
            highlight(row, lists[shown].id, scrolling: scrolling)
        } else {
            highlighted = nil
            listTable.deselectAll(nil)
        }
    }

    private func highlight(_ row: Int, _ id: ModelID, scrolling: Bool) {
        if listTable.selectedRow != row {
            listTable.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        }
        if scrolling, id != highlighted { listTable.scrollRowToVisible(row) }
        highlighted = id
    }

    private func reloadLists() {
        let current = store.model?.cueLists ?? []
        lists = current
        openLists.formIntersection(lists.map(\.id))
        rebuildListRows()
        if isViewLoaded {
            listTable.reloadData()
            markLists()
            drawSelection(scrolling: true)
        }
    }

    // MARK: Store changes

    private func handle(_ change: StoreChange) {
        defer {
            checkScrub()
            updateTransport()
        }
        switch change {
        case .reset:
            reloadLists()
            newestTop = Self.newestTop(store)
            activeCues = Self.ordered(store: store)
            if newestTop { activeCues.reverse() }
            if isViewLoaded { activeTable.reloadData() }
        case .model(let upserts, let deletes):
            var listsChanged = false
            var touched = Set<ModelID>()
            for u in upserts {
                switch u {
                case .cueList: listsChanged = true
                case .cue(_, _, _, let cue): touched.insert(cue.id)
                default: break
                }
            }
            for d in deletes {
                switch d {
                case .cueList: listsChanged = true
                case .cue(let id): touched.insert(id)
                default: break
                }
            }
            // An open list shows its cues: any cue change may add, drop, move or rename one.
            // A list's arrow shows only while it has cues, so a list going empty or getting its first cue redraws too.
            let emptiness = { (lists: [CueList]) in lists.map { $0.cues.isEmpty } }
            let emptinessChanged = !touched.isEmpty && emptiness(store.model?.cueLists ?? []) != emptiness(lists)
            if listsChanged || emptinessChanged || (!openLists.isEmpty && !touched.isEmpty) { reloadLists() }
            // The Display setting changed: the rows turn over at once.
            if Self.newestTop(store) != newestTop {
                newestTop.toggle()
                activeCues.reverse()
                if isViewLoaded { activeTable.reloadData() }
            }
            // A deleted cue leaves the panel; a renamed one is redrawn. A removed list takes its
            // cues with it without a delete for each.
            if listsChanged || !touched.isDisjoint(with: activeCues) { syncActive(changed: touched) }
        case .runtime(let cues, _):
            syncActive(changed: cues)
            redrawTree(cues)
        case .progress(let ids): redraw(ids)
        case .shownTimes(let ids): redraw(ids)
        case .waits(let ids): redraw(ids)
        case .notices: break
        }
    }

    private static func newestTop(_ store: WorkspaceStore) -> Bool {
        WorkspaceSwitch.activeCuesNewestTop.isOn(in: store.model) == true
    }

    /// Active cues that exist in the model, in list order (the order a snapshot starts them in).
    private static func ordered(store: WorkspaceStore) -> [ModelID] {
        var result: [ModelID] = []
        func walk(_ cues: [Cue]) {
            for c in cues {
                if isListed(c.id, store: store) { result.append(c.id) }
                walk(c.children)
            }
        }
        for l in store.model?.cueLists ?? [] { walk(l.cues) }
        return result
    }

    /// A cue has an Active Cues row while it runs, waits or is held, and while it is previewed.
    private static func isListed(_ id: ModelID, store: WorkspaceStore) -> Bool {
        store.cueStates[id]?.state.isActive == true || store.previewing.contains(id)
    }

    /// Rows for cues that stopped go, rows for cues that started are appended, and rows whose
    /// cue changed in some other way are redrawn in place. No full reload.
    private func syncActive(changed: Set<ModelID>) {
        let removed = IndexSet(
            activeCues.indices.filter { i in
                let id = activeCues[i]
                return !Self.isListed(id, store: store) || store.cueByID(id) == nil
            })
        if !removed.isEmpty {
            forgetHover()
            for i in removed.reversed() { activeCues.remove(at: i) }
            if isViewLoaded { activeTable.removeRows(at: removed, withAnimation: []) }
        }
        let known = Set(activeCues)
        let added = changed.filter {
            !known.contains($0) && Self.isListed($0, store: store) && store.cueByID($0) != nil
        }
        if !added.isEmpty {
            forgetHover()
            // Cues that start together go in list order, so the order is the same every time.
            let order = Self.ordered(store: store).filter(added.contains)
            // A cue that starts joins at the end the setting names.
            let first = newestTop ? 0 : activeCues.count
            if newestTop {
                activeCues.insert(contentsOf: order, at: 0)
            } else {
                activeCues += order
            }
            if isViewLoaded {
                activeTable.insertRows(at: IndexSet(first..<first + order.count), withAnimation: [])
            }
        }
        redraw(changed.intersection(known))
    }

    func redraw(_ ids: Set<ModelID>) {
        guard isViewLoaded else { return }
        for (row, id) in activeCues.enumerated() where ids.contains(id) {
            updatedActiveRows.append(id)
            if let cell = activeTable.view(atColumn: 0, row: row, makeIfNecessary: false) as? ActiveCueCell {
                fill(cell, id)
            }
        }
    }

    func clearUpdateLog() { updatedActiveRows = [] }

    /// The tree's rows for `ids` (in an open list) drawn again: their state marks follow the cues.
    private func redrawTree(_ ids: Set<ModelID>) {
        guard isViewLoaded, !openLists.isEmpty, !ids.isEmpty else { return }
        let rows = IndexSet(
            listRows.indices.filter {
                if case .cue(_, let id, _) = listRows[$0] { return ids.contains(id) }
                return false
            })
        guard !rows.isEmpty else { return }
        listTable.reloadData(forRowIndexes: rows, columnIndexes: IndexSet(integer: 0))
    }

    // MARK: Table data

    func numberOfRows(in tableView: NSTableView) -> Int {
        tableView === listTable ? listRows.count : activeCues.count
    }

    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
        tableView === listTable
    }

    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
        tableView === activeTable ? 64 : tableView.rowHeight
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        guard !settingSelection, (notification.object as? NSTableView) === listTable else { return }
        let row = listTable.selectedRow
        guard listRows.indices.contains(row) else { return }
        switch listRows[row] {
        case .list:
            // A press may be the start of a drag of the list, which must leave the list on screen as it is:
            // the list is chosen as the button comes up in place (`listClicked`).
            if let press = NSApp.currentEvent?.type, press == .leftMouseDown || press == .leftMouseDragged { return }
            chooseList(atRow: row)
        case .cue(let i, let id, _):
            // A cue of a list: that list is shown and the cue chosen in it, as a click on it there.
            guard lists.indices.contains(i) else { return }
            if shownList != lists[i].id { onSelectList?(lists[i].id) }
            onSelectCue?(id)
        }
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        guard tableView === listTable else { return nil }
        let view = CueRowView()
        mark(view, row: row)
        return view
    }

    /// A list's row as the cue list draws a cue's: a disarmed one's lines, and the playhead's pointer on the
    /// list GO is on while the window shows another.
    private func mark(_ view: CueRowView, row: Int) {
        let list = self.list(atRow: row)
        view.pattern = list.map(\.isArmed) == false ? .disarmed : nil
        view.isPlayhead = list != nil && list?.id == goElsewhere
        view.isStale = store.isLinkDown
    }

    /// The marks and tooltips of the lists' rows drawn again where they stand.
    private func markLists() {
        guard isViewLoaded else { return }
        listTable.enumerateAvailableRowViews { view, row in
            if let view = view as? CueRowView { mark(view, row: row) }
            guard let list = self.list(atRow: row),
                let cell = listTable.view(atColumn: 0, row: row, makeIfNecessary: false) as? CueListNameCell
            else { return }
            cell.name.toolTip = listTip(list)
        }
    }

    /// What the marks of a list's row say.
    private func listTip(_ list: CueList) -> String? {
        var says: [String] = []
        if list.id == goElsewhere { says.append(String(format: loc("go.elsewhere"), list.name)) }
        if !list.isArmed { says.append(String(format: loc("sidebar.list.disarmed"), list.name)) }
        return says.isEmpty ? nil : says.joined(separator: "\n")
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        if tableView === listTable {
            guard listRows.indices.contains(row) else { return nil }
            let cell =
                (tableView.makeView(withIdentifier: NSUserInterfaceItemIdentifier("cue-list-name"), owner: nil)
                    as? CueListNameCell) ?? CueListNameCell()
            cell.disclosure.target = self
            cell.disclosure.action = #selector(disclosureClicked(_:))
            switch listRows[row] {
            case .list(let i):
                guard lists.indices.contains(i) else { return nil }
                cell.indent = 0
                // Nothing to open in an empty list.
                cell.disclosure.isHidden = lists[i].cues.isEmpty
                cell.disclosure.state = openLists.contains(lists[i].id) ? .on : .off
                cell.disclosure.setAccessibilityLabel(String(format: loc("sidebar.list.open"), lists[i].name))
                cell.name.stringValue = lists[i].name
                // A disarmed list, which no trigger starts, is drawn as a disarmed cue's row: its words half as
                // strong, lines over the row (`mark`).
                cell.name.textColor = .labelColor
                cell.name.alphaValue = lists[i].isArmed ? 1 : 0.5
                cell.name.toolTip = listTip(lists[i])
                // A cart's row carries the grid mark where a cue row has its state.
                cell.showState(
                    lists[i].isCart ? CueStateStyle(icon: .listCart, labelKey: "sidebar.cart", tint: .labelColor) : nil)
            case .cue(_, let id, let depth):
                let cue = store.cueByID(id)
                cell.name.toolTip = nil
                cell.name.alphaValue = 1
                cell.indent = CGFloat(depth) * 12
                cell.disclosure.isHidden = true
                let shown = cue.map { $0.shownName(lookup: { [store] in store.targetByID($0) }) } ?? ""
                let label = shown.isEmpty ? CueKindStyle.kindLabel(cue?.kindType ?? "") : shown
                cell.name.stringValue = [cue?.number ?? "", label].filter { !$0.isEmpty }.joined(separator: "  ")
                cell.name.textColor = shown.isEmpty ? .secondaryLabelColor : .labelColor
                let mark = store.stateMark(id)
                cell.showState(mark.style, tooltip: mark.detail)
            }
            return cell
        }
        guard tableView === activeTable, activeCues.indices.contains(row) else { return nil }
        let cell =
            (tableView.makeView(withIdentifier: NSUserInterfaceItemIdentifier("active-cue"), owner: nil)
                as? ActiveCueCell) ?? ActiveCueCell()
        cell.pauseButton.target = self
        cell.pauseButton.action = #selector(pauseResumeClicked(_:))
        cell.panicButton.target = self
        cell.panicButton.action = #selector(panicClicked(_:))
        fill(cell, activeCues[row])
        return cell
    }

    /// Row content from the store: elapsed and remaining while the engine reports progress, else the
    /// state (waiting cues have no progress). A paused or stopping cue keeps its frozen times but
    /// leads with the state name, so a held cue never reads like a running one (QLab marks it paused).
    func fill(_ cell: ActiveCueCell, _ id: ModelID) {
        let cue = store.cueByID(id)
        let state = store.cueStates[id]?.state ?? .idle
        let name = cue?.listName(lookup: { [store] in store.targetByID($0) }) ?? ""
        cell.title.stringValue = [cue?.number, name].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: "  ")
        let paused = state == .paused
        // A preview with no run of its own: it says so, and cannot be told apart held from playing.
        let previewOnly = !state.isActive && store.previewing.contains(id)
        // An audition leads with the word, as a paused cue does: it is not heard in the house.
        let auditions = store.auditioning.contains(id) && (previewOnly || !store.previewing.contains(id))
        let stateStyle =
            auditions
            ? CueStateStyle.auditioning(previewOnly ? .running : state) : CueStateStyle.style(for: state)
        let label = previewOnly && !auditions ? loc("cue.previewing") : stateStyle.label
        cell.cue = id
        cell.scrubber = self
        cell.pauseButton.cue = id
        cell.panicButton.cue = id
        let pauseName = loc(paused ? "activeCue.resume" : "activeCue.pause")
        cell.pauseButton.image = (paused ? Icon.activeCueResume : Icon.activeCuePause).image(pauseName)
        cell.pauseButton.toolTip = pauseName
        cell.pauseButton.setAccessibilityLabel(pauseName)
        cell.pauseButton.isEnabled = state != .stopping && !previewOnly
        let span = scrubSpan(id)
        let held = scrubHold.flatMap { $0.cue == id && $0.of == span?.of ? $0.fraction : nil }
        cell.lineFraction = held ?? (hoveredCue == id ? span.map { $0.at / $0.length } : nil)
        // While the line is held the row reads where the pointer is; the cue plays on unmoved.
        let heldAt = held.flatMap { f in span.map { f * $0.length } }
        var leads = paused || state == .stopping || auditions || previewOnly
        var times: String?
        var left: String?
        var fraction = 0.0
        var counts = false
        if let p = store.shownProgress(id) {
            counts = true
            // A cue looping a slice with no end shows, as the cue list's Duration cell does, the time gone
            // through its passes, the time left in the pass and a bar for how far through the pass it is.
            let pass = cue.flatMap {
                LoopPass.of($0, p, fileDuration: store.mediaDurations[id]?.file, rate: store.playRate(id))
            }
            var elapsed = p.elapsed
            var remaining = pass.map { $0.length - $0.gone } ?? p.remaining
            var barGone = pass?.gone ?? elapsed
            if let heldAt, let span {
                elapsed = span.of == .pass ? elapsed - barGone + heldAt : heldAt
                barGone = heldAt
                remaining = span.length - heldAt
            }
            // A group with nothing left to count (past its shown length, or that length unknown)
            // stands at zero with all of it ahead; one with no shown length shows no times.
            let isGroup = cue?.kindType == "group"
            let length = store.shownTimes[id]?.length
            if isGroup, remaining == nil, let length {
                (elapsed, barGone, remaining) = (0, 0, length)
            }
            times = isGroup && length == nil ? nil : Self.timesText(elapsed: elapsed, remaining: remaining)
            left = times == nil ? nil : remaining.map { "-\(CueTime.running($0))" }
            let total = barGone + (remaining ?? 0)
            fraction = times != nil && remaining != nil && total > 0 ? min(1, barGone / total) : 0
        } else if state == .postWaiting || paused, let wait = store.waits[id]?[.postWait] {
            // The post-wait counts here, and says it is one, whether or not the row can be moved.
            (counts, leads) = (true, true)
            let length = wait.elapsed + wait.remaining
            let at = heldAt ?? wait.elapsed
            times = Self.timesText(elapsed: at, remaining: length - at)
            left = "-\(CueTime.running(length - at))"
            fraction = length > 0 ? min(1, max(0, at / length)) : 0
        }
        let lead = leads ? label : nil
        cell.times.show(
            counts ? [lead, times].compactMap { $0 }.joined(separator: "  ") : label,
            // A held row drops the word rather than a time: both say where the pointer is.
            brief: lead.flatMap { word in heldAt != nil ? times : left.map { "\(word)  \($0)" } })
        cell.bar.doubleValue = fraction
        cell.bar.fill = store.isLinkDown ? .secondaryLabelColor : paused ? MarkColour.caution : .systemGreen
        cell.stripe.layer?.backgroundColor =
            cue.flatMap { CueKindStyle.colours[CueKindStyle.shownColour(of: $0, played: store.played.contains(id))] }?
            .tint.cgColor
    }

    /// `elapsed` and, when the end is known, `-remaining`.
    static func timesText(elapsed: Double, remaining: Double?) -> String {
        guard let remaining else { return CueTime.running(elapsed) }
        return "\(CueTime.running(elapsed))  -\(CueTime.running(remaining))"
    }

    @objc private func pauseResumeClicked(_ sender: ActiveCueButton) {
        guard !sender.isUnderQuestion, let cue = sender.actionCue else { return }
        onCueAction?(store.cueStates[cue]?.state == .paused ? .resume(cue: cue) : .pause(cue: cue))
    }

    @objc private func panicClicked(_ sender: ActiveCueButton) {
        guard let cue = sender.actionCue else { return }
        // A cue's panic leaves its preview playing, so a row that is only a preview stops that.
        let previewOnly = store.previewing.contains(cue) && store.cueStates[cue]?.state.isActive != true
        onCueAction?(previewOnly ? .stopPreview(cue: cue) : .panicCue(cue: cue))
    }
}
