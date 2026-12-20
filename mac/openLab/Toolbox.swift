// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The order of the Toolbox's rows (QLab 5's Toolbox can be reordered), also the order of the Cues menu.
/// Stored per workspace as core's `toolbox_order`: cue type names, empty for the default.
enum ToolboxOrder {
    /// QLab's order for the kinds openLab has: media (Group, Audio, Video, Text), Fade, the control cues,
    /// then Wait and Memo. The Cues menu puts a separator between these groups.
    static let groups: [[NewCueKind]] = [
        [.group, .audio, .mic, .video, .text], [.fade],
        [.network, .midi, .timecode, .start, .stop, .pause, .load, .reset, .devamp, .goto, .target, .arm, .disarm],
        [.wait, .memo],
    ]
    static let defaultOrder: [NewCueKind] = groups.flatMap { $0 }

    /// The default group a kind sits in.
    static func group(of kind: NewCueKind) -> Int { groups.firstIndex { $0.contains(kind) } ?? 0 }

    /// The Cmd-number keys, held by the first rows in this order: QLab's 0, 1, 2, 3, 5, 7, 8 and 9 for the
    /// kinds openLab has (its Camera and Light rows take the others), so a default workspace keeps QLab's
    /// keys. A kind moved into one of the first rows takes the key of its place.
    static let numberKeys = ["0", "1", "2", "3", "5", "7", "8", "9"]

    static func numberKey(row: Int) -> String? { numberKeys.indices.contains(row) ? numberKeys[row] : nil }

    /// The kinds named in `stored`, none twice and any this app does not know left out, then every kind
    /// not named in the default order, so a kind never goes missing.
    static func resolve(_ stored: [String]) -> [NewCueKind] {
        var seen = Set<NewCueKind>()
        var order = stored.compactMap { name in
            NewCueKind.allCases.first { $0.wireType == name }.flatMap { seen.insert($0).inserted ? $0 : nil }
        }
        order += defaultOrder.filter { !seen.contains($0) }
        return order
    }

    /// What is stored for `order`: nothing for the default order.
    static func stored(_ order: [NewCueKind]) -> [String] {
        order == defaultOrder ? [] : order.map(\.wireType)
    }

    /// `order` with the row `from` dropped above the row `target` (0 to the row count; a row dropped
    /// above itself or the one after it stays).
    static func moving(_ order: [NewCueKind], from: Int, above target: Int) -> [NewCueKind] {
        guard order.indices.contains(from), (0...order.count).contains(target) else { return order }
        var out = order
        let kind = out.remove(at: from)
        out.insert(kind, at: target > from ? target - 1 : target)
        return out
    }
}

/// The Toolbox: a narrow list of every cue type at the left of the cue list (QLab 5 manual p. 98). A
/// double-click on a row adds the cue as the toolbar's button does (`onAdd`); a row dragged into the
/// cue list makes the cue where it is dropped (the toolbar's own drag); a row dragged within the list
/// moves (`onReorder`).
final class ToolboxView: NSView, NSTableViewDataSource, NSTableViewDelegate {
    /// What a drag of a row within the list carries: the kind's raw value.
    static let rowType = NSPasteboard.PasteboardType("dev.openlab.toolbox-row")
    static let width: CGFloat = 164
    static let rowHeight: CGFloat = 24

    private(set) var kinds: [NewCueKind] = ToolboxOrder.defaultOrder
    var onAdd: ((NewCueKind) -> Void)?
    /// The order after a row was moved.
    var onReorder: (([NewCueKind]) -> Void)?
    /// Show Mode (SM-01): no adding and no moving.
    var isLocked = false

