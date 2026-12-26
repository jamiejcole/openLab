// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// What one tile of a cart shows, filled by the cue list from the store. An empty tile has no `id`.
struct CartTileContent {
    var id: ModelID?
    /// Number and name as the row menu's title reads them ("27 · Name").
    var title = ""
    var tint: NSColor?
    var kindIcon: NSImage?
    var stateIcon: NSImage?
    var stateTint: NSColor?
    var stateLabel = ""
    /// The tile in words (`spokenRow`), asked for only by a screen reader.
    var spoken: (() -> String)?
    /// The broken mark's reason (the tile's tooltip names it); nil: not broken.
    var broken: String?
    /// The Duration column's text: the cue's duration, or while it runs the time gone.
    var time = ""
    var progress: (fraction: Double, colour: NSColor)?
    var armed = true
    var selected = false
}

/// How large a cart's tiles are (`settings.cart_tile_size`, the three sizes of QLab 5's Display setting). The
/// columns share the width the view has down to `minWidth` each; the rows keep `height`.
extension RowSize {
    var tileHeight: CGFloat {
        switch self {
        case .small: return 56
        case .medium: return 110
        case .large: return 160
        }
    }
    var tileMinWidth: CGFloat {
        switch self {
        case .small: return 104
        case .medium: return 150
        case .large: return 220
        }
    }
    var tileFont: CGFloat {
        switch self {
        case .small: return 11
        case .medium: return 13
        case .large: return 17
        }
    }
    var tileButton: CGFloat {
        switch self {
        case .small: return 16
        case .medium: return 22
        case .large: return 28
        }
    }
}

/// The grid of a cart (CL-04): one `CartTileView` per tile, row by row, the tiles filling the width they are
/// given and scrolling past it. It draws what the cue list hands it and reports presses, the start button,
/// menus and drops back; the cue list decides what they do.
final class CartGridView: NSView, NSDraggingSource {
    static let inset: CGFloat = 6
    static let gap: CGFloat = 6

    private(set) var grid = CartGrid(rows: 4, columns: 4)
    private(set) var size: RowSize = .medium
    private(set) var tiles: [CartTileView] = []
    /// The tile the operator chose that holds no cue (a click or right-click on it): where Paste and a new
    /// cue go. Drawn with the selection's outline.
    var chosenEmpty: CartPosition? {
        didSet {
            guard chosenEmpty != oldValue else { return }
            for tile in tiles { tile.isChosen = tile.position == chosenEmpty }
        }
    }
    /// Show Mode: no drag starts and nothing is dropped; the start buttons still fire.
    var isLocked = false

