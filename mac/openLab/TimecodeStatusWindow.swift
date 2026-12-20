// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// One cue list following incoming timecode, as the Timecode Status window lists it.
struct TimecodeIncomingRow: Equatable {
    /// The workspace's doc and the list's id: unique among every open workspace.
    let id: String
    let list: String
    let workspace: String
    /// The kind and the source: `MTC – Keys`, `LTC – Desk – Mic in, channel 2`.
    let source: String
    let state: TimecodeInputStatus.State?
    let problem: TimecodeInputStatus.Problem?
    /// The code now at the list's labels, or a dashed label.
    let code: String
    /// The state in words, with a warning when the stream's format is not the list's.
    let detail: String
    let mismatch: Bool
    /// While freewheeling: the share of the freewheel time left, 0 to 1.
    let freewheelLeft: Double?
    let onStop: TimecodeSyncSettings.OnStop
    /// When it began running (`TimecodeInputOrder`); 0: not running.
    let order: UInt64
}

/// A Timecode cue sending LTC, as the Timecode Status window lists it.
struct TimecodeOutgoingRow: Equatable {
    let id: String
    let cue: String
    let workspace: String
    let code: String
    let order: UInt64
}

/// The Timecode Status window (TRG-04; QLab 5 manual p. 167, UI map `window.timecode-status`): one for the
/// app, opened from the Window menu. Incoming lists every cue list of every open workspace that follows
/// timecode, with its state mark (running; freewheeling as a disc coloured by what happens at its end,
/// emptying as the time runs out; waiting), its source and the code it reads; Outgoing lists the running
/// Timecode cues and the code each sends. Each section's Show opens a large monitor of its stream that
/// started last. Float keeps the window above the workspace windows. Like the Override Controls panel it
/// never becomes key, so GO and Esc keep going to the workspace behind it.
@MainActor
final class TimecodeStatusWindowController: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    private(set) var window: NSPanel?
    let incomingTable = NSTableView()
    let outgoingTable = NSTableView()
    let floatCheck = NSButton(checkboxWithTitle: loc("timecodeStatus.float"), target: nil, action: nil)
    let showIncomingButton = NSButton(title: loc("timecodeStatus.show"), target: nil, action: nil)
    let showOutgoingButton = NSButton(title: loc("timecodeStatus.show"), target: nil, action: nil)
    private(set) var incoming: [TimecodeIncomingRow] = []
    private(set) var outgoing: [TimecodeOutgoingRow] = []
    /// The large monitor, while one is open, and which section it shows.
    private(set) var monitor: TimecodeMonitorWindow?

    var isVisible: Bool { window?.isVisible == true }
    /// Drawn off screen for a picture of it (the scenario runner), so it is kept up to date unshown.
    private(set) var drawnOffscreen = false
    /// Whether anything shows the rows now: the window, its monitor, or a picture being made.
    var isLive: Bool { isVisible || drawnOffscreen || monitor?.window.isVisible == true }

    func show() {
        let w = window ?? makeWindow()
        w.orderFrontRegardless()
    }

    /// The window, made but never ordered on screen, kept up to date as if shown.
    func drawOffscreen() -> NSPanel {
        drawnOffscreen = true
        return window ?? makeWindow()
    }

    func close() {
        window?.close()
        monitor?.window.close()
    }

    /// Draws the rows (only those that changed are redrawn) and the monitor's stream.
    func sync(incoming: [TimecodeIncomingRow], outgoing: [TimecodeOutgoingRow]) {
        let reloadIn = incoming.map(\.id) != self.incoming.map(\.id)
        let changedIn = IndexSet(incoming.indices.filter { reloadIn || incoming[$0] != self.incoming[$0] })
        let reloadOut = outgoing.map(\.id) != self.outgoing.map(\.id)
        let changedOut = IndexSet(outgoing.indices.filter { reloadOut || outgoing[$0] != self.outgoing[$0] })
        self.incoming = incoming
        self.outgoing = outgoing
        if reloadIn {
            incomingTable.reloadData()
        } else if !changedIn.isEmpty {
            incomingTable.reloadData(
                forRowIndexes: changedIn, columnIndexes: IndexSet(0..<incomingTable.numberOfColumns))
        }
        if reloadOut {
            outgoingTable.reloadData()
        } else if !changedOut.isEmpty {
            outgoingTable.reloadData(
                forRowIndexes: changedOut, columnIndexes: IndexSet(0..<outgoingTable.numberOfColumns))
        }
        showIncomingButton.isEnabled = !incoming.isEmpty
        showOutgoingButton.isEnabled = !outgoing.isEmpty
        monitor?.show(monitorText)
    }

    /// What the monitor shows: its section's stream that started last (the first listed while none runs).
    var monitorText: (title: String, code: String) {
        switch monitor?.section {
        case .outgoing?:
            guard let row = outgoing.max(by: { $0.order < $1.order }) else { return ("", loc("timecode.noFrame")) }
            return (row.cue, row.code)
        default:
            guard let row = incoming.max(by: { $0.order < $1.order }) else { return ("", loc("timecode.noFrame")) }
            return ("\(row.list) – \(row.workspace)", row.code)
        }
    }

    @objc private func floatClicked() {
        window?.level = floatCheck.state == .on ? .floating : .normal
    }

    @objc private func showClicked(_ sender: NSButton) {
        let section: TimecodeMonitorWindow.Section = sender === showOutgoingButton ? .outgoing : .incoming
        let m = monitor ?? TimecodeMonitorWindow()
        monitor = m
        m.section = section
        m.show(monitorText)
        m.window.orderFrontRegardless()
    }

    // MARK: Table

    func numberOfRows(in tableView: NSTableView) -> Int {
        tableView === incomingTable ? incoming.count : outgoing.count
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard let column = tableColumn?.identifier.rawValue else { return nil }
        if tableView === incomingTable, incoming.indices.contains(row) {
            let r = incoming[row]
            switch column {
            case "mark":
                let mark = TimecodeStateMark()
                mark.row = r
                return mark
            case "list":
                // A long list name gives way before its workspace does.
                return TwoLineCell(r.list, r.source, tail: r.workspace.isEmpty ? "" : " – \(r.workspace)")
            default:
                let cell = TwoLineCell(r.code, r.detail, monospaced: true)
                if r.mismatch || r.problem != nil { cell.second.textColor = MarkColour.caution }
                return cell
            }
        }
        if tableView === outgoingTable, outgoing.indices.contains(row) {
            let r = outgoing[row]
            switch column {
            case "mark":
                let mark = TimecodeStateMark()
                mark.sending = true
                return mark
            case "cue": return TwoLineCell(r.cue, r.workspace)
            default: return TwoLineCell(r.code, "", monospaced: true)
            }
        }
        return nil
    }

    // MARK: Layout

    private func makeTable(_ table: NSTableView, _ columns: [(String, String, CGFloat)], id: String) -> NSScrollView {
        for (key, title, width) in columns {
            let c = NSTableColumn(identifier: NSUserInterfaceItemIdentifier(key))
            c.title = title
            c.width = width
            c.minWidth = key == "mark" ? width : 60
            c.resizingMask = key == "mark" ? [] : .autoresizingMask
            table.addTableColumn(c)
        }
        // The last column takes what the others leave, so it ends at the window's edge and its words
        // are cut there with an ellipsis.
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        // Rows run the full width under the header, as the other tables do, not inset bands.
        if #available(macOS 11.0, *) { table.style = .fullWidth }
        table.rowHeight = 34
        table.usesAlternatingRowBackgroundColors = true
        table.selectionHighlightStyle = .none
        table.dataSource = self
        table.delegate = self
        table.setAccessibilityIdentifier(id)
        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.borderType = .noBorder
        return scroll
    }

    private func section(_ titleKey: String, _ button: NSButton, _ scroll: NSScrollView) -> NSView {
        let title = NSTextField(labelWithString: loc(titleKey))
        title.font = .systemFont(ofSize: 17)
        button.bezelStyle = .roundRect
        button.target = self
        button.action = #selector(showClicked(_:))
        let head = NSStackView(views: [title, NSView(), button])
        head.orientation = .horizontal
        head.edgeInsets = NSEdgeInsets(top: 10, left: 10, bottom: 6, right: 10)
        let s = NSStackView(views: [head, scroll])
        s.orientation = .vertical
        s.alignment = .width
        s.spacing = 0
        return s
    }

    private func makeWindow() -> NSPanel {
        let panel = NonKeyPanel(
            contentRect: NSRect(x: 0, y: 0, width: 520, height: 560),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .nonactivatingPanel], backing: .buffered,
            defer: false)
        panel.title = loc("timecodeStatus.window")
        panel.identifier = NSUserInterfaceItemIdentifier("timecode-status")
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        panel.becomesKeyOnlyIfNeeded = true
        panel.contentMinSize = NSSize(width: 360, height: 300)
        floatCheck.setAX("timecode-status-float", label: loc("timecodeStatus.float"))
        floatCheck.target = self
        floatCheck.action = #selector(floatClicked)
        floatCheck.controlSize = .small
        floatCheck.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        let accessory = NSTitlebarAccessoryViewController()
        let holder = NSView(frame: NSRect(x: 0, y: 0, width: floatCheck.fittingSize.width + 12, height: 22))
        floatCheck.frame = NSRect(
            x: 0, y: (22 - floatCheck.fittingSize.height) / 2, width: floatCheck.fittingSize.width,
            height: floatCheck.fittingSize.height)
        holder.addSubview(floatCheck)
        accessory.view = holder
        accessory.layoutAttribute = .trailing
        panel.addTitlebarAccessoryViewController(accessory)
        showIncomingButton.setAX("timecode-status-show-incoming", label: loc("timecodeStatus.showIncoming"))
        showOutgoingButton.setAX("timecode-status-show-outgoing", label: loc("timecodeStatus.showOutgoing"))
        let inScroll = makeTable(
            incomingTable,
            [("mark", "", 34), ("list", loc("timecodeStatus.list"), 260), ("code", loc("timecodeStatus.code"), 150)],
            id: "timecode-status-incoming")
        let outScroll = makeTable(
            outgoingTable,
            [("mark", "", 34), ("cue", loc("timecodeStatus.cue"), 280), ("code", loc("timecodeStatus.code"), 130)],
            id: "timecode-status-outgoing")
        let split = NSSplitView()
        split.isVertical = false
        split.dividerStyle = .thin
        split.addArrangedSubview(section("timecodeStatus.incoming", showIncomingButton, inScroll))
        split.addArrangedSubview(section("timecodeStatus.outgoing", showOutgoingButton, outScroll))
        panel.contentView = split
        panel.layoutIfNeeded()
        split.setPosition(panel.contentLayoutRect.height / 2, ofDividerAt: 0)
        for t in [incomingTable, outgoingTable] { t.sizeLastColumnToFit() }
        panel.center()
        window = panel
        showIncomingButton.isEnabled = !incoming.isEmpty
        showOutgoingButton.isEnabled = !outgoing.isEmpty
        return panel
    }
}

