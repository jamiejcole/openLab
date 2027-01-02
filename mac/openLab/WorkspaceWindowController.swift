// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine
import UniformTypeIdentifiers

/// The workspace window. Esc is panic: `AppController`'s key monitor has already sent it, then lets the
/// key run on so an editor or alert can use it. Nothing else in a workspace takes Esc, and NSWindow's
/// own `cancelOperation(_:)` (the end of the chain for a table's Esc) and its `keyDown` (for a button
/// or the tab view) both play the alert sound, which an audience can hear. The window is the end of the
/// responder chain, so it overrides both and takes Esc.
@MainActor
final class WorkspaceWindow: NSWindow {
    /// Told when a press starts and when its `mouseDown` has returned: a standard control tracks the
    /// mouse inside that call, and sends its action there too.
    var onPress: ((Bool) -> Void)?
    /// Told of every left mouse press before the window dispatches it.
    var onMouseDown: ((NSEvent) -> Void)?

    /// Takes the keys when nothing else is focused (typing ended, a focused control went): the window
    /// itself would leave the arrow keys driving nothing.
    weak var keyTarget: NSView?
    private var passingToTarget = false

    @discardableResult
    override func makeFirstResponder(_ responder: NSResponder?) -> Bool {
        guard super.makeFirstResponder(responder) else { return false }
        if responder == nil || responder === self, let keyTarget, keyTarget.window === self {
            return super.makeFirstResponder(keyTarget)
        }
        return true
    }

    override func sendEvent(_ event: NSEvent) {
        guard event.type == .leftMouseDown else { return super.sendEvent(event) }
        onPress?(true)
        defer { onPress?(false) }
        onMouseDown?(event)
        super.sendEvent(event)
    }

    override func cancelOperation(_ sender: Any?) {}

    override func keyDown(with event: NSEvent) {
        if event.keyCode == 53 { return }
        // Up and Down that the focused view has no use for (a waveform, a fade graph) move the selection, as
        // with nothing focused. One the list has no use for either comes back here and goes on.
        if event.keyCode == 125 || event.keyCode == 126, !passingToTarget, let keyTarget, keyTarget.window === self,
            firstResponder !== keyTarget, event.modifierFlags.isDisjoint(with: [.command, .option, .control])
        {
            passingToTarget = true
            defer { passingToTarget = false }
            return keyTarget.keyDown(with: event)
        }
        super.keyDown(with: event)
    }
}

/// One open workspace's window and its QLab-style layout: masthead, cue-type row, cue list over
/// inspector, optional right sidebar, footer. Built in code; it holds only its own store. Close
/// requests and the GO / Pause All / Panic controls are handed to `AppController` through the
/// closures below: this class never closes itself or talks to the session.
@MainActor
final class WorkspaceWindowController: NSWindowController, NSWindowDelegate {
    let store: WorkspaceStore
    /// Asked on every user close (Cmd-W, close button); the window stays open until the owner closes it.
    var onCloseRequest: (() -> Void)?
    /// These address this window's own store: a click can land on a window that is not key.
    var onGo: (() -> Void)?
    var onPauseAll: (() -> Void)?
    var onResumeAll: (() -> Void)?
    var onPanic: (() -> Void)?
    var onResetAll: (() -> Void)?
    /// Show Mode came on: the app puts away what it has up over this window.
    var onShowModeStarted: (() -> Void)?
    /// The settings' button that opens the window managing the templates.
    var onManageTemplates: (() -> Void)?
    var onShowTemplates: (() -> Void)?
    /// A transport command from the cue row menu, for this window.
    var onCommand: ((TransportCommand, [ModelID]) -> Void)? {
        didSet { cueList.onCommand = onCommand }
    }
    /// Pause, resume or panic of one cue, from the Active Cues panel.
    var onCueAction: ((TransportAction) -> Void)? {
        didSet {
            sidebar.onCueAction = onCueAction
            inspector.onTransport = onCueAction
        }
    }
    /// Find Missing Files was asked for from a Warnings row.
    var onRelink: (() -> Void)?
    /// A step in one of its lists was not done, as nobody knew from where.
    var onNotKnown: (() -> Void)?
    /// A list's Timecode tab asked for the Timecode Status window.
    var onShowTimecodeStatus: (() -> Void)?
    /// A transport command from the cue row menu of a list window, with that window's list.
    var onListWindowCommand: ((TransportCommand, [ModelID], CueListViewController) -> Void)?
    /// The cue lists open in windows of their own (`+ListWindows`).
    var listWindows: [ListWindowController] = []
    /// The main inspector, while it is popped out into a window of its own (`+InspectorWindow`).
    var inspectorWindow: InspectorWindowController?
    /// The key window (the app's seam): which of this workspace's windows the keyboard is in.
    var keyWindow: () -> NSWindow? = { NSApp.keyWindow }
    let masthead = MastheadView()
    let cueToolbar = CueToolbarView()
    /// The cue types as a list at the left of the cue list (`ToolboxView`), closed until asked for.
    let toolbox = ToolboxView()
    let findBar = FindBarView()
    let loadBar = LoadTimeBarView()
    /// Load to Time (`WorkspaceWindowController+LoadTime`): the bar's state.
    var loadTime = LoadTimeState()
    /// Find (ED-09): the typed search, what it found and the bar's state (`WorkspaceWindowController+Find`).
    var find = FindState()
    let cueList: CueListViewController
    let editor: CueEditor
    let inspector: InspectorViewController
    let sidebar: SidebarViewController
    /// The cue clipboard every Copy, Cut and Paste in this window uses (the editor, the cue list and
    /// the sidebar's list menu), so they cannot disagree about whether there is anything to paste.
    var cuePasteboard: NSPasteboard = .general {
        didSet {
            editor.pasteboard = cuePasteboard
            cueList.pasteboard = cuePasteboard
            sidebar.pasteboard = cuePasteboard
            for open in listWindows {
                open.editor.pasteboard = cuePasteboard
                open.cueList.pasteboard = cuePasteboard
            }
        }
    }
    /// The strip over a show on another computer (`+Remote`): whose it is, its link, and why something was refused.
    let remoteStrip = RemoteStrip()
    /// The question whether a new computer may join this show.
    let askStrip = AskStrip(id: "ask-strip")
    /// The line that a newer openLab is out; the ask strip has the place first.
    let updateStrip = UpdateStrip()
    /// The last answer to it (tests wait for it).
    var answering: Task<Void, Never>?
    /// Fewer or more rights chosen on the strip, until this Mac's engine has answered.
    var choosing: Task<Void, Never>?
    /// What the window follows of such a show, and of who else is on ours (`+Remote`).
    var remoteSubs: [AnyCancellable] = []
    /// What the others on the show were told is selected here, and the telling under way.
    var toldSelection: [ModelID]?
    var telling: Task<Void, Never>?
    /// The question before a delete nobody can undo, while it is up.
    weak var finalQuestion: NSWindow?
    /// The window that question is asked over, when it is not this one.
    weak var questionHost: NSWindow?
    /// Shows `alert` and answers what was pressed: a sheet on the window; tests answer it themselves.
    lazy var presentAlert: @MainActor (NSAlert) async -> NSApplication.ModalResponse = {
        @MainActor [weak self] alert in await self?.askInSheet(alert) ?? .cancel
    }
    private var sub: AnyCancellable?
    private var statusSub: AnyCancellable?
    private var showModeSub: AnyCancellable?
    private var goProtectionSub: AnyCancellable?
    private var alwaysAuditionSub: AnyCancellable?
    private var goBlockedSub: AnyCancellable?
    /// What VoiceOver is told of this workspace.
    private(set) lazy var spokenNotices = SpokenNotices(store: store)
    private var effectRefusedSub: AnyCancellable?
    private var mediaCopySub: AnyCancellable?
    private var statusController: StatusWindowController?
    /// The workspace status window if it was ever made (closing a workspace must not make one just to
    /// close it).
    var existingStatusWindow: StatusWindowController? { statusController }
    /// The workspace status window, made on first use: the warnings, the log and the workspace's
    /// info as its pages. It closes with this window.
    var statusWindow: StatusWindowController {
        if let statusController { return statusController }
        let made = StatusWindowController(store: store, warnings: warningsPage, logs: logWindow)
        made.retitle(workspaceName)
        statusController = made
        return made
    }
    private var logController: LogWindowController?
    private var closeObserver: NSObjectProtocol?
    var logWindow: LogWindowController {
        if let logController { return logController }
        let made = LogWindowController(store: store)
        logController = made
        return made
    }
    /// The log window if it was ever made (closing a workspace must not make one just to close it).
    var existingLogWindow: LogWindowController? { logController }
    private var warningsController: WarningsPageController?
    /// The Warnings page of the status window, made on first use; it lists what the footer counts.
    var warningsPage: WarningsPageController {
        if let pc = warningsController { return pc }
        let pc = WarningsPageController(store: store)
        pc.onInspect = { [weak self] id, tab in self?.inspect(cue: id, tab: tab) }
        pc.onRelink = { [weak self] in self?.onRelink?() }
        pc.relinkLocked = isEditLocked || store.isRemote
        pc.show(WarningRows.make(store: store))
        warningsController = pc
        return pc
    }
    private var settingsController: WorkspaceSettingsWindowController?
    /// Another workspace's window is in Show Mode (the app says).
    var showElsewhere: () -> Bool = { false }
    /// The other open workspaces (their names and stores), for the settings window's Import.
    var otherWorkspaces: () -> [SettingsSource] = { [] }
    /// The settings window if it was ever made.
    var existingSettingsWindow: WorkspaceSettingsWindowController? { settingsController }
    /// The workspace settings window, made on first use. It closes with this window.
    var settingsWindow: WorkspaceSettingsWindowController {
        if let sc = settingsController { return sc }
        let sc = WorkspaceSettingsWindowController(store: store)
        sc.effectWindows = inspector.effectWindows
        sc.onQuietRefusal = { [weak self] in self?.quietNotice($0, error: true) }
        sc.showElsewhere = { [weak self] in self?.showElsewhere() ?? false }
        sc.onManageTemplates = { [weak self] in self?.onManageTemplates?() }
        sc.onShowTemplates = { [weak self] in self?.onShowTemplates?() }
        sc.templatesPane.onChooseFile = { [weak self] kind in self?.pickFile(kind) }
        sc.otherWorkspaces = { [weak self] in self?.otherWorkspaces() ?? [] }
        settingsController = sc
        return sc
    }
    private var missingFilesController: MissingFilesWindowController?
    /// The Find Missing Files window if it was ever made.
    var existingMissingFiles: MissingFilesWindowController? { missingFilesController }
    /// The Find Missing Files window, made on first use. It closes with this window.
    var missingFiles: MissingFilesWindowController {
        if let mc = missingFilesController { return mc }
        let mc = MissingFilesWindowController(store: store, title: workspaceName)
        missingFilesController = mc
        return mc
    }
    /// A file of another computer's show is being chosen. It closes with this window.
    var showFiles: ShowFilesWindowController?
    /// Puts that window up (tests keep it off screen).
    var presentShowFiles: @MainActor (ShowFilesWindowController) -> Void = {
        $0.window?.center()
        $0.showWindow(nil)
    }
    /// Tools > Find Missing Files can be chosen: Edit Mode and a cue whose file is missing.
    var canFindMissingFiles: Bool {
        !isShowMode && !store.isRemote
            && !(MissingFilesWindowController.missingCues(in: store).isEmpty
                && MissingFilesWindowController.missingMasks(in: store).isEmpty)
    }
    let footer = FooterBar()
    /// The audio file chosen for an Audio cue (nil: cancelled). A seam for tests.
    var pickFile: @MainActor (NewCueKind) -> URL? = WorkspaceWindowController.filePanel
    let verticalSplit = InspectorSplitView()
    let horizontalSplit = NSSplitView()
    /// The GO area, toolbar, Find and Load bars and the cue list, one above the next.
    private(set) var topColumn = NSView()
    /// The preferred inspector height and sidebar width (the splits' soft constraints).
    var inspectorHeightConstraint: NSLayoutConstraint?
    var sidebarWidthConstraint: NSLayoutConstraint?
    /// Where this window's layout is remembered, once `restoreLayout` has set it (`+Layout`).
    var layoutPersistence: (store: WindowLayoutStore, path: String, key: String)?
    /// Saved split sizes waiting for their area to be shown.
    var pendingInspectorHeight: CGFloat?
    var pendingSidebarWidth: CGFloat?
    var isRestoringLayout = false
    /// What a sideways scroller that always shows takes of the list's height.
    static let sidewaysScrollerHeight = NSScroller.scrollerWidth(for: .regular, scrollerStyle: .legacy)
    /// The least the cue list keeps: its width, and its height: the header and one whole row, with a
    /// sideways scroller under them for systems that always show one (the columns overflow at the least
    /// width with the sidebar shown).
    static let minCueListHeight: CGFloat = 56 + sidewaysScrollerHeight
    /// The least window height: the list's extra room comes out of the inspector's, which at this size keeps
    /// its existing room (over 240 points) and not its 180 least. The masthead's standby box (its text and the
    /// room above and below it) is counted in the 500 as it was before it gained that room: the extra is added.
    static let minWindowHeight: CGFloat = 500 + 2 * standbyFieldInset + sidewaysScrollerHeight
    /// The least the inspector may be: enough for the Time & Loops tab's left column (Start, End,
    /// play count, Loop) below the tab strip. The smallest window leaves this much.
    /// The inspector's height until the operator drags it: room for the level faders and the notes.
    static let defaultInspectorHeight: CGFloat = 320
    static let minInspectorHeight: CGFloat = 180
    static let minWindowWidth: CGFloat = 800
    static let minCueListWidth: CGFloat = 200
    var layoutObservers: [NSObjectProtocol] = []
    /// The cue list's least height; it grows with the row size so a large row is never cut at the least window.
    var cueListMinHeight: NSLayoutConstraint?
    /// The inspector's preferred height while a cart has lowered it for its row of tiles.
    var inspectorHeightBeforeCart: CGFloat?

