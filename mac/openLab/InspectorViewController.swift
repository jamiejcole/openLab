// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import Combine

/// Bottom inspector: the Basics tab for the selected cue (ED-01, CUE-01..CUE-03). Edits go to the
/// store as model commands; fields show the store's model, so a refused or invalid edit simply
/// puts the model's value back. A field being edited is never overwritten by a model change.
@MainActor
final class InspectorViewController: NSViewController, NSTextFieldDelegate, NSTextViewDelegate, NSTabViewDelegate {
    static let colours = ["none"] + CueKindStyle.basicColours + CueKindStyle.extendedColours
    /// The colour menus' items in order: none, the basic colours, the extended ones; nil is a separator.
    static let colourItems: [String?] =
        ["none", nil] + CueKindStyle.basicColours.map { Optional($0) } + [nil]
        + CueKindStyle.extendedColours.map { Optional($0) }
    static let continueModes = ["do_not_continue", "auto_continue", "auto_follow"]

    let store: WorkspaceStore
    let emptyLabel = NSTextField(labelWithString: loc("inspector.empty"))
    let tabView = InspectorPagesView()
    /// The tab titles, drawn flat at the left above the tab view (which draws none).
    let tabBar = InspectorTabBar()
    /// At the right of the tab bar: pops the inspector out into a window of its own, or back in.
    let popButton = NSButton()
    /// Whether the inspector is in a window of its own (`WorkspaceWindowController.popOutInspector`).
    private(set) var isPoppedOut = false
    var onPopToggle: (() -> Void)?
    /// A selection was applied (the popped-out window's title and count follow it).
    var onSelectionApplied: (() -> Void)?
    let numberField = NSTextField()
    let nameField = NSTextField()
    let preWaitField = NSTextField()
    let postWaitField = NSTextField()
    let targetField = TargetField()
    /// A Fade or Reset cue's target type: its cue, or an output patch (CT-10, CT-15).
    let targetTypePopup = NSPopUpButton()
    /// The output patch a Fade or Reset cue aimed at a patch acts on, shown in place of the cue number.
    let targetPatchPopup = NSPopUpButton()
    /// A file cue's Target, drawn as a path (shown in place of `targetField` while the cue has a file).
    let targetPath = TargetPathControl()
    /// The tab the user last chose on a cue of each type, for the session (QLab 5 keeps one per cue
    /// type): a cue without it shows its first tab and the choice stays (`syncTabs`).
    var chosenTabs: [String: String] = [:]
    /// The cue list chosen in the sidebar, shown in place of any cue (`showCueList`): nil while cues are.
    var shownCueList: ModelID?
    /// The list's name and number when an edit of it was refused: the refusal stays until one of them changes.
    var cueListRefusal: (id: ModelID, name: String, number: String?)?
    /// Each list's timecode settings last sent and not yet answered: a change made meanwhile is built on them,
    /// not on the model, or it would send the first change's field back.
    var timecodeSent: [ModelID: (settings: TimecodeSyncSettings, serial: Int)] = [:]
    var timecodeSerial = 0
    /// The Geometry thumbnail's read in flight (`loadMediaFrame`).
    var mediaFrameTask: Task<Void, Never>?
    /// The pictures of another computer's files.
    let remoteStills = RemoteStills()
    let cueListView = CueListInspectorView()
    /// The notes being shown: the list's own while one is.
    var shownNotes: NotesTextView { shownCueList == nil ? notesView : cueListView.notesView }
    /// The pins of `cueListView` to the inspector: active only while it is shown, since a hidden view's
    /// constraints still count and its content's height held the inspector above its least.
    var cueListPins: [NSLayoutConstraint] = []
    /// The type whose remembered tab the tab view is showing (the shown cue's kind).
    var shownKind = ""
    /// The cue whose tabs the tab view is showing, to tell a kind change on it from another cue.
    var shownTabCue: ModelID?
    /// The device each patch plays on on this Mac, as the engine last said (nil until it has); a patch
    /// not in it has no device here. For the I/O tab's output format.
    var patchDevices: [ModelID: String]?
    /// The patches whose device is not connected now (`device_missing`).
    var missingPatches: Set<ModelID> = []
    /// The output channel count of each device on this Mac, by name.
    var deviceChannels: [String: Int] = [:]
    /// The output devices the engine has open, as its last status said (their rates and channels).
    var openOutputs: [OutputStatus] = []
    private var rateSub: AnyCancellable?
    private var mappingSub: AnyCancellable?
    private var warningsSub: AnyCancellable?
    private var videoOutputsSub: AnyCancellable?
    private var midiRedrawSub: AnyCancellable?
    private var inputsRedrawSub: AnyCancellable?
    /// A list's Timecode tab follows what the list reads and the sources this Mac has.
    private var timecodeSub: AnyCancellable?
    private var remoteSub: AnyCancellable?
    /// The Timecode tab's status button: the app opens the Timecode Status window.
    var onShowTimecodeStatus: (() -> Void)?
    var patchReading: Task<Void, Never>?
    var patchReadAgain = false
    /// The patches the last read of their devices was for: the I/O tab reads again only when the
    /// patch list changed, not when it first fills after the read at load.
    var patchDevicesReadIDs: [ModelID] = []
    let hotkeyField = HotkeyRecorder()
    let hotkeyClear = NSButton(title: loc("inspector.hotkey.clear"), target: nil, action: nil)
    let secondTriggerPopup = NSPopUpButton()
    /// The second trigger's question, drawn beside or over its menu.
    let secondTriggerQuestion = NSTextField(labelWithString: "")
    let othersHeading = NSTextField(labelWithString: "")
    /// The Triggers tab's columns in their scroll view.
    private(set) var triggersPage: TriggersPage?
    let onReleaseCheck = NSButton(checkboxWithTitle: loc("inspector.onRelease"), target: nil, action: nil)
    /// Seams: the workspace's transport keys and the menu bar's keys, for hotkey validation.
    var transportKeys: (() -> TransportKeys)?
    var menuChords: @MainActor () -> Set<KeyChord> = HotkeyRules.currentMenuChords
    static let secondTriggers = [
        "nothing", "panic", "stop", "hard_stop", "hard_stop_and_restart", "devamp", "play_next", "play_previous",
    ]
    /// One radio button per group mode (`groupModes` order), with the chosen mode's name and what it does beside them.
    let groupModeRadios: [NSButton] = (0..<5).map { _ in NSButton(radioButtonWithTitle: "", target: nil, action: nil) }
    let groupModeTitle = NSTextField(labelWithString: "")
    let groupModeAbout = NSTextField(wrappingLabelWithString: "")
    let groupLoopCheck = NSButton(checkboxWithTitle: loc("inspector.groupLoop"), target: nil, action: nil)
    let groupShuffleCheck = NSButton(checkboxWithTitle: loc("inspector.groupShuffle"), target: nil, action: nil)
    /// The Mode tab, in the tab view only while a Group cue is selected.
    private var modeItem: NSTabViewItem?
    /// The Levels tab of an Audio cue (AUD-06, AUD-08) and the Fade tab of a Fade cue (CT-10), each in
    /// the tab view only while such a cue is selected.
    let audioLevels = LevelsPanel(isFade: false)
    /// The Trim tab of an Audio cue or a Video cue with sound, after its Levels tab.
    let trimLevels = LevelsPanel(isFade: false, isTrim: true)
    let fadeLevels = LevelsPanel(isFade: true)
    let fadeSettings = FadeSettingsPanel()
    let fadeGeometry = FadeGeometryPanel()
    /// A Fade's Audio FX tab: its rate fade.
    let fadeRate = FadeRatePanel()
    /// An Audio, Mic or Video cue's effects tab, the edits of effects and the windows opened from here.
    let cueEffects = CueEffectsPanel()
    /// The Video FX tab of a Video or Text cue, and a Fade's.
    let videoFx = VideoFxPanel()
    let fadeVideoFx = FadeVideoFxPanel()
    let effectEdits: EffectEdits
    let effectWindows: EffectWindows
    var effectSubs: Set<AnyCancellable> = []
    var levelsItem: NSTabViewItem?
    var trimItem: NSTabViewItem?
    var curveItem: NSTabViewItem?
    var fadeLevelsItem: NSTabViewItem?
    /// Every tab by identifier; `syncTabs` puts the shown cue's into the tab view in order.
    var tabItems: [String: NSTabViewItem] = [:]
    /// The Devamp Settings tab, in the tab view only while a Devamp cue is selected.
    let devampStartNextCheck = NSButton(checkboxWithTitle: loc("inspector.devamp.startNext"), target: nil, action: nil)
    let devampStopCheck = NSButton(checkboxWithTitle: loc("inspector.devamp.stopTarget"), target: nil, action: nil)
    let devampModePopup = NSPopUpButton()
    static let devampModes = ["current_slice", "looping_cue"]
    /// Clears the Target: an Audio cue's file or a control cue's target cue.
    let clearTargetButton = NSButton(title: "", target: nil, action: nil)
    /// Shows the Target's file in Finder (a file cue's); the I/O tab's file row has its own.
    let revealTargetButton = NSButton(title: "", target: nil, action: nil)
    /// Shows a file in Finder (a seam for tests).
    var revealFile: (URL) -> Void = { NSWorkspace.shared.activateFileViewerSelecting([$0]) }
    /// Looks for that file off the main thread before revealing it.
    let fileReach = FileReachChecker()
    /// Moves the selection to a control cue's target cue.
    let jumpTargetButton = NSButton(title: "", target: nil, action: nil)
    /// Beside the Target field: the target cue's name, or why there is none.
    let targetNote = NSTextField(labelWithString: "")
    /// A cue target's field holds a number and leaves the row to the note; a file path takes the row.
    lazy var targetFieldWidth = targetField.widthAnchor.constraint(equalToConstant: 90)
    /// The timing and loops tab of an Audio cue (AUD-11, AUD-12, AUD-14), in the tab view only while
    /// one is selected.
    let timeLoops = TimeLoopsPanel()
    var timeLoopsItem: NSTabViewItem?
    /// The same tab while several Audio or Video cues are selected: the play count alone.
    let batchLoops = BatchPlayControls()
    var batchLoopsItem: NSTabViewItem?
    /// A levels or fade edit sends only its changed `kind_fields`, but is built from the kind as the
    /// previous unanswered edit left it, so those fields start from what was sent (as `pendingTriggers`).
    var pendingKinds: [ModelID: JSONValue] = [:]
    static let groupModes = [
        "timeline", "playlist", "start_first_and_enter", "start_first_and_go_to_next", "start_random",
    ]
    /// A Wait or Fade cue's duration (QLab's Basics tab); empty and disabled for other cues.
    let durationField = NSTextField()
    /// The Load Time tab's one field, in the tab view only while a Load cue is selected (CT-14).
    let loadTimeField = NSTextField()
    var loadTimeItem: NSTabViewItem?
    /// A Target cue's New Target tab: the number of the cue its target acts on once it runs (CT-18).
    let newTargetField = NSTextField()
    /// The Network cue's Settings tab: its patch, message and Send. The pop-up's items follow the
    /// workspace's network patches; `networkPatchIDs[i]` is item i's patch (nil: separator, no patch).
    let networkPatchPopup = NSPopUpButton()
    /// The output patch of an Audio cue, or of a Video cue with sound (the I/O tab), and the patches
    /// its menu lists.
    let outputPatchPopup = NSPopUpButton()
    let editPatchButton = NSButton(title: loc("inspector.io.editPatch"), target: nil, action: nil)
    /// Opens the patch editor of a patch (set by the window controller).
    var onEditPatch: ((ModelID) -> Void)?
    /// Opens a stage's editor, and the workspace settings on the Video page (set by the window
    /// controller; a Video cue's I/O tab).
    var onEditStage: ((ModelID) -> Void)?
    var onOpenVideoSettings: (() -> Void)?
    /// A Video cue's rows of the I/O tab.
    let videoIO = VideoIOControls()
    /// A Mic cue's input rows of the I/O tab, and what opens the Audio Inputs settings page.
    let micIO = MicIOControls()
    var onOpenInputSettings: (() -> Void)?
    /// The list of audio inputs was asked for once (the engine sends its changes after that).
    var askedInputDevices = false
    var askedMidiDevices = false
    let geometry = GeometryControls()
    /// The Text cue's Text tab.
    let textPanel = TextPanel()
    /// The Timecode cue's Settings tab.
    let timecodePanel = TimecodePanel()
    /// The MIDI cue's Settings tab, and the Triggers tab's MIDI trigger.
    let midiPanel = MidiCuePanel()
    let midiTrigger = MidiTriggerRow()
    let timecodeTrigger = TimecodeTriggerRow()
    var midiCaptureSub: AnyCancellable?
    /// The cues a MIDI capture started from this inspector is for.
    var midiCaptureCues: [ModelID] = []
    /// A MIDI cue's patch menu: open the workspace's MIDI settings.
    var onOpenMidiSettings: (() -> Void)?
    var outputPatchIDs: [ModelID] = []
    var outputPatchNames: [String] = []
    /// The patch menu ends with a separator and "none" (built for a Video cue).
    var outputPatchHasNone = false
    /// The output-patch pop-up ends with an item for a patch the shown cue names and the
    /// workspace no longer has.
    var outputPatchGone = false
    let networkMessageField = LinesField()
    let networkSendButton = NSButton(title: loc("inspector.network.send"), target: nil, action: nil)
    /// The Network cue's fade (none or resend, 1D, 2D), its send rate and its duration, in the patch
    /// row as QLab's. `networkRateItems[i]` is the rate item i stands for.
    let networkFadePopup = NSPopUpButton()
    let networkRatePopup = NSPopUpButton()
    let networkDurationField = NSTextField()
    /// Its fade's controls, and the tab's layout for each kind of fade.
    let networkFade = NetworkFadePanel()
    /// Under the message: what to type, and where a fade's values go; in the caution colour while the
    /// message cannot be sent as it is.
    let networkTokenHint = NSTextField(wrappingLabelWithString: "")
    var networkRateItems: [Int] = []
    var networkPatchIDs: [ModelID?] = []
    var networkPatchNames: [String] = []
    let kindIcon = NSImageView()
    let notesView = NotesTextView()
    let colourPopup = NSPopUpButton()
    /// The second colour (shown once the cue has been started): the box unlocks the menu beside it.
    let secondColourCheck = NSButton(checkboxWithTitle: "", target: nil, action: nil)
    let secondColourPopup = NSPopUpButton()
    /// The second colour's box was ticked for the shown cues and no colour has been picked yet.
    var secondColourUnlocked = false
    let continuePopup = NSPopUpButton()
    let flaggedCheck = NSButton(checkboxWithTitle: loc("inspector.flagged"), target: nil, action: nil)
    let autoLoadCheck = NSButton(checkboxWithTitle: loc("inspector.autoLoad"), target: nil, action: nil)
    let armedCheck = NSButton(checkboxWithTitle: loc("inspector.armed"), target: nil, action: nil)
    let skipCheck = NSButton(checkboxWithTitle: loc("inspector.skipIfDisarmed"), target: nil, action: nil)
    /// The Triggers tab's switch of the hotkey trigger: off keeps the key and starts nothing.
    let hotkeyEnableCheck = NSButton(checkboxWithTitle: "", target: nil, action: nil)
    /// The Triggers tab's wall-clock trigger (TRG-05): its box, the time, the clock it is shown on
    /// (24-hour, AM, PM) and the days it fires on.
    let wallClockCheck = NSButton(checkboxWithTitle: "", target: nil, action: nil)
    let wallClockField = NSTextField()
    let wallClockFormatPopup = NSPopUpButton(frame: .zero, pullsDown: false)
    let wallClockDaysPopup = NSPopUpButton(frame: .zero, pullsDown: true)
    /// What the cue does to other cues as its action starts (the Triggers tab's right side).
    let fadeOthersCheck = NSButton(checkboxWithTitle: loc("inspector.fadeOthers"), target: nil, action: nil)
    let fadeOthersScopePopup = NSPopUpButton()
    let fadeOthersTimeField = NSTextField()
    let duckCheck = NSButton(checkboxWithTitle: loc("inspector.duckOthers"), target: nil, action: nil)
    let duckDbField = NSTextField()
    let duckTimeField = NSTextField()
    static let fadeOthersScopes = ["peers", "list", "all"]
    let messageLabel = NSTextField(labelWithString: "")
    /// The same for a Fade, on its Levels tab where its levels are set.
    let fadePreviewButton = NSButton(title: loc("inspector.preview"), target: nil, action: nil)
    /// The same switch at the foot of a Fade's Curve tab's column.
    let fadeCurvePreviewButton = NSButton(title: loc("inspector.preview"), target: nil, action: nil)
    /// And at the foot of its Audio FX tab's.
    let fadeFxPreviewButton = NSButton(title: loc("inspector.preview"), target: nil, action: nil)
    /// And of its Video FX tab's.
    let fadeVideoFxPreviewButton = NSButton(title: loc("inspector.preview"), target: nil, action: nil)
    /// Choose... next to an Audio cue's file: opens the file chooser (set by the window controller).
    let chooseButton = NSButton(title: loc("inspector.target.choose"), target: nil, action: nil)
    var onChooseFile: ((ModelID) -> Void)?
    /// The jump button was clicked: the target cue to select.
    var onJumpToTarget: ((ModelID) -> Void)?
    /// A drag in the Levels or Time & Loops tabs starts or ends: it edits the selected cue all the way.
    var onGestureHold: ((Bool) -> Void)?
    /// Sends a transport action (set by the window controller).
    var onTransport: ((TransportAction) -> Void)?
    /// A Send button was pressed: the action goes once the text typed has been taken (the closure; false: it
    /// was refused, and nothing is sent).
    var onSend: ((TransportAction, @escaping @MainActor () async -> Bool) -> Void)?
    private var connectionSub: AnyCancellable?
    private var liveFadeSub: AnyCancellable?

