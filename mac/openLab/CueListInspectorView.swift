// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// What the inspector shows for a cue list chosen in the sidebar's Lists tab (the list itself, not a cue
/// in it): the Basics, Triggers and Timecode tabs a QLab 5 cue list has. Its name, number, notes, colour,
/// flag, armed and load-ahead boxes edit (undoable, saved with the show); the fields a list does not have
/// are drawn as QLab 5 draws a list's, off. The Triggers tab is the cue's own: the inspector shows its tab
/// view in this view's pane (`InspectorViewController.renderCueList`).
@MainActor
final class CueListInspectorView: NSView, NSTextFieldDelegate {
    static let basics = "basics"
    static let triggers = "triggers"
    static let timecode = "list-timecode"
    static let grid = "cart-grid-size"

    /// The room of the three tabs' titles.
    static let tabsWidth: CGFloat = 250

    let tabBar = InspectorTabBar()
    let nameField = NSTextField()
    let numberField = NSTextField()
    let durationField = NSTextField()
    let preWaitField = NSTextField()
    let postWaitField = NSTextField()
    let continuePopup = NSPopUpButton(frame: .zero, pullsDown: false)
    let targetNote = NSTextField(labelWithString: loc("inspector.target.notApplicable"))
    let notesView = NotesTextView()
    let flaggedCheck = NSButton(checkboxWithTitle: loc("inspector.flagged"), target: nil, action: nil)
    let autoLoadCheck = NSButton(checkboxWithTitle: loc("inspector.autoLoad"), target: nil, action: nil)
    let armedCheck = NSButton(checkboxWithTitle: loc("inspector.armed"), target: nil, action: nil)
    let colourPopup = NSPopUpButton()
    /// Beside the tabs while the list is disarmed: no trigger set on its Triggers tab starts it.
    let disarmedLabel = NSTextField(labelWithString: loc("inspector.cueList.disarmed"))
    let basicsPane = NSView()
    /// The user went to another tab.
    var onChooseTab: (() -> Void)?
    /// The Timecode tab (`CueListTimecodePane`); the inspector draws it from the list and the store.
    let timecodePane = CueListTimecodePane()
    /// A cart's Grid Size tab (CL-04): rows and columns, each a field with a stepper, 1 to 15.
    let gridPane = NSView()
    let rowsField = NSTextField()
    let rowsStepper = NSStepper()
    let columnsField = NSTextField()
    let columnsStepper = NSStepper()
    /// Why the last grid size was refused (out of range, or the engine's reason), wrapping at the tab's
    /// width; it goes when the cart's size next changes or another list is shown.
    let gridMessage = NSTextField(wrappingLabelWithString: "")
    /// The list and grid a refusal was shown for.
    private var gridRefusedAt: (id: ModelID?, grid: CartGrid?)?
    /// The grid the cart shown has, put back after a refused size.
    private(set) var grid: CartGrid?
    /// The user asked for a grid size for the cart shown.
    var onGrid: ((ModelID, CartGrid) -> Void)?
    /// A grid size was refused, here or by the engine.
    var onGridRefused: (() -> Void)?
    private(set) var shownTab = CueListInspectorView.basics
    private(set) var listID: ModelID?
    private var listName = ""
    /// The user committed a new name for the list shown.
    var onRename: ((ModelID, String) -> Void)?
    /// The user committed a number for the list shown (nil: none).
    var onNumber: ((ModelID, String?) -> Void)?
    private var listNumber = ""
    /// Typing in the name or number ended (Return, Esc, Tab or a click away): the cue list takes the keys back.
    var onEndTyping: (() -> Void)?

