// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import Foundation

struct CueRunState: Hashable, Sendable {
    var state: WireCueState
    var reason: WireBrokenReason?
}

struct LogEntry: Hashable, Sendable {
    var level: LogLevel
    var message: String
}

/// What changed, for views that update rows instead of reloading (the cue list). Sent after the
/// store's own properties hold the new values.
enum StoreChange: Sendable {
    /// Everything was replaced (welcome or snapshot).
    case reset
    /// A `model_changed` that applied, exactly as the engine sent it.
    case model(upserts: [Upsert], deletes: [Delete])
    /// Cues whose runtime display changed; `playheads` are the cues a playhead left or reached.
    case runtime(cues: Set<ModelID>, playheads: Set<ModelID>)
    /// Cues whose progress changed (running cues, and cues that stopped running).
    case progress(Set<ModelID>)
    /// Cues whose pre-wait or post-wait countdown changed, began or ended.
    case waits(Set<ModelID>)
    /// Groups and playlist children whose shown length or time to the next one changed.
    case shownTimes(Set<ModelID>)
    /// The workspace warnings were replaced, or a runtime warning arrived.
    case notices
}

/// The UI's mirror of one open workspace: the model plus the engine's runtime state, applied from
/// the protocol and published with Combine. View controllers read this and call its intent
/// methods; they never see the socket.
@MainActor
final class WorkspaceStore: ObservableObject, EngineClientDelegate {
    @Published private(set) var model: WorkspaceModel? {
        didSet {
            cuesByID = nil
            hotkeysOn = nil
        }
    }
    /// Every cue of `model` by its id, made at the first look-up after the model changed.
    private var cuesByID: [ModelID: Cue]?
    /// `model.cueHotkeys`, made at the first look-up after the model changed.
    private var hotkeysOn: [(cue: ModelID, chord: KeyChord)]?
    /// Counts the patch mappings this app changed (the engine sends nothing for one), so views showing
    /// where a patch plays read it again.
    @Published private(set) var patchMappingRevision = 0
    @Published private(set) var document: DocumentState?
    @Published private(set) var cueStates: [ModelID: CueRunState] = [:]
    /// The cues that have ended and still sound: their effects ring on (AUD-16). None of them runs.
    @Published private(set) var tailing: Set<ModelID> = []
    /// The cues falling in their playlist's crossfade; told with a cue's state, whose next one ends it.
    @Published private(set) var crossfadingOut: Set<ModelID> = []
    /// Where a cue stood when it last ended, until it starts again. The engine says that its effects ring on a
    /// moment after it says that it ended, and the Duration cell keeps the time while they do.
    private(set) var tailStands: [ModelID: ProgressItem] = [:]
    /// The audio effects this engine has; nil from an engine without any.
    @Published private(set) var effects: EffectCatalogue?
    @Published private(set) var problems: [ModelID: [WireProblem]] = [:]
    @Published private(set) var groupWarnings: Set<ModelID> = []
    @Published private(set) var playheads: [ModelID: ModelID] = [:]
    /// The playheads as the engine last reported them (`playheads` also holds those shown ahead of its echo).
    private(set) var engineHeads: [ModelID: ModelID] = [:]
    /// Per list, the moves sent with `showPlayheadAhead` that the engine has not answered. While any is
    /// open the list's `playheads` entry keeps the head shown ahead; the engine's echoes only update `engineHeads`.
    private var movesInFlight: [ModelID: Int] = [:]
    /// Per list with moves open, the highest runtime `seq` their answers named.
    private var answeredSeq: [ModelID: UInt64] = [:]
    /// Per list, the runtime `seq` at which the head shown goes back to the engine's: the answer to
    /// the last move came before the `runtime` messages up to its `seq` (they travel separately).
    private var settleAt: [ModelID: UInt64] = [:]
    /// The list the engine says GO acts on (`snapshot.active_list`, a `playhead` that is `active`): what a
    /// MIDI or OSC GO fires.
    private(set) var activeList: ModelID?
    /// The list this app's GO fires: the engine's active list, or the list the operator has gone to here
    /// since the engine last said (`goTo(list:)`; the engine hears of that with the next GO or playhead move
    /// there). Never a cart. It moves with no list shown: the views say when it is not the one they show.
    private(set) var goList: ModelID?
    /// The transport messages sent, numbered, and those not answered yet.
    private var transportsSent = 0
    private var transportsOpen: Set<Int> = []
    /// The highest runtime `seq` an answer has named.
    private var answeredTransportSeq: UInt64 = 0
    /// The last message sent before the operator chose the GO list, and the runtime `seq` its answers reach:
    /// a move the engine reports up to there was asked for before the choice and does not undo it.
    private var chosenAfter = 0
    private var chosenAtSeq: UInt64 = 0
    /// The last active list reported while those messages were unanswered.
    private var heldActive: (list: ModelID, seq: UInt64)?
    @Published private(set) var previewing: Set<ModelID> = []
    /// Those of `previewing` a panic is fading out: still heard, and can be previewed afresh.
    private(set) var previewsFading: Set<ModelID> = []
    /// The cues running or previewing on the audition outputs (PB-09). Their state comes as any cue's.
    @Published private(set) var auditioning: Set<ModelID> = []
    /// The levels of each output patch a Fade cue has moved, as the engine last reported them (none:
    /// every level at the patch's saved value). Runtime only: the patch in the model is unchanged.
    @Published private(set) var livePatchLevels: [ModelID: [PatchLiveLevel]] = [:]
    /// Cues started since they were last reset: their rows show the second colour, if they have one.
    @Published private(set) var played: Set<ModelID> = []
    /// Each Playlist group's next child, by group: the list marks it on the group's box.
    @Published private(set) var playlistNext: [ModelID: ModelID] = [:]
    @Published private(set) var progress: [ModelID: ProgressItem] = [:]
    /// The rate each Audio or Video cue reported running or previewing plays its file at, read from its
    /// progress (`RateGauge`); a cue leaves when its reports stop.
    private(set) var rateGauges: [ModelID: RateGauge] = [:]
    /// Where each loaded cue stands, as the engine's progress says: Load to Time or a Load cue's
    /// time into its action, a click in a timeline's point of its file. Only loaded cues are here;
    /// a cue leaving that state leaves.
    private(set) var loadedAt: [ModelID: LoadedStand] = [:]
    /// The progress of each cue previewing with no run of its own counting, kept apart from
    /// `progress` so a cue's earlier runs (an idle state) never hide it. Cleared when the preview ends.
    private(set) var previews: [ModelID: ProgressItem] = [:]
    /// Audio cues' media lengths as the engine probed them (`media_durations`, `media_duration`).
    @Published private(set) var mediaDurations: [ModelID: CueMediaDuration] = [:] {
        didSet { mediaDurationsVersion &+= 1 }
    }
    /// Counts changes to `mediaDurations`, so a view can tell a length changed without comparing them.
    private(set) var mediaDurationsVersion: UInt64 = 0
    /// What the list shows for each group and playlist child (`shown_times`), by cue. The engine drops a
    /// cue's entry when the cue goes.
    private(set) var shownTimes: [ModelID: CueShownTimes] = [:]
    /// Pre-wait and post-wait countdowns in progress (`progress.waits`), by cue.
    @Published private(set) var waits: [ModelID: [WaitProgress.Kind: WaitProgress]] = [:]
    /// The displays and where each stage is (VID-01), replaced by each `video_outputs` push or
    /// list answer; views observe it as a published property.
    @Published private(set) var videoOutputs = VideoOutputs()
    /// WS-04: the cues whose files are being copied into the show folder now (empty: none).
    @Published private(set) var copyingMedia: Set<ModelID> = []
    /// WS-04: the on-demand copy is running (the command is off meanwhile).
    @Published private(set) var copyOnDemandRunning = false
    /// WS-04: each copy's end, as the engine reports it (the window shows the notice).
    let mediaCopied = PassthroughSubject<MediaCopyReport, Never>()
    /// The address of each OSC message a capture wait took (`setOscCapture`).
    let oscCaptured = PassthroughSubject<String, Never>()
    /// The last `setOscCapture` asked for a wait: ended before Show Mode is entered, even when the
    /// engine's `document` saying it began has not come yet.
    private var oscCaptureAsked = false
    /// Each MIDI voice message a capture wait took (`setMidiCapture`).
    let midiCaptured = PassthroughSubject<MidiVoiceMessage, Never>()
    private var midiCaptureAsked = false
    /// The MIDI devices this machine has (TRG-02), by name, as the engine last listed them; nil until the
    /// first list, so a patch's device is not called missing before the engine has looked.
    @Published private(set) var midiDevices: (inputs: [String], outputs: [String])?
    /// TRG-04: what each cue list following timecode reads, as the engine last said (`timecode_input`); a
    /// list that stopped following has no entry. Not in a snapshot: kept across one for the lists that
    /// are still there, as the engine sends a list's status only when it changes.
    @Published private(set) var timecodeInputs: [ModelID: TimecodeInputStatus] = [:]
    /// When each list in `timecodeInputs` last began to run on its code (`TimecodeInputOrder`), so the
    /// app's monitor can show the stream that started last.
    private(set) var timecodeRunSince: [ModelID: UInt64] = [:]
    /// CT-02: the audio input devices and the microphone access; nil until the engine has said.
    @Published private(set) var inputDevices: (devices: [InputDeviceEntry], access: MicrophoneAccess)?
    /// Workspace-level notices in force (replaced by each `warnings` message).
    @Published private(set) var warnings: [WireWarning] = []
    /// Notices the app raises itself for this workspace (a key-map key that took a menu command's
    /// key), listed in the Warnings list after the engine's. Replaced as a whole.
    @Published private(set) var appNotices: [String] = []
    /// Warnings that arrived as runtime changes, newest last.
    @Published private(set) var runtimeWarnings: [WireWarning] = []
    /// Double-GO protection is in force: the GO button shows its border (the engine says when it
    /// begins and ends, on its own clock).
    @Published private(set) var goProtected = false
    /// How many GOs double-GO protection has ignored: the GO area flashes on each.
    @Published private(set) var goBlockedCount = 0
    static let unlistedWarnings: Set<String> = ["trigger_ignored", "target_not_running"]

