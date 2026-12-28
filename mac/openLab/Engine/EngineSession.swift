// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import Foundation

/// A window that could not be reattached after an engine restart (its show is gone, unreadable,
/// or an untitled workspace with no autosave).
struct ReattachFailure: Equatable, Sendable {
    var name: String
    var reason: String
}

enum SessionEvent: Equatable, Sendable {
    /// The app connection reached an engine run other than the one the windows were bound in.
    case newEngineRun
    /// Every window waiting for the new engine run was reopened, or failed (its window closed).
    /// `restored`: the workspaces whose newer autosave was opened. `editsLost`: windows that had
    /// unsaved changes and were reopened from their file (no autosave newer than it was left).
    case reattached(
        failures: [ReattachFailure], restored: [String], editsLost: [String] = [], editsLostWorkspaces: [ModelID] = [])
    /// Another computer's show closed here by itself: sent while its store is still in the session.
    case remoteShowEnded(doc: ModelID, show: String, host: String, reason: RemoteLink.End)
}

/// What `find_shows` answered: the shows announced on the network by now, and how the search goes.
struct FoundShows: Equatable, Sendable {
    var shows: [FoundShow] = []
    var state = ShowFindState.looking
}

/// What `join_show` answered: the show, or the shows to choose one of (the code is used by then).
enum JoinAnswer: Equatable, Sendable {
    case joined(ModelID)
    case choose([SharedShow])
}

/// A message the operator fired, by the connection it went on.
private struct SentPress: Hashable {
    let client: ObjectIdentifier
    let id: UInt64
    /// It starts cues in every workspace. (No part of which one it is.)
    var isHotkey = false

    static func == (a: Self, b: Self) -> Bool { a.client == b.client && a.id == b.id }
    func hash(into hasher: inout Hasher) {
        hasher.combine(client)
        hasher.combine(id)
    }
}

/// The app-level engine session: the unbound app connection, the list of open workspaces, and one
/// `EngineClient` + `WorkspaceStore` per workspace, in open order. No UI. Protocol 2 only: an
/// engine of another version refuses the `hello`.
///
/// Doc ids belong to one engine run: when the app connection reaches a new run (another token),
/// every store is detached and rebound by reopening its show (`open`; an untitled one from its
/// autosave), never by its old doc id. The store, and so its window, survives.
@MainActor
final class EngineSession: ObservableObject, EngineClientDelegate {
    @Published private(set) var workspaces: [WorkspaceInfo] = []
    @Published private(set) var connectionState: ConnectionState = .idle
    private(set) var stores: [ModelID: WorkspaceStore] = [:]
    /// The docs of `stores` in open order (the `workspaces` list order; a doc not listed yet last).
    private(set) var order: [ModelID] = []
    /// Stores waiting to be rebound in a new engine run, with what their window showed when the
    /// old run ended: in window order, then those with a file first once a reattach starts.
    private(set) var detached: [(info: WorkspaceInfo, store: WorkspaceStore)] = []
    /// Sent after `stores`, `order` or `detached` changed.
    let storesChanged = PassthroughSubject<Void, Never>()
    let events = PassthroughSubject<SessionEvent, Never>()

    let appClient: EngineClient
    /// The id of the last `joinShow`.
    private var joinRequest: UInt64?
    /// What the operator fires, in every workspace of this Mac and in all of them at once, in the order pressed.
    private let line = PressLine()
    /// The starts and Escs whose order in the engine is not known yet.
    private var presses = PressOrder<SentPress>()
    /// The panics sent again behind a start, not answered yet.
    private var panicsAgain = 0
    /// The workspace of the key window, if one is.
    var frontStore: () -> WorkspaceStore? = { nil }
    private let transport: EngineTransport
    private let infoProvider: @MainActor () -> Result<EngineConnectionInfo, EngineConnectionInfo.LoadError>
    private let scheduler: Scheduler
    private let clientName: String
    private var stateSub: AnyCancellable?
    /// The engine run the stores' doc ids belong to.
    private(set) var runToken: String?
    private var reattachTask: Task<Void, Never>?
    /// The detached shows of other computers being joined again, by store.
    private var rejoinTasks: [ObjectIdentifier: Task<Void, Never>] = [:]

    init(
        transport: EngineTransport,
        infoProvider: @escaping @MainActor () -> Result<EngineConnectionInfo, EngineConnectionInfo.LoadError>,
        scheduler: Scheduler = SystemScheduler(), handshakeScheduler: Scheduler = SystemScheduler(),
        clientName: String = "openLab for macOS"
    ) {
        self.transport = transport
        self.infoProvider = infoProvider
        self.scheduler = scheduler
        self.clientName = clientName
        appClient = EngineClient(
            transport: transport, infoProvider: infoProvider, scheduler: scheduler,
            handshakeScheduler: handshakeScheduler, clientName: clientName)
        appClient.delegate = self
        watch(appClient)
        stateSub = appClient.$state.sink { [weak self] in self?.connectionState = $0 }
    }

    func start() { appClient.start() }

    func stop() {
        cancelReattach()
        appClient.stop()
        for s in stores.values { s.client.stop() }
        for d in detached { d.store.client.stop() }
        stores = [:]
        order = []
        detached = []
        workspaces = []
        pendingCovers = [:]
        openedNames = [:]
        listed = []
        offeredAutosaves = [:]
        storesChanged.send()
    }

    /// The stores in open order.
    var orderedStores: [(doc: ModelID, store: WorkspaceStore)] {
        order.compactMap { doc in stores[doc].map { (doc, $0) } }
    }

    func doc(of store: WorkspaceStore) -> ModelID? {
        stores.first { $0.value === store }?.key
    }

    // MARK: Calls

