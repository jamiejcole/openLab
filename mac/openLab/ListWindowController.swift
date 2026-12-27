// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// A cue list in a window of its own (QLab 5, manual pp. 97-98, 133-134): the list with its own selection
/// and scroll position, no toolbar and no inspector, and a footer that holds only a menu to choose which
/// list the window shows (and the words SHOW MODE while the workspace is in it). It is another view on
/// the workspace's store: GO, edits and Show Mode are the workspace's, and it closes with its main window.
@MainActor
final class ListWindowController: NSWindowController, NSWindowDelegate {
    let store: WorkspaceStore
    let cueList: CueListViewController
    let editor: CueEditor
    let picker = NSPopUpButton(frame: .zero, pullsDown: false)
    let showModeLabel = NSTextField(labelWithString: loc("listWindow.showMode"))
    /// The workspace footer's words while always audition is on: this window's GO key auditions too.
    let auditionLabel = NSTextField(labelWithString: "")
    /// Names the list GO fires while that is not the one shown here; hidden while it is.
    let goLabel = NSTextField(labelWithString: "")
    /// The window has the keys now: its list is where the operator is.
    var onBecameKey: (() -> Void)?
    /// The window was closed by the user (the main window forgets it).
    var onClosed: ((ListWindowController) -> Void)?
    /// The workspace's name, which leads the title.
    var workspaceName = "" { didSet { refresh() } }
    private var shownLists: [(id: ModelID, name: String)] = []
    private(set) var isShowMode = false
    /// No edits now: Show Mode, or what another computer's show leaves out (`WorkspaceWindowController.applyLocks`).
    private(set) var isEditLocked = false
    private(set) var isNotesLocked = false
    /// Why something was refused in another computer's show, cleared by the next press or key that is not.
    let refusalLabel = NSTextField(labelWithString: "")
    /// What that refusal rests on (`WorkspaceStore.stillHolds`).
    private(set) var refusalCode: ErrorCode?

    static let footerHeight: CGFloat = 28
    static let minSize = NSSize(width: 480, height: 200)

    init(store: WorkspaceStore, list: ModelID) {
        self.store = store
        cueList = CueListViewController(store: store)
        editor = CueEditor(store: store, cueList: cueList)
        cueList.editor = editor
        let window = WorkspaceWindow(
            contentRect: NSRect(x: 0, y: 0, width: 760, height: 480),
            styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
        window.identifier = NSUserInterfaceItemIdentifier(AX.listWindow)
        window.isReleasedWhenClosed = false
        window.minSize = Self.minSize
        window.keyTarget = cueList.outlineView
        super.init(window: window)
        window.delegate = self
        window.contentView = buildContent()
        // This window has no toolbar to add a cue from.
        cueList.emptyLabel?.stringValue = loc("cuelist.empty.window")
        window.initialFirstResponder = cueList.outlineView
        // Making the window is not going to its list: that comes with its keys (`windowDidBecomeKey`).
        cueList.showList(list, takingGo: false)
        cueList.onModelApplied = { [weak self] in self?.refresh() }
        editor.isLocked = { [weak self] in self?.isEditLocked ?? true }
        editor.isNotesLocked = { [weak self] in self?.isNotesLocked ?? true }
        // Typed edits are committed where they are made; this window holds no other.
        editor.commitPending = { [weak self] in
            guard let edit = self?.cueList.takeCellEdit() else { return true }
            return await self?.editor.setCell(edit.column, of: edit.id, text: edit.text) ?? true
        }
        cueList.onMove = { [weak self] ids, parent, index in
            Task { await self?.editor.move(ids, to: parent, at: index) }
        }
        cueList.onCopy = { [weak self] ids, parent, index in
            let list = self?.cueList.listID
            Task { await self?.editor.copy(ids, to: parent, at: index, in: list) }
        }
        cueList.onDropTarget = { [weak self] cues, target in
            Task { await self?.editor.setTarget(of: cues, to: target) }
        }
        cueList.onEditCell = { [weak self] id, column, text in
            _ = await self?.editor.setCell(column, of: id, text: text)
        }
        cueList.onSetContinue = { [weak self] id, mode in Task { await self?.editor.setContinue(of: id, to: mode) } }
        cueList.onKindDrop = { [weak self] kind, parent, index in
            let (cues, list) = (self?.cueList.selectedIDs(), self?.cueList.listID)
            Task { await self?.editor.add(kind, after: cues, at: (parent, index), in: list) }
        }
        refresh()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    private func buildContent() -> NSView {
        picker.setAX(AX.listWindowPicker, label: loc("listWindow.picker"))
        picker.controlSize = .small
        picker.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        picker.target = self
        picker.action = #selector(pickerChanged)
        showModeLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
        showModeLabel.setAX(AX.listWindowShowMode)
        showModeLabel.isHidden = true
        auditionLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
        auditionLabel.textColor = MarkColour.audition
        auditionLabel.lineBreakMode = .byTruncatingTail
        auditionLabel.setAX(AX.listWindowAudition)
        auditionLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(3), for: .horizontal)
        auditionLabel.isHidden = true
        refusalLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        refusalLabel.textColor = .systemRed
        refusalLabel.lineBreakMode = .byTruncatingTail
        refusalLabel.setAX("list-window-refusal")
        refusalLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        goLabel.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
        goLabel.textColor = MarkColour.caution
        goLabel.lineBreakMode = .byTruncatingTail
        // Of the two a refusal is cut first: it goes by itself, and the strip has it too.
        goLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(2), for: .horizontal)
        goLabel.setAX("list-window-go-list")
        goLabel.isHidden = true
        let footer = NSStackView(views: [picker, goLabel, NSView(), refusalLabel, auditionLabel, showModeLabel])
        footer.orientation = .horizontal
        footer.spacing = 8
        footer.edgeInsets = NSEdgeInsets(top: 0, left: 8, bottom: 0, right: 8)
        footer.heightAnchor.constraint(equalToConstant: Self.footerHeight).isActive = true
        let stack = NSStackView(views: [cueList.view, footer])
        stack.orientation = .vertical
        stack.spacing = 0
        stack.distribution = .fill
        for v in [cueList.view, footer] { v.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true }
        cueList.view.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        footer.setContentHuggingPriority(.required, for: .vertical)
        footer.setContentCompressionResistancePriority(.required, for: .vertical)
        cueList.view.heightAnchor.constraint(greaterThanOrEqualToConstant: WorkspaceWindowController.minCueListHeight)
            .isActive = true
        return stack
    }