/// A table cell of one line over a second, smaller and fainter one. The first line's `tail` (a list's
/// workspace) follows it and is cut only once the first line has given all it can.
final class TwoLineCell: NSTableCellView {
    let first: NSTextField
    let firstTail: NSTextField
    let second: NSTextField

    /// The first line as drawn: its words, then its tail.
    var firstLine: String { first.stringValue + firstTail.stringValue }

    init(_ top: String, _ bottom: String, monospaced: Bool = false, tail: String = "") {
        first = NSTextField(labelWithString: top)
        firstTail = NSTextField(labelWithString: tail)
        second = NSTextField(labelWithString: bottom)
        super.init(frame: .zero)
        first.font =
            monospaced
            ? .monospacedDigitSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
            : .systemFont(ofSize: NSFont.systemFontSize)
        second.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        second.textColor = .secondaryLabelColor
        firstTail.font = first.font
        firstTail.isHidden = tail.isEmpty
        for l in [first, firstTail, second] {
            l.lineBreakMode = .byTruncatingTail
            l.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        firstTail.setContentCompressionResistancePriority(.defaultLow + 1, for: .horizontal)
        let line = NSStackView(views: [first, firstTail])
        line.orientation = .horizontal
        line.spacing = 0
        line.alignment = .firstBaseline
        let s = NSStackView(views: [line, second])
        s.orientation = .vertical
        s.alignment = .leading
        s.spacing = 0
        s.translatesAutoresizingMaskIntoConstraints = false
        addSubview(s)
        NSLayoutConstraint.activate([
            s.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 4),
            s.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor, constant: -4),
            s.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        textField = first
    }

    required init?(coder: NSCoder) { nil }
}

/// The state mark of a Timecode Status row: a green circle while the code runs (or a Timecode cue sends),
/// a disc while it freewheels (red when its end stops the cues, yellow when it pauses them, grey when it
/// leaves them) that empties as the time runs out, a grey ring while waiting, and a yellow ring for a
/// problem. Its accessibility label says which.
final class TimecodeStateMark: NSView {
    var row: TimecodeIncomingRow? {
        didSet { needsDisplay = true }
    }
    var sending = false {
        didSet { needsDisplay = true }
    }