    /// The list view of the window the operator last sent GO from or went to (`goTarget`).
    weak var goView: CueListViewController?

    init(store: WorkspaceStore) {
        self.store = store
        cueList = CueListViewController(store: store)
        editor = CueEditor(store: store, cueList: cueList)
        cueList.editor = editor
        sidebar = SidebarViewController(store: store)
        inspector = InspectorViewController(store: store)
        let window = WorkspaceWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        window.title = loc("window.main.title")
        window.identifier = NSUserInterfaceItemIdentifier(AX.mainWindow)
        window.isReleasedWhenClosed = false  // closing must never destroy the window
        window.minSize = NSSize(width: Self.minWindowWidth, height: Self.minWindowHeight)
        window.collectionBehavior.insert(.fullScreenPrimary)
        super.init(window: window)
        goView = cueList
        window.delegate = self
        // The log window belongs to this workspace: it goes when the workspace's window does.
        closeObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification, object: window, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.statusController?.close() }
        }
        cueList.onSelectionChange = { [weak inspector, weak cueList] in
            inspector?.setSelection($0, byFollow: cueList?.followingPlayhead == true)
        }
        window.onPress = { [weak inspector, weak cueList] down in
            // The next press means any drag before it is over.
            if down { inspector?.endGestures() }
            cueList?.setFollowHold(.press, down)
        }
        // A press in the cue list shows its cues in the inspector again, also on the row already selected
        // (which announces no change) after a cue list was chosen in the sidebar.
        window.onMouseDown = { [weak self] event in
            guard let self, let content = self.window?.contentView else { return }
            let point = content.superview?.convert(event.locationInWindow, from: nil) ?? event.locationInWindow
            if content.hitTest(point)?.isDescendant(of: self.cueList.view) == true { self.inspector.leaveCueList() }
        }
        cueList.onCartPress = { [weak self] in self?.inspector.leaveCueList() }
        cueList.onSelectAsUser = { [weak self] in self?.inspector.leaveCueList() }
        inspector.onPopToggle = { [weak self] in self?.toggleInspectorPop() }
        inspector.onShowTimecodeStatus = { [weak self] in self?.onShowTimecodeStatus?() }
        inspector.onSelectionApplied = { [weak self] in self?.inspectorWindow?.refresh() }
        inspector.isFollowHeld = { [weak cueList] in cueList?.followHeld == true }
        // Typing in the popped-out inspector holds this list's selection as typing in this window does: the
        // inspector edits what this list selects. Not once the operator is back in this window or a list
        // window: AppKit leaves a field editing when its window stops being key, and a field left half typed
        // there must not hold this list while it runs the show. A list window's cell edits its own list.
        cueList.typingWindows = { [weak self] in
            guard let self, let window = inspectorWindow?.window else { return [] }
            return showsCueList(keyWindow()) ? [] : [window]
        }
        inspector.onGestureHold = { [weak cueList] in cueList?.setFollowHold(.gesture, $0) }
        window.keyTarget = cueList.outlineView
        editor.isLocked = { [weak self] in self?.isEditLocked ?? true }
        editor.isNotesLocked = { [weak self] in self?.isNotesLocked ?? true }
        editor.confirmFinalDelete = { [weak self] cues in await self?.confirmFinalDelete(cues: cues) ?? false }
        editor.commitPending = { [weak self] in await self?.commitPendingEdits() ?? true }
        editor.isOperatorBusy = { [weak self] in self?.isOperatorBusy ?? false }
        editor.notify = { [weak self] message in self?.showNotice(message) }
        editor.footnote = { [weak self] in self?.quietNotice($0, error: false) }
        // Where the operator can see it: the inspector's message line, or a sheet when the inspector is hidden.
        editor.refuseTarget = { [weak self] message in
            guard let self else { return }
            if isVisible(.inspector) { inspector.showRefusal(message) } else { showNotice(message) }
        }
        inspector.onNotesNotSaved = { [weak self] id, text, error in
            self?.editor.reportNotesNotSaved(of: id, text: text, error)
        }
        editor.notesNotSaved = { [weak self] notice in self?.showNotesNotice(notice) }
        editor.trackPending = { [weak inspector] command, cue in inspector?.trackPending(command, cue: cue) ?? {} }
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
        cueList.onPasteProperties = { [weak self] cues in self?.promptPasteProperties(onto: cues) }
        cueList.onSetContinue = { [weak self] id, mode in Task { await self?.editor.setContinue(of: id, to: mode) } }
        cueList.onEditedCueGone = { [weak self] in self?.showNotice(loc("cuelist.edit.cueGone")) }
        cueList.onEditNotes = { [weak self] ids in
            guard let self, !isNotesLocked else { return }
            setVisible(.inspector, true)
            inspector.beginNotes(of: ids)
        }
        cueList.onEditSeveral = { [weak self] field, ids in
            // A field that is off for these cues (an Audio cue's duration) takes nothing: the inspector
            // is not brought up for it.
            guard let self, !isEditLocked, inspector.takesTyping(field, for: ids) else { return }
            setVisible(.inspector, true)
            inspector.beginField(field, of: ids)
        }
        cueList.onFileDrop = { [weak self] drop, skipped in
            let list = self?.cueList.listID
            Task {
                switch drop {
                case .replace(let id, let url): await self?.editor.replaceFile(of: id, with: url)
                case .insert(let urls, let parent, let index):
                    await self?.editor.addFiles(urls, parent: parent, index: index, skipped: skipped, in: list)
                }
            }
        }
        let chooseFile: (ModelID) -> Void = { [weak self] id in
            guard let self, let cue = self.store.model?.cue(id), cue.takesFile else { return }
            // The file has to be on that computer, where no panel of this Mac looks.
            if self.store.isRemote { return self.chooseShowFile(for: cue) }
            guard let url = self.pickFile(cue.kindType == "video" ? .video : .audio) else { return }
            Task { await self.editor.replaceFile(of: id, with: url) }
        }
        inspector.effectWindows.beside = { [weak self] in self?.window }
        // An output's effect has no line in the inspector, and its own window goes with the effect: said here
        // too, so that a Save, Close or Quit it stops never stops without a word.
        effectRefusedSub = inspector.effectEdits.refused.sink { [weak self] refusal in
            if case .output = refusal.holder { self?.quietNotice(refusal.text, error: true) }
        }
        inspector.onChooseFile = chooseFile
        inspector.onJumpToTarget = { [weak self] id in self?.jumpToTarget(id) }
        inspector.onEditPatch = { [weak self] id in self?.editPatch(id) }
        inspector.onEditStage = { [weak self] id in
            _ = self?.settingsWindow.openStageEditor(id)
        }
        inspector.onOpenVideoSettings = { [weak self] in _ = self?.showSettings(page: .video) }
        inspector.onOpenMidiSettings = { [weak self] in _ = self?.showSettings(page: .midi) }
        inspector.onOpenInputSettings = { [weak self] in _ = self?.showSettings(page: .audioInputs) }
        cueList.onChooseFile = chooseFile
        cueList.onKindDrop = { [weak self] kind, parent, index in
            let (cues, list) = (self?.cueList.selectedIDs(), self?.cueList.listID)
            Task { await self?.editor.add(kind, after: cues, at: (parent, index), in: list) }
        }
        cueToolbar.onAdd = { [weak self] kind in
            let (cues, list) = (self?.cueList.selectedIDs(), self?.cueList.listID)
            Task { await self?.editor.add(kind, after: cues, in: list) }
        }
        // A row of the Toolbox adds as the toolbar's button does; its order is a setting of the show.
        toolbox.onAdd = cueToolbar.onAdd
        toolbox.onReorder = { [weak self] order in
            guard let self else { return }
            // The order is a setting of the show, which takes the right to edit it.
            if store.refuses(store.editRefusal) { return syncToolbox() }
            toolbox.show(order)
            Task {
                // A refused move (or a lost engine) puts the rows back to what the workspace holds.
                if case .failure = await self.store.send(command: .setToolboxOrder(order)) { self.syncToolbox() }
            }
        }
        toolbox.isHidden = true
        window.contentView = buildContent()
        followRemote()
        // The model is already in the store: no reset will come to move the selection to the playhead's cue.
        cueList.followPlayheadAtOpen()
        window.initialFirstResponder = cueList.outlineView
        // A screen smaller than the default size (a small laptop, a scaled display) gets the largest
        // window that fits, before centring.
        let visible = (window.screen ?? NSScreen.main)?.visibleFrame
        if let visible, let fitted = WindowLayout.fit(window.frame, screens: [visible], minSize: window.minSize) {
            window.setFrame(fitted, display: false)
        }
        window.center()
        // Combine does not deliver in subscription order, so whatever reads the cue list's own
        // state (the shown list, its tree) waits for `onModelApplied`, which it calls once it has
        // applied a reset or model change or switched lists. This sink only reads the store.
        cueList.onModelApplied = { [weak self] in self?.cueListApplied() }
        sub = store.changes.sink { [weak self] change in
            MainActor.assumeIsolated {
                switch change {
                case .reset, .model:
                    self?.syncFooterCount()
                    self?.syncRowSizeMinimums()
                    self?.syncToolbox()
                // Runtime ticks cannot change the shown list: only the standby cue moves. They do
                // bring broken cues, problems and warnings.
                case .runtime(let cues, _):
                    self?.syncMasthead()
                    self?.syncFooterWarnings(changed: cues)
                case .notices:
                    self?.syncMasthead()
                    self?.syncFooterWarnings()
                    // An audition patch's device came or went.
                    if let self { self.showAlwaysAudition(self.store.alwaysAudition) }
                case .progress, .waits: self?.syncMasthead()
                case .shownTimes: break
                }
            }
        }
        syncToolbox()
        wireFind()
        wireLoadTime()
        masthead.onEditingEnded = { [weak self] in self?.syncMasthead() }
        masthead.onCommitNotes = { [weak self] id, text in
            let runs = self?.mastheadRuns(for: text)
            Task {
                _ = await self?.editor.setNotes(of: id, text: text, runs: runs)
                self?.masthead.notesCommitDone(id)
                self?.syncMasthead()
            }
        }
        sidebar.shownProvider = { [weak self] in self?.cueList.listID }
        sidebar.selectedProvider = { [weak self] in self?.cueList.selectedIDs() ?? [] }
        cueList.onSelectionDrawn = { [weak self] in self?.sidebar.syncSelection() }
        sidebar.onSelectList = { [weak self] id in
            self?.cueList.showList(id)
        }
        sidebar.onNotice = { [weak self] in self?.showNotice($0) }
        sidebar.onOpenInWindow = { [weak self] in self?.openListWindow($0) }
        sidebar.onWarnings = { [weak self] in _ = self?.showStatus(.warnings) }
        cueList.onFindMissingFiles = { [weak self] in self?.onRelink?() }
        cueList.onNotKnown = { [weak self] in self?.onNotKnown?() }
        sidebar.onChooseList = { [weak self] id in
            // Also a click on the row of the list already shown: GO comes back to it.
            self?.store.goTo(list: id)
            self?.inspector.showCueList(id)
        }
        sidebar.onSelectCue = { [weak self] id in
            self?.inspector.leaveCueList()
            self?.choose(cue: id)
        }
        // Both publish before they change: use the delivered values.
        statusSub = store.$status.combineLatest(store.$connectionState).sink { [weak self] status, state in
            MainActor.assumeIsolated { self?.footer.show(status: status, connected: state == .connected) }
        }
        syncSidebarList()
        syncFooterCount()
        syncMasthead()
        // The store's mode moves on the operator's choice and on the engine's word (a reconnect,
        // another client): the window follows either. Published before it changes: use the value.
        store.onOutsideShowMode = { [weak self] in self?.commitBeforeOutsideShowMode() }
        showModeSub = store.$showMode.sink { [weak self] on in
            MainActor.assumeIsolated { self?.applyShowMode(on) }
        }
        _ = spokenNotices
        goProtectionSub = store.$goProtected.sink { [weak self] on in
            MainActor.assumeIsolated { self?.masthead.setGoProtection(on) }
        }
        // The button, the footer and what GO sends move together.
        alwaysAuditionSub = store.$alwaysAudition.sink { [weak self] on in
            MainActor.assumeIsolated { self?.showAlwaysAudition(on) }
        }
        goBlockedSub = store.$goBlockedCount.dropFirst().sink { [weak self] _ in
            MainActor.assumeIsolated { self?.masthead.flashGo() }
        }
        mediaCopySub = watchMediaCopies()
        footer.onModeChange = { [weak self] show in Task { await self?.requestShowMode(show) } }
        footer.onToggle = { [weak self] area, on in self?.setVisible(area, on) }
        footer.onSettings = { [weak self] in self?.showSettings() }
        // The footer's warning mark opens the status window on its Warnings page.
        footer.onWarnings = { [weak self] in self?.showStatus(.warnings) }
        setVisible(.sidebar, false)
        setVisible(.toolbox, false)
        refreshTitle()
        startSavingLayout()
        wire(masthead.goButton, #selector(goClicked))
        wire(sidebar.transportButtons[AX.transportPause], #selector(pauseAllClicked))
        wire(sidebar.transportButtons[AX.transportResume], #selector(resumeAllClicked))
        wire(sidebar.transportButtons[AX.transportPanic], #selector(panicClicked))
        wire(sidebar.transportButtons[AX.transportReset], #selector(resetAllClicked))
    }

    /// Shows `id` in its list and selects it (a Warnings row was chosen). The selection is made
    /// like a restored one, so the playhead does not move: a click in a list of warnings must
    /// never change what GO fires next.
    func reveal(cue id: ModelID) {
        guard let list = store.model?.cueLists.first(where: { Self.contains(id, in: $0.cues) }) else { return }
        inspector.leaveCueList()
        if cueList.listID != list.id { cueList.showList(list.id, takingGo: false) }
        cueList.reveal(id)
    }

    /// A cue chosen in the sidebar's tree: its list shown and the cue chosen there as a click on its row
    /// chooses it, so the playhead goes with it and GO starts it. The list holds the selection and the
    /// store the playhead; the tree is drawn again from them, never kept apart.
    func choose(cue id: ModelID) {
        if let list = store.model?.cueLists.first(where: { Self.contains(id, in: $0.cues) }), cueList.listID != list.id
        {
            cueList.showList(list.id)
        }
        cueList.choose(id)
        sidebar.syncSelection()
    }

    /// A cue list or cart chosen as a click on its row in the sidebar chooses it: shown here, GO on it, and the
    /// inspector on the list; no playhead moves.
    func choose(list id: ModelID) {
        cueList.showList(id)
        inspector.showCueList(id)
        sidebar.syncSelection()
    }

    /// Whether the cue target `id` names a cue list or cart, not a cue.
    private func isTargetList(_ id: ModelID) -> Bool {
        store.model?.targetCue(id).map(ListAsCue.isList) == true
    }

    private static func contains(_ id: ModelID, in cues: [Cue]) -> Bool {
        cues.contains { $0.id == id || contains(id, in: $0.children) }
    }

    /// Opens the status window on `page` without taking the keyboard. The task's value tells tests the
    /// page has read what it shows (the Logs page reads the engine's tail).
    @discardableResult
    func showStatus(_ page: StatusWindowController.Page) -> Task<Void, Never> {
        let status = statusWindow
        status.retitle(workspaceName)
        return status.present(page)
    }

    /// Opens the workspace settings (the footer gear, File > Workspace Settings).
    @discardableResult
    func showSettings(page: SettingsPage? = nil) -> Task<Void, Never> {
        let sc = settingsWindow
        sc.window?.title = String(format: loc("settings.title.workspace"), workspaceName)
        if let page { sc.show(page: page) }
        return sc.present()
    }

    /// The type of the cue the keyboard's list has selected (the first of several): what Tools > Edit Template
    /// names. Nil with nothing selected or for a type the app has no template for.
    var selectedTemplateKind: NewCueKind? {
        let list = keyList
        guard let id = list.selectedIDs().first, let cue = store.cueByID(id) else { return nil }
        return NewCueKind(wireType: cue.kindType)
    }

    /// Tools > Edit Template: the settings window on the Cue Templates page with the selected cue's type picked.
    /// Not in Show Mode.
    @discardableResult
    func editTemplateOfSelectedCue() -> Task<Void, Never>? {
        guard !isShowMode, let kind = selectedTemplateKind else { return nil }
        let task = showSettings(page: .cueTemplates)
        settingsWindow.templatesPane.select(kind)
        return task
    }

    /// Opens the patch editor of `patch` (the I/O and Levels tabs' buttons), with the settings window
    /// itself left closed. Not in Show Mode, where the inspector's controls are locked.
    @discardableResult
    func editPatch(_ patch: ModelID) -> PatchEditorWindowController? {
        guard !isShowMode else { return nil }
        return settingsWindow.openPatchEditor(patch)
    }

    /// Window > Workspace Status and View > Warnings: the status window on its Warnings page.
    @discardableResult
    func showWorkspaceStatus() -> Task<Void, Never> { showStatus(.warnings) }

    /// A Warnings row was chosen: reveals the cue (the playhead stays) and, in Edit Mode,
    /// shows the inspector on the tab that holds what to fix, as QLab's "Inspect Cue" does.
    func inspect(cue id: ModelID, tab: String?) {
        reveal(cue: id)
        // Key, not only in front: GO goes to the key window, and with two workspaces the other
        // one may hold the keys while this one's report is used.
        if window?.isMiniaturized == true { window?.deminiaturize(nil) }
        // Shown for its fault, not gone to: GO stays where it is.
        goView = cueList
        window?.makeKeyAndOrderFront(nil)
        guard !isShowMode else { return }
        setVisible(.inspector, true)
        if let tab, inspector.tabView.indexOfTabViewItem(withIdentifier: tab) != NSNotFound {
            inspector.tabView.selectTabViewItem(withIdentifier: tab)
        }
    }

    /// Show Mode (SM-01) belongs to this window; the store tells the engine (`set_show_mode`, so it
    /// holds off sleep, SM-07) and restores it from the engine's word after a reconnect. It hides
    /// the cue-type row and the whole inspector (their toggles wait, greyed, and the choice comes
    /// back on leaving) and enlarges the masthead; transport, hotkeys, the sidebar and the masthead
    /// toggle keep working, as in QLab.
    private(set) var isShowMode = false

    /// The operator asked for a mode (switch, menu). Entering Show Mode first commits what is typed
    /// in the inspector and in the settings window, so neither takes effect during the show; if that is
    /// invalid or refused the window stays in Edit Mode with the field's message showing.
    func requestShowMode(_ on: Bool) async {
        if refusesShowMode() { return footer.setShowMode(isShowMode) }
        enteringShowMode = on
        defer { enteringShowMode = false }
        if on, !isShowMode {
            var committed = await commitPendingEdits()
            if committed { committed = await settingsController?.commitPendingEdits() ?? true }
            guard committed else {
                NSSound.beep()
                // It may have come on from outside meanwhile.
                footer.setShowMode(isShowMode)
                return
            }
        }
        setShowMode(on)
    }

    /// Show Mode comes on by the engine's word (a remote's OSC, another client), not by the operator here:
    /// what is typed is sent as `requestShowMode` sends it, but before this returns, as the lock that follows
    /// waits for nothing. Words that are refused are named, never dropped in silence.
    func commitBeforeOutsideShowMode() {
        endLostGesture()
        // Nothing is raised over the show that begins.
        enteringShowMode = true
        for (list, editor) in [(cueList, editor)] + listWindows.map({ ($0.cueList, $0.editor) }) {
            guard let edit = list.takeCellEdit() else { continue }
            Task { [weak self] in
                if await !editor.setCell(edit.column, of: edit.id, text: edit.text, begun: true) {
                    self?.sayNotTaken([edit.text])
                }
            }
        }
        if let notes = masthead.pendingNotes() {
            let runs = mastheadRuns(for: notes.text)
            Task { [weak self] in
                guard let self else { return }
                if await editor.sendNotes(of: notes.id, text: notes.text, runs: runs) != .saved {
                    masthead.endTypingAfterRefusal()
                }
            }
        }
        inspector.commitBeforeLock { [weak self] in self?.sayNotTaken($0) }
        settingsController?.commitLockedPages()
    }

    /// Typed words Show Mode came on over and nobody took: the footer and the show log have them.
    private func sayNotTaken(_ words: [String]) {
        let said = words.map { "\u{201C}\($0)\u{201D}" }.joined(separator: ", ")
        quietNotice(String(format: loc("showMode.typed.refused"), said), error: true)
    }

    /// Enters or leaves Show Mode now, without committing typed edits (callers do that first).
    func setShowMode(_ on: Bool) {
        guard on != store.showMode else { return }
        store.setShowMode(on)
    }

    /// Locks what may not be changed or started now: everything in Show Mode, and in a show on another
    /// computer what its rights and its link leave out. View alone keeps a cue's notes and its flag open.
    func applyLocks() {
        let (edits, notes) = (isEditLocked, isNotesLocked)
        if store.isRemote, notes, !masthead.isLocked { keepTypedNotes() }
        // A lock leaves nothing up that could change the show: a paste or a question under way is cancelled.
        if edits {
            pasteSheet?.cancel()
            endFinalQuestion()
        }
        inspector.notesOpen = edits && !notes
        inspector.isLocked = edits
        masthead.isLocked = notes
        cueToolbar.isLocked = edits
        toolbox.isLocked = edits
        cueList.areNotesLocked = notes
        cueList.isEditLocked = edits
        warningsController?.relinkLocked = edits || store.isRemote
        sidebar.listEditLocked = edits
        let transport = store.controlRefusal != nil
        masthead.isGoLocked = transport
        sidebar.transportLocked = transport
        // While the link is down the window shows how things last were, and looks it.
        let stale = store.isLinkDown
        masthead.isStale = stale
        cueList.isStale = stale
        sidebar.isStale = stale
        for open in listWindows { open.setLocks(showMode: isShowMode, edits: edits, notes: notes, stale: stale) }
    }

    private func applyShowMode(_ on: Bool) {
        guard on != isShowMode else { return }
        defer { if on { enteringShowMode = false } }
        // Find and Load to Time are off in Show Mode (QLab): the bar gives the row back before the mode hides it.
        if on {
            closeFind()
            closeLoadBar()
        }
        if on { onShowModeStarted?() }
        // Find Missing Files is an edit-time tool: Show Mode puts it away.
        missingFilesController?.showModeChanged(on)
        isShowMode = on
        applyLocks()
        footer.setShowMode(on)
        // Said, never asked: the show starts all the same.
        if on, let off = store.status.flatMap({ NetworkInputOverrides($0).sentence }) {
            footer.showInputOffNotice(off)
        }
        for area in Self.hiddenInShowMode { show(area, on ? false : wanted[area] ?? area.shownByDefault) }
        applyMastheadShown()
        refreshMasthead()
        refreshTitle()
    }

    /// The areas Show Mode takes away.
    static let hiddenInShowMode: [LayoutArea] = [.toolbar, .inspector, .toolbox]
    /// What the footer toggles last asked for. In Show Mode the shown state differs from it.
    var wanted: [LayoutArea: Bool] = [:]

    private func refreshMasthead() {
        let size = window?.contentView?.bounds.size ?? NSSize(width: 1200, height: 800)
        masthead.apply(showMode: isShowMode, window: size)
    }

    func windowDidBecomeKey(_ notification: Notification) { followKeyWindow() }

    func windowDidResize(_ notification: Notification) {
        refreshMasthead()
        saveLayout()
    }

    func windowDidMove(_ notification: Notification) {
        saveLayout()
    }

    /// A notice without an interruption: a log record and the footer line.
    func quietNotice(_ message: String, error: Bool) {
        _ = store.receive(.log(error ? .error : .warn, message))
        footer.showNotice(message, error: error)
    }

    /// Where Copy Text puts the typed notes.
    var notesPasteboard = NSPasteboard.general
    /// The Paste Cue Properties sheet while it is up, and where its ticks are remembered.
    var pasteSheet: PastePropertiesSheet?
    /// The window `pasteSheet` is on: this window or a list window.
    weak var pasteSheetHost: NSWindow?
    /// The Select Cue or Move Playhead to Cue sheet while it is up.
    var cuePrompt: CuePromptSheet?
    var pasteDefaults = UserDefaults.standard
    /// Puts the sheet up (nil: as a sheet on this window). The scenario runner keeps it off screen.
    var presentSheet: ((NSWindow) -> Void)?
    /// Show Mode was asked for: its commit raises nothing, as Show Mode itself does not.
    private var enteringShowMode = false

    /// Notes that were not saved: the whole text goes to the notes file first (`NotesKeeper`), then a
    /// small panel with Copy Text that blocks and waits for nothing names it. In Show Mode, and while
    /// it is being entered, nothing is raised (NFR-10): the show log carries the message and the text,
    /// the footer the message. A panel already up when Show Mode starts stays (it cannot take keys).
    func showNotesNotice(_ notice: NotesNotice) {
        let kept = NotesKeeper.keep(notice.text, reason: "\(window?.title ?? "workspace"): \(notice.message)")
        let message = kept.map { String(format: loc("notes.kept"), notice.message, $0.path) } ?? notice.message
        if isShowMode || enteringShowMode {
            _ = store.receive(.log(.error, "\(message) \(notice.text)"))
            // The reason would push the file name out of the label: it leads with the file, and the
            // tooltip has the whole message.
            let short = kept.map { String(format: loc("notes.kept.footer"), $0.lastPathComponent) } ?? notice.message
            footer.showNotice(short, error: true, tooltip: message)
            return
        }
        NotesNoticePanel.show(
            NotesNotice(message: message, text: notice.text), near: window, pasteboard: notesPasteboard)
    }

    /// Quit with the engine lost: what is still being typed in the masthead or the inspector can no
    /// longer be sent, so it is written to the notes file. Nothing is raised and nothing waits.
    func keepUnsentNotes() {
        let reason = "\(window?.title ?? "workspace"): the engine was lost at quit"
        if let notes = masthead.pendingNotes() { NotesKeeper.keep(notes.text, reason: reason) }
        if let text = inspector.takePendingNotes() { NotesKeeper.keep(text, reason: reason) }
    }

    /// Why an edit was refused: a sheet on this window (beep when it has none).
    func showNotice(_ message: String) {
        // Show Mode raises nothing modal (NFR-10): the footer and the show log carry it.
        if isShowMode { return quietNotice(message, error: false) }
        guard let window else { return NSSound.beep() }
        let alert = NSAlert()
        alert.messageText = message
        alert.addButton(withTitle: loc("edit.ok"))
        StandBack.beginSheet(alert, for: window)
    }

    /// Asks for the first number, the increment and an optional prefix and suffix, then renumbers the
    /// selected cues of the list the keys are in (ED-08), in a sheet on that list's window.
    func promptRenumber() {
        let (list, editor) = (keyList, keyEditor)
        let cues = list.selectedIDs()
        guard !isShowMode, let window = list.view.window, !cues.isEmpty else { return NSSound.beep() }
        let settings = store.model?.settings
        let start = NSTextField(string: "1")
        let step = NSTextField(string: Self.plain(settings?["auto_number_increment"]?.doubleValue ?? 1))
        let prefix = NSTextField(string: "")
        let suffix = NSTextField(string: "")
        let rows: [(String, NSTextField, String)] = [
            ("edit.renumber.start", start, "renumber-start"), ("edit.renumber.increment", step, "renumber-increment"),
            ("edit.renumber.prefix", prefix, "renumber-prefix"), ("edit.renumber.suffix", suffix, "renumber-suffix"),
        ]
        let form = NSGridView(views: rows.map { [NSTextField(labelWithString: loc($0.0)), $0.1] })
        form.frame = NSRect(x: 0, y: 0, width: 260, height: 100)
        for row in rows {
            row.1.setAccessibilityIdentifier(row.2)
            row.1.widthAnchor.constraint(equalToConstant: 150).isActive = true
        }
        let alert = NSAlert()
        alert.messageText = loc("edit.renumber.title")
        alert.accessoryView = form
        alert.addButton(withTitle: loc("edit.renumber.ok"))
        alert.addButton(withTitle: loc("edit.cancel"))
        StandBack.beginSheet(alert, for: window) { [weak self] response in
            guard response == .alertFirstButtonReturn, let self else { return }
            guard let a = Double(start.stringValue), let b = Double(step.stringValue) else {
                return self.showNotice(loc("edit.error.renumberValues"))
            }
            Task {
                await editor.renumberSelection(
                    of: cues, start: a, increment: b, prefix: prefix.stringValue, suffix: suffix.stringValue)
            }
        }
    }

    /// View > Select Cue... / Move Playhead to Cue...: asks for a cue number and then selects that
    /// cue as a click would (the playhead follows), or only moves the playhead. A button fills in the
    /// playhead's cue (in this window the one the GO area names, whichever list GO is on). It is for the list the
    /// keys are in as the command is chosen, in a sheet on its window: moved in another list, the playhead would
    /// leave the next GO here on the wrong cue.
    func promptCue(movePlayhead: Bool) {
        let list = keyList
        guard let window = list.view.window else { return }
        let sheet = CuePromptSheet(
            titleKey: movePlayhead ? "menu.view.movePlayheadToCue" : "menu.view.selectCue",
            hasPlayhead: !movePlayhead,
            playheadAvailable: (list === cueList ? standingByCue : list.playheadCue) != nil)
        cuePrompt = sheet
        sheet.window.appearance = window.appearance
        sheet.onDone = { [weak self, weak list] number, usePlayhead in
            guard let self else { return }
            cuePrompt = nil
            guard let list else { return }
            if usePlayhead {
                if list !== cueList {
                    if let head = list.playheadCue { list.selectAsUser([head]) }
                } else if let head = standingByCue {
                    choose(cue: head)
                }
                return
            }
            guard let number, let problem = applyCueNumber(number, movePlayhead: movePlayhead, in: list) else {
                return
            }
            // A footer notice in Edit Mode too: a modal alert here would swallow Space while it is up.
            quietNotice(problem, error: false)
        }
        if let presentSheet { return presentSheet(sheet.window) }
        StandBack.beginSheet(sheet.window, on: window) { sheet.cancel() }
    }

    /// The dialog's answer for Select Cue / Move Playhead to Cue in `list` (this window's when nil). Nil:
    /// done; else the notice to show.
    func applyCueNumber(_ text: String, movePlayhead: Bool, in list: CueListViewController? = nil) -> String? {
        let list = list ?? cueList
        if text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return loc("cue.prompt.empty") }
        guard let id = list.cue(numbered: text) else { return String(format: loc("cue.prompt.notFound"), text) }
        if movePlayhead { list.setPlayhead(id) } else { list.selectAsUser([id]) }
        return nil
    }

    /// The inspector's jump button: the target becomes the selection as a click would make it (inspector
    /// and playhead follow), in its own list if that is another one (QLab 5, manual p. 127). A target that is
    /// a cue list or cart is chosen as its row in the sidebar would be.
    func jumpToTarget(_ id: ModelID) {
        if isTargetList(id) { return choose(list: id) }
        guard let list = store.model?.cueLists.first(where: { Self.contains(id, in: $0.cues) }) else { return }
        if cueList.listID != list.id { cueList.showList(list.id) }
        cueList.selectAsUser([id])
    }

    func loadToTime(_ id: ModelID, _ seconds: Double) {
        onCueAction?(.load(cue: id, at: seconds))
    }

    static func plain(_ v: Double) -> String { Int(exactly: v).map(String.init) ?? String(v) }

    /// The workspace's name (set by the app as the engine reports it); Show Mode adds a suffix.
    var workspaceName = loc("window.main.title") {
        didSet {
            refreshTitle()
            for open in listWindows { open.workspaceName = titledName }
            inspectorWindow?.workspaceName = titledName
        }
    }

    /// The window's title: the workspace, then the cue list it shows (QLab's "workspace — list").
    func refreshTitle() {
        let list = cueList.listID.flatMap { id in store.model?.cueLists.first { $0.id == id }?.name }
        let named = list.map { String(format: loc("window.main.title.list"), titledName, $0) } ?? titledName
        window?.title = isShowMode ? String(format: loc("window.main.title.showMode"), named) : named
        missingFilesController?.retitle(workspaceName)
        statusController?.retitle(workspaceName)
    }

    /// The footer's cue count follows the model (adds, deletes, a new snapshot).
    /// The shown list's playhead cue, with its notes; a skipped one too (a GO there moves the
    /// playhead on and starts nothing).
    /// The styled parts of the masthead's notes when it holds `text` (they were counted in those words).
    func mastheadRuns(for text: String) -> [JSONValue]? {
        masthead.notesView.string == text ? masthead.notesView.styledRuns : nil
    }

    func syncMasthead() {
        let cue = standingByCue.flatMap { store.cueByID($0) }
        let elsewhere = cueList.showsCart ? nil : store.goListName(notShown: cueList.listID)
        masthead.showsCart = cueList.showsCart
        cueToolbar.refusesGroup = cueList.showsCart
        masthead.show(standby: cue, name: cue?.listName(lookup: store.targetByID), goList: elsewhere)
        applyMastheadShown()
        syncFooterGoList()
        cueList.syncPointer()
        sidebar.goElsewhere = cueList.showsCart ? nil : store.goListElsewhere(notShown: cueList.listID)
        for open in listWindows { open.syncGoLabel() }
        syncLoadBar()
    }

    /// With the GO area put away the footer says which list GO fires while it is not the one shown.
    private func syncFooterGoList() {
        let name = cueList.showsCart ? nil : store.goListName(notShown: cueList.listID)
        // While notes are typed the GO area keeps their cue's line, and says nothing of another list.
        let said = !masthead.isHidden && masthead.goList == name
        footer.showGoList(said ? nil : name)
    }

    /// A cart has no playhead to stand by: in Show Mode the window shows no masthead over one (QLab 5,
    /// manual p. 136). The footer's toggle keeps what it asked for, which comes back with a cue list.
    var hidesMastheadOverCart: Bool { isShowMode && cueList.showsCart }

    func applyMastheadShown() {
        let hidden = !(wanted[.masthead] ?? LayoutArea.masthead.shownByDefault) || hidesMastheadOverCart
        if masthead.isHidden != hidden { masthead.isHidden = hidden }
    }

    /// The Toolbox shows the order the workspace holds (this window's own move shows at once, before the echo).
    func syncToolbox() { toolbox.show(store.toolboxOrder) }

    /// A larger row needs a taller least list (a medium row is what `minCueListHeight` and the least window hold).
    /// A larger row needs a taller least list (a medium row is what `minCueListHeight` and the least window hold).
    /// A cart wants one whole row of tiles in view (up to the medium tile's height, with room for a sideways
    /// scroller). That is not a minimum, which would make the window taller the first time a cart is shown at
    /// the least size: the divider moves up instead, the room coming out of the inspector above its least.
    func syncRowSizeMinimums() {
        let extra = max(0, store.cueListRowSize.rowHeight - RowSize.medium.rowHeight)
        let least = Self.minCueListHeight + extra
        if cueListMinHeight?.constant != least { cueListMinHeight?.constant = least }
        // The strip over another computer's show, and the one that asks, take their room beside them, not from them.
        let strip =
            (remoteStrip.isHidden ? 0 : RemoteStrip.height)
            + (askStrip.isHidden && updateStrip.isHidden ? 0 : QuietStrip.height)
        window?.minSize = NSSize(width: window?.minSize.width ?? 800, height: Self.minWindowHeight + extra + strip)
        if cueList.showsCart { makeRoomForCartRow() } else { restoreInspectorHeightAfterCart() }
    }

    /// The inspector's preferred height is what the divider follows, so the cart's room is taken by lowering
    /// it for as long as the cart shows (the inspector's own content keeps what it needs); the grid fits its
    /// one row of tiles to what is left (`CartGridView.fit`). A list gets the preferred height back, and
    /// layout saves keep it meanwhile.
    private func makeRoomForCartRow() {
        guard !inspector.view.isHidden, let content = window?.contentView,
            let preferred = inspectorHeightConstraint
        else { return }
        content.layoutSubtreeIfNeeded()
        let tile = min(store.cartTileSize.tileHeight, RowSize.medium.tileHeight)
        let wanted = tile + 2 * CartGridView.inset + Self.sidewaysScrollerHeight
        let give = min(wanted - cueList.view.frame.height, inspector.view.frame.height - Self.minInspectorHeight)
        guard give > 0 else { return }
        if inspectorHeightBeforeCart == nil { inspectorHeightBeforeCart = preferred.constant }
        preferred.constant = inspector.view.frame.height - give
    }

    func restoreInspectorHeightAfterCart() {
        guard let before = inspectorHeightBeforeCart else { return }
        inspectorHeightBeforeCart = nil
        inspectorHeightConstraint?.constant = before
    }

    /// The cue list has applied a change: the syncs that read its shown list and tree run now.
    private func cueListApplied() {
        syncRowSizeMinimums()
        refreshTitle()
        syncSidebarList()
        syncMasthead()
        refreshFind()
    }

    /// Always audition is on or off (PB-09): the GO button's colour and word and the footer's words, here and in
    /// the workspace's list windows.
    func showAlwaysAudition(_ on: Bool) {
        masthead.alwaysAudition = on
        let text = on ? FooterBar.auditionText(store.model, warnings: store.warnings) : nil
        footer.showAudition(text)
        for open in listWindows { open.showAudition(text) }
    }

    func syncFooterCount() {
        let model = store.model
        let carts = model?.cueLists.filter(\.isCart).count ?? 0
        footer.showCount(cues: model?.cueCount ?? 0, lists: (model?.cueLists.count ?? 0) - carts, carts: carts)
        // Where the sound of an audition goes, or that patch's name, may have changed.
        showAlwaysAudition(store.alwaysAudition)
        syncFooterWarnings()
    }

    /// The footer's warnings button counts the rows the Warnings page lists, and the page, if made, is
    /// given them: it is live.
    /// With `changed` (a runtime change), only a cue that has a row, problems or a runtime reason can
    /// change the count, so a busy show does not rescan the cue tree for every tick (as the sidebar).
    func syncFooterWarnings(changed: Set<ModelID>? = nil) {
        if let changed,
            !changed.contains(where: {
                footerWarned.contains($0) || store.problems[$0] != nil || store.cueStates[$0]?.reason != nil
            })
        {
            return
        }
        announceTemplateFallback()
        let rows = WarningRows.make(store: store)
        footerWarned = Set(rows.compactMap(\.cue))
        footer.showWarnings(count: rows.count)
        warningsController?.show(rows)
    }

    private var footerWarned: Set<ModelID> = []

    /// New could not copy the default template and made a blank workspace: the footer says so,
    /// naming the template, once.
    private func announceTemplateFallback() {
        guard !toldTemplateFallback,
            let notice = store.warnings.first(where: { $0.json["code"]?.stringValue == "template_unavailable" }),
            let why = ProblemText.namedDetail(notice)
        else { return }
        toldTemplateFallback = true
        footer.showNotice(why, error: true, tooltip: why)
    }

    private var toldTemplateFallback = false

    /// View > Switch Sidebar Between Lists and Active Cues: shows the sidebar on the other of its two tabs.
    func toggleSidebarTab() {
        sidebar.showTab(sidebar.tabs.selectedSegment == 0 ? 1 : 0)
        setVisible(.sidebar, true)
    }

    /// The targets, that exist in the workspace, of the cues selected in the list the keys are in.
    private var existingTargets: [ModelID] {
        keyList.selectedTargets.filter { store.targetByID($0) != nil }
    }

    var canJumpToTargets: Bool { !existingTargets.isEmpty }

    /// Tools > Jump to Targets of Selected Cues, in the window of the list the keys are in. The targets
    /// become the selection as a click would make it, so the inspector and the playhead follow; Show Mode
    /// allows it (it fires and edits nothing).
    /// Targets spread over several lists: the first one's list is shown, the others there are kept. A first
    /// target that is a cue list or cart is shown itself; in a list window that has no inspector or sidebar,
    /// only its list changes.
    func jumpToTargets() {
        let targets = existingTargets
        let shown = keyList
        if let first = targets.first, isTargetList(first) {
            return shown === cueList ? choose(list: first) : shown.showList(first)
        }
        guard let first = targets.first,
            let list = store.model?.cueLists.first(where: { Self.contains(first, in: $0.cues) })
        else { return }
        if shown.listID != list.id { shown.showList(list.id) }
        shown.selectAsUser(targets.filter { shown.node($0) != nil })
    }

    private func syncSidebarList() {
        sidebar.syncSelection()
    }

    private func wire(_ button: NSButton?, _ action: Selector) {
        button?.target = self
        button?.action = action
    }

    /// The mouse reaches none of these under a sheet; a screen reader's press does, and is no GO there. Panic
    /// All stops the show whatever is up.
    private var isAsking: Bool { masthead.isUnderQuestion }
    @objc private func goClicked() { if !isAsking { onGo?() } }
    @objc private func pauseAllClicked() { if !isAsking { onPauseAll?() } }
    @objc private func resumeAllClicked() { if !isAsking { onResumeAll?() } }
    @objc private func panicClicked() { onPanic?() }
    @objc private func resetAllClicked() { if !isAsking { onResetAll?() } }

    /// Whether the operator types in the key window, whichever it is, or in a window of this workspace whose
    /// typing an edit or another selection would end; has a menu open; or holds a control.
    var isOperatorBusy: Bool {
        let lists = [cueList] + listWindows.map(\.cueList)
        let windows = lists.map { $0.view.window } + [inspectorWindow?.window, keyWindow()]
        return windows.contains { $0.map(CueListViewController.isTyping) ?? false }
            || lists.contains(where: \.isFollowOnHold)
    }

    /// Commits what is typed in the inspector, in the cell being edited in the cue list or in a list window,
    /// and in the masthead notes, and waits for the engine's answers; false when an edit was invalid or
    /// refused (Save, Close, Quit stop).
    func commitPendingEdits() async -> Bool {
        endLostGesture()
        var ok = true
        if let edit = cueList.takeCellEdit() { ok = await editor.setCell(edit.column, of: edit.id, text: edit.text) }
        for open in listWindows {
            guard let edit = open.cueList.takeCellEdit() else { continue }
            ok = await open.editor.setCell(edit.column, of: edit.id, text: edit.text) && ok
        }
        if let notes = masthead.pendingNotes() {
            // Refused notes raise their notice there and are not held: Close and Save go on. An
            // edit that never started (another typed edit is invalid) stops them.
            switch await editor.setNotes(of: notes.id, text: notes.text, runs: mastheadRuns(for: notes.text)) {
            case .saved: break
            case .notSaved: masthead.endTypingAfterRefusal()
            case .blocked:
                masthead.endTypingAfterRefusal()
                ok = false
            }
        }
        return await inspector.commitPendingEdits() && ok
    }

    /// A key with the left button up: key and mouse events share one queue, so a mouse-up queued before
    /// this key has been handled, and a drag still under way has lost its release. It ends here, and a
    /// follow it held runs at once, before the key acts on the selection. A mouse-up queued just after
    /// this key finds the drag over: its last movement is dropped, and what was dragged so far stays.
    func endLostGesture() {
        guard cueList.isGestureHeld, !cueList.isLeftButtonDown() else { return }
        inspector.endGestures()
        cueList.followHeldNow()
    }

    /// A report about a workspace that is gone must not float on over the next one.
    func windowWillClose(_ notification: Notification) {
        stopSavingLayout()
        inspector.endGestures()
        sidebar.endScrub()
        // A sheet still up holds the window: it would never go. A sheet ends
        // as its Cancel would (the app closes a workspace with one up, at Close or when the engine
        // closes the doc).
        if let window, let sheet = window.attachedSheet { window.endSheet(sheet, returnCode: .cancel) }
        pasteSheet = nil
        statusController?.close()
        inspector.effectWindows.closeAll()
        settingsController?.close()
        missingFilesController?.close()
        showFiles?.close()
        closeListWindows()
        closeInspectorWindow()
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        onCloseRequest?()
        return false
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    func setVisible(_ area: LayoutArea, _ visible: Bool) {
        if isShowMode, Self.hiddenInShowMode.contains(area) { return }
        wanted[area] = visible
        show(area, visible)
        // The footer's one button (and View > Masthead) hides the GO button, standby line and cue
        // toolbar together; the toolbar keeps its own View menu item. Show Mode keeps the toolbar away.
        if area == .masthead {
            wanted[.toolbar] = visible
            if !isShowMode { show(.toolbar, visible) }
        }
        saveLayout()
    }

    func show(_ area: LayoutArea, _ visible: Bool) {
        switch area {
        case .toolbar:
            // While Find holds the row, the toggle only decides what comes back when it closes.
            if find.isOpen {
                find.toolbarWasHidden = !visible
            } else if loadTime.isOpen {
                loadTime.toolbarWasHidden = !visible
            } else {
                cueToolbar.isHidden = !visible
            }
        case .masthead:
            masthead.isHidden = !visible || hidesMastheadOverCart
            syncFooterGoList()
        case .toolbox: toolbox.isHidden = !visible
        case .inspector:
            if let popped = inspectorWindow {
                // Popped out, the inspector's view is never hidden: Show Mode only locks it, and the
                // toggle shows or hides its window.
                if !isShowMode { visible ? popped.show() : popped.window?.orderOut(nil) }
            } else {
                if !visible { inspector.endGestures() }
                inspector.view.isHidden = !visible
            }
        case .sidebar: setSidebarInSplit(visible)
        }
        if visible { applyPendingSplit(area) }
        footer.toggles[area]?.state = visible ? .on : .off
        footer.toggles[area]?.isEnabled = !(isShowMode && Self.hiddenInShowMode.contains(area))
    }

    /// Hiding the last arranged subview of a split view (`isHidden`) makes AppKit pin the one before it to
    /// the trailing edge twice, with offsets that contradict ("Conflicting constraints detected", one
    /// constraint broken). The sidebar leaves the split instead, and comes back at its end.
    private func setSidebarInSplit(_ shown: Bool) {
        let view = sidebar.view
        if shown, view.superview == nil {
            horizontalSplit.addArrangedSubview(view)
            horizontalSplit.setHoldingPriority(NSLayoutConstraint.Priority(251), forSubviewAt: 1)
        } else if !shown, view.superview != nil {
            // Removing a view does not go through `WorkspaceWindow.makeFirstResponder`: focus inside it would
            // fall to the window, and the keys would drive nothing. Asking for nil sends it to the cue list.
            let held = (window?.firstResponder as? NSView)?.isDescendant(of: view) == true
            horizontalSplit.removeArrangedSubview(view)
            view.removeFromSuperview()
            if held { _ = window?.makeFirstResponder(nil) }
        }
    }

    func isVisible(_ area: LayoutArea) -> Bool {
        switch area {
        case .toolbar:
            if find.isOpen { return !find.toolbarWasHidden }
            return loadTime.isOpen ? !loadTime.toolbarWasHidden : !cueToolbar.isHidden
        case .masthead: return !masthead.isHidden
        case .toolbox: return !toolbox.isHidden
        case .inspector:
            if let popped = inspectorWindow { return popped.window?.isVisible == true }
            return !inspector.view.isHidden
        case .sidebar: return sidebar.view.superview != nil
        }
    }

    private func buildContent() -> NSView {
        findBar.isHidden = true
        loadBar.isHidden = true
        // The GO area, toolbar and list share one column; the sidebar stands beside all of it from the
        // window's top, and the inspector under both spans the window's width (QLab's arrangement).
        // The Toolbox stands beside the cue list, under the toolbar; the list gives up the room it takes.
        let listRow = NSStackView(views: [toolbox, cueList.view])
        listRow.orientation = .horizontal
        listRow.spacing = 0
        listRow.distribution = .fill
        toolbox.widthAnchor.constraint(equalToConstant: ToolboxView.width).isActive = true
        for v in [toolbox, cueList.view] {
            v.topAnchor.constraint(equalTo: listRow.topAnchor).isActive = true
            v.bottomAnchor.constraint(equalTo: listRow.bottomAnchor).isActive = true
        }
        let column = NSStackView(views: [masthead, cueToolbar, findBar, loadBar, listRow])
        column.orientation = .vertical
        column.spacing = 0
        column.distribution = .fill
        for v in [masthead, cueToolbar, findBar, loadBar, listRow] {
            v.widthAnchor.constraint(equalTo: column.widthAnchor).isActive = true
        }
        let listMin = cueList.view.heightAnchor.constraint(greaterThanOrEqualToConstant: Self.minCueListHeight)
        listMin.isActive = true
        cueListMinHeight = listMin
        // These views have no intrinsic height; without explicit heights the stack stretches them.
        cueToolbar.heightAnchor.constraint(equalToConstant: 36).isActive = true
        findBar.heightAnchor.constraint(equalToConstant: 36).isActive = true
        loadBar.heightAnchor.constraint(equalToConstant: 36).isActive = true
        for v in [masthead, cueToolbar, findBar, loadBar] {
            v.setContentHuggingPriority(.required, for: .vertical)
            v.setContentCompressionResistancePriority(.required, for: .vertical)
        }
        cueList.view.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        listRow.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        topColumn = column

        horizontalSplit.isVertical = true
        column.widthAnchor.constraint(greaterThanOrEqualToConstant: Self.minCueListWidth).isActive = true
        horizontalSplit.dividerStyle = .thin
        horizontalSplit.addArrangedSubview(column)
        let sidebarWidth = sidebar.view.widthAnchor.constraint(equalToConstant: 280)
        sidebarWidth.priority = NSLayoutConstraint.Priority(300)
        sidebarWidth.isActive = true
        sidebarWidthConstraint = sidebarWidth

        verticalSplit.isVertical = false
        verticalSplit.delegate = self
        verticalSplit.onPress = { [weak self] in self?.pressDivider($0) ?? false }
        verticalSplit.dividerStyle = .thin
        verticalSplit.addArrangedSubview(horizontalSplit)
        verticalSplit.addArrangedSubview(inspector.view)
        verticalSplit.setHoldingPriority(NSLayoutConstraint.Priority(250), forSubviewAt: 0)
        verticalSplit.setHoldingPriority(NSLayoutConstraint.Priority(251), forSubviewAt: 1)
        inspector.view.heightAnchor.constraint(greaterThanOrEqualToConstant: Self.minInspectorHeight).isActive = true
        let inspectorHeight = inspector.view.heightAnchor.constraint(equalToConstant: Self.defaultInspectorHeight)
        // Like the sidebar's: below what a divider drag needs, so a dragged height stays.
        inspectorHeight.priority = NSLayoutConstraint.Priority(300)
        inspectorHeight.isActive = true
        inspectorHeightConstraint = inspectorHeight

        remoteStrip.isHidden = true
        let stack = NSStackView(views: [remoteStrip, verticalSplit, updateStrip, askStrip, footer])
        stack.orientation = .vertical
        stack.spacing = 0
        stack.distribution = .fill
        for v in [remoteStrip, verticalSplit, updateStrip, askStrip, footer] {
            v.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        }
        footer.heightAnchor.constraint(equalToConstant: 36).isActive = true
        footer.setContentHuggingPriority(.required, for: .vertical)
        footer.setContentCompressionResistancePriority(.required, for: .vertical)
        verticalSplit.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        return stack
    }
}

extension WorkspaceWindowController {
    /// Only the files a cue of `kind` plays, as a drop accepts them (`CueEditor.audioExtensions`,
    /// `videoExtensions`).
    static func filePanel(for kind: NewCueKind) -> URL? {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.prompt = loc("inspector.target.choosePrompt")
        let extensions = kind == .video ? CueEditor.videoExtensions : CueEditor.audioExtensions
        panel.allowedContentTypes = extensions.sorted().compactMap { UTType(filenameExtension: $0) }
        return StandBack.runModal(panel) == .OK ? panel.url : nil
    }
}
