// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The workspace windows: one per store (bound or waiting for a reattach), their titles, the
/// launcher shown when none is open, and the key window's controller.
extension AppController {
    // MARK: Windows

    /// A window for every store (bound or waiting for a reattach), made in open order; a store
    /// that left the session takes its window with it.
    func sync() {
        let live = session.orderedStores.map(\.store) + session.detached.map(\.store)
        for store in live where controllers[ObjectIdentifier(store)] == nil {
            let wc = WorkspaceWindowController(store: store)
            wc.onCloseRequest = { [weak self, weak store] in
                guard let self, let store else { return }
                Task { await self.closeWorkspace(store) }
            }
            wc.onGo = { [weak self, weak wc] in
                // The button fires the list the GO area names, wherever the keys are.
                self?.go(store, list: wc?.cueList, target: wc?.standbyList)
            }
            wc.onPauseAll = { [weak self] in self?.run(.pauseAll, on: store) }
            wc.onResumeAll = { [weak self] in self?.run(.resumeAll, on: store) }
            wc.onPanic = { [weak self] in self?.panicNow(and: store) }
            wc.onResetAll = { [weak self] in self?.run(.resetAll, on: store) }
            wc.onCommand = { [weak self, weak wc] command, cues in
                self?.perform(command, on: wc, cues: cues, list: wc?.cueList)
            }
            wc.onListWindowCommand = { [weak self, weak wc] command, cues, list in
                self?.perform(command, on: wc, cues: cues, list: list)
            }
            wc.onCueAction = { [weak self] action in self?.run(action, on: store) }
            wc.inspector.onSend = { [weak self] action, text in self?.run(action, on: store, after: text) }
            wc.onNotKnown = { [weak self] in self?.tellNotKnown(store) }
            wc.onRelink = { [weak self] in Task { await self?.findMissingFiles(on: store) } }
            wc.onShowModeStarted = { [weak self, weak wc] in wc.map { self?.templates.showModeStarted(in: $0) } }
            wc.onManageTemplates = { [weak self] in self?.templates.showManage() }
            wc.onShowTemplates = { [weak self] in self?.templates.settingsPageShown() }
            wc.keyWindow = { [weak self] in self?.keyWindow() }
            wc.showElsewhere = { [weak self, weak wc] in
                self?.controllers.values.contains { $0 !== wc && $0.isShowMode } ?? false
            }
            wc.otherWorkspaces = { [weak self, weak wc] in
                guard let self else { return [] }
                return self.allWindows.filter { $0 !== wc && !$0.store.isRemote }.map {
                    SettingsSource(name: $0.workspaceName, store: $0.store)
                }
            }
            controllers[ObjectIdentifier(store)] = wc
            // The edited dot follows the store's own document state: the engine's workspace list can
            // publish before this window exists (a recovered autosave arrives dirty), and the list
            // alone then never sets it.
            editedSubs[ObjectIdentifier(store)] = store.$document.sink { [weak wc] document in
                if let document { MainActor.assumeIsolated { wc?.window?.isDocumentEdited = document.dirty } }
            }
            if !store.isRemote { watchOverride(of: store) }
            watchSharing(of: store)
            watchTimecode(of: store)
            watchShowHold(of: store)
            wc.updateStrip.onChoice = { [weak self] in self?.updates.chosen($0) }
            wc.show(update: updates.notice?.version)
            wc.onShowTimecodeStatus = { [weak self] in self?.showTimecodeStatus() }
            // Hotkey warnings are logged when the settings arrive, not at the first key press.
            _ = keys(for: store)
            // Only model changes can move keys (runtime ticks must not walk every cue).
            keySubs[ObjectIdentifier(store)] = store.changes.sink { [weak self] change in
                switch change {
                case .reset, .model: MainActor.assumeIsolated { _ = self?.keys(for: store) }
                case .runtime, .progress, .waits, .shownTimes, .notices: break
                }
            }
            let doc = session.doc(of: store)
            let listed = session.workspaces.first { $0.doc == doc }
            if let listed {
                wc.workspaceName = listed.name
            } else if store.isRemote, let doc, store.model != nil {
                wc.workspaceName = session.info(of: store, doc: doc).name
            }
            // The path of a file just opened is known before the engine's list names it: the layout
            // is applied now, before the window is shown, so it never jumps under the operator.
            if let path = doc.flatMap({ session.takeOpenedPath($0) }) ?? listed?.path, let defaults = layoutDefaults {
                wc.restoreLayout(from: WindowLayoutStore(defaults: defaults), path: path)
            }
            #if DEBUG
                if let size = EngineMode.testWindowSize() { wc.placeForTest(size) }
            #endif
            show(wc)
            if !previousRunAnnounced, !store.isRemote {
                previousRunAnnounced = true
                Task { await announcePreviousRun(on: store) }
            }
        }
        let liveIDs = Set(live.map(ObjectIdentifier.init))
        for id in controllers.keys where !liveIDs.contains(id) { dropWindow(id) }
        // Another computer's stages are on its own displays: nothing here stands in for them.
        backstop.follow(live.filter { !$0.isRemote }, waiting: Set(session.detached.map { ObjectIdentifier($0.store) }))
        showLauncherIfNoWindows()
    }