    func newWorkspace() async -> Result<ModelID, EngineError> {
        await opened(docRequest(.new))
    }

    func open(path: String, recovery: RecoveryChoice? = nil) async -> Result<ModelID, EngineError> {
        // One whose window waits for this engine opens with its lists where they stood.
        let standby = detached.first { $0.info.path == path }?.store.standbyBefore
        let result = await opened(
            docRequest(.open(path: path, recovery: recovery, standby: standby)), path: path)
        if case .success(let doc) = result, let ms = offeredAutosaves[path] {
            if recovery == .restore { cover(doc) { $0.loadOwn(modifiedMs: ms) } }
            if recovery == .ignore { cover(doc) { $0.turnDown(modifiedMs: ms) } }
        }
        // Keyed by the path asked for: the caller repeats it with `restore`.
        if case .failure(.recoveryOffered(_, _, let ms)) = result { offeredAutosaves[path] = ms }
        if recovery != nil { offeredAutosaves[path] = nil }
        return result
    }

    /// A new workspace copied from a template, nil for a blank one.
    func newWorkspace(template name: String?) async -> Result<ModelID, EngineError> {
        await opened(docRequest(.newFromTemplate(name: name)), name: name)
    }

    func listTemplates() async -> Result<TemplateListing, EngineError> {
        switch await appClient.send({ .request(id: $0, .listTemplates) }) {
        case .success(let ok):
            if case .templates(let entries, let name, let folder, let warning)? = ok.data {
                return .success(
                    TemplateListing(
                        entries: entries, defaultName: name, warning: warning, folder: folder, known: true))
            }
            return .failure(.encoding("list_templates result has no list"))
        case .failure(let e): return .failure(e)
        }
    }

    func setDefaultTemplate(_ name: String?) async -> Result<Void, EngineError> {
        await appClient.send { .request(id: $0, .setDefaultTemplate(name: name)) }.map { _ in () }
    }

    func renameTemplate(_ name: String, to newName: String) async -> Result<Void, EngineError> {
        await appClient.send { .request(id: $0, .renameTemplate(name: name, newName: newName)) }.map { _ in () }
    }

    func deleteTemplate(_ name: String) async -> Result<Void, EngineError> {
        await appClient.send { .request(id: $0, .deleteTemplate(name: name)) }.map { _ in () }
    }

    /// What a QLab 5 workspace file converts to; opens nothing.
    func inspectQlab(path: String) async -> Result<QlabReport, EngineError> {
        switch await docRequest(.inspectQlab(path: path)) {
        case .success(let ok):
            if case .qlabReport(let report)? = ok.data { return .success(report) }
            return .failure(.encoding("inspect_qlab result has no report"))
        case .failure(let e): return .failure(e)
        }
    }

    /// Opens a new, unsaved workspace converted from a QLab 5 workspace file.
    func importQlab(path: String, choice: QlabImportChoice) async -> Result<ModelID, EngineError> {
        await opened(
            docRequest(
                .importQlab(
                    path: path, cues: choice.cues, otherCues: choice.otherCues, audioPatches: choice.audioPatches,
                    videoOutputs: choice.videoOutputs)))
    }

    /// This Mac's audio devices and displays, for mapping a QLab workspace's outputs; a list the
    /// engine cannot give is empty (everything then starts unmapped).
    func localOutputs() async -> (devices: [DeviceEntry], displays: [StageDisplay]) {
        var devices: [DeviceEntry] = []
        var displays: [StageDisplay] = []
        if case .success(let ok) = await appClient.send({ .request(id: $0, .listDevices) }),
            case .devices(let list, _)? = ok.data
        {
            devices = list
        }
        if case .success(let ok) = await appClient.send({ .request(id: $0, .listDisplays) }),
            case .displays(let list, _)? = ok.data
        {
            displays = list
        }
        return (devices, displays)
    }

    /// Joins a show another computer shares (NET-06). `code`: only the first time. Not in the row of the
    /// document requests: a computer that does not answer takes a while, and must hold up no open.
    /// `found`: the tag of the entry of `findShows` it was chosen by.
    func joinShow(address: String, code: String? = nil, workspace: ModelID? = nil, found: String? = nil) async
        -> Result<JoinAnswer, EngineError>
    {
        let result = await appClient.send { id in
            joinRequest = id
            return .request(id: id, .joinShow(address: address, code: code, workspace: workspace, found: found))
        }
        switch result {
        case .success(let ok):
            switch ok.data {
            case .opened(let doc)?:
                if stores[doc] == nil {
                    makeStore(doc, remote: true)
                    storesChanged.send()
                }
                return .success(.joined(doc))
            case .sharedShows(let shows)?: return .success(.choose(shows))
            default: return .failure(.encoding("join_show result has no doc and no shows"))
            }
        case .failure(let e): return .failure(e)
        }
    }

    /// Gives up the last `joinShow`: the show computer's operator is asked no more, and it is answered so.
    func cancelJoin() async {
        guard let join = joinRequest else { return }
        _ = await appClient.send { .request(id: $0, .cancelJoin(join: join)) }
    }

    /// The computers whose shows this one has joined, the latest first.
    func listHosts() async -> Result<[CollabHost], EngineError> {
        switch await appClient.send({ .request(id: $0, .listHosts) }) {
        case .success(let ok):
            if case .hosts(let hosts)? = ok.data { return .success(hosts) }
            return .success([])
        case .failure(let e): return .failure(e)
        }
    }

    /// The shows found on the local network by now; the engine looks for them while this is asked.
    /// `again`: the network is asked at once.
    func findShows(again: Bool = false) async -> Result<FoundShows, EngineError> {
        switch await appClient.send({ .request(id: $0, .findShows(again: again)) }) {
        case .success(let ok):
            if case .foundShows(let shows, let state)? = ok.data { return .success(.init(shows: shows, state: state)) }
            return .success(.init(shows: [], state: .unavailable))
        case .failure(let e): return .failure(e)
        }
    }

