// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The question whether a new computer may join this show (NET-06; QLab 5 manual p. 104): a strip over the
/// footer of the show's window, and on the Collaboration page. It is no dialog: its buttons never have the keys,
/// nothing waits for it but that computer, and left alone it goes by itself, which lets nobody in. It stands
/// where nothing of the GO area moves as it comes and goes. Hidden while nobody asks.
final class AskStrip: NSView {
    static let height: CGFloat = 36
    /// Its buttons do nothing for this long, seconds, after it came or another computer took the place of the
    /// one before: a click meant for what was there answers nothing.
    static let settles: TimeInterval = 0.7
    private static let side: CGFloat = 12
    private static let gap: CGFloat = 8
    /// What its buttons answer, from the left.
    private static let answers: [(id: String, rights: CollabRights?)] = [
        ("turnAway", nil), ("view", CollabRights(view: true, edit: false, control: false)),
        ("edit", CollabRights(view: true, edit: true, control: false)),
        ("control", CollabRights(view: true, edit: true, control: true)),
    ]

    let askLabel = NSTextField(labelWithString: "")
    /// Turn away, let in to view, to edit, and to control too.
    private(set) var answerButtons: [NSButton] = []
    /// The computer asked about; nil: nobody asks.
    private(set) var asker: AskingGuest?
    private var others = 0
    /// Counts the questions, so an earlier one's time never turns the buttons of a later one on.
    private var questions = 0
    /// The computer's key and what it may do; nil: it is turned away.
    var onAnswer: ((String, CollabRights?) -> Void)?
    /// Runs `work` after `delay` seconds on the main queue (a seam: tests run it by hand).
    var scheduleSettled: (TimeInterval, @escaping @MainActor () -> Void) -> Void = { delay, work in
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { MainActor.assumeIsolated { work() } }
    }

    /// `id`: what its parts are named by; there is one in the window and one on the page.
    init(id: String) {
        super.init(frame: .zero)
        setAX(id)
        askLabel.setAX("\(id)-who")
        askLabel.font = .systemFont(ofSize: 12, weight: .semibold)
        askLabel.lineBreakMode = .byTruncatingTail
        addSubview(askLabel)
        for (i, answer) in Self.answers.enumerated() {
            let button = NSButton(title: loc("collab.ask.\(answer.id)"), target: self, action: #selector(answered(_:)))
            button.bezelStyle = .rounded
            button.controlSize = .small
            button.font = .systemFont(ofSize: NSFont.systemFontSize(for: .small))
            button.tag = i
            button.toolTip = loc("collab.ask.\(answer.id).tip")
            // Return, Space and Tab are the show's.
            button.refusesFirstResponder = true
            button.setAX("\(id)-\(answer.id)")
            addSubview(button)
            answerButtons.append(button)
        }
        // Its parts are placed by their frames (`place`), so none ever widens the window.
        heightAnchor.constraint(equalToConstant: Self.height).isActive = true
        setContentHuggingPriority(.required, for: .vertical)
        setContentCompressionResistancePriority(.required, for: .vertical)
        isHidden = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// Asks about the first of the computers that wait.
    func show(_ asking: [AskingGuest]) {
        let new = asking.first
        others = max(0, asking.count - 1)
        if new?.key != asker?.key {
            questions += 1
            let mine = questions
            for button in answerButtons { button.isEnabled = false }
            if new != nil {
                scheduleSettled(Self.settles) { [weak self] in
                    guard let self, questions == mine else { return }
                    for button in answerButtons { button.isEnabled = true }
                }
            }
        }
        asker = new
        isHidden = new == nil
        for (button, answer) in zip(answerButtons, Self.answers) {
            button.setAccessibilityLabel("\(new?.name ?? ""), \(loc("collab.ask.\(answer.id)"))")
        }
        needsLayout = true
        place()
    }

    @objc private func answered(_ sender: NSButton) {
        guard let asker, Self.answers.indices.contains(sender.tag) else { return }
        onAnswer?(asker.key, Self.answers[sender.tag].rights)
    }

    override func layout() {
        super.layout()
        place()
    }

    private func place() {
        guard let asker else { return }
        var x = bounds.width - Self.side
        for button in answerButtons.reversed() {
            let size = button.fittingSize
            x -= size.width
            button.frame = NSRect(
                x: x, y: ((bounds.height - size.height) / 2).rounded(), width: size.width, height: size.height)
            x -= Self.gap
        }
        let room = max(0, x - Self.gap - Self.side)
        let whole = RemoteText.asks(asker, others: others)
        askLabel.toolTip = "\(whole)\n\(loc("collab.ask.tip"))"
        let text = bounds.width > 0 ? fitted(whole, asker, room) : whole
        if askLabel.stringValue != text { askLabel.stringValue = text }
        let height = askLabel.intrinsicContentSize.height
        askLabel.frame = NSRect(
            x: Self.side, y: ((bounds.height - height) / 2).rounded(), width: room, height: height)
    }

    /// The question in `width`: the address goes first, then the name is cut in its middle, never the words after it.
    private func fitted(_ whole: String, _ asker: AskingGuest, _ width: CGFloat) -> String {
        guard let font = askLabel.font, Self.width(whole, font) > width else { return whole }
        let left = width - Self.width(RemoteText.asksShort("", others: others), font)
        let name = LevelMatrixView.middleCut(asker.name, width: max(0, left), font: font)
        return RemoteText.asksShort(name, others: others)
    }

    /// What a label needs for `text`: AppKit keeps 2 points clear at each end of it.
    private static func width(_ text: String, _ font: NSFont) -> CGFloat {
        ((text as NSString).size(withAttributes: [.font: font]).width + 4).rounded(.up)
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        NSColor.controlBackgroundColor.setFill()
        bounds.fill()
        NSColor.separatorColor.setFill()
        NSRect(x: 0, y: bounds.maxY - 1, width: bounds.width, height: 1).fill()
    }
}