    /// A press on a tile's body (not its start button), with the press's modifier keys.
    var onPress: ((CartPosition, NSEvent.ModifierFlags) -> Void)?
    /// The start button went down on the cue, and came up.
    var onStart: ((ModelID) -> Void)?
    var onRelease: ((ModelID) -> Void)?
    /// The menu a right-click on a tile opens (a cue's or an empty tile's).
    var menuFor: ((CartPosition) -> NSMenu?)?
    /// A cue of this cart dragged to an empty tile.
    var onMoveCue: ((ModelID, CartPosition) -> Void)?
    /// A cue type from the toolbar dropped on an empty tile.
    var onDropKind: ((NewCueKind, CartPosition) -> Void)?
    /// Files from Finder dropped on an empty tile.
    var onDropFiles: (([URL], CartPosition) -> Void)?
    /// The tile a drag over the grid would land on, outlined while it is.
    private var dropTile: CartPosition? {
        didSet {
            guard dropTile != oldValue else { return }
            for tile in tiles { tile.isDropTarget = tile.position == dropTile }
        }
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
        setAX("cart-grid", label: loc("cart.grid.label"))
        registerForDraggedTypes([CueListViewController.dragType, CueToolbarView.dragType, .fileURL])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    nonisolated override var isFlipped: Bool { true }

    /// Shows `grid` at `size`, its tiles filled by `content` (row-major, rows times columns long).
    func show(grid: CartGrid, size: RowSize, content: [CartTileContent]) {
        let rebuilt = grid != self.grid || tiles.count != grid.rows * grid.columns
        if rebuilt {
            self.grid = grid
            for tile in tiles { tile.removeFromSuperview() }
            tiles = (0..<(grid.rows * grid.columns)).map { i in
                let tile = CartTileView(position: CartPosition(row: i / grid.columns + 1, column: i % grid.columns + 1))
                tile.grid = self
                addSubview(tile)
                return tile
            }
            if let chosen = chosenEmpty, chosen.row > grid.rows || chosen.column > grid.columns { chosenEmpty = nil }
        }
        let resized = size != self.size
        self.size = size
        for (tile, c) in zip(tiles, content) {
            tile.size = size
            tile.content = c
            tile.isChosen = tile.position == chosenEmpty
        }
        if rebuilt || resized { fit() }
    }

    /// Redraws the tiles of `ids` with new content (a runtime change), nothing else.
    func refresh(_ content: [ModelID: CartTileContent]) {
        for tile in tiles { if let id = tile.content.id, let c = content[id] { tile.content = c } }
    }

    func tile(at position: CartPosition) -> CartTileView? {
        guard (1...grid.rows).contains(position.row), (1...grid.columns).contains(position.column) else { return nil }
        let i = (position.row - 1) * grid.columns + position.column - 1
        return tiles.indices.contains(i) ? tiles[i] : nil
    }

    /// The tile under `point` (this view's coordinates), nil in a gap or the margin.
    func position(at point: NSPoint) -> CartPosition? {
        tiles.first { $0.frame.contains(point) }?.position
    }

    /// Lays the tiles out for the scroll view's visible width: the columns share it, down to the size's
    /// least width (then the grid scrolls sideways); rows keep their height (it scrolls down) unless one row does not fit the height.
    func fit() {
        guard let clip = enclosingScrollView?.contentView else { return }
        let room = clip.bounds.width
        let columns = CGFloat(grid.columns)
        let rows = CGFloat(grid.rows)
        let width = max(
            size.tileMinWidth, ((room - 2 * Self.inset - Self.gap * (columns - 1)) / columns).rounded(.down))
        // A view too short for one row of tiles shrinks them (to the small size's height) rather than cut the row.
        let height = max(RowSize.small.tileHeight, min(size.tileHeight, clip.bounds.height - 2 * Self.inset))
        for tile in tiles {
            let x = Self.inset + CGFloat(tile.position.column - 1) * (width + Self.gap)
            let y = Self.inset + CGFloat(tile.position.row - 1) * (height + Self.gap)
            tile.frame = NSRect(x: x, y: y, width: width, height: height)
        }
        let needed = NSSize(
            width: 2 * Self.inset + columns * width + (columns - 1) * Self.gap,
            height: 2 * Self.inset + rows * height + (rows - 1) * Self.gap)
        setFrameSize(NSSize(width: max(needed.width, room), height: max(needed.height, clip.bounds.height)))
    }

    // MARK: Dragging a tile

    private var dragFrom: (tile: CartTileView, at: NSPoint)?

    func tilePressed(_ tile: CartTileView, _ event: NSEvent) {
        onPress?(tile.position, event.modifierFlags)
        dragFrom = tile.content.id != nil && !isLocked ? (tile, event.locationInWindow) : nil
    }

    func tileDragged(_ tile: CartTileView, _ event: NSEvent) {
        guard let from = dragFrom, from.tile === tile, let id = tile.content.id else { return }
        let moved = hypot(event.locationInWindow.x - from.at.x, event.locationInWindow.y - from.at.y)
        guard moved > 4 else { return }
        dragFrom = nil
        let item = NSPasteboardItem()
        item.setString(id.raw, forType: CueListViewController.dragType)
        let dragging = NSDraggingItem(pasteboardWriter: item)
        let picture = tile.bitmapImageRepForCachingDisplay(in: tile.bounds).map { rep -> NSImage in
            tile.cacheDisplay(in: tile.bounds, to: rep)
            let image = NSImage(size: tile.bounds.size)
            image.addRepresentation(rep)
            return image
        }
        dragging.setDraggingFrame(tile.bounds, contents: picture)
        tile.beginDraggingSession(with: [dragging], event: event, source: self)
    }

    func tileReleased() { dragFrom = nil }

    func draggingSession(
        _ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext
    ) -> NSDragOperation {
        context == .withinApplication ? .move : []
    }

    // MARK: Drops

    enum Dropped {
        case cue(ModelID)
        case kind(NewCueKind)
        case files([URL])
    }

    private func dropped(_ info: NSDraggingInfo) -> Dropped? {
        let pb = info.draggingPasteboard
        if let raw = pb.string(forType: CueListViewController.dragType) { return .cue(ModelID(raw)) }
        if let raw = pb.string(forType: CueToolbarView.dragType), let kind = NewCueKind(rawValue: raw) {
            return .kind(kind)
        }
        let urls = pb.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
        return urls.isEmpty ? nil : .files(urls)
    }

    /// The tile a drop at the dragging point would go to: an empty one, and for a cue one of this cart's.
    /// An occupied tile takes nothing (no swap, no file replaced).
    private func target(_ info: NSDraggingInfo) -> (CartPosition, Dropped)? {
        guard let what = dropped(info), let at = position(at: convert(info.draggingLocation, from: nil)),
            accepts(what, at: at)
        else { return nil }
        // A tile is moved, never copied: with Option held it goes nowhere.
        if case .cue = what, !info.draggingSourceOperationMask.contains(.move) { return nil }
        return (at, what)
    }

    /// Whether `what` may be dropped on the tile at `at`: an empty tile of an unlocked cart; a cue only one of
    /// this cart's, files only when one is media or a folder.
    func accepts(_ what: Dropped, at: CartPosition) -> Bool {
        guard !isLocked, let tile = tile(at: at), tile.content.id == nil else { return false }
        switch what {
        case .cue(let id): return tiles.contains { $0.content.id == id }
        case .files(let urls): return !CueEditor.droppable(urls).isEmpty
        case .kind: return true
        }
    }

    /// Drops `what` on the tile at `at` when it is taken there, as a drag released over it does.
    @discardableResult
    func drop(_ what: Dropped, at: CartPosition) -> Bool {
        guard accepts(what, at: at) else { return false }
        switch what {
        case .cue(let id): onMoveCue?(id, at)
        case .kind(let kind): onDropKind?(kind, at)
        case .files(let urls): onDropFiles?(urls, at)
        }
        return true
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation { draggingUpdated(sender) }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard let (at, what) = target(sender) else {
            dropTile = nil
            return []
        }
        dropTile = at
        if case .cue = what { return .move }
        return .copy
    }

    override func draggingExited(_ sender: NSDraggingInfo?) { dropTile = nil }

    override func draggingEnded(_ sender: NSDraggingInfo) { dropTile = nil }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        defer { dropTile = nil }
        guard let (at, what) = target(sender) else { return false }
        return drop(what, at: at)
    }

