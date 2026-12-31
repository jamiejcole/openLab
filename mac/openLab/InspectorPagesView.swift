// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The inspector's tab view. A page it leaves is hidden where it stands instead of being taken out of the window:
/// taking a page out and putting it back makes every constraint, text size and control in it anew, which was
/// two-thirds of the handling of a Down onto a cue of another kind.
///
/// It keeps the last `kept` pages this way and takes older ones out as any tab view does, since what a hidden page
/// holds is still filled in with each cue. A hidden page draws nothing, takes no clicks, keys or focus, is not in
/// the accessibility tree, and its size asks nothing of the window.
final class InspectorPagesView: NSTabView {
    /// How many hidden pages stay in the window; with 0 every page left is taken out of it.
    var kept = 2
    /// The hidden pages, the one left longest ago first.
    private(set) var hiddenPages: [(page: NSView, pins: [NSLayoutConstraint])] = []

    /// AppKit's own swap of the page shown.
    override func replaceSubview(_ old: NSView, with new: NSView) {
        guard old !== new, old.superview === self else { return super.replaceSubview(old, with: new) }
        if new.superview !== self { addSubview(new) }
        // A page new to the window too: a stack view is made with no frame of its own to follow the tab by.
        bringBack(new)
        hide(old)
    }

    /// A page AppKit puts in or leaves in by another way than the swap above is never left hidden.
    override func selectTabViewItem(_ item: NSTabViewItem?) {
        super.selectTabViewItem(item)
        if let page = selectedTabViewItem?.view, page.isHidden { bringBack(page) }
    }

    private func hide(_ page: NSView) {
        // As taking it out of the window does: nothing in it keeps the keys.
        if let window, let focused = window.firstResponder as? NSView, focused.isDescendant(of: page) {
            window.makeFirstResponder(nil)
        }
        page.isHidden = true
        // It keeps the size it had, so that showing it again lays out little, but may outgrow it: what the next
        // cues put in it must neither break its own constraints nor hold the window to a size.
        page.translatesAutoresizingMaskIntoConstraints = false
        let size = [
            page.widthAnchor.constraint(equalToConstant: bounds.width),
            page.heightAnchor.constraint(equalToConstant: bounds.height),
        ]
        for constraint in size { constraint.priority = NSLayoutConstraint.Priority(999) }
        let pins =
            size + [
                page.leadingAnchor.constraint(equalTo: leadingAnchor), page.topAnchor.constraint(equalTo: topAnchor),
            ]
        NSLayoutConstraint.activate(pins)
        hiddenPages.append((page, pins))
        while hiddenPages.count > kept {
            let oldest = hiddenPages[0].page
            oldest.removeFromSuperview()
            bringBack(oldest)
        }
    }

    private func bringBack(_ page: NSView) {
        if let index = hiddenPages.firstIndex(where: { $0.page === page }) {
            NSLayoutConstraint.deactivate(hiddenPages.remove(at: index).pins)
        }
        page.translatesAutoresizingMaskIntoConstraints = true
        page.autoresizingMask = [.width, .height]
        page.frame = bounds
        page.isHidden = false
    }
}

/// What a page shows, where something has to end when the page is left: a page left waits hidden, so nothing in it
/// hears of leaving the window.
class InspectorPageContent: NSView {
    var onHide: (() -> Void)?

    override func viewDidHide() {
        super.viewDidHide()
        onHide?()
    }
}