    func forgetHost(_ key: String) async -> Result<Void, EngineError> {
        await appClient.send { .request(id: $0, .forgetHost(key: key)) }.map { _ in () }
    }

    /// The operator left another computer's show: its store goes at once, whatever still arrives for it.
    func left(_ doc: ModelID) {
        leftDocs.insert(doc)
        removeStore(doc)
    }

    /// The remote docs of this engine run the operator left: a `workspaces` list sent before the engine had
    /// closed one still names it, and must not bring its window back.
    private var leftDocs: Set<ModelID> = []

    func openRecovery(_ entry: RecoveryEntryInfo) async -> Result<ModelID, EngineError> {
        let result = await opened(sendOpenRecovery(entry))
        if case .success(let doc) = result { cover(doc) { $0.load(entry) } }
        return result
    }

    /// The autosave time of each path's last `recovery_offer`: a `restore` opens that autosave.
    private var offeredAutosaves: [String: Int64] = [:]
    /// Covers for docs whose store is not made yet (one opened while windows are being reattached).
    private var pendingCovers: [ModelID: AutosaveCover] = [:]
    /// The docs of this engine run some `workspaces` list has named. The engine answers an `open`
    /// before it sends the list naming the new doc, so a list that does not name a doc closes it
    /// only once a list has named it: a store bound to a doc just opened (by the operator or a
    /// reattach) is never dropped by the list that was already on its way.
    private var listed: Set<ModelID> = []

    private func cover(_ doc: ModelID, _ update: (inout AutosaveCover) -> Void) {
        if let store = stores[doc] {
            update(&store.autosaveCover)
        } else {
            update(&pendingCovers[doc, default: AutosaveCover()])
        }
    }

    /// Deletes one autosave file the engine listed; it cannot be undone.
    func discardRecovery(_ entry: RecoveryEntryInfo) async -> Result<Void, EngineError> {
        let result = await docRequest(
            .discardRecovery(workspaceId: entry.workspaceId, pathHash: entry.pathHash, modifiedMs: entry.modifiedMs))
        return result.map { _ in () }
    }

    func scanRecovery() async -> Result<[RecoveryEntryInfo], EngineError> {
        switch await docRequest(.scanRecovery) {
        case .success(let ok):
            if case .recoveryEntries(let e)? = ok.data { return .success(e) }
            return .success([])
        case .failure(let e): return .failure(e)
        }
    }

    /// Closes a workspace on the engine.
    func close(doc: ModelID, discardChanges: Bool = false) async -> Result<Void, EngineError> {
        let result = await appClient.send { .close(id: $0, doc: doc, discardChanges: discardChanges) }
        return result.map { _ in () }
    }

    /// The connections of the workspaces open here. One of a show on another computer is left out: a panic on
    /// it stops that show alone, and no other panic or hotkey reaches that show.
    private var ownClients: [EngineClient] {
        orderedStores.map(\.store).filter { $0.client.state == .connected && !$0.isRemote }.map(\.client)
    }

    /// The connection a cue hotkey goes on. The engine reads each connection on its own, so a hotkey could be
    /// read before the GO sent ahead of it on another: it goes on the one whose last press the engine has not
    /// answered, else the front workspace's, where the next GO goes too. The app's own takes it with no
    /// workspace connected.
    private var pressClient: EngineClient {
        let own = ownClients
        let unanswered = own.filter(\.awaitsPress)
        let candidates = unanswered.isEmpty ? own : unanswered
        let front = frontStore()?.client
        return candidates.first { $0 === front } ?? candidates.first ?? appClient
    }

    /// App-scope panic (Esc): every open workspace, sent before this returns. Starts pressed before it and
    /// not sent yet are called off.
    ///
    /// It goes on the app's own connection: the engine stops reading one with many messages unanswered, so on
    /// a workspace's it would wait behind the edits of a drag. There it can overtake a start sent before it,
    /// which would then play on. The engine's answers say so (`PressOrder`), and that start's workspace gets
    /// the panic again; never on a guess, as a second panic during the fade stops everything hard. `now` (an
    /// alert holds the main queue, where no answer is seen before it is closed): behind every unanswered start
    /// at once.
    func panicAll(now: Bool = false, answered: @escaping @MainActor (Result<OkBody, EngineError>) -> Void) {
        line.stop(in: nil)
        let starts = presses.unansweredStarts
        sendPanic(on: appClient, answered: answered)
        guard now, !starts.isEmpty else { return }
        for client in ownClients {
            let here = starts.filter { $0.client == ObjectIdentifier(client) }
            guard !here.isEmpty else { continue }
            let everywhere = here.contains(where: \.isHotkey)
            if everywhere {
                sendAgain { answered in client.sendNow({ .panic(id: $0) }, completion: answered) }
            } else if let store = stores.values.first(where: { $0.client === client }) {
                sendAgain(store.panicAgain)
            }
        }
        presses.sentAgain(to: Array(stores.keys))
    }

    /// Sends the panic on `client`; if that is down, or ends before the answer, once more on a workspace's
    /// (`lost`: the one that went). A second panic only cuts the fade short; a lost one leaves the show playing.
    private func sendPanic(
        on client: EngineClient, for lost: SentPress? = nil, isSecond: Bool = false,
        answered: @escaping @MainActor (Result<OkBody, EngineError>) -> Void
    ) {
        var sent: SentPress?
        client.sendNow(
            { [self] id in
                let press = SentPress(client: ObjectIdentifier(client), id: id)
                sent = press
                if let lost { presses.resent(lost, as: press) } else { presses.pressed(press, isEsc: true) }
                line.isHeld = true
                return .panic(id: id)
            },
            completion: { [weak self] result in
                guard let self else { return answered(result) }
                switch result {
                case .failure(.disconnected), .failure(.notConnected):
                    let other = pressClient
                    if !isSecond, other !== appClient {
                        return sendPanic(on: other, for: sent, isSecond: true, answered: answered)
                    }
                default: break
                }
                answered(result)
                settle()
            })
    }

