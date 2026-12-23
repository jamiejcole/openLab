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
final class CollaborationPane: NSObject {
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
    private let howTo = NSGridView()
    private let grid = NSGridView()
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
        howTo.addRow(with: [NSTextField(labelWithString: loc("settings.collab.address")), addressLabel])
        howTo.addRow(with: [NSTextField(labelWithString: loc("settings.collab.code")), code])
        howTo.rowSpacing = 8
        howTo.columnSpacing = 10
        howTo.column(at: 0).xPlacement = .trailing
        howTo.rowAlignment = .lastBaseline

        for label in [problemLabel, messageLabel] {
            label.textColor = .systemRed
            label.font = .systemFont(ofSize: 11)
            label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        }
        problemLabel.setAX("\(Self.id)-problem")
        messageLabel.setAX("\(Self.id)-message")

        grid.rowSpacing = 6
        grid.columnSpacing = 10
        grid.yPlacement = .center
        grid.addRow(
            with: ["name", "place", "view", "edit", "control"].map { id -> NSView in
                let title = NSTextField(labelWithString: loc("settings.collab.col.\(id)"))
                title.font = .systemFont(ofSize: 12, weight: .semibold)
                return title
            } + [NSView()])
        for (c, width) in [CGFloat(170), 150, 46, 46, 56, 76].enumerated() { grid.column(at: c).width = width }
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
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.borderType = .bezelBorder
        scroll.documentView = holder
        NSLayoutConstraint.activate([
            rows.topAnchor.constraint(equalTo: holder.topAnchor, constant: 8),
            rows.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: 8),
            rows.bottomAnchor.constraint(equalTo: holder.bottomAnchor, constant: -8),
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
        if fresh { codeEnds = state?.code.map { now() + TimeInterval($0.expiresIn) } }
        showTime()
        let problem = (sharing ? state?.error : nil).map {
            String(format: loc("settings.collab.problem"), FailureText.osReason($0))
        }
        problemLabel.stringValue = unavailable ?? problem ?? ""
        problemLabel.isHidden = problemLabel.stringValue.isEmpty
        showGuests(state?.guests ?? [])
    }

    private func showTime() {
        guard let codeEnds else { return codeTimeLabel.stringValue = "" }
        let left = Int((codeEnds - now()).rounded(.up))
        codeTimeLabel.stringValue = String(format: loc("settings.collab.codeTime"), RemoteText.minutes(left))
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
            viewBoxes[i].state = guest.rights.view ? .on : .off
            editBoxes[i].state = guest.rights.edit ? .on : .off
            controlBoxes[i].state = guest.rights.control ? .on : .off
        }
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
            func label(_ id: String, width: CGFloat) -> NSTextField {
                let label = NSTextField(labelWithString: "")
                label.lineBreakMode = .byTruncatingTail
                label.setAX("\(Self.id)-\(id)-\(n)")
                label.widthAnchor.constraint(equalToConstant: width).isActive = true
                return label
            }
            func box(_ right: String) -> NSButton {
                let box = NSButton(checkboxWithTitle: "", target: self, action: #selector(rightsClicked(_:)))
                box.identifier = NSUserInterfaceItemIdentifier(guest.key)
                box.setAX("\(Self.id)-\(right)-\(n)", label: "\(guest.name), \(loc("settings.collab.col.\(right)"))")
                box.toolTip = loc("settings.collab.\(right).tip")
                return box
            }
            let name = label("name", width: 170)
            let place = label("place", width: 150)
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
    private func ask(_ request: @escaping @MainActor (WorkspaceStore) async -> Result<OkBody, EngineError>) {
        let previous = pending
        pending = Task { [weak self, store] in
            await previous?.value
            let result = await request(store)
            guard let self else { return }
            if case .failure(let e) = result {
                messageLabel.stringValue = e.detailText
                show(store.collaboration)
            } else {
                messageLabel.stringValue = ""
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
        ask { await $0.setGuestRights(key, rights) }
    }

    @objc func forgetClicked(_ sender: NSButton) {
        guard let key = sender.identifier?.rawValue else { return }
        ask { await $0.forgetGuest(key) }
    }
}