    override func draw(_ dirtyRect: NSRect) {
        NSColor.controlBackgroundColor.setFill()
        dirtyRect.fill()
    }
}

/// The scroll view that holds a cart's grid: it lays the grid out again whenever its size changes.
final class CartScrollView: NSScrollView {
    override func tile() {
        super.tile()
        (documentView as? CartGridView)?.fit()
    }
}

/// One tile of a cart: empty, or a cue's number, name, colour, type, state, time and progress, with the start
/// button at its upper right (a broken cue's red mark in its place, the reason in the tooltip).
final class CartTileView: NSView {
    let position: CartPosition
    weak var grid: CartGridView?
    let startButton = CartStartButton()
    let brokenMark = NSImageView()
    var size: RowSize = .medium { didSet { if size != oldValue { placeControls() } } }
    var content = CartTileContent() {
        didSet {
            let id = content.id
            startButton.isHidden = id == nil || content.broken != nil
            brokenMark.isHidden = id == nil || content.broken == nil
            brokenMark.toolTip = content.broken
            toolTip = content.broken.map { "\(content.title)\n\($0)" }
            startButton.cueTitle = content.title
            needsDisplay = true
        }
    }
    var isChosen = false { didSet { if isChosen != oldValue { needsDisplay = true } } }

    override func accessibilityLabel() -> String? {
        if content.id != nil, let spoken = content.spoken { return spoken() }
        return String(format: loc("cart.tile.empty"), String(position.row), String(position.column))
    }

