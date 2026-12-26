// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine
import UniformTypeIdentifiers

/// The app-level owner of the windows: one `WorkspaceWindowController`
/// per workspace the session holds, each given only its own store, plus the launcher shown when
/// none is open. It also runs File New/Open, the close and quit flows and the front-window
/// routing. No NSDocument.
@MainActor
final class AppController {
    let session: EngineSession
    /// One window per store, kept by the store (not its doc id): a window outlives an engine
    /// restart, where its store is rebound to another doc id.
    var controllers: [ObjectIdentifier: WorkspaceWindowController] = [:]
    /// The windows of the bound workspaces, by doc id.
    var windows: [ModelID: WorkspaceWindowController] {
        var out: [ModelID: WorkspaceWindowController] = [:]
        for (doc, store) in session.orderedStores { out[doc] = controllers[ObjectIdentifier(store)] }
        return out
    }
    /// Every workspace window, bound or waiting to be reattached, in open order.
    var allWindows: [WorkspaceWindowController] {
        (session.orderedStores.map(\.store) + session.detached.map(\.store)).compactMap {
            controllers[ObjectIdentifier($0)]
        }
    }
    let launcher = LauncherWindowController()
    private(set) lazy var templates = TemplateCenter(app: self)
    /// The Override Controls panel and what feeds it (`AppController+Overrides`).
    let overrides = OutputOverridesPanel()
    /// VID-12: black on the output displays of keep-black stages while no stage host draws them.
    let backstop: BlackBackstop
    var statusSubs: [ObjectIdentifier: AnyCancellable] = [:]
    /// The Timecode Status window and what feeds it (`AppController+TimecodeStatus`).
    let timecodeStatus = TimecodeStatusWindowController()
    var timecodeSubs: [ObjectIdentifier: AnyCancellable] = [:]
    /// When each Timecode cue now sending was first seen running (`TimecodeInputOrder`), by row id.
    var outgoingSince: [String: UInt64] = [:]

    /// What each open workspace has to do with the system's hold, by its store, what follows it, what is asked for
    /// now, and of whom (`ShowHold`; nil: of no one).
    var shows: [ObjectIdentifier: ShowHold.Show] = [:]
    var showSubs: [ObjectIdentifier: [AnyCancellable]] = [:]
    var showHold = ShowHold()
    var showHoldSystem: ShowHoldSystem?

    /// This Mac's desktop pictures (nil: left alone, their menu items off), and the change asked for last.
    var desktop: DesktopBlackout?
    var desktopChange: Task<Void, Never>?

    /// The Connect to Show window, and the alert saying why another computer's show closed, with how it
    /// is put on screen (a seam) (`AppController+Collaboration`).
    var existingConnectWindow: ConnectWindowController?
    /// Tells that window when the operator of a show computer is asked.
    var joinWaitsSub: AnyCancellable?
    var endedAlert: FloatingAlert?
    var presentEnded: @MainActor (NSWindow) -> Void = { $0.orderFrontRegardless() }
    var sharingSubs: [ObjectIdentifier: AnyCancellable] = [:]

    /// Whether a newer openLab is out (`UpdateCheck`), and the window somebody asked for: what it says, and how it
    /// is put on screen (a seam).
    let updates: UpdateCheck
    var updateAlert: FloatingAlert?
    var shownUpdate: UpdateCheck.Says?
    var presentUpdate: @MainActor (NSWindow) -> Void = { $0.orderFrontRegardless() }