    /// The states in which a cue's progress is shown: an ended cue reads its duration again.
    static func keepsProgress(_ state: WireCueState) -> Bool {
        state == .running || state == .fading || state == .paused || state == .stopping
    }
    /// The latest `status` (system health, DX-03); nil until the first one arrives.
    @Published private(set) var status: SystemStatus?
    @Published private(set) var logEntries: [LogEntry] = []
    /// How many `log` messages and notes have been added in all (the entries are bounded, this is
    /// not): entry `i` of `logEntries` is number `logCount - logEntries.count + i`.
    private(set) var logCount = 0
    /// Peak levels from `meters`, folded for the meter views on screen (not published: they redraw at the display rate).
    let meters = MeterBank()
    /// The newest show-log record number heard (`log_entry`, `log_tail`); 0: none on this connection.
    private(set) var logSeq: UInt64 = 0
    /// A `log_entry` arrived more than one past the last: records were not pushed, so a live view
    /// reads `log_tail` again (docs/protocol.md "Show log entries and status").
    let logGaps = PassthroughSubject<UInt64, Never>()
    /// A new connection (`welcome`): the engine may be a new run whose records count from 1 again.
    let logRuns = PassthroughSubject<Void, Never>()
    /// Notes the app itself made (`receive(.log)` from the app, not from the engine): relink
    /// results, key warnings, lifecycle warnings. They have no record number, so a log window
    /// shows them as local rows; `logNotes` announces each, `appNotes` holds the recent ones.
    let logNotes = PassthroughSubject<LogEntry, Never>()
    private(set) var appNotes: [LogEntry] = []
    private var applyingEngineMessage = false
    /// Every `log_entry` heard, in arrival order: an open log window appends those above the tail's `seq`.
    let logPushes = PassthroughSubject<(seq: UInt64, entry: ShowLogEntry), Never>()
    @Published private(set) var connectionState: ConnectionState = .idle
    /// This workspace's Show Mode (SM-01), as its window shows it. The engine is told so it can
    /// hold off sleep (SM-07); its `document.show_mode` is read back and wins when it changes.
    @Published private(set) var showMode = false
    /// Called as `showMode` is about to come on by the engine's word: the last moment before the lock.
    var onOutsideShowMode: (() -> Void)?
    /// The workspace's live fade preview (QLab 5 Tools menu): the engine keeps it, so a reconnect or relaunch takes its word.
    @Published private(set) var liveFadePreview = false
    /// Always audition (PB-09): the app's own GO and Preview go to the audition outputs. What the GO button
    /// shows, so what is sent goes by it. The engine keeps it: off when a show is opened, never saved.
    @Published private(set) var alwaysAudition = false
    /// Switches of `alwaysAudition` not answered yet: until then an earlier `document` does not move it.
    private var alwaysAuditionUnanswered = 0
    /// `showMode` is not known to have reached the engine (a send failed or is under way): the
    /// next snapshot is told it rather than taken from it.
    private var showModeUnsent = false

    let changes = PassthroughSubject<StoreChange, Never>()

    private(set) var revision: UInt64 = 0
    /// Edits (commands, undo, redo) this app has sent: the engine's own changes, such as a media
    /// copy's retargets, are not among them.
    private(set) var editsSent = 0
    private(set) var runtimeSeq: UInt64 = 0
    let client: EngineClient
    private var stateSub: AnyCancellable?

    /// Cues looked at while applying model changes; tests compare it across list sizes to show an
    /// edit in place does not scan the list.
    static var cueVisits = 0

    static let maxRuntimeWarnings = 100
    static let maxLogEntries = 500

    /// The engine closed this workspace (`closed` on its connection): its window goes at once.
    var onClosed: (() -> Void)?

    /// Marks the cues being copied; their rows draw again.
    private func setCopying(_ cues: Set<ModelID>, onDemand: Bool) {
        let touched = copyingMedia.symmetricDifference(cues)
        copyingMedia = cues
        if copyOnDemandRunning != onDemand { copyOnDemandRunning = onDemand }
        if !touched.isEmpty { changes.send(.runtime(cues: touched, playheads: [])) }
    }

    /// What the operator fires here waits its turn in it, with what is fired in the other workspaces.
    let line: PressLine

    init(client: EngineClient, line: PressLine = PressLine()) {
        self.client = client
        self.line = line
        client.delegate = self
        client.onConnected = { [weak self] in self?.standsByAgain() }
        connectionState = client.state
        stateSub = client.$state.sink { [weak self] state in
            self?.connectionState = state
            if state != .connected {
                self?.clearPreviewing()
                self?.meters.reset()
                // A copy does not outlive its engine connection's view of it.
                self?.setCopying([], onDemand: false)
            }
        }
    }

    /// A cue's progress as the cue list and inspector show it: its run's, or else its preview's (a
    /// preview counts as a play does).
    func shownProgress(_ cue: ModelID) -> ProgressItem? {
        progress[cue] ?? previews[cue]
    }

    /// The cue with `id` anywhere in any list, as `model.cue(_:)` finds it by searching the show: for views
    /// that look up each running cue at every message about them, or the cues a selection shows.
    func cueByID(_ id: ModelID) -> Cue? {
        if let cuesByID { return cuesByID[id] }
        var found: [ModelID: Cue] = [:]
        func index(_ cues: [Cue]) {
            for cue in cues {
                // Ids are unique; were they not, the first in the show is the one, as in a search.
                if found[cue.id] == nil { found[cue.id] = cue }
                index(cue.children)
            }
        }
        for list in model?.cueLists ?? [] { index(list.cues) }
        cuesByID = found
        return found[id]
    }

    /// What a cue's target `id` names, as `model.targetCue(_:)` finds it: the cue, else the cue list or cart as a
    /// stand-in cue.
    func targetByID(_ id: ModelID) -> Cue? {
        cueByID(id) ?? model?.listStandIn(id)
    }

    /// The show's cue hotkeys, as `model.cueHotkeys`: every key press asks for them more than once, and a search
    /// of a long show for each is what the press then costs.
    var cueHotkeys: [(cue: ModelID, chord: KeyChord)] {
        if let hotkeysOn { return hotkeysOn }
        let found = model?.cueHotkeys ?? []
        hotkeysOn = found
        return found
    }

    /// The rate `cue` plays its file at now: what its progress shows, or until that is read the rate it
    /// had when its run was first reported; a cue not reported, its own rate (1 for one without).
    func playRate(_ cue: ModelID) -> Double {
        rateGauges[cue]?.rate ?? PlaybackRate.of(cueByID(cue)?.raw["kind"]?["rate"])
    }

    /// Reads each reported cue's rate from where its file and its time have moved since the last report.
    private func gaugeRates(_ items: [ProgressItem]) {
        var next: [ModelID: RateGauge] = [:]
        for item in items where item.position != nil {
            // A time gone back is a new run (the gauge outlives the last report of the one before).
            let kept = rateGauges[item.cue].flatMap { g in item.elapsed < (g.elapsed ?? 0) ? nil : g }
            var gauge = kept ?? RateGauge(seed: PlaybackRate.of(cueByID(item.cue)?.raw["kind"]?["rate"]))
            gauge.take(elapsed: item.elapsed, position: item.position)
            next[item.cue] = gauge
        }
        rateGauges = next
    }

    /// The cue is being previewed: a press does not preview it again. One a panic is fading out can be.
    func isPreviewing(_ id: ModelID) -> Bool { previewing.contains(id) && !previewsFading.contains(id) }

    /// A dropped connection leaves nothing known to be previewing (the next snapshot says what is).
    private func clearPreviewing() {
        let ticking = Set(previews.keys)
        previews = [:]
        if !ticking.isEmpty { changes.send(.progress(ticking)) }
        guard !previewing.isEmpty else { return }
        let old = previewing
        previewing = []
        previewsFading = []
        // An audition's preview goes with it; an auditioned run keeps its state, and its mark, as a run does.
        auditioning = auditioning.filter { !old.contains($0) || cueStates[$0]?.state.isActive == true }
        changes.send(.runtime(cues: old, playheads: []))
    }

    /// The engine run this store mirrors is gone: none of its cues plays any more, so no window
    /// may show one as running while it waits to be reopened. Loaded and broken states stay (the
    /// next snapshot replaces them; they claim nothing is playing).
    func clearRuntime() {
        meters.reset()
        let live = Set(cueStates.filter { $0.value.state.isActive }.keys).union(previewing).union(tailing)
        let ticking = Set(progress.keys).union(previews.keys)
        tailing = []
        crossfadingOut = []
        tailStands = [:]
        let waiting = Set(waits.keys)
        cueStates = cueStates.filter { !$0.value.state.isActive }
        previewing = []
        previewsFading = []
        auditioning = []
        progress = [:]
        previews = [:]
        rateGauges = [:]
        waits = [:]
        let lengths = Set(shownTimes.keys)
        shownTimes = [:]
        // No list is in sync with an engine that is gone; a problem leaving drops its Warnings rows.
        let problems = timecodeInputs.values.contains { $0.problem != nil }
        if !timecodeInputs.isEmpty { timecodeInputs = [:] }
        timecodeRunSince = [:]
        if !live.isEmpty { changes.send(.runtime(cues: live, playheads: [])) }
        if !ticking.isEmpty { changes.send(.progress(ticking)) }
        if !waiting.isEmpty { changes.send(.waits(waiting)) }
        if !lengths.isEmpty { changes.send(.shownTimes(lengths)) }
        if problems { changes.send(.notices) }
    }

