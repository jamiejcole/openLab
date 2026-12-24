// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The workspace settings' Collaboration page (NET-06; QLab 5 manual pp. 104-105, UI map
/// `settings.collaboration.collaboration`): whether other computers may join this show, off until ticked;
/// what to type on one that joins, the addresses and a code good for one computer; and every computer that
/// has joined a show of this Mac, with what it may do and a button that forgets it. The list and the switch
/// are this Mac's, never the show's, so the page works in Show Mode too: letting someone go must not wait.
/// Drawn from what the engine last said; nothing here ever comes up by itself.
@MainActor
final class CollaborationPane: NSObject, SettingsPane {
    static let id = "settings-collab"
    let store: WorkspaceStore
    let view = PageStack()
    let shareCheck = NSButton(checkboxWithTitle: loc("settings.collab.share"), target: nil, action: nil)
    let addressLabel = NSTextField(labelWithString: "")
    let codeLabel = NSTextField(labelWithString: "")
    let codeTimeLabel = NSTextField(labelWithString: "")
    /// Why nobody can join although the show is shared.
    let problemLabel = NSTextField(wrappingLabelWithString: "")
    let emptyLabel = NSTextField(labelWithString: loc("settings.collab.nobody"))
    let messageLabel = NSTextField(wrappingLabelWithString: "")
    let howTo = NSGridView()
    private let codeTitle = NSTextField(labelWithString: loc("settings.collab.code"))
    private let grid = NSGridView()
    private let scroll = NSScrollView()
    private static let listInset: CGFloat = 8
    private static let columnSpacing: CGFloat = 10
    /// The list's columns after the name and the address. The address takes what it needs up to `mostPlace`, the
    /// name the room they all leave and never less than `leastName`.
    private static let widths: [CGFloat] = [46, 46, 56, 76]
    private static let mostPlace: CGFloat = 150
    private static let leastName: CGFloat = 170
    private(set) var nameLabels: [NSTextField] = []
    private(set) var placeLabels: [NSTextField] = []
    private(set) var viewBoxes: [NSButton] = []
    private(set) var editBoxes: [NSButton] = []
    private(set) var controlBoxes: [NSButton] = []
    private(set) var forgetButtons: [NSButton] = []
    private var shownKeys: [String]?
    /// Why the engine gives no answer (it was started without collaboration, or is away).
    private var unavailable: String?
    /// What was asked and not answered yet, one after another.
    private(set) var pending: Task<Void, Never>?
    private(set) var refusals = 0
    func answered() async { await waitForLast { pending } }
    /// Rights given to a computer that the engine has not told of yet, oldest first. A click sends all three,
    /// and the engine's word on an earlier change can come between two clicks, so the boxes show the last given.
    private struct Given {
        let id: Int
        let key: String
        let rights: CollabRights
        /// How many words the engine had said when it was given: those tell nothing of it.
        let words: Int
        /// The engine has taken it.
        var answered = false
        /// When its word is waited for no longer, on `now`'s clock.
        let until: TimeInterval
    }
    private var given: [Given] = []
    private var givenCount = 0
    private var words = 0
    private static let givenWait: TimeInterval = 10
    private var subs: [AnyCancellable] = []
    /// When the code shown stops being good, on `now`'s clock.
    private var codeEnds: TimeInterval?
    private var ticker: Timer?
    /// Seconds that only go forward (a seam: tests move them by hand).
    var now: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }

    init(store: WorkspaceStore) {
        self.store = store
        super.init()
        view.orientation = .vertical
        view.alignment = .leading
        view.spacing = 12
        build()
        // Published before it changes: the delivered value is the new one.
        subs.append(
            store.$collaboration.sink { [weak self] state in
                MainActor.assumeIsolated { self?.show(state, fresh: true) }
            })
    }

    /// Asks the engine who may join; later changes come by themselves.
    func refresh() async {
        let failure = await store.refreshCollaboration()
        unavailable = failure.map { e in
            if case .engine(.unsupported, _) = e { return loc("settings.collab.unsupported") }
            return e.detailText
        }
        show(store.collaboration)
        startTicking()
    }

    // MARK: Building

    private func build() {
        shareCheck.target = self
        shareCheck.action = #selector(shareClicked)
        shareCheck.setAX("\(Self.id)-share")
        let note = NSTextField(wrappingLabelWithString: loc("settings.collab.note"))
        note.font = .systemFont(ofSize: 11)
        note.textColor = .secondaryLabelColor
        note.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        addressLabel.setAX("\(Self.id)-addresses")
        addressLabel.isSelectable = true
        addressLabel.lineBreakMode = .byTruncatingTail
        addressLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        codeLabel.setAX("\(Self.id)-code")
        codeLabel.isSelectable = true
        // One width for every character, so a code read across a room is not misread.
        codeLabel.font = .monospacedSystemFont(ofSize: 20, weight: .semibold)
        codeTimeLabel.setAX("\(Self.id)-code-time")
        codeTimeLabel.font = .systemFont(ofSize: 11)
        codeTimeLabel.textColor = .secondaryLabelColor
        codeTimeLabel.lineBreakMode = .byTruncatingTail
        codeTimeLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let code = NSStackView(views: [codeLabel, codeTimeLabel])
        code.alignment = .lastBaseline
        code.spacing = 12
        let addressTitle = NSTextField(labelWithString: loc("settings.collab.address"))
        howTo.addRow(with: [addressTitle, addressLabel])
        howTo.addRow(with: [codeTitle, code])
        howTo.rowSpacing = 8
        howTo.columnSpacing = 10
        // From the page's left edge, as its other rows, and as wide as the longest title whatever the rows
        // hold: a grid left to share its width out put them in the middle of the page and moved them.
        howTo.column(at: 0).xPlacement = .leading
        howTo.column(at: 0).width = [addressTitle, codeTitle].map { $0.fittingSize.width.rounded(.up) }.max() ?? 0
        howTo.column(at: 1).xPlacement = .leading
        howTo.rowAlignment = .lastBaseline

        for label in [problemLabel, messageLabel] {
            label.textColor = .systemRed
            label.font = .systemFont(ofSize: 11)
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        problemLabel.setAX("\(Self.id)-problem")
        messageLabel.setAX("\(Self.id)-message")

        grid.rowSpacing = 6
        grid.columnSpacing = Self.columnSpacing
        grid.yPlacement = .center
        grid.addRow(
            with: ["name", "place", "view", "edit", "control"].map { id -> NSView in
                let title = NSTextField(labelWithString: loc("settings.collab.col.\(id)"))
                title.font = .systemFont(ofSize: 12, weight: .semibold)
                return title
            } + [NSView()])
        for (c, width) in Self.widths.enumerated() { grid.column(at: c + 2).width = width }
        for c in 0...1 { grid.column(at: c).xPlacement = .fill }
        for c in 2...4 { grid.column(at: c).xPlacement = .center }
        emptyLabel.textColor = .secondaryLabelColor
        emptyLabel.setAX("\(Self.id)-nobody")
        let rows = NSStackView(views: [grid, emptyLabel])
        rows.orientation = .vertical
        rows.alignment = .leading
        rows.spacing = 8
        let holder = FlippedView()
        for v in [rows, holder] { v.translatesAutoresizingMaskIntoConstraints = false }
        holder.addSubview(rows)
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.borderType = .bezelBorder
        scroll.documentView = holder
        NSLayoutConstraint.activate([
            rows.topAnchor.constraint(equalTo: holder.topAnchor, constant: Self.listInset),
            rows.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: Self.listInset),
            rows.bottomAnchor.constraint(equalTo: holder.bottomAnchor, constant: -Self.listInset),
            holder.topAnchor.constraint(equalTo: scroll.contentView.topAnchor),
            holder.leadingAnchor.constraint(equalTo: scroll.contentView.leadingAnchor),
            holder.widthAnchor.constraint(greaterThanOrEqualTo: scroll.contentView.widthAnchor),
            scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 180),
        ])
        scroll.setAX("\(Self.id)-table", label: loc("settings.collab.computers"))
        let heading = NSTextField(labelWithString: loc("settings.collab.computers"))
        heading.font = .systemFont(ofSize: 13, weight: .semibold)
        for v in [shareCheck, note, howTo, problemLabel, heading, scroll, messageLabel] { view.addArrangedSubview(v) }
        for v in [note, howTo, problemLabel, scroll, messageLabel] {
            v.widthAnchor.constraint(equalTo: view.widthAnchor).isActive = true
        }
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        scroll.contentView.postsFrameChangedNotifications = true
        subs.append(
            NotificationCenter.default.publisher(for: NSView.frameDidChangeNotification, object: scroll.contentView)
                .sink { [weak self] _ in MainActor.assumeIsolated { self?.fitNames() } })
        fitNames()
    }

    /// Gives the names the room the other columns leave, so a long one is cut only when it is used up.
    private func fitNames() {
        var place: CGFloat = 0
        for row in 0..<grid.numberOfRows {
            let width = grid.cell(atColumnIndex: 1, rowIndex: row).contentView?.intrinsicContentSize.width ?? 0
            place = min(Self.mostPlace, max(place, width.rounded(.up)))
        }
        if grid.column(at: 1).width != place { grid.column(at: 1).width = place }
        let others = place + Self.widths.reduce(0, +) + Self.columnSpacing * CGFloat(Self.widths.count + 1)
        let room = (scroll.contentView.bounds.width - 2 * Self.listInset - others).rounded(.down)
        let width = max(Self.leastName, room)
        if grid.column(at: 0).width != width { grid.column(at: 0).width = width }
    }

    /// Why nobody can join, and what to do about it.
    private static func problem(_ error: String) -> String {
        let reason = FailureText.osReason(error)
        guard let named = error.range(of: #"port \d+"#, options: .regularExpression) else {
            return String(format: loc("settings.collab.problem"), reason)
        }
        let port = String(error[named].dropFirst("port ".count))
        if error.contains("in use") { return String(format: loc("settings.collab.portBusy"), port) }
        return String(format: loc("settings.collab.portFailed"), port, reason)
    }

    // MARK: Drawing

    /// `fresh`: just said by the engine, so its code's time counts from now.
    private func show(_ state: CollaborationState?, fresh: Bool = false) {
        shareCheck.isEnabled = state != nil && unavailable == nil
        shareCheck.state = state?.sharing == true ? .on : .off
        let sharing = state?.sharing == true
        howTo.isHidden = !sharing
        addressLabel.stringValue = state?.addresses.joined(separator: "   ") ?? ""
        addressLabel.toolTip = state?.addresses.joined(separator: "\n")
        codeLabel.stringValue = state?.code.map { RemoteText.code($0.code) } ?? ""
        // With no code there is nothing to name; its row goes where a problem takes its place, and stays for
        // the moment in which one code is replaced by the next.
        codeTitle.isHidden = state?.code == nil
        howTo.row(at: 1).isHidden = state?.code == nil && state?.error != nil
        if fresh { words += 1 }
        letGo(state?.guests ?? [])
        if fresh { codeEnds = state?.code.map { now() + TimeInterval($0.expiresIn) } }
        showTime()
        let problem = (sharing ? state?.error : nil).map(Self.problem)
        problemLabel.stringValue = unavailable ?? problem ?? ""
        problemLabel.isHidden = problemLabel.stringValue.isEmpty
        showGuests(state?.guests ?? [])
    }

    private func showTime() {
        guard let codeEnds else {
            codeTimeLabel.stringValue = ""
            return
        }
        let left = Int((codeEnds - now()).rounded(.up))
        codeTimeLabel.stringValue = String(format: loc("settings.collab.codeTime"), RemoteText.minutes(left))
    }

    /// With no word from the engine the boxes go back to what it said last as the wait ends.
    func endWaits() {
        if given.contains(where: { $0.until <= now() }) { show(store.collaboration) }
    }

    /// Counts the code's time down, only while the page is in a window on screen.
    private func startTicking() {
        guard ticker == nil else { return }
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] timer in
            nonisolated(unsafe) let timer = timer
            MainActor.assumeIsolated {
                guard let self, self.view.window?.isVisible == true else {
                    self?.ticker = nil
                    return timer.invalidate()
                }
                self.showTime()
                self.endWaits()
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        ticker = timer
    }

    /// Lets go of the rights that the engine's last word settles. One word can tell of several changes, so one
    /// that has any of those given settles it and all before it. One that has none of them, with every request
    /// answered, tells of a change made since, elsewhere.
    private func letGo(_ guests: [GuestEntry]) {
        given.removeAll { one in one.until <= now() || !guests.contains { $0.key == one.key } }
        for guest in guests {
            let mine = given.filter { $0.key == guest.key }
            if let told = mine.last(where: { $0.words < words && $0.rights == guest.rights }) {
                given.removeAll { $0.key == guest.key && $0.id <= told.id }
            } else if mine.allSatisfy({ $0.answered && $0.words < words }) {
                given.removeAll { $0.key == guest.key }
            }
        }
    }

    private func showGuests(_ guests: [GuestEntry]) {
        if guests.map(\.key) != shownKeys { buildRows(guests) }
        shownKeys = guests.map(\.key)
        emptyLabel.isHidden = !guests.isEmpty
        for (i, guest) in guests.enumerated() where i < nameLabels.count {
            nameLabels[i].stringValue = guest.name
            nameLabels[i].toolTip = guest.name
            placeLabels[i].stringValue = guest.address ?? loc("settings.collab.away")
            placeLabels[i].toolTip = guest.address
            placeLabels[i].textColor = guest.address == nil ? .secondaryLabelColor : .labelColor
            let rights = given.last { $0.key == guest.key }?.rights ?? guest.rights
            viewBoxes[i].state = rights.view ? .on : .off
            editBoxes[i].state = rights.edit ? .on : .off
            controlBoxes[i].state = rights.control ? .on : .off
        }
        fitNames()
    }

    private func buildRows(_ guests: [GuestEntry]) {
        while grid.numberOfRows > 1 {
            let last = grid.row(at: grid.numberOfRows - 1)
            for c in 0..<last.numberOfCells { last.cell(at: c).contentView?.removeFromSuperview() }
            grid.removeRow(at: grid.numberOfRows - 1)
        }
        (nameLabels, placeLabels, viewBoxes, editBoxes, controlBoxes, forgetButtons) = ([], [], [], [], [], [])
        for (i, guest) in guests.enumerated() {
            let n = i + 1
            func label(_ id: String) -> NSTextField {
                let label = NSTextField(labelWithString: "")
                label.lineBreakMode = .byTruncatingTail
                label.setAX("\(Self.id)-\(id)-\(n)")
                // As wide as its column (`xPlacement` fill), cut where that ends.
                label.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
                return label
            }
            func box(_ right: String) -> NSButton {
                let box = NSButton(checkboxWithTitle: "", target: self, action: #selector(rightsClicked(_:)))
                box.identifier = NSUserInterfaceItemIdentifier(guest.key)
                box.setAX("\(Self.id)-\(right)-\(n)", label: "\(guest.name), \(loc("settings.collab.col.\(right)"))")
                box.toolTip = loc("settings.collab.\(right).tip")
                return box
            }
            let name = label("name")
            let place = label("place")
            let (see, edit, control) = (box("view"), box("edit"), box("control"))
            let forget = NSButton(
                title: loc("settings.collab.forget"), target: self, action: #selector(forgetClicked(_:)))
            forget.bezelStyle = .rounded
            forget.controlSize = .small
            forget.identifier = NSUserInterfaceItemIdentifier(guest.key)
            forget.toolTip = loc("settings.collab.forget.tip")
            forget.setAX("\(Self.id)-forget-\(n)", label: "\(loc("settings.collab.forget")) \(guest.name)")
            grid.addRow(with: [name, place, see, edit, control, forget])
            nameLabels.append(name)
            placeLabels.append(place)
            viewBoxes.append(see)
            editBoxes.append(edit)
            controlBoxes.append(control)
            forgetButtons.append(forget)
        }
    }

    // MARK: Actions

    /// Sends one change after those before it; refused, the page goes back to what the engine has.
    /// `giving`: the entry of `given` it is.
    private func ask(
        giving: Int? = nil, _ request: @escaping @MainActor (WorkspaceStore) async -> Result<OkBody, EngineError>
    ) {
        let previous = pending
        pending = Task { [weak self, store] in
            await previous?.value
            let result = await request(store)
            guard let self else { return }
            if case .failure(let e) = result {
                given.removeAll { $0.id == giving }
                refusals += 1
                messageLabel.stringValue = e.detailText
                show(store.collaboration)
            } else {
                messageLabel.stringValue = ""
                if let i = given.firstIndex(where: { $0.id == giving }) {
                    given[i].answered = true
                    show(store.collaboration)
                }
            }
        }
    }

    @objc func shareClicked() {
        let on = shareCheck.state == .on
        ask { await $0.setSharing(on) }
    }

    /// Edit and Control need View: ticking one ticks View, and without View nothing is left.
    @objc func rightsClicked(_ sender: NSButton) {
        guard let key = sender.identifier?.rawValue,
            let row = store.collaboration?.guests.firstIndex(where: { $0.key == key }), row < viewBoxes.count
        else { return show(store.collaboration) }
        var rights = CollabRights(
            view: viewBoxes[row].state == .on, edit: editBoxes[row].state == .on,
            control: controlBoxes[row].state == .on)
        if sender === viewBoxes[row], !rights.view {
            rights = CollabRights(view: false, edit: false, control: false)
        } else if rights.edit || rights.control {
            rights.view = true
        }
        viewBoxes[row].state = rights.view ? .on : .off
        editBoxes[row].state = rights.edit ? .on : .off
        controlBoxes[row].state = rights.control ? .on : .off
        givenCount += 1
        given.append(
            Given(id: givenCount, key: key, rights: rights, words: words, until: now() + Self.givenWait))
        ask(giving: givenCount) { await $0.setGuestRights(key, rights) }
    }

    @objc func forgetClicked(_ sender: NSButton) {
        guard let key = sender.identifier?.rawValue else { return }
        ask { await $0.forgetGuest(key) }
    }
}