    let table = NSTableView()
    let scroll = NSScrollView()

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAX(AX.toolbox, label: loc("toolbox.label"))
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("kind"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.headerView = nil
        table.rowHeight = Self.rowHeight
        table.intercellSpacing = NSSize(width: 0, height: 1)
        table.backgroundColor = .clear
        table.dataSource = self
        table.delegate = self
        table.target = self
        table.doubleAction = #selector(doubleClicked)
        // The keys stay with the cue list: a click here picks a row but never takes the keyboard.
        table.refusesFirstResponder = true
        table.allowsEmptySelection = true
        table.setAX(AX.toolboxTable, label: loc("toolbox.label"))
        table.registerForDraggedTypes([Self.rowType])
        table.setDraggingSourceOperationMask([.copy, .move], forLocal: true)
        table.setDraggingSourceOperationMask(.copy, forLocal: false)
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.translatesAutoresizingMaskIntoConstraints = false
        addSubview(scroll)
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor),
            scroll.topAnchor.constraint(equalTo: topAnchor),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -1),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// The thin line between the Toolbox and the list.
    override func draw(_ dirtyRect: NSRect) {
        NSColor.separatorColor.setFill()
        NSRect(x: bounds.maxX - 1, y: bounds.minY, width: 1, height: bounds.height).fill()
    }

    func show(_ order: [NewCueKind]) {
        guard order != kinds else { return }
        kinds = order
        table.reloadData()
    }

    // MARK: What the operator does

    @objc private func doubleClicked() { add(row: table.clickedRow >= 0 ? table.clickedRow : table.selectedRow) }

    /// A double-click on `row`.
    func add(row: Int) {
        guard !isLocked, kinds.indices.contains(row) else { return }
        onAdd?(kinds[row])
    }

    /// The pasteboard item a drag of `row` carries: the toolbar's new-cue type (the cue list's drop takes it)
    /// and this list's own row type. Nil in Show Mode.
    func dragItem(row: Int) -> NSPasteboardItem? {
        guard !isLocked, kinds.indices.contains(row) else { return nil }
        let item = NSPasteboardItem()
        item.setString(kinds[row].rawValue, forType: CueToolbarView.dragType)
        item.setString(kinds[row].rawValue, forType: Self.rowType)
        return item
    }

    /// The row `kind`'s drag was dropped above `target` (0 to the row count): the new order is asked of the
    /// workspace. False when nothing moves.
    @discardableResult
    func move(_ kind: NewCueKind, above target: Int) -> Bool {
        guard !isLocked, let from = kinds.firstIndex(of: kind) else { return false }
        let order = ToolboxOrder.moving(kinds, from: from, above: target)
        guard order != kinds else { return false }
        onReorder?(order)
        return true
    }

    // MARK: Table

    func numberOfRows(in tableView: NSTableView) -> Int { kinds.count }

    func tableView(_ tableView: NSTableView, pasteboardWriterForRow row: Int) -> NSPasteboardWriting? {
        dragItem(row: row)
    }

    func tableView(
        _ tableView: NSTableView, validateDrop info: NSDraggingInfo, proposedRow row: Int,
        proposedDropOperation operation: NSTableView.DropOperation
    ) -> NSDragOperation {
        guard !isLocked, draggedKind(info) != nil else { return [] }
        if operation == .on { tableView.setDropRow(row, dropOperation: .above) }
        return .move
    }

    func tableView(
        _ tableView: NSTableView, acceptDrop info: NSDraggingInfo, row: Int,
        dropOperation operation: NSTableView.DropOperation
    ) -> Bool {
        guard let kind = draggedKind(info) else { return false }
        return move(kind, above: row)
    }

    private func draggedKind(_ info: NSDraggingInfo) -> NewCueKind? {
        info.draggingPasteboard.string(forType: Self.rowType).flatMap(NewCueKind.init(rawValue:))
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard kinds.indices.contains(row) else { return nil }
        let cell = ToolboxCell()
        cell.apply(kinds[row], key: ToolboxOrder.numberKey(row: row))
        return cell
    }
}

/// One Toolbox row: the cue type's icon and name, and its Cmd-number key where it has one.
final class ToolboxCell: NSTableCellView {
    let iconView = NSImageView()
    let name = NSTextField(labelWithString: "")
    let key = NSTextField(labelWithString: "")

    override init(frame: NSRect) {
        super.init(frame: frame)
        name.font = .systemFont(ofSize: 13)
        name.lineBreakMode = .byTruncatingTail
        name.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(250), for: .horizontal)
        key.font = .systemFont(ofSize: 11)
        key.textColor = .secondaryLabelColor
        key.setContentHuggingPriority(.required, for: .horizontal)
        key.setContentCompressionResistancePriority(.required, for: .horizontal)
        iconView.contentTintColor = .labelColor
        for v in [iconView, name, key] {
            v.translatesAutoresizingMaskIntoConstraints = false
            addSubview(v)
        }
        NSLayoutConstraint.activate([
            iconView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 6),
            iconView.centerYAnchor.constraint(equalTo: centerYAnchor),
            iconView.widthAnchor.constraint(equalToConstant: 16),
            iconView.heightAnchor.constraint(equalToConstant: 16),
            name.leadingAnchor.constraint(equalTo: iconView.trailingAnchor, constant: 8),
            name.centerYAnchor.constraint(equalTo: centerYAnchor),
            key.leadingAnchor.constraint(greaterThanOrEqualTo: name.trailingAnchor, constant: 4),
            key.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -6),
            key.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    func apply(_ kind: NewCueKind, key keyName: String?) {
        let title = loc(kind.titleKey)
        iconView.image = CueToolbarView.icon(for: kind)?.image(title, compact: true)
        name.stringValue = title
        key.stringValue = keyName.map { "\u{2318}" + $0 } ?? ""
        setAccessibilityLabel(title)
        setAccessibilityHelp(keyName.map { String(format: loc("toolbox.key"), $0) })
    }
}
