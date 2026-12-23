// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// The main inspector popped out into a window of its own and back in (QLab 5, manual pp. 124, 131). The
/// inspector view controller is the same one: it moves between the window's split and the inspector window.
extension WorkspaceWindowController {
    var isInspectorPoppedOut: Bool { inspectorWindow != nil }

    /// Whether `window` is this workspace's popped-out inspector.
    func isInspectorWindow(_ window: NSWindow?) -> Bool {
        guard let window, let popped = inspectorWindow else { return false }
        return popped.window === window
    }

    /// The button at the right of the inspector's tab bar.
    func toggleInspectorPop() {
        if isInspectorPoppedOut { popInInspector() } else { popOutInspector() }
    }

    /// The inspector leaves the window and opens in its own, showing the same tab; the cue list takes the room.
    func popOutInspector(present: Bool = true) {
        guard inspectorWindow == nil, !isShowMode, let window else { return }
        let docked = inspector.view.frame.height
        let height = (docked > 0 ? docked : inspectorHeightConstraint?.constant ?? Self.defaultInspectorHeight)
        inspector.endGestures()
        verticalSplit.removeArrangedSubview(inspector.view)
        inspector.view.removeFromSuperview()
        inspector.view.isHidden = false
        let size = NSSize(
            width: min(max(window.frame.width * 0.75, InspectorWindowController.leastContentSize.width), 1200),
            height: height + InspectorWindowController.footerHeight)
        let popped = InspectorWindowController(store: store, inspector: inspector, size: size)
        popped.workspaceName = workspaceName
        popped.onPopIn = { [weak self] in self?.popInInspector() }
        if let target = popped.window as? WorkspaceWindow {
            target.onPress = { [weak inspector, weak cueList] down in
                if down { inspector?.endGestures() }
                cueList?.setFollowHold(.press, down)
            }
        }
        popped.window?.appearance = window.appearance
        let top = NSPoint(x: window.frame.minX + 60, y: window.frame.minY + height + 60)
        popped.window?.setFrameTopLeftPoint(top)
        if let new = popped.window,
            let fitted = WindowLayout.fit(
                new.frame, screens: NSScreen.screens.map(\.visibleFrame), minSize: new.minSize)
        {
            new.setFrame(fitted, display: false)
        }
        inspectorWindow = popped
        inspector.setPoppedOut(true)
        window.contentView?.layoutSubtreeIfNeeded()
        if present { popped.window?.orderFront(nil) }
        // Ordering it in gives its first box the caret, which would take GO's key from the cue list.
        popped.window?.makeFirstResponder(nil)
        footer.toggles[.inspector]?.state = .on
        // The keys go to the cue list, as when the inspector's own field lost the focus.
        if let held = window.firstResponder as? NSView, held.window !== window { _ = window.makeFirstResponder(nil) }
    }

    /// The inspector returns under the list at the height and on the tab it had; the separate window is gone.
    func popInInspector() {
        guard let popped = inspectorWindow else { return }
        inspectorWindow = nil
        popped.releaseInspector()
        inspector.setPoppedOut(false)
        verticalSplit.addArrangedSubview(inspector.view)
        verticalSplit.setHoldingPriority(NSLayoutConstraint.Priority(251), forSubviewAt: 1)
        show(.inspector, isShowMode ? false : wanted[.inspector] ?? LayoutArea.inspector.shownByDefault)
        pendingInspectorHeight = inspectorHeightConstraint?.constant
        if isVisible(.inspector) { applyPendingSplit(.inspector) }
        window?.contentView?.layoutSubtreeIfNeeded()
        saveLayout()
    }

    /// The window goes with its workspace.
    func closeInspectorWindow() {
        guard let popped = inspectorWindow else { return }
        inspectorWindow = nil
        popped.closeWithWorkspace()
    }
}