    // MARK: Intents (all go through the client)

    /// The playhead drawn on `cue` at once, for a click or key that has just sent it, so the arrow and
    /// the masthead move in the redraw that moves the highlight. The engine's echoes do not move it
    /// back while a move for the list is unanswered; `playheadAnswered` for the last one settles it
    /// on the engine's head (a refused move snaps back).
    func showPlayheadAhead(list: ModelID, cue: ModelID) {
        movesInFlight[list, default: 0] += 1
        settleAt[list] = nil
        guard playheads[list] != cue else { return }
        var heads: Set<ModelID> = [cue]
        if let old = playheads[list] { heads.insert(old) }
        playheads[list] = cue
        changes.send(.runtime(cues: [], playheads: heads))
    }

    /// The engine answered one move sent for `list`: `seq` is the runtime `seq` its answer named, nil
    /// for a move refused or a send that failed (which changed nothing). With none left open, the head
    /// shown is the engine's again once this store has applied every `runtime` message up to the
    /// highest such `seq`, so an accepted move's echo is in first and a refused or unknown cue's move
    /// (the engine only warns) goes back. A gap or a new engine brings a snapshot, which settles every list.
    func playheadAnswered(list: ModelID, seq: UInt64?) {
        guard let open = movesInFlight[list] else { return }
        if let seq { answeredSeq[list] = max(answeredSeq[list] ?? 0, seq) }
        if open > 1 {
            movesInFlight[list] = open - 1
            return
        }
        movesInFlight[list] = nil
        let target = answeredSeq.removeValue(forKey: list) ?? 0
        if target > runtimeSeq {
            settleAt[list] = target
        } else if let heads = reconcilePlayhead(list: list) {
            changes.send(.runtime(cues: [], playheads: heads))
        }
    }

    /// The link went before the engine answered a move sent for `list`: it may have been made. The head shown
    /// ahead stays, so an engine that is gone has the next one stand on the cue chosen last (`keepStandby`);
    /// one that is still there says in its snapshot where the list stands, which settles it.
    func playheadUnheard(list: ModelID) {
        guard let open = movesInFlight[list] else { return }
        movesInFlight[list] = open > 1 ? open - 1 : nil
        if open <= 1 { answeredSeq[list] = nil }
    }

    /// The head shown goes back to the engine's; the rows that change, or nil if it already is.
    private func reconcilePlayhead(list: ModelID) -> Set<ModelID>? {
        guard playheads[list] != engineHeads[list] else { return nil }
        var heads = Set<ModelID>()
        if let shown = playheads[list] { heads.insert(shown) }
        if let engine = engineHeads[list] { heads.insert(engine) }
        playheads[list] = engineHeads[list]
        // Another person's move held back until now is drawn from now.
        for at in (unseenHeads[list] ?? []).indices {
            unseenHeads[list]?[at].until = uptime() + UnseenHead.seenAfter
        }
        return heads
    }

    /// The operator went to `list` (chose it, or a cue in it, or its window): this app's GO fires it from
    /// now on, until the engine reports a later move of GO to another. A cart has no playhead and takes none.
    func goTo(list id: ModelID) {
        guard let list = model?.cueLists.first(where: { $0.id == id }), !list.isCart else { return }
        chosenAfter = transportsSent
        chosenAtSeq = answeredTransportSeq
        heldActive = nil
        if setGoList(id) { changes.send(.runtime(cues: [], playheads: [])) }
    }

    private func setGoList(_ id: ModelID?) -> Bool {
        guard goList != id else { return false }
        goList = id
        return true
    }

    /// Where the lists stood by in an engine run that is gone: the next one opens the show with them
    /// (`EngineSession.rebind`). Kept until this store is connected to one that did, as engines can go one
    /// after the other.
    private(set) var standbyBefore: Standby?
    /// The list this app's GO fired then.
    private var goListBefore: ModelID?
    /// When the engine last said anything about this workspace (UTC, ms since 1970). The app's own log lines
    /// (`receive(.log)`) are none of it: a GO that fails once the engine is gone writes one.
    private var lastHeardMs: Int64?

    /// The engine run is gone. Another computer's playheads are that computer's.
    func keepStandby() {
        guard standbyBefore == nil, !isRemote, let model else { return }
        // A list with no cues has not run past its last: it is left out, or it would stand by on nothing if
        // the show opens with cues in it again (their removal was lost).
        let lists = model.cueLists.filter { !$0.isCart && !$0.cues.isEmpty }.map(\.id)
        // The active one first, so that a show with more lists than can be named keeps it.
        let sorted = lists.filter { $0 == activeList } + lists.filter { $0 != activeList }
        standbyBefore = Standby(
            playheads: sorted.prefix(Standby.maxLists).map { StandbyHead(list: $0, cue: playheads[$0]) },
            activeList: activeList, lastHeardMs: lastHeardMs)
        goListBefore = goList
    }

    /// The first state of a new run is in: it has the lists where they stood.
    private func standsByAgain() {
        guard standbyBefore != nil else { return }
        standbyBefore = nil
        if let list = goListBefore { goTo(list: list) }
        goListBefore = nil
    }

    /// A transport message is sent and not answered yet.
    var isAwaitingTransport: Bool { !transportsOpen.isEmpty }

    /// Messages sent before the operator's choice of the GO list are still unanswered.
    private var choiceUnsettled: Bool { transportsOpen.contains { $0 <= chosenAfter } }

    /// The engine made `list` the active one in the runtime message `seq`. Whether the GO list moved.
    private func takeActive(_ list: ModelID, seq: UInt64) -> Bool {
        activeList = list
        if choiceUnsettled {
            heldActive = (list, seq)
            return false
        }
        return seq > chosenAtSeq && setGoList(list)
    }

    private func beginTransport(_ action: TransportAction) -> Int {
        transportsSent += 1
        transportsOpen.insert(transportsSent)
        headAsked(transportsSent, action)
        return transportsSent
    }

    private func endTransport(_ sent: Int, _ result: Result<OkBody, EngineError>) {
        transportsOpen.remove(sent)
        var carriedOut: UInt64?
        if case .success(let ok) = result, case .transport(let seq)? = ok.data {
            carriedOut = seq
            answeredTransportSeq = max(answeredTransportSeq, seq)
            if sent <= chosenAfter { chosenAtSeq = max(chosenAtSeq, seq) }
        }
        headAnswered(.transport(sent), seq: carriedOut)
        guard let held = heldActive, !choiceUnsettled else { return }
        heldActive = nil
        if held.seq > chosenAtSeq, setGoList(held.list) { changes.send(.runtime(cues: [], playheads: [])) }
    }

    /// The panic sent again, behind a start that an Esc overtook: one of the transport messages the engine counts
    /// a later GO's `pending` by, as any other.
    func panicAgain(completion: @escaping @MainActor (Result<OkBody, EngineError>) -> Void) {
        let sent = beginTransport(.panic)
        client.sendNow(
            { .transport(id: $0, .panic) },
            completion: { [weak self] result in
                self?.endTransport(sent, result)
                completion(result)
            })
    }

    @discardableResult
    func transport(_ action: TransportAction) async -> Result<OkBody, EngineError> {
        let sent = beginTransport(action)
        let result = await client.send { .transport(id: $0, action) }
        endTransport(sent, result)
        return result
    }

    /// What one press of the operator's fires, in the order pressed (`PressLine`): the actions go together,
    /// one result each, in order. `text`: what the engine must have taken first; false sends nothing. The
    /// task gives nil when the press was called off.
    @discardableResult
    func press(
        _ actions: [TransportAction], after text: (@MainActor () async -> Bool)? = nil
    ) -> Task<[Result<OkBody, EngineError>]?, Never> {
        let (answers, answer) = AsyncStream.makeStream(of: [Result<OkBody, EngineError>].self)
        // Counted from the press, not from its turn: a list the operator goes to while it waits is a later
        // choice than what it fires (`goTo`).
        let sent = actions.map(beginTransport)
        let end: (Bool) -> Void = { [self] goes in
            guard goes else {
                for id in sent { endTransport(id, .failure(.notConnected)) }
                return answer.finish()
            }
            let messages: [(UInt64) -> ClientMessage] = actions.map { action in
                { .transport(id: $0, action) }
            }
            client.sendAllNow(messages) { [self] results in
                for (id, result) in zip(sent, results) { endTransport(id, result) }
                answer.yield(results)
                answer.finish()
            }
        }
        if actions.contains(where: \.stopsEverything) {
            line.stop(in: self)
            end(true)
        } else {
            line.add(in: self, movesPlayhead: actions.allSatisfy(\.movesPlayhead), after: text, end: end)
        }
        return Task {
            for await results in answers { return results }
            return nil
        }
    }

    /// `press` for one action.
    @discardableResult
    func press(_ action: TransportAction) -> Task<Result<OkBody, EngineError>?, Never> {
        let answers = press([action])
        return Task { await answers.value?.first }
    }

    func go(list: ModelID) async -> Result<OkBody, EngineError> { await transport(.go(list: list)) }
    func panic() async -> Result<OkBody, EngineError> { await transport(.panic) }
    func goFrom(list: ModelID, cue: ModelID) async -> Result<OkBody, EngineError> {
        await transport(.goFrom(list: list, cue: cue))
    }
    func stopAll() async -> Result<OkBody, EngineError> { await transport(.stopAll) }
    func hardStopAll() async -> Result<OkBody, EngineError> { await transport(.hardStopAll) }
    func panicCue(_ cue: ModelID) async -> Result<OkBody, EngineError> { await transport(.panicCue(cue: cue)) }

    /// The workspace's volume limits (PB-11), as the engine has them.
    var volumeLimits: VolumeLimits {
        let settings = model?.settings
        return VolumeLimits(
            max: settings?["output_max_db"]?.doubleValue ?? VolumeLimits().max,
            min: settings?["output_min_db"]?.doubleValue ?? VolumeLimits().min)
    }