    func dropWindow(_ id: ObjectIdentifier) {
        openCueWaits.removeValue(forKey: id)?.cancel()
        guard let wc = controllers.removeValue(forKey: id) else { return }
        keyCache[id] = nil
        keySubs[id] = nil
        editedSubs[id] = nil
        statusSubs[id] = nil
        timecodeSubs[id] = nil
        sharingSubs[id] = nil
        dropShowHold(of: id)
        mediaCopyFollowers[id] = nil
        templates.workspaceClosed(wc)
        wc.window?.close()
        syncOverridePanel()
        syncTimecodeStatus()
    }

    func updateTitles(_ list: [WorkspaceInfo]) {
        for info in list {
            guard let wc = windows[info.doc], let window = wc.window else { continue }
            wc.workspaceName = info.name
            window.isDocumentEdited = info.dirty
            // A file named after the window is up (a new workspace saved, Save As): the layout on
            // screen moves to it as it is; nothing is applied to a window the operator has.
            if let path = info.path, let defaults = layoutDefaults {
                wc.bindLayout(to: WindowLayoutStore(defaults: defaults), path: path)
            }
        }
    }

    /// Fronts (creating nothing) the window of `doc` and hides the launcher.
    func show(_ doc: ModelID) {
        guard let wc = windows[doc] else { return }
        show(wc)
    }

    private func show(_ wc: WorkspaceWindowController) {
        guard let window = wc.window else { return }
        // A show on another computer that arrives while one here is in Show Mode takes no keys from it.
        if wc.store.isRemote, controllers.values.contains(where: { $0 !== wc && $0.isShowMode && !$0.store.isRemote }) {
            window.orderBack(nil)
            return
        }
        if window.isMiniaturized { window.deminiaturize(nil) }
        window.makeKeyAndOrderFront(nil)
        launcher.window?.orderOut(nil)
        launcher.showNotice(nil)
    }

    private var hasWorkspaceWindow: Bool {
        controllers.values.contains { $0.window?.isVisible == true || $0.window?.isMiniaturized == true }
    }

    func showLauncherIfNoWindows() {
        if !hasWorkspaceWindow, !launching { showLauncher() }
    }

    func showLauncher() {
        // A missing-file notice is about the list it was raised on; why a launch opened nothing stays.
        launcher.clearMissingNotice()
        reloadLauncher()
        launcher.window?.makeKeyAndOrderFront(nil)
        Task { await templates.refresh() }
    }

    /// Dock click with nothing on screen: bring back a minimised workspace, else the launcher.
    func reopen() {
        if let wc = allWindows.first(where: { $0.window?.isMiniaturized == true }) {
            show(wc)
        } else if !hasWorkspaceWindow {
            showLauncher()
        }
    }

    func closeAllWindows() {
        for wait in openCueWaits.values { wait.cancel() }
        openCueWaits = [:]
        for wc in controllers.values { wc.window?.close() }
        launcher.window?.close()
        existingConnectWindow?.window?.close()
        overrides.panel?.close()
        templates.closeAll()
    }

