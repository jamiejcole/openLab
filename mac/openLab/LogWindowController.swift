// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

extension LogLevel {
    /// Higher is worse; the filter shows a level and everything worse.
    var severity: Int {
        switch self {
        case .error: return 3
        case .warn: return 2
        case .info: return 1
        case .debug: return 0
        }
    }

    var title: String { loc("log.level.\(rawValue)") }
}

/// The log window never takes the keyboard: GO and the transport keys must reach the workspace
/// window while it is in front. (`becomesKeyOnlyIfNeeded` is not enough: a table view asks for
/// key on a click.)
final class LogPanel: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

/// The show log window (DX-02): the engine's recent records (`log_tail`, fetched when the window
/// opens or on Refresh) followed by those pushed since (`log_entry`), oldest first with the newest
/// at the bottom, bounded, filterable by level. A gap in the record numbers (or `status.log_seq`
/// ahead of them) reads just the missing ones. It reads the store only.
@MainActor
final class LogWindowController: NSWindowController, NSTableViewDataSource, NSTableViewDelegate {
    struct Row: Hashable {
        /// Empty for a note the app made (it has no engine timestamp).
        let time: String
        let level: LogLevel
        let kind: String
        let message: String
        /// Where the engine says the input came from (`ui`, `osc <ip>`); nil for a note or a record with none.
        var source: String?
    }

    static let maxRows = 1000
    /// Filter menu order: the entry's `minimum` is the least severe level shown.
    static let filters: [(key: String, minimum: LogLevel)] = [
        ("log.filter.all", .debug), ("log.filter.info", .info), ("log.filter.warn", .warn),
        ("log.filter.error", .error),
    ]

    let store: WorkspaceStore
    let table = NSTableView()
    let filterPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    let refreshButton = NSButton(title: loc("log.refresh"), target: nil, action: nil)
    let note = NSTextField(labelWithString: "")
    /// The cue tick chooses whether cue starts and the inputs that trigger cues (from any source)
    /// are listed; it is this page's own and starts on. The two OSC ticks are the workspace's
    /// `log_osc_in` and `log_osc_out` settings: whether the engine records OSC arriving and OSC
    /// sent by Network cues at all (off until asked, saved with the show, as in QLab). Every other
    /// record (warnings, devices, documents) is always listed.
    let cueTriggersCheck = NSButton(checkboxWithTitle: loc("log.tick.cue"), target: nil, action: nil)
    let oscInputCheck = NSButton(checkboxWithTitle: loc("log.tick.oscIn"), target: nil, action: nil)
    let oscOutputCheck = NSButton(checkboxWithTitle: loc("log.tick.oscOut"), target: nil, action: nil)
    /// The workspace's `log_midi_in` and `log_midi_out` settings, as the OSC ticks.
    let midiInputCheck = NSButton(checkboxWithTitle: loc("log.tick.midiIn"), target: nil, action: nil)
    let midiOutputCheck = NSButton(checkboxWithTitle: loc("log.tick.midiOut"), target: nil, action: nil)
    let searchField = NSSearchField()
    let clearButton = NSButton(title: loc("log.clear"), target: nil, action: nil)
    /// The sentence over a log with nothing to show: no records yet, or none the filter lets through.
    private(set) var emptyLabel: NSTextField?
    private let scroll = NSScrollView()
    private(set) var rows: [Row] = []
    private(set) var visible: [Row] = []
    private var dropped: UInt64 = 0
    /// Records up to this number were cleared from the page (the engine keeps them in its log
    /// file); a re-read of the tail drops them again. 0: none cleared in this run.
    private var clearedUpTo: UInt64 = 0
    private var tailFailed = false
    private var gapSub: AnyCancellable?
    private var pushSub: AnyCancellable?
    private var runSub: AnyCancellable?
    private var noteSub: AnyCancellable?
    private var modelSub: AnyCancellable?
    /// OSC ticks clicked and not answered yet: they stay as clicked until the engine says.
    private var ticksWaiting: [WorkspaceSwitch: Int] = [:]
    /// The engine's records held, oldest first, by record number (`seq`; 0: a tail from an engine
    /// that numbers none). Only `log_tail` and `log_entry` feed it: `log` notices are the same
    /// records again (docs/protocol.md "Show log entries and status").
    private var records: [(seq: UInt64, row: Row)] = []
    /// Notes the app made (no record number): `after` is the newest record number held when each
    /// was made, so it shows where it happened and survives a re-read or a new run.
    private var notes: [(after: UInt64, row: Row)] = []
    /// Every record up to this number is in `records` (or was dropped from the ring): a gap
    /// re-read starts above it. 0: nothing known, the next read is the whole tail.
    private var contiguous: UInt64 = 0
    /// Bumped on a new engine run: a read begun before it describes the old run and is dropped.
    private var epoch = 0
    /// A gap re-read is out; `gapAgain`: another gap came meanwhile (one more re-read follows),
    /// to the newest record number any of them named.
    private var gapRefreshing = false
    private var gapAgain = false
    private var gapNewest: UInt64 = 0
    private let timeFormatter: DateFormatter = {
        let f = DateFormatter()
        f.dateFormat = "HH:mm:ss.SSS"
        return f
    }()

