// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit

/// Cue lists in windows of their own (CL-07; QLab 5, manual pp. 97-98): each is another view on this
/// workspace's store. The keys, the Edit menu and GO act on the list of the window that is key.
extension WorkspaceWindowController {
    /// The list window that is key, if one is.
    private var keyListWindow: ListWindowController? {
        let key = keyWindow()
        return listWindows.first { $0.window === key && key != nil }
    }

    /// The cue list the keyboard is in: a list window's own while that window is key, else this window's.
    var keyList: CueListViewController { keyListWindow?.cueList ?? cueList }

    /// The list a GO from `view`'s window fires: the list GO is on (`WorkspaceStore.goList`). An operator who
    /// has come to this window from another one of the workspace's is on the list it shows, so GO goes there
    /// first; in the window they were in already it stays where the engine has put it since. The popped-out
    /// inspector and an effect's window show no list: GO there fires what the GO area names.
    func goTarget(from view: CueListViewController) -> ModelID? {
        let key = keyWindow()
        if goView !== view, !isInspectorWindow(key), !ownsEffectWindow(key) {
            goView = view
            if let id = view.listID { store.goTo(list: id) }
        }
        return store.goList ?? view.listID
    }

    /// One of the workspace's windows has the keys now: GO goes with them, and the GO area says so. A press
    /// on the GO button that brings this window the keys is no such coming: it fires what is written beside it.
    func followKeyWindow(byPressAt event: NSEvent? = NSApp.currentEvent) {
        if isOnGoButton(event) { goView = keyList }
        _ = goTarget(from: keyList)
        syncMasthead()
        tellSelection()
    }

    /// Whether `event` is a press on this window's GO button.
    private func isOnGoButton(_ event: NSEvent?) -> Bool {
        guard let event, event.type == .leftMouseDown, event.window === window else { return false }
        let button = masthead.goButton
        return button.bounds.contains(button.convert(event.locationInWindow, from: nil))
    }

    /// The editor of `keyList`.
    var keyEditor: CueEditor { keyListWindow?.editor ?? editor }

    /// Whether `window` is one of this workspace's list windows.
    func isListWindow(_ window: NSWindow?) -> Bool {
        guard let window else { return false }
        return listWindows.contains { $0.window === window }
    }

    /// Whether `window` shows one of this workspace's cue lists: its own window or a list window. The list's
    /// own keys (a cell to edit, flag, continue mode, `=` and `-`) act only with such a window key.
    func showsCueList(_ window: NSWindow?) -> Bool {
        guard let window else { return false }
        return window === self.window || isListWindow(window)
    }

    /// Whether `window` belongs to this workspace as a window its keys act in: one showing a cue list, the
    /// popped-out inspector (whose waveform takes its own keys there) or an effect's window. GO must not go
    /// dead because one of them is in front.
    func ownsKeys(of window: NSWindow?) -> Bool {
        showsCueList(window) || isInspectorWindow(window) || ownsEffectWindow(window)
    }

    /// Whether `window` is the window of an effect opened from this workspace's inspector.
    func ownsEffectWindow(_ window: NSWindow?) -> Bool { inspector.effectWindows.owns(window) }

    /// Opens `id` in a window of its own (the sidebar's button and list menu), or brings the window that
    /// already shows it forward. Nil for a list the workspace does not have.
    @discardableResult
    func openListWindow(_ id: ModelID, present: Bool = true) -> ListWindowController? {
        guard store.model?.cueLists.contains(where: { $0.id == id }) == true else { return nil }
        if let open = listWindows.first(where: { $0.cueList.listID == id }) {
            if present { open.window?.makeKeyAndOrderFront(nil) }
            return open
        }
        let made = ListWindowController(store: store, list: id)
        wireListWindow(made)
        listWindows.append(made)
        place(made)
        made.workspaceName = titledName
        made.setLocks(showMode: isShowMode, edits: isEditLocked, notes: isNotesLocked, stale: store.isLinkDown)
        showAlwaysAudition(store.alwaysAudition)
        if present { made.window?.makeKeyAndOrderFront(nil) }
        return made
    }

    /// A little below and to the right of the main window, and of the list windows already open.
    private func place(_ made: ListWindowController) {
        guard let window, let new = made.window else { return }
        let step = CGFloat(listWindows.count) * 24
        let top = NSPoint(x: window.frame.minX + 40 + step, y: window.frame.maxY - 40 - step)
        new.setFrameTopLeftPoint(top)
        if let fitted = WindowLayout.fit(
            new.frame, screens: NSScreen.screens.map(\.visibleFrame), minSize: new.minSize)
        {
            new.setFrame(fitted, display: false)
        }
    }

    private func wireListWindow(_ made: ListWindowController) {
        let list = made.cueList
        let editor = made.editor
        made.onBecameKey = { [weak self] in self?.followKeyWindow() }
        made.onClosed = { [weak self] closed in
            guard let self else { return }
            listWindows.removeAll { $0 === closed }
            // A Paste Properties sheet the window held goes with it, as its Cancel, so the next can open.
            if pasteSheetHost === closed.window { pasteSheet?.cancel() }
        }
        list.pasteboard = cuePasteboard
        editor.pasteboard = cuePasteboard
        list.onCommand = { [weak self, weak list] command, cues in
            guard let list else { return }
            self?.onListWindowCommand?(command, cues, list)
        }
        list.onFindMissingFiles = { [weak self] in self?.onRelink?() }
        list.onNotKnown = { [weak self] in self?.onNotKnown?() }
        list.onPasteProperties = { [weak self, weak list] cues in
            self?.promptPasteProperties(onto: cues, in: list?.view.window)
        }
        list.onEditedCueGone = { [weak self] in self?.showNotice(loc("cuelist.edit.cueGone")) }
        editor.notify = { [weak self] message in self?.showNotice(message) }
        editor.isOperatorBusy = { [weak self] in self?.isOperatorBusy ?? false }
        editor.footnote = { [weak self] in self?.quietNotice($0, error: false) }
        editor.refuseTarget = { [weak self] message in self?.showNotice(message) }
        editor.notesNotSaved = { [weak self] notice in self?.showNotesNotice(notice) }
        editor.confirmFinalDelete = { [weak self, weak made] cues in
            await self?.confirmFinalDelete(cues: cues, over: made?.window) ?? false
        }
        list.onFileDrop = { [weak editor, weak list] drop, skipped in
            let shown = list?.listID
            Task {
                switch drop {
                case .replace(let id, let url): await editor?.replaceFile(of: id, with: url)
                case .insert(let urls, let parent, let index):
                    await editor?.addFiles(urls, parent: parent, index: index, skipped: skipped, in: shown)
                }
            }
        }
        list.onChooseFile = { [weak self, weak editor] id in
            guard let self, let cue = store.model?.cue(id), cue.takesFile else { return }
            if store.isRemote { return chooseShowFile(for: cue) }
            guard let url = pickFile(cue.kindType == "video" ? .video : .audio) else { return }
            Task { await editor?.replaceFile(of: id, with: url) }
        }
    }

    /// The list windows go when their workspace does.
    func closeListWindows() {
        for open in listWindows { open.close() }
        listWindows = []
    }
}