    // Seams for tests (no modal loops, no panels, no real recents list or key window).
    /// The questions the app asks; each stands the stage on the display with the menu bar back
    /// while it is up (`StandingBackAlerts`).
    var alerts: WorkspaceAlerts {
        get { StandingBackAlerts(base: askedBy) }
        set { askedBy = newValue }
    }
    private var askedBy: WorkspaceAlerts = AppKitAlerts()
    /// The engine watch's clock (a seam: tests move it by hand), its loop, and whether its last ask
    /// is still unanswered (`AppController+StandBack`).
    var engineWatchScheduler: Scheduler = SystemScheduler()
    var engineWatch: Task<Void, Never>?
    var engineAsked = false
    /// `set_stand_back` sends so far, the wait for the latest off's answer, and that wait's clock
    /// (a seam: tests move it by hand) (`AppController+StandBack`).
    var standBackSends: UInt64 = 0
    var standBackWait: Task<Void, Never>?
    var standBackScheduler: Scheduler = SystemScheduler()
    /// `alerts` for errors and notices: with a window in Show Mode they become a log record and a
    /// footer line on that window instead of a modal (NFR-10). Confirmations are not gated.
    var gatedAlerts: WorkspaceAlerts {
        ShowModeGatedAlerts(base: alerts) { [weak self] message, error in
            self?.divertToShowModeWindows(message, error: error) ?? false
        }
    }

    private func divertToShowModeWindows(_ message: String, error: Bool) -> Bool {
        let live = controllers.values.filter(\.isShowMode)
        for c in live { c.quietNotice(message, error: error) }
        return !live.isEmpty
    }

    /// An error about one workspace (`store`). A Show Mode window gets it as a log record and a
    /// footer line; another window gets it where it belongs (the usual alert, or a sheet on that
    /// window when a different one is in Show Mode, which a sheet cannot block). With no window
    /// to name, Show Mode windows' footers carry it (`gatedAlerts`).
    func raise(_ message: String, from store: WorkspaceStore) {
        guard let c = controllers[ObjectIdentifier(store)] else { return gatedAlerts.showError(message) }
        // The footer and the log are one line each; an alert keeps its headline and its next step apart.
        let line = FailureText.oneLine(message)
        if c.isShowMode {
            c.quietNotice(line, error: true)
        } else if controllers.values.contains(where: \.isShowMode) {
            _ = store.receive(.log(.error, line))
            c.showNotice(line)
        } else {
            _ = store.receive(.log(.error, line))
            alerts.showError(message)
        }
    }

