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
        label.translatesAutoresizingMaskIntoConstraints = false
        label.setAccessibilityIdentifier(identifier)
        host.addSubview(label)
        NSLayoutConstraint.activate([
            label.topAnchor.constraint(equalTo: host.topAnchor, constant: top),
            label.leadingAnchor.constraint(equalTo: host.leadingAnchor, constant: 24),
            label.trailingAnchor.constraint(equalTo: host.trailingAnchor, constant: -24),
        ])
        return label
    }
}