    /// Follows what is fired on `client`, a connection to our engine, to know what an Esc has overtaken.
    private func watch(_ client: EngineClient) {
        let key = ObjectIdentifier(client)
        client.onPress = { [weak self, weak client] id, event in
            guard let self, let client else { return }
            let press = SentPress(client: key, id: id)
            switch event {
            case .sent(.transport(_, let action)) where action.starts: return presses.pressed(press, isEsc: false)
            case .sent(.hotkey(_, _, _, up: false)):
                return presses.pressed(SentPress(client: key, id: id, isHotkey: true), isEsc: false)
            case .sent: return
            case .answered(.ok(let body)):
                switch body.data {
                case .acted(let docs)?: stopOvertaken(presses.acted(press, docs))
                case .transport(let seq)?:
                    let doc = stores.first { $0.value.client === client }?.key
                    stopOvertaken(presses.acted(press, doc.map { [DocSeq(doc: $0, seq: seq)] } ?? []))
                default: return
                }
            case .answered(.error): presses.gone { $0 == press }
            case .unreadable:
                // As late as can be, so that no start is left playing.
                let seq: UInt64 = presses.unansweredStarts.contains(press) ? .max : 0
                stopOvertaken(presses.acted(press, stores.keys.map { DocSeq(doc: $0, seq: seq) }))
            case .overdue: presses.overdue(press)
            }
            settle()
        }
        client.onLost = { [weak self] in
            self?.presses.gone { $0.client == key }
            self?.settle()
        }
    }

    /// The panic again in each of these workspaces, behind the start that was carried out after it.
    private func stopOvertaken(_ docs: [ModelID]) {
        for doc in docs {
            if let store = stores[doc] { sendAgain(store.panicAgain) }
        }
    }

    /// `send`: sends the panic, and gives what it is given the answer.
    private func sendAgain(_ send: @MainActor (@escaping @MainActor (Result<OkBody, EngineError>) -> Void) -> Void) {
        panicsAgain += 1
        send { [weak self] result in
            self?.panicsAgain -= 1
            if case .failure(let error) = result {
                engineLog.error("a panic behind an overtaken start failed: \("\(error)", privacy: .public)")
            }
            self?.settle()
        }
    }

    /// Lets what was pressed after an Esc go, once it is known what that Esc stopped.
    private func settle() {
        let held = panicsAgain > 0 || !presses.isSettled
        if line.isHeld != held { line.isHeld = held }
    }

    /// Engine-wide: Network cues run but send nothing to the kinds of address `network` has off (PB-10); `midi`
    /// the MIDI input and output overrides. Every value is set by each request.
    func setOutputOverrides(
        network: NetworkOutputOverrides, timecodeDisabled: Bool = false, midi: MidiOverrides = MidiOverrides()
    ) async -> Result<OkBody, EngineError> {
        await appClient.send {
            .request(
                id: $0,
                .setOutputOverrides(
                    networkDisabled: network.sendsNothing, network: network, timecodeDisabled: timecodeDisabled,
                    midi: midi))
        }
    }

    /// Engine-wide: with `disabled`, incoming timecode starts nothing.
    func setTimecodeInputOverride(disabled: Bool) async -> Result<OkBody, EngineError> {
        await appClient.send { .request(id: $0, .setTimecodeInputOverride(disabled: disabled)) }
    }

    /// Engine-wide: OSC and plain text from other devices (`external`) or from this Mac (`local`) held back.
    func setNetworkInputOverrides(externalDisabled: Bool, localDisabled: Bool) async -> Result<OkBody, EngineError> {
        await appClient.send {
            .request(
                id: $0, .setNetworkInputOverrides(externalDisabled: externalDisabled, localDisabled: localDisabled))
        }
    }

    /// App-scope cue hotkey: the engine matches it in every open workspace. Sent in the order pressed;
    /// `now`: before this returns, with all that waits only for its turn.
    func hotkey(
        key: String, modifiers: HotkeyModifiers, up: Bool, now: Bool = false,
        answered: @escaping @MainActor (Result<OkBody, EngineError>) -> Void
    ) {
        hotkeysPressed += 1
        let nr = hotkeysPressed
        // Counted from the press: a GO pressed after it is for what it leaves standing by.
        for (_, store) in orderedStores where !store.isRemote { store.hotkeyAsked(nr) }
        line.add(in: nil) { [weak self] goes in
            guard let self else { return }
            guard goes else { return hotkeyAnswered(nr, []) }
            let client = pressClient
            client.sendNow(
                { .hotkey(id: $0, key: key, modifiers: modifiers, up: up) },
                completion: { [weak self] result in
                    var docs: [DocSeq] = []
                    if case .success(let ok) = result, case .acted(let acted)? = ok.data { docs = acted }
                    self?.hotkeyAnswered(nr, docs)
                    answered(result)
                })
        }
        if now { line.sendWaiting() }
    }

    /// What a cue hotkey did in each workspace here is in that one's runtime message of the number told.
    private func hotkeyAnswered(_ nr: Int, _ docs: [DocSeq]) {
        for (doc, store) in orderedStores {
            store.headAnswered(.hotkey(nr), seq: docs.first { $0.doc == doc }?.seq)
        }
    }

    /// The cue hotkeys pressed so far.
    private var hotkeysPressed = 0