    /// Show Mode (SM-01): every control is read-only and every edit path refuses, so a stray key
    /// or click during a performance cannot change the show.
    var isLocked = false {
        didSet {
            guard isLocked != oldValue else { return }
            applyLock()
            if isLocked {
                endGestures()
            } else {
                render()
            }
        }
    }

    /// Locked, but for the shown cues' notes and flag, and the waveform is read: what View alone allows in
    /// another computer's show.
    var notesOpen = false {
        didSet { if notesOpen != oldValue, isLocked { applyLock() } }
    }

    /// `notesOpen` for what is shown: a cue list's or cart's own notes and flag take the right to edit.
    private var cueNotesOpen: Bool { notesOpen && shownCueList == nil }

    /// The edit sent under `key` is one `notesOpen` leaves open.
    func opens(_ key: String) -> Bool { cueNotesOpen && (key == "\(InspectorField.notes)" || key == "flagged") }

    private(set) var selection: [ModelID] = []
    private var subscription: AnyCancellable?
    /// Fields typed in since their last commit or cancel. Only these count as "being edited": a
    /// focused field the user has not changed takes model updates (after Return, say).
    private(set) var dirty: Set<InspectorField> = []
    /// What each text field was last drawn with: what it held as its typing began.
    var drawnText: [InspectorField: String] = [:]
    /// Newest edit number per cue and control; a refusal only reverts when it is still the newest.
    private var editSeq: [String: Int] = [:]
    private var inFlight: [Int: Task<Void, Never>] = [:]
    private var nextTask = 0
    /// How many entries and edits were refused so far, here or by the engine, or could not be sent: whoever
    /// waits for typed text (`commitPendingEdits`, the Cue Templates page) sees from it that some was not taken.
    /// What was refused in an effect's window counts, an output's too.
    var refusals: Int { ownRefusals + effectEdits.refusals }
    private var ownRefusals = 0

