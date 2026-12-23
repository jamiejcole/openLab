// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// File > Connect to Show (NET-06; QLab 5 manual pp. 328-329, UI map `dialog.connect-to-workspace`): the
/// address of a computer that shares a show, the code it displays the first time, and below them the computers
/// joined before, which need no code. When that computer shares several shows it asks which. Why it could not
/// join is said in the window. Not modal: nothing here waits for an answer from another computer, or holds the
/// keys of a show that runs beside it.
@MainActor
final class ConnectWindowController: NSWindowController, NSWindowDelegate, NSTableViewDataSource, NSTableViewDelegate,
    NSTextFieldDelegate
{
    static let id = "connect"
    /// Joins, lists and forgets (the session's).
    private let join: @MainActor (String, String?, ModelID?) async -> Result<JoinAnswer, EngineError>
    private let listHosts: @MainActor () async -> Result<[CollabHost], EngineError>
    private let forgetHost: @MainActor (String) async -> Result<Void, EngineError>
    /// The show is open. `wanted`: the window was not closed while it was being joined.
    var onJoined: ((ModelID, _ wanted: Bool) -> Void)?

    let addressField = NSTextField()
    let codeField = NSTextField()
    let connectButton = NSButton(title: loc("connect.connect"), target: nil, action: nil)
    let closeButton = NSButton(title: loc("connect.close"), target: nil, action: nil)
    let spinner = NSProgressIndicator()
    let messageLabel = NSTextField(wrappingLabelWithString: "")
    let hostsTable = NSTableView()
    let forgetButton = NSButton(title: loc("connect.forget"), target: nil, action: nil)
    let emptyLabel = NSTextField(labelWithString: loc("connect.recent.none"))
    /// Which of several shows to open; hidden until a computer that shares several has answered. Its row keeps
    /// its place all along, so nothing in the form moves when it comes.
    let showsPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    private let form = NSGridView()
    private let showsTitle = NSTextField(labelWithString: loc("connect.show"))
    private(set) var hosts: [CollabHost] = []
    private(set) var shows: [SharedShow] = []
    /// A computer is being asked; its number, so an answer after the window was closed is known as such.
    private(set) var isBusy = false
    private var attempt = 0
    /// The latest join (tests wait for it).
    private(set) var joining: Task<Void, Never>?

    init(
        join: @escaping @MainActor (String, String?, ModelID?) async -> Result<JoinAnswer, EngineError>,
        listHosts: @escaping @MainActor () async -> Result<[CollabHost], EngineError>,
        forgetHost: @escaping @MainActor (String) async -> Result<Void, EngineError>
    ) {
        self.join = join
        self.listHosts = listHosts
        self.forgetHost = forgetHost
        let window = PanicKeyWindow(
            contentRect: NSRect(x: 0, y: 0, width: 460, height: 460),
            styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        window.title = loc("connect.title")
        window.identifier = NSUserInterfaceItemIdentifier("connect-window")
        window.isReleasedWhenClosed = false
        window.contentMinSize = NSSize(width: 420, height: 440)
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
        return Task { await readHosts() }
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
        for button in [connectButton, closeButton, forgetButton] {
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
        let buttons = NSStackView(views: [spinner, NSView(), closeButton, connectButton])
        buttons.spacing = 8

        let heading = NSTextField(labelWithString: loc("connect.recent"))
        heading.font = .systemFont(ofSize: 12, weight: .semibold)
        heading.textColor = .secondaryLabelColor
        hostsTable.addTableColumn(NSTableColumn(identifier: NSUserInterfaceItemIdentifier("host")))
        hostsTable.headerView = nil
        hostsTable.rowHeight = 36
        hostsTable.style = .fullWidth
        hostsTable.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        hostsTable.dataSource = self
        hostsTable.delegate = self
        hostsTable.target = self
        hostsTable.doubleAction = #selector(hostActivated)
        hostsTable.setAX("\(Self.id)-recent", label: loc("connect.recent"))
        let scroll = NSScrollView()
        scroll.documentView = hostsTable
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .bezelBorder
        scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 80).isActive = true
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        emptyLabel.textColor = .secondaryLabelColor
        emptyLabel.setAX("\(Self.id)-recent-none")
        emptyLabel.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(emptyLabel)
        NSLayoutConstraint.activate([
            emptyLabel.centerXAnchor.constraint(equalTo: scroll.centerXAnchor),
            emptyLabel.centerYAnchor.constraint(equalTo: scroll.centerYAnchor),
        ])

        let stack = NSStackView(views: [lead, form, messageLabel, buttons, heading, scroll, forgetButton])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 12
        stack.distribution = .fill
        stack.edgeInsets = NSEdgeInsets(top: 16, left: 20, bottom: 16, right: 20)
        for v in [lead, form, messageLabel, buttons, scroll] {
            v.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -40).isActive = true
        }
        return stack
    }

    private func redraw() {
        for v in [showsTitle, showsPopup] as [NSView] { v.isHidden = shows.isEmpty }
        for control in [addressField, codeField, showsPopup, hostsTable] as [NSControl] { control.isEnabled = !isBusy }
        let typed = !addressField.stringValue.trimmingCharacters(in: .whitespaces).isEmpty
        connectButton.isEnabled = !isBusy && typed
        connectButton.title = loc(shows.isEmpty ? "connect.connect" : "connect.open")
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

    @objc func connectClicked() {
        let address = addressField.stringValue.trimmingCharacters(in: .whitespaces)
        guard !isBusy, !address.isEmpty else { return }
        let code = codeField.stringValue.trimmingCharacters(in: .whitespaces)
        let row = showsPopup.indexOfSelectedItem
        let chosen = shows.indices.contains(row) ? shows[row] : nil
        // The code is used up once that computer has answered with its shows: this one is known there then.
        connect(address: address, code: chosen == nil && !code.isEmpty ? code : nil, workspace: chosen?.workspaceId)
    }

    private func connect(address: String, code: String?, workspace: ModelID?) {
        isBusy = true
        attempt += 1
        let mine = attempt
        say(String(format: loc("connect.busy"), address), refused: false)
        joining = Task { [weak self, join] in
            let result = await join(address, code, workspace)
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
        case .failure(let e):
            say(Self.reason(e, address: address))
            // The code is what is wrong or missing: the caret goes there.
            if case .engine(let code, _) = e, [.wrongCode, .codeNeeded, .hostChanged].contains(code) {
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
        addressField.stringValue = host.address
        codeField.stringValue = ""
        connect(address: host.address, code: nil, workspace: nil)
    }

    @objc func forgetClicked() {
        guard !isBusy, hosts.indices.contains(hostsTable.selectedRow) else { return }
        let key = hosts[hostsTable.selectedRow].key
        joining = Task { [weak self] in
            guard let self else { return }
            if case .failure(let e) = await forgetHost(key) { say(Self.reason(e)) }
            await readHosts()
        }
    }

    @objc private func closeClicked() { window?.close() }

    func windowWillClose(_ notification: Notification) {
        // An answer still on its way is for a window that is gone: it opens nothing.
        attempt += 1
        isBusy = false
        forgetTyped()
    }

    // MARK: Fields and list

    func controlTextDidChange(_ obj: Notification) {
        // Another address is another computer: its shows are not the ones listed.
        if obj.object as? NSTextField === addressField, !shows.isEmpty { shows = [] }
        messageLabel.stringValue = ""
        redraw()
    }

    func numberOfRows(in tableView: NSTableView) -> Int { hosts.count }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard hosts.indices.contains(row) else { return nil }
        let host = hosts[row]
        let cell = NSTableCellView()
        let name = NSTextField(labelWithString: host.name)
        name.font = .systemFont(ofSize: 13, weight: .medium)
        name.setAX("\(Self.id)-recent-\(row + 1)")
        let address = NSTextField(labelWithString: host.address)
        address.font = .systemFont(ofSize: 11)
        address.textColor = .secondaryLabelColor
        for label in [name, address] {
            label.lineBreakMode = .byTruncatingTail
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        let texts = NSStackView(views: [name, address])
        texts.orientation = .vertical
        texts.alignment = .leading
        texts.spacing = 1
        texts.translatesAutoresizingMaskIntoConstraints = false
        cell.addSubview(texts)
        cell.textField = name
        NSLayoutConstraint.activate([
            texts.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 8),
            texts.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -8),
            texts.centerYAnchor.constraint(equalTo: cell.centerYAnchor),
        ])
        return cell
    }

    func tableViewSelectionDidChange(_ notification: Notification) { redraw() }
}