    /// Set once `shutdown` began: the engine's end that follows is not a crash.
    private(set) var isShuttingDown = false

    /// Windows on shows of this Mac waiting to be rebound in a new engine run, or a reattach under way.
    /// Another computer's may take long to answer, so nothing waits for one.
    var isReattaching: Bool { reattachTask != nil || oursWait }

    private var oursWait: Bool { detached.contains { !$0.store.isRemote } }

    /// Quit: tells the engine to exit (it writes recovery for every dirty doc), then drops the connections.
    func shutdown() async {
        isShuttingDown = true
        await appClient.goodbye(shutdown: true)
        stop()
    }

    private func sendOpenRecovery(_ entry: RecoveryEntryInfo) async -> Result<OkBody, EngineError> {
        await docRequest(
            .openRecovery(workspaceId: entry.workspaceId, pathHash: entry.pathHash, modifiedMs: entry.modifiedMs))
    }

    /// A `new` / `open` result: the new doc, or the autosave offer that opened nothing.
    /// `name`: what the doc is called until the engine says (a file's own name without one).
    private func opened(
        _ result: Result<OkBody, EngineError>, path: String? = nil, name: String? = nil
    ) async -> Result<ModelID, EngineError> {
        switch result {
        case .failure(let e): return .failure(e)
        case .success(let ok):
            switch ok.data {
            case .opened(let doc)?:
                openedNames[doc] =
                    name ?? path.map { URL(fileURLWithPath: $0).deletingPathExtension().lastPathComponent }
                    ?? loc("launcher.new")
                await ensureStore(doc, openedPath: path)
                return .success(doc)
            case .recoveryOffer(let path, let name, let modified)?:
                return .failure(.recoveryOffered(path: path, workspaceName: name, modifiedMs: modified))
            default:
                return .failure(.encoding("open result has no opened doc"))
            }
        }
    }

    // MARK: Delegate for the app connection

    /// No workspace on this connection means no revision to be behind (never triggers a resync).
    var revision: UInt64 { .max }

    func engineClient(_ client: EngineClient, didReceive message: ServerMessage) -> ApplyOutcome {
        switch message {
        case .appWelcome(_, let list):
            let token = client.connectedRun?.token
            // Doc ids start again from 0 in a new run: what an old run's lists named means nothing.
            if token != runToken { listed = [] }
            let newRun = runToken != nil && token != runToken && (!stores.isEmpty || !detached.isEmpty)
            if newRun { detachAll() }
            runToken = token
            setWorkspaces(list)
            startRejoins()
            if newRun || oursWait { startReattach() }
            return .applied
        case .workspaces(let list):
            setWorkspaces(list)
            return .applied
        case .closed(let doc):
            removeStore(doc)
            return .applied
        case .welcome:
            // A doc's welcome on the app connection: not a protocol 2 engine (it refuses at hello).
            engineLog.error("doc welcome on the app connection ignored")
            return .ignored
        default:
            return .ignored
        }
    }

    private func setWorkspaces(_ list: [WorkspaceInfo]) {
        workspaces = list
        // While windows wait to be rebound, a listed doc may be one of theirs being reopened: only
        // the reattach decides (it adds the rest when done), so no window is ever made twice. Another
        // computer's show may be one being joined again, and waits for that alone.
        if !oursWait && reattachTask == nil {
            let rejoining = !detached.isEmpty || !rejoinTasks.isEmpty
            for info in list where stores[info.doc] == nil && !leftDocs.contains(info.doc) {
                if rejoining && info.host != nil { continue }
                makeStore(info.doc, remote: info.host != nil)
            }
        }
        listed.formUnion(list.map(\.doc))
        for doc in stores.keys where listed.contains(doc) && !list.contains(where: { $0.doc == doc }) {
            // Another computer's show says on its own connection why it ended, which this list may
            // overtake: it goes when that connection does.
            if stores[doc]?.isRemote == true { continue }
            dropStore(doc)
        }
        var seen = Set<ModelID>()
        let inList = list.map(\.doc).filter { stores[$0] != nil && seen.insert($0).inserted }
        order = inList + order.filter { !inList.contains($0) && stores[$0] != nil }
        storesChanged.send()
    }

    /// A doc the operator just opened gets its store (and so its window) at once, unless a
    /// window waiting to be rebound will claim it: the reattach takes a doc open at that window's
    /// path (`alreadyOpen`), so a second store would leave that window failed. `openedPath` is the
    /// path asked for, since the engine sends the `result` before the `workspaces` list that names
    /// the doc. A new or other file's doc is nobody's.
    private func ensureStore(_ doc: ModelID, openedPath: String?) async {
        guard stores[doc] == nil else { return }
        if let openedPath, await Self.first(of: detached.compactMap(\.info.path), sameFileAs: openedPath) != nil {
            return
        }
        // Made meanwhile, while the disk was asked.
        guard stores[doc] == nil else { return }
        makeStore(doc)
        if let openedPath { openedPaths[doc] = openedPath }
        storesChanged.send()
    }

    /// The path each just-opened doc was asked for, known before the engine's workspace list names
    /// it: a window made at that moment can restore its layout before it is shown.
    private var openedPaths: [ModelID: String] = [:]

    /// The path `doc` was opened from, once: the window that reads it owns it, so a doc id the
    /// engine hands out again later never inherits it.
    func takeOpenedPath(_ doc: ModelID) -> String? { openedPaths.removeValue(forKey: doc) }
    var openedPathCount: Int { openedPaths.count }

    /// What each doc this app opened was asked for as, for one lost before the engine named it.
    private var openedNames: [ModelID: String] = [:]

    /// The files of this computer's open shows: another's path names no file here.
    var openPaths: [String] { workspaces.filter { $0.host == nil }.compactMap(\.path) }

