// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The effects of a cue as rows in the order the sound or the picture goes through them: a tick for on, a
/// button that opens the effect's window, its name, and a button that takes it off. A row is dragged up or down
/// by any part that is no button. The rows fill the width: a long name shortens, the buttons stay. Where the
/// controls of the chosen effect stand beside the list (`chooses`) a press on a row chooses it, and there is no
/// button that opens a window.
@MainActor
final class EffectListView: NSView {
    struct Row: Hashable {
        var id: String
        var title: String
        var isOn: Bool
        /// Its window can be opened (one openLab has controls for).
        var canEdit = true
        /// It has a box, which can be ticked.
        var hasTick = true
        var canTick = true
        var canRemove = true
        /// What is wrong with it, shown after the name.
        var trouble: String?
    }

    static let rowHeight: CGFloat = 28
    static let gap: CGFloat = 5
    static let inset: CGFloat = 5

    /// The middle of the area says this while there are no rows.
    let note = NSTextField(labelWithString: "")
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
    var isLocked = false { didSet { if isLocked != oldValue { if isLocked { letGo() }; rowViews.forEach(apply) } } }

    private(set) var rows: [Row] = []
    private(set) var rowViews: [EffectRowView] = []
    private let content = EffectRowsHolder()
    private let scroll = NSScrollView()

    init(chooses: Bool = false) {
        self.chooses = chooses
        super.init(frame: .zero)
        content.owner = self
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.documentView = content
        note.textColor = .secondaryLabelColor
        note.lineBreakMode = .byTruncatingTail
        note.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        for view in [scroll, note] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: topAnchor, constant: 1),
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 1),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -1),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -1),
            note.centerXAnchor.constraint(equalTo: centerXAnchor),
            note.centerYAnchor.constraint(equalTo: centerYAnchor),
            note.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 8),
            note.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -8),
        ])
        setAX("effect-list", label: loc("inspector.tab.audioFx"))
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
    /// elsewhere in the show; a drag of a row that has gone is let go.
    func show(_ new: [Row], empty: String) {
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
        old.forEach { $0.removeFromSuperview() }
        for (n, (view, row)) in zip(rowViews, new).enumerated() {
            view.row = row
            view.place = n + 1
            apply(view)
        }
        // Tab goes down the rows in their order.
        content.setAccessibilityChildren(rowViews)
        needsLayout = true
        placeRows()
    }

    private func apply(_ view: EffectRowView) { view.apply(locked: isLocked) }

    private func placeRows() {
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

    // MARK: Dragging a row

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
        drag = Drag(id: view.row.id, from: content.convert(event.locationInWindow, from: nil).y, gap: nil)
        onHold?(true)
    }

    fileprivate func dragged(with event: NSEvent) {
        guard var drag else { return }
        let y = content.convert(event.locationInWindow, from: nil).y
        guard drag.gap != nil || abs(y - drag.from) > 3 else { return }
        drag.gap = Int(((y - Self.inset) / (Self.rowHeight + Self.gap)).rounded()).clamped(to: 0...rows.count)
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
        let y = Self.inset + CGFloat(gap) * (Self.rowHeight + Self.gap) - Self.gap / 2
        return NSRect(x: Self.inset, y: max(y - 1, 1), width: max(content.bounds.width - Self.inset * 2, 0), height: 2)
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
        name.lineBreakMode = .byTruncatingTail
        name.usesSingleLineMode = true
        name.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        name.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let stack = NSStackView(views: [check, edit, name, remove])
        stack.spacing = 8
        stack.distribution = .fill
        stack.setClippingResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        for button in [check, edit, remove] {
            button.setContentCompressionResistancePriority(.required, for: .horizontal)
            button.setContentHuggingPriority(.required, for: .horizontal)
        }
        let trailing = stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8)
        // A row has no width before its first layout.
        trailing.priority = NSLayoutConstraint.Priority(999)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 8), trailing,
            stack.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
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
                .foregroundColor: row.canEdit ? NSColor.labelColor : NSColor.secondaryLabelColor,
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
        check.isHidden = !row.hasTick
        // A locked effect's window still opens, to be read.
        edit.isEnabled = row.canEdit
        edit.isHidden = list?.chooses == true
        setAccessibilitySelected(isChosen)
        needsDisplay = true
        remove.isEnabled = !locked
        remove.isHidden = !row.canRemove
        setAX("effect-row-\(place)", label: row.title)
        check.setAX("effect-row-on-\(place)", label: String(format: loc("effect.row.on"), row.title))
        edit.setAX("effect-row-edit-\(place)", label: String(format: loc("effect.row.edit"), row.title))
        remove.setAX("effect-row-remove-\(place)", label: String(format: loc("effect.row.remove"), row.title))
        remove.toolTip = loc("effect.remove")
    }

    private var isChosen: Bool { list?.chooses == true && list?.chosen == row.id }

    override func accessibilityPerformPress() -> Bool {
        guard list?.chooses == true else { return false }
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
