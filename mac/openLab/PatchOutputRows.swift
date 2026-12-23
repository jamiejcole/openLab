// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The rows of the patch editor's cue outputs or device outputs, one under the other: the document of a scroll
/// view, or a part of it. A patch may have 128 outputs, so a row's menus and effects are made when it first
/// comes near the part in view.
@MainActor
final class PatchOutputRowsView: NSView {
    static let gap: CGFloat = 6

    private(set) var rows: [PatchOutputRowView] = []
    private var clip: NSClipView?
    nonisolated override var isFlipped: Bool { true }

    /// Has `count` rows, those there stay as they are; `make` makes the row of an output.
    func setCount(_ count: Int, make: (Int) -> PatchOutputRowView) {
        guard count != rows.count else { return }
        if rows.count > count {
            // Off the list first: taking out a row with the caret can end the typing there and then, which may
            // come back here.
            let gone = Array(rows[count...])
            rows.removeSubrange(count...)
            for row in gone { row.removeFromSuperview() }
        }
        while rows.count < count {
            let n = rows.count
            let row = make(n)
            addSubview(row)
            rows.append(row)
        }
        invalidateIntrinsicContentSize()
        needsLayout = true
    }

    override var intrinsicContentSize: NSSize {
        let step = PatchOutputRowView.height + Self.gap
        return NSSize(width: NSView.noIntrinsicMetric, height: max(CGFloat(rows.count) * step - Self.gap, 0))
    }

    override func layout() {
        super.layout()
        for (n, row) in rows.enumerated() {
            let y = CGFloat(n) * (PatchOutputRowView.height + Self.gap)
            row.frame = NSRect(x: 0, y: y, width: bounds.width, height: PatchOutputRowView.height)
        }
        fillVisible()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        // Scrolled, or made larger with the window.
        let changes = [NSView.boundsDidChangeNotification, NSView.frameDidChangeNotification]
        if let clip {
            for change in changes { NotificationCenter.default.removeObserver(self, name: change, object: clip) }
        }
        clip = window == nil ? nil : enclosingScrollView?.contentView
        if let clip {
            clip.postsBoundsChangedNotifications = true
            clip.postsFrameChangedNotifications = true
            for change in changes {
                NotificationCenter.default.addObserver(
                    self, selector: #selector(viewChanged), name: change, object: clip)
            }
        }
        needsLayout = true
    }

    @objc private func viewChanged() { fillVisible() }

    /// Makes the menus and effects of the rows in view and of one past each edge, for Tab to go on to.
    private func fillVisible() {
        guard let clip else { return }
        let seen = convert(clip.bounds, from: clip).insetBy(dx: 0, dy: -PatchOutputRowView.height)
        for row in rows where row.frame.intersects(seen) { row.fill() }
    }
}

/// One output's row: its title, over a cue output's name; the menu that adds an effect over the pop-up that pairs
/// it with the next; and its effects side by side in a frame.
@MainActor
final class PatchOutputRowView: NSView {
    static let height: CGFloat = 74
    /// The width of the title and name: a quarter of what the page has over `leastWidth` more, up to a most.
    static let nameWidths: ClosedRange<CGFloat> = 124...220
    static let leastWidth: CGFloat = 460
    static let menusWidth: CGFloat = 124
    static let gap: CGFloat = 10

    /// What a row is drawn from.
    struct State: Equatable {
        var chain = OutputChain()
        var pairing = OutputPairing.alone
        /// The next output has effects of its own, which a pair leaves unused.
        var nextHasEffects = false
        var isLocked = false
        var catalogue: EffectCatalogue?
    }

    /// The menus and the effects.
    struct Controls {
        let add: EffectAddMenu
        let channels: NSPopUpButton
        let list: EffectListView
    }

    let place: PatchPlace
    let title: NSTextField
    /// A cue output's name; a device output has none.
    let nameField: NSTextField?
    private(set) var controls: Controls?
    /// Where its effects are changed.
    private let windows: EffectWindows
    private let patch: ModelID
    private var state = State()
    nonisolated override var isFlipped: Bool { true }