    var minimumLevel: LogLevel {
        Self.filters[max(0, min(filterPopup.indexOfSelectedItem, Self.filters.count - 1))].minimum
    }

    init(store: WorkspaceStore) {
        self.store = store
        let window = LogPanel(
            contentRect: NSRect(x: 0, y: 0, width: 820, height: 440),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .utilityWindow, .nonactivatingPanel],
            backing: .buffered, defer: false)
        window.hidesOnDeactivate = false
        window.title = loc("log.title")
        window.identifier = NSUserInterfaceItemIdentifier(AX.logWindow)
        window.isReleasedWhenClosed = false
        window.minSize = NSSize(width: 480, height: 240)
        super.init(window: window)
        window.contentView = buildContent()
        rebuild()
        notes = store.appNotes.map { (0, Row(time: "", level: $0.level, kind: "", message: $0.message)) }
        rebuild()
        noteSub = store.logNotes.sink { [weak self] note in
            MainActor.assumeIsolated { self?.addNote(note) }
        }
        pushSub = store.logPushes.sink { [weak self] push in
            MainActor.assumeIsolated { self?.append(seq: push.seq, entry: push.entry) }
        }
        // Records the engine made but did not push: an open window reads what is missing.
        gapSub = store.logGaps.sink { [weak self] newest in
            MainActor.assumeIsolated {
                guard let self, self.isOpen() else { return }
                self.refreshAfterGap(newest: newest)
            }
        }
        // A new connection may be a new engine run, whose records count from 1 again: what is
        // held is of the old one, and numbers below it would be taken for records already shown.
        runSub = store.logRuns.sink { [weak self] in
            MainActor.assumeIsolated { self?.newRun() }
        }
        // `$model` tells before the store holds the new model, so the value it gives is read.
        modelSub = store.$model.sink { [weak self] model in
            MainActor.assumeIsolated { self?.renderOscTicks(model) }
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    // MARK: Data

    private func newRun() {
        epoch += 1
        records = []
        clearedUpTo = 0
        contiguous = 0
        // The old run's numbers mean nothing now; the notes stay, before the new run's records.
        notes = notes.map { (0, $0.row) }
        tailFailed = false
        rebuild()
        if isOpen() { refreshAfterGap(newest: 0) }
    }

    /// A burst of gaps (a slow client under a log burst) must not start a re-read each: one is in
    /// flight at a time and the gaps meanwhile fold into a single one after it.
    private func refreshAfterGap(newest: UInt64) {
        gapNewest = max(gapNewest, newest)
        guard !gapRefreshing else {
            gapAgain = true
            return
        }
        gapRefreshing = true
        Task {
            repeat {
                gapAgain = false
                let target = gapNewest
                gapNewest = 0
                await refresh(newest: target)
            } while gapAgain
            gapRefreshing = false
        }
    }

    /// Fetches the engine's records again. A failure leaves what is shown with a note: a log
    /// window that goes blank is no use in a fault. `newest`: the record number a gap read must
    /// reach, which reads only what is above the last contiguous one (at most the ring's worth);
    /// 0, or nothing held yet: the whole tail.
    func refresh(newest: UInt64 = 0) async {
        // Another computer keeps its show log to itself, and this Mac's says nothing of that show.
        guard !store.isRemote else { return rebuild() }
        var count = UInt64(Self.maxRows)
        var merge = false
        if newest > 0, contiguous > 0 {
            guard newest > contiguous else { return }  // already held
            count = min(count, newest - contiguous)
            merge = true
        }
        let started = epoch
        switch await store.logTail(max: UInt32(count)) {
        case .success(let result):
            guard started == epoch else { return }
            apply(tail: result.entries, dropped: result.dropped, seq: result.seq, merge: merge)
        case .failure:
            guard started == epoch else { return }
            tailFailed = true
            rebuild()
        }
    }

    /// `seq`: the number of the newest record in `entries` (0: unnumbered, so nothing can be
    /// merged). `merge`: `entries` are only the newest ones, to join those held.
    func apply(tail entries: [ShowLogEntry], dropped: UInt64, seq: UInt64 = 0, merge: Bool = false) {
        if seq == 0 || entries.isEmpty && !merge {
            records = entries.map { (0, row($0)) }
            contiguous = seq
        } else {
            let first = seq >= UInt64(entries.count) ? seq - UInt64(entries.count) + 1 : 1
            let fresh = entries.enumerated().map { (first + UInt64($0.offset), row($0.element)) }
            let older = merge ? records.filter { $0.seq > 0 && $0.seq < first } : []
            // Pushed records above the read stay; those inside it are in it.
            let newer = records.filter { $0.seq > seq }
            records = (older + fresh + newer).filter { $0.seq > clearedUpTo }
            contiguous = max(contiguous, seq)
            advanceContiguous()
        }
        trim()
        self.dropped = dropped
        tailFailed = false
        rebuild()
    }

    private func advanceContiguous() {
        for r in records where r.seq > contiguous {
            guard r.seq == contiguous + 1 else { break }
            contiguous = r.seq
        }
    }

    private func trim() {
        if records.count > Self.maxRows { records.removeFirst(records.count - Self.maxRows) }
    }

    private func row(_ e: ShowLogEntry) -> Row {
        Row(
            time: timeFormatter.string(from: Date(timeIntervalSince1970: Double(e.timeMs) / 1000)),
            level: e.level, kind: e.kind.raw, message: text(of: e), source: e.source)
    }

    /// The engine logs a warning as `warning` and its wire record; the page says it in the
    /// words the Warnings page uses, never as wire JSON with ids.
    func text(of e: ShowLogEntry) -> String {
        let prefix = "warning "
        guard e.message.hasPrefix(prefix),
            let data = e.message.dropFirst(prefix.count).data(using: .utf8),
            let w = try? JSONDecoder().decode(WireWarning.self, from: data)
        else { return e.message }
        return ProblemText.warning(w, label: WarningRows.labeler(store.model))
    }

    /// A pushed record: one at or below a number already held is already shown.
    private func append(seq: UInt64, entry: ShowLogEntry) {
        guard seq > contiguous, seq > (records.last?.seq ?? 0) else { return }
        records.append((seq, row(entry)))
        if seq == contiguous + 1 { contiguous = seq }
        trim()
        rebuild()
    }

    private func addNote(_ note: LogEntry) {
        notes.append((records.last?.seq ?? 0, Row(time: "", level: note.level, kind: "", message: note.message)))
        if notes.count > Self.maxRows { notes.removeFirst(notes.count - Self.maxRows) }
        rebuild()
    }

    private func rebuild() {
        // A note goes before the first record made after it.
        var merged: [Row] = []
        var next = 0
        for r in records {
            while next < notes.count, notes[next].after < r.seq {
                merged.append(notes[next].row)
                next += 1
            }
            merged.append(r.row)
        }
        merged += notes[next...].map(\.row)
        rows = Array(merged.suffix(Self.maxRows))
        let wasAtBottom = isAtBottom
        visible = rows.filter(shows)
        guard isViewLoaded else { return }
        table.reloadData()
        emptyLabel?.isHidden = !visible.isEmpty
        emptyLabel?.stringValue = loc(rows.isEmpty ? "log.empty" : "log.empty.filtered")
        if wasAtBottom, !visible.isEmpty { table.scrollRowToVisible(visible.count - 1) }
        var parts: [String] = []
        if tailFailed { parts.append(loc("log.tailFailed")) }
        if dropped > 0 { parts.append(String(format: loc("log.dropped"), Int(dropped))) }
        note.stringValue = parts.joined(separator: "  ")
    }

    /// The inputs that start or stop cues, an OSC peer's included: a record of these kinds is listed
    /// only while the cue tick is on.
    private static let cueKinds: Set<String> = ["go", "transport", "trigger", "cue_start", "cue_stop"]

    /// Whether a record passes the level, the ticks and the search.
    func shows(_ r: Row) -> Bool {
        guard r.level.severity >= minimumLevel.severity else { return false }
        // Warnings and errors are always listed, whatever the ticks say.
        // The OSC ticks decide what the engine records, not what is listed: rows recorded while
        // they were on stay.
        if r.level.severity < LogLevel.warn.severity, Self.cueKinds.contains(r.kind),
            cueTriggersCheck.state == .off
        {
            return false
        }
        let words = searchField.stringValue.trimmingCharacters(in: .whitespaces)
        guard !words.isEmpty else { return true }
        return [r.time, r.level.title, r.kind, r.message, r.source ?? ""].contains {
            $0.range(of: words, options: [.caseInsensitive, .diacriticInsensitive]) != nil
        }
    }

    /// Empties the page (the Empty Log button): the records and notes held go; the engine's log file and
    /// ring are untouched, and only newer records show from now on.
    func clearLogs() {
        clearedUpTo = max(records.last?.seq ?? 0, contiguous)
        records = []
        notes = []
        dropped = 0
        tailFailed = false
        rebuild()
    }

    /// Whether the log is on show: its own window, or the status window it is a page of (which says
    /// so with this).
    lazy var isOpen: () -> Bool = { [weak self] in self?.window?.isVisible == true }

    /// Scrolls to the newest record. Laid out first: a page not yet drawn has no rows in view.
    func showNewest() {
        guard !visible.isEmpty else { return }
        scroll.window?.layoutIfNeeded()
        table.scrollRowToVisible(visible.count - 1)
    }

    private var isViewLoaded: Bool { window?.contentView != nil }

    private var isAtBottom: Bool {
        guard isViewLoaded else { return true }
        return scroll.contentView.bounds.maxY >= table.bounds.maxY - 2
    }

    // MARK: Views

    private func buildContent() -> NSView {
        for (i, f) in Self.filters.enumerated() {
            filterPopup.addItem(withTitle: loc(f.key))
            filterPopup.item(at: i)?.tag = i
        }
        filterPopup.selectItem(at: 0)
        filterPopup.target = self
        filterPopup.action = #selector(filterChanged)
        filterPopup.setAX(AX.logLevelFilter, label: loc("log.filter.label"))
        refreshButton.bezelStyle = .rounded
        refreshButton.target = self
        refreshButton.action = #selector(refreshClicked)
        note.textColor = .secondaryLabelColor
        note.lineBreakMode = .byTruncatingTail
        for (check, id, tip) in [
            (cueTriggersCheck, AX.logCueTick, "log.tick.cue.help"),
            (oscInputCheck, AX.logOscInTick, "log.tick.oscIn.help"),
            (oscOutputCheck, AX.logOscOutTick, "log.tick.oscOut.help"),
            (midiInputCheck, AX.logMidiInTick, "log.tick.midiIn.help"),
            (midiOutputCheck, AX.logMidiOutTick, "log.tick.midiOut.help"),
        ] {
            check.target = self
            check.action = check === cueTriggersCheck ? #selector(filterChanged) : #selector(oscTickClicked)
            check.toolTip = loc(tip)
            check.setAX(id, label: check.title)
        }
        cueTriggersCheck.state = .on
        renderOscTicks(store.model)
        searchField.placeholderString = loc("log.search")
        searchField.sendsSearchStringImmediately = true
        searchField.target = self
        searchField.action = #selector(filterChanged)
        searchField.setAX(AX.logSearch, label: loc("log.search"))
        searchField.widthAnchor.constraint(equalToConstant: 180).isActive = true
        clearButton.bezelStyle = .rounded
        clearButton.target = self
        clearButton.action = #selector(clearClicked)
        clearButton.setAX(AX.logClear, label: loc("log.clear"))
        let ticks = NSStackView(views: [
            cueTriggersCheck, oscInputCheck, oscOutputCheck, midiInputCheck, midiOutputCheck,
        ])
        ticks.spacing = 12
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let bar = NSStackView(views: [ticks, spacer, searchField])
        bar.spacing = 8
        let foot = NSStackView(views: [
            clearButton, NSTextField(labelWithString: loc("log.filter.label")), filterPopup, refreshButton, note,
        ])
        foot.spacing = 8

        for (id, key, width) in [
            ("time", "log.column.time", 100), ("level", "log.column.level", 64), ("kind", "log.column.kind", 80),
            ("message", "log.column.message", 520),
        ] {
            let c = NSTableColumn(identifier: NSUserInterfaceItemIdentifier(id))
            c.title = loc(key)
            c.width = CGFloat(width)
            c.minWidth = 40
            if id == "message" { c.resizingMask = .autoresizingMask }
            table.addTableColumn(c)
        }
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        table.dataSource = self
        table.delegate = self
        table.setAX(AX.logTable, label: loc("log.title"))
        table.allowsMultipleSelection = true
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.borderType = .bezelBorder
        emptyLabel = EmptyState.label(loc("log.empty"), over: scroll, top: 48, identifier: "log-empty")

        let root = NSStackView(views: [bar, scroll, foot])
        root.orientation = .vertical
        root.alignment = .leading
        root.spacing = 8
        root.edgeInsets = NSEdgeInsets(top: 10, left: 10, bottom: 10, right: 10)
        scroll.widthAnchor.constraint(equalTo: root.widthAnchor, constant: -20).isActive = true
        bar.widthAnchor.constraint(equalTo: root.widthAnchor, constant: -20).isActive = true
        return root
    }

    @objc func filterChanged() { rebuild() }

    private func check(for item: WorkspaceSwitch) -> NSButton {
        switch item {
        case .logOscOut: return oscOutputCheck
        case .logMidiIn: return midiInputCheck
        case .logMidiOut: return midiOutputCheck
        default: return oscInputCheck
        }
    }

    /// The OSC ticks show the workspace's settings, except one clicked and not answered yet.
    private func renderOscTicks(_ model: WorkspaceModel?) {
        for item in [WorkspaceSwitch.logOscIn, .logOscOut, .logMidiIn, .logMidiOut] {
            let box = check(for: item)
            box.isEnabled = model != nil
            if ticksWaiting[item, default: 0] == 0 { box.state = item.isOn(in: model) == true ? .on : .off }
        }
    }

    /// An OSC tick turns the engine's recording of those messages on or off for this workspace
    /// (an edit of the show, as any workspace setting); a refused edit puts the tick back.
    @objc func oscTickClicked(_ sender: NSButton) {
        let item =
            [WorkspaceSwitch.logOscIn, .logOscOut, .logMidiIn, .logMidiOut].first { check(for: $0) === sender }
            ?? .logOscIn
        let on = sender.state == .on
        ticksWaiting[item, default: 0] += 1
        Task {
            _ = await store.send(command: .setSwitch(item, on))
            ticksWaiting[item, default: 1] -= 1
            renderOscTicks(store.model)
        }
    }

    @objc func clearClicked() { clearLogs() }
    @objc private func refreshClicked() { Task { await refresh() } }

    // MARK: Table

    func numberOfRows(in tableView: NSTableView) -> Int { visible.count }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard visible.indices.contains(row), let id = tableColumn?.identifier.rawValue else { return nil }
        let r = visible[row]
        let key = NSUserInterfaceItemIdentifier(id)
        // No margin: the words start under their column's title.
        let cell = tableView.makeView(withIdentifier: key, owner: nil) as? TextLineCell ?? TextLineCell(margin: 0)
        cell.identifier = key
        let field = cell.label
        field.font = .monospacedDigitSystemFont(ofSize: 11, weight: id == "level" ? .semibold : .regular)
        field.textColor = r.level == .error && id != "time" ? .systemRed : .labelColor
        switch id {
        case "time": field.stringValue = r.time
        // The level is a word, so an error does not depend on its colour to be seen.
        case "level": field.stringValue = r.level.title
        case "kind": field.stringValue = r.kind
        default: field.stringValue = r.message
        }
        field.toolTip = id == "message" ? r.message : nil
        return cell
    }
}