    var pickOpenURL: @MainActor () -> URL? = AppController.openPanel
    /// The `.qlab5` file to make a new workspace from (nil: cancelled).
    var pickQlabURL: @MainActor () -> URL? = AppController.qlabPanel
    /// The operator's answers to the QLab import steps (nil: cancelled).
    var chooseQlabImport: @MainActor (QlabReport, [DeviceEntry], [StageDisplay]) -> QlabImportChoice? =
        AppController.runQlabImport
    /// The notes sheet after the converted workspace opened.
    lazy var showQlabNotes: @MainActor (QlabNotesInfo) -> Void = { [unowned self] in self.runQlabNotes($0) }
    /// The folder to search for missing media (nil: cancelled).
    var pickFolderURL: @MainActor () -> URL? = AppController.folderPanel
    /// Where to save a show and whether into a new show folder with its media (nil: cancelled). The
    /// name suggested, and whether the folder choice starts chosen.
    var pickSaveURL: @MainActor (String, Bool) -> SaveTarget? = AppController.savePanel
    var noteRecent: @MainActor (URL) -> Void = { NSDocumentController.shared.noteNewRecentDocumentURL($0) }
    var recentURLs: @MainActor () -> [URL] = { NSDocumentController.shared.recentDocumentURLs }
    /// Whether a recent workspace's file is still there (a seam: tests list files that do not exist).
    var recentExists: @Sendable (URL) -> Bool {
        get { recentChecker.exists }
        set { recentChecker.exists = newValue }
    }
    /// Fills the Open Recent menu again while it is open.
    var recentMenuRefill: (@MainActor () -> Void)?
    /// Looks at the recent workspaces' files off the main thread, for the launcher and Open Recent.
    lazy var recentChecker: RecentChecker = {
        let checker = RecentChecker()
        checker.onChange = { [weak self] in self?.recentsChecked() }
        return checker
    }()
    var forgetRecents: @MainActor () -> Void = { NSDocumentController.shared.clearRecentDocuments(nil) }
    var keyWindow: @MainActor () -> NSWindow? = { NSApp.keyWindow }
    /// The window in front that an alert over the whole app came up over (a seam).
    var mainWindow: @MainActor () -> NSWindow? = { NSApp.mainWindow }
    var beep: @MainActor () -> Void = { NSSound.beep() }
    /// DX-04: the folders holding crash reports, and the Finder reveal of those that exist.
    var crashFolders: @MainActor () -> [URL] = AppController.defaultCrashFolders
    /// Looks for a file a menu action is about to reveal, off the main thread.
    let fileReach = FileReachChecker()
    /// Opens the licence texts (read from the app bundle) in a text viewer. Read-only copies are opened:
    /// a typed key in an editor showing the bundle's own file would change a sealed resource of the app.
    var openLicences: @MainActor ([URL]) -> Void = { bundled in
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("openLab licences", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let urls = bundled.map { source -> URL in
            let copy = dir.appendingPathComponent(source.lastPathComponent)
            try? FileManager.default.removeItem(at: copy)
            guard (try? FileManager.default.copyItem(at: source, to: copy)) != nil else { return source }
            try? FileManager.default.setAttributes([.posixPermissions: 0o444], ofItemAtPath: copy.path)
            return copy
        }
        // The Mac's own app for plain text (TextEdit unless the user chose another); none: show them in Finder.
        if !urls.allSatisfy({ NSWorkspace.shared.open($0) }) {
            NSWorkspace.shared.activateFileViewerSelecting(urls)
        }
    }
    /// Where the licence texts are looked for (the app's own bundle).
    var licenceBundle: Bundle = .main
    var revealInFinder: @MainActor ([URL]) -> Void = { NSWorkspace.shared.activateFileViewerSelecting($0) }
    /// The previous-run record is announced once per app run, at the first window.
    var previousRunAnnounced = false
    /// A text field or text view is being edited: keys that type must stay with it.
    var isTextEditing: @MainActor () -> Bool = { (NSApp.keyWindow?.firstResponder as? NSText)?.isEditable == true }
    /// Per workspace: its `settings.hotkeys` as last read (a change re-reads and warns once).
    /// Entries in the per-workspace key cache (tests: evicted when a workspace closes).
    var keyCacheCount: Int { keyCache.count }
    var keySubs: [ObjectIdentifier: AnyCancellable] = [:]
    /// Per window: follows its store's document state for the edited dot.
    var editedSubs: [ObjectIdentifier: AnyCancellable] = [:]
    var keyCache:
        [ObjectIdentifier: (
            hotkeys: JSONValue?, shadowed: Set<KeyChord>,
            lost: [WorkspaceKey: KeyChord], keys: TransportKeys
        )] =
            [:]
    /// A hotkey recorder has the focus: the key goes to it, not to cues or transport (Esc still panics).
    var isRecordingKey: @MainActor () -> Bool = { NSApp.keyWindow?.firstResponder is HotkeyRecorder }
    /// Menu-bar keys outside the Transport menu; a cue hotkey on one never fires (Cmd-Q stays Quit).
    var menuChords: @MainActor () -> Set<KeyChord> = HotkeyRules.currentMenuChords
    /// Cue hotkeys sent down and not yet up, by key code: their `up` goes out on key release.
    private var heldHotkeys: [UInt16: JSONValue] = [:]
    /// A modal panel or alert is running (cue hotkeys must not reach through it).
    var isModalUp: @MainActor () -> Bool = { NSApp.modalWindow != nil }
    private var resignObserver: Any?
    private var keyUpMonitor: Any?
    /// Key codes of GO presses (Workspace Settings, General: key up before the next GO) whose
    /// key-up has not come yet; a GO key down again meanwhile fires nothing. Cleared when the app
    /// is left, since the release may then go to another app.
    var goKeysDown: Set<UInt16> = []

    var subs: [AnyCancellable] = []
    private var keyMonitor: Any?
    /// How many monitors `installKeyMonitor` has registered (tests: exactly one).
    private(set) var keyMonitorInstalls = 0
    /// Bounds the waits on the quit and save paths (injected so tests never wait in real time).
    let scheduler: Scheduler
    let timeout: Double
    var closing: Set<ModelID> = []
    var quitting = false
    /// The modifier keys held now (a seam: tests hold keys without a keyboard); Control and Option held
    /// while a workspace opens keep its open cue from starting (`AppController+StartCues`).
    var heldModifiers: @MainActor () -> NSEvent.ModifierFlags = { NSEvent.modifierFlags }
    /// The open cues waiting their turn: one question at a time, in the order the workspaces opened,
    /// without holding up the opening of the next.
    var openCueChain: Task<Void, Never>?
    /// Each open workspace's open-cue task, by its store, cancelled when its window goes: a workspace
    /// closed before its show arrived must not stay held by the wait for it.
    var openCueWaits: [ObjectIdentifier: Task<Void, Never>] = [:]
    /// Files asked for with Control and Option held (a double-click at launch waits for the engine).
    var skipOpenCuePaths: Set<String> = []
    /// Control and Option were held as the app started: the workspaces it reopens do not start their cues.
    var skipOpenCuesAtLaunch = false

    /// Ends, at quit, an engine it started that was never reached (nil in tests of the windows).
    let supervisor: EngineSupervisor?

    /// Where the launch choice and the files open at quit are kept; nil: nothing is (tests that
    /// do not look at it).
    let launchDefaults: UserDefaults?
    /// Where windows remember their layout (UI-02); nil: they do not (tests that do not look at it).
    let layoutDefaults: UserDefaults?
    /// The app is starting and has not yet done what the launch choice says: no launcher meanwhile.
    var launching = false
    /// `applyLaunchBehavior` has run: the engine is up and a show file can be opened at once.
    var launchApplied = false
    /// The real app is starting: `applyLaunchBehavior` has not finished. Commands that need the engine
    /// (`afterLaunch`) wait while it is true.
    var awaitingLaunch = false
    /// The recents the launcher last listed, kept with `launchDefaults`: the system list drops a
    /// deleted file, and the launcher hides it and lists it again once the file is back, until the operator clears it.
    var rememberedRecents: [URL] {
        get { launchDefaults?.stringArray(forKey: "launcher-recents")?.map { URL(fileURLWithPath: $0) } ?? memory }
        set {
            memory = newValue
            launchDefaults?.set(newValue.map(\.path), forKey: "launcher-recents")
        }
    }
    private var memory: [URL] = []
    /// A bookmark per remembered path, made while its file existed: it still finds the file after
    /// the file is moved or renamed.
    var recentBookmarks: [String: Data] {
        get { (launchDefaults?.dictionary(forKey: "launcher-recent-bookmarks") as? [String: Data]) ?? bookmarkMemory }
        set {
            bookmarkMemory = newValue
            launchDefaults?.set(newValue, forKey: "launcher-recent-bookmarks")
        }
    }
    private var bookmarkMemory: [String: Data] = [:]
    var launchWaiters: [CheckedContinuation<Void, Never>] = []
    /// Show files asked for before `launchApplied`.
    var filesToOpen: [URL] = []
    /// Files just saved with Save As, by store: the save's reply may overtake the message that gives
    /// the store its new path, and a quit records the open files before that message can arrive.
    var savedAsPaths: [ObjectIdentifier: String] = [:]
    /// A Save As that copies the media waits, by store, for the copy's end to save again.
    var mediaCopyFollowers: [ObjectIdentifier: AnyCancellable] = [:]
    lazy var aboutWindow = AboutWindowController()
    lazy var preferencesWindow: PreferencesWindowController = {
        let window = PreferencesWindowController(
            preferences: launchPreferences, audio: AudioPreferencesModel(client: session.appClient))
        window.onHoldKeysChanged = { [weak self] in self?.syncShowHold() }
        return window
    }()

    init(
        session: EngineSession, supervisor: EngineSupervisor? = nil, scheduler: Scheduler = SystemScheduler(),
        timeout: Double = 5, launchDefaults: UserDefaults? = nil, layoutDefaults: UserDefaults? = nil,
        showHoldSystem: ShowHoldSystem? = nil, desktop: DesktopBlackout? = nil
    ) {
        self.desktop = desktop
        self.showHoldSystem = showHoldSystem
        self.launchDefaults = launchDefaults
        self.layoutDefaults = layoutDefaults
        self.session = session
        self.supervisor = supervisor
        self.scheduler = scheduler
        self.timeout = timeout
        backstop = BlackBackstop(scheduler: scheduler)
        updates = UpdateCheck(preferences: LaunchPreferences(defaults: launchDefaults))
        bindUpdates()
        // A question of the app's up: the stage and the app's black on the display with the menu bar
        // stand back under the app's windows until it is answered (#708).
        StandBack.shared.changed = { [weak self] asking in self?.questionsChanged(asking) }
        backstop.asking = StandBack.shared.isAsking
        backstop.menuBarCoverChanged = { [weak self] covered in self?.watchEngine(covered) }
        // A click on the app's black (it stands in for a stage) brings the workspace window
        // forward with the keys, as a click on a stage does.
        backstop.onClick = { [weak self] in self?.comeForward() }
        subs.append(
            session.$connectionState.removeDuplicates().sink { [weak self] state in
                if state == .connected { self?.sendStandBack() }
            })
        // A key released while the app is inactive never reaches the monitor: forget held keys.
        resignObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didResignActiveNotification, object: nil, queue: .main
        ) { [weak self] _ in  // No trigger_released is sent: a cue is never stopped without an observed key release.
            MainActor.assumeIsolated {
                self?.heldHotkeys = [:]
                self?.goKeysDown.removeAll()
            }
        }
        session.frontStore = { [weak self] in self?.frontController?.store }
        launcher.onNew = { [weak self] in Task { await self?.newWorkspace() } }
        launcher.onOpen = { [weak self] in Task { await self?.openWorkspace() } }
        launcher.onOpenRecent = { [weak self] url in
            guard let self else { return }
            // The disk may have stopped answering since the list was drawn: say so, and leave the launcher up.
            if recentChecker.state(of: url) == .unreachable {
                launcher.showUnreachable(url)
                return
            }
            Task { await self.openWorkspace(url: url) }
        }
        launcher.onForgetRecent = { [weak self] url in self?.forgetRecent(url) }
        launcher.onNewFromTemplate = { [weak self] choice in Task { await self?.templates.open(choice) } }
        launcher.returnTaken = { [weak self] in self?.templates.takesReturn() == true }
        launcher.onManageTemplates = { [weak self] in self?.templates.showManage() }
        launcher.onShowTemplates = { [weak self] in Task { await self?.templates.refresh() } }
        subs.append(
            session.$connectionState.removeDuplicates().receive(on: RunLoop.main).sink { [weak self] _ in
                MainActor.assumeIsolated { self?.templates.connectionChanged() }
            })
        launcher.onConnect = { [weak self] in self?.showConnect() }
        subs.append(session.storesChanged.sink { [weak self] in self?.sync() })
        subs.append(
            session.events.sink { [weak self] event in
                guard case .remoteShowEnded(let doc, let show, let host, let reason) = event else { return }
                self?.remoteShowEnded(doc, show: show, host: host, reason: reason)
            })
        // $workspaces publishes before the property changes: use the delivered value.
        subs.append(session.$workspaces.sink { [weak self] in self?.updateTitles($0) })
    }

