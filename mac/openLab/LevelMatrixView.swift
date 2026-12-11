// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The value boxes of the cue levels (AUD-06, AUD-08), laid out as QLab's Levels tab is: the main
/// level and each cue output's level in the top row (the panel puts a fader above each), their
/// names under them, then a row per file channel: its input level, then a crosspoint per cue output. Drawn by hand
/// and only where visible, so a 64 x 128 matrix is one view, not 8,192 (AUD-03).
///
/// A click selects a level and a double-click types in it. Dragging a level up or down changes it,
/// as in QLab (manual p. 181); a drag never goes above 0 dB.
@MainActor
final class LevelMatrixView: NSView {
    /// The workspace volume limits the levels live in.
    var limits = VolumeLimits() {
        didSet { if limits != oldValue { needsDisplay = true } }
    }
    static let cellW: CGFloat = 46
    static let cellH: CGFloat = 20
    static let headW: CGFloat = 56
    /// The row of names under the top row's boxes.
    static let headerH: CGFloat = 18
    /// The captions over the crosspoint section ("inputs" over the row numbers, "crosspoints" over
    /// the grid), which tell the sliders above from the matrix below.
    static let captionH: CGFloat = 20
    /// The clear space between the output names and the captions, so the two bands read as separate parts.
    static let captionGap: CGFloat = 8
    /// Where the captions are drawn.
    static var captionTop: CGFloat { cellH + headerH + captionGap }
    /// Where the crosspoint rows start.
    static var crossTop: CGFloat { captionTop + captionH }

    var levels: LevelSet? {
        didSet { needsDisplay = true }
    }
    /// Levels that differ between the cues shown (several selected): drawn as mixed, not as a value.
    var mixed: Set<LevelSet.Slot> = [] {
        didSet { if mixed != oldValue { needsDisplay = true } }
    }
    /// The names of the cue outputs (from the cue's patch), drawn under their boxes; an empty or
    /// missing one shows the output's number (QLab 5 manual p. 189).
    var outputNames: [String] = [] {
        didSet { if outputNames != oldValue { needsDisplay = true } }
    }
    /// The cues shown are ganged differently: no gang letter or colour is drawn.
    var hidesGangs = false {
        didSet { if hidesGangs != oldValue { needsDisplay = true } }
    }
    private(set) var inputs = 0
    private(set) var outputCount = 0
    var selection: LevelSet.Slot = .master {
        didSet { needsDisplay = true }
    }
    var isLocked = false
    /// Each crosspoint row starts with its file channel's input level box, as QLab's Levels tab has
    /// in its inputs column (an Audio or Video cue's levels, and a Fade's of a cue with sound or of no
    /// cue yet; a Fade of a Group or a patch has only the row numbers).
    var showsInputs = false {
        didSet { if showsInputs != oldValue { needsDisplay = true } }
    }
    /// The row number left of an input level box.
    static let rowNumberW: CGFloat = 14
    /// Gang assignment: the levels are not drawn; each cue output's box shows its gang letter.
    var gangMode = false {
        didSet { if gangMode != oldValue { needsDisplay = true } }
    }
    /// The context menu's Mute on this level.
    var onMute: ((LevelSet.Slot) -> Void)?

    /// A click or arrow key chose this level.
    var onSelect: ((LevelSet.Slot) -> Void)?
    /// The mouse is dragging this level to `db`; `first` is true for the first move of a drag.
    var onDrag: ((LevelSet.Slot, Double, _ first: Bool) -> Void)?
    var onDragEnd: (() -> Void)?
    /// The mouse button goes down or up here: a press can become a drag at any point until it is up.
    var onPress: ((Bool) -> Void)?
    /// A level was double-clicked, or Return pressed on the chosen one: type in it.
    var onType: ((LevelSet.Slot) -> Void)?
    /// A single click on the level already chosen (a Fade's: turn it on or off). Told once the
    /// double-click time has passed with no second click, so a double-click only types.
    var onClickChosen: ((LevelSet.Slot) -> Void)?
    /// How long a click on the chosen level waits for a second click: the system's double-click time.
    static var clickWait: () -> TimeInterval = { NSEvent.doubleClickInterval }
    private var pendingClick: DispatchWorkItem?
    /// The press began on the level that was already chosen.
    private var pressOnChosen = false

