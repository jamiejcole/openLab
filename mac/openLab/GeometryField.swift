// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A Geometry number field: taking the focus (Tab included) scrolls it into view when the tab is
/// too short for every row. With a `scrub` set, a press that moves up or down changes the value
/// live (up raises it) and ends with the release; a press that does not move edits the text.
final class GeometryField: NSTextField {
    /// How a drag on the field changes its value.
    struct Scrub {
        /// Value change per point of vertical drag.
        let step: Double
        /// The least and most the drag reaches; nil: no limit.
        let range: ClosedRange<Double>?
        /// Whole numbers only.
        let whole: Bool
        /// The value at the press; nil: nothing to drag from (a press then edits the text).
        let start: () -> Double?
        /// The drag's value, at each move.
        let moved: (Double) -> Void
        /// The drag ended (the release, or `endScrub`).
        let ended: () -> Void
        /// A press took the field (before any move): a drag's hold is taken here, so a selection that
        /// moves while the pointer rests still leaves the drag with its cue.
        var began: (() -> Void)?
        /// A drag that starts at or above this stops here when it goes down (a scale never drags
        /// through 0 into a mirrored picture); one that starts below it is not pulled up.
        var floor: Double?
    }

    var scrub: Scrub?
    /// A press that stays within this many points is a click.
    static let slop: CGFloat = 3
    private var press: (y: CGFloat, value: Double)?
    private(set) var isScrubbing = false

    override func becomeFirstResponder() -> Bool {
        let took = super.becomeFirstResponder()
        if took { scrollToVisible(bounds) }
        return took
    }

    /// Return commits and the field gives up editing, so the next press on it drags (a press on a
    /// field being edited selects text); the keys go back to the list as when nothing is focused.
    override func textDidEndEditing(_ notification: Notification) {
        super.textDidEndEditing(notification)
        let movement = notification.userInfo?["NSTextMovement"] as? Int
        if movement == NSReturnTextMovement, scrub != nil, window?.firstResponder === currentEditor() {
            window?.makeFirstResponder(nil)
        }
    }

    override func mouseDown(with event: NSEvent) {
        // While the text is edited the field editor takes the presses, so this is a press on a
        // field at rest.
        guard isEnabled, currentEditor() == nil, let scrub, let value = scrub.start() else {
            return super.mouseDown(with: event)
        }
        press = (event.locationInWindow.y, value)
        scrub.began?()
    }

    override func mouseDragged(with event: NSEvent) {
        guard let press, let scrub else { return super.mouseDragged(with: event) }
        let points = event.locationInWindow.y - press.y
        if !isScrubbing {
            guard abs(points) > Self.slop else { return }
            isScrubbing = true
        }
        var v = press.value + Double(points) * scrub.step
        if let r = scrub.range { v = v.clamped(to: r) }
        if let floor = scrub.floor, press.value >= floor { v = max(v, floor) }
        v = scrub.whole ? v.rounded() : (v * 1000).rounded() / 1000
        scrub.moved(v)
    }

    override func mouseUp(with event: NSEvent) {
        guard press != nil else { return super.mouseUp(with: event) }
        let scrubbed = isScrubbing
        endScrub()
        // A click edits the text, as before.
        if !scrubbed { window?.makeFirstResponder(self) }
    }

    /// Ends a drag under way (also when the release was lost).
    func endScrub() {
        let was = press != nil
        press = nil
        isScrubbing = false
        if was { scrub?.ended() }
    }
}