    /// The first of `paths` that leads to the file at `path`: by its spelling, else (through a link,
    /// say) by the file itself, asked off the main thread as a disk can stall.
    static func first(of paths: [String], sameFileAs path: String) async -> String? {
        if let same = paths.first(where: { samePath($0, path) }) { return same }
        guard !paths.isEmpty else { return nil }
        return await Task.detached { paths.first { sameFile($0, path) } }.value
    }

    /// Whether two paths lead to one file, links followed. It looks at the disk.
    nonisolated static func sameFile(_ a: String, _ b: String) -> Bool {
        if samePath(a, b) { return true }
        var (one, other) = (stat(), stat())
        guard stat(a, &one) == 0, stat(b, &other) == 0 else { return false }
        return one.st_dev == other.st_dev && one.st_ino == other.st_ino
    }

    /// The engine's path equality, close enough: NFC and case-insensitive. A false "same" only
    /// defers a store to the end of the reattach.
    nonisolated static func samePath(_ a: String, _ b: String) -> Bool {
        a.precomposedStringWithCanonicalMapping.lowercased() == b.precomposedStringWithCanonicalMapping.lowercased()
    }

    private func makeStore(_ doc: ModelID, remote: Bool = false) {
        let client = EngineClient(
            transport: transport, infoProvider: infoProvider, scheduler: scheduler, clientName: clientName,
            workspace: doc, runToken: runToken)
        // A line of its own for another computer's show: a slow link or our own engine's panic holds up only
        // what is pressed in the shows they concern, and Esc here calls off nothing pressed there.
        let store = remote ? WorkspaceStore(client: client) : WorkspaceStore(client: client, line: line)
        if remote { store.markJoined() } else { watch(client) }
        if let cover = pendingCovers.removeValue(forKey: doc) { store.autosaveCover.merge(cover) }
        attach(store, as: doc)
        client.start()
    }

    private func attach(_ store: WorkspaceStore, as doc: ModelID) {
        stores[doc] = store
        if !order.contains(doc) { order.append(doc) }
        store.onClosed = { [weak self, weak store] in
            guard let self, let store, let doc = self.doc(of: store) else { return }
            self.remoteShowEnds(store, doc: doc)
            self.removeStore(doc)
        }
        remoteEnds[doc] =
            !store.isRemote
            ? nil
            : store.client.$state.sink { [weak self, weak store] state in
                // The show went while its connection was down: it is not reopened, as ours would be.
                guard case .failed(.engine) = state else { return }
                Task { @MainActor [weak self, weak store] in
                    guard let self, let store, let doc = self.doc(of: store) else { return }
                    self.remoteShowEnds(store, doc: doc)
                    self.removeStore(doc)
                }
            }
    }

    /// Watches the connections of the shows on other computers.
    private var remoteEnds: [ModelID: AnyCancellable] = [:]

    /// Says why another computer's show closes here, unless the operator closed it.
    private func remoteShowEnds(_ store: WorkspaceStore, doc: ModelID) {
        guard case .ended(let reason)? = store.remote?.link else { return }
        events.send(
            .remoteShowEnded(
                doc: doc, show: info(of: store, doc: doc).name, host: store.remote?.host ?? "", reason: reason))
    }

    private func removeStore(_ doc: ModelID) {
        guard stores[doc] != nil else { return }
        dropStore(doc)
        workspaces.removeAll { $0.doc == doc }
        storesChanged.send()
    }

    private func dropStore(_ doc: ModelID) {
        guard let store = stores.removeValue(forKey: doc) else { return }
        openedPaths[doc] = nil
        openedNames[doc] = nil
        remoteEnds[doc] = nil
        order.removeAll { $0 == doc }
        store.client.stop()
    }

    // MARK: Reattach after an engine restart

    /// The engine the stores were bound in is gone (its pid ended): every cue it played stopped.
    func engineRunEnded() {
        for s in stores.values {
            s.clearRuntime()
            s.loseLink()
        }
    }

    /// Every store leaves its doc id (it means nothing in the new run) and waits to be rebound.
    private func detachAll() {
        cancelReattach()
        for (doc, store) in orderedStores {
            store.client.stop()
            store.keepStandby()
            store.clearRuntime()
            store.loseLink()
            detached.append((info(of: store, doc: doc), store))
        }
        stores = [:]
        order = []
        pendingCovers = [:]  // doc ids of the old run
        openedPaths = [:]
        openedNames = [:]
        remoteEnds = [:]
        leftDocs = []
        listed = []
        events.send(.newEngineRun)
        storesChanged.send()
    }

    /// What the window shows: the store's own document state is the newest.
    func info(of store: WorkspaceStore, doc: ModelID) -> WorkspaceInfo {
        let listed = workspaces.first { $0.doc == doc }
        let known = store.document != nil ? store.document?.path : listed?.path
        // Another computer's show has no file here, only that file's name.
        let path = store.isRemote ? nil : known
        let stored = store.model?.name ?? listed?.name ?? openedNames[doc] ?? ""
        return WorkspaceInfo(
            doc: doc, workspaceId: store.model?.id ?? listed?.workspaceId ?? ModelID(""),
            name: store.isRemote ? WorkspaceInfo.shownName(stored: stored, path: known) : stored,
            path: path,
            dirty: store.document?.dirty ?? listed?.dirty ?? false,
            // The listed hash is of the listed path: a newer path (a save as not listed yet) has none.
            pathHash: path != nil && path == listed?.path ? listed?.pathHash : nil,
            // Not listed yet: it may be one, so it is never taken for a blank workspace.
            fromTemplate: listed?.fromTemplate ?? true,
            host: store.remote?.host ?? listed?.host)
    }