    init(store: WorkspaceStore) {
        self.store = store
        effectEdits = EffectEdits(store: store)
        effectWindows = EffectWindows(edits: effectEdits)
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    /// What the inspector is on: the cue list chosen in the sidebar while one is, else the cues selected.
    var shownIDs: [ModelID] { shownCueList.map { [$0] } ?? selection }

    /// The one cue shown; a cue list chosen in the sidebar as the cue its settings are read on (`ListAsCue`).
    var cue: Cue? {
        guard shownIDs.count == 1, let id = shownIDs.first else { return nil }
        return modelCue(id)
    }

    /// The cue type whose template this inspector shows and edits instead of the workspace's cues (the Cue
    /// Templates page, CUE-10), nil for the workspace window's. It reads the template as a cue under the
    /// type's template id and sends its edits as template edits (`CueTemplates.rewrite`).
    private(set) var templateKind: String?

    /// Shows the template of the type `wireType` (nil: no template, the empty inspector).
    func showTemplate(_ wireType: String?) {
        templateKind = wireType
        _ = view
        // A template is no cue on the list: it has no number and no window of its own.
        popButton.isHidden = true
        markTemplateNumber()
        setSelection(wireType.map { [CueTemplates.id(for: $0)] } ?? [])
        // The same type again after a refusal or a model change: shown afresh.
        render(force: Set(InspectorField.allCases))
    }

    /// A template's Number field reads that it does not apply, off, whatever a render or the lock last did to it.
    func markTemplateNumber() {
        guard templateKind != nil else { return }
        numberField.isEnabled = false
        numberField.stringValue = ""
        numberField.placeholderString = loc("inspector.template.notApplicable")
    }

    /// The cue `id` as this inspector shows it: its template while it is the type's template id, else the
    /// workspace's cue, or the stand-in of the list or cart that has the id.
    func modelCue(_ id: ModelID) -> Cue? {
        if let kind = templateKind {
            guard id == CueTemplates.id(for: kind), let model = store.model else { return nil }
            return CueTemplates.shown(kind, in: model)
        }
        return store.model?.listAsCue(id) ?? store.cueByID(id)
    }

    /// `triggers`, `fade_and_stop_others` and `duck_others` are each replaced whole, so an edit made
    /// before the engine answered the previous one (the box ticked, then the time typed) must start
    /// from what was sent, not from the stale model. Per cue, by property.
    private var pendingWholes: [ModelID: [String: JSONValue]] = [:]
    static let wholeProperties: Set<String> = ["triggers", "fade_and_stop_others", "duck_others"]

    /// The selected cue as edits should see it: the model's, with unanswered whole properties applied.
    var cueForEdit: Cue? { cue.map(withPendingEdits) }

    func withPendingEdits(_ cue: Cue) -> Cue {
        var c = cue
        for (key, value) in pendingWholes[c.id] ?? [:] { c.raw.set(key, value) }
        if let k = pendingKinds[c.id] { c.raw.set("kind", k) }
        return c
    }

    /// The cue a drag under way began on. A panel holds that cue's values through the drag, so every
    /// edit of the drag goes to it, whatever is selected by the time it arrives.
    private var gestureCue: ModelID?

    /// The cue a kind edit is for: the drag's, gone if that cue has gone; else the selected one.
    var cueForKindEdit: Cue? {
        guard let gestureCue else { return cueForEdit }
        return modelCue(gestureCue).map(withPendingEdits)
    }

    /// A panel's drag begins or ends.
    func gestureHold(_ on: Bool) {
        gestureCue = on ? (gestureCue ?? cue?.id) : nil
        onGestureHold?(on)
    }

    /// Ends any drag under way, for every part of it at once: the panels, the cue it is bound to and
    /// the selection's hold. What was dragged goes to its cue, so a lost release drops nothing, and
    /// later events of the drag do nothing. Under Show Mode's lock the panels refuse the commit, so a
    /// drag not yet committed is given up.
    func endGestures() {
        timeLoops.waveform.endDrag()
        geometry.thumbnail.endDrag()
        geometry.endScrubbing()
        fadeGeometry.endScrubbing()
        fadeGeometry.path.canvas.endDrag()
        fadeSettings.endDrag()
        networkFade.endDrag()
        audioLevels.endGesture()
        trimLevels.endGesture()

        fadeLevels.endGesture()
        cueEffects.list.letGo()
        videoFx.list.letGo()
        videoFx.controls.letGo()
        fadeVideoFx.list.letGo()
        gestureHold(false)
    }

    func field(_ f: InspectorField) -> NSTextField? {
        switch f {
        case .number: return numberField
        case .name: return nameField
        case .preWait: return preWaitField
        case .postWait: return postWaitField
        case .target: return targetField
        case .duration: return durationField
        case .loadTime: return loadTimeField
        case .message: return networkMessageField
        case .newTarget: return newTargetField
        case .fadeOthersTime: return fadeOthersTimeField
        case .duckDb: return duckDbField
        case .duckTime: return duckTimeField
        case .wallClock: return wallClockField
        case .networkDuration: return networkDurationField
        case .networkFrom: return networkFade.fromField
        case .networkTo: return networkFade.toField
        case .notes: return nil
        }
    }

    // MARK: Layout

    override func loadView() {
        let root = NSView()
        root.setAX(AX.inspector)
        emptyLabel.setAX(AX.inspectorEmpty)
        emptyLabel.font = .systemFont(ofSize: 24, weight: .medium)
        emptyLabel.textColor = .tertiaryLabelColor
        for (f, id) in [
            (numberField, AX.inspectorNumber), (nameField, AX.inspectorName), (preWaitField, AX.inspectorPreWait),
            (postWaitField, AX.inspectorPostWait), (targetField, AX.inspectorTarget),
            (durationField, AX.inspectorDuration), (loadTimeField, AX.inspectorLoadTime),
            (networkMessageField, "inspector-network-message"), (newTargetField, AX.inspectorNewTarget),
            (fadeOthersTimeField, "inspector-fade-others-time"),
            (duckDbField, "inspector-duck-others-db"), (duckTimeField, "inspector-duck-others-time"),
            (wallClockField, AX.inspectorWallClockTime), (networkDurationField, "inspector-network-duration"),
            (networkFade.fromField, "inspector-network-from"), (networkFade.toField, "inspector-network-to"),
        ] {
            f.setAX(id)
            f.delegate = self
            f.lineBreakMode = .byTruncatingTail
            f.usesSingleLineMode = true
        }
        notesView.setAX(AX.inspectorNotes)
        for notes in [notesView, cueListView.notesView] {
            notes.delegate = self
            // Styled, as QLab 5's notes are (manual p. 127); pictures are not kept.
            notes.isRichText = true
            notes.importsGraphics = false
            notes.isAutomaticQuoteSubstitutionEnabled = false
            notes.isAutomaticDashSubstitutionEnabled = false
            notes.isVerticallyResizable = true
            notes.autoresizingMask = .width
            notes.font = .systemFont(ofSize: NSFont.systemFontSize)
            notes.typingAttributes = notes.styleBase.attributes
            notes.textContainerInset = NSSize(width: 2, height: 4)
        }
        colourPopup.setAX(AX.inspectorColour)
        continuePopup.setAX(AX.inspectorContinue)
        flaggedCheck.setAX(AX.inspectorFlagged)
        armedCheck.setAX(AX.inspectorArmed)
        chooseButton.setAX(AX.inspectorChoose)
        chooseButton.image = Icon.fieldChoose.image(loc("inspector.target.choose"), compact: true)
        // Glyph only (the Inspector keeps its width); the title stays as the name and tooltip.
        chooseButton.imagePosition = .imageOnly
        chooseButton.widthAnchor.constraint(greaterThanOrEqualToConstant: 60).isActive = true  // a usable click target
        chooseButton.toolTip = loc("inspector.target.choose")
        chooseButton.setAccessibilityLabel(loc("inspector.target.choose"))
        chooseButton.target = self
        chooseButton.action = #selector(chooseClicked)
        messageLabel.setAX(AX.inspectorMessage)
        messageLabel.textColor = .systemRed
        messageLabel.lineBreakMode = .byTruncatingTail
        messageLabel.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        secondColourPopup.setAX("inspector-second-colour")
        secondColourCheck.setAX("inspector-second-colour-on", label: loc("inspector.secondColour"))
        secondColourCheck.toolTip = loc("inspector.secondColour")
        // A lock (our own drawing) that opens: off is closed (no second colour), on is open.
        secondColourCheck.setButtonType(.toggle)
        secondColourCheck.isBordered = false
        secondColourCheck.title = ""
        secondColourCheck.imagePosition = .imageOnly
        secondColourCheck.image = Icon.colourLocked.image(loc("inspector.secondColour"), compact: true)
        secondColourCheck.alternateImage = Icon.colourUnlocked.image(loc("inspector.secondColour"), compact: true)
        secondColourCheck.widthAnchor.constraint(equalToConstant: 16).isActive = true
        autoLoadCheck.setAX("inspector-auto-load")
        skipCheck.setAX("inspector-skip-if-disarmed")
        for p in [colourPopup, secondColourPopup, continuePopup] {
            p.target = self
            p.action = #selector(popupChanged(_:))
        }
        for c in [flaggedCheck, armedCheck, autoLoadCheck, skipCheck, secondColourCheck] {
            c.target = self
            c.action = #selector(checkChanged(_:))
        }
        fillPopups()

        let scroll = NSScrollView()
        scroll.documentView = notesView
        scroll.hasVerticalScroller = true
        scroll.borderType = .bezelBorder
        scroll.heightAnchor.constraint(greaterThanOrEqualToConstant: 48).isActive = true

        func row(_ title: String, _ control: NSView) -> NSView {
            let label = NSTextField(labelWithString: title)
            label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            label.textColor = .secondaryLabelColor
            let s = NSStackView(views: [label, control])
            s.orientation = .vertical
            s.distribution = .fill
            s.alignment = .leading
            s.spacing = 2
            return s
        }
        func column(_ views: [NSView], width: CGFloat? = nil) -> NSStackView {
            let s = NSStackView(views: views)
            s.orientation = .vertical
            s.distribution = .fill
            s.alignment = .leading
            s.spacing = 8
            if let width { s.widthAnchor.constraint(equalToConstant: width).isActive = true }
            return s
        }
        // Number and Duration share a row, as do the two waits, so the five fields fit the inspector's
        // 240 pt height: stacked singly they overflowed and the top rows overlapped (#445).
        for f in [numberField, preWaitField, postWaitField, durationField] {
            f.widthAnchor.constraint(equalToConstant: 80).isActive = true
        }
        loadTimeField.widthAnchor.constraint(equalToConstant: 130).isActive = true
        newTargetField.widthAnchor.constraint(equalToConstant: 80).isActive = true
        kindIcon.widthAnchor.constraint(equalToConstant: 20).isActive = true
        let nameRow = NSStackView(views: [kindIcon, nameField])
        nameRow.spacing = 4
        nameField.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        // Labels sit left of their fields in one column, as in QLab's Basics.
        func labelled(_ title: String, _ control: NSView) -> NSView {
            let label = NSTextField(labelWithString: title)
            label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            label.textColor = .secondaryLabelColor
            label.alignment = .right
            label.widthAnchor.constraint(equalToConstant: 52).isActive = true
            let s = NSStackView(views: [label, control])
            s.spacing = 6
            s.alignment = .firstBaseline
            return s
        }
        // Wide enough for the longest mode's whole title.
        continuePopup.controlSize = .small
        continuePopup.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        continuePopup.widthAnchor.constraint(equalToConstant: 124).isActive = true
        let left = column(
            [
                labelled(loc("cuelist.col.number"), numberField),
                labelled(loc("cuelist.col.duration"), durationField),
                labelled(loc("cuelist.col.preWait"), preWaitField),
                labelled(loc("cuelist.col.postWait"), postWaitField),
                labelled(loc("inspector.continue"), continuePopup),
            ], width: 182)
        clearTargetButton.setAX("inspector-target-clear")
        clearTargetButton.isBordered = false
        clearTargetButton.image = Icon.fieldClear.image(loc("inspector.target.clear"), compact: true)
        clearTargetButton.toolTip = loc("inspector.target.clear")
        clearTargetButton.target = self
        clearTargetButton.action = #selector(clearTargetClicked)
        clearTargetButton.setContentHuggingPriority(.required, for: .horizontal)
        clearTargetButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        jumpTargetButton.setAX("inspector-target-jump")
        jumpTargetButton.isBordered = false
        jumpTargetButton.image = Icon.fieldJump.image(loc("inspector.target.jump"), compact: true)
        jumpTargetButton.toolTip = loc("inspector.target.jump")
        jumpTargetButton.target = self
        jumpTargetButton.action = #selector(jumpToTargetClicked)
        jumpTargetButton.setContentHuggingPriority(.required, for: .horizontal)
        jumpTargetButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        targetNote.setAX("inspector-target-note")
        targetNote.textColor = .secondaryLabelColor
        targetNote.lineBreakMode = .byTruncatingTail
        targetNote.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        targetNote.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        // Shown by `renderTarget`: until then they must not widen the inspector's least width.
        jumpTargetButton.isHidden = true
        targetNote.isHidden = true
        targetField.onDoubleClick = { [weak self] in self?.chooseClicked() }
        // Cue or Patch before the target, then the patch in the place of the number (QLab 5's Basics).
        targetTypePopup.setAX(AX.inspectorTargetType, label: loc("inspector.targetType"))
        targetPatchPopup.setAX(AX.inspectorTargetPatch, label: loc("inspector.targetPatch"))
        for p in [targetTypePopup, targetPatchPopup] {
            p.controlSize = .small
            p.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            p.target = self
            p.action = #selector(popupChanged(_:))
            p.isHidden = true
            p.setContentHuggingPriority(.required, for: .horizontal)
        }
        for key in ["inspector.targetType.cue", "inspector.targetType.patch"] {
            targetTypePopup.menu?.addItem(NSMenuItem(title: loc(key), action: nil, keyEquivalent: ""))
        }
        targetTypePopup.setContentCompressionResistancePriority(.required, for: .horizontal)
        // A long patch name truncates before it widens the inspector.
        targetPatchPopup.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        targetPatchPopup.widthAnchor.constraint(greaterThanOrEqualToConstant: 90).isActive = true
        targetPatchPopup.widthAnchor.constraint(lessThanOrEqualToConstant: 220).isActive = true
        targetPath.configure(id: "inspector-target-path", label: loc("cuelist.col.target")) { [weak self] in
            self?.chooseClicked()
        }
        configureRevealButton(revealTargetButton, id: "inspector-target-reveal")
        let targetRow = NSStackView(
            views: [
                targetTypePopup, targetPatchPopup, targetField, targetPath.box, targetNote, clearTargetButton,
                jumpTargetButton, revealTargetButton, chooseButton,
            ])
        targetRow.spacing = 6
        // The borderless 16 pt glyph buttons sit closer to what follows them, so the row (and the
        // inspector's least width) keeps room for the field and Choose at their least widths.
        targetRow.setCustomSpacing(4, after: clearTargetButton)
        targetRow.setCustomSpacing(4, after: jumpTargetButton)
        targetRow.setCustomSpacing(4, after: revealTargetButton)
        targetField.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        // A long path truncates; it must not hold the inspector, and so the window, wider.
        targetField.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        targetField.lineBreakMode = .byTruncatingMiddle  // the file name at the end is the part that matters
        Self.prefersWidth(targetField)
        chooseButton.setContentHuggingPriority(.required, for: .horizontal)
        chooseButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        let centre = column([
            row(loc("cuelist.col.name"), nameRow), row(loc("cuelist.col.target"), targetRow),
            row(loc("inspector.notes"), scroll),
        ])
        for v in centre.arrangedSubviews { v.widthAnchor.constraint(equalTo: centre.widthAnchor).isActive = true }
        nameRow.widthAnchor.constraint(equalTo: centre.widthAnchor).isActive = true
        targetRow.widthAnchor.constraint(equalTo: centre.widthAnchor).isActive = true
        scroll.widthAnchor.constraint(equalTo: centre.widthAnchor).isActive = true
        // The colour, then the second colour behind its box (QLab's lock), as swatches; the boxes under it
        // in QLab's order (manual pp. 127-128).
        // The column keeps the width it had (103 pt), so the inspector's least width does not grow: small
        // controls, the two menus as swatches only.
        for p in [colourPopup, secondColourPopup] {
            p.imagePosition = .imageOnly
            p.controlSize = .small
            p.widthAnchor.constraint(equalToConstant: 40).isActive = true
        }
        for c in [flaggedCheck, autoLoadCheck, armedCheck, skipCheck] {
            c.controlSize = .small
            c.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        }
        let colours = NSStackView(views: [colourPopup, secondColourCheck, secondColourPopup])
        colours.spacing = 3
        // As QLab's Basics: the colours and Flagged at the top, Auto-load, Armed and Skip if disarmed at the
        // foot of the column, and the Notes box takes the height between (no Preview button here: a cue's
        // preview is on its Time & Loops tab).
        let right = column([row(loc("inspector.colour"), colours), flaggedCheck], width: 103)
        right.setCustomSpacing(6, after: right.arrangedSubviews[0])
        right.addArrangedSubview(Self.columnFiller())
        let foot = NSStackView(views: [autoLoadCheck, armedCheck, skipCheck])
        foot.orientation = .vertical
        foot.distribution = .fill
        foot.alignment = .leading
        foot.spacing = 4
        right.addArrangedSubview(foot)
        let columns = NSStackView(views: [left, centre, right])
        columns.orientation = .horizontal
        columns.alignment = .top
        columns.distribution = .fill
        Self.clipsAtTheBottom(columns)
        centre.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        // The middle and right columns take the tab's height: Notes fills it, the foot boxes sit at its
        // bottom. Below the tab's least height they give way and the tab clips, as before.
        for stack in [centre, right] {
            let bottom = stack.bottomAnchor.constraint(equalTo: columns.bottomAnchor, constant: -8)
            bottom.priority = .defaultHigh
            bottom.isActive = true
        }
        scroll.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        centre.setHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        columns.spacing = 8

        let item = NSTabViewItem(identifier: "basics")
        item.label = loc("inspector.tab.basics")
        item.view = columns
        let triggers = triggersTab(row: row, column: column)
        modeItem = modeTab(row: row, column: column)
        loadTimeItem = loadTimeTab(row: row, column: column)
        let newTarget = newTargetTab(row: row, column: column)
        let devamp = devampTab(row: row, column: column)
        let network = networkTab(row: row, column: column)
        let io = ioTab(row: row, column: column)
        let geometryItem = geometryTab()
        let textItem = textTab()
        let videoFxItem = videoFxTab()
        let timecodeItem = timecodeTab()
        let midiItem = midiTab()
        let fadeGeometryItem = fadeGeometryTab()
        buildLevelsTabs()
        let fadeAudioFxItem = fadeAudioFxTab()
        let audioFxItem = audioFxTab()
        let fadeVideoFxItem = fadeVideoFxTab()
        buildTimeLoopsTab()
        for i in [
            item, triggers, devamp, network, io, geometryItem, fadeGeometryItem, newTarget, textItem, videoFxItem,
            timecodeItem, midiItem, fadeAudioFxItem, audioFxItem, fadeVideoFxItem,
        ]
            + [modeItem, loadTimeItem, levelsItem, trimItem, curveItem, fadeLevelsItem, timeLoopsItem].compactMap({ $0 }
            )
            + [batchLoopsItem].compactMap({ $0 })
        {
            if let id = i.identifier as? String { tabItems[id] = i }
        }
        // A zero-wide tab view lays its tab strip out at a negative width as tabs are added (AppKit logs
        // "Invalid view geometry" on macOS 27); Auto Layout sizes it for real below.
        tabView.frame = NSRect(x: 0, y: 0, width: 900, height: 240)
        syncTabs(InspectorTabs.ids(forKind: ""), kind: "")
        tabView.tabViewType = .noTabsNoBorder
        tabView.setAX(AX.inspectorTabs)
        tabView.delegate = self
        tabBar.setAccessibilityIdentifier(AX.inspectorTabs + "-bar")
        tabBar.onChoose = { [weak self] id in self?.tabView.selectTabViewItem(withIdentifier: id) }
        syncTabBar()

        popButton.isBordered = false
        popButton.imagePosition = .imageOnly
        popButton.target = self
        popButton.action = #selector(popClicked)
        showPopButton()
        // The tab view is over the list's view: it shows a list's Triggers tab in the list's own pane.
        for v in [tabBar, cueListView, tabView, emptyLabel, messageLabel, popButton] {
            v.translatesAutoresizingMaskIntoConstraints = false
            root.addSubview(v)
        }
        cueListView.isHidden = true
        wireCueListView()
        cueListPins = [
            cueListView.topAnchor.constraint(equalTo: root.topAnchor, constant: 4),
            cueListView.leadingAnchor.constraint(equalTo: root.leadingAnchor, constant: 4),
            cueListView.trailingAnchor.constraint(equalTo: root.trailingAnchor, constant: -4),
            cueListView.bottomAnchor.constraint(equalTo: messageLabel.topAnchor, constant: -2),
        ]
        NSLayoutConstraint.activate([
            emptyLabel.centerXAnchor.constraint(equalTo: root.centerXAnchor),
            emptyLabel.centerYAnchor.constraint(equalTo: root.centerYAnchor),
            tabBar.topAnchor.constraint(equalTo: root.topAnchor, constant: 4),
            tabBar.leadingAnchor.constraint(equalTo: root.leadingAnchor, constant: 4),
            tabBar.trailingAnchor.constraint(equalTo: popButton.leadingAnchor, constant: -4),
            popButton.topAnchor.constraint(equalTo: root.topAnchor, constant: 4),
            popButton.trailingAnchor.constraint(equalTo: root.trailingAnchor, constant: -8),
            popButton.widthAnchor.constraint(equalToConstant: 22),
            popButton.heightAnchor.constraint(equalToConstant: InspectorTabBar.height),
            tabView.topAnchor.constraint(equalTo: tabBar.bottomAnchor),
            tabView.leadingAnchor.constraint(equalTo: root.leadingAnchor, constant: 4),
            tabView.trailingAnchor.constraint(equalTo: root.trailingAnchor, constant: -4),
            tabView.bottomAnchor.constraint(equalTo: messageLabel.topAnchor, constant: -2),
            messageLabel.leadingAnchor.constraint(equalTo: root.leadingAnchor, constant: 12),
            messageLabel.trailingAnchor.constraint(equalTo: root.trailingAnchor, constant: -12),
            messageLabel.bottomAnchor.constraint(equalTo: root.bottomAnchor, constant: -4),
            root.heightAnchor.constraint(greaterThanOrEqualToConstant: 100),
        ])
        view = root
        subscription = store.changes.sink { [weak self] change in
            switch change {
            case .reset:
                MainActor.assumeIsolated {
                    self?.forgetRemoteStillsAsked()
                    self?.render()
                }
            case .model: MainActor.assumeIsolated { self?.render() }
            case .runtime(let cues, _):
                MainActor.assumeIsolated {
                    self?.updatePreviewButton()
                    if let self, let cue = self.cue, cues.contains(cue.id), cue.takesFile || cue.kindType == "mic" {
                        self.render()
                    }
                    // Why a text or hex message cannot be sent stands on its tab.
                    if let self, self.store.model != nil,
                        self.selection.contains(where: {
                            cues.contains($0) && self.store.cueByID($0).map { $0.sends != .osc } == true
                        })
                    {
                        self.render()
                    }
                    // A Fade's Levels tab comes and goes with its Video target's sound.
                    if let self, let cue = self.cue, cue.kindType == "fade",
                        let target = cue.raw["kind"]?["target"]?.stringValue, cues.contains(ModelID(target))
                    {
                        self.render()
                    }
                    // The file's length may have come (or changed): the waveform follows.
                    if let self, let cue = self.cueForEdit, cues.contains(cue.id) { self.renderTimeLoops(cue) }
                    // A probe also tells the matrix how many channels the file has.
                    if let self, let cue = self.cueForEdit { self.refreshMatrixRows(cue) }
                }
            case .progress(let ids):
                MainActor.assumeIsolated {
                    if let self, let id = self.cue?.id, ids.contains(id) { self.updateTimeLoopsProgress() }
                }
            case .waits, .notices: break
            }
        }
        connectionSub = store.$connectionState.sink { [weak self] state in  // willSet: use the emitted value
            MainActor.assumeIsolated { self?.updatePreviewButton(connected: state == .connected) }
        }
        liveFadeSub = store.$liveFadePreview.sink { [weak self] on in
            MainActor.assumeIsolated { self?.showLiveFadePreview(on) }
        }
        // The output-format line follows the devices the engine has open (willSet: use the emitted
        // value); a device coming or going also moves the patches' devices.
        rateSub = store.$status.map { $0?.outputs ?? [] }.removeDuplicates().sink { [weak self] outputs in
            MainActor.assumeIsolated {
                guard let self else { return }
                let devicesChanged =
                    Set(self.openOutputs.map { "\($0.name)|\($0.state.raw)" })
                    != Set(outputs.map { "\($0.name)|\($0.state.raw)" })
                self.openOutputs = outputs
                if devicesChanged { self.readPatchDevices() }
                self.redrawOutputFormat()
            }
        }
        // A patch moved to another device here: read where the patches play again.
        mappingSub = store.$patchMappingRevision.dropFirst().sink { [weak self] _ in
            MainActor.assumeIsolated { self?.readPatchDevices() }
        }
        // A device that goes before the engine could open it stays "opening" in the status: only the
        // engine's patch warnings (the device not connected) say where the patches play now.
        warningsSub = store.$warnings.removeDuplicates().dropFirst().sink { [weak self] _ in
            MainActor.assumeIsolated { self?.readPatchDevices() }
        }
        // A Video cue's stage pop-up names where each stage goes on this Mac: a display chosen or
        // unplugged changes it (willSet: drawn on the next turn, once the store holds the value).
        videoOutputsSub = store.$videoOutputs.removeDuplicates().dropFirst().sink { [weak self] _ in
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard let self, self.editCues.contains(where: { $0.kindType == "video" }) else { return }
                    self.render()
                }
            }
        }
        // The picture of another computer's file waits for the link and for the show to leave Show Mode.
        remoteSub = store.$remote.map { _ in () }.merge(with: store.$document.map { _ in () })
            .dropFirst().sink { [weak self] _ in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        guard let self, self.store.isRemote else { return }
                        self.loadGeometryPicture()
                    }
                }
            }
        // A MIDI cue's patch menu lists this Mac's outputs, and its red line says why it cannot send.
        midiRedrawSub = store.$midiDevices.map { _ in () }.merge(with: store.$problems.map { _ in () })
            .dropFirst().sink { [weak self] _ in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        guard let self, self.editCues.contains(where: { $0.kindType == "midi" }) else { return }
                        self.render()
                    }
                }
            }
        // A Mic cue's input rows follow this Mac's inputs: a device plugged in or out changes the counts.
        inputsRedrawSub = store.$inputDevices.map { _ in () }.dropFirst().sink { [weak self] _ in
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard let self, self.editCues.contains(where: { $0.kindType == "mic" }) else { return }
                    self.render()
                }
            }
        }
        // willSet: drawn on the next turn, once the store holds the new value.
        timecodeSub = store.$timecodeInputs.map { _ in () }
            .merge(with: store.$midiDevices.map { _ in () }, store.$inputDevices.map { _ in () })
            .dropFirst().sink { [weak self] _ in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        guard let self, self.shownCueList != nil else { return }
                        _ = self.renderCueList()
                    }
                }
            }
        readPatchDevices()
        render()
    }

    /// The Triggers tab: hotkey (recorder, Clear), second trigger and on-release.
    private func triggersTab(
        row: (String, NSView) -> NSView, column: ([NSView], CGFloat?) -> NSStackView
    ) -> NSTabViewItem {
        hotkeyField.setAX(AX.inspectorHotkey)
        hotkeyField.isEditable = false
        hotkeyField.isSelectable = false
        hotkeyField.isBezeled = true
        hotkeyField.bezelStyle = .roundedBezel
        hotkeyField.placeholderString = loc("inspector.hotkey.click")
        hotkeyField.onRecord = { [weak self] event in
            if let chord = KeyChord(event: event) { self?.record(chord) }
        }
        hotkeyClear.setAX(AX.inspectorHotkeyClear)
        hotkeyClear.target = self
        hotkeyClear.action = #selector(clearHotkey)
        secondTriggerPopup.setAX(AX.inspectorSecondTrigger)
        secondTriggerPopup.target = self
        secondTriggerPopup.action = #selector(popupChanged(_:))
        for key in Self.secondTriggers {
            secondTriggerPopup.menu?.addItem(
                NSMenuItem(title: loc("inspector.secondTrigger.\(key)"), action: nil, keyEquivalent: ""))
        }
        onReleaseCheck.setAX(AX.inspectorOnRelease)
        onReleaseCheck.target = self
        onReleaseCheck.action = #selector(checkChanged(_:))
        hotkeyEnableCheck.setAX("inspector-hotkey-enabled", label: loc("inspector.hotkey.enabled"))
        hotkeyEnableCheck.toolTip = loc("inspector.hotkey.enabled")
        hotkeyEnableCheck.target = self
        hotkeyEnableCheck.action = #selector(hotkeyEnableChanged)
        // One line: its prompt is cut short, not wrapped, in the narrow column.
        hotkeyField.usesSingleLineMode = true
        hotkeyField.lineBreakMode = .byTruncatingTail
        hotkeyField.widthAnchor.constraint(equalToConstant: 100).isActive = true
        func label(_ key: String) -> NSTextField {
            let l = NSTextField(labelWithString: loc(key))
            l.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
            l.textColor = .secondaryLabelColor
            return l
        }
        // The labels share a width so the boxes line up down the column.
        let hotkeyLabel = label("inspector.hotkey")
        let midiLabel = label("inspector.midiTrigger")
        let clockLabel = label("inspector.wallClock")
        let timecodeLabel = label("timecodeTrigger")
        let labelWidth = [hotkeyLabel, midiLabel, clockLabel, timecodeLabel].map(\.fittingSize.width).max() ?? 0
        for l in [hotkeyLabel, midiLabel, clockLabel, timecodeLabel] {
            l.widthAnchor.constraint(equalToConstant: labelWidth).isActive = true
        }
        let boxWidth = hotkeyEnableCheck.fittingSize.width
        let hotkeyRow = WrappingRow(
            head: [hotkeyLabel, hotkeyEnableCheck, hotkeyField, hotkeyClear], tail: [], indent: 0)
        let midiRow = midiTrigger.makeRow(label: midiLabel, indent: labelWidth + boxWidth + 12)
        wireMidiTrigger()
        let clockRow = wallClockRow(label: clockLabel, indent: labelWidth + boxWidth + 12)
        let timecodeRow = timecodeTrigger.makeRow(label: timecodeLabel, indent: labelWidth + boxWidth + 12)
        wireTimecodeTrigger()
        let left = NSStackView(views: [hotkeyRow.view, midiRow.view, clockRow.view, timecodeRow.view])
        left.orientation = .vertical
        left.distribution = .fill
        left.alignment = .leading
        left.spacing = 10
        let (right, rightRows) = othersColumn()
        left.addArrangedSubview(Self.columnFiller())
        right.addArrangedSubview(Self.columnFiller())
        let divider = SeparatorLine()
        let columns = TriggersColumns(views: [left, divider, right])
        columns.rows = [hotkeyRow, midiRow, clockRow, timecodeRow] + rightRows
        columns.alignment = .height
        columns.spacing = 12
        let page = TriggersPage(columns: columns, insets: Self.pageInsets)
        triggersPage = page
        let content = NSView()
        page.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(page)
        NSLayoutConstraint.activate([
            page.topAnchor.constraint(equalTo: content.topAnchor),
            page.bottomAnchor.constraint(equalTo: content.bottomAnchor),
            page.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            page.trailingAnchor.constraint(equalTo: content.trailingAnchor),
        ])
        let item = NSTabViewItem(identifier: "triggers")
        item.label = loc("inspector.tab.triggers")
        item.view = content
        // Tab goes down the left column, then down the right, and round again, so the time-of-day
        // field is reached from the keyboard (the hotkey box lets Tab pass when Tab brought the
        // focus to it). Controls that cannot take the focus (off, or without the system's full
        // keyboard access) are passed over.
        let order: [NSView] = [
            hotkeyEnableCheck, hotkeyField, hotkeyClear, midiTrigger.check, midiTrigger.commandPopup,
            midiTrigger.byte1Field, midiTrigger.byte2Field, midiTrigger.captureButton, midiTrigger.channelPopup,
            wallClockCheck, wallClockField, wallClockFormatPopup, wallClockDaysPopup, timecodeTrigger.check,
            timecodeTrigger.field, timecodeTrigger.formatPopup, timecodeTrigger.captureButton, fadeOthersCheck,
            fadeOthersScopePopup, fadeOthersTimeField, duckCheck, duckDbField,
            duckTimeField, secondTriggerPopup, onReleaseCheck,
        ]
        for (view, next) in zip(order, order.dropFirst() + order.prefix(1)) { view.nextKeyView = next }
        item.initialFirstResponder = hotkeyEnableCheck
        return item
    }

    static let pageInsets = NSEdgeInsets(top: 8, left: 12, bottom: 8, right: 12)

    /// A tab's columns, side by side, in a short inspector: they keep their tops and are cut at the bottom.
    /// Left to insist on their whole height, a column taller than the tab was laid out from the bottom up
    /// instead, its first fields pushed up over the tabs. A stack view that may clip holds its columns' tops
    /// no harder than it holds their bottoms, so which of the two gave way was left to chance: each top is
    /// pinned here.
    static func clipsAtTheBottom(_ columns: NSStackView) {
        columns.edgeInsets = pageInsets
        columns.setClippingResistancePriority(.defaultLow, for: .vertical)
        for column in columns.arrangedSubviews {
            column.topAnchor.constraint(equalTo: columns.topAnchor, constant: pageInsets.top).isActive = true
        }
    }

    /// A tab that is one column: its rows stand together at the top and the height left over is under them.
    static func fillsThePage(_ column: NSStackView) {
        column.edgeInsets = pageInsets
        column.distribution = .fill
        column.addArrangedSubview(columnFiller())
        column.setClippingResistancePriority(.defaultLow, for: .vertical)
    }

    /// The target's field or path keeps 90 pt where there is room, but gives that up (down to 40 pt)
    /// before anything else in the window does: it sits below the splits' holding priorities and the
    /// window's stay-put priority, so a control a few points wider on another macOS (the Basics tab
    /// had 2 pt to spare at the least window with the sidebar open) narrows the field instead of
    /// moving the sidebar's divider or growing the window.
    static func prefersWidth(_ view: NSView) {
        view.widthAnchor.constraint(greaterThanOrEqualToConstant: 40).isActive = true
        let preferred = view.widthAnchor.constraint(greaterThanOrEqualToConstant: 90)
        preferred.priority = NSLayoutConstraint.Priority(240)
        preferred.isActive = true
    }

    /// The last view of a tab's column: it takes the height the column is stretched to, so the
    /// controls above stay together at the top (else the last one was pushed to the bottom).
    static func columnFiller() -> NSView {
        let filler = NSView()
        filler.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .vertical)
        filler.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .vertical)
        return filler
    }

    /// The Mode tab of a Group cue (CT-22): how starting the group starts its children. Loop and
    /// shuffle belong to a playlist only (QLab keeps them on its Playlist tab).
    private func modeTab(
        row: (String, NSView) -> NSView, column: ([NSView], CGFloat?) -> NSStackView
    ) -> NSTabViewItem {
        groupLoopCheck.setAX(AX.inspectorGroupLoop)
        groupShuffleCheck.setAX(AX.inspectorGroupShuffle)
        for (n, key) in Self.groupModes.enumerated() {
            let r = groupModeRadios[n]
            r.title = loc("inspector.groupMode.\(key)")
            r.setAX("\(AX.inspectorGroupMode)-\(key)")
            r.target = self
            r.action = #selector(groupModeChosen(_:))
        }
        for c in [groupLoopCheck, groupShuffleCheck] {
            c.target = self
            c.action = #selector(checkChanged(_:))
        }
        let intro = NSTextField(wrappingLabelWithString: loc("inspector.groupMode.intro"))
        intro.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        let radios = NSStackView(views: groupModeRadios)
        radios.orientation = .vertical
        radios.distribution = .fill
        radios.alignment = .leading
        radios.spacing = 6
        groupModeTitle.font = .boldSystemFont(ofSize: NSFont.smallSystemFontSize)
        groupModeAbout.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        groupModeAbout.textColor = .secondaryLabelColor
        groupModeAbout.preferredMaxLayoutWidth = 320
        groupModeAbout.setAX("inspector-group-mode-about")
        // Loop and shuffle are the playlist's own options: drawn only while the mode is a playlist.
        let about = NSStackView(views: [groupModeTitle, groupModeAbout, groupLoopCheck, groupShuffleCheck])
        about.orientation = .vertical
        about.distribution = .fill
        about.alignment = .leading
        about.spacing = 6
        let choices = NSStackView(views: [radios, about])
        choices.orientation = .horizontal
        choices.alignment = .top
        choices.spacing = 24
        let columns = column([intro, choices], nil)
        Self.fillsThePage(columns)
        let item = NSTabViewItem(identifier: "mode")
        item.label = loc("inspector.tab.mode")
        item.view = columns
        return item
    }

    /// The Load Time tab of a Load cue (QLab 5, manual pp. 680-681): the time its target is loaded to.
    private func loadTimeTab(
        row: (String, NSView) -> NSView, column: ([NSView], CGFloat?) -> NSStackView
    ) -> NSTabViewItem {
        let content = column([row(loc("inspector.loadTime"), loadTimeField)], nil)
        Self.fillsThePage(content)
        let item = NSTabViewItem(identifier: "loadTime")
        item.label = loc("inspector.tab.loadTime")
        item.view = content
        return item
    }

    /// A Target cue's New Target tab (QLab 5, manual p. 686): the number of the cue its target acts
    /// on after it runs, with a line saying so.
    private func newTargetTab(
        row: (String, NSView) -> NSView, column: ([NSView], CGFloat?) -> NSStackView
    ) -> NSTabViewItem {
        let about = NSTextField(labelWithString: loc("inspector.newTarget.about"))
        about.setAX("inspector-new-target-about")
        about.textColor = .secondaryLabelColor
        // Truncated only when the tab is narrower than the line (the least window keeps it whole).
        about.lineBreakMode = .byTruncatingTail
        about.setContentCompressionResistancePriority(.defaultHigh - 1, for: .horizontal)
        let line = NSStackView(views: [newTargetField, about])
        line.spacing = 12
        let content = column([row(loc("inspector.newTarget"), line)], nil)
        Self.fillsThePage(content)
        let item = NSTabViewItem(identifier: "newTarget")
        item.label = loc("inspector.tab.newTarget")
        item.view = content
        return item
    }

    /// Shows the Mode tab for a Group cue and hides it otherwise; the controls follow the model.
    func renderMode(_ cue: Cue) {
        let mode = cue.kindType == "group" ? cue.raw["kind"]?["mode"] : nil
        guard let mode else { return }
        let type = mode["type"]?.stringValue ?? "timeline"
        showGroupModes([type])
        let playlist = type == "playlist"
        groupLoopCheck.state = playlist && mode["loop"] == .bool(true) ? .on : .off
        groupShuffleCheck.state = playlist && mode["shuffle"] == .bool(true) ? .on : .off
        groupLoopCheck.isEnabled = playlist
        groupShuffleCheck.isEnabled = playlist
    }

    /// Ticks the radio of the mode every cue shown has (none when they differ), names it with what it
    /// does, and shows the playlist's options only when every cue is a playlist.
    func showGroupModes(_ types: [String]) {
        let one = Set(types).count == 1 ? types.first : nil
        for (n, r) in groupModeRadios.enumerated() { r.state = Self.groupModes[n] == one ? .on : .off }
        groupModeTitle.isHidden = one == nil
        groupModeAbout.isHidden = one == nil
        groupModeTitle.stringValue = one.map { loc("inspector.groupMode.\($0)") } ?? ""
        groupModeAbout.stringValue = one.map { loc("inspector.groupMode.\($0).about") } ?? ""
        let playlists = one == "playlist"
        groupLoopCheck.isHidden = !playlists
        groupShuffleCheck.isHidden = !playlists
    }

    @objc private func groupModeChosen(_ sender: NSButton) {
        guard !isLocked, let i = groupModeRadios.firstIndex(of: sender) else { return }
        // A radio always ends ticked; the model says which one is drawn once it answers.
        sender.state = .on
        let type = Self.groupModes[i]
        // Choosing the type a cue already has changes nothing, and must not clear the playlist's loop
        // and shuffle. A new type starts from what the model holds (a type that has no loop or shuffle
        // holds none).
        sendEach(key: "groupMode") { cue in
            let mode = cue.raw["kind"]?["mode"]
            guard cue.kindType == "group", type != (mode?["type"]?.stringValue ?? "timeline") else { return nil }
            let playlist = type == "playlist"
            return .setProperty(
                cue.id,
                .groupMode(
                    type: type, loop: playlist && mode?["loop"] == .bool(true),
                    shuffle: playlist && mode?["shuffle"] == .bool(true)))
        }
        render()
    }

    /// A recorded chord: refused with a message, or sent as the cue's new hotkey. Returns whether
    /// it was sent. The other trigger fields are kept.
    @discardableResult
    func record(_ chord: KeyChord) -> Bool {
        guard !isLocked, let cue = cueForEdit, let model = store.model else { return false }
        if let error = HotkeyRules.validate(
            chord, for: cue.id, in: model, keys: transportKeys?() ?? TransportKeys(settings: model.settings),
            menuChords: menuChords())
        {
            showRefusal(loc(HotkeyRules.messageKey(error)))
            return false
        }
        messageLabel.stringValue = ""
        // A recorded key turns the trigger on (QLab 5 ticks its box), and Clear turns it off.
        send(
            InspectorEdit.setTriggers(cue, hotkey: .some(chord.hotkeyJSON), enabled: true), cue: cue.id, key: "hotkey",
            revert: [])
        return true
    }

    /// The hotkey trigger's box: off keeps the key and it starts nothing (QLab 5, manual p. 128). On
    /// again is refused for every cue shown, the box put back, when a key it would wake belongs to
    /// something else or to two of them. A mixed box sets it on for every cue.
    @objc func hotkeyEnableChanged() {
        let cues = editCues
        guard !isLocked, !cues.isEmpty, let model = store.model else { return render() }
        let on = hotkeyEnableCheck.state != .off
        hotkeyEnableCheck.allowsMixedState = false
        hotkeyEnableCheck.state = on ? .on : .off
        if on {
            let keys = transportKeys?() ?? TransportKeys(settings: model.settings)
            var waking: [KeyChord] = []
            for cue in cues {
                guard let hk = cue.raw["triggers"]?["hotkey"], let chord = KeyChord(hotkey: hk) else { continue }
                let error =
                    HotkeyRules.validate(chord, for: cue.id, in: model, keys: keys, menuChords: menuChords())
                    ?? (waking.contains(chord) ? .cueHotkey : nil)
                if let error {
                    showRefusal(loc(HotkeyRules.messageKey(error)))
                    return render()
                }
                waking.append(chord)
            }
        }
        sendEach(key: "hotkey") { cue in
            let now = cue.raw["triggers"]?["hotkey_enabled"] != .bool(false)
            return now == on ? nil : InspectorEdit.setTriggers(cue, enabled: on)
        }
        render()
    }

    @objc func clearHotkey() {
        guard !isLocked, let cue = cueForEdit, cue.raw["triggers"]?["hotkey"].map({ $0 != .null }) == true else {
            return
        }
        messageLabel.stringValue = ""
        send(InspectorEdit.setTriggers(cue, hotkey: .some(nil), enabled: false), cue: cue.id, key: "hotkey", revert: [])
    }

    /// The colours a cue or a list can have, as a pop-up's items (`colourItems`).
    static func fillColours(_ popup: NSPopUpButton) {
        for key in colourItems {
            guard let key else {
                popup.menu?.addItem(.separator())
                continue
            }
            let title = loc(CueKindStyle.colours[key]?.labelKey ?? "cue.colour.none")
            let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
            item.image = CueKindStyle.swatch(key)
            item.representedObject = key
            popup.menu?.addItem(item)
        }
    }

    private func fillPopups() {
        for popup in [colourPopup, secondColourPopup] { Self.fillColours(popup) }
        for key in Self.continueModes {
            continuePopup.menu?.addItem(
                NSMenuItem(title: loc("inspector.continue.\(key)"), action: nil, keyEquivalent: ""))
        }
    }

    // MARK: Showing the model

    /// A follow of the playhead is waiting for the typing to end.
    var isFollowHeld: (() -> Bool)?
    /// A refusal made while a follow was held outlasts that follow, which runs as the typing ends;
    /// any other change of cue clears it.
    private var refusalOutlivesFollow = false

    /// Notes that were refused or not delivered (cue, typed text, why); the window raises the notice.
    var onNotesNotSaved: ((ModelID, String, EngineError) -> Void)?
    /// The cue the notes being typed are for, kept from the first keystroke: the cue can be deleted
    /// before typing ends, and the text must still be offered.
    private var notesTypedFor: ModelID?

    /// A refusal shown in a place of its own (the Grid Size tab's line).
    func countRefusal() { ownRefusals += 1 }

    func showRefusal(_ message: String) {
        countRefusal()
        messageLabel.stringValue = message
        refusalOutlivesFollow = isFollowHeld?() == true
    }

    /// The notes key: the Basics tab comes to the front and the shown cues' notes take the caret, at
    /// the end of what is there. Nothing for other cues than the ones shown, or while locked.
    @discardableResult
    func beginNotes(of ids: [ModelID]) -> Bool {
        guard !isLocked || notesOpen, shows(ids), let window = view.window else { return false }
        tabView.selectTabViewItem(withIdentifier: "basics")
        guard window.makeFirstResponder(notesView) else { return false }
        notesView.setSelectedRange(NSRange(location: (notesView.string as NSString).length, length: 0))
        notesView.scrollRangeToVisible(notesView.selectedRange())
        return true
    }

    /// The inspector shows exactly these cues, and they exist.
    private func shows(_ ids: [ModelID]) -> Bool {
        shownCueList == nil && !ids.isEmpty && Set(selection) == Set(ids) && (isBatch ? !batchCues.isEmpty : cue != nil)
    }

    /// `f`'s field of the shown cues can be typed in: not locked, and the field is on for these cues
    /// (an Audio cue's duration, or a post-wait every cue of which auto-follows, is off).
    func takesTyping(_ f: InspectorField, for ids: [ModelID]) -> Bool {
        guard !isLocked, shows(ids), let tf = field(f) else { return false }
        return tf.isEnabled && tf.isEditable
    }

    /// An editing key with several cues selected (pre-wait, duration, post-wait): the Basics tab comes
    /// to the front and `f`'s field takes the caret, its text selected. What is typed goes to every
    /// shown cue when committed, one undo step; Return gives the keys back to the list.
    @discardableResult
    func beginField(_ f: InspectorField, of ids: [ModelID]) -> Bool {
        guard takesTyping(f, for: ids), let tf = field(f), let window = view.window else { return false }
        tabView.selectTabViewItem(withIdentifier: "basics")
        guard window.makeFirstResponder(tf) else { return false }
        tf.currentEditor()?.selectAll(nil)
        return true
    }

    func setPoppedOut(_ on: Bool) {
        isPoppedOut = on
        fadeGeometry.isPoppedOut = on
        showPopButton()
    }

    private func showPopButton() {
        let key = isPoppedOut ? "inspector.popIn" : "inspector.popOut"
        popButton.image = (isPoppedOut ? Icon.inspectorPopIn : Icon.inspectorPopOut).image(loc(key), compact: true)
        popButton.toolTip = loc(key)
        popButton.setAccessibilityLabel(loc(key))
        popButton.setAccessibilityIdentifier(isPoppedOut ? AX.inspectorPopIn : AX.inspectorPopOut)
    }

    @objc private func popClicked() { onPopToggle?() }

    func setSelection(_ ids: [ModelID], byFollow: Bool = false) {
        // The list re-announces an unchanged selection after model changes; that must not wipe
        // what the user is typing or the message they are reading.
        if ids == selection { return }
        // A click elsewhere has already ended any typing, and the playhead does not move the
        // selection while it lasts (`CueListViewController.followPlayhead`); a selection the app
        // changes itself (a menu command, Find) can find it still under way. It is committed to the
        // cue it was typed for before another cue is shown, never dropped or written to the new one.
        // A hotkey being recorded is dropped the same way. Other controls keep the focus.
        if let window = view.window, let responder = window.firstResponder as? NSView,
            responder is NSText || responder is HotkeyRecorder, responder.isDescendant(of: view)
        {
            window.makeFirstResponder(nil)
        }
        // The playhead taking the selection with it (the list's own trigger or a GO) is not the operator
        // choosing a cue: the list stays shown, and the cues now selected wait behind it.
        if byFollow, shownCueList != nil {
            selection = ids
            onSelectionApplied?()
            return
        }
        // Another cue shown (not an announcement of the one already there) leaves the cue list.
        shownCueList = nil
        // A click on a Fade's level box waiting out the double-click time belongs to the cue it was on.
        fadeLevels.matrix.cancelPendingClick()
        // A trigger capture belongs to the cues it started on: the next message must not set them
        // while another cue is shown, nor set the cue shown now.
        endMidiCapture()
        selection = ids
        secondColourUnlocked = false
        if !(byFollow && refusalOutlivesFollow) { messageLabel.stringValue = "" }
        refusalOutlivesFollow = false
        dirty = []
        notesTypedFor = nil
        render(force: Set(InspectorField.allCases))
        keepKeyTarget()
        onSelectionApplied?()
    }

    /// The window itself, or a control this cue's tabs no longer show, would leave the arrow keys
    /// driving nothing.
    private func keepKeyTarget() {
        guard let window = view.window else { return }
        let responder = window.firstResponder
        let hidden = (responder as? NSView).map { $0.isDescendant(of: view) && $0.isHiddenOrHasHiddenAncestor }
        // The workspace window gives the keys to the cue list when nothing is focused.
        if responder === window || hidden == true { window.makeFirstResponder(nil) }
    }

    func isEditing(_ f: InspectorField) -> Bool { dirty.contains(f) }

    /// Puts the model's values in the controls. A field being edited keeps its text unless `force`.
    func render(force: Set<InspectorField> = []) {
        _ = view
        if renderCueList(force: force) { return }
        if isBatch, let model = store.model, case let cues = batchCues, !cues.isEmpty {
            return renderBatch(cues, model: model, force: force)
        }
        guard let cue, let model = store.model else {
            tabView.isHidden = true
            tabBar.isHidden = true
            messageLabel.isHidden = true
            emptyLabel.isHidden = false
            emptyLabel.stringValue = loc("inspector.empty")
            updatePreviewButton()  // nothing to preview
            return
        }
        tabView.isHidden = false
        tabBar.isHidden = false
        messageLabel.isHidden = false
        emptyLabel.isHidden = true
        endBatchControls()
        for f in InspectorField.allCases where force.contains(f) || !isEditing(f) {
            let text = InspectorEdit.display(
                f, cue: cue, model: model, media: store.mediaDurations[cue.id], find: store.targetByID)
            if f == .notes {
                notesView.show(text: text, runs: cue.raw["notes_runs"]?.arrayValue ?? [])
            } else if let tf = field(f) {
                drawnText[f] = text
                if tf.stringValue != text { tf.stringValue = text }
            }
        }
        let kind = cue.kindType
        // An unnamed cue shows the name it defaults to as a hint (the field stays empty: nothing is stored),
        // its kind when it has none; an Audio cue's file name is the field's text.
        let followed = cue.targetDefaultName(lookup: store.targetByID)
        nameField.placeholderString = followed.isEmpty ? CueKindStyle.kindLabel(kind) : followed
        // The same drawing and label as the row's type column, so a Group shows its mode's.
        let style = CueKindStyle.typeStyle(kind: cue.raw["kind"])
        kindIcon.image = style.map { $0.icon.image($0.label, compact: true) }
        renderTarget(cue, model: model)
        // Only Wait and Fade cues, and stills, have a duration to type; others take theirs from content
        // or have none.
        durationField.isEnabled = InspectorEdit.editsDuration(cue, media: store.mediaDurations[cue.id])
        networkDurationField.isEnabled = kind == "network" && cue.sends == .osc
        networkMessageField.placeholderString = cue.sends == .osc ? loc("inspector.network.messageHint") : nil
        let ids = InspectorTabs.ids(for: cue, model: model, media: store.mediaDurations, find: store.targetByID)
        syncTabs(ids, kind: kind, cue: cue.id)
        showChoice(colourPopup, Self.colourItems, [cue.raw["color"]?.stringValue ?? "none"])
        let second = cue.raw["second_color"]?.stringValue ?? "none"
        showChoice(secondColourPopup, Self.colourItems, [second])
        let unlocked = second != "none" || secondColourUnlocked
        secondColourCheck.state = unlocked ? .on : .off
        secondColourPopup.isEnabled = unlocked && !isLocked
        autoLoadCheck.state = cue.raw["auto_load"] == .bool(true) ? .on : .off
        skipCheck.state = cue.raw["skip_if_disarmed"] == .bool(true) ? .on : .off
        let mode = cue.raw["continue_mode"]?.stringValue ?? "do_not_continue"
        continuePopup.selectItem(at: Self.continueModes.firstIndex(of: mode) ?? 0)
        // A cart's cue never continues (CL-04): its mode reads "do not continue" and cannot be changed.
        continuePopup.isEnabled = !isLocked && cue.cartPosition == nil
        // Auto-follow takes its post-wait from the action's end (core: not used), so it is not editable.
        // Nor is a cart's cue's: nothing follows it.
        postWaitField.isEnabled = mode != "auto_follow" && cue.cartPosition == nil
        renderTriggers(cueForEdit ?? cue)
        flaggedCheck.state = cue.raw["flagged"] == .bool(true) ? .on : .off
        armedCheck.state = cue.raw["armed"] == .bool(false) ? .off : .on
        renderMode(cue)
        renderDevamp(cue)
        renderNetwork(cue, model: model)
        renderNetworkSend([cueForKindEdit ?? cue])
        renderIO(cue, model: model)
        renderGeometry(cueForKindEdit ?? cue, model: model)
        renderText(cueForEdit ?? cue)
        renderTimecode(cueForEdit ?? cue, model: model)
        renderMidi(cueForEdit ?? cue, model: model)
        renderLevels(cueForEdit ?? cue, model: model)
        renderFadeGeometry(cueForKindEdit ?? cue, model: model)
        renderTimeLoops(cueForEdit ?? cue)
        renderEffects(cue)
        renderVideoFx(cueForKindEdit ?? cue)
        updatePreviewButton()
        if isLocked { applyLock() }
    }

    /// The Triggers tab of one cue, or of a list or cart as a cue (its typed fields are filled by the caller).
    func renderTriggers(_ cue: Cue) {
        let triggers = cue.raw["triggers"]
        let hotkey = triggers?["hotkey"].flatMap { $0 == .null ? nil : $0 }
        hotkeyField.stringValue = hotkey.map { KeyChord(hotkey: $0)?.display ?? ($0["key"]?.stringValue ?? "") } ?? ""
        hotkeyClear.isEnabled = hotkey != nil && !isLocked
        let releases = InspectorEdit.releases(cue)
        onReleaseCheck.isEnabled = releases && !isLocked
        onReleaseCheck.toolTip = releases ? nil : loc("inspector.onRelease.off")
        // The box shows the stored switch and can be ticked before a key is typed (QLab 5, manual p. 128);
        // a key switched off stays shown, faint.
        let hotkeyOn = triggers?["hotkey_enabled"] != .bool(false)
        hotkeyEnableCheck.state = hotkeyOn ? .on : .off
        hotkeyEnableCheck.isEnabled = !isLocked
        hotkeyField.textColor = hotkeyOn ? .controlTextColor : .disabledControlTextColor
        renderWallClock(cue)
        renderMidiTrigger(cue)
        renderTimecodeTrigger(cue)
        renderOthers(cue)
        onReleaseCheck.state = cue.raw["second_trigger_on_release"] == .bool(true) ? .on : .off
        let secondTrigger = cue.raw["second_trigger"]?.stringValue ?? "nothing"
        secondTriggerPopup.selectItem(at: Self.secondTriggers.firstIndex(of: secondTrigger) ?? 0)
    }

    /// Show Mode does not lock a preview button: a preview plays outside the show and edits nothing (QLab's docs
    /// do not say; the safe reading is that the operator can still audition).
    func updatePreviewButton(connected: Bool? = nil) {
        let active = cue.map { store.isPreviewing($0.id) } ?? false
        // A template is no cue to play.
        let on = (connected ?? (store.connectionState == .connected)) && templateKind == nil
        for button in fadePreviewButtons { button.isEnabled = cue?.kindType == "fade" && on }
        networkFade.previewButton.isEnabled = editCues.contains { $0.kindType == "network" } && on
        timeLoops.showPreview(active: active, canPreview: ["audio", "video"].contains(cue?.kindType) && on)
    }

    /// The Choose button, and a double-click on a file cue's Target field (QLab 5, manual pp. 120, 126).
    @objc func chooseClicked() {
        guard !isLocked, let cue, cue.takesFile else { return }
        onChooseFile?(cue.id)
    }

    /// The Preview button of each of a Fade's tabs that has one.
    private var fadePreviewButtons: [NSButton] {
        [
            fadePreviewButton, fadeCurvePreviewButton, fadeGeometry.previewButton, fadeFxPreviewButton,
            fadeVideoFxPreviewButton,
        ]
    }

    /// A Fade's Preview buttons, and a Network cue's 2D fade's, stand for the workspace's live fade preview (QLab 5 manual pp. 199,
    /// 246): off they show a red outline and a cross, on they are plain.
    func showLiveFadePreview(_ on: Bool) {
        for button in fadePreviewButtons + [networkFade.previewButton] {
            button.image = on ? nil : NSImage(systemSymbolName: "xmark", accessibilityDescription: nil)
            button.imagePosition = on ? .noImage : .imageLeading
            button.wantsLayer = true
            button.layer?.borderColor = NSColor.systemRed.cgColor
            button.layer?.borderWidth = on ? 0 : 1.5
            button.layer?.cornerRadius = 5
            button.toolTip =
                button === networkFade.previewButton
                ? loc(on ? "inspector.network.preview.tip.on" : "inspector.network.preview.tip.off")
                : loc(on ? "inspector.preview.tip.on" : "inspector.preview.tip.off")
            button.setAccessibilityValue(on ? "1" : "0")
        }
    }

    @objc func previewClicked() {
        guard let id = cue?.id else { return }
        // A Fade's Preview button is the live fade preview switch; it runs nothing.
        if cue?.kindType == "fade" {
            store.setLiveFadePreview(!store.liveFadePreview)
            return
        }
        onTransport?(
            store.isPreviewing(id)
                ? .stopPreview(cue: id) : .preview(cue: id, audition: store.alwaysAudition))
    }

    private var lockedControls: [NSControl] {
        groupModeRadios + [
            numberField, nameField, preWaitField, postWaitField, durationField, loadTimeField, newTargetField,
            targetField, targetTypePopup, targetPatchPopup, hotkeyField, hotkeyClear, chooseButton,
            clearTargetButton, devampStartNextCheck,
            devampStopCheck,
            devampModePopup, networkPatchPopup, outputPatchPopup, editPatchButton, networkMessageField,
            networkSendButton, networkFadePopup, networkRatePopup, networkDurationField, videoIO.stagePopup,
            videoIO.clearButton, videoIO.trackPopup, videoIO.clockPopup, micIO.inputPopup, micIO.channelsPopup,
            micIO.firstPopup,
            secondTriggerPopup, onReleaseCheck, groupLoopCheck, groupShuffleCheck, colourPopup,
            continuePopup, flaggedCheck, armedCheck, secondColourCheck, secondColourPopup, autoLoadCheck, skipCheck,
            hotkeyEnableCheck, fadeOthersCheck, fadeOthersScopePopup, fadeOthersTimeField, duckCheck, duckDbField,
            duckTimeField, wallClockCheck, wallClockField, wallClockFormatPopup, wallClockDaysPopup,
        ]
    }

    func applyLock() {
        _ = view
        // Callers commit first (`WorkspaceWindowController.requestShowMode`); text still dirty here
        // is dropped and the model's text put back, never left on screen as if saved.
        let kept: Set<InspectorField> = cueNotesOpen ? [.notes] : []
        let stale = dirty.subtracting(kept)
        if isLocked {
            dirty.formIntersection(kept)
            // Another computer's show is locked with its inspector in view and drawn again all the time: only
            // typing that is locked ends, not the notes left open nor what is typed elsewhere in the window.
            let held = view.window?.firstResponder as? NSView
            let mine = held?.isDescendant(of: view) == true && !(notesOpen && held === notesView)
            if !store.isRemote || mine { view.window?.makeFirstResponder(nil) }
        }
        for c in lockedControls { c.isEnabled = !isLocked }
        markTemplateNumber()
        notesView.isEditable = !isLocked || notesOpen
        flaggedCheck.isEnabled = !isLocked || notesOpen
        audioLevels.isLocked = isLocked
        trimLevels.isLocked = isLocked
        fadeLevels.isLocked = isLocked
        fadeSettings.isLocked = isLocked
        fadeGeometry.isLocked = isLocked
        networkFade.isLocked = isLocked
        fadeRate.isLocked = isLocked
        cueEffects.isLocked = isLocked
        videoFx.isLocked = isLocked
        fadeVideoFx.isLocked = isLocked
        effectWindows.isLocked = isLocked
        timeLoops.readsLocked = notesOpen
        timeLoops.isLocked = isLocked
        batchLoops.isLocked = isLocked
        geometry.isLocked = isLocked
        textPanel.isLocked = isLocked
        timecodePanel.isLocked = isLocked
        midiPanel.isLocked = isLocked
        midiTrigger.isLocked = isLocked
        timecodeTrigger.isLocked = isLocked
        if isLocked { endMidiCapture() }
        if shownCueList != nil { _ = renderCueList() }
        if isLocked, !stale.isEmpty { render(force: stale) }
    }

    // MARK: Committing edits

    /// Sends the edit for `f` if the text changed; rejects bad input by putting the model's text back.
    @discardableResult
    func commit(_ f: InspectorField) -> Bool {
        let wasDirty = dirty.contains(f)
        dirty.remove(f)
        let typedFor = f == .notes ? notesTypedFor : nil
        if f == .notes { notesTypedFor = nil }
        // The list went while its notes were typed: they are offered, never taken for a cue's.
        if wasDirty, shownCueList == nil, let typedFor, typedFor == cueListView.listID {
            if !isLocked { onNotesNotSaved?(typedFor, cueListView.notesView.string, .notConnected) }
            return true
        }
        let open = !isLocked || (f == .notes && cueNotesOpen)
        guard open, isBatch || cueForEdit != nil, let model = store.model else {
            // The cue went while its notes were typed: the text is offered, not dropped.
            if wasDirty, open, let typedFor {
                let text = shownNotes.string
                onNotesNotSaved?(typedFor, text, .notConnected)
            }
            return true
        }
        let text = f == .notes ? shownNotes.string : (field(f)?.stringValue ?? "")
        if isBatch { return commitBatch(f, text: text, typed: wasDirty) }
        guard let cue = cueForEdit else { return true }
        switch InspectorEdit.command(
            f, text: text, cue: cue, model: model, typed: wasDirty,
            emptied: wasDirty && drawnText[f]?.isEmpty == false, media: store.mediaDurations[cue.id],
            notesRuns: f == .notes ? shownNotes.styledRuns : nil)
        {
        case .failure(let r):
            show(rejection: r)
            render(force: [f])
            return false
        case .success(nil):
            render(force: [f])
        case .success(let command?):
            messageLabel.stringValue = ""
            send(command, cue: cue.id, key: "\(f)", revert: [f])
            // Show what will be stored (`90` becomes `01:30.00`, `10:30` 00:10:30) until the model
            // answers.
            if InspectorField.times.contains(f), let s = CueTime.parse(text) {
                field(f)?.stringValue = CueTime.precise(s)
            }
            if f == .wallClock, let shown = Self.wallClockShown(command) { field(f)?.stringValue = shown }
        }
        return true
    }

    /// The notes typed and not yet committed, for a Quit that cannot reach the engine (they are then
    /// written to the notes file). Taking them clears the pending state.
    func takePendingNotes() -> String? {
        guard dirty.contains(.notes), !isLocked || cueNotesOpen else { return nil }
        dirty.remove(.notes)
        return shownNotes.string
    }

    /// Commits whatever is typed and not yet committed, in any box of any tab, then waits for the sends to be
    /// answered. False when an edit was invalid or refused: the caller (Save, Close, Quit) must not go on.
    func commitPendingEdits() async -> Bool {
        let before = refusals
        let ok = commitTyped()
        await answered()
        return ok && refusals == before
    }

    /// As `commitPendingEdits`, where the lock cannot wait for the answers (Show Mode came on from outside):
    /// all is sent before this returns. `refused` is given the words that were not taken, once that is known;
    /// notes have a notice of their own.
    func commitBeforeLock(refused: @escaping @MainActor ([String]) -> Void) {
        let before = refusals
        var typed = dirty.filter { $0 != .notes }.compactMap { field($0)?.stringValue }
        if let box = view.window?.firstResponder as? NSText, box !== notesView, box.isEditable,
            box.isDescendant(of: view), !typed.contains(box.string)
        {
            typed.append(box.string)
        }
        let ok = commitTyped()
        guard !typed.isEmpty else { return }
        Task { [weak self] in
            guard let self else { return }
            await answered()
            if !ok || refusals != before { refused(typed) }
        }
    }

    /// Sends whatever is typed. False when some of it was invalid; the engine's answers are still to come.
    private func commitTyped() -> Bool {
        // First: a box still open when `commit` has sent its text sends it again as its typing ends, since the
        // model does not hold the first yet.
        commitTypingInPlace()
        var ok = true
        // A level typed in a Levels panel is sent like the fields below; before the lock, which would refuse it.
        audioLevels.commitTyping()
        trimLevels.commitTyping()
        fadeLevels.commitTyping()
        for p in [fadeGeometry.path, networkFade.path] { ok = p.commitTyping() && ok }
        for f in InspectorField.allCases where dirty.contains(f) { ok = commit(f) && ok }
        effectWindows.commitTypingInPlace()
        return ok
    }

    /// Returns once every edit sent so far is answered, those of the effects too.
    func answered() async {
        _ = await effectEdits.settle()
        for task in Array(inFlight.values) { await task.value }
    }

    /// Commits what is typed in the box of this inspector that holds the caret, and leaves the caret there.
    private func commitTypingInPlace() {
        if !isLocked { view.window?.commitTypingInPlace(in: view) }
    }

    /// Runs `work`, an edit sent without `send`, as one that `answered` waits for.
    func track(_ work: @escaping @MainActor () async -> Void) {
        nextTask += 1
        let id = nextTask
        inFlight[id] = Task { [weak self] in
            await work()
            self?.inFlight[id] = nil
        }
    }

    /// Esc: drops the edit and shows the model's text. Nothing is left to commit, so the
    /// end-of-editing that follows finds the text unchanged.
    func cancel(_ f: InspectorField) {
        dirty.remove(f)
        if f == .notes { notesTypedFor = nil }
        render(force: [f])
    }

    /// `kinds`: the kind each cue of a several-cue edit will have once it lands, which their next
    /// kind edits start from until the engine answers (one cue's comes from `command` itself).
    func send(
        _ command: Command, cue: ModelID, key: String, revert: Set<InspectorField>, coalesce: String? = nil,
        kinds: [ModelID: JSONValue] = [:], notes: String? = nil, refusedAs: String? = nil
    ) {
        guard !isLocked || opens(key) else { return }
        // The cues the edit was made for: a several-cue edit's refusal shows their values again
        // only while the same cues are shown.
        let shown = shownIDs
        let seqKey = "\(shown.count > 1 ? "batch" : cue.raw)/\(key)"
        let n = (editSeq[seqKey] ?? 0) + 1
        editSeq[seqKey] = n
        nextTask += 1
        let taskID = nextTask
        let property = command.json["property"]
        let sentWholes = Self.wholes(in: command.json)
        for w in sentWholes { pendingWholes[w.cue, default: [:]][w.key] = w.value }
        let sentKind = property.flatMap { pendingKind(cue, after: $0) }
        if let sentKind { pendingKinds[cue] = sentKind }
        for (id, kind) in kinds { pendingKinds[id] = kind }
        inFlight[taskID] = Task { [weak self] in
            guard let self else { return }
            // Cleared on success and on refusal alike. On success the model already holds the change:
            // a `result` with `ok.revision` is held until its `model_changed` is written,
            // so the next edit reads the new triggers. On refusal nothing
            // changed, so a refused field must not be sent again with the next edit.
            defer {
                inFlight[taskID] = nil
                for w in sentWholes where pendingWholes[w.cue]?[w.key] == w.value {
                    pendingWholes[w.cue]?[w.key] = nil
                    if pendingWholes[w.cue]?.isEmpty == true { pendingWholes[w.cue] = nil }
                }
                if let sentKind, pendingKinds[cue] == sentKind { pendingKinds[cue] = nil }
                for (id, kind) in kinds where pendingKinds[id] == kind { pendingKinds[id] = nil }
            }
            // A template's edits go as the template's own, whatever the control that made them. Only the first
            // of several edits sent before the engine stores the template sets it up.
            let setsUp =
                templateKind.map { kind in
                    !effectEdits.templateSetups.contains(kind)
                        && store.model.map { CueTemplates.stored(kind, in: $0) == nil } == true
                } ?? false
            let sent = templateKind.flatMap { kind in
                store.model.map { CueTemplates.rewrite(command, wireType: kind, model: $0, setUp: setsUp) }
            }
            if setsUp, let kind = templateKind { effectEdits.templateSetups.insert(kind) }
            // A list's edits go as the list's own.
            let lists = Set(store.model?.cueLists.map(\.id) ?? [])
            let outcome = await store.send(
                command: ListAsCue.rewrite(sent ?? command, lists: lists), coalesce: coalesce)
            if setsUp, let kind = templateKind { effectEdits.templateSetups.remove(kind) }
            // Answered: the model holds the edit (or refused it), so the unanswered copy must not hide it
            // from the render below.
            if let sentKind, pendingKinds[cue] == sentKind {
                pendingKinds[cue] = nil
                // The panels were last drawn with the overlay; show the model's kind now it is gone.
                if shownIDs == [cue] { render() }
            }
            if !kinds.isEmpty, kinds.contains(where: { pendingKinds[$0.key] == $0.value }) {
                for (id, kind) in kinds where pendingKinds[id] == kind { pendingKinds[id] = nil }
                if shownIDs == shown { render() }
            }
            if case .failure(let error) = outcome {
                if key == "\(InspectorField.notes)", let text = property?["value"]?.stringValue ?? notes {
                    // The notice carries the text (Copy Text); the field shows what the cue holds, and
                    // Close and Save go on.
                    onNotesNotSaved?(cue, text, error)
                    guard shownIDs == [cue] || (shown.count > 1 && shownIDs == shown), editSeq[seqKey] == n else {
                        return
                    }
                    render(force: revert.subtracting(dirty))
                    return
                }
                if case .engine = error, let refusedAs {
                    showRefusal(refusedAs)
                } else if case .engine = error {
                    showRefusal(String(format: loc("inspector.refused"), FailureText.editReason(error)))
                } else {
                    showRefusal(loc("inspector.failed"))
                }
                // A newer edit of the same thing is in flight or being typed: it decides what shows.
                guard shownIDs == [cue] || (shown.count > 1 && shownIDs == shown), editSeq[seqKey] == n else {
                    return
                }
                render(force: revert.subtracting(dirty))
            }
        }
    }

    /// The whole properties (`wholeProperties`) `command` sets, a transaction's included: cue, key, value.
    static func wholes(in command: JSONValue) -> [(cue: ModelID, key: String, value: JSONValue)] {
        if command["type"]?.stringValue == "transaction" {
            return (command["commands"]?.arrayValue ?? []).flatMap { wholes(in: $0) }
        }
        guard let id = command["id"]?.stringValue, let type = command["property"]?["type"]?.stringValue,
            wholeProperties.contains(type), let value = command["property"]?["value"]
        else { return [] }
        return [(ModelID(id), type, value)]
    }

    /// An edit sent outside the inspector (the cue list's Duration column) that changes the cue's kind:
    /// until it is answered, a kind edit made here must build on it, not on a pendingKinds entry that
    /// still holds the old value (#354). The returned closure ends the tracking once the engine answers.
    func trackPending(_ command: Command, cue: ModelID) -> () -> Void {
        guard let property = command.json["property"], let sentKind = pendingKind(cue, after: property) else {
            return {}
        }
        pendingKinds[cue] = sentKind
        return { [weak self] in
            if self?.pendingKinds[cue] == sentKind { self?.pendingKinds[cue] = nil }
        }
    }

    private func show(rejection: InspectorEdit.Rejection) {
        showRefusal(loc(rejection.messageKey))
    }

    /// `now` with each of `parts` set, an object part by its own parts (the engine's merge).
    static func merged(_ now: JSONValue, _ parts: JSONValue) -> JSONValue {
        guard case .object(var into) = now, case .object(let changes) = parts else { return parts }
        for (key, v) in changes { into[key] = into[key].map { merged($0, v) } ?? v }
        return .object(into)
    }

    /// The kind `cue` will have once `property` lands, when the property replaces it (`kind`) or a
    /// field inside it (`duration`, `load_to_time`): a kind edit sent before the answer must keep it.
    private func pendingKind(_ cue: ModelID, after property: JSONValue) -> JSONValue? {
        let type = property["type"]?.stringValue
        if type == "kind" { return property["value"] }
        if type == "kind_fields", let fields = property["value"]?.objectValue,
            let edited = cueForEdit, edited.id == cue, let kind = edited.raw["kind"]
        {
            return Self.kind(kind, with: fields)
        }
        guard let type, type == "duration" || type == "load_to_time", let value = property["value"],
            let edited = cueForEdit, edited.id == cue, var kind = edited.raw["kind"]
        else { return nil }
        kind.set(type, value)
        return kind
    }

    /// `kind` once the kind fields `fields` land in it.
    static func kind(_ kind: JSONValue, with fields: [String: JSONValue]) -> JSONValue {
        var kind = kind
        for (field, value) in fields {
            // A Video cue's pair or crop, or a Fade's picture values, may carry only their changed
            // parts, a pair's parts too (the engine merges them).
            if VideoGeometry.partialFields.contains(field), case .object = value, case .object? = kind[field] {
                kind.set(field, merged(kind[field] ?? .null, value))
            } else {
                kind.set(field, value)
            }
        }
        return kind
    }

    private func inspectorField(of control: Any?) -> InspectorField? {
        InspectorField.allCases.first { field($0) === control as? NSTextField }
    }

    func controlTextDidEndEditing(_ obj: Notification) {
        guard let f = inspectorField(of: obj.object) else { return }
        commit(f)
    }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        if selector == #selector(NSResponder.cancelOperation(_:)), let f = inspectorField(of: control) {
            cancel(f)
            view.window?.makeFirstResponder(nil)
            return true
        }
        return control.endTyping(by: selector)
    }

    func controlTextDidChange(_ obj: Notification) {
        if let f = inspectorField(of: obj.object) { dirty.insert(f) }
        // Duck or boost follows the number as it is typed, before it is committed.
        if obj.object as? NSTextField === duckDbField { relabelDuck(duckDbField.stringValue) }
    }

    func textDidChange(_ notification: Notification) {
        dirty.insert(.notes)
        if notesTypedFor == nil { notesTypedFor = cue?.id }
    }

    func textDidEndEditing(_ notification: Notification) { commit(.notes) }

    func textView(_ textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        if selector == #selector(NSResponder.cancelOperation(_:)) {
            cancel(.notes)
        } else if !textView.endsNotesTyping(selector) {
            return false
        }
        view.window?.makeFirstResponder(nil)
        return true
    }

    @objc private func popupChanged(_ sender: NSPopUpButton) {
        guard !isLocked else { return }
        let i = sender.indexOfSelectedItem
        if sender === colourPopup, let colour = sender.selectedItem?.representedObject as? String {
            sendEach(key: "colour") { .setProperty($0.id, .color(colour)) }
        } else if sender === secondColourPopup, let colour = sender.selectedItem?.representedObject as? String {
            sendEach(key: "secondColour") { .setProperty($0.id, .secondColor(colour)) }
        } else if sender === secondTriggerPopup, Self.secondTriggers.indices.contains(i) {
            sendEach(key: "second") { .setProperty($0.id, .secondTrigger(Self.secondTriggers[i])) }
        } else if sender === continuePopup, Self.continueModes.indices.contains(i) {
            sendEach(key: "continue") { .setProperty($0.id, .continueMode(Self.continueModes[i])) }
        } else if sender === targetTypePopup {
            aimTargets(atPatch: i == 1)
        } else if sender === targetPatchPopup, let id = sender.selectedItem?.representedObject as? String {
            let fields = PatchTarget.aim(at: ModelID(id))
            sendEach(key: "targetPatch") { PatchTarget.takesPatch($0) ? .setProperty($0.id, .kindFields(fields)) : nil }
        }
    }

    /// The target-type pop-up: every Fade or Reset cue shown aimed at a patch (its own when the
    /// workspace still has it, else the first) or back at its cue, which it kept. With no patch in the
    /// workspace nothing changes and the message line says why.
    private func aimTargets(atPatch: Bool) {
        guard let model = store.model else { return }
        var noPatch = false
        sendEach(key: "targetType") { cue in
            guard PatchTarget.takesPatch(cue), PatchTarget.isPatch(cue) != atPatch else { return nil }
            guard let fields = atPatch ? PatchTarget.toPatch(cue, model: model) : PatchTarget.aimAtCue else {
                noPatch = true
                return nil
            }
            return .setProperty(cue.id, .kindFields(fields))
        }
        if noPatch {
            messageLabel.stringValue = loc("cuelist.target.noPatch")
            render()
        }
    }

    @objc private func checkChanged(_ sender: NSButton) {
        guard !isLocked || (notesOpen && sender === flaggedCheck) else { return }
        // A click on a mixed box sets the value on every cue; the box takes two states from then on.
        let on = sender.state != .off
        sender.allowsMixedState = false
        sender.state = on ? .on : .off
        if sender === groupLoopCheck || sender === groupShuffleCheck {
            let loop = sender === groupLoopCheck
            // The other box as shown (a click on it may not be answered yet); a mixed one is each cue's own.
            let other = loop ? groupShuffleCheck : groupLoopCheck
            let shown: Bool? = other.state == .mixed ? nil : other.state == .on
            sendEach(key: "groupMode") { cue in
                let mode = cue.raw["kind"]?["mode"]
                guard cue.kindType == "group" else { return nil }
                let own = shown ?? (mode?[loop ? "shuffle" : "loop"] == .bool(true))
                return .setProperty(
                    cue.id, .groupMode(type: "playlist", loop: loop ? on : own, shuffle: loop ? own : on))
            }
            return
        }
        if sender === onReleaseCheck {
            sendEach(key: "release") { .setProperty($0.id, .secondTriggerOnRelease(on)) }
            return
        }
        if sender === autoLoadCheck {
            sendEach(key: "autoLoad") { .setProperty($0.id, .autoLoad(on)) }
            return
        }
        if sender === skipCheck {
            sendEach(key: "skip") { .setProperty($0.id, .skipIfDisarmed(on)) }
            return
        }
        if sender === secondColourCheck {
            // Ticked, the second colour's menu opens for a pick; unticked, every second colour goes.
            secondColourUnlocked = on
            if !on {
                sendEach(key: "secondColour") { cue in
                    cue.raw["second_color"]?.stringValue.map { $0 != "none" } == true
                        ? .setProperty(cue.id, .secondColor("none")) : nil
                }
            }
            secondColourPopup.isEnabled = on
            return
        }
        let flagged = sender === flaggedCheck
        sendEach(key: flagged ? "flagged" : "armed") { .setProperty($0.id, flagged ? .flagged(on) : .armed(on)) }
    }
}

