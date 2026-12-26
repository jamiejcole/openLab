// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A line with buttons at a window's foot, for something nobody has to answer. It is no dialog: its buttons
/// never have the keys, and nothing waits for it. Hidden while there is nothing to say.
class QuietStrip: NSView {
    static let height: CGFloat = 36
    /// Its buttons do nothing for this long, seconds, after it came or began to say something else: a click
    /// meant for what was there answers nothing.
    static let settles: TimeInterval = 0.7
    private static let side: CGFloat = 12
    private static let gap: CGFloat = 8

    let line = NSTextField(labelWithString: "")
    let buttons: [NSButton]
    /// Counts what was said, so an earlier line's time never turns the buttons of a later one on.
    private var turns = 0
    /// Runs `work` after `delay` seconds on the main queue (a seam: tests run it by hand). `final`: the compiler
    /// names an overridable property of this type two ways, and the app does not link.
    final var scheduleSettled: (TimeInterval, @escaping @MainActor () -> Void) -> Void = { delay, work in
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { MainActor.assumeIsolated { work() } }
    }

    /// `buttons`: from the left.
    init(id: String, lineID: String, buttons titles: [(id: String, title: String)]) {
        buttons = titles.map { NSButton(title: $0.title, target: nil, action: nil) }
        super.init(frame: .zero)
        setAX(id)
        line.setAX(lineID)
        line.font = .systemFont(ofSize: 12, weight: .semibold)
        line.lineBreakMode = .byTruncatingTail
        addSubview(line)
        for (i, button) in buttons.enumerated() {
            button.target = self
            button.action = #selector(pressed(_:))
            button.bezelStyle = .rounded
            button.controlSize = .small
            button.font = .systemFont(ofSize: NSFont.systemFontSize(for: .small))
            button.tag = i
            // Return, Space and Tab are the show's.
            button.refusesFirstResponder = true
            button.setAX("\(id)-\(titles[i].id)")
            addSubview(button)
        }
        // Its parts are placed by their frames (`place`), so none ever widens the window.
        heightAnchor.constraint(equalToConstant: Self.height).isActive = true
        setContentHuggingPriority(.required, for: .vertical)
        setContentCompressionResistancePriority(.required, for: .vertical)
        isHidden = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// It says something else now, or nothing: its buttons wait before they answer.
    func settleAnew(saying: Bool) {
        turns += 1
        let mine = turns
        for button in buttons { button.isEnabled = false }
        guard saying else { return }
        scheduleSettled(Self.settles) { [weak self] in
            guard let self, turns == mine else { return }
            for button in buttons { button.isEnabled = true }
        }
    }

    @objc private func pressed(_ sender: NSButton) { chosen(sender.tag) }

    /// The button at `index` was pressed.
    func chosen(_ index: Int) {}

    /// What the line says in `width` points.
    func text(in width: CGFloat) -> String { "" }

    override func layout() {
        super.layout()
        place()
    }

    func place() {
        guard !isHidden else { return }
        var x = bounds.width - Self.side
        for button in buttons.reversed() {
            let size = button.fittingSize
            x -= size.width
            button.frame = NSRect(
                x: x, y: ((bounds.height - size.height) / 2).rounded(), width: size.width, height: size.height)
            x -= Self.gap
        }
        let room = max(0, x - Self.gap - Self.side)
        let text = text(in: bounds.width > 0 ? room : .greatestFiniteMagnitude)
        if line.stringValue != text { line.stringValue = text }
        let height = line.intrinsicContentSize.height
        line.frame = NSRect(
            x: Self.side, y: ((bounds.height - height) / 2).rounded(), width: room, height: height)
    }

    /// What the line needs for `text`: AppKit keeps 2 points clear at each end of it.
    func width(of text: String) -> CGFloat {
        guard let font = line.font else { return 0 }
        return ((text as NSString).size(withAttributes: [.font: font]).width + 4).rounded(.up)
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        NSColor.controlBackgroundColor.setFill()
        bounds.fill()
        NSColor.separatorColor.setFill()
        NSRect(x: 0, y: bounds.maxY - 1, width: bounds.width, height: 1).fill()
    }
}