    // MARK: Esc

    /// Esc panics every workspace whichever window is key (launcher, a field editor mid-edit), then the event carries on so the editor or alert still handles it.
    func installKeyMonitor() {
        guard keyMonitor == nil else { return }
        keyMonitorInstalls += 1
        // Also fires with an alert up, never blocked by UI. Not with an open or save panel: that runs
        // modally for the whole app and takes Esc as its Cancel, so the next Esc panics.
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            let consumed = MainActor.assumeIsolated { self?.handleKeyDown(event) == nil }
            return consumed ? nil : event
        }
        keyUpMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyUp) { [weak self] event in
            MainActor.assumeIsolated { self?.handleKeyUp(event) }
            return event
        }
    }

    /// The monitor's body, callable from tests. Esc always goes on to the responder. A key-map
    /// chord is taken here (nil: consumed) because a focused table or outline view would otherwise
    /// swallow Space before the menu's key equivalent sees it; a text field being edited keeps its
    /// typing keys (`canPerform`).
    func handleKeyDown(_ event: NSEvent) -> NSEvent? {
        frontController?.endLostGesture()
        if Self.isPanicKey(event) {
            // With the show the keys are in as the key goes down.
            panicNow(and: remoteInFront)
            return event
        }
        guard !isRecordingKey(), let chord = KeyChord(event: event) else { return event }
        let keys = frontKeys
        if let command = keys.command(for: chord), canPerform(command) {
            let isRepeat = event.isARepeat
            // With "key up before the next GO" on, the GO key down again without its release in
            // between (a stuck or doubled key) is taken and fires nothing.
            if command == .go || command == .auditionGo, frontController?.store.isOn(.goNeedsKeyUp) == true {
                if isRepeat || !goKeysDown.insert(event.keyCode).inserted { return nil }
            }
            perform(command, isRepeat: isRepeat)
            return nil
        }
        // The list's own keys (edit a cell, flag, continue mode, `=`/`-`) only while a window showing the
        // list is key (the workspace's own or a list window): with the workspace's status window key, an
        // editor opened behind it would take no typing, and the typing would fall through to GO and the
        // cue hotkeys.
        let key = keyWindow()
        let listWindowKey = frontController?.showsCueList(key) ?? false
        if listWindowKey, beginCellEdit(keys.editKey(for: chord), event: event) { return nil }
        // The Time & Loops waveform's own keys (Shift-I, Shift-O, M, Delete on a chosen fade point)
        // while it has the focus go on to it, before a cue hotkey on the same key; the inspector may be
        // docked or popped out into its own window.
        if frontController?.ownsKeys(of: key) == true,
            (key?.firstResponder as? WaveformView)?.takesKey(event) == true
        {
            return event
        }
        if swallowsDisabledMenuChord(chord) {
            // In another computer's show the key says why it does nothing, when that is the reason.
            if let store = frontController?.store { _ = store.refuses(store.editRefusal) }
            return nil
        }
        if fireCueHotkeys(chord, event: event) { return nil }
        if listWindowKey, moveBySequenceKey(chord, event: event) || expandCollapseKey(chord, event: event) {
            return nil
        }
        return event
    }

    /// `>` opens and `<` closes every group of the list (QLab 5 manual p. 73), with the list focused and no
    /// text being typed; viewing only, so Show Mode keeps it.
    private func expandCollapseKey(_ chord: KeyChord, event: NSEvent) -> Bool {
        guard chord.key == ">" || chord.key == "<", chord.modifiers.subtracting(.shift).isEmpty, !event.isARepeat,
            !isTextEditing(), let list = frontController?.keyList, keyWindow()?.firstResponder === list.outlineView
        else { return false }
        list.setAllGroups(open: chord.key == ">")
        return true
    }

    /// Whether the app's menu says a Command chord is off (an item of its own, greyed by
    /// `validateMenuItem`). Set by the app delegate; nil asks nothing.
    var isDisabledMenuChord: ((KeyChord) -> Bool)?

    /// A Command key of a menu item that is greyed out is taken, so the press does nothing and the
    /// system does not beep for a key no one handled. Only with a workspace window, the launcher or no
    /// window key (a panel or sheet keeps its own keys: the open panel's Command-D) and no text being
    /// edited (a field keeps Command-arrows).
    private func swallowsDisabledMenuChord(_ chord: KeyChord) -> Bool {
        guard chord.modifiers.contains(.command), !isTextEditing(), let isDisabled = isDisabledMenuChord else {
            return false
        }
        let key = keyWindow()
        let ours = key is WorkspaceWindow || frontController?.ownsEffectWindow(key) == true
        guard key == nil || ours || key === launcher.window else { return false }
        return isDisabled(chord)
    }

    /// `=` and `-` move the playhead to the next and previous sequence (QLab 5's View menu gives
    /// them these unmodified keys), with the list focused and no text being typed. They are not menu
    /// key equivalents: the menu bar takes no unmodified key, which a cue hotkey could then never use.
    private func moveBySequenceKey(_ chord: KeyChord, event: NSEvent) -> Bool {
        guard chord.mask == 0, chord.key == "=" || chord.key == "-", !event.isARepeat, !isTextEditing(),
            let list = frontController?.keyList, keyWindow()?.firstResponder === list.outlineView
        else { return false }
        movePlayheadBySequence(chord.key == "=" ? 1 : -1)
        return true
    }

    /// The front workspace's cue-editing keys (its key map: N, Q, O, T, E, D, W, C and F by default),
    /// before the cue hotkeys as every key of the map is: a cue hotkey on one never fires in that
    /// workspace. The key acts on the selected cues in the front workspace's list when the list has
    /// the focus: a field being typed in and a held key take nothing; Show Mode takes the key and
    /// does nothing (the list is locked).
    private func beginCellEdit(_ key: TransportKeys.EditKey?, event: NSEvent) -> Bool {
        guard let key, !event.isARepeat, !isTextEditing(), let list = frontController?.keyList else { return false }
        switch key {
        case .cell(let column): return list.beginEditFromKey(column)
        case .notes: return list.beginNotesFromKey()
        case .cycleContinue, .toggleFlag, .cycleTargetType: return list.performEditKey(key)
        }
    }

    /// A cue hotkey fires in every open workspace, key window or not: one
    /// app-scope `hotkey` goes to the engine, which does the matching and applies each cue's
    /// second-trigger rule. The app only decides whether the key is a cue hotkey of an open
    /// workspace (to take the event); typing keys stay with a text field being edited, a held key
    /// fires once and a menu key is never taken.
    private func fireCueHotkeys(_ chord: KeyChord, event: NSEvent) -> Bool {
        if chord.typesCharacters, isTextEditing() { return false }
        if menuChords().contains(chord) || cueHotkeysBlocked() { return false }
        // The engine fires the cues of the shows open here; another computer's hotkeys are pressed there.
        let matched = session.orderedStores.contains { entry in
            !entry.store.isRemote && cueHotkeys(for: entry.store).contains { $0.chord == chord }
        }
        if !matched, let far = frontController?.store, far.isRemote,
            cueHotkeys(for: far).contains(where: { $0.chord == chord })
        {
            if !event.isARepeat { far.refused.send(RemoteRefusal(text: loc("collab.hotkey"))) }
            return true
        }
        guard matched, let hotkey = chord.hotkeyJSON, let key = hotkey["key"]?.stringValue else { return false }
        // A repeat is the held key; a fresh press always fires (a lost key-up must not mute the key).
        if event.isARepeat { return true }
        heldHotkeys[event.keyCode] = hotkey
        sendHotkey(key: key, modifiers: HotkeyModifiers(of: hotkey), up: false)
        return true
    }

    /// A refused or undeliverable hotkey beeps and goes to every show log (it was meant for all). The key
    /// let go with an alert up is sent before this returns: an alert opened from a task holds the main queue,
    /// and the cue would play on until it is closed.
    private func sendHotkey(key: String, modifiers: HotkeyModifiers, up: Bool) {
        session.hotkey(key: key, modifiers: modifiers, up: up, now: up && isModalUp()) { [weak self] result in
            guard case .failure(let e) = result, let self else { return }
            beep()
            for (_, store) in session.orderedStores where !store.isRemote { log(e, on: store) }
        }
    }

    /// Keys stay with a modal panel or alert, a sheet (the window it is on, or the sheet itself as
    /// key window), the launcher and any panel (file open/save, the settings and status windows).
    /// With no key window at all (app active, windows behind), hotkeys still fire.
    private func cueHotkeysBlocked() -> Bool {
        if isModalUp() { return true }
        guard let key = keyWindow() else { return false }
        return key.attachedSheet != nil || key.sheetParent != nil || key is PasteSheetWindow
            || key === launcher.window || key is NSPanel
    }

    /// The cue hotkeys of `store` that fire: a chord equal to one of its keys of the map belongs to
    /// that key (logged once in `keys(for:)`).
    private func cueHotkeys(for store: WorkspaceStore) -> [(cue: ModelID, chord: KeyChord)] {
        let taken = Set(keys(for: store).bound.values)
        return (store.model?.cueHotkeys ?? []).filter { !taken.contains($0.chord) }
    }

    /// Key up: the hotkey's `up`, so the engine releases the cues it fired that use
    /// second-trigger-on-release.
    func handleKeyUp(_ event: NSEvent) {
        goKeysDown.remove(event.keyCode)
        guard let hotkey = heldHotkeys.removeValue(forKey: event.keyCode), let key = hotkey["key"]?.stringValue
        else { return }
        sendHotkey(key: key, modifiers: HotkeyModifiers(of: hotkey), up: true)
    }

    private nonisolated static func isPanicKey(_ event: NSEvent) -> Bool {
        let mods = event.modifierFlags.intersection(.deviceIndependentFlagsMask).subtracting([.capsLock, .function])
        return event.keyCode == 53 && mods.isEmpty && !event.isARepeat
    }

    private static func openPanel() -> URL? {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        if let type = UTType(filenameExtension: "openlab") { panel.allowedContentTypes = [type] }
        return StandBack.runModal(panel) == .OK ? panel.url : nil
    }

    private static func folderPanel() -> URL? {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.message = loc("relink.panel.message")
        panel.prompt = loc("relink.panel.prompt")
        return StandBack.runModal(panel) == .OK ? panel.url : nil
    }

    /// A workspace name as the Save panel's suggested file name: its first line, trimmed, without
    /// path separators, and short enough for a file name with the extension (a name can be 1024
    /// characters and span lines; file names are at most 255 bytes).
    static func suggestedFileName(_ name: String) -> String {
        let line =
            name.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline).first.map(String.init) ?? ""
        var out = line.trimmingCharacters(in: .whitespaces)
            .replacingOccurrences(of: "/", with: "-").replacingOccurrences(of: ":", with: "-")
        while out.utf8.count > 200 { out.removeLast() }
        return out
    }

    /// The Save panel, with QLab 5's Customize ticks under it (manual pp. 117-118): a new show folder
    /// for the show and whether a copy of its media goes in, or the show file alone.
    private static func savePanel(_ name: String, newFolder: Bool) -> SaveTarget? {

        let panel = NSSavePanel()
        panel.nameFieldStringValue = suggestedFileName(name)
        if let type = UTType(filenameExtension: "openlab") { panel.allowedContentTypes = [type] }
        let customize = SaveTarget.Customize(on: newFolder)
        panel.accessoryView = customize.view
        guard StandBack.runModal(panel) == .OK, let url = panel.url else { return nil }
        return customize.target(for: url)
    }
}