    override func isAccessibilitySelected() -> Bool { content.id == nil ? isChosen : content.selected }

    var isDropTarget = false { didSet { if isDropTarget != oldValue { needsDisplay = true } } }

    init(position: CartPosition) {
        self.position = position
        super.init(frame: .zero)
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
        setAccessibilityIdentifier("cart-tile-\(position.row)-\(position.column)")
        startButton.setAccessibilityIdentifier("cart-tile-start-\(position.row)-\(position.column)")
        startButton.onPress = { [weak self] in
            if let id = self?.content.id { self?.grid?.onStart?(id) }
        }
        startButton.onRelease = { [weak self] in
            if let id = self?.content.id { self?.grid?.onRelease?(id) }
        }
        brokenMark.image = Icon.stateBroken.image(loc("cue.state.broken"), compact: true)
        brokenMark.contentTintColor = .systemRed
        brokenMark.imageScaling = .scaleProportionallyUpOrDown
        brokenMark.setAccessibilityIdentifier("cart-tile-broken-\(position.row)-\(position.column)")
        for v in [startButton, brokenMark] as [NSView] {
            v.isHidden = true
            addSubview(v)
        }
        placeControls()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    nonisolated override var isFlipped: Bool { true }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        placeControls()
    }

    private static let margin: CGFloat = 8

    private func placeControls() {
        let side = size.tileButton
        let rect = NSRect(x: bounds.width - Self.margin - side, y: Self.margin - 2, width: side, height: side)
        startButton.frame = rect
        brokenMark.frame = rect.insetBy(dx: 2, dy: 2)
    }

    override func mouseDown(with event: NSEvent) {
        if event.modifierFlags.contains(.control) {
            super.mouseDown(with: event)  // the menu
            return
        }
        grid?.tilePressed(self, event)
    }

    override func mouseDragged(with event: NSEvent) { grid?.tileDragged(self, event) }

    override func mouseUp(with event: NSEvent) { grid?.tileReleased() }

    override func menu(for event: NSEvent) -> NSMenu? { grid?.menuFor?(position) }