    /// `coalesce`: edits sent with the same key join one undo step (a fader drag).
    func send(command: Command, coalesce: String? = nil) async -> Result<OkBody, EngineError> {
        editsSent += 1
        return await client.send { .command(id: $0, command, coalesce: coalesce) }
    }

    func setProperty(_ cue: ModelID, _ property: CueProperty) async -> Result<OkBody, EngineError> {
        await send(command: .setProperty(cue, property))
    }

    /// nil clears the number.
    func setNumber(_ cue: ModelID, _ number: String?) async -> Result<OkBody, EngineError> {
        await send(command: .setNumber(cue, number))
    }

    func undo() async -> Result<OkBody, EngineError> {
        editsSent += 1
        return await client.send { .undo(id: $0) }
    }
    func redo() async -> Result<OkBody, EngineError> {
        editsSent += 1
        return await client.send { .redo(id: $0) }
    }
    func save() async -> Result<OkBody, EngineError> { await client.send { .request(id: $0, .save) } }
    func saveAs(path: String) async -> Result<OkBody, EngineError> {
        await client.send { .request(id: $0, .saveAs(path: path)) }
    }
    /// The autosaves loaded into this window (EngineSession keeps it up).
    var autosaveCover = AutosaveCover()
    /// Searches `folder` for the cues' missing files and lists what it finds; nothing is changed
    /// (`relink` with `preview`).
    func searchMissingFiles(in folder: String) async -> Result<OkBody, EngineError> {
        await client.send { .request(id: $0, .relink(folder: folder, preview: true)) }
    }
    /// NET-06: the files in another computer's show folder that a cue of `kind` plays. `cut`: there are more.
    func listShowFiles(kind: String) async -> Result<(files: [String], cut: Bool), EngineError> {
        switch await client.send({ .request(id: $0, .listShowFiles(kind: kind)) }) {
        case .success(let ok):
            guard case .showFiles(let files, let cut)? = ok.data else { return .success((files: [], cut: false)) }
            return .success((files: files, cut: cut))
        case .failure(let e): return .failure(e)
        }
    }
    /// WS-04: copies every file the cues target that is not in the show folder into it. Answered as
    /// the copy starts; `copyingMedia` and `mediaCopied` follow it (the engine refuses a second
    /// while one runs).
    func copyMediaIntoShowFolder() async -> Result<OkBody, EngineError> {
        await client.send { .request(id: $0, .copyMedia) }
    }
    /// The newest show-log entries the engine holds (oldest first); `max` nil: all of them.
    func logTail(max: UInt32? = nil) async -> Result<
        (entries: [ShowLogEntry], dropped: UInt64, seq: UInt64), EngineError
    > {
        switch await client.send({ .request(id: $0, .logTail(max: max)) }) {
        case .success(let ok):
            if case .logTail(let entries, let dropped, let seq)? = ok.data {
                logSeq = Swift.max(logSeq, seq)
                return .success((entries, dropped, seq))
            }
            return .failure(.encoding("log_tail result has no log_tail data"))
        case .failure(let e): return .failure(e)
        }
    }

    /// An Audio cue's file waveform over file seconds `start..<end` in `buckets` parts (AUD-14).
    /// `onPartial` is given the start of the drawing while the file is read: the columns so far, over
    /// the stretch they cover; the result replaces it whole.
    func waveform(
        cue: ModelID, start: Double, end: Double, buckets: Int, onPartial: (@MainActor (WaveformPeaks) -> Void)? = nil
    ) async -> Result<WaveformPeaks, EngineError> {
        let n = UInt32(Swift.max(1, Swift.min(buckets, 8192)))
        let partial = onPartial.map { handler in
            { @MainActor (p: WaveformPartial) in
                if p.cue == cue, let peaks = p.peaks { handler(peaks) }
            }
        }
        switch await client.send(
            { .request(id: $0, .waveform(cue: cue, start: start, end: end, buckets: n)) }, onPartial: partial)
        {
        case .success(let ok):
            if case .waveform(let peaks)? = ok.data { return .success(peaks) }
            return .failure(.encoding("waveform result has no waveform data"))
        case .failure(let e): return .failure(e)
        }
    }

    /// How long the sequence that starts at `cue` lasts, seconds (its auto-continue and auto-follow
    /// chain, as the engine times it); nil when its end is not known or the engine did not answer.
    func sequenceSpan(_ cue: ModelID) async -> Double? {
        guard case .success(let ok) = await client.send({ .request(id: $0, .sequenceSpan(cue: cue)) }),
            case .sequenceSpan(let span)? = ok.data
        else { return nil }
        return span
    }

    // MARK: Collaboration (NET-06)

    /// Who may join this show from other computers, as the engine last said; nil: it has not said, or the
    /// show is another computer's.
    @Published private(set) var collaboration: CollaborationState?
    /// This show is another computer's, as this one has joined it; nil: ours, or not heard of yet.
    @Published private(set) var remote: RemoteShowState?
    /// The show is another computer's, known from the moment it is joined: nothing may be done in it
    /// before its first `remote_show` says what.
    private(set) var joined = false
    /// What may be done in another computer's show has changed (its rights, its link or its Show Mode).
    /// Sent once the store holds the new values.
    let rightsChanged = PassthroughSubject<Void, Never>()
    /// Why something the operator asked for in another computer's show was not done, in words for the
    /// window to say.
    let refused = PassthroughSubject<RemoteRefusal, Never>()

