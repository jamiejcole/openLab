// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The effects of a cue as rows in the order the sound or the picture goes through them: a tick for on, a
/// button that opens the effect's window, its name, and a button that takes it off. A row is dragged up or down
/// by any part that is no button. The rows fill the width: a long name shortens, what is wrong with the effect
/// stays readable and the buttons whole. Where the controls of the chosen effect stand beside the list
/// (`chooses`) a press on a row chooses it, there is no button that opens a window, and the list is narrow: what
/// is wrong stands under the name. The effects of an output in the patch editor are tiles side by side in place
/// of rows.
@MainActor
final class EffectListView: NSView {
    struct Row: Hashable {
        var id: String
        var title: String
        /// The effect as a screen reader names it: with its output's name where several outputs' are on view.
        var spoken: String?
        var isOn: Bool
        /// Its window can be opened (one openLab has controls for).
        var canEdit = true
        /// Its box can be ticked.
        var canTick = true
        var canRemove = true
        /// What is wrong with it.
        var trouble: String?
    }

    enum Shape {
        /// One under the other, the full width each.
        case rows
        /// Side by side, the name under the buttons.
        case tiles
    }

    static let rowHeight: CGFloat = 28
    /// What a row grows by for what is wrong under its name.
    static let secondLine: CGFloat = 16
    /// A tile's height, its least width (its three buttons side by side) and its most.
    static let tileHeight: CGFloat = 46
    static let tileWidths: ClosedRange<CGFloat> = 104...168
    /// The line over tiles that are not used, with the room over it.
    static let unusedHeight: CGFloat = 18
    static let gap: CGFloat = 5
    static let inset: CGFloat = 5

    /// The middle of the area says this while there are no rows.
    let note = NSTextField(labelWithString: "")
    /// Over tiles that are not used now, which are dimmed: why.
    let unusedLabel = NSTextField(labelWithString: "")
    let shape: Shape
    /// What the identifiers of its rows' controls start with.
    fileprivate let prefix: String
    var onTick: ((String, Bool) -> Void)?
    var onEdit: ((String) -> Void)?
    var onRemove: ((String) -> Void)?
    /// The row dragged and its new place among the others.
    var onMove: ((String, Int) -> Void)?
    /// A drag of a row begins or ends.
    var onHold: ((Bool) -> Void)?
    var canReorder = true
    /// A press on a row chooses it: `onChoose` hears it, and `chosen` is drawn as chosen.
    let chooses: Bool
    var onChoose: ((String) -> Void)?
    var chosen: String? { didSet { if chosen != oldValue { rowViews.forEach(apply) } } }
    var isLocked = false {
        didSet {
            guard isLocked != oldValue else { return }
            if isLocked { letGo() }
            rowViews.forEach(apply)
        }
    }

    private(set) var rows: [Row] = []
    private(set) var rowViews: [EffectRowView] = []
    private let content = EffectRowsHolder()
    private let scroll: NSScrollView
    private var scrollTop: NSLayoutConstraint?
    /// How long the content is the way it scrolls.
    private var contentLength: NSLayoutConstraint?
    /// Where each row stands, from the top left.
    private var frames: [NSRect] = []
    /// The row to be brought into view once it is there.
    private var toReveal: String?