    override func accessibilityPerformPress() -> Bool {
        guard !isUnderQuestion else { return false }
        grid?.onPress?(position, [])
        return true
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        let body = bounds.insetBy(dx: 1.5, dy: 1.5)
        let shape = NSBezierPath(roundedRect: body, xRadius: 5, yRadius: 5)
        // The label colour is white on a dark window and black on a light one: a fill of it at a low strength
        // lifts the tile off the grid's background in either.
        let ink = NSColor.labelColor
        let outlined = content.selected || isChosen || isDropTarget
        guard content.id != nil else {
            ink.withAlphaComponent(0.05).setFill()
            shape.fill()
            if outlined { stroke(shape, NSColor.selectedContentBackgroundColor, width: 2) }
            return
        }
        ink.withAlphaComponent(content.selected ? 0.24 : 0.13).setFill()
        shape.fill()
        if let tint = content.tint {
            tint.withAlphaComponent(content.selected ? 0.6 : 0.45).setFill()
            shape.fill()
        }
        if let progress = content.progress {
            let bar = NSRect(x: body.minX + 3, y: body.maxY - 7, width: (body.width - 6), height: 4)
            progress.colour.withAlphaComponent(0.3).setFill()
            NSBezierPath(roundedRect: bar, xRadius: 2, yRadius: 2).fill()
            progress.colour.setFill()
            let done = NSRect(
                x: bar.minX, y: bar.minY, width: bar.width * CGFloat(min(max(progress.fraction, 0), 1)),
                height: bar.height)
            NSBezierPath(roundedRect: done, xRadius: 2, yRadius: 2).fill()
        }
        if outlined {
            stroke(shape, NSColor.selectedContentBackgroundColor, width: 3)
        } else {
            stroke(shape, ink.withAlphaComponent(content.progress == nil ? 0.35 : 0.6), width: 2)
        }
        let text = ink.withAlphaComponent(content.armed ? 1 : 0.5)
        let font = NSFont.systemFont(ofSize: size.tileFont, weight: .semibold)
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byWordWrapping
        let titleRect = NSRect(
            x: body.minX + Self.margin, y: body.minY + Self.margin - 3,
            width: max(0, startButton.frame.minX - body.minX - Self.margin - 6),
            height: max(0, body.height - Self.margin - 4 - (size.tileButton + 6)))
        // A long name wraps inside the tile and is cut at the last line that fits, never drawn over the
        // tile's lower row or past its edge.
        (content.title as NSString).draw(
            with: titleRect, options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine],
            attributes: [.font: font, .foregroundColor: text, .paragraphStyle: paragraph])
        let side = min(16, size.tileButton - 2)
        var x = body.minX + Self.margin
        let y = body.maxY - Self.margin - side - (content.progress == nil ? 0 : 4)
        for (image, tint) in [(content.kindIcon, text), (content.stateIcon, content.stateTint ?? text)] {
            guard let image else { continue }
            drawTemplate(image, in: NSRect(x: x, y: y, width: side, height: side), tint: tint)
            x += side + 4
        }
        if !content.time.isEmpty {
            let attrs: [NSAttributedString.Key: Any] = [
                .font: NSFont.monospacedDigitSystemFont(ofSize: max(10, size.tileFont - 1), weight: .regular),
                .foregroundColor: text,
            ]
            let s = content.time as NSString
            let w = s.size(withAttributes: attrs)
            if body.maxX - Self.margin - w.width > x {
                s.draw(
                    at: NSPoint(x: body.maxX - Self.margin - w.width, y: y + (side - w.height) / 2),
                    withAttributes: attrs)
            }
        }
    }

    private func stroke(_ shape: NSBezierPath, _ colour: NSColor, width: CGFloat) {
        colour.setStroke()
        shape.lineWidth = width
        shape.stroke()
    }

    /// A template image drawn in `tint`.
    private func drawTemplate(_ image: NSImage, in rect: NSRect, tint: NSColor) {
        let tinted = NSImage(size: rect.size, flipped: false) { r in
            image.draw(in: r)
            tint.set()
            r.fill(using: .sourceAtop)
            return true
        }
        tinted.draw(in: rect, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
    }
}

/// A tile's start button: a press starts the tile's cue and its release is reported, for a cue whose second
/// trigger acts on release (QLab 5, manual p. 128). A round button with a play mark, drawn in the label
/// colour so it reads on a light or dark window.
final class CartStartButton: NSView {
    var onPress: (() -> Void)?
    var onRelease: (() -> Void)?
    /// The cue it starts, which a screen reader names it by.
    var cueTitle = ""
    private var down = false { didSet { needsDisplay = true } }

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAccessibilityElement(true)
        setAccessibilityRole(.button)
        toolTip = loc("cart.tile.start")
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    nonisolated override var isFlipped: Bool { true }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        down = true
        onPress?()
    }

    override func mouseUp(with event: NSEvent) {
        guard down else { return }
        down = false
        onRelease?()
    }

    override func accessibilityPerformPress() -> Bool {
        guard !isUnderQuestion else { return false }
        onPress?()
        onRelease?()
        return true
    }

    override func accessibilityLabel() -> String? { String(format: loc("cart.tile.start.cue"), cueTitle) }

    override func draw(_ dirtyRect: NSRect) {
        let circle = NSBezierPath(ovalIn: bounds.insetBy(dx: 1, dy: 1))
        NSColor.labelColor.withAlphaComponent(down ? 0.7 : 1).setFill()
        circle.fill()
        let r = bounds.insetBy(dx: bounds.width * 0.32, dy: bounds.height * 0.28)
        let play = NSBezierPath()
        play.move(to: NSPoint(x: r.minX + r.width * 0.12, y: r.minY))
        play.line(to: NSPoint(x: r.maxX, y: r.midY))
        play.line(to: NSPoint(x: r.minX + r.width * 0.12, y: r.maxY))
        play.close()
        NSColor.windowBackgroundColor.setFill()
        play.fill()
    }
}