    /// The colour a freewheel disc is drawn in: what happens to the cues when the time runs out.
    static func discColor(_ onStop: TimecodeSyncSettings.OnStop) -> NSColor {
        switch onStop {
        case .stop: return .systemRed
        case .pause: return .systemYellow
        case .nothing: return .systemGray
        }
    }

    /// What the mark shows, in words.
    var kind: String {
        if sending { return "running" }
        guard let row else { return "waiting" }
        if row.problem != nil { return "problem" }
        switch row.state {
        case .running?: return "running"
        case .freewheel?: return "freewheel-\(row.onStop.rawValue)"
        default: return "waiting"
        }
    }

    override func accessibilityLabel() -> String? { kind }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        let side = min(bounds.width, bounds.height, 14)
        let r = NSRect(x: bounds.midX - side / 2, y: bounds.midY - side / 2, width: side, height: side)
        switch kind {
        case "running":
            NSColor.systemGreen.setFill()
            NSBezierPath(ovalIn: r).fill()
        case let k where k.hasPrefix("freewheel"):
            let color = Self.discColor(row?.onStop ?? .pause)
            color.withAlphaComponent(0.3).setFill()
            NSBezierPath(ovalIn: r).fill()
            let share = min(max(row?.freewheelLeft ?? 1, 0), 1)
            let pie = NSBezierPath()
            let centre = NSPoint(x: r.midX, y: r.midY)
            pie.move(to: centre)
            pie.appendArc(
                withCenter: centre, radius: side / 2, startAngle: 90, endAngle: 90 - 360 * share, clockwise: true)
            pie.close()
            color.setFill()
            pie.fill()
        case "problem":
            NSColor.systemYellow.setStroke()
            let ring = NSBezierPath(ovalIn: r.insetBy(dx: 1, dy: 1))
            ring.lineWidth = 2
            ring.stroke()
        default:
            NSColor.systemGray.setStroke()
            let ring = NSBezierPath(ovalIn: r.insetBy(dx: 1, dy: 1))
            ring.lineWidth = 1.5
            ring.stroke()
        }
    }
}

