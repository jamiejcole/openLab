// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The sentence a list shows while it has nothing in it: what belongs there and how to add it.
/// It is drawn over the list, centred near its top, and hidden the moment the list has a row.
enum EmptyState {
    /// A label with `text` laid over `host` (a scroll view or any container), `top` points below its
    /// top edge, wrapped within the host's width. Hidden until the caller says the list is empty.
    @MainActor
    static func label(_ text: String, over host: NSView, top: CGFloat, identifier: String) -> NSTextField {
        let label = NSTextField(wrappingLabelWithString: text)
        label.font = .systemFont(ofSize: NSFont.systemFontSize)
        label.textColor = .secondaryLabelColor
        label.alignment = .center
        label.isSelectable = false
        label.isHidden = true
        label.setAccessibilityIdentifier(identifier)
        let layer = Overlay(label: label, top: top)
        host.addSubview(layer)
        layer.follow(host)
        return label
    }

    /// Fills the host, takes no clicks, and places the label by frame so it wraps to the host's whole
    /// width and never depends on the host's own layout pass.
    private final class Overlay: NSView {
        let label: NSTextField
        let top: CGFloat

        init(label: NSTextField, top: CGFloat) {
            self.label = label
            self.top = top
            super.init(frame: .zero)
            addSubview(label)
        }

        required init?(coder: NSCoder) { nil }

        nonisolated override var isFlipped: Bool { true }

        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        override func setFrameSize(_ newSize: NSSize) {
            super.setFrameSize(newSize)
            place()
        }

        nonisolated(unsafe) private var observer: NSObjectProtocol?

        /// A scroll view does not lay out its added views by constraints: the overlay takes the host's
        /// bounds itself, now and whenever the host is resized.
        func follow(_ host: NSView) {
            host.postsFrameChangedNotifications = true
            frame = host.bounds
            place()
            observer = NotificationCenter.default.addObserver(
                forName: NSView.frameDidChangeNotification, object: host, queue: .main
            ) { [weak self, weak host] _ in
                MainActor.assumeIsolated {
                    guard let self, let host else { return }
                    self.frame = host.bounds
                    self.place()
                }
            }
        }

        deinit { observer.map(NotificationCenter.default.removeObserver) }

        func place() {
            let width = max(0, bounds.width - 48)
            label.preferredMaxLayoutWidth = width
            let height = label.cell?.cellSize(forBounds: NSRect(x: 0, y: 0, width: width, height: 10_000)).height ?? 40
            label.frame = NSRect(x: 24, y: top, width: width, height: ceil(height))
        }
    }
}