extension NSControl {
    /// Return and Esc in an inspector text field: the typing ends and the focus goes back, so Space
    /// fires GO (QLab 5.2.2 and 5.2.4, pp. 36-37: focus returns to the cue list). Return commits, by
    /// the end of editing that follows; Esc drops the text.
    func endTyping(by selector: Selector) -> Bool {
        switch selector {
        case #selector(NSResponder.insertNewline(_:)):
            window?.makeFirstResponder(nil)
        case #selector(NSResponder.cancelOperation(_:)):
            abortEditing()
            window?.makeFirstResponder(nil)
        default:
            return false
        }
        return true
    }
}

extension NSTextView {
    /// Return in any form but Shift-Return (`NotesTextView`), and Tab, end typing in a cue's notes.
    func endsNotesTyping(_ selector: Selector) -> Bool {
        [
            #selector(NSResponder.insertNewline(_:)), #selector(NSResponder.insertNewlineIgnoringFieldEditor(_:)),
            #selector(NSResponder.insertLineBreak(_:)), #selector(NSResponder.insertTab(_:)),
        ].contains(selector)
    }
}

extension NSEvent {
    /// Return or Enter with Shift alone. Only the modifiers count: Caps Lock and the keypad's flag say
    /// nothing about what was meant.
    var isShiftReturn: Bool {
        (keyCode == 36 || keyCode == 76)
            && modifierFlags.intersection([.shift, .option, .control, .command]) == .shift
    }
}

