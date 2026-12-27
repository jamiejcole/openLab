// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The strip across the top of a window on another computer's show (NET-06): whose show it is, so it is
/// never taken for one of this Mac's, or that the link to it is down. Why something asked for here was not
/// done is said beside that. A lost link comes first: its message stands whole and a refusal takes what
/// room is left, or none. A computer's name too long for the strip is cut in its middle, never the words after
/// it. At its right end stands what may be done from here, with a menu to allow less of it. Hidden over a show of
/// ours.
final class RemoteStrip: NSView {
    static let height: CGFloat = 24
    /// How long a refusal stays up.
    static let refusalLifetime: TimeInterval = 12
    /// How long one stays up at least, though what it rests on is over.
    static let leastShown: TimeInterval = 3
    private static let side: CGFloat = 12
    private static let gap: CGFloat = 16
    /// Less room than this says nothing: beside a lost link's message a refusal is then left out.
    private static let leastRefusal: CGFloat = 120
    /// The most of the strip a refusal takes while the link is up.
    private static let refusalShare: CGFloat = 0.75
    /// How strongly cues and what stands by are drawn while the link is down: as they last were, not as they are.
    static let staleAlpha: CGFloat = 0.5

    let stateLabel = NSTextField(labelWithString: "")
    let refusalLabel = NSTextField(labelWithString: "")
    /// What may be done from here; hidden while that is not known.
    let rightsButton = NSPopUpButton(frame: .zero, pullsDown: true)
    /// The rights the operator chose in its menu.
    var onChoose: (CollabRights) -> Void = { _ in }
    private var given: CollabRights?
    private var chosen: CollabRights?
    private var rightsWords: String?
    private static let rightsFont = NSFont.systemFont(ofSize: 12, weight: .semibold)
    /// The link is down: the strip is drawn as a caution.
    private(set) var isDown = false
    /// What the refusal shown rests on (`WorkspaceStore.stillHolds`).
    private(set) var refusalCode: ErrorCode?
    private var refusals = 0
    /// What the refusal shown rests on is over, and it stays only to be read.
    private(set) var isRefusalGoing = false
    /// When the refusal shown came up, on `now`'s clock.
    private var shownAt: TimeInterval = 0
    /// Seconds that only go forward (a seam: tests move them by hand).
    var now: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
    private var state: RemoteShowState?
    /// Runs `work` after `delay` seconds on the main queue (a seam: tests fire it by hand).
    var scheduleClear: (TimeInterval, @escaping @MainActor () -> Void) -> Void = { delay, work in
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { MainActor.assumeIsolated { work() } }
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAX("remote-strip")
        stateLabel.setAX("remote-strip-state")
        stateLabel.font = .systemFont(ofSize: 12, weight: .semibold)
        stateLabel.lineBreakMode = .byTruncatingTail
        refusalLabel.setAX("remote-strip-refusal")
        refusalLabel.font = .systemFont(ofSize: 12)
        refusalLabel.lineBreakMode = .byTruncatingTail
        refusalLabel.alignment = .right
        // Placed by their frames (`place`), so neither ever widens the window.
        for label in [stateLabel, refusalLabel] { addSubview(label) }
        rightsButton.setAX("remote-strip-rights")
        rightsButton.isBordered = false
        // The keys stay the show's: GO and Esc go past it.
        rightsButton.refusesFirstResponder = true
        // Its own arrow has the window's colours, not the strip's: one stands in the title.
        (rightsButton.cell as? NSPopUpButtonCell)?.arrowPosition = .noArrow
        rightsButton.imagePosition = .imageLeading
        rightsButton.isHidden = true
        addSubview(rightsButton)
        heightAnchor.constraint(equalToConstant: Self.height).isActive = true
        setContentHuggingPriority(.required, for: .vertical)
        setContentCompressionResistancePriority(.required, for: .vertical)
        show(nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// `state`: nil before the show computer has said anything. `given`: what it lets this one do, and
    /// `chosen` what of that was chosen here; nil: not known now.
    func show(
        _ state: RemoteShowState?, given: CollabRights? = nil, chosen: CollabRights? = nil, showMode: Bool = false
    ) {
        self.state = state
        let words = showMode ? loc("collab.rights.showMode") : chosen.map(RemoteText.rights)
        // An open menu is not swapped under the pointer for the same one.
        if given != self.given || chosen != self.chosen || words != rightsWords {
            (self.given, self.chosen, rightsWords) = (given, chosen, words)
            showRights(words)
        }
        isDown = state.map { $0.link != .connected } ?? false
        let text = RemoteText.strip(state)
        stateLabel.toolTip = state.map { "\(text)\n\($0.address)\n\(loc("collab.strip.esc"))" }
        // Dark words on the bright caution colour, white on the strip's own.
        for label in [stateLabel, refusalLabel] { label.textColor = isDown ? MarkColour.onCaution : .white }
        needsDisplay = true
        place()
    }

    /// A pull-down of the given rights and every lower set, the ones in force ticked; `words` is its title.
    private func showRights(_ words: String?) {
        rightsButton.isHidden = given == nil || words == nil
        let menu = NSMenu()
        menu.autoenablesItems = false
        guard let given, let words else {
            rightsButton.menu = menu
            return
        }
        let title = NSMutableAttributedString(
            string: "\(words)  ", attributes: [.font: Self.rightsFont, .foregroundColor: NSColor.white])
        let arrow = NSTextAttachment()
        arrow.image = Self.symbol("chevron.down", size: 9)
        title.append(NSAttributedString(attachment: arrow))
        let first = NSMenuItem(title: words, action: nil, keyEquivalent: "")
        first.attributedTitle = title
        first.image = Self.symbol("av.remote", size: 13)
        menu.addItem(first)
        for rights in given.choices {
            let item = NSMenuItem(title: RemoteText.rights(rights), action: #selector(chose), keyEquivalent: "")
            item.target = self
            item.representedObject = rights
            item.state = rights == chosen ? .on : .off
            menu.addItem(item)
        }
        rightsButton.menu = menu
        rightsButton.setAccessibilityLabel(words)
        rightsButton.toolTip = String(format: loc("collab.rights.tip"), words)
    }

    private static func symbol(_ name: String, size: CGFloat) -> NSImage? {
        let look = NSImage.SymbolConfiguration(pointSize: size, weight: .semibold)
            .applying(.init(paletteColors: [.white]))
        return NSImage(systemSymbolName: name, accessibilityDescription: nil)?.withSymbolConfiguration(look)
    }

    @objc private func chose(_ item: NSMenuItem) {
        guard let rights = item.representedObject as? CollabRights, rights != chosen else { return }
        onChoose(rights)
    }

    override func layout() {
        super.layout()
        place()
    }

    /// Gives the two labels their room, and the computer's name what is left of its own.
    private func place() {
        var room = bounds.width - 2 * Self.side
        if !rightsButton.isHidden {
            let size = rightsButton.fittingSize
            let width = size.width.rounded(.up)
            rightsButton.frame = NSRect(
                x: bounds.width - Self.side - width, y: ((bounds.height - size.height) / 2).rounded(), width: width,
                height: size.height)
            room -= width + Self.gap
        }
        let refusal = Self.width(refusalLabel)
        guard room > 0 else {
            stateLabel.stringValue = RemoteText.strip(state)
            return
        }
        var share: CGFloat = 0
        if !refusalLabel.stringValue.isEmpty {
            if isDown {
                let left = room - Self.gap - Self.width(RemoteText.strip(state), stateLabel.font)
                if left >= min(refusal, Self.leastRefusal) { share = min(refusal, left) }
            } else {
                share = min(refusal, (room * Self.refusalShare).rounded(.down))
            }
        }
        let forState = share > 0 ? room - Self.gap - share : room
        let text = fitted(forState)
        if stateLabel.stringValue != text { stateLabel.stringValue = text }
        refusalLabel.isHidden = share == 0
        for (label, x, width) in [
            (stateLabel, Self.side, forState), (refusalLabel, Self.side + room - share, share),
        ] {
            let height = label.intrinsicContentSize.height
            label.frame = NSRect(
                x: x, y: ((bounds.height - height) / 2).rounded(), width: width, height: height)
        }
    }

    /// The strip's words in `width`: the computer's name gives way, in its middle.
    private func fitted(_ width: CGFloat) -> String {
        let whole = RemoteText.strip(state)
        guard let state, let font = stateLabel.font, Self.width(whole, font) > width else { return whole }
        let left = width - Self.width(RemoteText.strip(state, host: ""), font)
        return RemoteText.strip(state, host: LevelMatrixView.middleCut(state.host, width: max(0, left), font: font))
    }

    private static func width(_ label: NSTextField) -> CGFloat { width(label.stringValue, label.font) }

    /// What a label needs for `text`: AppKit keeps 2 points clear at each end of it.
    private static func width(_ text: String, _ font: NSFont?) -> CGFloat {
        ((text as NSString).size(withAttributes: [.font: font ?? .systemFont(ofSize: 12)]).width + 4).rounded(.up)
    }

    /// `code`: what the refusal rests on. Empty: nothing to say.
    func showRefusal(_ text: String, code: ErrorCode? = nil) {
        refusalLabel.stringValue = text
        refusalCode = code
        shownAt = now()
        isRefusalGoing = false
        place()
        refusalLabel.toolTip = text.isEmpty ? nil : text
        refusals += 1
        let mine = refusals
        guard !text.isEmpty else { return }
        scheduleClear(Self.refusalLifetime) { [weak self] in
            // An earlier refusal's time never takes a later one away.
            if let self, refusals == mine { showRefusal("") }
        }
    }

    /// What the refusal shown rests on is over: it goes, but never before it could be read, as who pressed has to
    /// be told that nothing was done, however soon the link or the right is back. `gone`: run as it goes.
    func refusalIsOver(gone: @escaping @MainActor () -> Void) {
        refusalCode = nil
        isRefusalGoing = true
        let mine = refusals
        let go: @MainActor () -> Void = { [weak self] in
            guard let self, refusals == mine else { return }
            showRefusal("")
            gone()
        }
        let left = Self.leastShown - (now() - shownAt)
        if left > 0 { scheduleClear(left, go) } else { go() }
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        (isDown ? MarkColour.caution : NSColor(srgbRed: 0.20, green: 0.36, blue: 0.47, alpha: 1)).setFill()
        bounds.fill()
    }
}