    init(shape: Shape = .rows, chooses: Bool = false, prefix: String = "effect") {
        self.shape = shape
        self.chooses = chooses
        self.prefix = prefix
        scroll = shape == .rows ? NSScrollView() : SidewaysScrollView()
        super.init(frame: .zero)
        content.owner = self
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = shape == .rows
        scroll.hasHorizontalScroller = shape == .tiles
        // A scroller that takes room of its own would leave too little for the tiles.
        if shape == .tiles { scroll.scrollerStyle = .overlay }
        scroll.autohidesScrollers = true
        scroll.documentView = content
        note.textColor = .secondaryLabelColor
        note.lineBreakMode = .byTruncatingTail
        note.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        unusedLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        unusedLabel.textColor = .secondaryLabelColor
        unusedLabel.lineBreakMode = .byTruncatingTail
        unusedLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        unusedLabel.isHidden = true
        for view in [scroll, note, unusedLabel] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        // As wide (tiles: as high) as what shows of it, whenever that changes: a row sized by hand from the
        // scroll view's width kept one it had before the list was laid out.
        content.translatesAutoresizingMaskIntoConstraints = false
        let clip = scroll.contentView
        let length = (shape == .rows ? content.heightAnchor : content.widthAnchor).constraint(equalToConstant: 0)
        contentLength = length
        let top = scroll.topAnchor.constraint(equalTo: topAnchor, constant: 1)
        scrollTop = top
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: clip.topAnchor),
            content.leadingAnchor.constraint(equalTo: clip.leadingAnchor),
            shape == .rows
                ? content.widthAnchor.constraint(equalTo: clip.widthAnchor)
                : content.heightAnchor.constraint(equalTo: clip.heightAnchor),
            length, top,
            unusedLabel.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            unusedLabel.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 4),
            unusedLabel.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -4),
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 1),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -1),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -1),
            note.centerXAnchor.constraint(equalTo: centerXAnchor),
            note.centerYAnchor.constraint(equalTo: centerYAnchor),
            note.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 8),
            note.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -8),
        ])
        setAX("\(prefix)-list", label: loc("inspector.tab.audioFx"))
        setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override func draw(_ dirtyRect: NSRect) {
        Self.drawOutline(of: self)
    }

    /// The line round a list, or round the controls beside one.
    static func drawOutline(of view: NSView) {
        NSBezierPath.clip(view.bounds)
        NSColor.separatorColor.setStroke()
        let outline = NSBezierPath(roundedRect: view.bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 4, yRadius: 4)
        outline.lineWidth = 1
        outline.stroke()
    }

    /// Shows `new`. A row keeps its views while its effect stays, so a click under way is not lost to a change
    /// elsewhere in the show; a drag of a row that has gone is let go. `unused`: why the effects are not used now,
    /// in short and in full.
    func show(_ new: [Row], empty: String, unused: (short: String, whole: String)? = nil) {
        let dims = unused != nil && !new.isEmpty
        unusedLabel.stringValue = unused?.short ?? ""
        unusedLabel.toolTip = unused?.whole
        unusedLabel.isHidden = !dims
        scrollTop?.constant = dims ? 1 + Self.unusedHeight : 1
        note.stringValue = empty
        note.isHidden = !new.isEmpty
        scroll.isHidden = new.isEmpty
        if let held = drag?.id, !new.contains(where: { $0.id == held }) { letGo() }
        rows = new
        var old = rowViews
        rowViews = new.map { row in
            if let i = old.firstIndex(where: { $0.row.id == row.id }) { return old.remove(at: i) }
            let view = EffectRowView()
            view.list = self
            content.addSubview(view)
            return view
        }
        for view in old { view.removeFromSuperview() }
        for (n, (view, row)) in zip(rowViews, new).enumerated() {
            view.row = row
            view.place = n + 1
            view.isDim = dims
            apply(view)
        }
        // Tab goes down the rows in their order.
        content.setAccessibilityChildren(rowViews)
        content.needsLayout = true
        placeRows()
    }

    /// Brings the row of the effect `id`, just added, wholly into view.
    func reveal(_ id: String) {
        toReveal = id
        content.needsLayout = true
        placeRows()
    }

    private func apply(_ view: EffectRowView) { view.apply(locked: isLocked) }

    override func layout() {
        super.layout()
        // The tiles share the list's width, which their content does not follow.
        if shape == .tiles { placeRows() }
    }

    /// Places the rows across the width there is now.
    fileprivate func placeRows() {
        frames = shape == .rows ? rowFrames() : tileFrames()
        let end = shape == .rows ? frames.last?.maxY : frames.last?.maxX
        let length = (end ?? 0) + Self.inset
        if contentLength?.constant != length { contentLength?.constant = length }
        for (view, frame) in zip(rowViews, frames) where view.frame != frame {
            view.frame = frame
            view.needsLayout = true
        }
        content.needsDisplay = true
        if let id = toReveal, let n = rows.firstIndex(where: { $0.id == id }), frames.indices.contains(n) {
            let row = frames[n].insetBy(
                dx: shape == .tiles ? -Self.inset : 0, dy: shape == .rows ? -Self.inset : 0)
            // Not before the content has grown to hold it.
            if row.height > 0, content.bounds.width >= row.maxX, content.bounds.height >= row.maxY {
                toReveal = nil
                content.scrollToVisible(row)
            }
        }
    }

    private func rowFrames() -> [NSRect] {
        let width = max(content.bounds.width - Self.inset * 2, 0)
        var top = Self.inset
        return rows.map { row in
            let height = Self.rowHeight + (chooses && row.trouble != nil ? Self.secondLine : 0)
            defer { top += height + Self.gap }
            return NSRect(x: Self.inset, y: top, width: width, height: height)
        }
    }

    /// The tiles share the width, and scroll where that leaves one less than its buttons take.
    private func tileFrames() -> [NSRect] {
        let room = scroll.contentSize.width - Self.inset * 2 + Self.gap
        let share = (room / CGFloat(max(rows.count, 1)) - Self.gap).rounded(.down)
        let width = share.clamped(to: Self.tileWidths)
        let top = max(((scroll.contentSize.height - Self.tileHeight) / 2).rounded(), 0)
        return rows.indices.map { n in
            NSRect(
                x: Self.inset + CGFloat(n) * (width + Self.gap), y: top, width: width, height: Self.tileHeight)
        }
    }

    // MARK: Dragging a row

    /// Where the event is along the rows.
    private func along(_ event: NSEvent) -> CGFloat {
        let at = content.convert(event.locationInWindow, from: nil)
        return shape == .rows ? at.y : at.x
    }

    private struct Drag {
        let id: String
        let from: CGFloat
        /// The gap between rows the row would go to; nil until the press has moved.
        var gap: Int?
    }
    private var drag: Drag?
    var isDragging: Bool { drag != nil }

    fileprivate func choose(_ view: EffectRowView) { if chooses { onChoose?(view.row.id) } }

    fileprivate func pressed(_ view: EffectRowView, with event: NSEvent) {
        choose(view)
        guard !isLocked, canReorder, rows.count > 1 else { return }
        drag = Drag(id: view.row.id, from: along(event), gap: nil)
        onHold?(true)
    }

    fileprivate func dragged(with event: NSEvent) {
        guard var drag else { return }
        let at = along(event)
        guard drag.gap != nil || abs(at - drag.from) > 3 else { return }
        drag.gap = frames.firstIndex { at < (shape == .rows ? $0.midY : $0.midX) } ?? frames.count
        self.drag = drag
        content.autoscroll(with: event)
        showDrag()
    }

    fileprivate func released() {
        guard let drag else { return }
        self.drag = nil
        showDrag()
        if let gap = drag.gap, let from = rows.firstIndex(where: { $0.id == drag.id }), gap != from, gap != from + 1 {
            onMove?(drag.id, gap > from ? gap - 1 : gap)
        }
        onHold?(false)
    }

    /// Drops the drag of a row: the row stays where it is.
    func letGo() {
        guard drag != nil else { return }
        drag = nil
        showDrag()
        onHold?(false)
    }

    private func showDrag() {
        for view in rowViews { view.isHeld = drag?.gap != nil && view.row.id == drag?.id }
        content.needsDisplay = true
    }

    /// Where the line that shows the row's new place is drawn.
    fileprivate var dropLine: NSRect? {
        guard let gap = drag?.gap else { return nil }
        let last = frames.last ?? .zero
        let isAfter = !frames.indices.contains(gap)
        if shape == .tiles {
            let x = (isAfter ? last.maxX + Self.gap : frames[gap].minX) - Self.gap / 2
            return NSRect(x: max(x - 1, 1), y: last.minY, width: 2, height: last.height)
        }
        let y = (isAfter ? last.maxY + Self.gap : frames[gap].minY) - Self.gap / 2
        return NSRect(x: Self.inset, y: max(y - 1, 1), width: max(content.bounds.width - Self.inset * 2, 0), height: 2)
    }
}