/// A box of several lines: Shift-Return makes a new line there, as Option-Return does, and keeps the
/// caret; plain Return is the box's delegate's. AppKit gives Shift-Return the same command as Return, so
/// the box's own editor takes the key.
final class LinesField: NSTextField {
    override class var cellClass: AnyClass? {
        get { LinesCell.self }
        set {}
    }
    fileprivate lazy var editor: NSTextView = {
        let view = LinesEditor()
        view.isFieldEditor = true
        // What goes out is what was typed: no curly quotes or long dashes put in for the user.
        view.isAutomaticQuoteSubstitutionEnabled = false
        view.isAutomaticDashSubstitutionEnabled = false
        view.isAutomaticTextReplacementEnabled = false
        view.isAutomaticSpellingCorrectionEnabled = false
        return view
    }()
}

private final class LinesCell: NSTextFieldCell {
    override func fieldEditor(for controlView: NSView) -> NSTextView? { (controlView as? LinesField)?.editor }
}

private final class LinesEditor: NSTextView {
    override func keyDown(with event: NSEvent) {
        if isEditable, event.isShiftReturn {
            insertNewlineIgnoringFieldEditor(nil)
        } else {
            super.keyDown(with: event)
        }
    }
}

/// A cue's notes, wherever they are shown: only Shift-Return types a new line, as in
/// QLab 5. AppKit gives it no selector of its own, so it is taken here from the key.
final class NotesTextView: NSTextView {
    /// A hint drawn in the empty view (Mixed: the selected cues' notes differ). Never part of the text.
    var placeholder: String? {
        didSet { if placeholder != oldValue { needsDisplay = true } }
    }