    /// A click on the app's black over a stage's display: the app comes forward and the frontmost
    /// workspace window takes the keys (a key window of the app's own, a panel or an alert, keeps
    /// them), so Esc then panics.
    func comeForward() {
        if #available(macOS 14.0, *) { NSApp.activate() } else { NSApp.activate(ignoringOtherApps: true) }
        if keyWindow() != nil { return }
        let ours = Set(controllers.values.compactMap { $0.window.map(ObjectIdentifier.init) })
        NSApp.orderedWindows.first { ours.contains(ObjectIdentifier($0)) }?.makeKeyAndOrderFront(nil)
    }

    // MARK: Front-window routing

    /// The workspace whose window has the keys, or a popover on it. A sheet keeps its keys.
    var frontController: WorkspaceWindowController? {
        guard let windows = keyWindow()?.withHosts(sheets: false) else { return nil }
        return controllers.values.first { wc in windows.contains { wc.ownsKeys(of: $0) } }
    }

    /// The workspace whose window (an effect's included) or settings window (or a stage or route editor of it) is key:
    /// Edit > Undo and Redo act on its edits, so a change made in the settings window is undone
    /// from there.
    var undoController: WorkspaceWindowController? {
        guard let key = keyWindow() else { return nil }
        return controllers.values.first {
            $0.ownsKeys(of: key) || $0.existingSettingsWindow?.owns(key) == true
        }
    }
}

/// DX-04: crash reports and the engine's note that the last run did not end cleanly.
extension AppController {
    /// The engine's own crash folder, and macOS's for aborts and signals the engine cannot catch.
    static func defaultCrashFolders() -> [URL] {
        let logs = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs")
        return [
            logs.appendingPathComponent("openLab/Crashes", isDirectory: true),
            logs.appendingPathComponent("DiagnosticReports", isDirectory: true),
        ]
    }

    /// The front workspace's file, when it was saved. Not looked at: this runs in menu validation,
    /// which AppKit does on most key presses, and a stat on a stalled share would hold up GO and Esc.
    private var frontWorkspaceURL: URL? {
        // Another computer's file is not here.
        guard let store = frontController?.store, !store.isRemote else { return nil }
        return store.document?.path.map { URL(fileURLWithPath: $0) }
    }

    var canShowFrontWorkspaceInFinder: Bool { frontWorkspaceURL != nil }

    /// File > Show Workspace in Finder: looks for the file off the main thread, and says so when it
    /// is gone or the volume does not answer.
    func showFrontWorkspaceInFinder() {
        guard let url = frontWorkspaceURL else { return }
        fileReach.look(for: [url]) { [weak self] outcome in
            guard let self else { return }
            switch outcome {
            case .found(let found): revealInFinder([found])
            case .missing: gatedAlerts.showInfo(String(format: loc("showInFinder.missing"), url.lastPathComponent))
            case .unreachable:
                gatedAlerts.showInfo(String(format: loc("showInFinder.unreachable"), url.lastPathComponent))
            }
        }
    }

    /// Help > Licences: opens the licence and the third-party notices the app carries in its bundle (the
    /// disk image does not hold them); says so when the bundle lacks them.
    func showLicences() {
        let urls = [("LICENSE", nil), ("THIRD-PARTY-NOTICES", "txt")].compactMap {
            licenceBundle.url(forResource: $0.0, withExtension: $0.1)
        }
        if urls.count == 2 { openLicences(urls) } else { gatedAlerts.showInfo(loc("licences.missing")) }
    }

    /// Shows the crash folders that exist in Finder, so a report can be attached by hand; says so
    /// when there are none.
    func revealCrashReports() {
        let existing = crashFolders().filter {
            var isDirectory: ObjCBool = false
            return FileManager.default.fileExists(atPath: $0.path, isDirectory: &isDirectory) && isDirectory.boolValue
        }
        if existing.isEmpty { gatedAlerts.showInfo(loc("crash.none")) } else { revealInFinder(existing) }
    }

    /// The engine logs "previous run ended without a clean shutdown" at its start (kind `engine`,
    /// `warn`). Said in the footer of the first window, not in an alert: a show may
    /// be about to run. The record itself stays in the log window.
    func announcePreviousRun(on store: WorkspaceStore) async {
        guard case .success(let tail) = await store.logTail(),
            tail.entries.contains(where: {
                $0.kind == "engine" && $0.message.hasPrefix("previous run ended without a clean shutdown")
            })
        else { return }
        controllers[ObjectIdentifier(store)]?.footer.showNotice(loc("crash.previousRun"))
    }
}