    private func startReattach() {
        guard reattachTask == nil else { return }
        reattachTask = Task { [weak self] in await self?.reattach() }
    }

    private func cancelReattach() {
        reattachTask?.cancel()
        reattachTask = nil
        for task in rejoinTasks.values { task.cancel() }
        rejoinTasks = [:]
    }

    /// Where a rebound window's show came from.
    private enum Source {
        case file, autosave
        /// The saved file, although the window had unsaved changes: they are gone.
        case fileEditsLost
    }

    private enum Rebind {
        /// `cover`: the autosave it was reopened from, if known.
        case bound(ModelID, Source, cover: AutosaveCover = AutosaveCover())
        case failed(String)
        /// The app connection dropped: try again at the next `welcome`.
        case interrupted
    }

    private var reattachFailures: [ReattachFailure] = []
    private var reattachRestored: [String] = []
    private var reattachEditsLost: [String] = []
    private var reattachEditsLostIDs: [ModelID] = []

    /// Reopens one window's show at a time (the engine takes one document request at a time). Only the
    /// shows of this Mac: see `startRejoins` for the others.
    private func reattach() async {
        // Windows with a file first: an untitled one's autosave can bind to a show file it names,
        // and that file's own window must have it by then (the engine then keeps the other untitled).
        detached = detached.filter { $0.info.path != nil } + detached.filter { $0.info.path == nil }
        var recovery: [RecoveryEntryInfo]?
        while let next = detached.first(where: { !$0.store.isRemote }), !Task.isCancelled {
            let outcome = await rebind(
                next.info, turnedDown: next.store.autosaveCover.turnedDown, standby: next.store.standbyBefore,
                recovery: &recovery)
            // Shows of other computers may have come back meanwhile, so its place may have changed.
            guard !Task.isCancelled, let at = detached.firstIndex(where: { $0.store === next.store }) else { return }
            switch outcome {
            case .interrupted:
                reattachTask = nil
                return
            case .bound(let doc, let source, let cover):
                detached.remove(at: at)
                next.store.autosaveCover.merge(cover)
                attach(next.store, as: doc)
                next.store.client.rebind(workspace: doc, runToken: runToken)
                switch source {
                case .file:
                    _ = next.store.receive(.log(.info, loc("engine.reattach.reopened")))
                case .autosave:
                    _ = next.store.receive(.log(.warn, loc("engine.reattach.restored")))
                    reattachRestored.append(next.info.name)
                case .fileEditsLost:
                    _ = next.store.receive(.log(.warn, loc("engine.reattach.editsLost")))
                    reattachEditsLost.append(next.info.name)
                    reattachEditsLostIDs.append(next.info.workspaceId)
                    engineLog.error(
                        "reopened \(next.info.name, privacy: .public) from its file: its unsaved edits had no autosave")
                }
            case .failed(let reason):
                detached.remove(at: at)
                next.store.client.stop()
                reattachFailures.append(ReattachFailure(name: next.info.name, reason: reason))
                engineLog.error("could not reattach \(next.info.name, privacy: .public): \(reason, privacy: .public)")
            }
            storesChanged.send()
        }
        guard !Task.isCancelled else { return }
        reattachTask = nil
        setWorkspaces(workspaces)  // the docs no window claimed (opened by another client) get theirs
        let failures = reattachFailures
        let restored = reattachRestored
        let editsLost = reattachEditsLost
        let editsLostIDs = reattachEditsLostIDs
        reattachFailures = []
        reattachRestored = []
        reattachEditsLost = []
        reattachEditsLostIDs = []
        events.send(
            .reattached(
                failures: failures, restored: restored, editsLost: editsLost, editsLostWorkspaces: editsLostIDs))
    }

    /// Joins again the other computers' shows whose windows wait for it. Each on its own: one that cannot
    /// be reached takes many seconds to fail, and holds up neither the shows of this Mac nor the others.
    private func startRejoins() {
        for (_, store) in detached where store.isRemote && rejoinTasks[ObjectIdentifier(store)] == nil {
            rejoinTasks[ObjectIdentifier(store)] = Task { [weak self] in await self?.joinAgain(store) }
        }
    }

    private func joinAgain(_ store: WorkspaceStore) async {
        let outcome = await rejoin(store)
        guard !Task.isCancelled else { return }
        rejoinTasks[ObjectIdentifier(store)] = nil
        guard let at = detached.firstIndex(where: { $0.store === store }) else { return }
        let name = detached[at].info.name
        switch outcome {
        case .interrupted: return
        case .bound(let doc, _, _):
            detached.remove(at: at)
            attach(store, as: doc)
            store.client.rebind(workspace: doc, runToken: runToken)
            _ = store.receive(.log(.info, loc("engine.reattach.reopened")))
        case .failed(let reason):
            detached.remove(at: at)
            store.client.stop()
            engineLog.error("could not reattach \(name, privacy: .public): \(reason, privacy: .public)")
            let failure = ReattachFailure(name: name, reason: reason)
            if reattachTask != nil {
                reattachFailures.append(failure)  // told with the shows of this Mac
            } else {
                events.send(
                    .reattached(failures: [failure], restored: [], editsLost: [], editsLostWorkspaces: []))
            }
        }
        setWorkspaces(workspaces)
    }

    /// Another computer's show after our engine restarted: joined again as any later time, with no code.
    private func rejoin(_ store: WorkspaceStore) async -> Rebind {
        guard let address = store.remote?.address else { return .failed(loc("engine.reattach.noDoc")) }
        let result = await appClient.send {
            .request(id: $0, .joinShow(address: address, workspace: store.model?.id))
        }
        switch result {
        case .success(let ok):
            if let doc = ok.data?.openedDoc, stores[doc] == nil { return .bound(doc, .file) }
            return .failed(loc("engine.reattach.noDoc"))
        case .failure(.notConnected), .failure(.disconnected): return .interrupted
        case .failure(let e): return .failed(Self.describe(e))
        }
    }

