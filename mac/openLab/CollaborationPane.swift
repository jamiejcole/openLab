// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The workspace settings' Collaboration page (NET-06; QLab 5 manual pp. 104-105, UI map
/// `settings.collaboration.collaboration`): whether other computers may join this show, off until ticked;
/// what to type on one that joins, the addresses and a code good for one computer; and every computer that
/// has joined a show of this Mac, with what it may do and a button that forgets it. The list and the switch
/// are this Mac's, never the show's, so the page works in Show Mode too: letting someone go must not wait.
/// Drawn from what the engine last said, with what was asked since over it (`asked`); nothing here ever comes up
/// by itself.
@MainActor
final class CollaborationPane: NSObject, SettingsPane {
    static let id = "settings-collab"
    let store: WorkspaceStore
    let view = PageStack()
    let shareCheck = NSButton(checkboxWithTitle: loc("settings.collab.share"), target: nil, action: nil)
    /// A new computer waits to be let in, though it has the code.
    let askCheck = NSButton(checkboxWithTitle: loc("settings.collab.askFirst"), target: nil, action: nil)
    /// Who waits: this page is over the show's window while its code is read out.
    let askStrip = AskStrip(id: "settings-collab-ask")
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
    /// What a click is about.
    private enum Item: Hashable {
        case sharing, askFirst
    }
    /// The last click on something: its number, and what it asked for.
    private struct Asked {
        let number: Int
        let on: Bool
    }
    /// What each click on the two boxes above the computers asked for, until the engine refuses it or has been
    /// read again after doing it. An answer can come before the news of the change, and older news after a
    /// click: a box drawn from that would go back. The reading is always answered or fails, so nothing stays
    /// here. (A computer's rights: `clicks`.)
    private var asked: [Item: Asked] = [:]
    private var asks = 0
    private(set) var refusals = 0
    /// When the last refusal was said, on `now`'s clock.
    private var refusedAt: TimeInterval = 0
    /// Runs `work` after `delay` seconds on the main queue (a seam: tests fire it by hand).
    var scheduleClear: (TimeInterval, @escaping @MainActor () -> Void) -> Void = { delay, work in
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { MainActor.assumeIsolated { work() } }
    }
    func answered() async { await waitForLast { pending } }
    /// The clicks on computers' rights, oldest first, each shown until the engine refuses it or has been read again
    /// after doing it (`clickWait` longer if nothing was heard since the click). For show alone: nothing is sent
    /// from them.
    private struct Click {
        let id: Int
        let key: String
        let change: RightsChange
        /// How many words the engine had said as it was clicked.
        let words: Int
        /// Once the engine was read after it, when it is shown no longer, on `now`'s clock.
        var until: TimeInterval?
    }
    private var clicks: [Click] = []
    private var clicked = 0
    private var words = 0
    /// How long after that reading a click is shown with no word from the engine since it.
    private static let clickWait: TimeInterval = 1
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
        askCheck.target = self
        askCheck.action = #selector(askFirstClicked)
        askCheck.setAX("\(Self.id)-ask-first")
        askStrip.onAnswer = { [weak self] key, rights in self?.ask { await $0.answerGuest(key, rights) } }
        let note = NSTextField(wrappingLabelWithString: loc("settings.collab.note"))
        let askNote = NSTextField(wrappingLabelWithString: loc("settings.collab.askFirst.note"))
        for label in [note, askNote] {
            label.font = .systemFont(ofSize: 11)
            label.textColor = .secondaryLabelColor
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        // It speaks of the show computer as this one.
        note.isHidden = store.isRemote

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
        for v in [
            shareCheck, note, askCheck, askNote, howTo, problemLabel, askStrip, heading, scroll, messageLabel,
        ] {
            view.addArrangedSubview(v)
        }
        for v in [note, askNote, howTo, problemLabel, askStrip, scroll, messageLabel] {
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
        shareCheck.isEnabled = state != nil && unavailable == nil && !store.isRemote
        shareCheck.state = asked[.sharing]?.on ?? (state?.sharing == true) ? .on : .off
        askCheck.isEnabled = shareCheck.isEnabled
        askCheck.state = asked[.askFirst]?.on ?? (state?.askFirst != false) ? .on : .off
        askStrip.show(state?.asking ?? [])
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
        clicks.removeAll { click in click.until.map { $0 <= now() || click.words < words } ?? false }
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
        if clicks.contains(where: { $0.until.map { $0 <= now() } ?? false }) { show(store.collaboration) }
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
            let rights = clicks.filter { $0.key == guest.key }.reduce(guest.rights) { $1.change.of($0) }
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

    /// Shows what a click asked for, and sends it.
    private func ask(
        _ item: Item, on: Bool,
        _ request: @escaping @MainActor (WorkspaceStore) async -> Result<OkBody, EngineError>
    ) {
        asks += 1
        asked[item] = Asked(number: asks, on: on)
        show(store.collaboration)
        ask(about: item, request)
    }

    /// Sends one change after those before it; refused, the page goes back to what the engine has.
    /// `click`: the one of `clicks` it is.
    private func ask(
        about item: Item? = nil, click: Int? = nil,
        _ request: @escaping @MainActor (WorkspaceStore) async -> Result<OkBody, EngineError>
    ) {
        let previous = pending
        let number = asks
        pending = Task { [weak self, store] in
            await previous?.value
            let result = await request(store)
            guard let self else { return }
            if case .failure(let e) = result {
                clicks.removeAll { $0.id == click }
                refused(RemoteText.guestUnchanged(e))
            } else {
                refusalIsOver()
                // What is there after it, unless a later click on the same asks for that. A right clicked is
                // shown until then: the next word can be older than the click.
                if click != nil || item.map({ asked[$0]?.number == number }) ?? false {
                    _ = await store.refreshCollaboration()
                }
                if let i = clicks.firstIndex(where: { $0.id == click }) { clicks[i].until = now() + Self.clickWait }
            }
            if let item, asked[item]?.number == number { asked[item] = nil }
            show(store.collaboration)
        }
    }

    private func refused(_ text: String) {
        refusals += 1
        refusedAt = now()
        messageLabel.stringValue = text
    }

    /// A later change was accepted: the last refusal goes, but never before it could be read.
    private func refusalIsOver() {
        let mine = refusals
        let left = RemoteStrip.leastShown - (now() - refusedAt)
        guard !messageLabel.stringValue.isEmpty, left > 0 else {
            messageLabel.stringValue = ""
            return
        }
        scheduleClear(left) { [weak self] in
            // An earlier refusal's time never takes a later one away.
            if let self, refusals == mine { messageLabel.stringValue = "" }
        }
    }

    @objc func shareClicked() {
        let on = shareCheck.state == .on
        ask(.sharing, on: on) { await $0.setSharing(on) }
    }

    @objc func askFirstClicked() {
        let on = askCheck.state == .on
        ask(.askFirst, on: on) { await $0.setAskFirst(on) }
    }

    /// Sends the one right clicked, whatever the other boxes show, but for what the rule asks: Edit and Control
    /// need View, so giving one to a computer whose View is off ticks that too, and without View nothing is left.
    @objc func rightsClicked(_ sender: NSButton) {
        guard let key = sender.identifier?.rawValue,
            let row = store.collaboration?.guests.firstIndex(where: { $0.key == key }), row < viewBoxes.count
        else { return show(store.collaboration) }
        let on = sender.state == .on
        var change = RightsChange()
        if sender === viewBoxes[row] {
            change = on ? RightsChange(view: true) : RightsChange(view: false, edit: false, control: false)
        } else {
            if sender === editBoxes[row] { change.edit = on } else { change.control = on }
            if on, viewBoxes[row].state == .off { change.view = true }
        }
        clicked += 1
        clicks.append(Click(id: clicked, key: key, change: change, words: words))
        show(store.collaboration)
        ask(click: clicked) { await $0.setGuestRights(key, change) }
    }

    @objc func forgetClicked(_ sender: NSButton) {
        guard let key = sender.identifier?.rawValue else { return }
        ask { await $0.forgetGuest(key) }
    }
}
