// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The main inspector popped out of the workspace window into a window of its own (QLab 5, manual pp. 124,
/// 131). It holds the workspace's one `InspectorViewController`, moved here: the same tabs, the same
/// selection and edits, no second inspector. The title names the workspace and the selected cue; the
/// footer's left side counts the selected cues. Closing the window pops the inspector back in.
@MainActor
final class InspectorWindowController: NSWindowController, NSWindowDelegate {
    let store: WorkspaceStore
    let inspector: InspectorViewController
    let countLabel = NSTextField(labelWithString: "")
    /// The workspace's name, which leads the title.
    var workspaceName = "" { didSet { refresh() } }
    /// The user closed the window: the inspector goes back into the workspace window.
    var onPopIn: (() -> Void)?
    private var sub: AnyCancellable?
    private var closingForWorkspace = false

    static let footerHeight: CGFloat = 28
    static let leastContentSize = NSSize(
        width: WorkspaceWindowController.minWindowWidth,
        height: WorkspaceWindowController.minInspectorHeight + footerHeight)

    init(store: WorkspaceStore, inspector: InspectorViewController, size: NSSize) {
        self.store = store
        self.inspector = inspector
        let window = WorkspaceWindow(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
        window.identifier = NSUserInterfaceItemIdentifier(AX.inspectorWindow)
        window.isReleasedWhenClosed = false
        // The docked inspector's least size: as wide as the least workspace window, which it spans, and its least
        // height, so every tab draws inside it as it does docked.
        window.contentMinSize = Self.leastContentSize
        super.init(window: window)
        window.delegate = self
        window.contentView = buildContent()
        sub = store.changes.sink { [weak self] change in
            switch change {
            case .reset, .model: MainActor.assumeIsolated { self?.refresh() }
            default: break
            }
        }
        refresh()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    private func buildContent() -> NSView {
        countLabel.setAX(AX.inspectorWindowCount)
        countLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        countLabel.textColor = .secondaryLabelColor
        let footer = NSStackView(views: [countLabel, NSView()])
        footer.orientation = .horizontal
        footer.edgeInsets = NSEdgeInsets(top: 0, left: 12, bottom: 0, right: 12)
        footer.heightAnchor.constraint(equalToConstant: Self.footerHeight).isActive = true
        let stack = NSStackView(views: [inspector.view, footer])
        stack.orientation = .vertical
        stack.spacing = 0
        stack.distribution = .fill
        for v in [inspector.view, footer] { v.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true }
        footer.setContentHuggingPriority(.required, for: .vertical)
        footer.setContentCompressionResistancePriority(.required, for: .vertical)
        inspector.view.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        return stack
    }

    /// The title (the workspace and the selected cue) and the count of selected cues follow the selection and the model.
    func refresh() {
        let ids = inspector.selection
        let shown = ids.count == 1 ? ids.first.flatMap { store.model?.cue($0) } : nil
        let cueName = shown.map { $0.shownName(lookup: { [store] in store.model?.targetCue($0) }) }
        if ids.count > 1 {
            window?.title = String(format: loc("inspector.window.title.cues"), workspaceName, ids.count)
        } else if let cueName, !cueName.isEmpty {
            window?.title = String(format: loc("window.main.title.list"), workspaceName, cueName)
        } else {
            window?.title = workspaceName
        }
        switch ids.count {
        case 0: countLabel.stringValue = loc("inspector.window.cues.none")
        case 1: countLabel.stringValue = loc("inspector.window.cues.one")
        default: countLabel.stringValue = String(format: loc("inspector.window.cues.many"), ids.count)
        }
    }

    /// Puts the window on screen with no box holding the caret: ordering it in gives the first one the caret,
    /// which would take GO's key from the cue list.
    func show() {
        guard let window, !window.isVisible else { return }
        window.orderFront(nil)
        window.makeFirstResponder(nil)
    }

    /// Takes the inspector's view out of this window (it is going back into the workspace window).
    func releaseInspector() {
        inspector.view.removeFromSuperview()
        closingForWorkspace = true
        window?.close()
    }

    /// The workspace is closing: the window goes with it, and the inspector with it.
    func closeWithWorkspace() {
        closingForWorkspace = true
        window?.close()
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        if closingForWorkspace { return true }
        onPopIn?()
        return false
    }
}