    private var dragStartY: CGFloat = 0
    private var dragStartDb = 0.0
    private var dragSlot: LevelSet.Slot?
    private var dragging = false

    nonisolated override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }

    func resize(inputs: Int, outputs: Int) {
        self.inputs = max(0, min(inputs, LevelSet.maxInputs))
        outputCount = max(0, min(outputs, LevelSet.maxCueOutputs))
        setFrameSize(
            NSSize(
                width: Self.headW + CGFloat(outputCount) * Self.cellW,
                height: (self.inputs > 0 ? Self.crossTop : Self.cellH + Self.headerH)
                    + Self.cellH * CGFloat(self.inputs)))
        // A drag that began on a row the file no longer has must not keep editing it.
        if let s = dragSlot, !isInGrid(s) { dragSlot = nil }
        needsDisplay = true
    }

    private func isInGrid(_ slot: LevelSet.Slot) -> Bool {
        switch slot {
        case .master: return true
        case .output(let o): return o < outputCount
        case .cross(let i, let o): return i < inputs && o < outputCount
        case .input(let i): return showsInputs && i < inputs
        }
    }

    // MARK: Geometry

    /// The cell of `slot`.
    func rect(of slot: LevelSet.Slot) -> NSRect {
        switch slot {
        case .master: return NSRect(x: 0, y: 0, width: Self.headW, height: Self.cellH)
        case .output(let o):
            return NSRect(x: Self.headW + CGFloat(o) * Self.cellW, y: 0, width: Self.cellW, height: Self.cellH)
        case .cross(let i, let o):
            return NSRect(
                x: Self.headW + CGFloat(o) * Self.cellW, y: Self.crossTop + Self.cellH * CGFloat(i),
                width: Self.cellW, height: Self.cellH)
        case .input(let i):
            return NSRect(
                x: Self.rowNumberW, y: Self.crossTop + Self.cellH * CGFloat(i), width: Self.headW - Self.rowNumberW,
                height: Self.cellH)
        }
    }

    func slot(at p: NSPoint) -> LevelSet.Slot? {
        guard p.y >= 0, p.x >= 0 else { return nil }
        let col = p.x < Self.headW ? -1 : Int((p.x - Self.headW) / Self.cellW)
        guard col < outputCount else { return nil }
        if p.y < Self.cellH { return col < 0 ? .master : .output(col) }
        guard p.y >= Self.crossTop else { return nil }
        let row = Int((p.y - Self.crossTop) / Self.cellH)
        guard row < inputs else { return nil }
        if col < 0 { return showsInputs && p.x >= Self.rowNumberW ? .input(row) : nil }
        return .cross(input: row, output: col)
    }

    // MARK: Drawing

    override func draw(_ dirty: NSRect) {
        NSBezierPath.clip(bounds)
        guard let levels else { return }
        let small = Self.labelFont
        let label: [NSAttributedString.Key: Any] = [.font: small, .foregroundColor: NSColor.secondaryLabelColor]
        // Only the cells in `dirty`: a scroll or a one-cell change redraws a handful, not the grid.
        let firstCol = max(0, Int((dirty.minX - Self.headW) / Self.cellW))
        let lastCol = min(outputCount - 1, Int((dirty.maxX - Self.headW) / Self.cellW))
        let namesRow = NSRect(x: 0, y: Self.cellH, width: bounds.width, height: Self.headerH)
        if dirty.minX < Self.headW {
            if dirty.minY < Self.cellH { cell(.master, levels) }
            if dirty.intersects(namesRow) {
                centred(
                    loc("levels.main"),
                    in: NSRect(x: 0, y: Self.cellH, width: Self.headW, height: Self.headerH), attributes: label)
            }
        }
        if firstCol <= lastCol {
            for o in firstCol...lastCol {
                if dirty.minY < Self.cellH { cell(.output(o), levels) }
                guard dirty.intersects(namesRow) else { continue }
                let r = NSRect(
                    x: Self.headW + CGFloat(o) * Self.cellW, y: Self.cellH, width: Self.cellW, height: Self.headerH)
                if !hidesGangs, let g = levels.gang(of: o) {
                    gangColour(g).setFill()
                    r.insetBy(dx: 1, dy: 1).fill()
                }
                centred(columnLabel(o), in: r, attributes: label)
            }
        }
        guard inputs > 0 else { return }
        let captions = NSRect(x: 0, y: Self.captionTop, width: bounds.width, height: Self.captionH)
        if dirty.intersects(captions) {
            for (text, at) in Self.captionPlaces(outputCount: outputCount) {
                NSAttributedString(string: text, attributes: label).draw(at: at)
            }
        }
        let firstRow = max(0, Int((dirty.minY - Self.crossTop) / Self.cellH))
        let lastRow = min(inputs - 1, Int((dirty.maxY - Self.crossTop) / Self.cellH))
        guard firstRow <= lastRow else { return }
        for row in firstRow...lastRow {
            if dirty.minX < Self.headW {
                let y = Self.crossTop + CGFloat(row) * Self.cellH
                if showsInputs {
                    centred(
                        "\(row + 1)", in: NSRect(x: 0, y: y, width: Self.rowNumberW, height: Self.cellH),
                        attributes: label)
                    cell(.input(row), levels)
                } else {
                    centred(
                        "\(row + 1)", in: NSRect(x: 0, y: y, width: Self.headW, height: Self.cellH), attributes: label)
                }
            }
            guard firstCol <= lastCol else { continue }
            for o in firstCol...lastCol { cell(.cross(input: row, output: o), levels) }
        }
    }

    /// A value box: dark in a dark window, a plain light well in a light one, so an off crosspoint
    /// reads as an empty box in both.
    private static let valueBoxFill = NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            ? NSColor(white: 0, alpha: 0.45) : NSColor(white: 1, alpha: 0.9)
    }

    private func cell(_ slot: LevelSet.Slot, _ levels: LevelSet) {
        let r = rect(of: slot).insetBy(dx: 1, dy: 1)
        let db = levels.db(slot)
        let active = levels.isActive(slot)
        let muted = levels.isMuted(slot)
        let path = NSBezierPath(roundedRect: r, xRadius: 3, yRadius: 3)
        if !active {
            NSColor.quaternaryLabelColor.setFill()
        } else if levels.isFade {
            NSColor.systemYellow.withAlphaComponent(0.55).setFill()
        } else {
            // A value box is dark whatever it holds, as QLab's are; the number says how loud.
            Self.valueBoxFill.setFill()
        }
        path.fill()
        NSColor.separatorColor.setStroke()
        path.lineWidth = 0.5
        path.stroke()
        if slot == selection {
            NSColor.keyboardFocusIndicatorColor.setStroke()
            path.lineWidth = 2
            path.stroke()
        }
        if gangMode {
            guard case .output(let o) = slot, !hidesGangs, let g = levels.gang(of: o) else { return }
            centred(
                LevelSet.gangLetter(g), in: r,
                attributes: [
                    .font: NSFont.systemFont(ofSize: 11, weight: .semibold), .foregroundColor: NSColor.labelColor,
                ])
            return
        }
        guard active, let db else { return }
        // A crosspoint that is off (not listed, so silent) is an empty box, as QLab draws it (an empty
        // box is -inf, manual p. 182); a muted one still shows its level.
        if case .cross = slot, db <= LevelText.silence, !muted { return }
        let text = mixed.contains(slot) ? loc("inspector.mixed.level") : (muted ? "M " : "") + LevelText.format(db)
        centred(
            text, in: r,
            attributes: [
                .font: NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .regular),
                .foregroundColor: mixed.contains(slot)
                    ? NSColor.secondaryLabelColor : muted ? NSColor.tertiaryLabelColor : NSColor.labelColor,
            ])
    }

    private func gangColour(_ g: Int) -> NSColor {
        let palette: [NSColor] = [.systemTeal, .systemPink, .systemIndigo, .systemOrange, .systemGreen, .systemPurple]
        return palette[g % palette.count].withAlphaComponent(0.35)
    }

    static let labelFont = NSFont.systemFont(ofSize: 10)

    /// The text drawn under cue output `o`'s box: its name from the patch (a two-line name on one
    /// line) or its number, with its gang letter; cut in the middle to the column's width, so
    /// names that differ only at the end ("Surround L", "Surround R") still read apart.
    func columnLabel(_ o: Int) -> String {
        let name = outputNames.indices.contains(o) ? outputNames[o] : ""
        var text = name.isEmpty ? "\(o + 1)" : name.replacingOccurrences(of: "\n", with: " ")
        if !hidesGangs, let g = levels?.gang(of: o) { text += " " + LevelSet.gangLetter(g) }
        return Self.middleCut(text, width: Self.cellW - 4, font: Self.labelFont)
    }

    /// `text`, or its start and end with an ellipsis between, as wide as `width` at most.
    static func middleCut(_ text: String, width: CGFloat, font: NSFont) -> String {
        func w(_ s: String) -> CGFloat { (s as NSString).size(withAttributes: [.font: font]).width }
        guard w(text) > width else { return text }
        let chars = Array(text)
        var keep = chars.count - 1
        while keep > 0 {
            let head = keep - keep / 2
            let candidate = String(chars.prefix(head)) + "…" + String(chars.suffix(keep - head))
            if w(candidate) <= width { return candidate }
            keep -= 1
        }
        return "…"
    }

    /// Where the two captions' text starts: "inputs" centred over the row heads, "crosspoints" centred over the
    /// output columns, kept inside them and clear of "inputs" (one column is narrower than the word), and left
    /// out with no column to name (a Fade with no target yet), so neither is drawn over the other.
    static func captionPlaces(outputCount: Int) -> [(text: String, at: NSPoint)] {
        let attributes: [NSAttributedString.Key: Any] = [.font: labelFont]
        func size(_ text: String) -> NSSize { NSAttributedString(string: text, attributes: attributes).size() }
        let y = captionTop + captionH / 2
        let inputs = loc("levels.inputs")
        let inputsSize = size(inputs)
        let inputsAt = NSPoint(x: (headW - inputsSize.width) / 2, y: y - inputsSize.height / 2)
        guard outputCount > 0 else { return [(inputs, inputsAt)] }
        let cross = loc("levels.crosspoints")
        let crossSize = size(cross)
        let columns = NSRect(x: headW, y: captionTop, width: CGFloat(outputCount) * cellW, height: captionH)
        let centred = min(columns.midX - crossSize.width / 2, columns.maxX - crossSize.width)
        let x = max(inputsAt.x + inputsSize.width + 3, centred)
        return [(inputs, inputsAt), (cross, NSPoint(x: x, y: y - crossSize.height / 2))]
    }

    private func centred(_ text: String, in r: NSRect, attributes: [NSAttributedString.Key: Any]) {
        let s = NSAttributedString(string: text, attributes: attributes)
        let size = s.size()
        s.draw(at: NSPoint(x: r.midX - size.width / 2, y: r.midY - size.height / 2))
    }

    // MARK: Mouse and keys

    override func mouseDown(with event: NSEvent) {
        onPress?(true)
        window?.makeFirstResponder(self)
        let p = convert(event.locationInWindow, from: nil)
        dragSlot = slot(at: p)
        dragging = false
        pendingClick?.cancel()
        pendingClick = nil
        guard let s = dragSlot else { return }
        pressOnChosen = s == selection && event.clickCount == 1
        selection = s
        onSelect?(s)
        if event.clickCount == 2, !isLocked {
            dragSlot = nil
            onPress?(false)
            return onType?(s) ?? ()
        }
        dragStartY = p.y
        // From -inf a drag starts at the bottom of the fader's travel; a Fade's input level not yet
        // on starts where the input is unless the cue says otherwise, 0 dB.
        var unset = limits.min
        if case .input = s { unset = 0 }
        dragStartDb = max(levels?.db(s) ?? unset, limits.min)
    }

    override func mouseDragged(with event: NSEvent) {
        guard !isLocked, !gangMode, let s = dragSlot, levels != nil else { return }
        let dy = dragStartY - convert(event.locationInWindow, from: nil).y  // up is louder
        guard dragging || abs(dy) >= 3 else { return }
        let first = !dragging
        dragging = true
        // QLab keeps a drag from passing 0 dB (manual p. 181); a level already above it may move down.
        // No drag passes the workspace's maximum.
        let ceiling = min(max(0, dragStartDb), limits.max)
        let db = min(ceiling, (dragStartDb + Double(dy) * 0.25).rounded(toPlaces: 1))
        onDrag?(s, db, first)
    }

    /// Right-click on a level: its Mute (a cue output, or a crosspoint that is routed).
    override func menu(for event: NSEvent) -> NSMenu? {
        guard !isLocked, !gangMode, let levels, let s = slot(at: convert(event.locationInWindow, from: nil)) else {
            return nil
        }
        selection = s
        onSelect?(s)
        let item = NSMenuItem(title: loc("levels.mute"), action: #selector(muteChosen(_:)), keyEquivalent: "")
        item.target = self
        item.representedObject = SlotBox(s)
        item.state = levels.isMuted(s) ? .on : .off
        switch s {
        case .master, .input: item.isEnabled = false
        case .output: break
        case .cross(let i, let o): item.isEnabled = levels.crosspoints[.init(input: i, output: o)] != nil
        }
        if levels.isFade { item.isEnabled = false }
        let menu = NSMenu()
        menu.addItem(item)
        return menu
    }

    @objc private func muteChosen(_ item: NSMenuItem) {
        if let box = item.representedObject as? SlotBox { onMute?(box.slot) }
    }

    /// Forgets a click on the chosen level that is waiting out the double-click time.
    func cancelPendingClick() {
        pendingClick?.cancel()
        pendingClick = nil
    }

    override func mouseUp(with event: NSEvent) {
        if dragging { onDragEnd?() }
        if !dragging, pressOnChosen, !isLocked, !gangMode, let s = dragSlot, let onClick = onClickChosen {
            let work = DispatchWorkItem { [weak self] in
                self?.pendingClick = nil
                onClick(s)
            }
            pendingClick = work
            DispatchQueue.main.asyncAfter(deadline: .now() + Self.clickWait(), execute: work)
        }
        pressOnChosen = false
        dragging = false
        dragSlot = nil
        onPress?(false)
    }

    /// The gesture is over, mouse-up or not: later events of this press do nothing.
    func forgetPress() {
        dragging = false
        dragSlot = nil
    }

    override func keyDown(with event: NSEvent) {
        let (dc, dr): (Int, Int)
        switch event.keyCode {
        case 123: (dc, dr) = (-1, 0)
        case 124: (dc, dr) = (1, 0)
        case 125: (dc, dr) = (0, 1)
        case 126: (dc, dr) = (0, -1)
        case 36, 76: return isLocked ? () : onType?(selection) ?? ()
        default: return super.keyDown(with: event)
        }
        // Column -1 is the master's and the input levels'; row 0 the outputs'; rows below are file channels.
        var col = -1
        var row = 0
        switch selection {
        case .master: break
        case .output(let o): col = o
        case .cross(let i, let o): (row, col) = (i + 1, o)
        case .input(let i): row = i + 1
        }
        col = max(-1, min(outputCount - 1, col + dc))
        row = max(0, min(inputs, row + dr))
        if row > 0, col < 0, !showsInputs { col = 0 }
        let next: LevelSet.Slot =
            row == 0
            ? (col < 0 ? .master : .output(col)) : col < 0 ? .input(row - 1) : .cross(input: row - 1, output: col)

        selection = next
        // An arrow can choose a box scrolled out of view: 128 columns are far wider than the tab.
        scrollToVisible(rect(of: next))
        onSelect?(next)
    }

    // MARK: Accessibility

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .group }
    override func accessibilityValue() -> Any? {
        "\(inputs) x \(outputCount)"
    }
}

private final class SlotBox: NSObject {
    let slot: LevelSet.Slot
    init(_ slot: LevelSet.Slot) { self.slot = slot }
}

extension Double {
    fileprivate func rounded(toPlaces places: Int) -> Double {
        let f = pow(10.0, Double(places))
        return (self * f).rounded() / f
    }
}
