// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The strip across the top of a window on another computer's show (NET-06): whose show it is, so it is
/// never taken for one of this Mac's, or that the link to it is down. Why something asked for here was not
/// done is said at its right end. Hidden over a show of ours.
final class RemoteStrip: NSView {
    static let height: CGFloat = 24
    /// How long a refusal stays up.
    static let refusalLifetime: TimeInterval = 12

    let stateLabel = NSTextField(labelWithString: "")
    let refusalLabel = NSTextField(labelWithString: "")
    /// The link is down: the strip is drawn as a caution.
    private(set) var isDown = false
    private var refusals = 0
    /// Runs `work` after `delay` seconds on the main queue (a seam: tests fire it by hand).
    var scheduleClear: (TimeInterval, @escaping @MainActor () -> Void) -> Void = { delay, work in
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { MainActor.assumeIsolated { work() } }
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAX("remote-strip")
        stateLabel.setAX("remote-strip-state")
        stateLabel.font = .systemFont(ofSize: 12, weight: .semibold)
        stateLabel.lineBreakMode = .byTruncatingMiddle
        refusalLabel.setAX("remote-strip-refusal")
        refusalLabel.font = .systemFont(ofSize: 12)
        refusalLabel.lineBreakMode = .byTruncatingTail
        refusalLabel.alignment = .right
        // Neither ever widens the window: a long computer name gives way first, then the refusal.
        stateLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        refusalLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(2), for: .horizontal)
        stateLabel.setContentHuggingPriority(.defaultHigh, for: .horizontal)
        let row = NSStackView(views: [stateLabel, refusalLabel])
        row.orientation = .horizontal
        row.spacing = 16
        row.distribution = .fill
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        NSLayoutConstraint.activate([
            heightAnchor.constraint(equalToConstant: Self.height),
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            row.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        setContentHuggingPriority(.required, for: .vertical)
        setContentCompressionResistancePriority(.required, for: .vertical)
        show(nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// `state`: nil before the show computer has said anything.
    func show(_ state: RemoteShowState?) {
        isDown = state.map { $0.link != .connected } ?? false
        let text = RemoteText.strip(state)
        stateLabel.stringValue = text
        stateLabel.toolTip = state.map { "\(text)\n\($0.address)" }
        // Dark words on the bright caution colour, white on the strip's own.
        for label in [stateLabel, refusalLabel] { label.textColor = isDown ? MarkColour.onCaution : .white }
        needsDisplay = true
    }

    func showRefusal(_ text: String) {
        refusalLabel.stringValue = text
        refusalLabel.toolTip = text.isEmpty ? nil : text
        refusals += 1
        let mine = refusals
        guard !text.isEmpty else { return }
        scheduleClear(Self.refusalLifetime) { [weak self] in
            // An earlier refusal's time never takes a later one away.
            if let self, refusals == mine { showRefusal("") }
        }
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        (isDown ? MarkColour.caution : NSColor(srgbRed: 0.20, green: 0.36, blue: 0.47, alpha: 1)).setFill()
        bounds.fill()
    }
}