    /// What the others on the show have selected, by cue, the show computer's operator first.
    private(set) var othersAt: [ModelID: [Other]] = [:]
    /// Somebody came or went, or selected something else: the cues to draw again.
    let othersChanged = PassthroughSubject<Set<ModelID>, Never>()
    /// The selection of one of this workspace's lists may have changed.
    let selectionMoved = PassthroughSubject<Void, Never>()
    /// Another computer's show: whether the playhead follows what is selected here, and it the playhead,
    /// while Control allows it; nil: as the show's setting has it. Of this window alone, never kept.
    private(set) var followsHere: Bool?
    /// Playheads another computer moved and the operator may not have seen move, the first first.
    private var unseenHeads: [ModelID: [UnseenHead]] = [:]
    /// The number of the change that put each playhead where the engine last reported it.
    private var headRevs: [ModelID: UInt64] = [:]
    /// What this app sent that may move a playhead and is not known to be carried out.
    private var headsAsked: [HeadAsked] = []
    /// What this app sent, from the first that is not known to be carried out, with the runtime message that
    /// holds what it did (0: none, it was refused).
    private var pressesSent: [(press: HeadPress, answered: UInt64?)] = []
    /// Seconds since the Mac started (tests: the clock they move).
    var uptime: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }

    private func setOthers(_ people: [PersonSelection]) {
        var now: [ModelID: [Other]] = [:]
        for person in people {
            // The show computer's operator is this one in a show of ours.
            guard let name = person.name ?? remote?.host else { continue }
            for cue in person.cues { now[cue, default: []].append(Other(colour: person.colour, name: name)) }
        }
        let was = othersAt
        othersAt = now
        othersChanged.send(Set(was.keys).union(now.keys).filter { was[$0] != now[$0] })
    }

    func setFollowsHere(_ on: Bool) {
        guard on != followsHere else { return }
        followsHere = on
        rightsChanged.send()
    }

    /// The playhead of `list` is about to go elsewhere, by whose action.
    private func headMoves(_ list: ModelID, by: HeadMover?) {
        guard case .person? = by else {
            unseenHeads[list] = nil
            return
        }
        let now = uptime()
        var moves = (unseenHeads[list] ?? []).filter { now < $0.until }
        moves.append(
            UnseenHead(from: engineHeads[list], since: headRevs[list] ?? 0, until: now + UnseenHead.seenAfter))
        unseenHeads[list] = moves
    }

    /// The operator's GO on `list` as it is sent: beside other people it says what they see standing by, as
    /// somebody else may have moved the playhead, or pressed GO, as they did, and how much of what they pressed
    /// before is not known here to be done: the engine knows what that did. Nil: a step before it was refused,
    /// so nobody can say what it is for, and it is not sent.
    func go(on list: ModelID, audition: Bool) -> TransportAction? {
        // With nobody else about there is nothing to mistake.
        guard othersHere else { return .go(list: list, audition: audition) }
        guard lastAsked(list)?.lost != true else { return nil }
        let (cue, rev) = headShown(list)
        return .goSeen(
            list: list, cue: cue, rev: rev, pending: UInt32(clamping: pressesSent.count), audition: audition)
    }

    /// The cue a step of the playhead goes from: the one the operator put it on last, or saw it on. Unknown: a
    /// GO of theirs, or a cue started, is on its way.
    func stepFrom(_ list: ModelID) -> HeadLeaves { lastAsked(list)?.leaves ?? .known(headShown(list).cue) }

    /// Where the playhead of `list` was put last here, if the engine has not said yet that it is there.
    func headOnItsWay(_ list: ModelID) -> HeadLeaves? { lastAsked(list)?.leaves }

    /// A step from where nobody knows was refused: so is what the operator presses next for it.
    func loseHead(_ list: ModelID) {
        guard let at = headsAsked.lastIndex(where: { $0.list == list }) else { return }
        headsAsked[at].lost = true
    }

    private func lastAsked(_ list: ModelID) -> HeadAsked? { headsAsked.last { $0.list == list } }

    /// The playhead of `list` as the operator has seen it, and the number of the change that put it there: one
    /// another person made takes a moment to be seen.
    private func headShown(_ list: ModelID) -> (cue: ModelID?, rev: UInt64) {
        let now = uptime()
        if let unseen = unseenHeads[list]?.first(where: { now < $0.until }) { return (unseen.from, unseen.since) }
        return (engineHeads[list], headRevs[list] ?? 0)
    }

    /// A transport action is on its way to the engine, by its number.
    private func headAsked(_ sent: Int, _ action: TransportAction) {
        var heads: [(list: ModelID, leaves: HeadLeaves)] = []
        switch action {
        case .setPlayhead(let list, let cue): heads = [(list, .known(cue))]
        case .resetAll: heads = headsLeft { .known($0.cues.first?.id) }
        default: if action.starts { heads = headsLeft { _ in .unknown } }
        }
        headsGo(.transport(sent), heads)
    }

    /// A cue hotkey is on its way to the engine, by its number.
    func hotkeyAsked(_ nr: Int) { headsGo(.hotkey(nr), headsLeft { _ in .unknown }) }

    /// Whatever starts may go to a cue of any list; which, only the engine knows.
    private func headsLeft(_ leaves: (CueList) -> HeadLeaves) -> [(list: ModelID, leaves: HeadLeaves)] {
        (model?.cueLists ?? []).filter { !$0.isCart }.map { ($0.id, leaves($0)) }
    }

    private func headsGo(_ press: HeadPress, _ heads: [(list: ModelID, leaves: HeadLeaves)]) {
        pressesSent.append((press: press, answered: nil))
        headsAsked += heads.map { HeadAsked(press: press, list: $0.list, leaves: $0.leaves) }
    }

    /// The engine answered: `seq` names the runtime message that holds what the press did; nil: it was refused
    /// or never got there.
    func headAnswered(_ press: HeadPress, seq: UInt64?) {
        if let seq {
            for at in headsAsked.indices where headsAsked[at].press == press { headsAsked[at].answered = seq }
        } else {
            headsAsked.removeAll { $0.press == press }
        }
        for at in pressesSent.indices where pressesSent[at].press == press { pressesSent[at].answered = seq ?? 0 }
        settleHeads()
    }

    /// Lets go of what was carried out and is applied here.
    private func settleHeads() {
        // The engine counts back from the GO, so one refused stays as long as one before it does.
        while let seq = pressesSent.first?.answered, seq <= runtimeSeq { pressesSent.removeFirst() }
        headsAsked.removeAll { asked in asked.answered.map { $0 <= runtimeSeq } ?? false }
    }

    /// Tells the others on the show what is selected here.
    func tellSelection(_ cues: [ModelID]) async {
        _ = await client.send { .request(id: $0, .setSelection(cues: cues)) }
    }

    /// The show is another computer's. Its requests wait as long as the engine's link to that computer
    /// does: a slow one is no sign that our engine is gone.
    func markJoined() {
        joined = true
        client.waitsForAnotherComputer = true
    }

    /// Our engine is gone, and the link it kept with it: nothing is allowed in another computer's show, and
    /// what is shown is old, until it has been joined again and says otherwise.
    func loseLink() {
        guard let now = remote, now.link == .connected else { return }
        remote = RemoteShowState(
            host: now.host, key: now.key, address: now.address, rights: now.rights, link: .retrying)
        rightsChanged.send()
    }

    /// The answer to what only the show computer may do.
    private static let hostOnly: Result<OkBody, EngineError> = .failure(.engine(code: .hostOnly, message: ""))

    /// Asks who may join; later changes come by themselves.
    func refreshCollaboration() async -> EngineError? {
        guard !isRemote else { return nil }  // who may join there is that computer's
        switch await client.send({ .request(id: $0, .collaboration) }) {
        case .success(let ok):
            if case .collaboration(let state)? = ok.data {
                collaboration = state
                othersChanged.send([])
            }
            return nil
        case .failure(let e): return e
        }
    }

    /// Lets other computers join this show, or lets all of them go.
    func setSharing(_ on: Bool) async -> Result<OkBody, EngineError> {
        await client.send { .request(id: $0, .setSharing(on: on)) }
    }

    /// Whether a new computer waits until it is let in.
    func setAskFirst(_ on: Bool) async -> Result<OkBody, EngineError> {
        await client.send { .request(id: $0, .setAskFirst(on: on)) }
    }

    /// Lets a computer that waits in with `rights`; nil turns it away. One that is not waiting any more is no
    /// failure: the question went with it.
    func answerGuest(_ key: String, _ rights: CollabRights?) async -> Result<OkBody, EngineError> {
        let result = await client.send { .request(id: $0, .answerGuest(key: key, rights: rights)) }
        if case .failure(.engine(.notFound, _)) = result { return .success(OkBody()) }
        return result
    }

    func setGuestRights(_ key: String, _ rights: RightsChange) async -> Result<OkBody, EngineError> {
        await client.send { .request(id: $0, .setGuestRights(key: key, rights: rights)) }
    }

    /// Lets the computer go; it needs a code to come back.
    func forgetGuest(_ key: String) async -> Result<OkBody, EngineError> {
        await client.send { .request(id: $0, .forgetGuest(key: key)) }
    }

    /// The pre-show check (SM-06): one report of what would keep the show from running.
    func preshowCheck() async -> Result<PreshowReport, EngineError> {
        switch await client.send({ .request(id: $0, .preshowCheck) }) {
        case .success(let ok):
            if case .preshowCheck(let report)? = ok.data { return .success(report) }
            return .failure(.encoding("preshow_check result has no preshow_check data"))
        case .failure(let e): return .failure(e)
        }
    }

    /// Enters or leaves Show Mode at once (the UI locks before the engine answers) and tells the
    /// engine. A failure is logged and stays owed: the next snapshot (a reconnect) sends it again.
    /// The task's value is the engine's answer (tests wait on it).
    @discardableResult
    func setShowMode(_ on: Bool) -> Task<Result<OkBody, EngineError>, Never> {
        // Another computer's show enters and leaves Show Mode there.
        if refuses(isRemote ? .hostOnly : nil) { return Task { Self.hostOnly } }
        showMode = on
        showModeUnsent = true
        return Task { await sendShowMode() }
    }

    /// Turns the live fade preview on or off; the engine answers with its `document`, whose word stands.
    @discardableResult
    func setLiveFadePreview(_ on: Bool) -> Task<Result<OkBody, EngineError>, Never> {
        if refuses(isRemote ? .hostOnly : nil) { return Task { Self.hostOnly } }
        liveFadePreview = on
        return Task { [client] in
            let result = await client.send { .request(id: $0, .setLiveFadePreview(on: on)) }
            if case .failure(let e) = result {
                engineLog.error(
                    "Live fade preview was not told to the engine: \(String(describing: e), privacy: .public)")
                if self.liveFadePreview == on { self.liveFadePreview = self.document?.liveFadePreview ?? false }
            }
            return result
        }
    }

    /// Turns always audition on or off. The button and the footer follow at once, and so does what GO sends;
    /// a switch the engine did not take goes back to what the engine holds.
    @discardableResult
    func setAlwaysAudition(_ on: Bool) -> Task<Result<OkBody, EngineError>, Never> {
        alwaysAudition = on
        alwaysAuditionUnanswered += 1
        return Task { [client] in
            let result = await client.send { .request(id: $0, .setAlwaysAudition(on: on)) }
            self.alwaysAuditionUnanswered -= 1
            if case .failure(let e) = result {
                engineLog.error(
                    "Always audition was not told to the engine: \(String(describing: e), privacy: .public)")
                if self.alwaysAuditionUnanswered == 0 {
                    self.alwaysAudition = self.document?.alwaysAudition ?? false
                }
            }
            return result
        }
    }

    /// Starts (or ends) a wait for the next OSC message that reaches the workspace: its address
    /// comes in `oscCaptured`, and the wait ends there.
    @discardableResult
    func setOscCapture(_ on: Bool) async -> Result<OkBody, EngineError> {
        oscCaptureAsked = on
        return await client.send { .request(id: $0, .setOscCapture(on: on)) }
    }

    /// Starts (or ends) a wait for the next MIDI voice message from any input: it comes in
    /// `midiCaptured`, and the wait ends there.
    @discardableResult
    func setMidiCapture(_ on: Bool) async -> Result<OkBody, EngineError> {
        midiCaptureAsked = on
        return await client.send { .request(id: $0, .setMidiCapture(on: on)) }
    }

    /// Asks the engine for its MIDI device lists; later changes come by themselves.
    func refreshMidiDevices() async {
        // On another computer's show the answer would be this Mac's devices, which that show never reads.
        guard !isRemote else { return }
        if case .success(let ok) = await client.send({ .request(id: $0, .listMidiDevices) }),
            case .midiDevices(let inputs, let outputs)? = ok.data
        {
            setMidiDevices(inputs: inputs, outputs: outputs)
        }
    }

    /// CT-02: asks for the audio input devices and the microphone access.
    func refreshInputDevices() async {
        guard !isRemote else { return }  // as `refreshMidiDevices`
        if case .success(let ok) = await client.send({ .request(id: $0, .listInputDevices) }),
            case .inputDevices(let devices, let access)? = ok.data
        {
            setInputDevices(devices, access: access)
        }
    }

    private func setInputDevices(_ devices: [InputDeviceEntry], access: MicrophoneAccess) {
        if inputDevices?.devices != devices || inputDevices?.access != access {
            inputDevices = (devices, access)
        }
    }

    private func setMidiDevices(inputs: [String], outputs: [String]) {
        if midiDevices?.inputs != inputs || midiDevices?.outputs != outputs { midiDevices = (inputs, outputs) }
    }

    private func sendShowMode() async -> Result<OkBody, EngineError> {
        let on = showMode
        showModeUnsent = true
        // A capture wait would take the next message a console sends for the show: the app asks for
        // the wait to end before it enters Show Mode.
        if on, oscCaptureAsked || document?.oscCapture != nil {
            if case .failure(let e) = await setOscCapture(false) {
                engineLog.error("The OSC capture wait was not ended: \(String(describing: e), privacy: .public)")
            }
            // The operator left Show Mode while the wait was ending: that newer choice sent its own
            // "off", and this stale "on" must not land after it.
            guard showMode else { return .success(OkBody(revision: nil, data: nil)) }
        }
        if on, midiCaptureAsked || document?.midiCapture != nil {
            if case .failure(let e) = await setMidiCapture(false) {
                engineLog.error("The MIDI capture wait was not ended: \(String(describing: e), privacy: .public)")
            }
            guard showMode else { return .success(OkBody(revision: nil, data: nil)) }
        }
        let result = await client.send { .request(id: $0, .setShowMode(on: on)) }
        // A newer choice made meanwhile owns the flag.
        guard showMode == on else { return result }
        switch result {
        case .success: showModeUnsent = false
        case .failure(let e):
            engineLog.error("Show Mode was not told to the engine: \(String(describing: e), privacy: .public)")
            _ = receive(.log(.warn, loc("showMode.error.engine")))
        }
        return result
    }

    /// After a snapshot (connect, reconnect, reattach): a mode the engine has not got (it restarted,
    /// or a send failed) is sent again; otherwise the engine's mode is taken (the app restarted
    /// while the engine kept the workspace in Show Mode).
    private func reconcileShowMode(engine: Bool) {
        // Another computer's show has that computer's mode, never one kept here.
        if isRemote {
            showModeUnsent = false
            if showMode != engine { showMode = engine }
            return
        }
        if showModeUnsent || (showMode && !engine) {
            if showMode != engine { Task { _ = await sendShowMode() } } else { showModeUnsent = false }
        } else if showMode != engine {
            takeShowMode(engine)
        }
    }

    /// The engine's word is the mode now. Another computer's show locks by its rights, and keeps what is
    /// typed by itself.
    private func takeShowMode(_ on: Bool) {
        if on, !isRemote { onOutsideShowMode?() }
        showMode = on
    }

    /// This Mac's audio devices. In another computer's show they are not asked for: that show never plays on them.
    func listDevices() async -> Result<OkBody, EngineError> {
        guard !isRemote else { return .failure(.engine(code: .hostOnly, message: "")) }
        return await client.send { .request(id: $0, .listDevices) }
    }

    /// The port this workspace listens on for OSC and whether it is open.
    func oscState() async -> Result<OkBody, EngineError> {
        await client.send { .request(id: $0, .oscState) }
    }

    /// Chooses the output device for the engine's next start (nil: the system default).
    func setOutputDevice(_ name: String?) async -> Result<OkBody, EngineError> {
        await client.send { .request(id: $0, .setOutputDevice(device: name)) }
    }

    /// Where each patch of this workspace plays on this machine.
    func listPatchMappings() async -> Result<[PatchMappingEntry], EngineError> {
        switch await client.send({ .request(id: $0, .listPatchMappings) }) {
        case .success(let ok):
            if case .patchMappings(let entries)? = ok.data { return .success(entries) }
            return .failure(.encoding("list_patch_mappings result has no patch_mappings data"))
        case .failure(let e): return .failure(e)
        }
    }

    /// Sets, or with nil clears, where `patch` plays on this machine.
    func setPatchMapping(_ patch: ModelID, _ mapping: PatchMapping?) async -> Result<OkBody, EngineError> {
        let result = await client.send { .request(id: $0, .setPatchMapping(patch: patch, mapping: mapping)) }
        if case .success = result { patchMappingRevision += 1 }
        return result
    }

    /// Sets where `patch` plays on this machine from a mapping made on another one: a device this Mac
    /// lacks is kept (the patch is unavailable), never swapped for another.
    func storePatchMapping(_ patch: ModelID, _ mapping: PatchMapping) async -> Result<OkBody, EngineError> {
        let result = await client.send { .request(id: $0, .storePatchMapping(patch: patch, mapping: mapping)) }
        if case .success = result { patchMappingRevision += 1 }
        return result
    }

    // MARK: Applying server messages

    func setAppNotices(_ texts: [String]) {
        guard texts != appNotices else { return }
        appNotices = texts
        changes.send(.notices)
    }

    func engineClient(_ client: EngineClient, didReceive message: ServerMessage) -> ApplyOutcome {
        applyingEngineMessage = true
        defer { applyingEngineMessage = false }
        lastHeardMs = Int64(Date().timeIntervalSince1970 * 1000)
        return receive(message)
    }

    /// Takes the displays and stage states (a push or the lists' answers); stage problems are
    /// workspace notices (the Warnings list shows them), so notice views redraw.
    func setVideoOutputs(_ v: VideoOutputs) {
        guard v != videoOutputs else { return }
        videoOutputs = v
        changes.send(.notices)
    }

    /// Applies one server message. `.gap` means the caller must request a snapshot.
    @discardableResult
    func receive(_ message: ServerMessage) -> ApplyOutcome {
        switch message {
        case .welcome(_, let snapshot, let catalogue):
            effects = catalogue
            // A new connection may be a new engine run, whose records count from 1 again; a same-run
            // resync (`snapshot`) keeps the number, or the first entry after it could not show a gap.
            logSeq = 0
            logRuns.send()
            replace(with: snapshot)
        case .snapshot(let snapshot):
            replace(with: snapshot)
        case .modelChanged(let rev, let upserts, let deletes):
            return applyModelChange(revision: rev, upserts: upserts, deletes: deletes)
        case .runtime(let seq, let changes):
            return applyRuntime(seq: seq, changes: changes)
        case .document(let d):
            let engineChanged = d.showMode != (document?.showMode ?? false)
            // Another computer's show got a folder with its first save: files can be chosen.
            let folderChanged = (d.path == nil) != (document?.path == nil)
            document = d
            if d.liveFadePreview != liveFadePreview { liveFadePreview = d.liveFadePreview }
            if alwaysAuditionUnanswered == 0, d.alwaysAudition != alwaysAudition { alwaysAudition = d.alwaysAudition }
            // Another client (or the engine) changed it: the engine's word is the mode now.
            if engineChanged, d.showMode != showMode, !showModeUnsent { takeShowMode(d.showMode) }
            if engineChanged || folderChanged, isRemote { rightsChanged.send() }
        case .progress(let items, let w, let moved):
            let patchLevels = Dictionary(moved.map { ($0.patch, $0.levels) }, uniquingKeysWith: { $1 })
            if patchLevels != livePatchLevels { livePatchLevels = patchLevels }
            let old = progress
            let oldPreviews = previews
            let oldWaits = waits
            // A previewing cue with no run of its own counting: the item is the preview's (the engine
            // sends it in place of a loaded cue's point), whatever state an earlier run left.
            let running = { (cue: ModelID) in self.cueStates[cue].map { Self.keepsProgress($0.state) } ?? false }
            let previewed = items.filter { previewing.contains($0.cue) && !running($0.cue) }
            let shown = items.filter { !previewing.contains($0.cue) || running($0.cue) }
            previews = Dictionary(previewed.map { ($0.cue, $0) }, uniquingKeysWith: { $1 })
            gaugeRates(items)
            // A voice fading out after its cue has ended (a panic) is still reported; the engine sends
            // nothing once all is quiet, so an item taken for an ended cue would never be cleared.
            let live = shown.filter { item in cueStates[item.cue].map { Self.keepsProgress($0.state) } ?? true }
            progress = Dictionary(live.map { ($0.cue, $0) }, uniquingKeysWith: { $1 })
            // A cue that has ended can leave the progress before the engine says that it ended.
            for (cue, stood) in old where progress[cue] == nil { tailStands[cue] = stood }
            let oldLoaded = loadedAt
            loadedAt = Dictionary(
                shown.compactMap { item in
                    guard cueStates[item.cue]?.state == .loaded else { return nil }
                    return (item.cue, LoadedStand(time: item.elapsed, position: item.position))
                }, uniquingKeysWith: { $1 })
            var next: [ModelID: [WaitProgress.Kind: WaitProgress]] = [:]
            for wait in w { next[wait.cue, default: [:]][wait.wait] = wait }
            waits = next
            let touched = Set(old.keys).union(progress.keys).union(oldLoaded.keys).union(loadedAt.keys)
                .union(oldPreviews.keys).union(previews.keys)
            if !touched.isEmpty { changes.send(.progress(touched)) }
            let waited = Set(oldWaits.keys).union(next.keys)
            if !waited.isEmpty { changes.send(.waits(waited)) }
        case .warnings(let w):
            warnings = w
            changes.send(.notices)
        case .log(let level, let text):
            logCount += 1
            logEntries.append(LogEntry(level: level, message: text))
            if !applyingEngineMessage {
                let note = LogEntry(level: level, message: text)
                appNotes.append(note)
                if appNotes.count > Self.maxLogEntries { appNotes.removeFirst(appNotes.count - Self.maxLogEntries) }
                logNotes.send(note)
            }
            if logEntries.count > Self.maxLogEntries { logEntries.removeFirst(logEntries.count - Self.maxLogEntries) }
        case .status(let s):
            status = s
            // The hub drops a push for a slow client without telling it: the newest record's number
            // in `status` is how a trailing loss is noticed (docs/protocol.md "Show log entries and status").
            if s.logSeq > logSeq { logGaps.send(s.logSeq) }
        case .closed(let doc):
            if doc == client.workspace {
                shownTimes = [:]
                onClosed?()
            }
        case .logEntry(let seq, let entry):
            // A live view appends the record; its number tells whether any were lost.
            logPushes.send((seq, entry))
            if logSeq > 0, seq > logSeq, seq - logSeq > 1 { logGaps.send(seq) }  // no `+ 1`: a hostile u64::MAX
            logSeq = Swift.max(logSeq, seq)
        case .meters(let outputs, let cues):
            meters.ingest(outputs: outputs, cues: cues)
        case .videoOutputs(let v):
            setVideoOutputs(v)
        case .mediaCopyProgress(let p):
            setCopying(Set(p.cues), onDemand: p.onDemand)
        case .mediaCopied(let report):
            setCopying([], onDemand: false)
            mediaCopied.send(report)
        case .oscCaptured(let address):
            oscCaptureAsked = false
            oscCaptured.send(address)
        case .midiCaptured(let message):
            midiCaptureAsked = false
            midiCaptured.send(message)
        case .midiDevices(let inputs, let outputs):
            setMidiDevices(inputs: inputs, outputs: outputs)
        case .inputDevices(let devices, let access):
            setInputDevices(devices, access: access)
        case .result, .error, .appWelcome, .workspaces, .unknown, .waveformPartial, .joinWaiting:
            // These belong to the client or session.
            break
        case .collaboration(let state):
            collaboration = state
            othersChanged.send([])
        case .selections(let people): setOthers(people)
        case .remoteShow(let state):
            markJoined()
            guard state != remote else { break }
            remote = state
            rightsChanged.send()
        }
        return .applied
    }

    private func replace(with s: Snapshot) {
        model = s.workspace
        document = s.document
        revision = s.revision
        runtimeSeq = s.runtimeSeq
        cueStates = Dictionary(
            s.cueStates.map { ($0.cue, CueRunState(state: $0.state, reason: $0.reason)) }, uniquingKeysWith: { $1 })
        // Where a cue already ringing stood is not in a snapshot: its row shows its duration, tinted.
        tailing = Set(s.cueStates.filter { $0.tailing == true }.map(\.cue))
        crossfadingOut = Set(s.cueStates.filter { $0.crossfade == "out" }.map(\.cue))
        tailStands = tailStands.filter { !(cueStates[$0.key].map { Self.keepsProgress($0.state) } ?? false) }
        problems = Dictionary(s.problems.map { ($0.cue, $0.problems) }, uniquingKeysWith: { $1 })
        groupWarnings = Set(s.groupWarnings)
        // The engine reports them again after a snapshot.
        livePatchLevels = [:]
        playheads = Dictionary(s.playheads.compactMap { e in e.cue.map { (e.list, $0) } }, uniquingKeysWith: { $1 })
        engineHeads = playheads
        headRevs = Dictionary(s.playheads.map { ($0.list, $0.rev) }, uniquingKeysWith: { $1 })
        unseenHeads = [:]
        // One answered is in the snapshot.
        headsAsked.removeAll { $0.answered != nil }
        for at in pressesSent.indices where pressesSent[at].answered != nil { pressesSent[at].answered = 0 }
        settleHeads()
        movesInFlight = [:]
        answeredSeq = [:]
        settleAt = [:]
        // A snapshot that says what the engine last said (a resync) leaves the operator on the list they chose.
        let active = s.activeList ?? s.workspace.mainList
        if active != activeList || goList.map(s.workspace.isList) != true { goList = active }
        activeList = active
        answeredTransportSeq = 0
        chosenAtSeq = 0
        heldActive = nil
        previewing = Set(s.previewing)
        previewsFading = Set(s.previewsFading ?? [])
        auditioning = Set(s.auditioning ?? [])
        played = Set(s.played ?? [])
        playlistNext = Dictionary((s.playlistNext ?? []).map { ($0.group, $0.cue) }, uniquingKeysWith: { $1 })
        mediaDurations = Dictionary((s.mediaDurations ?? []).map { ($0.cue, $0) }, uniquingKeysWith: { $1 })
        shownTimes = Dictionary((s.shownTimes ?? []).map { ($0.cue, $0) }, uniquingKeysWith: { $1 })
        // The engine says again what each list it follows reads, after every snapshot; a list it no longer
        // follows (gone, or its sync turned off while this connection was away) is told no more, so its
        // status goes here.
        let lists = Set(s.workspace.cueLists.filter { $0.timecodeSettings.follows }.map(\.id))
        if timecodeInputs.keys.contains(where: { !lists.contains($0) }) {
            timecodeInputs = timecodeInputs.filter { lists.contains($0.key) }
            timecodeRunSince = timecodeRunSince.filter { lists.contains($0.key) }
        }
        warnings = s.warnings
        progress = [:]
        previews = [:]
        rateGauges = [:]
        waits = [:]
        runtimeWarnings = []
        goProtected = false
        // A new connection's health is unknown until its first `status`.
        status = nil
        reconcileShowMode(engine: s.document.showMode)
        liveFadePreview = s.document.liveFadePreview
        if alwaysAuditionUnanswered == 0 { alwaysAudition = s.document.alwaysAudition }
        changes.send(.reset)
        if isRemote { rightsChanged.send() }
    }

    private func applyModelChange(revision rev: UInt64, upserts: [Upsert], deletes: [Delete]) -> ApplyOutcome {
        if rev <= revision { return .ignored }
        // Every newer revision is a change the file lacks, a gap's too. The engine's `document` follows
        // the `model_changed` and can arrive after the `result` of the edit, so a Close or Quit that
        // looks right after the answer must not see a stale "saved".
        if document?.dirty == false { document?.dirty = true }
        guard rev == revision + 1, var m = model else { return .gap }
        // What the patches send once this change is made, known before its cues are taken in.
        let typesBefore = m.networkMessageTypes
        var types = typesBefore
        for case .networkPatch(let id) in deletes { types[id] = nil }
        for case .networkPatch(_, let patch) in upserts {
            let type = NetworkMessageType(patch: patch.raw)
            types[patch.id] = type == .osc ? nil : type
        }
        var upserts = upserts
        if !types.isEmpty {
            upserts = upserts.map {
                guard case .cue(let list, let parent, let index, let cue) = $0 else { return $0 }
                return .cue(list: list, parent: parent, index: index, cue: cue.typed(types))
            }
        }
        for d in deletes {
            switch d {
            case .cue(let id): Self.removeCue(id, fromLists: &m.cueLists)
            case .cueList(let id): m.cueLists.removeAll { $0.id == id }
            case .patch(let id): m.patches.removeAll { $0.id == id }
            case .networkPatch(let id): m.networkPatches.removeAll { $0.id == id }
            case .midiPatch(let id): m.midiPatches.removeAll { $0.id == id }
            case .inputPatch(let id): m.inputPatches.removeAll { $0.id == id }
            case .stage(let id):
                if let name = m.stages.first(where: { $0.id == id })?.raw["name"]?.stringValue {
                    m.formerStageNames[id] = name
                }
                m.stages.removeAll { $0.id == id }
            case .route(let id): m.routes.removeAll { $0.id == id }
            case .unknown: return .gap
            }
        }
        for u in upserts {
            switch u {
            case .cue(let list, let parent, let index, let cue):
                guard let li = m.cueLists.firstIndex(where: { $0.id == list }) else { return .gap }
                // An edit in place (the usual one) is found where the engine says it goes: no scan.
                if Self.replace(cue, under: parent, at: index, in: &m.cueLists[li].cues) { continue }
                Self.removeCue(cue.id, fromLists: &m.cueLists)
                if let parent {
                    guard Self.insert(cue, under: parent, at: index, in: &m.cueLists[li].cues) else { return .gap }
                } else {
                    m.cueLists[li].cues.insert(cue, at: min(max(index, 0), m.cueLists[li].cues.count))
                }
            case .cueList(let id, let name, let number, let index, let timecode, let cart, let settings):
                var list = CueList(
                    id: id, name: name, number: number, cues: [], timecode: timecode, cart: cart, settings: settings)
                if let old = m.cueLists.firstIndex(where: { $0.id == id }) {
                    list.cues = m.cueLists.remove(at: old).cues
                }
                m.cueLists.insert(list, at: min(max(index, 0), m.cueLists.count))
            case .patch(let index, let patch):
                m.patches.removeAll { $0.id == patch.id }
                m.patches.insert(patch, at: min(max(index, 0), m.patches.count))
            case .networkPatch(let index, let patch):
                m.networkPatches.removeAll { $0.id == patch.id }
                m.networkPatches.insert(patch, at: min(max(index, 0), m.networkPatches.count))
            case .midiPatch(let index, let patch):
                m.midiPatches.removeAll { $0.id == patch.id }
                m.midiPatches.insert(patch, at: min(max(index, 0), m.midiPatches.count))
            case .inputPatch(let index, let patch):
                m.inputPatches.removeAll { $0.id == patch.id }
                m.inputPatches.insert(patch, at: min(max(index, 0), m.inputPatches.count))
            case .stage(let index, let stage):
                m.stages.removeAll { $0.id == stage.id }
                m.stages.insert(stage, at: min(max(index, 0), m.stages.count))
            case .route(let index, let route):
                m.routes.removeAll { $0.id == route.id }
                m.routes.insert(route, at: min(max(index, 0), m.routes.count))
            case .settings(let name, let settings):
                m.name = name
                m.settings = settings
            case .unknown: return .gap
            }
        }
        if types != typesBefore { upserts += m.retype(types) }
        // The active list is gone: GO is on the main list then, as the engine has it, and says nothing.
        if let gone = activeList, !m.isList(gone) { activeList = m.mainList }
        if let gone = goList, !m.isList(gone) { goList = activeList }
        model = m
        revision = rev
        changes.send(.model(upserts: upserts, deletes: deletes))
        return .applied
    }

    /// Removes the cue with `id` (ids are unique, so the first hit is the one); a scan that looks
    /// into groups that have children only.
    @discardableResult
    private static func removeCue(_ id: ModelID, from cues: inout [Cue]) -> Bool {
        if let i = cues.firstIndex(where: {
            cueVisits += 1
            return $0.id == id
        }) {
            cues.remove(at: i)
            return true
        }
        for i in cues.indices where !cues[i].children.isEmpty {
            if removeCue(id, from: &cues[i].children) { return true }
        }
        return false
    }

    private static func removeCue(_ id: ModelID, fromLists lists: inout [CueList]) {
        for i in lists.indices where removeCue(id, from: &lists[i].cues) { return }
    }

    /// Runs `body` on the children of the cue `parent`, wherever it is.
    private static func withChildren(of parent: ModelID, in cues: inout [Cue], _ body: (inout [Cue]) -> Void) -> Bool {
        for i in cues.indices where cues[i].id == parent || !cues[i].children.isEmpty {
            cueVisits += 1
            if cues[i].id == parent {
                body(&cues[i].children)
                return true
            }
            if withChildren(of: parent, in: &cues[i].children, body) { return true }
        }
        return false
    }

    /// Puts `cue` over the cue already at `index` under `parent` when that one has the same id.
    private static func replace(_ cue: Cue, under parent: ModelID?, at index: Int, in cues: inout [Cue]) -> Bool {
        func swap(_ list: inout [Cue]) -> Bool {
            cueVisits += 1
            guard list.indices.contains(index), list[index].id == cue.id else { return false }
            list[index] = cue
            return true
        }
        guard let parent else { return swap(&cues) }
        var done = false
        _ = withChildren(of: parent, in: &cues) { done = swap(&$0) }
        return done
    }

    private static func insert(_ cue: Cue, under parent: ModelID, at index: Int, in cues: inout [Cue]) -> Bool {
        withChildren(of: parent, in: &cues) { $0.insert(cue, at: min(max(index, 0), $0.count)) }
    }

    private func applyRuntime(seq: UInt64, changes: [RuntimeChange]) -> ApplyOutcome {
        if seq <= runtimeSeq { return .ignored }
        guard seq == runtimeSeq + 1 else { return .gap }
        runtimeSeq = seq
        var cues = Set<ModelID>()
        var heads = Set<ModelID>()
        var progressEnded = Set<ModelID>()
        var waitsEnded = Set<ModelID>()
        var lengths = Set<ModelID>()
        var noticed = false
        var goMoved = false
        for change in changes {
            switch change {
            case .cueState(let cue, let state, let reason, let rings, let crossfade):
                cueStates[cue] = CueRunState(state: state, reason: reason)
                cues.insert(cue)
                if rings == true {
                    tailing.insert(cue)
                } else {
                    tailing.remove(cue)
                }
                if crossfade == "out" {
                    crossfadingOut.insert(cue)
                } else if crossfadingOut.contains(cue) {
                    crossfadingOut.remove(cue)
                }
                if Self.keepsProgress(state) { tailStands[cue] = nil }
                // A paused or stopping cue keeps its (frozen or elapsed) progress: the engine still
                // reports it, and dropping it here would only have the next `progress` put it back.
                if state != .loaded, loadedAt[cue] != nil {
                    loadedAt[cue] = nil
                    progressEnded.insert(cue)
                }
                if !Self.keepsProgress(state), let stood = progress.removeValue(forKey: cue) {
                    tailStands[cue] = stood
                    progressEnded.insert(cue)
                }
                // Stop, Reset and Panic end the countdowns with the run (no last `progress` comes).
                if !state.isActive, waits[cue] != nil {
                    waits[cue] = nil
                    waitsEnded.insert(cue)
                }
            case .problems(let cue, let list):
                problems[cue] = list.isEmpty ? nil : list
                cues.insert(cue)
            case .groupWarning(let group, let on):
                if on { groupWarnings.insert(group) } else { groupWarnings.remove(group) }
                cues.insert(group)
            case .playhead(let list, let cue, let rev, let active, let by):
                // The same number: the list is the active one now, its playhead where it was.
                if headRevs[list] != rev { headMoves(list, by: by) }
                engineHeads[list] = cue
                headRevs[list] = rev
                if active, takeActive(list, seq: seq) { goMoved = true }
                // While a move is unanswered, or answered with its echo still to come, the head shown
                // ahead stays (an earlier move's echo must not pull it back); the settle reconciles.
                if movesInFlight[list] == nil, settleAt[list] == nil {
                    if let old = playheads[list] { heads.insert(old) }
                    if let cue { heads.insert(cue) }
                    playheads[list] = cue
                }
            case .preview(let cue, let active, let fading):
                if active, fading { previewsFading.insert(cue) } else { previewsFading.remove(cue) }
                if active { previewing.insert(cue) } else { previewing.remove(cue) }
                cues.insert(cue)
                // The preview's line and count go with it (its fading voice may still be reported).
                if !active, previews.removeValue(forKey: cue) != nil { progressEnded.insert(cue) }
            case .played(let cue, let on):
                if on { played.insert(cue) } else { played.remove(cue) }
                cues.insert(cue)
            case .playlistNext(let group, let next):
                // The mark leaves one child's row for another's.
                if let old = playlistNext[group] { cues.insert(old) }
                playlistNext[group] = next
                if let next { cues.insert(next) }
                cues.insert(group)
            case .goProtection(let active):
                goProtected = active
            case .auditioning(let cue, let active):
                if active { auditioning.insert(cue) } else { auditioning.remove(cue) }
                cues.insert(cue)
            case .warning(let w):
                // A GO inside the protection time is the protection working, not a fault: the GO
                // button flashes instead of a warning being listed.
                if w.type == "go_ignored", w.json["reason"]?.stringValue == "double_go" {
                    goBlockedCount += 1
                    continue
                }
                // A GO with no cue at the playhead (an empty list, the end of the list) does nothing and
                // QLab says nothing; the engine still posts the warning for OSC clients.
                if w.type == "go_ignored", w.json["reason"]?.stringValue == "no_cue" { continue }
                // Nothing went wrong in these: the operator pressed a key twice, or a fade ran with
                // nothing to fade. QLab shows nothing for them, so they are not listed or counted.
                if Self.unlistedWarnings.contains(w.type) { continue }
                runtimeWarnings.append(w)
                noticed = true
                if runtimeWarnings.count > Self.maxRuntimeWarnings {
                    runtimeWarnings.removeFirst(runtimeWarnings.count - Self.maxRuntimeWarnings)
                }
            case .shownTimes(let t):
                shownTimes[t.cue] = t.length == nil && t.postWait == nil ? nil : t
                lengths.insert(t.cue)
            case .mediaDuration(let d):
                // The Time & Loops tab draws the file once its length is known (AUD-14).
                mediaDurations[d.cue] = d
                cues.insert(d.cue)
            case .timecodeInput(let t):
                let old = timecodeInputs[t.list]
                if t.state == nil || t.state == .off {
                    timecodeInputs[t.list] = nil
                    timecodeRunSince[t.list] = nil
                } else {
                    if t.state == .running, old?.state != .running, old?.state != .freewheel {
                        timecodeRunSince[t.list] = TimecodeInputOrder.next()
                    }
                    if old != t { timecodeInputs[t.list] = t }
                }
                // A problem coming or going is a Warnings row for the list's timecode-triggered cues.
                if old?.problem != (t.state == .off ? nil : t.problem) { noticed = true }
            case .unknown(let type):
                engineLog.notice("ignoring unknown runtime change \(type, privacy: .public)")
            }
        }
        for (list, seq) in settleAt where seq <= runtimeSeq {
            settleAt[list] = nil
            if let moved = reconcilePlayhead(list: list) { heads.formUnion(moved) }
        }
        settleHeads()
        // A refusal to start a broken cue is past once the cue can play again: a later break
        // counts its own refusals afresh. The show log keeps every one.
        let playable = cues.filter {
            (problems[$0] ?? []).allSatisfy(\.letsPlay) && cueStates[$0]?.reason == nil
        }
        if !playable.isEmpty {
            let before = runtimeWarnings.count
            runtimeWarnings.removeAll { w in
                w.type == "cue_broken" && w.json["cue"]?.stringValue.map { playable.contains(ModelID($0)) } == true
            }
            if runtimeWarnings.count != before { noticed = true }
        }
        if !cues.isEmpty || !heads.isEmpty || goMoved {
            self.changes.send(.runtime(cues: cues, playheads: heads))
        }
        if !progressEnded.isEmpty { self.changes.send(.progress(progressEnded)) }
        if !waitsEnded.isEmpty { self.changes.send(.waits(waitsEnded)) }
        if !lengths.isEmpty { self.changes.send(.shownTimes(lengths)) }
        if noticed { self.changes.send(.notices) }
        return .applied
    }
}