    /// The hint is drawn: the view is empty and has one.
    var showsPlaceholder: Bool { string.isEmpty && placeholder != nil }

    /// The size plain notes are drawn at; styled parts' sizes scale with it (the masthead's are larger).
    var baseSize = TextBase.notesSize {
        didSet {
            guard baseSize != oldValue, let storage = textStorage else { return }
            let runs = StyledText.runs(of: storage, base: .notes(size: oldValue))
            show(text: string, runs: runs)
        }
    }

    /// The notes' own style, which styled parts are read against.
    var styleBase: TextBase { .notes(size: baseSize) }

    /// The notes' styled parts as the engine stores them.
    var styledRuns: [JSONValue] { textStorage.map { StyledText.runs(of: $0, base: styleBase) } ?? [] }

    /// Shows `text` with its styled parts; nothing is redrawn when that is what is shown.
    func show(text: String, runs: [JSONValue]) {
        guard let storage = textStorage else { return }
        let wanted = StyledText.attributed(text, runs: runs, base: styleBase)
        if !storage.isEqual(to: wanted) {
            // The selection stays where it was, so a second Format item acts on the same characters.
            let selection = selectedRange()
            storage.setAttributedString(wanted)
            let end = storage.length
            let start = min(selection.location, end)
            setSelectedRange(NSRange(location: start, length: min(selection.length, end - start)))
        }
        if text.isEmpty { typingAttributes = styleBase.attributes }
    }