    override init(frame: NSRect) {
        super.init(frame: frame)
        build()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Shows `list`: its name in the field (unless it is being typed in), the tab the user last chose.
    func show(
        name: String, number: String? = nil, id: ModelID, locked: Bool, force: Bool = false, cart: CartGrid? = nil
    ) {
        let changed = listID != id
        listID = id
        listName = name
        listNumber = number ?? ""
        if changed || force || nameField.currentEditor() == nil, nameField.stringValue != name {
            nameField.stringValue = name
        }
        if changed || force || numberField.currentEditor() == nil, numberField.stringValue != listNumber {
            numberField.stringValue = listNumber
        }
        nameField.isEnabled = !locked
        numberField.isEnabled = !locked
        grid = cart
        if let refused = gridRefusedAt, refused.id != id || refused.grid != cart { showGridRefusal(nil) }
        if let cart {
            if changed || force || rowsField.currentEditor() == nil { rowsField.integerValue = cart.rows }
            if changed || force || columnsField.currentEditor() == nil { columnsField.integerValue = cart.columns }
            rowsStepper.integerValue = cart.rows
            columnsStepper.integerValue = cart.columns
        }
        for c in [rowsField, rowsStepper, columnsField, columnsStepper] as [NSControl] { c.isEnabled = !locked }
        // A cart has a Grid Size tab where a list has Timecode (QLab 5, manual p. 137).
        let third = cart == nil ? Self.timecode : Self.grid
        if shownTab == Self.timecode || shownTab == Self.grid { shownTab = third }
        tabBar.show(
            [
                (Self.basics, loc("inspector.tab.basics")), (Self.triggers, loc("inspector.tab.triggers")),
                cart == nil
                    ? (Self.timecode, loc("inspector.cueList.tab.timecode"))
                    : (Self.grid, loc("inspector.cart.tab.grid")),
            ],
            selected: shownTab)
        choose(shownTab)
    }

    func choose(_ id: String) {
        shownTab = id
        basicsPane.isHidden = id != Self.basics
        timecodePane.isHidden = id != Self.timecode
        gridPane.isHidden = id != Self.grid
        tabBar.select(id)
    }

    /// The tab `delta` places from the shown one (View > Select Next / Previous Inspector Tab).
    func chooseAdjacent(by delta: Int) {
        let ids = tabBar.buttons.map(\.tabID)
        guard let at = ids.firstIndex(of: shownTab), ids.indices.contains(at + delta) else { return }
        choose(ids[at + delta])
        onChooseTab?()
    }

    /// Shows the settings of `list`, the stand-in cue of the list shown. The notes are the inspector's to
    /// fill, as it knows whether they are being typed in.
    func show(settings list: Cue, locked: Bool) {
        let armed = list.raw["armed"] != .bool(false)
        flaggedCheck.state = list.raw["flagged"] == .bool(true) ? .on : .off
        autoLoadCheck.state = list.raw["auto_load"] == .bool(true) ? .on : .off
        armedCheck.state = armed ? .on : .off
        disarmedLabel.isHidden = armed
        let colour = list.raw["color"]?.stringValue ?? "none"
        colourPopup.selectItem(
            at: InspectorViewController.colourItems.firstIndex { $0 == colour }
                ?? InspectorViewController.colourItems.firstIndex { $0 == "none" } ?? 0)
        for c in [flaggedCheck, autoLoadCheck, armedCheck, colourPopup] as [NSControl] { c.isEnabled = !locked }
        notesView.isEditable = !locked
    }

    // MARK: Name

    func controlTextDidEndEditing(_ notification: Notification) {
        let field = notification.object as? NSTextField
        if field === nameField {
            commitName()
        } else if field === numberField {
            commitNumber()
        } else if field === rowsField || field === columnsField {
            commitGrid()
        }
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard [nameField, numberField, rowsField, columnsField].contains(where: { $0 === control }) else {
            return false
        }
        if selector == #selector(NSResponder.cancelOperation(_:)) {
            nameField.stringValue = listName
            numberField.stringValue = listNumber
            if let grid {
                rowsField.integerValue = grid.rows
                columnsField.integerValue = grid.columns
            }
            window?.makeFirstResponder(nil)
            onEndTyping?()
            return true
        }
        if selector == #selector(NSResponder.insertNewline(_:)) {
            window?.makeFirstResponder(nil)
            onEndTyping?()
            return true
        }
        return false
    }

    /// Sends the typed name when it changed; an empty one goes back to the list's (the engine refuses it).
    private func commitName() {
        guard let id = listID else { return }
        let text = nameField.stringValue
        if text.isEmpty || text == listName {
            nameField.stringValue = listName
            return
        }
        onRename?(id, text)
    }

    /// Sends the typed number when it changed; empty clears it, as a cue's number field does.
    private func commitNumber() {
        guard let id = listID else { return }
        let text = numberField.stringValue
        if text == listNumber { return }
        onNumber?(id, text.isEmpty ? nil : text)
    }

    // MARK: Grid size

    static let gridRange = 1...15

    /// Sends the typed rows and columns when they differ from the cart's; a size that is not a whole
    /// number from 1 to 15 is refused here with the range, and the fields go back to the cart's.
    private func commitGrid() {
        guard let id = listID, let grid else { return }
        let typed = [rowsField, columnsField].map { Int($0.stringValue.trimmingCharacters(in: .whitespaces)) }
        guard let rows = typed[0], let columns = typed[1], Self.gridRange.contains(rows),
            Self.gridRange.contains(columns)
        else {
            rowsField.integerValue = grid.rows
            columnsField.integerValue = grid.columns
            showGridRefusal(loc("inspector.cart.range"))
            return
        }
        let wanted = CartGrid(rows: rows, columns: columns)
        if wanted != grid { onGrid?(id, wanted) }
    }

    /// Shows why a grid size was refused, or clears it (nil).
    func showGridRefusal(_ message: String?) {
        if message != nil { onGridRefused?() }
        gridMessage.stringValue = message ?? ""
        gridMessage.isHidden = message == nil
        gridRefusedAt = message == nil ? nil : (listID, grid)
    }

    @objc private func stepped(_ sender: NSStepper) {
        guard let id = listID, var wanted = grid else { return }
        if sender === rowsStepper { wanted.rows = sender.integerValue } else { wanted.columns = sender.integerValue }
        rowsField.integerValue = wanted.rows
        columnsField.integerValue = wanted.columns
        if wanted != grid { onGrid?(id, wanted) }
    }

    private func buildGrid() {
        let title = NSTextField(labelWithString: loc("inspector.cart.gridSize"))
        title.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        func part(_ field: NSTextField, _ stepper: NSStepper, id: String, caption: String) -> NSView {
            field.setAX("inspector-cart-\(id)", label: caption)
            field.delegate = self
            field.alignment = .center
            field.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            field.widthAnchor.constraint(equalToConstant: 44).isActive = true
            stepper.setAX("inspector-cart-\(id)-stepper", label: caption)
            stepper.minValue = Double(Self.gridRange.lowerBound)
            stepper.maxValue = Double(Self.gridRange.upperBound)
            stepper.increment = 1
            stepper.valueWraps = false
            stepper.controlSize = .small
            stepper.target = self
            stepper.action = #selector(stepped(_:))
            let pair = NSStackView(views: [field, stepper])
            pair.spacing = 2
            let label = NSTextField(labelWithString: caption)
            label.font = .systemFont(ofSize: NSFont.smallSystemFontSize - 1)
            label.textColor = .secondaryLabelColor
            let stack = NSStackView(views: [pair, label])
            stack.orientation = .vertical
            stack.spacing = 3
            return stack
        }
        let times = NSTextField(labelWithString: "\u{00D7}")
        times.textColor = .secondaryLabelColor
        let row = NSStackView(views: [
            part(rowsField, rowsStepper, id: "rows", caption: loc("inspector.cart.rows")), times,
            part(columnsField, columnsStepper, id: "columns", caption: loc("inspector.cart.columns")),
        ])
        row.alignment = .top
        row.spacing = 8
        times.topAnchor.constraint(equalTo: row.topAnchor, constant: 3).isActive = true
        let column = NSStackView(views: [title, row])
        column.orientation = .vertical
        column.alignment = .leading
        column.spacing = 10
        column.edgeInsets = NSEdgeInsets(top: 14, left: 18, bottom: 8, right: 12)
        column.translatesAutoresizingMaskIntoConstraints = false
        gridPane.addSubview(column)
        gridMessage.setAX("inspector-cart-grid-message")
        gridMessage.textColor = .systemRed
        gridMessage.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        gridMessage.isSelectable = false
        gridMessage.isHidden = true
        gridMessage.translatesAutoresizingMaskIntoConstraints = false
        gridPane.addSubview(gridMessage)
        // Pinned at both sides, so a long reason wraps at the tab's width, at the least window too.
        NSLayoutConstraint.activate([
            column.topAnchor.constraint(equalTo: gridPane.topAnchor),
            column.leadingAnchor.constraint(equalTo: gridPane.leadingAnchor),
            gridMessage.topAnchor.constraint(equalTo: column.bottomAnchor, constant: 2),
            gridMessage.leadingAnchor.constraint(equalTo: gridPane.leadingAnchor, constant: 18),
            gridMessage.trailingAnchor.constraint(equalTo: gridPane.trailingAnchor, constant: -12),
        ])
    }

    // MARK: Layout

    private func build() {
        nameField.setAX(AX.cueListInspectorName, label: loc("cuelist.col.name"))
        nameField.delegate = self
        nameField.font = .systemFont(ofSize: NSFont.systemFontSize)
        nameField.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        numberField.setAX("inspector-cue-list-number", label: loc("cuelist.col.number"))
        numberField.delegate = self
        let off: [NSControl] = [durationField, preWaitField, postWaitField, continuePopup]
        for f in [numberField, durationField, preWaitField, postWaitField] {
            f.isEnabled = f === numberField
            f.widthAnchor.constraint(equalToConstant: InspectorViewController.timeBoxWidth).isActive = true
            f.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        for f in [durationField, preWaitField, postWaitField] { f.stringValue = CueTime.precise(0) }
        continuePopup.addItem(withTitle: loc("inspector.continue.do_not_continue"))
        continuePopup.controlSize = .small
        continuePopup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        continuePopup.widthAnchor.constraint(equalToConstant: 124).isActive = true
        for c in off { c.isEnabled = false }
        notesView.setAX("inspector-cue-list-notes", label: loc("inspector.notes"))
        flaggedCheck.setAX("inspector-cue-list-flagged")
        autoLoadCheck.setAX("inspector-cue-list-auto-load")
        armedCheck.setAX("inspector-cue-list-armed")
        colourPopup.setAX("inspector-cue-list-colour", label: loc("inspector.colour"))
        for v in [durationField, preWaitField, postWaitField, continuePopup] as [NSView] {
            v.alphaValue = InspectorViewController.offAlpha
        }
        targetNote.textColor = .secondaryLabelColor
        targetNote.font = .systemFont(ofSize: NSFont.smallSystemFontSize)

        func small(_ title: String) -> NSTextField {
            let label = NSTextField(labelWithString: title)
            label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            label.textColor = .secondaryLabelColor
            return label
        }
        func labelled(_ title: String, _ control: NSView) -> NSView {
            let label = small(title)
            label.alignment = .right
            label.widthAnchor.constraint(equalToConstant: 52).isActive = true
            let s = NSStackView(views: [label, control])
            s.spacing = 6
            s.alignment = .firstBaseline
            return s
        }
        func row(_ title: String, _ control: NSView) -> NSView {
            let s = NSStackView(views: [small(title), control])
            s.orientation = .vertical
            s.distribution = .fill
            s.alignment = .leading
            s.spacing = 2
            control.widthAnchor.constraint(equalTo: s.widthAnchor).isActive = true
            return s
        }
        func column(_ views: [NSView], width: CGFloat? = nil) -> NSStackView {
            let s = NSStackView(views: views)
            s.orientation = .vertical
            s.distribution = .fill
            s.alignment = .leading
            s.spacing = 8
            if let width { s.widthAnchor.constraint(equalToConstant: width).isActive = true }
            return s
        }
        let left = column(
            [
                labelled(loc("cuelist.col.number"), numberField),
                labelled(loc("cuelist.col.duration"), durationField),
                labelled(loc("cuelist.col.preWait"), preWaitField),
                labelled(loc("cuelist.col.postWait"), postWaitField),
                labelled(loc("inspector.continue"), continuePopup),
            ], width: 182)
        let scroll = NSScrollView()
        scroll.documentView = notesView
        scroll.hasVerticalScroller = true
        scroll.borderType = .bezelBorder
        scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 48).isActive = true
        let centre = column([
            row(loc("cuelist.col.name"), nameField), row(loc("cuelist.col.target"), targetNote),
            row(loc("inspector.notes"), scroll),
        ])
        for v in centre.arrangedSubviews { v.widthAnchor.constraint(equalTo: centre.widthAnchor).isActive = true }
        for c in [flaggedCheck, autoLoadCheck, armedCheck] {
            c.controlSize = .small
            c.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        colourPopup.controlSize = .small
        colourPopup.imagePosition = .imageOnly
        colourPopup.widthAnchor.constraint(equalToConstant: 40).isActive = true
        InspectorViewController.fillColours(colourPopup)
        // As a cue's Basics: the colour and Flagged at the top of the right column, Load ahead and Armed at
        // its foot, and Notes takes the height between.
        let right = column([row(loc("inspector.colour"), colourPopup), flaggedCheck], width: 103)
        right.setCustomSpacing(6, after: right.arrangedSubviews[0])
        right.addArrangedSubview(InspectorViewController.columnFiller())
        let foot = NSStackView(views: [autoLoadCheck, armedCheck])
        foot.orientation = .vertical
        foot.distribution = .fill
        foot.alignment = .leading
        foot.spacing = 4
        right.addArrangedSubview(foot)
        let basicsRow = NSStackView(views: [left, centre, right])
        basicsRow.orientation = .horizontal
        basicsRow.alignment = .top
        basicsRow.distribution = .fill
        basicsRow.spacing = 8
        InspectorViewController.clipsAtTheBottom(basicsRow)
        // The middle column takes the width the other two leave, as the cue's Basics does.
        centre.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        nameField.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        left.setContentHuggingPriority(.required, for: .horizontal)
        right.setContentHuggingPriority(.required, for: .horizontal)
        for stack in [centre, right] {
            let bottom = stack.bottomAnchor.constraint(equalTo: basicsRow.bottomAnchor, constant: -8)
            bottom.priority = .defaultHigh
            bottom.isActive = true
        }
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        centre.setHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        pin(basicsRow, in: basicsPane)

        disarmedLabel.setAX("inspector-cue-list-disarmed")
        disarmedLabel.textColor = MarkColour.caution
        disarmedLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
        disarmedLabel.lineBreakMode = .byTruncatingTail
        disarmedLabel.isHidden = true
        disarmedLabel.toolTip = disarmedLabel.stringValue
        disarmedLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)

        tabBar.setAccessibilityIdentifier(AX.cueListInspectorTabs + "-bar")
        tabBar.onChoose = { [weak self] id in
            self?.choose(id)
            self?.onChooseTab?()
        }
        buildGrid()
        for v in [tabBar, basicsPane, timecodePane, gridPane, disarmedLabel] {
            v.translatesAutoresizingMaskIntoConstraints = false
            addSubview(v)
        }
        timecodePane.isHidden = true
        gridPane.isHidden = true
        NSLayoutConstraint.activate([
            gridPane.topAnchor.constraint(equalTo: tabBar.bottomAnchor),
            gridPane.leadingAnchor.constraint(equalTo: leadingAnchor),
            gridPane.trailingAnchor.constraint(equalTo: trailingAnchor),
            gridPane.bottomAnchor.constraint(equalTo: bottomAnchor),
            timecodePane.topAnchor.constraint(equalTo: tabBar.bottomAnchor),
            timecodePane.leadingAnchor.constraint(equalTo: leadingAnchor),
            timecodePane.trailingAnchor.constraint(equalTo: trailingAnchor),
            timecodePane.bottomAnchor.constraint(equalTo: bottomAnchor),
            tabBar.topAnchor.constraint(equalTo: topAnchor),
            tabBar.leadingAnchor.constraint(equalTo: leadingAnchor),
            // Room at the right for the note and the inspector's own pop-out button.
            tabBar.widthAnchor.constraint(equalToConstant: Self.tabsWidth),
            disarmedLabel.leadingAnchor.constraint(greaterThanOrEqualTo: tabBar.trailingAnchor, constant: 8),
            disarmedLabel.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -34),
            disarmedLabel.centerYAnchor.constraint(equalTo: tabBar.centerYAnchor),
            basicsPane.topAnchor.constraint(equalTo: tabBar.bottomAnchor),
            basicsPane.leadingAnchor.constraint(equalTo: leadingAnchor),
            basicsPane.trailingAnchor.constraint(equalTo: trailingAnchor),
            basicsPane.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
    }

    private func pin(_ content: NSView, in pane: NSView) {
        content.translatesAutoresizingMaskIntoConstraints = false
        pane.addSubview(content)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: pane.topAnchor),
            content.leadingAnchor.constraint(equalTo: pane.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: pane.trailingAnchor),
            content.bottomAnchor.constraint(equalTo: pane.bottomAnchor),
        ])
    }
}
