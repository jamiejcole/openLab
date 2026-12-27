// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// File > Connect to Show (NET-06; QLab 5 manual pp. 328-329, UI map `dialog.connect-to-workspace`): the
/// shows other computers announce on the network, the address of the one chosen or any other, the code it
/// displays the first time, and below them the computers joined before, which need no code. The engine looks
/// for shows only while this window asks. When a computer shares several shows it asks which. Why it could not
/// join is said in the window. Not modal: nothing here waits for an answer from another computer, or holds the
/// keys of a show that runs beside it.
@MainActor
final class ConnectWindowController: NSWindowController, NSWindowDelegate, NSTableViewDataSource, NSTableViewDelegate,
    NSTextFieldDelegate
{
    static let id = "connect"
    /// The list of shows found: two rows and half of a third in its frame, so that more are seen to follow.
    /// It keeps this height, so that the fields under it never move.
    static let foundHeight: CGFloat = 2.5 * 36 + 2
    /// How often the engine is asked what it has found, seconds.
    static let lookSeconds = 1.0
    /// Joins, finds, lists and forgets (the session's).
    private let join: @MainActor (String, String?, ModelID?, String?) async -> Result<JoinAnswer, EngineError>
    /// `true`: the network is asked at once.
    private let findShows: @MainActor (Bool) async -> Result<FoundShows, EngineError>
    private let listHosts: @MainActor () async -> Result<[CollabHost], EngineError>
    private let forgetHost: @MainActor (String) async -> Result<Void, EngineError>
    /// The show is open. `wanted`: the window was not closed while it was being joined.
    var onJoined: ((ModelID, _ wanted: Bool) -> Void)?
    /// Gives up the join under way; its answer then says so.
    var cancelJoin: @MainActor () async -> Void = {}
    /// How many shows of a computer are open here.
    var openShows: @MainActor (CollabHost) -> Int = { _ in 0 }
    /// Leaves them; false: one is still open.
    var leaveShows: @MainActor (CollabHost) async -> Bool = { _ in true }
    /// Puts a question up over this window (a seam: tests answer it).
    var ask: @MainActor (NSAlert, NSWindow, @escaping @MainActor (NSApplication.ModalResponse) -> Void) -> Void = {
        StandBack.beginSheet($0, for: $1, completion: $2)
    }

    let addressField = NSTextField()
    let codeField = NSTextField()
    let connectButton = NSButton(title: loc("connect.connect"), target: nil, action: nil)
    let closeButton = NSButton(title: loc("connect.close"), target: nil, action: nil)
    let spinner = NSProgressIndicator()
    let messageLabel = NSTextField(wrappingLabelWithString: "")
    let foundTable = NSTableView()
    /// Looks for shows anew at once; without it the list follows by itself.
    let refreshButton = NSButton(title: loc("connect.found.again"), target: nil, action: nil)
    /// How the search goes, in the place of the shows while there are none.
    let foundLabel = NSTextField(wrappingLabelWithString: "")
    let hostsTable = NSTableView()
    let forgetButton = NSButton(title: loc("connect.forget"), target: nil, action: nil)
    let emptyLabel = NSTextField(labelWithString: loc("connect.recent.none"))
    /// Which of several shows to open; hidden until a computer that shares several has answered. Its row keeps
    /// its place all along, so nothing in the form moves when it comes.
    let showsPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    private let form = NSGridView()
    private let showsTitle = NSTextField(labelWithString: loc("connect.show"))
    private(set) var found = FoundShows()
    /// The show chosen in that list (`FoundShow.entry`), for as long as that is the address typed.
    private(set) var picked: String?
    /// The table of shows is being drawn anew: its selection is ours, not the operator's.
    private var isDrawingFound = false
    /// Asks what is found while the window is up.
    private var looking: Task<Void, Never>?
    private(set) var hosts: [CollabHost] = []
    private(set) var shows: [SharedShow] = []
    /// A computer is being asked; its number, so an answer after the window was closed is known as such.
    private(set) var isBusy = false
    private var attempt = 0
    /// The latest join (tests wait for it).
    private(set) var joining: Task<Void, Never>?

    init(
        join: @escaping @MainActor (String, String?, ModelID?, String?) async -> Result<JoinAnswer, EngineError>,
        findShows: @escaping @MainActor (Bool) async -> Result<FoundShows, EngineError>,
        listHosts: @escaping @MainActor () async -> Result<[CollabHost], EngineError>,
        forgetHost: @escaping @MainActor (String) async -> Result<Void, EngineError>
    ) {
        self.join = join
        self.findShows = findShows
        self.listHosts = listHosts
        self.forgetHost = forgetHost
        let window = PanicKeyWindow(
            contentRect: NSRect(x: 0, y: 0, width: 460, height: 568),
            styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        window.title = loc("connect.title")
        window.identifier = NSUserInterfaceItemIdentifier("connect-window")
        window.isReleasedWhenClosed = false
        window.contentMinSize = NSSize(width: 420, height: 548)
        super.init(window: window)
        window.delegate = self
        window.contentView = buildContent()
        window.initialFirstResponder = addressField
        window.center()
        redraw()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Brings the window up and reads the computers joined before.
    @discardableResult
    func present() -> Task<Void, Never> {
        showWindow(nil)
        window?.makeKeyAndOrderFront(nil)
        startLooking()
        return Task { await readHosts() }
    }

    // MARK: Shows on the network

    private func startLooking() {
        guard looking == nil else { return }
        looking = Task { [weak self, findShows] in
            while !Task.isCancelled {
                let answer = await findShows(false)
                guard !Task.isCancelled else { return }
                self?.take(answer)
                try? await Task.sleep(nanoseconds: UInt64(Self.lookSeconds * 1_000_000_000))
            }
        }
    }

    /// One look, and what it found drawn (tests and scenarios, whose window is not up).
    func lookOnce() async { take(await findShows(false)) }

    /// Looks again at once. The search says "looking" until something is heard or nothing was for some seconds.
    @objc func refreshClicked() {
        Task { [weak self, findShows] in
            let answer = await findShows(true)
            self?.take(answer)
        }
    }

    private func take(_ answer: Result<FoundShows, EngineError>) {
        switch answer {
        case .success(let new): show(new)
        // An engine that cannot search.
        case .failure(.engine): show(FoundShows(shows: [], state: .unavailable))
        // No engine now: another is on its way.
        case .failure: show(FoundShows())
        }
    }

    /// Draws what was found by now. The show chosen stays so for as long as it is at that address: at another it may
    /// be somebody else's. The address of one that is gone stays, as if typed.
    private func show(_ new: FoundShows) {
        guard new != found else { return }
        found = new
        if !new.shows.contains(where: { $0.entry == picked }) { picked = nil }
        drawFound()
        redraw()
    }

    private func drawFound() {
        isDrawingFound = true
        defer { isDrawingFound = false }
        foundTable.reloadData()
        selectPicked()
    }

    private func selectPicked() {
        if let row = found.shows.firstIndex(where: { $0.entry == picked }) {
            foundTable.selectRowIndexes([row], byExtendingSelection: false)
        } else {
            foundTable.deselectAll(nil)
        }
    }

    /// The address is no longer the chosen show's.
    private func forgetPicked() {
        guard picked != nil else { return }
        picked = nil
        isDrawingFound = true
        defer { isDrawingFound = false }
        selectPicked()
    }

    private var chosenShow: FoundShow? {
        let row = foundTable.selectedRow
        return found.shows.indices.contains(row) ? found.shows[row] : nil
    }

    /// The operator chose a show in the list, or none.
    private func pick() {
        picked = chosenShow?.entry
        guard let show = chosenShow else { return }
        shows = []
        messageLabel.stringValue = ""
        addressField.stringValue = show.address
        if show.known { codeField.stringValue = "" }
        hostsTable.deselectAll(nil)
        redraw()
    }

    /// A click on a show: what is missing is its code.
    @objc func foundClicked() {
        guard !isBusy, let show = chosenShow else { return }
        // Also a click on the row that is chosen already, after another address was typed.
        pick()
        if !show.known { window?.makeFirstResponder(codeField) }
    }

    /// A double click joins the show when no code is missing.
    @objc func foundActivated() {
        guard !isBusy, let show = chosenShow else { return }
        pick()
        if show.known || !codeField.stringValue.trimmingCharacters(in: .whitespaces).isEmpty { connectClicked() }
    }

    static func detail(of show: FoundShow) -> String {
        String(format: loc("connect.found.detail"), show.computer, show.address)
    }

    /// What it says of itself that matters for joining it. Nothing is checked before the link is.
    static func note(of show: FoundShow) -> String? {
        if show.otherVersion { return loc("connect.found.otherVersion") }
        return show.known ? loc("connect.found.known") : nil
    }

    static func words(for state: ShowFindState) -> String {
        switch state {
        case .looking: return loc("connect.found.looking")
        case .nothingFound: return loc("connect.found.nothing")
        case .noNetwork: return loc("connect.found.noNetwork")
        case .unavailable: return loc("connect.found.unavailable")
        }
    }

    func readHosts() async {
        guard case .success(let list) = await listHosts() else { return }
        hosts = list
        hostsTable.reloadData()
        redraw()
    }

    // MARK: Building

    private func buildContent() -> NSView {
        let lead = NSTextField(wrappingLabelWithString: loc("connect.lead"))
        lead.font = .systemFont(ofSize: 11)
        lead.textColor = .secondaryLabelColor
        lead.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        for (field, id, hint) in [
            (addressField, "address", "connect.address.hint"), (codeField, "code", "connect.code.hint"),
        ] {
            field.setAX("\(Self.id)-\(id)", label: loc("connect.\(id)"))
            field.placeholderString = loc(hint)
            field.cell?.usesSingleLineMode = true
            field.cell?.isScrollable = true
            field.delegate = self
            field.widthAnchor.constraint(greaterThanOrEqualToConstant: 220).isActive = true
        }
        showsPopup.setAX("\(Self.id)-shows", label: loc("connect.show"))
        (showsPopup.cell as? NSPopUpButtonCell)?.lineBreakMode = .byTruncatingMiddle
        // A long show name is cut; it never widens the window or narrows the fields.
        showsPopup.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let titles = [
            NSTextField(labelWithString: loc("connect.address")), NSTextField(labelWithString: loc("connect.code")),
            showsTitle,
        ]
        for (title, control) in zip(titles, [addressField, codeField, showsPopup] as [NSView]) {
            form.addRow(with: [title, control])
        }
        // As wide as its longest title, whatever the rows hold: the fields take all the rest.
        form.column(at: 0).width = titles.map { $0.fittingSize.width.rounded(.up) }.max() ?? 0
        form.row(at: 2).height = showsPopup.fittingSize.height.rounded(.up)
        form.rowSpacing = 8
        form.columnSpacing = 8
        form.rowAlignment = .firstBaseline
        form.column(at: 0).xPlacement = .trailing
        form.column(at: 1).xPlacement = .fill

        messageLabel.setAX("\(Self.id)-message")
        messageLabel.font = .systemFont(ofSize: 12)
        messageLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        spinner.style = .spinning
        spinner.controlSize = .small
        spinner.isDisplayedWhenStopped = false
        for button in [connectButton, closeButton, forgetButton, refreshButton] {
            button.bezelStyle = .rounded
            button.target = self
        }
        connectButton.keyEquivalent = "\r"
        connectButton.action = #selector(connectClicked)
        connectButton.setAX("\(Self.id)-connect")
        closeButton.action = #selector(closeClicked)
        closeButton.setAX("\(Self.id)-close")
        forgetButton.controlSize = .small
        forgetButton.action = #selector(forgetClicked)
        forgetButton.setAX("\(Self.id)-forget")
        refreshButton.controlSize = .small
        refreshButton.action = #selector(refreshClicked)
        refreshButton.setAX("\(Self.id)-refresh")
        let foundRow = NSStackView(views: [heading("found"), NSView(), refreshButton])
        foundRow.spacing = 8
        let buttons = NSStackView(views: [spinner, NSView(), closeButton, connectButton])
        buttons.spacing = 8

        foundTable.action = #selector(foundClicked)
        foundTable.doubleAction = #selector(foundActivated)
        let foundScroll = list(foundTable, id: "found")
        foundScroll.heightAnchor.constraint(equalToConstant: Self.foundHeight).isActive = true
        foundLabel.textColor = .secondaryLabelColor
        foundLabel.isSelectable = false
        foundLabel.setAX("\(Self.id)-found-state")
        foundLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        hostsTable.doubleAction = #selector(hostActivated)
        let scroll = list(hostsTable, id: "recent")
        scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 80).isActive = true
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        emptyLabel.textColor = .secondaryLabelColor
        emptyLabel.setAX("\(Self.id)-recent-none")

        let stack = NSStackView(views: [
            lead, foundRow, foundScroll, form, messageLabel, buttons, heading("recent"), scroll, forgetButton,
        ])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 12
        stack.distribution = .fill
        stack.edgeInsets = NSEdgeInsets(top: 16, left: 20, bottom: 16, right: 20)
        for v in [lead, foundRow, foundScroll, form, messageLabel, buttons, scroll] {
            v.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -40).isActive = true
        }
        // Over the lists, not in them: a scroll view gives a subview of its own no place by constraints.
        for (label, list) in [(foundLabel, foundScroll), (emptyLabel, scroll)] {
            label.translatesAutoresizingMaskIntoConstraints = false
            stack.addSubview(label)
            NSLayoutConstraint.activate([
                label.centerXAnchor.constraint(equalTo: list.centerXAnchor),
                label.centerYAnchor.constraint(equalTo: list.centerYAnchor),
                label.widthAnchor.constraint(lessThanOrEqualTo: list.widthAnchor, constant: -26),
            ])
        }
        return stack
    }

    private func heading(_ id: String) -> NSTextField {
        let heading = NSTextField(labelWithString: loc("connect.\(id)"))
        heading.font = .systemFont(ofSize: 12, weight: .semibold)
        heading.textColor = .secondaryLabelColor
        return heading
    }

    /// A bordered list of rows of two lines.
    private func list(_ table: NSTableView, id: String) -> NSScrollView {
        table.addTableColumn(NSTableColumn(identifier: NSUserInterfaceItemIdentifier(id)))
        table.headerView = nil
        table.rowHeight = 36
        table.style = .fullWidth
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        table.dataSource = self
        table.delegate = self
        table.target = self
        table.setAX("\(Self.id)-\(id)", label: loc("connect.\(id)"))
        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .bezelBorder
        return scroll
    }

    private func redraw() {
        for v in [showsTitle, showsPopup] as [NSView] { v.isHidden = shows.isEmpty }
        for control in [foundTable, addressField, codeField, showsPopup, hostsTable] as [NSControl] {
            control.isEnabled = !isBusy
        }
        foundLabel.isHidden = !found.shows.isEmpty
        foundLabel.stringValue = Self.words(for: found.state)
        // The longest, on where to look, is the small type of the window's other help.
        foundLabel.font = .systemFont(ofSize: found.state == .nothingFound ? 11 : 13)
        let typed = !addressField.stringValue.trimmingCharacters(in: .whitespaces).isEmpty
        // While a computer is asked the button gives that up; Return does not.
        connectButton.isEnabled = isBusy || typed
        connectButton.title = loc(isBusy ? "connect.cancel" : shows.isEmpty ? "connect.connect" : "connect.open")
        connectButton.keyEquivalent = isBusy ? "" : "\r"
        forgetButton.isEnabled = !isBusy && hosts.indices.contains(hostsTable.selectedRow)
        emptyLabel.isHidden = !hosts.isEmpty
        messageLabel.isHidden = messageLabel.stringValue.isEmpty
        if isBusy { spinner.startAnimation(nil) } else { spinner.stopAnimation(nil) }
    }

    /// `text` under the fields; red when it is why something failed.
    private func say(_ text: String, refused: Bool = true) {
        messageLabel.stringValue = text
        messageLabel.textColor = refused ? .systemRed : .labelColor
        redraw()
    }

    // MARK: Joining

    /// The operator of the show computer `host` is asked whether to let this computer in: that can take minutes.
    func waits(for host: String) {
        guard isBusy else { return }
        say(String(format: loc("connect.waiting"), host), refused: false)
    }

    @objc func connectClicked() {
        guard !isBusy else {
            Task { [cancelJoin] in await cancelJoin() }
            return
        }
        let address = addressField.stringValue.trimmingCharacters(in: .whitespaces)
        guard !isBusy, !address.isEmpty else { return }
        let code = codeField.stringValue.trimmingCharacters(in: .whitespaces)
        let row = showsPopup.indexOfSelectedItem
        let chosen = shows.indices.contains(row) ? shows[row] : nil
        // The code is used up once that computer has answered with its shows: this one is known there then.
        connect(
            address: address, code: chosen == nil && !code.isEmpty ? code : nil, workspace: chosen?.workspaceId,
            found: chosen == nil ? found.shows.first { $0.entry == picked }?.tag : nil)
    }

    private func connect(address: String, code: String?, workspace: ModelID?, found: String?) {
        isBusy = true
        attempt += 1
        let mine = attempt
        say(String(format: loc("connect.busy"), address), refused: false)
        joining = Task { [weak self, join] in
            let result = await join(address, code, workspace, found)
            guard let self else { return }
            answered(result, address: address, wanted: attempt == mine)
        }
    }

    private func answered(_ result: Result<JoinAnswer, EngineError>, address: String, wanted: Bool) {
        if case .success(.joined(let doc)) = result {
            isBusy = false
            forgetTyped()
            if wanted { window?.close() }
            onJoined?(doc, wanted)
            return
        }
        guard wanted else { return }
        isBusy = false
        switch result {
        case .success(.joined): break
        case .success(.choose(let list)):
            shows = list
            showsPopup.removeAllItems()
            for show in list {
                showsPopup.menu?.addItem(withTitle: show.name, action: nil, keyEquivalent: "")
            }
            codeField.stringValue = ""
            say(loc("connect.several"), refused: false)
            Task { await readHosts() }
        case .failure(.engine(.cancelled, _)): say("", refused: false)
        case .failure(let e):
            say(Self.reason(e, address: address))
            // The code is what is wrong or missing: the caret goes there.
            if case .engine(let code, _) = e,
                [.wrongCode, .codeNeeded, .hostChanged, .notLetIn, .nobodyAnswered].contains(code)
            {
                window?.makeFirstResponder(codeField)
            }
        }
    }

    /// Why a computer could not be joined, in plain words. `address`: the one it was asked at.
    static func reason(_ e: EngineError, address: String? = nil) -> String {
        if case .engine(.hostUnreachable, _) = e, let address {
            return String(format: loc("connect.noAnswer"), address)
        }
        if case .engine(let code, _) = e, let text = ProblemText.text(for: "connect.refused.\(code.raw)") {
            return text
        }
        return FailureText.detail(e)
    }

    private func forgetTyped() {
        shows = []
        codeField.stringValue = ""
        messageLabel.stringValue = ""
        redraw()
    }

    @objc func hostActivated() {
        guard !isBusy, hosts.indices.contains(hostsTable.selectedRow) else { return }
        let host = hosts[hostsTable.selectedRow]
        shows = []
        forgetPicked()
        addressField.stringValue = host.address
        codeField.stringValue = ""
        connect(address: host.address, code: nil, workspace: nil, found: nil)
    }

    @objc func forgetClicked() {
        guard !isBusy, hosts.indices.contains(hostsTable.selectedRow) else { return }
        let host = hosts[hostsTable.selectedRow]
        let open = openShows(host)
        guard open > 0, let window else { return forget(host) }
        ask(Self.forgetAlert(host.name, open: open), window) { [weak self] answer in
            if answer == .alertSecondButtonReturn { self?.forget(host) }
        }
    }

    /// The question before the link to a show that is open here is ended. Cancel is first, so a stray Return
    /// keeps it.
    static func forgetAlert(_ name: String, open: Int) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = String(format: loc("connect.forget.open.title"), name)
        alert.informativeText = loc(open == 1 ? "connect.forget.open.one" : "connect.forget.open.many")
        alert.addButton(withTitle: loc("alert.cancel"))
        alert.addButton(withTitle: loc("connect.forget.open.confirm"))
        return alert
    }

    private func forget(_ host: CollabHost) {
        joining = Task { [weak self] in
            guard let self else { return }
            // Why a show could not be left is said by the app; its computer is kept then.
            guard await leaveShows(host) else { return }
            if case .failure(let e) = await forgetHost(host.key) { say(Self.reason(e)) }
            await readHosts()
        }
    }

    @objc private func closeClicked() { window?.close() }

    func windowWillClose(_ notification: Notification) {
        // An answer still on its way is for a window that is gone: it opens nothing.
        attempt += 1
        if isBusy { Task { [cancelJoin] in await cancelJoin() } }
        isBusy = false
        // The engine stops looking when it is not asked any more.
        looking?.cancel()
        looking = nil
        picked = nil
        show(FoundShows())
        forgetTyped()
    }

    // MARK: Fields and lists

    func controlTextDidChange(_ obj: Notification) {
        // Another address is another computer: its shows are not the ones listed.
        if obj.object as? NSTextField === addressField {
            shows = []
            forgetPicked()
        }
        messageLabel.stringValue = ""
        redraw()
    }

    func numberOfRows(in tableView: NSTableView) -> Int {
        tableView === foundTable ? found.shows.count : hosts.count
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        if tableView === foundTable {
            guard found.shows.indices.contains(row) else { return nil }
            let show = found.shows[row]
            return cell(
                show.name, detail: Self.detail(of: show), note: Self.note(of: show), id: "\(Self.id)-found-\(row + 1)")
        }
        guard hosts.indices.contains(row) else { return nil }
        return cell(hosts[row].name, detail: hosts[row].address, id: "\(Self.id)-recent-\(row + 1)")
    }

    /// A title over a line about it, with a short note at that line's end that is never cut.
    private func cell(_ title: String, detail: String, note: String? = nil, id: String) -> NSTableCellView {
        let cell = NSTableCellView()
        let name = NSTextField(labelWithString: title)
        name.font = .systemFont(ofSize: 13, weight: .medium)
        name.setAX(id)
        let line = NSTextField(labelWithString: detail)
        let end = NSTextField(labelWithString: note ?? "")
        end.setAX("\(id)-note")
        for label in [line, end] {
            label.font = .systemFont(ofSize: 11)
            label.textColor = .secondaryLabelColor
        }
        for label in [name, line] {
            label.lineBreakMode = .byTruncatingTail
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        end.isHidden = note == nil
        for label in [name, line, end] {
            label.translatesAutoresizingMaskIntoConstraints = false
            cell.addSubview(label)
        }
        cell.textField = name
        let edge = note == nil ? cell.trailingAnchor : end.leadingAnchor
        NSLayoutConstraint.activate([
            name.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 8),
            name.trailingAnchor.constraint(lessThanOrEqualTo: cell.trailingAnchor, constant: -8),
            name.bottomAnchor.constraint(equalTo: cell.centerYAnchor, constant: 1),
            line.leadingAnchor.constraint(equalTo: name.leadingAnchor),
            line.topAnchor.constraint(equalTo: name.bottomAnchor, constant: 1),
            line.trailingAnchor.constraint(lessThanOrEqualTo: edge, constant: -8),
            end.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -8),
            end.firstBaselineAnchor.constraint(equalTo: line.firstBaselineAnchor),
        ])
        return cell
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        if notification.object as? NSTableView === foundTable, !isDrawingFound { pick() }
        redraw()
    }
}