    /// Edit > Format on the notes: the selected characters, or what is typed next.
    func format(_ format: TextFormat) {
        guard isEditable else { return }
        SelectionFormat.apply(format, to: self, base: styleBase)
    }

    /// The font panel's change, on the selected characters (Format > Show Fonts).
    override func changeFont(_ sender: Any?) {
        guard isEditable, let manager = sender as? NSFontManager else { return }
        SelectionFormat.restyleFonts(in: self, range: selectedRange(), base: styleBase) { manager.convert($0) }
    }

    override func didChangeText() {
        super.didChangeText()
        // Styled text pasted from elsewhere keeps only what notes store (font, size, colour, underline,
        // background): what is shown is what is saved. Never while a character is being composed.
        if !hasMarkedText(), let storage = textStorage {
            show(text: string, runs: StyledText.runs(of: storage, base: styleBase))
        }
        // The first character typed hides the hint, deleting the last brings it back.
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard showsPlaceholder, let placeholder else { return }
        NSBezierPath.clip(bounds)
        let origin = textContainerOrigin
        let inset = textContainer?.lineFragmentPadding ?? 0
        (placeholder as NSString).draw(
            at: NSPoint(x: origin.x + inset, y: origin.y),
            withAttributes: [
                .font: font ?? NSFont.systemFont(ofSize: NSFont.systemFontSize),
                .foregroundColor: NSColor.placeholderTextColor,
            ])
    }

    override func keyDown(with event: NSEvent) {
        if isEditable, event.isShiftReturn {
            insertText("\n", replacementRange: selectedRange())
        } else {
            super.keyDown(with: event)
        }
    }
}

extension NSWindow {
    /// Ends the typing in the box of `view` that holds the caret, so that it commits as when the operator leaves
    /// it, and puts the caret back: a Save does not take the operator out of the box, where the next Space would
    /// be GO. (A box laid over a level closes as its typing ends.)
    /// It asks for no list of boxes, so one added later is covered.
    func commitTypingInPlace(in view: NSView) {
        guard let text = firstResponder as? NSText, text.isEditable, text.isDescendant(of: view) else { return }
        let box: NSView = text.delegate as? NSControl ?? text
        let caret = text.selectedRange
        makeFirstResponder(nil)
        guard box.window === self, !box.isHiddenOrHasHiddenAncestor, box.acceptsFirstResponder,
            makeFirstResponder(box), let typing = (box as? NSControl)?.currentEditor() ?? box as? NSText
        else { return }
        let length = (typing.string as NSString).length
        let start = min(caret.location, length)
        typing.selectedRange = NSRange(location: start, length: min(caret.length, length - start))
    }
}
