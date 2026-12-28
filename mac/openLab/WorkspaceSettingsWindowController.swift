// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// The workspace settings window (UI-01, AUD-07, WS-07, PB-02, PB-03). QLab 5 has it in the
/// File menu (Cmd-,) and behind the footer gear: General (the panic fade and the time between GOs),
/// Keys, Audio (the output patch table, `+Audio`, and the volume limits), OSC and Network. It reads
/// and writes through its `WorkspaceSettingsModel`.
@MainActor
final class WorkspaceSettingsWindowController: NSWindowController, NSTextFieldDelegate, NSWindowDelegate,
    NSTabViewDelegate
{
    let model: WorkspaceSettingsModel
    /// Sized before its tabs are added: a zero-sized tab view lays its tab strip out at a negative width.
    let tabs = NSTabView(frame: NSRect(x: 0, y: 0, width: 320, height: 240))
    /// The pages that send their own edits, in the order of the pages.
    private(set) var panes: [any SettingsPane] = []
    /// The field editor of every text field in the window.
    let plainEditor = PlainFieldEditor.make()
    /// The categories on the left and the bar of the shown category's pages above them (`+Pages`).
    let categoryTable = NSTableView()
    let pageBar = NSSegmentedControl()
    var pageBarCategory: SettingsCategory?
    var syncingCategories = false

    // General
    let panicField = SettingsField(key: "panic")
    let goIntervalField = SettingsField(key: "goInterval")
    let autoLoadCheck = NSButton(checkboxWithTitle: loc("settings.general.autoLoad"), target: nil, action: nil)
    let keyUpCheck = NSButton(checkboxWithTitle: loc("settings.general.keyUp"), target: nil, action: nil)
    let autoNumberCheck = NSButton(
        checkboxWithTitle: loc("settings.general.autoNumber"), target: nil, action: nil)
    let autoNumberField = SettingsField(key: "autoNumber")
    let autosaveCheck = NSButton(checkboxWithTitle: loc("settings.general.autosave"), target: nil, action: nil)
    let backupAutoCheck = NSButton(
        checkboxWithTitle: loc("settings.general.backupAuto"), target: nil, action: nil)
    let backupBeforeCheck = NSButton(
        checkboxWithTitle: loc("settings.general.backupBefore"), target: nil, action: nil)
    let rotateCheck = NSButton(checkboxWithTitle: loc("settings.general.rotate"), target: nil, action: nil)
    let activeTopCheck = NSButton(
        checkboxWithTitle: loc("settings.general.activeTop"), target: nil, action: nil)
    /// Opens the workspace's folder in Finder, at its backups folder when there is one.
    let revealBackupsButton = NSButton(
        title: loc("settings.general.revealBackups"), target: nil, action: nil)
    let backupsSizeLabel = NSTextField(labelWithString: "")
    /// How the folder is shown in Finder; a test sets it.
    var revealInFinder: @MainActor ([URL]) -> Void = { NSWorkspace.shared.activateFileViewerSelecting($0) }
    let lockPlayheadCheck = NSButton(
        checkboxWithTitle: loc("settings.general.lockPlayhead"), target: nil, action: nil)
    let copyMediaCheck = NSButton(checkboxWithTitle: loc("settings.general.copyMedia"), target: nil, action: nil)
    /// Display size of the cue list's rows (QLab 5, General, Display): one radio button per size.
    let rowSizeButtons: [RowSize: NSButton] = Dictionary(
        uniqueKeysWithValues: RowSize.allCases.map {
            (
                $0,
                NSButton(radioButtonWithTitle: loc("settings.general.rowSize.\($0.rawValue)"), target: nil, action: nil)
            )
        })
    /// Display size of a cart's tiles (QLab 5, General, Display): one radio button per size.
    let cartTileSizeButtons: [RowSize: NSButton] = Dictionary(
        uniqueKeysWithValues: RowSize.allCases.map {
            (
                $0,
                NSButton(radioButtonWithTitle: loc("settings.general.rowSize.\($0.rawValue)"), target: nil, action: nil)
            )
        })
    /// The two start-cue rows (QLab 5, General): a tick and the cue's number each, and a line under the
    /// row that says what is wrong with the cue it names.
    let openCueCheck = NSButton(checkboxWithTitle: loc("settings.general.openCue"), target: nil, action: nil)
    let openCueField = SettingsField(key: "openCue")
    let closeCueCheck = NSButton(checkboxWithTitle: loc("settings.general.closeCue"), target: nil, action: nil)
    let closeCueField = SettingsField(key: "closeCue")
    let openCueLine = NSTextField(wrappingLabelWithString: "")
    let closeCueLine = NSTextField(wrappingLabelWithString: "")
    /// Rows ticked whose number has not been given yet: the tick is only the operator's, nothing is
    /// stored until a cue is named.
    var startCuesAwaitingNumber: Set<StartCue> = []
    /// The rows of the lines under the two start-cue rows, hidden while they are empty.
    var startCueLineRows: [NSGridRow] = []
    // Audio: the patch table (`+Audio`) and the volume limits beside it.
    let maxLimitField = SettingsField(key: "limitMax")
    let minLimitField = SettingsField(key: "limitMin")
    let patchAddButton = NSButton(title: loc("settings.audio.newPatch"), target: nil, action: nil)
    /// The table (made again when its rows change) and the view it sits in, in a scroll view.
    var patchGrid = NSGridView()
    let patchGridHolder = WidthWatchingView()
    /// One per patch row, in table order; rebuilt when the rows change.
    var patchNameFields: [SettingsField] = []
    var patchDevicePopups: [NSPopUpButton] = []
    var patchEditButtons: [NSButton] = []
    var patchRemoveButtons: [NSButton] = []
    var patchProblemLabels: [NSTextField] = []
    var shownPatchTable: PatchTableState?
    /// The patch editor last opened; each patch's editor lives as long as this window does.
    var patchEditor: PatchEditorWindowController?
    var patchEditors: [ModelID: PatchEditorWindowController] = [:]
    /// The effect windows of the workspace, which its patch editors open theirs with.
    var effectWindows: EffectWindows?
    /// Whether an opened patch editor is put on screen (a scenario run draws it off screen).
    var presentsEditors = true
    /// Whether the video settings' modal dialogs (the route editor, a stage's resize dialog) are
    /// run on screen when opened; the test bundle drives them off screen, where a modal run would
    /// wait for input that never comes.
    static var runsDialogs = true

    // OSC page (`+Osc`): the access switch, the listening port, its state and this Mac's addresses.
    let oscEnabledCheck = NSButton(checkboxWithTitle: loc("settings.osc.enabled"), target: nil, action: nil)
    let oscPortField = SettingsField(key: "oscPort")
    let oscPortStatus = NSTextField(wrappingLabelWithString: "")
    let oscTextPortField = SettingsField(key: "oscTextPort")
    let oscTextPortStatus = NSTextField(wrappingLabelWithString: "")
    let oscAddressesLabel = NSTextField(wrappingLabelWithString: "")

    // OSC passcode table (NET-02); built and drawn in `+Osc`.
    let oscAddButton = NSButton(title: loc("settings.osc.add"), target: nil, action: nil)
    let oscGrid = NSGridView()
    let oscNoneLabel = NSTextField(labelWithString: loc("settings.osc.noPasscode"))
    /// The No Passcode row's View, Edit and Control boxes.
    var oscNoneRights: [NSButton] = []
    /// One per passcode row, in table order; rebuilt when the rows change.
    var oscCodeFields: [SettingsField] = []
    var oscViewBoxes: [NSButton] = []
    var oscEditBoxes: [NSButton] = []
    var oscControlBoxes: [NSButton] = []
    var oscDeleteButtons: [NSButton] = []
    /// The rows as last drawn.
    var shownOsc: [OscRow]?

    let networkAddButton = NSButton(title: loc("settings.network.add"), target: nil, action: nil)
    let networkGrid = NSGridView()
    /// The name, host and port fields of every row, in row order.
    var networkFields: [SettingsField] = []
    var networkMessagePopups: [NSPopUpButton] = []
    var networkTransportPopups: [NSPopUpButton] = []
    var networkInterfacePopups: [NSPopUpButton] = []
    /// The interfaces this Mac has, read each time the table is drawn.
    let networkInterfaces: () -> [NetworkInterface]
    var networkDeleteButtons: [NSButton] = []
    /// The width constraints of the name and host fields; the table gives them what its width
    /// leaves after the fixed columns.
    var networkNameWidths: [NSLayoutConstraint] = []
    var networkHostWidths: [NSLayoutConstraint] = []
    var networkInterfaceWidths: [NSLayoutConstraint] = []
    var networkScroll: NSScrollView?
    /// The sentence over the destinations table while it has none.
    var networkEmptyLabel: NSTextField?
    /// The same over the patch table.
    var patchEmptyLabel: NSTextField?
    var shownNetwork: [NetworkPatchRow]?

    // Key map (`+Keys`): one recorder, clear button and reason line per action.
    var keyFields: [WorkspaceKey: HotkeyRecorder] = [:]
    var keyCaptureButtons: [WorkspaceKey: NSButton] = [:]
    var keyClearButtons: [WorkspaceKey: NSButton] = [:]
    var keyReasons: [WorkspaceKey: NSTextField] = [:]
    /// The action a key was just pressed for: its field is about to be left with it.
    var keyPressed: WorkspaceKey?

    // Custom OSC addresses (`+OscControls`): one field and Capture button per action.
    var oscControlFields: [OscControlAction: SettingsField] = [:]
    var oscCaptureButtons: [OscControlAction: NSButton] = [:]
    /// That OSC is held back (Output Overrides), on the OSC access page and over the addresses.
    let oscInputOffLabels = [NSTextField(wrappingLabelWithString: ""), NSTextField(wrappingLabelWithString: "")]
    /// The row waiting for the next OSC message (Capture); nil: none.
    var oscCaptureAction: OscControlAction?
    /// The last request switching the engine's wait for a message.
    var oscCaptureRequest: Task<Void, Never>?

    /// The Video pages (stages, their routing to displays, the displays), in their own file.
    let videoPane: VideoSettingsPane
    let videoRoutingPane: VideoSettingsPane
    let videoDevicesPane: VideoSettingsPane
    /// The MIDI Outputs page and the Controls category's MIDI page.
    let midiPane: MidiSettingsPane
    let midiControlsPane: MidiSettingsPane
    /// The Audio Inputs page.
    let inputsPane: AudioInputsPane
    /// The Collaboration page: who may join this show from another computer.
    let collaborationPane: CollaborationPane
    /// The Audition page: where auditioned cues play (PB-09).
    let auditionPane: AuditionPane
    /// The Cue Templates page: the cue types and the inspector of the picked one (CUE-10).
    let templatesPane: CueTemplatesPane
    /// Each stage's editor (one window per stage, as long as this window lives) and the one last
    /// opened; the route editor sheet while it is up (`+Video`).
    var stageEditors: [ModelID: StageEditorWindowController] = [:]
    var stageEditor: StageEditorWindowController?
    var routeEditor: RouteEditorController?

    /// Everything typed or clicked in the fields and tables, on its way to the engine one after another.
    let edits: SettingsEdits
    /// The operator closed the window: a refusal that comes later brings it back. Not when it went with
    /// its workspace, nor while it was never on screen.
    private var returnsOnRefusal = false
    /// Another workspace's show is running (its window is in Show Mode); the app says.
    var showElsewhere: () -> Bool = { false }
    /// Carries a refusal's reason to the workspace's footer and show log while a show runs, when this
    /// window must not come in front of it.
    var onQuietRefusal: (String) -> Void = { _ in }
    /// The workspace templates page's button: opens the window that manages them.
    var onManageTemplates: (() -> Void)?
    /// That page, which names the default template, is shown: the app gives it the listing.
    var onShowTemplates: (() -> Void)?
    /// Which template a new workspace copies; hidden until the engine has said.
    let defaultTemplateLabel = NSTextField(labelWithString: "")
    /// That page is on show in an open window.
    var showsTemplates: Bool {
        window?.isVisible == true && shownPage == .workspaceTemplates && !model.store.isRemote
    }

    let messageLabel = NSTextField(wrappingLabelWithString: "")
    /// The footer's Import and Export buttons, and what they use (`+Transfer`).
    let importButton = NSButton(title: loc("settings.transfer.import"), target: nil, action: nil)
    let exportButton = NSButton(title: loc("settings.transfer.export"), target: nil, action: nil)
    var importSheet: SettingsImportSheet?
    /// The other open workspaces an import can read from (the app fills it in).
    var otherWorkspaces: () -> [SettingsSource] = { [] }
    /// The panels, and the sheet's place, are seams: a test gives its own answers.
    var chooseImportFile: @MainActor () -> URL? = { SettingsFilePanels.chooseFile() }
    var chooseExportFile: @MainActor (String) -> URL? = { SettingsFilePanels.chooseSaveLocation($0) }
    var presentImportSheet: (@MainActor (NSWindow) -> Void)?
    /// The pages that take a dropped patch (`+Transfer`).
    var patchDrops: [PatchKind: PatchDropView] = [:]
    let doneButton = DoneButton(title: loc("settings.done"), target: nil, action: nil)

    var subs: [AnyCancellable] = []
    // Menu-tracking observers: held only while the window is open, removed when it closes.
    private var observers: [NSObjectProtocol] = []
    private var fitQueued = false
    /// How many times the controls were rebuilt (tests: an unchanged status rebuilds nothing).
    private(set) var renderCount = 0
    var lastDrawn: WorkspaceSettingsModel.DisplayState?
    /// Greys what another computer's show does not allow.
    private let remoteLock = RemoteLock()
    /// That show could not be edited when its rights last changed.
    private var wasLocked = false
    /// Asks now and then where another computer's patches and routes are, while the window shows.
    private var following: Task<Void, Never>?
    /// A popup's menu is open: rebuilding its items would close it under the operator's hand.
    private var menuOpen = false

    /// `networkInterfaces` is where the Network page reads this Mac's interfaces (tests give their own).
    init(store: WorkspaceStore, networkInterfaces: @escaping () -> [NetworkInterface] = NetworkInterfaces.current) {
        self.networkInterfaces = networkInterfaces
        model = WorkspaceSettingsModel(store: store)
        edits = SettingsEdits(model: model)
        videoPane = VideoSettingsPane(store: store, section: .outputs)
        videoRoutingPane = VideoSettingsPane(store: store, section: .routing)
        videoDevicesPane = VideoSettingsPane(store: store, section: .devices)
        templatesPane = CueTemplatesPane(store: store)
        midiPane = MidiSettingsPane(store: store, section: .outputs)
        midiControlsPane = MidiSettingsPane(store: store, section: .controls)
        inputsPane = AudioInputsPane(store: store)
        collaborationPane = CollaborationPane(store: store)
        auditionPane = AuditionPane(store: store)
        let window = PanicKeyWindow(
            // Wide enough by default for a device's whole name in the patch table, also as the
            // system output's choice names it.
            contentRect: NSRect(x: 0, y: 0, width: 900, height: 710),
            styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        window.title = loc("settings.title")
        window.identifier = NSUserInterfaceItemIdentifier(AX.settingsWindow)
        window.isReleasedWhenClosed = false
        super.init(window: window)
        // Esc (after the panic it always is) ends a wait for an OSC message.
        window.onCancel = { [weak self] in self?.endOscCapture() }
        window.contentView = buildContent()
        window.center()
        edits.onAnswer = { [weak self] refused in self?.answered(refused: refused) }
        videoPane.onEditStage = { [weak self] stage in self?.openStageEditor(stage) }
        auditionPane.onEdit = { [weak self] row, value in self?.editAuditionOutput(row, value) }
        templatesPane.inspector.onEditPatch = { [weak self] id in self?.openPatchEditor(id) }
        templatesPane.inspector.onEditStage = { [weak self] id in self?.openStageEditor(id) }
        templatesPane.inspector.onOpenVideoSettings = { [weak self] in self?.show(page: .video) }
        templatesPane.inspector.onOpenMidiSettings = { [weak self] in self?.show(page: .midi) }
        templatesPane.inspector.onOpenInputSettings = { [weak self] in self?.show(page: .audioInputs) }
        videoRoutingPane.onEditRoute = { [weak self] route in self?.openRouteEditor(route) }
        for pane in [videoPane, videoRoutingPane] {
            pane.makeGrip = { [weak self] kind, id, n in
                self?.makeGrip(kind: kind, id: id, number: n) ?? PatchGripView(kind: kind)
            }
        }
        // Published before they change: the sinks use the delivered value and render after it.
        subs.append(store.$status.sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.$model.sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.oscCaptured.sink { [weak self] address in self?.oscCaptured(address) })
        // Show Mode locks the copy-media switch.
        subs.append(store.$showMode.removeDuplicates().sink { [weak self] _ in self?.renderSoon() })
        subs.append(store.rightsChanged.sink { [weak self] in MainActor.assumeIsolated { self?.lockForRights() } })
        // The table is drawn from what the model last read from the engine, whoever asked for it.
        subs.append(model.$patches.sink { [weak self] _ in self?.renderSoon() })
        subs.append(model.$devices.sink { [weak self] _ in self?.renderSoon() })
        // The patches themselves changing (an undo, another client): their cue output counts and
        // names are read again, so a choice made in a row is never sent for an out-of-date patch.
        subs.append(
            store.$model.map { $0?.patches ?? [] }.removeDuplicates().dropFirst().sink { [weak self] _ in
                self?.rereadSoon()
            })
        // A device lost, back or opened changes where patches resolve; the engine's patch warnings
        // and device states say so, and the table reads the resolutions again.
        subs.append(store.$warnings.removeDuplicates().sink { [weak self] _ in self?.rereadSoon() })
        subs.append(
            store.$status.map { $0?.outputs.map(\.state) }.removeDuplicates().sink { [weak self] _ in
                self?.rereadSoon()
            })
        // Taller than the pages need by the message row's two lines, which never take the pages' room.
        // Wide enough that Output Routing's scaling choice reads whole beside its guides. Its display
        // column is then about 187 pt with overlay scroll bars and 170 pt with an always-shown (legacy
        // 17 pt) one; a display name wider than that is cut with an ellipsis, its whole name in the
        // tooltip (with its size, "Built-in Retina Display (3024 × 1964)" needs 235 pt).
        window.contentMinSize = NSSize(width: 808, height: 710)
        window.delegate = self
        tabs.delegate = self
        // The table takes its width only once its tab is laid out, after the lines were wrapped:
        // they are wrapped again then (on the next turn, not inside the layout pass).
        patchGridHolder.onWidthChange = { [weak self] in
            guard let self, !self.fitQueued else { return }
            self.fitQueued = true
            DispatchQueue.main.async { [weak self] in
                MainActor.assumeIsolated {
                    self?.fitQueued = false
                    self?.fitProblemLines()
                }
            }
        }
        syncCategories()
        render()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    // MARK: Menu tracking

    private func trackMenus() {
        guard observers.isEmpty else { return }
        let center = NotificationCenter.default
        observers.append(
            center.addObserver(forName: NSMenu.didBeginTrackingNotification, object: nil, queue: .main) {
                [weak self] _ in MainActor.assumeIsolated { self?.menuOpen = true }
            })
        observers.append(
            center.addObserver(forName: NSMenu.didEndTrackingNotification, object: nil, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated {
                    self?.menuOpen = false
                    self?.renderSoon()
                }
            })
    }

    /// The observers live from showing to closing.
    override func showWindow(_ sender: Any?) {
        returnsOnRefusal = false
        trackMenus()
        super.showWindow(sender)
    }

    /// A refusal line is about the tab it came from.
    func tabView(_ tabView: NSTabView, didSelect tabViewItem: NSTabViewItem?) {
        endKeyCapture()
        endOscCapture()
        midiControlsPane.endCapture()
        syncCategories()
        // A refusal that came while the window was closed is read at its next opening, on any page.
        if !returnsOnRefusal { edits.forgetRefusals() }
        for pane in panes { pane.messageLabel.stringValue = "" }
        model.keyRefusal = nil
        render()
        showMessage()
        if shownPage == .workspaceTemplates, !model.store.isRemote { onShowTemplates?() }
    }

    func windowDidResignKey(_ notification: Notification) { endKeyCapture() }

    /// Every text field here is edited in `plainEditor`, which runs no spelling, grammar, substitution
    /// or data checks.
    func windowWillReturnFieldEditor(_ sender: NSWindow, to client: Any?) -> Any? {
        client is NSTextField ? plainEditor : nil
    }

    /// A problem line under a patch wraps at the table's width, which follows the window's.
    func windowDidResize(_ notification: Notification) { fitProblemLines() }

    /// Each problem line wraps at the width its cell gives it as laid out now, and its row is as
    /// tall as the text there: the grid sizes a merged row from a guess that left a blank band
    /// under a two-line warning.
    func fitProblemLines() {
        window?.contentView?.layoutSubtreeIfNeeded()
        var changed = false
        for label in patchProblemLabels where label.frame.width > 100 {
            let width = label.frame.width
            let needs = ceil(
                label.cell?.cellSize(forBounds: NSRect(x: 0, y: 0, width: width, height: 10_000)).height ?? 0)
            guard let row = patchGrid.cell(for: label)?.row else { continue }
            if abs(label.preferredMaxLayoutWidth - width) > 0.5 || row.height != needs {
                label.preferredMaxLayoutWidth = width
                label.invalidateIntrinsicContentSize()
                row.height = needs
                changed = true
            }
        }
        if changed { window?.contentView?.layoutSubtreeIfNeeded() }
    }

    /// However the operator closes the window (Done, Cmd-W, its close button), what is typed in it is
    /// committed now, never by the next opening. A refusal brings the window back (`answered`).
    func windowWillClose(_ notification: Notification) {
        window?.makeFirstResponder(nil)
        templatesPane.inspector.effectWindows.closeAll()
        following?.cancel()
        following = nil
        endRouteEditor()
        endOscCapture()
        midiControlsPane.endCapture()
        edits.forgetRefusals()
        returnsOnRefusal = true
        model.keyRefusal = nil
        messageLabel.stringValue = ""
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        menuOpen = false
    }

    // MARK: Showing

    /// Brings the window up and reads the engine's state. The task's value tells tests it is done.
    @discardableResult
    func present() -> Task<Void, Never> {
        showWindow(nil)
        // No caret in a field: the next Space (GO, in an operator's hands) would replace its text. One
        // typed in already keeps it: opening the window again is not leaving the field.
        if !fieldWithCaretIsTyped { window?.makeFirstResponder(nil) }
        if showsTemplates { onShowTemplates?() }
        if model.store.isRemote { followElsewhere() }
        return Task {
            await model.refresh()
            await videoPane.refresh()
            await midiPane.refresh()
            await inputsPane.refresh()
            await collaborationPane.refresh()
            midiControlsPane.render()
            render()
        }
    }

    /// Another computer says nothing by itself of a device chosen for a patch, or a display for a route.
    private func followElsewhere() {
        guard following == nil else { return }
        following = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 3_000_000_000)
                guard let self, !Task.isCancelled else { return }
                if model.store.isLinkDown { continue }
                await model.refresh()
                await model.store.refreshVideoOutputs()
            }
        }
    }

    /// The rights in another computer's show, its mode or the link to it changed. What is typed when that locks
    /// the settings is dropped: it is not sent then, nor when they open again.
    private func lockForRights() {
        guard model.store.isRemote else { return }
        let locked = model.store.editRefusal != nil
        if locked, let field = fieldWithCaret {
            if let field = field as? SettingsField { field.dropTyped() } else { field.abortEditing() }
        }
        if wasLocked, !locked {
            // What was refused for that is no longer so, and what is shown may be old.
            edits.forgetRefusals()
            rereadSoon()
        }
        wasLocked = locked
        redraw()
    }

    private func renderSoon() {
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { self?.render() } }
    }

    /// Reads devices and resolutions again once (only while the window shows: closed, it reads
    /// them when presented); the table is drawn from the model's sinks.
    private func rereadSoon() {
        guard window?.isVisible == true else { return }
        model.rereadSoon()
    }

    // MARK: Building

    private func buildWorkspaceTemplatesTab() -> NSView {
        let manage = NSButton(
            title: loc("settings.workspaceTemplates.manage"), target: self, action: #selector(manageTemplatesClicked))
        manage.setAX(AX.settingsManageTemplates)
        // A long name is cut in its middle, whole in the tooltip, and never widens the window.
        defaultTemplateLabel.lineBreakMode = .byTruncatingMiddle
        defaultTemplateLabel.setContentCompressionResistancePriority(.init(1), for: .horizontal)
        defaultTemplateLabel.setAX(AX.settingsDefaultTemplate)
        defaultTemplateLabel.isHidden = true
        let column = NSStackView(views: [defaultTemplateLabel, manage])
        column.orientation = .vertical
        column.alignment = .leading
        column.spacing = 12
        return column
    }

    /// Names the default template on the Saved Templates page.
    func show(templates listing: TemplateListing) {
        let text = listing.defaultShown.map { String(format: loc("settings.workspaceTemplates.default"), $0) }
        defaultTemplateLabel.stringValue = text ?? ""
        defaultTemplateLabel.toolTip = text
        defaultTemplateLabel.isHidden = text == nil
    }

    @objc private func manageTemplatesClicked() { onManageTemplates?() }

    private func buildContent() -> NSView {
        let general = buildGeneralTab()
        let files = buildFilesTab()
        let display = buildDisplayTab()

        let contents: [(label: String, view: NSView, pane: (any SettingsPane)?, id: String)] = [
            (loc(SettingsPage.general.titleKey), general, nil, "general"),
            (loc(SettingsPage.files.titleKey), files, nil, "files"),
            (loc(SettingsPage.display.titleKey), display, nil, "display"),
            (loc(SettingsPage.keys.titleKey), buildKeysTab(), nil, "keys"),
            (loc(SettingsPage.midiControls.titleKey), midiControlsPane.view, midiControlsPane, "midiControls"),
            (loc(SettingsPage.oscControls.titleKey), buildOscControlsTab(), nil, "oscControls"),
            (loc(SettingsPage.cueTemplates.titleKey), templatesPane.view, templatesPane, "cueTemplates"),
            (
                loc(SettingsPage.workspaceTemplates.titleKey), buildWorkspaceTemplatesTab(), nil, "workspaceTemplates"
            ),
            (loc(SettingsPage.audio.titleKey), buildAudioTab(), nil, "audio"),
            (loc(SettingsPage.audioInputs.titleKey), inputsPane.view, inputsPane, "audioInputs"),
            (loc(SettingsPage.osc.titleKey), buildOscTab(), nil, "osc"),
            (loc(SettingsPage.network.titleKey), buildNetworkTab(), nil, "network"),
            (loc(SettingsPage.video.titleKey), videoPane.view, videoPane, "video"),
            (loc(SettingsPage.videoRouting.titleKey), videoRoutingPane.view, videoRoutingPane, "videoRouting"),
            (loc(SettingsPage.videoDevices.titleKey), videoDevicesPane.view, videoDevicesPane, "videoDevices"),
            (loc(SettingsPage.midi.titleKey), midiPane.view, midiPane, "midi"),
            (loc(SettingsPage.collaboration.titleKey), collaborationPane.view, collaborationPane, "collaboration"),
            (loc(SettingsPage.audition.titleKey), auditionPane.view, auditionPane, "audition"),
        ]
        for (label, view, pane, id) in contents {
            if let pane { panes.append(pane) }
            let item = NSTabViewItem(identifier: id)
            item.label = label
            let holder: NSView
            if let kind = Self.dropKind(of: id) {
                let drop = PatchDropView(kind: kind)
                configureDrop(drop)
                patchDrops[kind] = drop
                holder = drop
            } else {
                holder = NSView()
            }
            view.translatesAutoresizingMaskIntoConstraints = false
            holder.addSubview(view)
            // The tables take the pane's height.
            if id == "files" || id == "osc" || id == "network" || id.hasPrefix("audio") || id == "cueTemplates"
                || id.hasPrefix("video")
                || id == "midi" || id == "collaboration"
            {
                view.bottomAnchor.constraint(equalTo: holder.bottomAnchor, constant: -16).isActive = true
            }
            // The key map's two columns and the patch and stage tables share the pane's width, so a long name wraps or is cut in its own.
            if id == "files" || id == "keys" || id == "oscControls" || id.hasPrefix("audio") || id == "network"
                || id == "cueTemplates"
                || id.hasPrefix("video") || id.hasPrefix("midi") || id == "collaboration" || id == "audition"
            {
                view.trailingAnchor.constraint(equalTo: holder.trailingAnchor, constant: -16).isActive = true
            }
            NSLayoutConstraint.activate([
                view.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: 16),
                view.trailingAnchor.constraint(lessThanOrEqualTo: holder.trailingAnchor, constant: -16),
                view.topAnchor.constraint(equalTo: holder.topAnchor, constant: 16),
            ])
            item.view = holder
            tabs.addTabViewItem(item)
        }
        tabs.setAX(AX.settingsTabs)
        // The category list and the page bar choose the page; the tab view only holds them.
        tabs.tabViewType = .noTabsNoBorder
        buildPageBar()

        messageLabel.setAX(AX.settingsMessage)
        messageLabel.textColor = .systemRed
        doneButton.setAX(AX.settingsDone, label: loc("settings.done"))
        doneButton.keyEquivalent = "\r"
        doneButton.target = self
        doneButton.action = #selector(doneClicked)

        // The line takes two lines at most, cut after that, in a row of fixed height: a long
        // refusal never moves the page above it.
        messageLabel.maximumNumberOfLines = 2
        messageLabel.font = .systemFont(ofSize: 11)
        messageLabel.lineBreakMode = .byWordWrapping
        messageLabel.cell?.wraps = true
        messageLabel.cell?.truncatesLastVisibleLine = true
        let bottom = NSStackView(views: [importButton, exportButton, messageLabel, doneButton])
        configureTransferButtons()
        bottom.heightAnchor.constraint(equalToConstant: 32).isActive = true
        bottom.orientation = .horizontal
        // The line takes the free width, so Done stays at the right edge with or without a message.
        bottom.distribution = .fill
        bottom.alignment = .centerY
        messageLabel.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        doneButton.setContentHuggingPriority(.required, for: .horizontal)
        messageLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let pages = NSStackView(views: [pageBar, tabs])
        pages.orientation = .vertical
        pages.alignment = .leading
        pages.distribution = .fill
        pages.spacing = 8
        for v in [pageBar, tabs] { v.widthAnchor.constraint(equalTo: pages.widthAnchor).isActive = true }
        let body = NSStackView(views: [buildCategoryList(), pages])
        body.orientation = .horizontal
        body.alignment = .top
        body.spacing = 8
        body.distribution = .fill
        pages.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        let root = NSStackView(views: [body, bottom])
        root.orientation = .vertical
        root.alignment = .width
        root.spacing = 10
        // The tabs take any height the window is given; the Done row keeps its own.
        root.distribution = .fill
        tabs.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        body.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        categoryTable.enclosingScrollView?.heightAnchor.constraint(equalTo: body.heightAnchor).isActive = true
        pages.heightAnchor.constraint(equalTo: body.heightAnchor).isActive = true
        bottom.setContentHuggingPriority(.required, for: .vertical)
        root.edgeInsets = NSEdgeInsets(top: 12, left: 12, bottom: 12, right: 12)
        // Every tab fills the window's width, whatever its page would choose for itself (the Keys
        // page's wrapping labels would otherwise size the tab view to them).
        pages.widthAnchor.constraint(equalTo: root.widthAnchor, constant: -24 - 8 - Self.categoryWidth)
            .isActive = true
        return root
    }

    func row(_ title: String?, _ control: NSView, _ suffix: Any?) -> NSStackView {
        var views: [NSView] = title.map { [NSTextField(labelWithString: $0), control] } ?? [control]
        if let suffix = suffix as? String {
            views.append(NSTextField(labelWithString: suffix))
        } else if let suffix = suffix as? NSView {
            views.append(suffix)
        }
        let stack = NSStackView(views: views)
        stack.orientation = .horizontal
        stack.spacing = 8
        return stack
    }

    // MARK: Drawing the model

    /// Redraws every control from the model. Called after each answer and each status change.
    func render() {
        let state = model.displayState
        guard state != lastDrawn, !menuOpen else { return }
        // A cleared `lastDrawn` asks for a full redraw (a refused edit puts the engine's text back).
        let forced = lastDrawn == nil
        lastDrawn = state
        renderCount += 1
        remoteLock.lift(model.store)
        renderOsc(state, forced: forced)
        renderOscAccess()
        renderNetwork(state.network, forced: forced)
        renderKeys(state.keys, refusal: state.keyRefusal)
        renderOscControls()
        renderGeneral()
        renderPatches(forced: forced)
        edits.forgetGoneRows()
        lockPages()
        showMessage()
    }

    /// Greys what another computer's show does not allow, on the pages drawn here; the panes do their own.
    private func lockPages() {
        guard model.store.isRemote else { return }
        for item in tabs.tabViewItems {
            guard let page = (item.identifier as? String).flatMap(SettingsPage.init) else { continue }
            let hasPane = panes.contains { pane in item.view.map { pane.messageLabel.isDescendant(of: $0) } ?? false }
            if page.isTheComputers {
                remoteLock.put(model.store, over: item.view, whole: true)
            } else if !hasPane {
                remoteLock.put(model.store, over: item.view, open: patchEditButtons)
            }
        }
        let disk: [NSControl] = [
            autosaveCheck, backupAutoCheck, backupBeforeCheck, rotateCheck, revealBackupsButton, copyMediaCheck,
        ]
        let captures: [NSControl] = oscCaptureButtons.values.map { $0 }
        // A settings file holds devices, displays and passcodes.
        let files: [NSControl] = [importButton, exportButton]
        let theirs: [[NSControl]] = [disk, patchDevicePopups, networkInterfacePopups, captures, files]
        remoteLock.put(model.store, over: nil, theirs: theirs.flatMap { $0 })
    }

    /// The line at the foot: what was refused last, in red, else why something on the page is off in another
    /// computer's show.
    private func showMessage() {
        let refusal = model.message ?? ""
        let store = model.store
        let refused = store.editRefusal
        let note =
            store.isRemote
            ? shownPage.flatMap { RemoteText.settingsNote($0, refusal: refused, gaveUp: store.gaveUp(refused)) } : nil
        messageLabel.stringValue = refusal.isEmpty ? note ?? "" : refusal
        messageLabel.textColor = refusal.isEmpty && note != nil ? .secondaryLabelColor : .systemRed
    }

    private func renderGeneral() {
        for field in [panicField, goIntervalField, maxLimitField, minLimitField] {
            show(field)
            field.allow(enabled: field.engineText() != nil && model.store.editRefusal == nil)
        }
        show(autoNumberField)
        renderSwitches()
        renderStartCues()
    }

    /// Draws a field with what was sent from it and not answered yet, else with the engine's value.
    func show(_ field: SettingsField) { field.show(edits.shown(field.key) ?? field.engineText() ?? "") }

    /// Whether a table's rows stay as they are built, to be drawn in place: they are the engine's rows, or
    /// the caret is in one of their fields and a rebuild would take it. A row the engine no longer has is
    /// then hidden at once, the one with the caret apart; new rows wait until the caret has left.
    func keepsRows(_ fields: [SettingsField], now: [String], in grid: NSGridView) -> Bool {
        var built: [String] = []
        for field in fields.compactMap(\.row) where built.last != field { built.append(field) }
        let held = fields.first(where: \.isHeld)?.row
        guard built == now || held != nil else { return false }
        for field in fields {
            guard let row = field.row else { continue }
            grid.cell(for: field)?.row?.isHidden = row != held && !now.contains(row)
        }
        return true
    }

    static func format(_ seconds: Double) -> String {
        Int(exactly: seconds).map(String.init) ?? String(seconds)
    }

    // MARK: Actions

    @objc private func doneClicked() { window?.close() }

    /// Goes with the workspace (and takes its patch editors along, which otherwise outlive them both).
    /// The workspace is gone: text still typed is dropped (`commitPendingEdits` came before, in Edit Mode).
    override func close() {
        if let field = fieldWithCaret {
            if let field = field as? SettingsField { field.dropTyped() } else { field.abortEditing() }
        }
        for editor in patchEditors.values { editor.close() }
        for editor in stageEditors.values { editor.close() }
        endRouteEditor()
        endOscCapture()
        super.close()
        returnsOnRefusal = false
    }

    /// Commits what is being typed and waits for the engine's answers (entering Show Mode, Close, Quit;
    /// never Save). False: an edit was refused; the window is in front (not key: GO stays with the
    /// workspace) with the reason. In Show Mode nothing typed is committed and nothing is refused: only
    /// the operator leaving a field puts it into a running show.
    func commitPendingEdits() async -> Bool {
        guard !model.store.showMode else {
            await edits.answered()
            return true
        }
        let mark = edits.mark
        let before = panes.map(\.refusals)
        // The OSC port is the machine's: another workspace's show may be run over it.
        if oscPortField.isHeld, showElsewhere() { oscPortField.dropTyped() }
        if oscTextPortField.isHeld, showElsewhere() { oscTextPortField.dropTyped() }
        endTyping()
        templatesPane.inspector.effectWindows.commitTyping()
        await edits.answered()
        for pane in panes { await pane.answered() }
        // The patch editors share the message: theirs does not take the place of this window's own.
        let ownRefusal = edits.refusedSince(mark) ? model.message : nil
        let editorsTaken = await commitEditors()
        if let ownRefusal { model.message = ownRefusal }
        let refusing = zip(panes, before).first { $0.refusals != $1 }?.0
        guard edits.refusedSince(mark) || refusing != nil else { return editorsTaken }
        if window?.isVisible == true || returnsOnRefusal {
            bringBack(model.message ?? refusing?.messageLabel.stringValue ?? "")
        }
        return false
    }

    /// Show Mode comes on from outside: what is typed on a page it locks is sent before it does. What is typed
    /// in the window's own fields stays typed, as in any running show.
    func commitLockedPages() {
        if let field = fieldWithCaret, !(field is SettingsField) { endTyping() }
        templatesPane.inspector.effectWindows.commitTyping()
    }

    /// Commits a start-cue number still being typed. What a close or quit asks depends on it, so it is
    /// taken before they look; other typed settings wait until nothing has cancelled the close or quit.
    func commitStartCueEdits() async -> Bool {
        guard let field = fieldWithCaret, field === openCueField || field === closeCueField else { return true }
        return await commitPendingEdits()
    }

    /// The text field that holds the caret.
    private var fieldWithCaret: NSTextField? {
        (window?.firstResponder as? NSTextView)?.delegate as? NSTextField
    }

    private var fieldWithCaretIsTyped: Bool {
        window?.isVisible == true && (fieldWithCaret as? SettingsField)?.isTyped == true
    }

    /// Ends the typing in whichever field holds the caret, which commits it.
    func endTyping() {
        if window?.firstResponder is NSText { window?.makeFirstResponder(nil) }
    }

    /// Runs `step` for a button, box or pop-up of a table after the edits before it. What is being
    /// typed is committed first, as the click ends the typing.
    func act(_ key: String, _ step: @escaping @MainActor () async -> Bool) {
        endTyping()
        edits.add(key, step)
    }

    private func answered(refused: Bool) {
        redraw()
        // Refused after the window was closed: the operator still sees what the engine has and why. Only
        // while the engine is connected, whoever refused (the engine, or the app's own range check). With
        // no connection nothing is brought back: the workspace's own window already says the engine is
        // away, and a window put back then outlives the controller that would close it, on screen.
        if refused, returnsOnRefusal, model.store.connectionState == .connected { bringBack(model.message ?? "") }
    }

    /// In front without taking the keys. Never while a show runs: a click landing on it would take GO
    /// away; the reason goes to the footer and the show log, and stays here for the next opening.
    private func bringBack(_ reason: String) {
        guard !model.store.showMode, !showElsewhere() else { return onQuietRefusal(reason) }
        returnsOnRefusal = false
        trackMenus()
        window?.orderFront(nil)
        redraw()
    }

    /// Draws everything from the engine's state.
    func redraw() {
        lastDrawn = nil
        render()
    }

    func controlTextDidChange(_ obj: Notification) { (obj.object as? SettingsField)?.markTyped() }

    /// Return in a field commits it and leaves the window open (the Done button's Return key
    /// would otherwise close the window with the typed text never sent).
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        // Esc drops what was typed (the app has already panicked, which Esc does from any window):
        // the field shows the engine's value again and nothing is sent.
        if selector == #selector(NSResponder.cancelOperation(_:)) {
            endOscCapture()
            if let field = control as? SettingsField {
                field.dropTyped()
                edits.forgetRefusal(of: field.key)
            }
            redraw()
            return true
        }
        guard selector == #selector(NSResponder.insertNewline(_:)) else { return false }
        window?.makeFirstResponder(nil)
        return true
    }

    /// A field was left (Return, Tab, a click elsewhere): what was typed in it is sent, to the row it
    /// was typed in or, when that is gone by then, nowhere, with a line. An untouched one sends nothing.
    func controlTextDidEndEditing(_ notification: Notification) {
        guard let field = notification.object as? SettingsField else { return }
        if let text = field.takeTyped() {
            edits.add(field.key, showing: text, from: field) { [model] in
                if field.isRowGone { return model.rowGone() }
                return await field.send(text)
            }
        } else if !edits.isWaiting(field.key) {
            edits.forgetRefusal(of: field.key)
            startCueFieldLeftEmpty(field)
        }
        // The caret has left: rows that waited for it are drawn, once the editing has ended.
        DispatchQueue.main.async { [weak self] in MainActor.assumeIsolated { self?.redraw() } }
    }
}

/// The window's default button. While a field is being typed in, Return belongs to the field
/// (it commits the text); only with no text being edited does Return press Done.
final class DoneButton: NSButton {
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if window?.firstResponder is NSText { return false }
        return super.performKeyEquivalent(with: event)
    }
}

/// A flipped view that says when its width changes (the patch table's holder: its problem lines
/// wrap at that width).
@MainActor
final class WidthWatchingView: NSView {
    var onWidthChange: (() -> Void)?
    nonisolated override var isFlipped: Bool { true }

    override func setFrameSize(_ newSize: NSSize) {
        let before = frame.width
        super.setFrameSize(newSize)
        if frame.width != before { onWidthChange?() }
    }
}