    /// The window and the menu follow the model: the title names the workspace and the list shown, and the
    /// menu holds the lists as they are now.
    private func refresh() {
        let lists = (store.model?.cueLists ?? []).map { (id: $0.id, name: $0.name) }
        let shown = cueList.listID
        if lists.map(\.id) != shownLists.map(\.id) || lists.map(\.name) != shownLists.map(\.name) {
            shownLists = lists
            picker.removeAllItems()
            for list in lists {
                picker.addItem(withTitle: list.name)
                picker.lastItem?.representedObject = list.id.raw
            }
        }
        if let shown, let index = lists.firstIndex(where: { $0.id == shown }) { picker.selectItem(at: index) }
        let name = lists.first { $0.id == shown }?.name
        let titled = name.map { String(format: loc("window.main.title.list"), workspaceName, $0) } ?? workspaceName
        window?.title = isShowMode ? String(format: loc("window.main.title.showMode"), titled) : titled
        syncGoLabel()
    }

    @objc private func pickerChanged() {
        guard let raw = picker.selectedItem?.representedObject as? String else { return }
        cueList.showList(ModelID(raw))
        refresh()
    }

    /// Always audition's words, nil while it is off.
    func showAudition(_ text: String?) {
        auditionLabel.stringValue = text ?? ""
        auditionLabel.toolTip = text
        auditionLabel.isHidden = text == nil
    }

    /// The words that say where GO goes while it is not this window's list; none over a cart, whose GO starts
    /// the selected tiles.
    func syncGoLabel() {
        let elsewhere = cueList.showsCart ? nil : store.goListName(notShown: cueList.listID)
        goLabel.stringValue = elsewhere.map { String(format: loc("go.elsewhere"), $0) } ?? ""
        goLabel.toolTip = elsewhere
        goLabel.isHidden = elsewhere == nil
        cueList.syncPointer()
    }

    func windowDidBecomeKey(_ notification: Notification) { onBecameKey?() }

    /// Show Mode is entered or left by the workspace, or another computer's show allows other things than
    /// before: the list takes the edits left to it, and the footer names Show Mode.
    func setLocks(showMode: Bool, edits: Bool, notes: Bool, stale: Bool) {
        isShowMode = showMode
        isEditLocked = edits
        isNotesLocked = notes
        cueList.areNotesLocked = notes
        cueList.isEditLocked = edits
        cueList.isStale = stale
        showModeLabel.isHidden = !showMode
        refresh()
    }

    /// Why something was not done in another computer's show; empty: nothing to say.
    func showRefusal(_ text: String, code: ErrorCode? = nil) {
        refusalLabel.stringValue = text
        refusalCode = code
        refusalLabel.toolTip = text.isEmpty ? nil : text
    }

    func windowWillClose(_ notification: Notification) {
        if let window, let sheet = window.attachedSheet { window.endSheet(sheet, returnCode: .cancel) }
        onClosed?(self)
    }
}