    private func rebind(
        _ info: WorkspaceInfo, turnedDown: Set<Int64>, standby: Standby?, recovery: inout [RecoveryEntryInfo]?
    ) async -> Rebind {
        if let path = info.path {
            // With no autosave newer than the file, a window with unsaved changes loses them.
            var source: Source = info.dirty ? .fileEditsLost : .file
            var cover = AutosaveCover()
            var result = await docRequest(.open(path: path, recovery: nil, standby: standby))
            if case .success(let ok) = result, case .recoveryOffer(_, _, let modified)? = ok.data {
                // An autosave newer than the file: the window showed it if it had unsaved changes
                // (the engine stopped before they were saved), unless the operator turned that very
                // autosave down: those are edits to the saved file, made since and with no autosave
                // yet. Otherwise it showed the saved file.
                let restore = info.dirty && !turnedDown.contains(modified)
                if restore {
                    source = .autosave
                    cover.loadOwn(modifiedMs: modified)
                } else {
                    cover.turnDown(modifiedMs: modified)
                }
                result = await docRequest(
                    .open(path: path, recovery: restore ? .restore : .ignore, standby: standby))
            }
            switch result {
            case .success(let ok):
                if let doc = ok.data?.openedDoc, stores[doc] == nil { return .bound(doc, source, cover: cover) }
                return .failed(loc("engine.reattach.noDoc"))
            case .failure(.engine(.alreadyOpen, _)):
                // Opened in this run already (a reattach cut short, or another client): take it.
                // A restored autosave opens dirty, the saved file clean: a window with unsaved
                // changes bound to a clean doc lost them (#337).
                let same = await Self.first(of: openPaths, sameFileAs: path)
                if let same, let listed = workspaces.first(where: { $0.host == nil && $0.path == same }),
                    stores[listed.doc] == nil
                {
                    let source: Source = !info.dirty ? .file : listed.dirty ? .autosave : .fileEditsLost
                    return .bound(listed.doc, source)
                }
                return .failed(FailureText.detail(.open, .engine(code: .alreadyOpen, message: "")))
            case .failure(.notConnected), .failure(.disconnected): return .interrupted
            case .failure(let e): return .failed(Self.describe(e))
            }
        }
        // The engine went before it had said anything of it: which autosave is its is not known.
        if info.workspaceId == ModelID("") { return .failed(loc("engine.reattach.notSeen")) }
        // Untitled: only its autosave holds it. The engine writes one for an untouched copy of a
        // template too, so a clean one with none is blank unless the list says it was a copy.
        if recovery == nil {
            switch await scanRecovery() {
            case .success(let entries): recovery = entries
            case .failure(.notConnected), .failure(.disconnected): return .interrupted
            case .failure: recovery = []
            }
        }
        let request: Request
        // Its own autosave if it has one (#385); else the one it was restored from.
        let entry =
            recovery?.first { $0.workspaceId == info.workspaceId && $0.pathHash == nil }
            ?? recovery?.first { $0.workspaceId == info.workspaceId }
        if let entry {
            request = .openRecovery(
                workspaceId: entry.workspaceId, pathHash: entry.pathHash, modifiedMs: entry.modifiedMs,
                standby: standby)
        } else if !info.dirty, !info.fromTemplate {
            // Not `new`: that would copy whatever template is the default now.
            request = .newFromTemplate(name: nil)
        } else {
            return .failed(loc("engine.reattach.noAutosave"))
        }
        switch await docRequest(request) {
        case .success(let ok):
            if let doc = ok.data?.openedDoc, stores[doc] == nil {
                var cover = AutosaveCover()
                if let entry { cover.load(entry) }
                // A clean one came back whole: only edits can be newer than the autosave.
                return .bound(doc, info.dirty ? .autosave : .file, cover: cover)
            }
            return .failed(loc("engine.reattach.noDoc"))
        case .failure(.notConnected), .failure(.disconnected): return .interrupted
        case .failure(let e): return .failed(Self.describe(e))
        }
    }

    /// Whether a document request is in flight from this app (see `docRequest`).
    private var docBusy = false
    private var docWaiters: [CheckedContinuation<Void, Never>] = []

    /// One request through the engine's document gate (`new`, `open`, `open_recovery`,
    /// `scan_recovery`). The engine handles one at a time and refuses a second, so the app sends
    /// them one after another (#499): an open right after an engine restart waits for the launch
    /// recovery scan, and the scan for the open. When another client holds the gate the engine
    /// still refuses; that refusal alone is tried again a few times. Any other error returns at once.
    private func docRequest(_ request: Request) async -> Result<OkBody, EngineError> {
        if docBusy {
            await withCheckedContinuation { docWaiters.append($0) }
        } else {
            docBusy = true
        }
        defer {
            if docWaiters.isEmpty { docBusy = false } else { docWaiters.removeFirst().resume() }
        }
        var result = await appClient.send { .request(id: $0, request) }
        for _ in 0..<5 {
            guard Self.isGateBusy(result) else { break }
            do { try await scheduler.sleep(seconds: 0.5) } catch { break }
            result = await appClient.send { .request(id: $0, request) }
        }
        return result
    }

    /// The engine's refusal while another document request is being handled (not its other
    /// `command_refused` reasons, which are the operator's to see).
    private static func isGateBusy(_ result: Result<OkBody, EngineError>) -> Bool {
        if case .failure(.engine(.commandRefused, let message)) = result {
            return message.contains("another document request")
        }
        return false
    }

    static func describe(_ e: EngineError) -> String { FailureText.detail(e) }
}