extension EffectListView.Row {
    /// The row of `effect`; `owner` is the output it is on.
    init(_ effect: CueEffect, catalogue: EffectCatalogue?, owner: PatchPlace? = nil) {
        let known = catalogue?.spec(effect.kind) != nil
        self.init(
            id: effect.id, title: effect.title,
            spoken: owner.map { String(format: loc("effect.ofOutput"), effect.title, $0.spoken) }, isOn: effect.isOn,
            canEdit: known, trouble: known ? nil : loc("effect.missing"))
    }
}

/// Scrolls sideways only: a wheel turned up or down is for the page it is in.
private final class SidewaysScrollView: NSScrollView {
    override func scrollWheel(with event: NSEvent) {
        if abs(event.scrollingDeltaY) > abs(event.scrollingDeltaX) {
            nextResponder?.scrollWheel(with: event)
        } else {
            super.scrollWheel(with: event)
        }
    }
}

/// Holds the rows, top down, and draws the line where a dragged one would go.
private final class EffectRowsHolder: NSView {
    weak var owner: EffectListView?
    nonisolated override var isFlipped: Bool { true }

    override func layout() {
        super.layout()
        owner?.placeRows()
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let line = owner?.dropLine else { return }
        NSBezierPath.clip(bounds)
        NSColor.controlAccentColor.setFill()
        line.fill()
    }
}