    init(patch: ModelID, place: PatchPlace, title text: String, nameField: NSTextField?, windows: EffectWindows) {
        self.patch = patch
        self.place = place
        self.windows = windows
        self.nameField = nameField
        title = NSTextField(labelWithString: text)
        title.lineBreakMode = .byTruncatingTail
        super.init(frame: .zero)
        addSubview(title)
        if let nameField { addSubview(nameField) }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    private var holder: EffectHolder { .output(patch, place) }

    func show(_ new: State) {
        guard new != state else { return }
        state = new
        render()
    }

    /// Makes the menus and the effects, once.
    func fill() {
        guard controls == nil else { return }
        let number = place.number + 1
        let add = EffectAddMenu(
            identifier: "\(place.identifier)-add-\(number)",
            label: String(format: loc("effect.add.to"), place.spoken))
        add.onAdd = { [weak self] kind in
            guard let self else { return }
            windows.add(kind, to: holder)
        }
        let channels = NSPopUpButton(frame: .zero, pullsDown: false)
        channels.autoenablesItems = false
        // The button is too narrow for what its items say.
        (channels.cell as? NSPopUpButtonCell)?.usesItemFromMenu = false
        channels.setAX(
            "\(place.identifier)-channels-\(number)",
            label: String(format: loc("effect.channels"), place.spoken))
        channels.target = self
        channels.action = #selector(channelsPicked)
        let list = EffectListView(shape: .tiles, prefix: "\(place.identifier)-\(number)-effect")
        list.setAccessibilityLabel(place.title)
        list.onTick = { [weak self] id, on in self?.send(.setOn(id, on)) }
        list.onRemove = { [weak self] id in self?.send(.remove(id)) }
        list.onMove = { [weak self] id, index in self?.send(.move(id, to: index)) }
        list.onEdit = { [weak self] id in
            guard let self else { return }
            windows.show(id, of: holder)
        }
        for popup in [add.popup, channels] {
            popup.controlSize = .small
            popup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        for view in [add.popup, channels, list] as [NSView] { addSubview(view) }
        controls = Controls(add: add, channels: channels, list: list)
        render()
        needsLayout = true
    }

    private func send(_ edit: EffectEdit) { windows.edits.send([edit], to: holder) }

    private func render() {
        guard let controls else { return }
        let isSecond = state.pairing == .second
        // The number of the first output of the pair, from 1.
        let first = place.number
        let isHeld = state.isLocked || isSecond
        controls.add.isLocked = isHeld
        let most = state.catalogue?.maxPerOutput ?? 0
        controls.add.show(
            state.catalogue, count: state.chain.effects.count, most: most, full: "effect.add.outputFull")
        renderChannels(controls.channels)
        controls.list.isLocked = isHeld
        controls.list.show(
            state.chain.effects.map { EffectListView.Row($0, catalogue: state.catalogue, owner: place) },
            empty: isSecond ? String(format: loc("effect.through"), first) : loc("effect.none.output"),
            unused: isSecond
                ? (
                    short: String(format: loc("effect.unused"), first),
                    whole: String(format: loc("effect.unused.tip"), first)
                ) : nil)
    }

    /// The pop-up that has the output processed by itself or together with the next, and says what that does to
    /// the next one's own effects.
    private func renderChannels(_ popup: NSPopUpButton) {
        let next = place.number + 2
        let isPair = state.pairing == .first
        popup.removeAllItems()
        let one = NSMenuItem(title: loc("effect.channels.one"), action: nil, keyEquivalent: "")
        one.tag = 1
        let two = NSMenuItem(
            title: state.pairing == .last
                ? loc("effect.channels.two") : String(format: loc("effect.channels.twoWith"), next),
            action: nil, keyEquivalent: "")
        two.tag = 2
        two.isEnabled = isPair || state.pairing == .alone
        popup.menu?.addItem(one)
        popup.menu?.addItem(two)
        let words: String?
        switch state.pairing {
        case .last: words = loc("effect.channels.last")
        case .nextTaken: words = String(format: loc("effect.channels.taken"), next, next + 1)
        case .alone where state.nextHasEffects: words = String(format: loc("effect.channels.keeps"), next)
        case .first where state.nextHasEffects: words = String(format: loc("effect.channels.returns"), next)
        case .alone, .first, .second: words = nil
        }
        if let words {
            let note = NSMenuItem(title: words, action: nil, keyEquivalent: "")
            note.attributedTitle = NSAttributedString(
                string: words,
                attributes: [
                    .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
                    .foregroundColor: NSColor.secondaryLabelColor,
                ])
            note.isEnabled = false
            popup.menu?.addItem(.separator())
            popup.menu?.addItem(note)
        }
        popup.select(isPair ? two : one)
        let shown: String
        switch state.pairing {
        case .second: shown = String(format: loc("effect.channels.with"), place.number)
        case .first: shown = loc("effect.channels.two")
        case .alone, .last, .nextTaken: shown = loc("effect.channels.one")
        }
        (popup.cell as? NSPopUpButtonCell)?.menuItem = NSMenuItem(title: shown, action: nil, keyEquivalent: "")
        popup.isEnabled = !state.isLocked && state.pairing != .second
    }

    @objc private func channelsPicked(_ sender: NSPopUpButton) {
        let picked = sender.selectedItem?.tag ?? 0
        guard [1, 2].contains(picked), picked != state.chain.channels else { return renderChannels(sender) }
        windows.edits.setChannels(picked, of: patch, at: place)
    }

    override func layout() {
        super.layout()
        let spare = (bounds.width - Self.leastWidth) / 4
        let width = (Self.nameWidths.lowerBound + spare).clamped(to: Self.nameWidths).rounded()
        let line = title.intrinsicContentSize.height
        if let nameField {
            let field = nameField.intrinsicContentSize.height
            let top = ((bounds.height - line - 3 - field) / 2).rounded()
            title.frame = NSRect(x: 0, y: top, width: width, height: line)
            nameField.frame = NSRect(x: 0, y: top + line + 3, width: width, height: field)
        } else {
            title.frame = NSRect(x: 0, y: ((bounds.height - line) / 2).rounded(), width: width, height: line)
        }
        guard let controls else { return }
        let high = controls.add.popup.intrinsicContentSize.height
        let x = width + Self.gap
        let top = ((bounds.height - high * 2 - 6) / 2).rounded()
        controls.add.popup.frame = NSRect(x: x, y: top, width: Self.menusWidth, height: high)
        controls.channels.frame = NSRect(x: x, y: top + high + 6, width: Self.menusWidth, height: high)
        let left = x + Self.menusWidth + Self.gap
        controls.list.frame = NSRect(x: left, y: 0, width: max(bounds.width - left, 0), height: bounds.height)
    }
}