/// Where a loaded cue stands until it starts: seconds into its action (0 when loaded by a click in
/// its timeline, or inside its pre-wait), and, for Audio and Video, the point of its file.
struct LoadedStand: Equatable, Sendable {
    let time: Double
    let position: Double?
}

/// What the transport menu items and the sidebar's buttons ask of the cues' states, so they agree.
extension WorkspaceStore {
    /// Whether any of `cues` (all cues when nil) plays, waits or fades: Pause has something to pause.
    func anyPlaying(in cues: [ModelID]? = nil) -> Bool {
        states(of: cues).contains { [.running, .fading, .preWaiting, .postWaiting].contains($0) }
    }

    /// Whether any of `cues` (all cues when nil) is held paused: Resume has something to resume.
    func anyPaused(in cues: [ModelID]? = nil) -> Bool { states(of: cues).contains(.paused) }

    /// Whether any of `cues` (all cues when nil) is live, previewing or still ringing: Stop and
    /// Panic have something to end.
    func anyActive(in cues: [ModelID]? = nil) -> Bool {
        let previews = cues.map { previewing.intersection($0) } ?? previewing
        let tails = cues.map { tailing.intersection($0) } ?? tailing
        return states(of: cues).contains { $0.isActive } || !previews.isEmpty || !tails.isEmpty
    }

    private func states(of cues: [ModelID]?) -> [WireCueState] {
        guard let cues else { return cueStates.values.map(\.state) }
        return cues.compactMap { cueStates[$0]?.state }
    }
}
