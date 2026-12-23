// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The effects of a cue as rows in the order the sound goes through them: a tick for on, a button that opens
/// the effect's window, its name, and a button that takes it off. A row is dragged up or down by any part that
/// is no button. The rows fill the width: a long name shortens, the buttons stay. The effects of an output in the
/// patch editor are tiles side by side in place of rows.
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
        /// What is wrong with it, shown after the name.
        var trouble: String?
    }

    enum Shape {
        /// One under the other, the full width each.
        case rows
        /// Side by side, the name under the buttons.
        case tiles
    }

    static let rowHeight: CGFloat = 28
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
    var isLocked = false { didSet { if isLocked != oldValue { if isLocked { letGo() }; rowViews.forEach(apply) } } }

    private(set) var rows: [Row] = []
    private(set) var rowViews: [EffectRowView] = []
    private let content = EffectRowsHolder()
    private let scroll: NSScrollView
    private var scrollTop: NSLayoutConstraint?

    init(shape: Shape = .rows, prefix: String = "effect") {
        self.shape = shape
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
        let top = scroll.topAnchor.constraint(equalTo: topAnchor, constant: 1)
        scrollTop = top
        NSLayoutConstraint.activate([
            top,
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
        NSBezierPath.clip(bounds)
        NSColor.separatorColor.setStroke()
        let outline = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 4, yRadius: 4)
        outline.lineWidth = 1
        outline.stroke()
    }

    override func layout() {
        super.layout()
        placeRows()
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
            let view = EffectRowView(shape: shape)
            view.list = self
            content.addSubview(view)
            return view
        }
        old.forEach { $0.removeFromSuperview() }
        for (n, (view, row)) in zip(rowViews, new).enumerated() {
            view.row = row
            view.place = n + 1
            view.isDim = dims
            apply(view)
        }
        // Tab goes down the rows in their order.
        content.setAccessibilityChildren(rowViews)
        needsLayout = true
        placeRows()
    }

    private func apply(_ view: EffectRowView) { view.apply(locked: isLocked) }

    private func placeRows() {
        if shape == .tiles { return placeTiles() }
        let width = scroll.contentSize.width
        let height = Self.inset * 2 + CGFloat(rows.count) * (Self.rowHeight + Self.gap) - Self.gap
        content.frame = NSRect(x: 0, y: 0, width: width, height: max(height, scroll.contentSize.height))
        for (n, view) in rowViews.enumerated() {
            view.frame = NSRect(
                x: Self.inset, y: Self.inset + CGFloat(n) * (Self.rowHeight + Self.gap),
                width: max(width - Self.inset * 2, 0), height: Self.rowHeight)
        }
        content.needsDisplay = true
    }

    /// The width of a tile and of the gap after it: the tiles share the width, and scroll where that leaves one
    /// less than its buttons take.
    private var tileStep: CGFloat {
        let room = scroll.contentSize.width - Self.inset * 2 + Self.gap
        let share = (room / CGFloat(max(rows.count, 1)) - Self.gap).rounded(.down)
        return share.clamped(to: Self.tileWidths) + Self.gap
    }

    private func placeTiles() {
        let step = tileStep
        let height = scroll.contentSize.height
        let width = Self.inset * 2 + CGFloat(rows.count) * step - Self.gap
        content.frame = NSRect(x: 0, y: 0, width: max(width, scroll.contentSize.width), height: height)
        for (n, view) in rowViews.enumerated() {
            view.frame = NSRect(
                x: Self.inset + CGFloat(n) * step, y: ((height - Self.tileHeight) / 2).rounded(),
                width: step - Self.gap, height: Self.tileHeight)
        }
        content.needsDisplay = true
    }

    // MARK: Dragging a row

    /// Where the event is along the rows, and how far one is from the next.
    private func along(_ event: NSEvent) -> CGFloat {
        let at = content.convert(event.locationInWindow, from: nil)
        return shape == .rows ? at.y : at.x
    }
    private var step: CGFloat { shape == .rows ? Self.rowHeight + Self.gap : tileStep }

    private struct Drag {
        let id: String
        let from: CGFloat
        /// The gap between rows the row would go to; nil until the press has moved.
        var gap: Int?
    }
    private var drag: Drag?
    var isDragging: Bool { drag != nil }

    fileprivate func pressed(_ view: EffectRowView, with event: NSEvent) {
        guard !isLocked, canReorder, rows.count > 1 else { return }
        drag = Drag(id: view.row.id, from: along(event), gap: nil)
        onHold?(true)
    }

    fileprivate func dragged(with event: NSEvent) {
        guard var drag else { return }
        let at = along(event)
        guard drag.gap != nil || abs(at - drag.from) > 3 else { return }
        drag.gap = Int(((at - Self.inset) / step).rounded()).clamped(to: 0...rows.count)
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
        let at = Self.inset + CGFloat(gap) * step - Self.gap / 2
        if shape == .tiles {
            let tile = rowViews.first?.frame ?? .zero
            return NSRect(x: max(at - 1, 1), y: tile.minY, width: 2, height: tile.height)
        }
        return NSRect(x: Self.inset, y: max(at - 1, 1), width: max(content.bounds.width - Self.inset * 2, 0), height: 2)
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
    let remove = NSButton(title: "", target: nil, action: nil)
    var isHeld = false {
        didSet {
            alphaValue = isHeld ? 0.5 : 1
        }
    }
    /// The effect is not used now.
    var isDim = false

    init(shape: EffectListView.Shape) {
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
        name.lineBreakMode = .byTruncatingTail
        name.usesSingleLineMode = true
        name.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        name.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let isTile = shape == .tiles
        // A tile has its name on a line of its own; the room it leaves on the first keeps the button at its end.
        let spare = NSView()
        spare.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        spare.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let stack = NSStackView(views: [check, edit, isTile ? spare : name, remove])
        stack.spacing = isTile ? 6 : 8
        stack.distribution = .fill
        stack.setClippingResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        for button in [check, edit, remove] {
            button.setContentCompressionResistancePriority(.required, for: .horizontal)
            button.setContentHuggingPriority(.required, for: .horizontal)
        }
        let side: CGFloat = isTile ? 6 : 8
        let trailing = stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -side)
        // A row has no width before its first layout.
        trailing.priority = NSLayoutConstraint.Priority(999)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: side), trailing,
            isTile
                ? stack.centerYAnchor.constraint(equalTo: topAnchor, constant: 14)
                : stack.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        if isTile {
            name.translatesAutoresizingMaskIntoConstraints = false
            addSubview(name)
            let end = name.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -side)
            end.priority = NSLayoutConstraint.Priority(999)
            NSLayoutConstraint.activate([
                name.leadingAnchor.constraint(equalTo: leadingAnchor, constant: side), end,
                name.centerYAnchor.constraint(equalTo: topAnchor, constant: 34),
            ])
        }
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    func apply(locked: Bool) {
        let words = NSMutableAttributedString(
            string: row.title,
            attributes: [
                .font: NSFont.systemFont(ofSize: NSFont.systemFontSize),
                .foregroundColor: row.canEdit && !isDim ? NSColor.labelColor : NSColor.secondaryLabelColor,
            ])
        if let trouble = row.trouble {
            words.append(
                NSAttributedString(
                    string: "  " + trouble,
                    attributes: [
                        .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
                        .foregroundColor: MarkColour.caution,
                    ]))
        }
        let oneLine = NSMutableParagraphStyle()
        oneLine.lineBreakMode = .byTruncatingTail
        words.addAttribute(.paragraphStyle, value: oneLine, range: NSRange(location: 0, length: words.length))
        name.attributedStringValue = words
        name.toolTip = words.string
        check.state = row.isOn ? .on : .off
        check.isEnabled = !locked && row.canTick
        // A locked effect's window still opens, to be read.
        edit.isEnabled = row.canEdit
        remove.isEnabled = !locked
        remove.isHidden = !row.canRemove
        let spoken = row.spoken ?? row.title
        let id = "\(list?.prefix ?? "effect")-row"
        setAX("\(id)-\(place)", label: spoken)
        check.setAX("\(id)-on-\(place)", label: String(format: loc("effect.row.on"), spoken))
        edit.setAX("\(id)-edit-\(place)", label: String(format: loc("effect.row.edit"), spoken))
        remove.setAX("\(id)-remove-\(place)", label: String(format: loc("effect.row.remove"), spoken))
        remove.toolTip = loc("effect.remove")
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
        NSColor.labelColor.withAlphaComponent(0.18).setStroke()
        shape.lineWidth = 1
        shape.stroke()
    }

    @objc private func ticked() { list?.onTick?(row.id, check.state == .on) }
    @objc private func editClicked() { list?.onEdit?(row.id) }
    @objc private func removeClicked() { list?.onRemove?(row.id) }
}