/// The large monitor the Timecode Status window's Show opens: the code of its section's stream that
/// started last, as large as the window lets it be, with the stream's name above. Resizable; never key.
@MainActor
final class TimecodeMonitorWindow {
    enum Section { case incoming, outgoing }

    let window: NSPanel
    let view = TimecodeMonitorView()
    var section = Section.incoming

    init() {
        window = NonKeyPanel(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 240),
            styleMask: [.titled, .closable, .resizable, .nonactivatingPanel], backing: .buffered, defer: false)
        window.title = loc("timecodeStatus.monitor")
        window.identifier = NSUserInterfaceItemIdentifier("timecode-monitor")
        window.hidesOnDeactivate = false
        window.isReleasedWhenClosed = false
        window.contentMinSize = NSSize(width: 240, height: 100)
        window.contentView = view
        window.center()
    }

    func show(_ text: (title: String, code: String)) {
        guard view.title != text.title || view.code != text.code else { return }
        view.title = text.title
        view.code = text.code
        view.needsDisplay = true
    }
}

/// Draws the monitor's code in white on black, sized to the view.
final class TimecodeMonitorView: NSView {
    var title = ""
    var code = ""

    override func accessibilityLabel() -> String? { code }

    override func draw(_ dirtyRect: NSRect) {
        NSColor.black.setFill()
        bounds.fill()
        let titleSize = max(min(bounds.height * 0.08, 24), 10)
        let titleAttrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: titleSize), .foregroundColor: NSColor.lightGray,
        ]
        let titleText = NSAttributedString(string: title, attributes: titleAttrs)
        titleText.draw(
            in: NSRect(x: 12, y: bounds.maxY - titleSize * 1.6, width: bounds.width - 24, height: titleSize * 1.4))
        // Monospaced digits keep the code from jumping as it runs; the size fills the width or the height.
        let room = NSSize(width: bounds.width - 24, height: bounds.height - titleSize * 2)
        var size = room.height * 0.7
        let probe = NSAttributedString(
            string: code, attributes: [.font: NSFont.monospacedDigitSystemFont(ofSize: 100, weight: .medium)])
        let width100 = max(probe.size().width, 1)
        size = max(min(size, 100 * room.width / width100), 8)
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: size, weight: .medium), .foregroundColor: NSColor.white,
        ]
        let text = NSAttributedString(string: code, attributes: attrs)
        let s = text.size()
        text.draw(at: NSPoint(x: bounds.midX - s.width / 2, y: (bounds.height - titleSize * 2 - s.height) / 2))
    }
}
