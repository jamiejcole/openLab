// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// Choosing a cue's file in a show on another computer (NET-06; QLab 5 manual p. 330). The file has to be on
/// the show computer, so an open panel, which looks at this Mac, is no use: the show computer lists what is in
/// its show folder, the operator picks one, and the cue is pointed at it there by an ordinary edit. Laid out as
/// Find Missing Files. What the list says may be over by the time a file is chosen (a right taken away, Show
/// Mode, the link down, the file gone): the window then says so and nothing is changed.
@MainActor
final class ShowFilesWindowController: NSWindowController, NSWindowDelegate, NSTableViewDataSource,
    NSTableViewDelegate, NSSearchFieldDelegate
{
    /// One file: its path as it was listed, which is what opens it, and composed, cut into what the table shows.
    /// Two files can have names that differ only in how an accent is stored, which are equal strings here: `is`
    /// tells them apart.
    struct Row: Equatable {
        let path: String
        let name: String
        let folder: String

        init(_ path: String) {
            self.path = path
            let shown = path.precomposedStringWithCanonicalMapping
            let cut = shown.lastIndex(of: "/")
            name = cut.map { String(shown[shown.index(after: $0)...]) } ?? shown
            folder = cut.map { String(shown[..<$0]) } ?? ""
        }

        func `is`(_ file: String?) -> Bool { file.map { path.utf8.elementsEqual($0.utf8) } ?? false }
    }

    private enum Waiting { case nothing, list, choice }

    let store: WorkspaceStore
    /// The cue the file is for, and its type ("audio" or "video").
    let cue: ModelID
    let kind: String
    /// Whether the cue plays: its file is not replaced then, as by the panel for a show of ours.
    private let isBusy: @MainActor (Cue) -> Bool
    /// The window is gone.
    var onClose: (() -> Void)?

    private var waiting = Waiting.nothing
    /// The files, by folder and name; nil: not listed.
    private(set) var files: [Row]?
    private var isCut = false
    /// Those the search leaves.
    private(set) var rows: [Row] = []
    private var chosen: String?
    /// Why the last choice failed, and why the list could not be read.
    private var failed: String?
    private var unread: String?
    /// It could not be chosen from for a while: what it lists may be out of date.
    private var isStale = false
    private var isClosed = false
    /// The rows are being filled in: a selection that changes with them is not the operator's.
    private var isFilling = false
    private var subs: [AnyCancellable] = []
    /// How long files are: known of those a cue of the show has, which the show computer has read.
    private var lengths: [[UInt8]: Double] = [:]
    /// The latest list and the latest choice (tests wait for them).
    private(set) var listing: Task<Void, Never>?
    private(set) var choosing: Task<Void, Never>?

    let introLabel = NSTextField(labelWithString: "")
    let searchField = NSSearchField()
    let table = NSTableView()
    let scroll = NSScrollView()
    let emptyLabel = NSTextField(labelWithString: "")
    let messageLabel = NSTextField(wrappingLabelWithString: "")
    let chooseButton = NSButton(title: loc("showFiles.choose"), target: nil, action: nil)
    let cancelButton = NSButton(title: loc("alert.cancel"), target: nil, action: nil)

    static let leastSize = NSSize(width: 520, height: 320)

    init(store: WorkspaceStore, cue: Cue, isBusy: @escaping @MainActor (Cue) -> Bool) {
        self.store = store
        self.cue = cue.id
        self.isBusy = isBusy
        kind = cue.kindType
        chosen = cue.raw["kind"]?["media"]?.stringValue
        let window = PanicKeyWindow(
            contentRect: NSRect(x: 0, y: 0, width: 720, height: 440),
            styleMask: [.titled, .closable, .resizable, .miniaturizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.minSize = Self.leastSize
        window.setAccessibilityIdentifier("show-files-window")
        super.init(window: window)
        window.delegate = self
        build()
        subs = [
            store.rightsChanged.sink { [weak self] in MainActor.assumeIsolated { self?.rightsChanged() } },
            // After the store has the new values: a publisher tells of them before.
            store.$model.combineLatest(store.$mediaDurations).receive(on: DispatchQueue.main).sink { [weak self] _ in
                MainActor.assumeIsolated { self?.showChanged() }
            },
        ]
        showChanged()
        isStale = store.filesRefusal != nil
        if !isStale { list() }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    // MARK: The show while the window is up

    private func rightsChanged() {
        guard !isClosed else { return }
        if store.filesRefusal != nil { isStale = true }
        listIfStale()
        refresh()
    }

    /// A list from before it could not be used is read again once it can be.
    private func listIfStale() {
        guard isStale, waiting == .nothing, store.filesRefusal == nil else { return }
        list()
    }

    private func showChanged() {
        guard !isClosed, let model = store.model else { return }
        // Deleted, or made another kind, by somebody else.
        guard let shown = model.cue(cue), shown.kindType == kind else { return close() }
        window?.title = String(
            format: loc("showFiles.title"), WarningRows.cueTitle(shown, name: model.listName(shown)))
        var known: [[UInt8]: Double] = [:]
        for d in store.mediaDurations.values {
            guard let seconds = d.file, let file = model.cue(d.cue)?.raw["kind"]?["media"]?.stringValue
            else { continue }
            known[Array(file.utf8)] = seconds
        }
        if known != lengths {
            lengths = known
            fill()
        }
        refresh()
    }

    // MARK: The list

    private func list() {
        isStale = false
        unread = nil
        waiting = .list
        refresh()
        listing = Task { [weak self, store, kind] in
            let result = await store.listShowFiles(kind: kind)
            self?.listed(result)
        }
    }

    private func listed(_ result: Result<(files: [String], cut: Bool), EngineError>) {
        guard !isClosed else { return }
        waiting = .nothing
        switch result {
        case .success(let list): take(list.files, cut: list.cut)
        case .failure(.engine(code: .io, message: _)): unread = loc("showFiles.unreadable")
        case .failure(let e): unread = RemoteText.reason(e) ?? FailureText.detail(e)
        }
        listIfStale()
        refresh()
    }

    func take(_ list: [String], cut: Bool) {
        // A folder's files together, whatever the case of their names.
        files = list.map(Row.init).sorted {
            let (a, b) = ($0.folder.lowercased(), $1.folder.lowercased())
            if a != b { return a < b }
            let (x, y) = ($0.name.lowercased(), $1.name.lowercased())
            return x == y ? $0.path < $1.path : x < y
        }
        isCut = cut
        search()
    }

    private func search() {
        let wanted = searchField.stringValue.trimmingCharacters(in: .whitespaces).lowercased()
        rows = (files ?? []).filter { wanted.isEmpty || $0.path.lowercased().contains(wanted) }
        fill()
    }

    /// Draws the rows anew with the chosen file selected, if it is among them.
    private func fill() {
        isFilling = true
        defer { isFilling = false }
        table.reloadData()
        guard let at = rows.firstIndex(where: { $0.is(chosen) }) else { return table.deselectAll(nil) }
        table.selectRowIndexes(IndexSet(integer: at), byExtendingSelection: false)
        table.scrollRowToVisible(at)
    }

    // MARK: The choice

    /// The file selected in the table.
    private var selected: Row? { rows.indices.contains(table.selectedRow) ? rows[table.selectedRow] : nil }

    private var isReady: Bool { store.filesRefusal == nil && waiting == .nothing && selected != nil }

    /// Points the cue at the selected file. The window goes once the show computer has done it, and says why
    /// where it has not.
    func choose() {
        guard isReady, let file = selected?.path, let model = store.model, let shown = model.cue(cue) else { return }
        guard !isBusy(shown) else {
            failed = loc("edit.error.replaceBusy")
            return refresh()
        }
        waiting = .choice
        failed = nil
        refresh()
        choosing = Task { [weak self, store, cue] in
            let result = await store.send(command: .setProperty(cue, .media(file)))
            self?.answered(result, store: store)
        }
    }

    private func answered(_ result: Result<OkBody, EngineError>, store: WorkspaceStore) {
        guard case .failure(let e) = result else { return close() }
        var gone = false
        if case .engine(code: .fileOutsideShow, message: _) = e { gone = true }
        let why = gone ? loc("showFiles.gone") : RemoteText.reason(e) ?? FailureText.detail(e)
        // Cancelled while it was on its way: it still did not happen.
        guard !isClosed else { return store.refused.send(RemoteRefusal(text: why)) }
        waiting = .nothing
        failed = why
        if gone { isStale = true }
        listIfStale()
        refresh()
    }

    // MARK: Views

    /// What stands under the table, and whether it is why something failed.
    private var line: (text: String, failed: Bool) {
        if let why = store.filesRefusal ?? failed ?? unread { return (why, true) }
        if waiting == .choice { return (loc("showFiles.choosing"), false) }
        guard let files else { return (loc("showFiles.reading"), false) }
        if isCut, files.isEmpty { return (loc("showFiles.cut.none"), false) }
        if isCut { return (String(format: loc("showFiles.cut"), files.count), false) }
        switch files.count {
        case 0: return ("", false)  // the table says it
        case 1: return (loc("showFiles.count.one"), false)
        default: return (String(format: loc("showFiles.count"), files.count), false)
        }
    }

    /// The one line in a table with nothing in it.
    private var emptyText: String {
        guard let files, rows.isEmpty else { return "" }
        if !files.isEmpty { return loc("showFiles.noMatch") }
        if isCut { return loc("showFiles.none.yet") }
        return loc(kind == "video" ? "showFiles.none.video" : "showFiles.none.audio")
    }

    private func refresh() {
        introLabel.stringValue = String(format: loc("showFiles.intro"), store.remote?.host ?? "")
        introLabel.toolTip = introLabel.stringValue
        let (text, failed) = line
        messageLabel.stringValue = text
        messageLabel.textColor = failed ? .systemRed : .labelColor
        emptyLabel.stringValue = emptyText
        emptyLabel.isHidden = emptyText.isEmpty
        let free = store.filesRefusal == nil && waiting == .nothing
        searchField.isEnabled = store.filesRefusal == nil
        if table.isEnabled != free {
            table.isEnabled = free
            table.alphaValue = free ? 1 : RemoteStrip.staleAlpha
        }
        chooseButton.isEnabled = isReady
    }

    private func build() {
        introLabel.setAX("show-files-intro")
        introLabel.lineBreakMode = .byTruncatingMiddle
        introLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        searchField.setAX("show-files-search", label: loc("showFiles.search"))
        searchField.placeholderString = loc("log.search")
        searchField.delegate = self
        searchField.widthAnchor.constraint(equalToConstant: 220).isActive = true

        for (id, width) in [("name", 280.0), ("folder", 280.0), ("length", 72.0)] {
            let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier(id))
            column.title = loc("showFiles.column.\(id)")
            column.width = width
            column.minWidth = id == "length" ? 72 : 120
            column.resizingMask = id == "length" ? .userResizingMask : [.autoresizingMask, .userResizingMask]
            table.addTableColumn(column)
        }
        table.setAX("show-files-table")
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        table.usesAlternatingRowBackgroundColors = true
        table.allowsEmptySelection = true
        table.allowsMultipleSelection = false
        table.rowHeight = 24
        table.dataSource = self
        table.delegate = self
        table.target = self
        table.doubleAction = #selector(rowDoubleClicked)
        scroll.setAX("show-files-scroll")
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .bezelBorder
        emptyLabel.setAX("show-files-empty")
        emptyLabel.textColor = .secondaryLabelColor
        messageLabel.setAX("show-files-message")
        // The longest line fits whole at the least width.
        messageLabel.maximumNumberOfLines = 0
        messageLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        messageLabel.setContentCompressionResistancePriority(.required, for: .vertical)
        chooseButton.setAX("show-files-choose")
        chooseButton.keyEquivalent = "\r"
        chooseButton.target = self
        chooseButton.action = #selector(chooseClicked)
        cancelButton.setAX("show-files-cancel")
        cancelButton.target = self
        cancelButton.action = #selector(cancelClicked)
        for b in [chooseButton, cancelButton] {
            b.bezelStyle = .rounded
            b.widthAnchor.constraint(greaterThanOrEqualToConstant: 90).isActive = true
            b.setContentCompressionResistancePriority(.required, for: .horizontal)
        }

        let content = NSView()
        let top = NSStackView(views: [introLabel, NSView(), searchField])
        top.spacing = 8
        let spacer = NSView()
        spacer.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let buttons = NSStackView(views: [spacer, cancelButton, chooseButton])
        buttons.spacing = 8
        buttons.alignment = .centerY
        for v in [top, scroll, emptyLabel, messageLabel, buttons] {
            v.translatesAutoresizingMaskIntoConstraints = false
            content.addSubview(v)
        }
        let inset: CGFloat = 16
        NSLayoutConstraint.activate([
            top.topAnchor.constraint(equalTo: content.topAnchor, constant: 14),
            top.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: inset),
            top.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -inset),
            top.heightAnchor.constraint(equalToConstant: 24),
            scroll.topAnchor.constraint(equalTo: top.bottomAnchor, constant: 10),
            scroll.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: inset),
            scroll.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -inset),
            emptyLabel.centerXAnchor.constraint(equalTo: scroll.centerXAnchor),
            emptyLabel.centerYAnchor.constraint(equalTo: scroll.centerYAnchor),
            messageLabel.topAnchor.constraint(equalTo: scroll.bottomAnchor, constant: 10),
            messageLabel.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: inset),
            messageLabel.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -inset),
            buttons.topAnchor.constraint(equalTo: messageLabel.bottomAnchor, constant: 10),
            buttons.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: inset),
            buttons.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -inset),
            buttons.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -14),
            buttons.heightAnchor.constraint(greaterThanOrEqualToConstant: 32),
        ])
        window?.contentView = content
        window?.initialFirstResponder = searchField
    }

    override func close() {
        super.close()
        end()
    }

    func windowWillClose(_ notification: Notification) { end() }

    private func end() {
        guard !isClosed else { return }
        isClosed = true
        subs = []
        onClose?()
    }

    @objc private func chooseClicked() { choose() }
    @objc private func cancelClicked() { close() }
    @objc private func rowDoubleClicked() {
        // Not one on the header.
        if table.clickedRow >= 0 { choose() }
    }

    func controlTextDidChange(_ obj: Notification) {
        search()
        refresh()
    }

    /// Up and Down in the search move the selection, as they do with the table in front, and Return chooses.
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        let step: Int
        switch selector {
        case #selector(NSResponder.moveDown(_:)): step = 1
        case #selector(NSResponder.moveUp(_:)): step = -1
        case #selector(NSResponder.insertNewline(_:)):
            choose()
            return true
        default: return false
        }
        guard table.isEnabled, !rows.isEmpty else { return true }
        let row = min(max(table.selectedRow + step, 0), rows.count - 1)
        table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        table.scrollRowToVisible(row)
        return true
    }

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }

    func tableViewSelectionDidChange(_ notification: Notification) {
        guard !isFilling else { return }
        if let selected { chosen = selected.path }
        failed = nil
        refresh()
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard rows.indices.contains(row), let id = tableColumn?.identifier.rawValue else { return nil }
        let key = NSUserInterfaceItemIdentifier("show-files-cell-\(id)")
        let cell = table.makeView(withIdentifier: key, owner: self) as? TextLineCell ?? TextLineCell()
        cell.identifier = key
        cell.label.lineBreakMode = .byTruncatingMiddle
        cell.label.textColor = id == "name" ? .labelColor : .secondaryLabelColor
        let file = rows[row]
        switch id {
        case "name": cell.label.stringValue = file.name
        case "folder": cell.label.stringValue = file.folder
        default: cell.label.stringValue = lengths[Array(file.path.utf8)].map(CueTime.running) ?? ""
        }
        cell.label.toolTip = cell.label.stringValue.isEmpty ? nil : cell.label.stringValue
        return cell
    }
}

extension WorkspaceWindowController {
    /// Opens the list of the show computer's files for a cue of its show, or says why there is none.
    func chooseShowFile(for cue: Cue) {
        if store.refuses(store.editRefusal) { return }
        if let why = store.filesRefusal {
            store.refused.send(RemoteRefusal(text: why))
            return
        }
        showFiles?.close()
        let window = ShowFilesWindowController(store: store, cue: cue) { [weak self] cue in
            self?.editor.isBusy(cue) == true
        }
        showFiles = window
        window.onClose = { [weak self, weak window] in
            if self?.showFiles === window { self?.showFiles = nil }
        }
        presentShowFiles(window)
    }
}