/// One effect's row.
@MainActor
final class EffectRowView: NSView {
    weak var list: EffectListView?
    var row = EffectListView.Row(id: "", title: "", isOn: true)
    /// Its place in the list, from 1, which its controls' identifiers end with.
    var place = 1
    let check = NSButton(checkboxWithTitle: "", target: nil, action: nil)
    let edit = NSButton(title: loc("effect.edit"), target: nil, action: nil)
    let name = NSTextField(labelWithString: "")
    /// What is wrong with the effect.
    let trouble = NSTextField(labelWithString: "")
    let remove = NSButton(title: "", target: nil, action: nil)
    var isHeld = false {
        didSet {
            alphaValue = isHeld ? 0.5 : 1
        }
    }
    /// The effect is not used now.
    var isDim = false

    init() {
        super.init(frame: .zero)
        check.target = self
        check.action = #selector(ticked)
        check.imagePosition = .imageOnly
        edit.target = self
        edit.action = #selector(editClicked)
        edit.controlSize = .small
        edit.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        remove.target = self
        remove.action = #selector(removeClicked)
        remove.isBordered = false
        remove.imagePosition = .imageOnly
        remove.image = Icon.fieldClear.image(loc("effect.remove"))
        remove.contentTintColor = .secondaryLabelColor
        name.font = .systemFont(ofSize: NSFont.systemFontSize)
        trouble.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        trouble.textColor = MarkColour.caution
        for label in [name, trouble] {
            label.lineBreakMode = .byTruncatingTail
            label.usesSingleLineMode = true
        }
        for view in [check, edit, name, trouble, remove] as [NSView] { addSubview(view) }
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    func apply(locked: Bool) {
        name.stringValue = row.title
        name.textColor = row.canEdit && !isDim ? .labelColor : .secondaryLabelColor
        trouble.stringValue = row.trouble ?? ""
        trouble.isHidden = row.trouble == nil
        check.state = row.isOn ? .on : .off
        check.isEnabled = !locked && row.canTick
        // A locked effect's window still opens, to be read.
        edit.isEnabled = row.canEdit
        edit.isHidden = list?.chooses == true
        setAccessibilitySelected(isChosen)
        needsDisplay = true
        remove.isEnabled = !locked
        remove.isHidden = !row.canRemove
        let spoken = row.spoken ?? row.title
        let id = "\(list?.prefix ?? "effect")-row"
        setAX("\(id)-\(place)", label: spoken)
        check.setAX("\(id)-on-\(place)", label: String(format: loc("effect.row.on"), spoken))
        edit.setAX("\(id)-edit-\(place)", label: String(format: loc("effect.row.edit"), spoken))
        remove.setAX("\(id)-remove-\(place)", label: String(format: loc("effect.row.remove"), spoken))
        remove.toolTip = loc("effect.remove")
        setAccessibilityHelp(row.trouble)
        needsLayout = true
    }

    /// The buttons keep their sizes, then what is wrong its words; the name has the room left. In a tile the name
    /// has a line of its own and comes first.
    override func layout() {
        super.layout()
        let isTile = list?.shape == .tiles
        let side: CGFloat = isTile ? 6 : 8
        // The first line, at the top of a row that may have a second.
        let line = NSRect(
            x: side, y: bounds.height - EffectListView.rowHeight, width: max(bounds.width - side * 2, 0),
            height: EffectListView.rowHeight)
        var left = line.minX
        for button in [check, edit] where !button.isHidden { left = put(button, at: left, in: line) + side }
        var end = line.maxX
        if !remove.isHidden {
            end -= remove.intrinsicContentSize.width
            _ = put(remove, at: end, in: line)
            end -= side
        }
        // The middle of the name's line.
        var middle = line.midY
        if isTile {
            left = line.minX
            end = line.maxX
            middle = 12
        }
        var room = max(end - left, 0)
        let natural = ceil(name.intrinsicContentSize.width)
        if !trouble.isHidden {
            let words = trouble.intrinsicContentSize
            if list?.chooses == true {
                trouble.frame = NSRect(x: line.minX, y: 5, width: line.width, height: words.height)
            } else {
                let least = isTile ? max(room - natural - 8, 0) : room
                let width = min(ceil(words.width), least)
                if !isTile { room = max(room - width - 8, 0) }
                trouble.frame = trouble.frame(
                    forAlignmentRect: NSRect(
                        x: left + min(natural, room) + 8, y: (middle - words.height / 2).rounded(), width: width,
                        height: words.height))
            }
            trouble.toolTip =
                trouble.alignmentRect(forFrame: trouble.frame).width < words.width ? row.trouble : nil
        }
        let height = name.intrinsicContentSize.height
        // A label's own size leaves out the margin its text is drawn within.
        name.frame = name.frame(
            forAlignmentRect: NSRect(
                x: left, y: (middle - height / 2).rounded(), width: min(natural, room), height: height))
        name.toolTip = natural > room ? row.title : nil
        // What is wrong may be cut to nothing in a tile.
        toolTip = isTile ? row.trouble.map { "\(row.title) \u{2013} \($0)" } : nil
    }

    /// Puts `button` at its own size from `x`, in the middle of `line`; gives where it ends.
    private func put(_ button: NSButton, at x: CGFloat, in line: NSRect) -> CGFloat {
        let size = button.intrinsicContentSize
        button.frame = button.frame(
            forAlignmentRect: NSRect(
                x: x, y: (line.midY - size.height / 2).rounded(), width: size.width, height: size.height))
        return x + size.width
    }

    private var isChosen: Bool { list?.chooses == true && list?.chosen == row.id }

    override func accessibilityPerformPress() -> Bool {
        guard list?.chooses == true, !isUnderQuestion else { return false }
        list?.choose(self)
        return true
    }

    /// A press on the name is a press on the row.
    override func hitTest(_ point: NSPoint) -> NSView? {
        let hit = super.hitTest(point)
        return hit is NSButton ? hit : (hit == nil ? nil : self)
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) { list?.pressed(self, with: event) }
    override func mouseDragged(with event: NSEvent) { list?.dragged(with: event) }
    override func mouseUp(with event: NSEvent) { list?.released() }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        let shape = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 4, yRadius: 4)
        NSGradient(
            starting: NSColor.labelColor.withAlphaComponent(0.12), ending: NSColor.labelColor.withAlphaComponent(0.06)
        )?.draw(in: shape, angle: -90)
        if isChosen {
            NSColor.controlAccentColor.withAlphaComponent(0.35).setFill()
            shape.fill()
        }
        (isChosen ? NSColor.controlAccentColor : NSColor.labelColor.withAlphaComponent(0.18)).setStroke()
        shape.lineWidth = 1
        shape.stroke()
    }

    @objc private func ticked() { list?.onTick?(row.id, check.state == .on) }
    @objc private func editClicked() { list?.onEdit?(row.id) }
    @objc private func removeClicked() { list?.onRemove?(row.id) }
}
