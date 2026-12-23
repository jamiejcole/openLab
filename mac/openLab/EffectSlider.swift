// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// How far one drag of an effect's control has got.
enum EffectDrag {
    case began, moved, ended
    /// A change in one go: a typed value, a tick, a choice.
    case once
}

/// A slider of an effect window. It follows the mouse itself, so a drag can be let go from outside (Show Mode
/// coming on, the window closing): what comes later of that press then does nothing.
final class EffectSlider: NSView {
    /// How far along the knob stands, 0 to 1.
    var position = 0.0 { didSet { if position != oldValue { needsDisplay = true } } }
    var isEnabled = true {
        didSet {
            if !isEnabled { letGo() }
            if isEnabled != oldValue { needsDisplay = true }
        }
    }
    /// The value in words, for VoiceOver.
    var spoken = ""
    var onDrag: ((Double, EffectDrag) -> Void)?
    /// Where along the knob the press took it, so it does not jump under the pointer; nil: no press.
    private var grip: CGFloat?
    var isDragging: Bool { grip != nil }

    static let knob: CGFloat = 14

    init() {
        super.init(frame: .zero)
        setAccessibilityElement(true)
        setAccessibilityRole(.slider)
        heightAnchor.constraint(equalToConstant: 18).isActive = true
        setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var intrinsicContentSize: NSSize { NSSize(width: NSView.noIntrinsicMetric, height: 18) }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    private var travel: CGFloat { max(bounds.width - Self.knob, 1) }
    /// The middle of the knob.
    var knobX: CGFloat { Self.knob / 2 + travel * CGFloat(position.clamped(to: 0...1)) }

    override func mouseDown(with event: NSEvent) {
        guard isEnabled else { return }
        // A value being typed is taken first, as with any other control.
        window?.makeFirstResponder(nil)
        let x = convert(event.locationInWindow, from: nil).x
        let onKnob = abs(x - knobX) <= Self.knob / 2
        grip = onKnob ? x - knobX : 0
        onDrag?(position, .began)
        // A press beside the knob brings it there.
        if !onKnob { follow(x) }
    }

    override func mouseDragged(with event: NSEvent) {
        guard grip != nil else { return }
        follow(convert(event.locationInWindow, from: nil).x)
    }

    override func mouseUp(with event: NSEvent) { letGo() }

    private func follow(_ x: CGFloat) {
        guard let grip else { return }
        onDrag?(Double((x - grip - Self.knob / 2) / travel).clamped(to: 0...1), .moved)
    }

    /// Ends the drag under way: what it set stays.
    func letGo() {
        guard grip != nil else { return }
        grip = nil
        onDrag?(position, .ended)
    }

    override func draw(_ dirtyRect: NSRect) {
        NSBezierPath.clip(bounds)
        let track = NSRect(x: Self.knob / 2 - 2, y: bounds.midY - 2, width: travel + 4, height: 4)
        let groove = NSBezierPath(roundedRect: track, xRadius: 2, yRadius: 2)
        NSColor.labelColor.withAlphaComponent(0.18).setFill()
        groove.fill()
        var filled = track
        filled.size.width = knobX - track.minX
        (isEnabled ? NSColor.controlAccentColor : NSColor.tertiaryLabelColor).setFill()
        NSBezierPath(roundedRect: filled, xRadius: 2, yRadius: 2).fill()
        let side = Self.knob - 1
        let knob = NSBezierPath(
            ovalIn: NSRect(x: knobX - side / 2, y: bounds.midY - side / 2, width: side, height: side))
        (isEnabled ? NSColor(white: 0.92, alpha: 1) : NSColor(white: 0.62, alpha: 1)).setFill()
        knob.fill()
        NSColor(white: 0, alpha: 0.45).setStroke()
        knob.lineWidth = 1
        knob.stroke()
    }

    override func isAccessibilityEnabled() -> Bool { isEnabled }
    override func accessibilityValue() -> Any? { spoken }
    override func accessibilityPerformIncrement() -> Bool { nudge(0.02) }
    override func accessibilityPerformDecrement() -> Bool { nudge(-0.02) }
    private func nudge(_ by: Double) -> Bool {
        guard isEnabled, !isDragging else { return false }
        onDrag?((position + by).clamped(to: 0...1), .once)
        return true
    }
}
