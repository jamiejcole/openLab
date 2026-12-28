// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import openLab

@MainActor
final class ScriptedAlerts: WorkspaceAlerts {
    var closePlaying = true
    var quitPlaying = true
    var quitDisconnected = false
    var closeShowMode = true
    var quitShowMode = true
    var saveChoices: [SaveChoice] = []
    /// Called as each question is asked, before it is answered.
    var onAsk: (@MainActor () -> Void)?
    private(set) var log: [String] = [] { didSet { onAsk?() } }
    private(set) var errors: [String] = [] { didSet { onAsk?() } }
    /// The workspace each close confirmation named, in the order asked.
    private(set) var closeNamed: [String] = []

    func confirmCloseWhilePlaying(workspace: String) -> Bool {
        closeNamed.append(workspace)
        log.append("closePlaying")
        return closePlaying
    }

    func confirmQuitWhilePlaying() -> Bool {
        log.append("quitPlaying")
        return quitPlaying
    }

    func confirmCloseInShowMode(workspace: String) -> Bool {
        closeNamed.append(workspace)
        log.append("closeShowMode")
        return closeShowMode
    }

    func confirmQuitInShowMode() -> Bool {
        log.append("quitShowMode")
        return quitShowMode
    }

    func confirmQuitDisconnected() -> Bool {
        log.append("quitDisconnected")
        return quitDisconnected
    }

    func unsavedChanges(workspace: String) -> SaveChoice {
        log.append("unsaved:\(workspace)")
        return saveChoices.isEmpty ? .cancel : saveChoices.removeFirst()
    }

    /// What the close-cue question is answered with, and the questions asked as `closeCue:<workspace>:<cue>`.
    var closeCueChoice: CloseCueChoice = .run
    private(set) var closeCueContexts: [CloseCueContext] = []
    func closeCueQuestion(workspace: String, cue: String, context: CloseCueContext) -> CloseCueChoice {
        log.append("closeCue:\(workspace):\(cue)")
        closeCueContexts.append(context)
        return closeCueChoice
    }

    var runOpenCue = true
    func confirmRunOpenCue(workspace: String, cue: String) -> Bool {
        log.append("openCue:\(workspace):\(cue)")
        return runOpenCue
    }

    func showError(_ message: String) { errors.append(message) }
    func showInfo(_ message: String) { log.append("info:\(message)") }

    /// nil: Cancel.
    var recoveryChoice: RecoveryChoice?
    func recoveryOffer(workspace: String, modifiedMs: Int64) -> RecoveryChoice? {
        log.append("recoveryOffer:\(workspace)")
        return recoveryChoice
    }

    var restoreAutosaves = true
    /// Overrides `restoreAutosaves` when set (a set-aside prompt's Delete).
    var autosaveChoice: AutosaveChoice?
    func offerAutosave(name: String, modifiedMs: Int64?, setAside: Bool) -> AutosaveChoice {
        log.append(setAside ? "setAsideAutosave:\(name)" : "autosave:\(name)")
        return autosaveChoice ?? (restoreAutosaves ? .restore : .skip)
    }

    var confirmDelete = true
    func confirmDeleteAutosave(name: String) -> Bool {
        log.append("confirmDelete:\(name)")
        return confirmDelete
    }
}

/// Counts the Esc a workspace window takes (`cancelOperation(_:)` or `keyDown`) while it is installed:
/// the Esc that reached the end of the responder chain and found a handler instead of the beep.
final class CancelTap {
    private final class Box: @unchecked Sendable { var n = 0 }
    private let count = Box()
    var taken: Int { count.n }
    private var restores: [() -> Void] = []

    /// Wraps `cancelOperation:` and `keyDown:` of the workspace window: Esc reaches one of them
    /// (a table's key bindings the first, a button or tab view the second) or it beeps.
    init() throws {
        let cancel = #selector(NSResponder.cancelOperation(_:))
        let count = count
        let cancelMethod = try XCTUnwrap(class_getInstanceMethod(WorkspaceWindow.self, cancel))
        let cancelOriginal = method_getImplementation(cancelMethod)
        let cancelBlock: @convention(block) (AnyObject, Any?) -> Void = { object, sender in
            count.n += 1
            typealias Call = @convention(c) (AnyObject, Selector, Any?) -> Void
            unsafeBitCast(cancelOriginal, to: Call.self)(object, cancel, sender)
        }
        method_setImplementation(cancelMethod, imp_implementationWithBlock(cancelBlock))
        restores.append { method_setImplementation(cancelMethod, cancelOriginal) }

        let key = #selector(NSResponder.keyDown(with:))
        let keyMethod = try XCTUnwrap(class_getInstanceMethod(WorkspaceWindow.self, key))
        let keyOriginal = method_getImplementation(keyMethod)
        let keyBlock: @convention(block) (AnyObject, NSEvent) -> Void = { object, event in
            if event.keyCode == 53 { count.n += 1 }
            typealias Call = @convention(c) (AnyObject, Selector, NSEvent) -> Void
            unsafeBitCast(keyOriginal, to: Call.self)(object, key, event)
        }
        method_setImplementation(keyMethod, imp_implementationWithBlock(keyBlock))
        restores.append { method_setImplementation(keyMethod, keyOriginal) }
    }

    func restore() { for undo in restores { undo() } }
}

final class Counter { var count = 0 }

@MainActor
final class AppControllerTests: XCTestCase {
    private var app: AppController!
    private var real: TestEngine!
    private var engine: WireTap!
    private var alerts: ScriptedAlerts!
    private var recents: [URL] = []
    private var keyDoc: ModelID?
    private var saveURL: URL?
    private var openURL: URL?

    private var defaultsSuite: String?
    private let sessionScheduler = ManualScheduler()
    private let quitScheduler = ManualScheduler()
    /// What `engine.json` is read as saying of the engine's shutdown.
    private var engineStopping = false
    /// The engine.json the app reads (another engine run's, after a restart).
    private var infoURL: URL!

    private let list: ModelID = "00000000-0000-0000-0000-000000000001"
    private let intro: ModelID = "00000000-0000-0000-0000-00000000000a"
    private let fade: ModelID = "00000000-0000-0000-0000-00000000000b"

    override func setUp() async throws { try await build() }

    /// Another client holds the engine's document gate: an open from the app is refused, tried again
    /// after the scheduler's wait, and opens once the gate is free, with no error for the operator.
    /// The other client's open reads and parses a large file, as the engine has no switch to hold its
    /// worker. If the app's request lost that race and simply opened, the attempt proves nothing and
    /// another is made; running out of attempts fails.
    func testAnOpenRefusedBecauseAnotherClientHoldsTheGateIsTriedAgain() async throws {
        let big = real.folder.appendingPathComponent("big-\(UUID().uuidString).openlab")
        try Data(repeating: 0x20, count: 64 * 1024 * 1024).write(to: big)
        addTeardownBlock { try? FileManager.default.removeItem(at: big) }
        let harness = real!
        let session = app.session
        for _ in 1...10 {
            engine.forgetSent()
            let held = Task { await harness.request(.open(path: big.path)) }
            // Answered in order on that connection: the engine has taken the open when this returns.
            _ = await harness.request(.listPatchMappings)
            let answered = Counter()
            let opening = Task {
                let result = await session.newWorkspace()
                answered.count = 1
                return result
            }
            await assertEventually("the request was refused, or opened") {
                let waiting = await self.sessionScheduler.waitingCount
                return waiting >= 1 || answered.count == 1
            }
            guard answered.count == 0 else {
                // Lost the race: the gate was free already.
                guard case .success(let doc) = await opening.value else { return XCTFail("new failed") }
                _ = await session.close(doc: doc, discardChanges: true)
                _ = await held.value
                continue
            }
            guard case .failure = await held.value else { return XCTFail("the big file is not a show") }
            await sessionScheduler.fire()
            guard case .success = await opening.value else { return XCTFail("the retry should have opened") }
            let requests = engine.requestCount { if case .new = $0 { return true } else { return false } }
            XCTAssertEqual(requests, 2, "refused once, then tried again")
            return
        }
        XCTFail("no attempt was refused: the retry was never exercised")
    }

    /// A real engine of this test's own with the demo show open as doc 1 (the engine numbers
    /// docs from 0: a first one is opened and closed), Intro playing (GO, which moves the playhead
    /// to the Fade cue below it) and unsaved changes, and the app connected to it with one window.
    private func build() async throws {
        app?.closeAllWindows()
        real = try await TestEngine.start(osc: name.contains("testOsc"))
        let real = real!
        NotesKeeper.folder = real.folder.appendingPathComponent("kept-notes", isDirectory: true)
        infoURL = real.infoURL
        let scratch = try await real.open("Second")
        _ = await real.app.send({ .close(id: $0, doc: scratch, discardChanges: true) })
        let doc = try await real.open("Demo")
        XCTAssertEqual(doc, "1")
        engine = WireTap()
        let session = EngineSession(
            transport: engine,
            infoProvider: { [unowned self] in
                EngineConnectionInfo.load(from: infoURL).map {
                    var info = $0
                    info.stopping = engineStopping
                    return info
                }
            }, scheduler: sessionScheduler)
        let suite = "openlab-tests-\(UUID().uuidString)"
        defaultsSuite = suite
        app = AppController(session: session, scheduler: quitScheduler, launchDefaults: UserDefaults(suiteName: suite))
        alerts = ScriptedAlerts()
        app.alerts = alerts
        app.noteRecent = { [unowned self] in recents.append($0) }
        app.recentURLs = { [unowned self] in recents }
        app.recentExists = { _ in true }
        // The recents checks answer at once here; a test that needs one held back says so.
        app.recentChecker.run = { _, work, deliver in deliver(work()) }
        app.keyWindow = { [unowned self] in keyDoc.flatMap { app.windows[$0]?.window } }
        app.pickSaveURL = { [unowned self] _, _ in saveURL.map { SaveTarget(url: $0) } }
        app.pickOpenURL = { [unowned self] in openURL }
        session.start()
        await assertEventually { app.windows.count == 1 && session.stores.values.allSatisfy { $0.model != nil } }
        let store = try XCTUnwrap(session.stores["1"])
        guard case .success = await store.go(list: list) else { return XCTFail("go") }
        try await real.advance(seconds: 0.05)
        await assertEventually {
            store.cueStates[self.intro]?.state == .running && store.playheads[self.list] == self.fade
        }
        guard case .success = await store.send(command: .setProperty(fade, .notes("unsaved"))) else {
            return XCTFail("edit")
        }
        await assertEventually { store.document?.dirty == true }
        engine.forgetSent()
    }

    override func tearDown() async throws {
        NotesNoticePanel.closeAll()
        app?.closeAllWindows()
        app = nil
        if let defaultsSuite { UserDefaults().removePersistentDomain(forName: defaultsSuite) }
        engine?.releaseResults()
        real?.stopInBackground()
        // Leaves nothing showing.
        for window in NSApp.windows where window.isVisible { window.close() }
    }

    static func hotkey(_ key: String, _ mods: [String] = []) -> String {
        let flags = ["shift", "control", "alt", "command"].map { "\"\($0)\":\(mods.contains($0))" }.joined(
            separator: ",")
        return #"{"key":"\#(key)","modifiers":{\#(flags)}}"#
    }

    /// Changes the workspace's key map through the engine (`set_workspace_setting hotkeys`): the
    /// fields of `hotkeys` over the ones it has.
    private func setHotkeys(_ doc: ModelID, _ hotkeys: String) async throws {
        try await XCTUnwrap(app.session.stores[doc]).setHotkeys(hotkeys)
    }

    /// Opens a copy of the demo show whose file holds `hotkeys` (a hand edit can hold a map the
    /// engine's commands refuse, a repeated key say); its doc, its window up.
    private func openShow(withHotkeys hotkeys: String) async throws -> ModelID {
        let source = try XCTUnwrap(
            Bundle(for: AppControllerTests.self).url(forResource: "TestShows", withExtension: nil))
        let dir = real.folder.appendingPathComponent("edited-\(UUID().uuidString)")
        try FileManager.default.copyItem(at: source.appendingPathComponent("Demo"), to: dir)
        let url = dir.appendingPathComponent("Demo.openlab")
        var show = try XCTUnwrap(JSONValue.parse(try String(contentsOf: url, encoding: .utf8)))
        var settings = try XCTUnwrap(show["workspace"]?["settings"])
        var map = try XCTUnwrap(settings["hotkeys"])
        for (key, value) in try XCTUnwrap(JSONValue.parse(hotkeys)?.objectValue) { map.set(key, value) }
        settings.set("hotkeys", map)
        show["workspace"]?.set("settings", settings)
        show["workspace"]?.set("id", .string(UUID().uuidString.lowercased()))
        try show.text().write(to: url, atomically: true, encoding: .utf8)
        let before = Set(app.windows.keys)
        await app.openWorkspace(url: url)
        await assertEventually { app.windows.count == before.count + 1 }
        let doc = try XCTUnwrap(Set(app.windows.keys).subtracting(before).first)
        await assertEventually { app.session.stores[doc]?.model != nil }
        return doc
    }

    /// A show file of the empty test show at a path of its own, named `name` (a new workspace id).
    private func showFile(_ name: String) throws -> URL {
        let source = try XCTUnwrap(
            Bundle(for: AppControllerTests.self).url(forResource: "TestShows", withExtension: nil)?
                .appendingPathComponent("Second/Second.openlab"))
        var show = try XCTUnwrap(JSONValue.parse(try String(contentsOf: source, encoding: .utf8)))
        show["workspace"]?.set("id", .string(UUID().uuidString.lowercased()))
        show["workspace"]?.set("name", .string(name))
        let dir = real.folder.appendingPathComponent("shows-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent("\(name).openlab")
        try show.text().write(to: url, atomically: true, encoding: .utf8)
        return url
    }

    /// Where a Save As in this test writes `name`.
    private func savePath(_ name: String) -> URL {
        let dir = real.folder.appendingPathComponent("saved", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir.appendingPathComponent("\(name).openlab")
    }

    /// `prepareToQuit`, with a bound of its own. The app bounds each wait of a quit on `quitScheduler`, and
    /// here only a test fires that, so an engine that never answered would hold the whole test job: this
    /// fails by name instead, saying what the quit had sent and whether it was on one of those bounds, then
    /// fires them so that it ends.
    private func quitApp(within timeout: Double = 15, file: StaticString = #filePath, line: UInt = #line) async -> Bool
    {
        let app = app!
        let done = Counter()
        let task = Task {
            let result = await app.prepareToQuit()
            done.count = 1
            return result
        }
        if await eventually(timeout: timeout, { done.count == 1 }) { return await task.value }
        let bounds = await quitScheduler.waitingCount
        let sent = engine.sent.suffix(3).map { String(describing: $0) }.joined(separator: " | ")
        let state = app.session.connectionState
        let ended = await eventually(timeout: timeout) {
            await self.quitScheduler.fire()
            return done.count == 1
        }
        XCTFail(
            "the quit did not finish: \(bounds) scheduler waiter(s), connection \(state), last sent: \(sent); "
                + (ended ? "it ended when its bounds fired" : "still stuck with its bounds fired: an unbounded wait"),
            file: file, line: line)
        return ended ? await task.value : false
    }

    /// A second, clean workspace.
    private func addWorkspace() async throws -> ModelID {
        guard case .success(let doc) = await app.session.newWorkspace() else {
            XCTFail("new")
            return "none"
        }
        await assertEventually { app.windows[doc] != nil && app.session.stores[doc]?.model != nil }
        return doc
    }

    /// The failure among a store's log records: the engine's own lines keep arriving around it, so
    /// it need not be the last.
    private func reportedError(_ store: WorkspaceStore) -> LogEntry? {
        store.logEntries.last { $0.level == .error }
    }

    /// Unsaved changes: an edit through the engine (the panic fade time, which nothing here shows).
    private func makeDirty(_ doc: ModelID) async {
        guard let store = app.session.stores[doc] else { return XCTFail("no store \(doc)") }
        let command = Command.setWorkspaceNumber("panic_duration", 0.25)
        guard case .success = await store.send(command: command) else { return XCTFail("edit") }
        await assertEventually { store.document?.dirty == true }
    }

    private func closeMessages(_ doc: ModelID? = nil) -> [(doc: ModelID?, discard: Bool)] {
        engine.sentOn.compactMap {
            if case .close(_, let d, let discard) = $0.message { return (d, discard) }
            return nil
        }
    }

    /// The app-scope `panic` messages, by the connection they came on (nil: the app's).
    private func panics() -> [ModelID?] {
        engine.sentOn.compactMap {
            if case .panic = $0.message { return $0.doc }
            return nil
        }
    }

    /// The docs every GO went to, whatever the list (a new workspace's list has an id of its own).
    private func gos() -> [ModelID?] {
        engine.sentOn.compactMap {
            if case .transport(_, .go) = $0.message { return $0.doc }
            return nil
        }
    }

    private func transports(_ action: TransportAction) -> [ModelID?] {
        engine.sentOn.compactMap {
            if case .transport(_, let a) = $0.message, a == action { return $0.doc }
            return nil
        }
    }

    /// Lets the engine's device time run on, so what the app asked for takes effect.
    private func advance(_ seconds: Double = 0.05) async throws { try await real.advance(seconds: seconds) }

    private func state(_ cue: ModelID, _ doc: ModelID = "1") -> WireCueState? {
        app.session.stores[doc]?.cueStates[cue]?.state
    }

    // MARK: Windows follow the session

    func testOneWindowPerWorkspaceAndRemovedWhenEngineClosesIt() async throws {
        XCTAssertEqual(Set(app.windows.keys), ["1"])
        XCTAssertFalse(app.launcher.window?.isVisible ?? true)
        let second = try await addWorkspace()
        XCTAssertEqual(app.windows.count, 2)
        XCTAssertTrue(app.windows["1"]?.store === app.session.stores["1"])
        XCTAssertTrue(app.windows[second]?.store === app.session.stores[second])
        XCTAssertTrue(app.windows["1"]?.store !== app.windows[second]?.store)
        XCTAssertEqual(app.windows["1"]?.window?.title, "Demo — Main")

        _ = await app.session.close(doc: second, discardChanges: true)
        await assertEventually { app.windows.count == 1 }
        XCTAssertNil(app.windows[second])
        XCTAssertEqual(app.windows["1"]?.window?.isVisible, true)
    }

    /// What a closed workspace must give up: its window, its controller and the windows it owns.
    private struct Released {
        weak var controller: WorkspaceWindowController?
        weak var window: NSWindow?
        weak var settings: NSWindow?
        weak var patchEditor: NSWindow?
        weak var missingFiles: NSWindow?
        weak var preshow: NSWindow?
        weak var log: NSWindow?
        weak var sheet: NSWindow?
        var held: [String] {
            [
                ("controller", controller as AnyObject?), ("window", window), ("settings", settings),
                ("patch editor", patchEditor), ("Find Missing Files", missingFiles), ("pre-show check", preshow),
                ("log", log), ("sheet", sheet),
            ].filter { $0.1 != nil }.map(\.0)
        }
    }

    /// Opens every window `doc`'s workspace owns (settings, a patch editor, Find Missing Files, the
    /// pre-show check, the log) and, with `sheet`, a sheet on its window, then notes them weakly.
    private func openOwnedWindows(of doc: ModelID, sheet: Bool = false) async throws -> Released {
        let wc = try XCTUnwrap(app.windows[doc])
        await wc.showSettings().value
        let patch = try XCTUnwrap(wc.store.model?.patches.first?.id)
        let editor = try XCTUnwrap(wc.editPatch(patch))
        editor.showWindow(nil)
        wc.missingFiles.showWindow(nil)
        await wc.showWorkspaceStatus().value
        await wc.showStatus(.logs).value
        if sheet { wc.showNotice("a refusal") }
        var released = Released()
        released.controller = wc
        released.window = wc.window
        released.settings = wc.existingSettingsWindow?.window
        released.patchEditor = editor.window
        released.missingFiles = wc.existingMissingFiles?.window
        released.preshow = wc.existingStatusWindow?.window
        released.log = wc.existingLogWindow?.window
        released.sheet = wc.window?.attachedSheet
        XCTAssertEqual(released.held.count, sheet ? 8 : 7, "every window is up")
        return released
    }

    /// Runs `body` to its end in an autorelease pool of its own, so what AppKit autoreleased on the
    /// way (a window handed back from a getter, say) is let go when it returns: an async test's own
    /// pool lasts as long as the test, and would hold every window it touched.
    private func drained(_ body: @escaping @MainActor () async throws -> Void) {
        autoreleasepool {
            let done = expectation(description: "steps done")
            Task { @MainActor in
                do { try await body() } catch { XCTFail("\(error)") }
                done.fulfill()
            }
            wait(for: [done], timeout: 120)
        }
    }

    /// Turns the main run loop, each turn in a pool of its own, until `released` holds nothing
    /// (at most `turns` turns of up to 10 ms); what is still held.
    private func stillHeld(_ released: Released, turns: Int = 500) -> [String] {
        for _ in 0..<turns where !released.held.isEmpty {
            autoreleasepool { _ = RunLoop.current.run(mode: .default, before: Date(timeIntervalSinceNow: 0.01)) }
        }
        return released.held
    }

    /// A workspace closed the way the operator closes it (the window's close button) gives up its
    /// window, its controller and every window it owns (settings, a patch editor, Find Missing Files,
    /// the pre-show check, the log; a sheet the third time, closed by File > Close),
    /// again and again:
    /// each one kept would hold its window-server surface for the rest of the session (#716). The
    /// app's window count comes back to where it was.
    func testAClosedWorkspaceReleasesItsWindowAndTheWindowsItOwns() throws {
        let windowsBefore = Set(NSApp.windows.map(ObjectIdentifier.init))
        for round in 0..<3 {
            var released = Released()
            drained { [self] in
                let doc = try await addWorkspace()
                released = try await openOwnedWindows(of: doc, sheet: round == 2)
                if round == 2 {
                    // A window with a sheet up takes no close button; the app closes it (File > Close).
                    await app.closeWorkspace(doc)
                } else {
                    app.windows[doc]?.window?.performClose(nil)
                }
                await assertEventually { self.app.windows[doc] == nil }
            }
            XCTAssertEqual(stillHeld(released), [], "round \(round)")
        }
        let added = autoreleasepool {
            NSApp.windows.filter { !windowsBefore.contains(ObjectIdentifier($0)) && isAppWindow($0) }
                .map { "\(type(of: $0))" }
        }
        XCTAssertEqual(added, [], "the app's windows are back to where they started")
    }

    /// Closing a workspace whose cue is playing (the operator confirms), with an edit from its window
    /// and its status window open: the engine closes the doc, which stops its cues, and the window goes
    /// with everything it owns once the answer comes, which finds nothing to call back into.
    /// The engine and the app go on.
    func testAWorkspaceClosedWhileACuePlaysWithRequestsPendingIsReleased() throws {
        var released = Released()
        drained { [self] in
            let doc = try await real.open("Demo")
            await assertEventually { self.app.windows[doc]?.store.model != nil }
            let store = try XCTUnwrap(app.session.stores[doc])
            guard case .success = await store.go(list: list) else { return XCTFail("go") }
            try await advance()
            await assertEventually { store.cueStates[self.intro]?.state == .running }
            released = try await openOwnedWindows(of: doc)
            engine.holdResults = true
            let wc = try XCTUnwrap(app.windows[doc])
            wc.masthead.onCommitNotes?(fade, "pending")
            // Its failure comes once the window has closed: no sheet may hold the window then.
            Task { await wc.sidebar.rename(list: list, to: "Late") }
            _ = wc.showWorkspaceStatus()
            // The edits wait on their answers. Others may be held beside them: a read the owned windows started
            // before the hold (the patch editor's mappings, sent once its device list came back) can be
            // answered after it on a slow machine.
            await assertEventually {
                self.engine.heldResults { if case .command = $0 { return true } else { return false } } == 2
            }
            engine.holdResults = false
            alerts.saveChoices = [.dontSave]
            wc.window?.performClose(nil)
            await assertEventually { self.app.windows[doc] == nil }
            XCTAssertEqual(alerts.log.first, "closePlaying")
            XCTAssertEqual(closeMessages().map(\.doc), [doc])
            engine.releaseResults()
        }
        XCTAssertEqual(stillHeld(released), [])
        XCTAssertEqual(StandBack.shared.questions, 0)
        drained { [self] in
            try await advance()
            XCTAssertEqual(app.windows["1"]?.window?.isVisible, true, "the other workspace goes on")
            XCTAssertEqual(app.session.stores["1"]?.cueStates[intro]?.state, .running)
        }
    }

    func testNewAndOpenAddWindowsWhileTheFirstKeepsRunning() async throws {
        openURL = try showFile("Macbeth")
        await app.newWorkspace()
        await app.openWorkspace()
        await assertEventually { app.windows.count == 3 && app.session.stores.values.allSatisfy { $0.model != nil } }
        XCTAssertEqual(closeMessages().count, 0)
        XCTAssertEqual(app.windows["1"]?.window?.isVisible, true)
        XCTAssertEqual(recents, [openURL])
        XCTAssertTrue(alerts.log.isEmpty)
    }

    func testRecentIsNotNotedWhenOpenFailsAndAlreadyOpenFrontsTheWindow() async throws {
        let url = try showFile("A")
        await app.openWorkspace(url: url)
        await assertEventually { app.windows.count == 2 }
        recents = []
        app.windows["1"]?.window?.makeKeyAndOrderFront(nil)
        await app.openWorkspace(url: url)
        XCTAssertTrue(recents.isEmpty)
        XCTAssertEqual(app.windows.count, 2)
        XCTAssertTrue(alerts.errors.isEmpty)
    }

    /// Checklist: the app menu's About item opens the one About window, with a workspace open or
    /// not, and choosing it again brings that window back, never a second.
    func testTheAppMenuAboutItemOpensTheOneAboutWindow() throws {
        let delegate = AppDelegate()
        delegate.appController = app
        let item = try XCTUnwrap(MainMenu.make().bar.items.first?.submenu?.items.first)
        XCTAssertEqual(item.title, loc("menu.app.about"))
        XCTAssertEqual(item.action, #selector(AppDelegate.showAbout(_:)))
        delegate.showAbout(item)
        let about = app.aboutWindow
        addTeardownBlock { @MainActor in about.window?.close() }
        XCTAssertTrue(about.window?.isVisible == true)
        about.window?.orderBack(nil)
        delegate.showAbout(item)
        XCTAssertTrue(app.aboutWindow === about)
        XCTAssertEqual(NSApp.windows.filter { $0.identifier?.rawValue == AX.aboutWindow }.count, 1)
    }

    /// The app has no document Revert: a workspace is never thrown back to its saved file from a menu.
    /// The one revert item is the Fade cue's own action in Tools, which QLab also has (manual p. 152).
    func testNoRevertInTheMenus() {
        let reverts = MainMenu.make().bar.items.flatMap { top in
            (top.submenu?.items ?? []).filter { $0.title.localizedCaseInsensitiveContains("revert") }
                .map { (top.submenu?.title ?? "", $0) }
        }
        XCTAssertEqual(reverts.map(\.0), [loc("menu.tools")])
        XCTAssertEqual(reverts.map(\.1.title), [loc("menu.tools.revertFade")])
        XCTAssertEqual(reverts.first?.1.action, #selector(AppDelegate.revertFade(_:)))
        XCTAssertEqual(
            MainMenu.make().bar.items[1].submenu?.items.map(
                \.keyEquivalent), ["n", "N", "", "o", "", "K", "", "", "w", "w", "s", "S", "", "", "", "", ""])
    }

    // MARK: Front-window routing

    func testGoAndPauseAllAddressTheKeyWindowsWorkspace() async throws {
        let second = try await addWorkspace()
        keyDoc = second
        await app.perform(.go).value
        await app.perform(.pauseAll).value
        XCTAssertEqual(gos(), [second])
        XCTAssertEqual(transports(.pauseAll), [second])

        keyDoc = "1"
        await app.perform(.go).value
        XCTAssertEqual(gos(), [second, "1"])

        keyDoc = nil  // no workspace window is key: nothing is sent
        await app.perform(.go).value
        XCTAssertEqual(gos().count, 2)
    }

    func testWindowButtonsAddressTheirOwnStoreNotTheKeyWindow() async throws {
        let second = try await addWorkspace()
        keyDoc = "1"
        app.windows[second]?.masthead.goButton.performClick(nil)
        await assertEventually { !gos().isEmpty }
        XCTAssertEqual(gos(), [second])
        // The window's own Pause All (its button is greyed while nothing plays there).
        let pause = try XCTUnwrap(app.windows[second]?.onPauseAll)
        pause()
        await assertEventually { !transports(.pauseAll).isEmpty }
        XCTAssertEqual(transports(.pauseAll), [second])
    }

    /// QLab's S key: each press is one batch of `panic_cue` for the selection, in Show Mode too;
    /// a second press is sent the same way (the engine hard-stops cues still fading from the
    /// first), and only the selected cues are named.
    func testPanicSelectedSendsAPanicCueForEachSelectedCueOnEveryPress() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        XCTAssertEqual(app.frontKeys.chord(for: .panicSelected), KeyChord("s"))
        let roots = wc.cueList.roots.map(\.id)
        XCTAssertEqual(roots.count, 3)
        wc.setShowMode(true)
        await assertEventually { wc.isShowMode }
        XCTAssertTrue(app.canPerform(.panicSelected))
        wc.cueList.select([roots[0]])
        await app.perform(.panicSelected).value
        await app.perform(.panicSelected).value
        XCTAssertEqual(transports(.panicCue(cue: roots[0])), ["1", "1"])
        XCTAssertTrue(transports(.panicCue(cue: roots[1])).isEmpty, "an unselected cue is left alone")
        // A held key fires once.
        await app.perform(.panicSelected, isRepeat: true).value
        XCTAssertEqual(transports(.panicCue(cue: roots[0])).count, 2)
        // Several selected cues: one batch, so they fade from the same sample.
        wc.cueList.select(roots)
        let order = wc.cueList.selectedIDs()
        await app.perform(.panicSelected).value
        XCTAssertEqual(transports(.batch(actions: order.map { .panicCue(cue: $0) })), ["1"])
    }

    /// A group's panic fades its whole subtree; a selected descendant's own panic_cue would be a
    /// second press (hard cut), so only the topmost selected cue of each subtree is panicked.
    func testPanicSelectedSkipsSelectedDescendantsOfASelectedGroup() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let list = try XCTUnwrap(wc.cueList.listID)
        // Cues as a show file holds them (every field), so the engine takes them as they are.
        func cue(_ id: String, _ kind: JSONValue) -> JSONValue {
            var c = TestSnapshots.cueJSON(id: id, number: nil, name: id, kind: kind)
            c.set("triggers", .object(["hotkey": .null, "osc": .null]))
            c.set("second_trigger", .string("nothing"))
            c.set("second_trigger_on_release", .bool(false))
            return c
        }
        func audio(_ id: String) -> JSONValue { cue(id, TestSnapshots.audioKind("media/a.wav")) }
        func group(_ id: String, _ kids: [JSONValue]) -> JSONValue { cue(id, TestSnapshots.groupKind(kids)) }
        let (gOuter, gInner, child, grandchild) = (
            "00000000-0000-0000-0000-0000000000f1", "00000000-0000-0000-0000-0000000000f2",
            "00000000-0000-0000-0000-0000000000f3", "00000000-0000-0000-0000-0000000000f4"
        )
        let outer = group(gOuter, [audio(child), group(gInner, [audio(grandchild)])])
        let added = await store.send(command: .addCue(outer, list: list, parent: nil, index: 0))
        guard case .success = added else { return XCTFail("add_cue: \(added)") }
        await assertEventually { wc.cueList.node(ModelID(grandchild)) != nil }
        wc.cueList.reveal(ModelID(grandchild))  // expands the groups so every row can be selected
        let sibling = try XCTUnwrap(wc.cueList.roots.map(\.id).first { $0 != ModelID(gOuter) })

        // Group + child: only the group.
        wc.cueList.select([ModelID(gOuter), ModelID(child)])
        await app.perform(.panicSelected).value
        XCTAssertEqual(transports(.panicCue(cue: ModelID(gOuter))), ["1"])
        XCTAssertTrue(transports(.panicCue(cue: ModelID(child))).isEmpty)
        // Group + grandchild, and a top-level sibling: one panic each for group and sibling.
        wc.cueList.select([ModelID(gOuter), ModelID(grandchild), sibling])
        await app.perform(.panicSelected).value
        XCTAssertEqual(
            transports(.panicCue(cue: ModelID(gOuter))).count, 1, "the second press went out inside the batch")
        XCTAssertTrue(transports(.panicCue(cue: ModelID(grandchild))).isEmpty)
        XCTAssertEqual(transports(.batch(actions: [.panicCue(cue: ModelID(gOuter)), .panicCue(cue: sibling)])), ["1"])
        // A child alone, with no selected ancestor, is still panicked.
        wc.cueList.select([ModelID(child)])
        await app.perform(.panicSelected).value
        XCTAssertEqual(transports(.panicCue(cue: ModelID(child))), ["1"])
    }

    /// The sidebar Reset all button and the Transport menu item send `reset_all` to their own
    /// workspace, with no confirmation, in Show Mode as in Edit Mode (QLab's sidebar is the same
    /// in both).
    func testResetAllButtonAndMenuItemResetTheirOwnWorkspaceInShowMode() async throws {
        let second = try await addWorkspace()
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows[second])
        wc.setShowMode(true)
        await assertEventually { wc.isShowMode }
        let reset = try XCTUnwrap(wc.sidebar.transportButtons[AX.transportReset])
        XCTAssertTrue(reset.isEnabled)
        reset.performClick(nil)
        await assertEventually { !transports(.resetAll).isEmpty }
        XCTAssertEqual(transports(.resetAll), [second])
        XCTAssertTrue(app.canPerform(.resetAll))
        XCTAssertNil(app.frontKeys.chord(for: .resetAll), "QLab has no Reset All key")
        await app.perform(.resetAll).value
        XCTAssertEqual(transports(.resetAll), [second, "1"])
    }

    func testPanicButtonIsAppScope() async throws {
        let second = try await addWorkspace()
        keyDoc = second
        let store = try XCTUnwrap(app.session.stores["1"])
        XCTAssertEqual(store.cueStates[intro]?.state, .running)
        app.windows[second]?.sidebar.transportButtons[AX.transportPanic]?.performClick(nil)
        await assertEventually { panics().count == 1 }
        XCTAssertEqual(panics(), [nil], "on the app's own connection")
        XCTAssertTrue(transports(.panic).isEmpty)
        // The clock moves on another connection: not before the engine has the panic.
        await assertEventually("the panic is answered") { !app.session.appClient.awaitsPress }
        try await real.advance(seconds: 1)
        await assertEventually("the other workspace stops too") {
            store.cueStates[self.intro]?.state ?? .idle == .idle
        }
    }

    private func escEvent(flags: NSEvent.ModifierFlags = [], keyCode: UInt16 = 53) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
                characters: "\u{1b}", charactersIgnoringModifiers: "\u{1b}", isARepeat: false, keyCode: keyCode))
    }

    func testEscPanicsOnceWithLauncherKeyAndWithATextFieldEditing() async throws {
        app.showLauncher()
        let event = try escEvent()
        XCTAssertTrue(app.handleKeyDown(event) === event)  // passed on: editors and alerts still see it
        await assertEventually { panics().count == 1 }
        await settle()
        XCTAssertEqual(panics().count, 1)

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 50), styleMask: [.titled], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        let field = NSTextField(string: "x")
        window.contentView = field
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.makeFirstResponder(field))
        XCTAssertNotNil(field.currentEditor())
        _ = app.handleKeyDown(try escEvent())
        await assertEventually { panics().count == 2 }
        window.close()
        XCTAssertEqual(panics().count, 2)
        XCTAssertTrue(transports(.panic).isEmpty, "the app-scope panic message, not transport: panic")
    }

    /// Esc while the key map's Capture field waits for a key cancels the wait and is still the panic: one
    /// panic goes out and the action's key is unchanged.
    func testEscDuringAKeyCaptureCancelsItAndStillPanics() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = wc.settingsWindow
        await sc.present().value
        sc.tabs.selectTabViewItem(withIdentifier: "keys")
        let field = try XCTUnwrap(sc.keyFields[.editNotes])
        app.isRecordingKey = { sc.window?.firstResponder is HotkeyRecorder }
        sc.keyCaptureButtons[.editNotes]?.performClick(nil)
        XCTAssertTrue(sc.window?.firstResponder === field, "waiting for a key")
        let esc = try escEvent()
        XCTAssertTrue(app.handleKeyDown(esc) === esc, "passed on to the field")
        field.keyDown(with: esc)  // the window gives it to the field
        await assertEventually("the Esc panicked") { panics().count == 1 }
        XCTAssertTrue(sc.window?.firstResponder !== field, "the capture is cancelled")
        XCTAssertEqual(wc.store.model?.hotkey(.editNotes)?["key"]?.stringValue, "o", "the key is unchanged")
    }

    /// A key captured for an action is that action's key at once: pressing it does what the action does.
    func testACapturedKeyFiresItsAction() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = wc.settingsWindow
        app.isRecordingKey = { sc.window?.firstResponder is HotkeyRecorder }
        sc.keyCaptureButtons[.pauseAll]?.performClick(nil)
        try XCTUnwrap(sc.keyFields[.pauseAll]).keyDown(with: try keyEvent("j"))
        await assertEventually("the engine holds J") {
            wc.store.model?.hotkey(.pauseAll)?["key"]?.stringValue == "j"
        }
        await assertEventually("the app reads J") { self.app.frontKeys.chord(for: .pauseAll) == KeyChord("j") }
        XCTAssertNil(app.handleKeyDown(try keyEvent("j")), "taken")
        await assertEventually { !transports(.pauseAll).isEmpty }
    }

    /// The Select Cue prompt has no Cancel button: Command-W (and its close control) closes it without a
    /// panic, where Esc is the panic key. The key goes through the key monitor, then the window's key
    /// equivalents, as the app dispatches it.
    func testCommandWClosesTheCuePromptWithNoPanic() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        wc.promptCue(movePlayhead: false)
        await assertEventually("the prompt is up") { window.attachedSheet != nil }
        let sheet = try XCTUnwrap(window.attachedSheet)
        let event = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [.command], timestamp: 0,
                windowNumber: sheet.windowNumber, context: nil, characters: "w", charactersIgnoringModifiers: "w",
                isARepeat: false, keyCode: 13))
        let passed = app.handleKeyDown(event)
        XCTAssertTrue(passed === event, "the monitor lets Command-W on to the window")
        XCTAssertTrue(sheet.performKeyEquivalent(with: event))
        await assertEventually("the prompt is closed") { window.attachedSheet == nil }
        await settle()
        XCTAssertTrue(panics().isEmpty, "closing the prompt panicked nothing")
        XCTAssertNil(wc.cuePrompt)
    }

    func testOnlyPlainEscPanics() async throws {
        _ = app.handleKeyDown(try escEvent(flags: .command))
        _ = app.handleKeyDown(try escEvent(keyCode: 0))
        await settle()
        XCTAssertTrue(panics().isEmpty)
    }

    // MARK: Transport commands

    func testEveryCommandSendsItsMessageToTheKeyWindowsWorkspace() async throws {
        let second = try await addWorkspace()
        keyDoc = second
        let list = try XCTUnwrap(app.session.stores[second]?.model?.cueLists.first?.id)
        for (command, action) in [
            (TransportCommand.go, TransportAction.go(list: list)), (.pauseAll, .pauseAll), (.resumeAll, .resumeAll),
        ] {
            await app.perform(command).value
            XCTAssertEqual(transports(action), [second], "\(command)")
        }
        keyDoc = "1"
        await app.perform(.pauseAll).value
        XCTAssertEqual(transports(.pauseAll), [second, "1"])
    }

    func testResumeAllButtonAddressesItsOwnStore() async throws {
        let second = try await addWorkspace()
        keyDoc = "1"
        app.windows[second]?.onResumeAll?()
        await assertEventually { !transports(.resumeAll).isEmpty }
        XCTAssertEqual(transports(.resumeAll), [second])
    }

    func testPanicCommandIsAppScopeAndNeedsNoWorkspaceWindow() async throws {
        keyDoc = nil
        XCTAssertTrue(app.canPerform(.panic))
        XCTAssertFalse(app.canPerform(.go))
        await app.perform(.panic).value
        XCTAssertEqual(panics().count, 1)
    }

    func testStopAllSendsStopAllToTheKeyWindowsWorkspaceOnly() async throws {
        let second = try await addWorkspace()
        keyDoc = second
        XCTAssertTrue(app.canPerform(.stopAll))
        await app.perform(.stopAll).value
        XCTAssertEqual(transports(.stopAll), [second])
        XCTAssertTrue(transports(.hardStop(cue: "00000000-0000-0000-0000-00000000000a")).isEmpty, "no per-cue loop")
    }

    /// A show saved before Stop All, Start Selected, Stop Selected and Reset Selected left the key map
    /// still holds their keys: pressing one in the cue list sends nothing and the app raises no beep.
    func testAKeyAPreChangeShowBoundToARemovedActionDoesNothing() async throws {
        let doc = try await openShow(
            withHotkeys:
                #"{"stop_all":\#(Self.hotkey("j")),"start_selected":\#(Self.hotkey("k")),"stop_selected":\#(Self.hotkey("m")),"reset_selected":\#(Self.hotkey("u"))}"#
        )
        keyDoc = doc
        let wc = try XCTUnwrap(app.windows[doc])
        let running = try XCTUnwrap(wc.cueList.roots.first?.id)
        wc.cueList.select([running])
        let beeps = beeps()
        let before = engine.sent.count
        for key in ["j", "k", "m", "u"] {
            let event = try keyEvent(key)
            XCTAssertTrue(app.handleKeyDown(event) === event, "\(key): bound to nothing, so it goes on")
        }
        let sent = engine.sent[before...].compactMap { m -> TransportAction? in
            if case .transport(_, let a) = m { return a } else { return nil }
        }
        XCTAssertEqual(sent, [], "nothing starts, stops or resets")
        XCTAssertEqual(beeps.count, 0)
        // The removed keys are not in the model the engine now holds.
        let map = try XCTUnwrap(app.session.stores[doc]?.model?.settings["hotkeys"])
        for removed in ["stop_all", "start_selected", "stop_selected", "reset_selected"] {
            XCTAssertNil(map[removed], removed)
        }
    }

    /// Flow: the cue list focused, `>` opens every group and `<` closes every group, the selection and the
    /// playhead where they were; Show Mode keeps both keys; a field being typed in takes the character.
    func testFlowGreaterAndLessThanKeysOpenAndCloseEveryGroup() async throws {
        let doc = try await openShow(withHotkeys: "{}")
        keyDoc = doc
        let wc = try XCTUnwrap(app.windows[doc])
        let window = try XCTUnwrap(wc.window)
        app.keyWindow = { window }
        let list = wc.cueList
        let group = try XCTUnwrap(list.roots.first { $0.isGroup })
        let child = try XCTUnwrap(group.children.first)
        XCTAssertTrue(window.makeFirstResponder(list.outlineView))
        func open() -> Bool { list.outlineView.isItemExpanded(group) }
        list.outlineView.collapseItem(group)
        list.select([group.id])
        let head = wc.store.engineHeads[list.listID ?? ""]
        for mode in [false, true] {
            wc.setShowMode(mode)
            let greater = try keyEvent(">", .shift)
            XCTAssertNil(app.handleKeyDown(greater), "> is taken")
            XCTAssertTrue(open(), "> opens the group (Show Mode \(mode))")
            XCTAssertGreaterThanOrEqual(list.outlineView.row(forItem: child), 0, "its children's rows appear")
            XCTAssertNil(app.handleKeyDown(try keyEvent("<", .shift)))
            XCTAssertFalse(open(), "< closes it")
            XCTAssertLessThan(list.outlineView.row(forItem: child), 0)
        }
        XCTAssertEqual(list.selectedIDs(), [group.id], "the selection is where it was")
        XCTAssertEqual(wc.store.engineHeads[list.listID ?? ""], head, "the playhead is where it was")
        // Typing in a field: the character is the field's.
        wc.setShowMode(false)
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.notesView))
        let typed = try keyEvent(">", .shift)
        XCTAssertTrue(app.handleKeyDown(typed) === typed)
        XCTAssertFalse(open())
        // The list's own name and number cells, with the group closed then open: the keys type.
        for column in ["name", "number"] {
            for opened in [false, true] {
                if opened { list.outlineView.expandItem(group) } else { list.outlineView.collapseItem(group) }
                XCTAssertTrue(window.makeFirstResponder(list.outlineView))
                XCTAssertTrue(list.beginCellEdit(group.id, column: column), column)
                let editor = try XCTUnwrap(window.firstResponder as? NSTextView, "the \(column) cell's field editor")
                let original = editor.string
                editor.string = ""
                for char in [">", "<"] {
                    let event = try keyEvent(char, .shift)
                    XCTAssertTrue(app.handleKeyDown(event) === event, "\(char) is left for the \(column) cell")
                    editor.keyDown(with: event)
                }
                XCTAssertEqual(editor.string, "><", "the \(column) cell took both characters")
                XCTAssertEqual(open(), opened, "no group opened or closed while \(column) was typed")
                XCTAssertGreaterThanOrEqual(list.outlineView.row(forItem: group), 0)
                editor.string = original
                window.makeFirstResponder(list.outlineView)  // ends the edit with nothing changed
            }
        }
    }

    /// Flow: the Tools menu's three group and file items follow the selection: Shuffle for one Playlist group
    /// only, Open Target File for one Audio or Video cue (shown but off with its file missing, nothing
    /// opens), Highlight Related Cues for any; in Show Mode all three are off.
    func testFlowToolsGroupItemsShowAndEnableBySelectionAndShowMode() async throws {
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        let wc = try XCTUnwrap(app.windows["1"])
        let list = wc.cueList
        let highlight = try menuItem(#selector(AppDelegate.toggleHighlightRelatedCues(_:)))
        let shuffle = try menuItem(#selector(AppDelegate.shuffleGroupOrder(_:)))
        let open = try menuItem(#selector(AppDelegate.openTargetFileExternally(_:)))
        var opened: [URL] = []
        list.opener = { opened.append($0) }
        func problems(_ cue: ModelID, _ list: String) throws {
            let store = wc.store
            _ = store.receive(
                try ServerMessage.decode(
                    #"{"type":"runtime","seq":\#(store.runtimeSeq + 1),"changes":[{"type":"problems","cue":"\#(cue)","problems":\#(list)}]}"#
                ))
        }
        func state() -> String {
            [highlight, shuffle, open].map { item -> String in
                let on = delegate.validateMenuItem(item)
                return (item.isHidden ? "hidden" : on ? "on" : "off")
            }.joined(separator: " ")
        }
        // A Fade: no file, no group.
        list.select([fade])
        XCTAssertEqual(state(), "on hidden hidden")
        // An Audio cue whose file is there, then missing, then there again.
        list.select([intro])
        try problems(intro, "[]")
        XCTAssertEqual(state(), "on hidden on")
        delegate.openTargetFileExternally(open)
        XCTAssertEqual(opened.count, 1, "the file goes to the system's opener")
        try problems(intro, #"[{"type":"media_missing","media":"media/a.wav"}]"#)
        XCTAssertEqual(state(), "on hidden off", "shown, off: its file is missing")
        delegate.openTargetFileExternally(open)
        XCTAssertEqual(opened.count, 1, "nothing opens for a missing file")
        try problems(intro, "[]")
        list.select([intro, fade])
        XCTAssertEqual(state(), "on hidden hidden", "one cue at a time")
        // A group: Shuffle only once it is a Playlist.
        let group = try XCTUnwrap(list.roots.first { $0.isGroup }).id
        list.select([group])
        XCTAssertEqual(state(), "on hidden hidden", "a Timeline group has no shuffle")
        wc.inspector.setSelection([group])
        let playlist = try XCTUnwrap(
            wc.inspector.groupModeRadios[
                try XCTUnwrap(InspectorViewController.groupModes.firstIndex(of: "playlist"))] as NSButton?)
        playlist.performClick(nil)
        await assertEventually("the group is a Playlist") {
            wc.store.model?.cue(group)?.raw["kind"]?["mode"]?["type"]?.stringValue == "playlist"
        }
        XCTAssertEqual(state(), "on on hidden")
        // Show Mode: the three are off; a Playlist's and an Audio cue's items stay where they are shown.
        wc.setShowMode(true)
        XCTAssertEqual(state(), "off off hidden")
        list.select([intro])
        XCTAssertEqual(state(), "off hidden off")
        wc.setShowMode(false)
        XCTAssertEqual(state(), "on hidden on", "Edit Mode again: on")
    }

    /// Flow: Find's matches are drawn yellow while its bar is up, apart from the grey of related cues, and the
    /// yellow goes when the bar closes.
    func testFlowFindMatchesAreYellowWhileTheBarIsUpAndRelatedGreyStaysApart() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let list = wc.cueList
        func view(_ id: ModelID) throws -> CueRowView {
            let row = list.outlineView.row(forItem: try XCTUnwrap(list.node(id)))
            return try XCTUnwrap(list.outlineView.rowView(atRow: row, makeIfNecessary: true) as? CueRowView)
        }
        list.toggleHighlightRelated()
        addTeardownBlock { if list.highlightRelated { list.toggleHighlightRelated() } }
        list.select([fade])
        wc.openFind()
        wc.setFindQuery("Intro")
        XCTAssertTrue(wc.find.matches.contains(intro))
        XCTAssertTrue(try view(intro).isFound, "the match is yellow")
        XCTAssertTrue(try view(intro).isRelated, "and still the Fade's target")
        wc.closeFind()
        XCTAssertFalse(try view(intro).isFound, "Done clears the yellow")
        XCTAssertTrue(try view(intro).isRelated, "the grey stays")
    }

    func testEscStaysPanicNotStopAll() async throws {
        keyDoc = "1"
        _ = app.handleKeyDown(try escEvent())
        await assertEventually { panics().count == 1 }
        XCTAssertTrue(transports(.stopAll).isEmpty)
    }

    func testFailedTransportBeepsAndLogsInsteadOfBeingDropped() async throws {
        keyDoc = "1"
        var beeps = 0
        app.beep = { beeps += 1 }
        let store = try XCTUnwrap(app.session.stores["1"])
        engine.dropConnections()
        await app.perform(.pauseAll).value
        XCTAssertEqual(beeps, 1)
        let errors = store.logEntries.filter { $0.level == .error }.map(\.message)
        XCTAssertEqual(errors.count, 1, "\(errors)")
        XCTAssertTrue(errors.first?.hasPrefix("That command did not reach the engine.") == true, "\(errors)")
    }

    func testSuccessfulTransportDoesNotBeep() async throws {
        keyDoc = "1"
        var beeps = 0
        app.beep = { beeps += 1 }
        await app.perform(.pauseAll).value
        XCTAssertEqual(beeps, 0)
    }

    func testPlayheadSendsTheFinalSelectionEvenBeforeTheEchoArrives() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let a: ModelID = "00000000-0000-0000-0000-00000000000a"
        let b: ModelID = "00000000-0000-0000-0000-00000000000b"  // the playhead already
        let list: ModelID = "00000000-0000-0000-0000-000000000001"
        func click(_ id: ModelID) {
            let row = wc.cueList.outlineView.row(forItem: wc.cueList.node(id))
            wc.cueList.outlineView.selectRowIndexes([row], byExtendingSelection: false)
        }
        click(a)
        click(b)  // back on the cue the (not yet moved) playhead is on
        await assertEventually { !transports(.setPlayhead(list: list, cue: b)).isEmpty }
        XCTAssertEqual(transports(.setPlayhead(list: list, cue: a)).count, 1)
        XCTAssertEqual(transports(.setPlayhead(list: list, cue: b)).count, 1)
    }

    func testSelectingSeveralCuesMovesThePlayheadToTheMostRecentlySelected() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let a: ModelID = "00000000-0000-0000-0000-00000000000a"
        let b: ModelID = "00000000-0000-0000-0000-00000000000b"
        let list: ModelID = "00000000-0000-0000-0000-000000000001"
        let outline = wc.cueList.outlineView
        let rowOfB = outline.row(forItem: wc.cueList.node(b))
        let rowOfA = outline.row(forItem: wc.cueList.node(a))
        XCTAssertLessThan(rowOfA, rowOfB, "the test needs A above B")
        // B first, then A added by Shift/Cmd-click: A is the latest, though B is not first in row
        // order (and is where the playhead already is).
        outline.selectRowIndexes([rowOfB], byExtendingSelection: false)
        outline.selectRowIndexes([rowOfA], byExtendingSelection: true)
        await assertEventually { !transports(.setPlayhead(list: list, cue: a)).isEmpty }
        // Then B added again to a selection that holds A: the playhead goes back to B.
        outline.selectRowIndexes([rowOfA], byExtendingSelection: false)
        outline.selectRowIndexes([rowOfB], byExtendingSelection: true)
        await assertEventually { transports(.setPlayhead(list: list, cue: b)).count >= 1 }
    }

    func testPlayheadTargetIsTheLastAddedCue() {
        let a: ModelID = "a"
        let b: ModelID = "b"
        let c: ModelID = "c"
        XCTAssertEqual(
            CueListViewController.playheadTarget(selected: [a, b], previous: [b], latest: b), a, "one added")
        XCTAssertEqual(
            CueListViewController.playheadTarget(selected: [a, b, c], previous: [a], latest: c), c,
            "range ends at the click")
        XCTAssertEqual(
            CueListViewController.playheadTarget(selected: [a, b, c], previous: [a], latest: b), b, "range from below")
        XCTAssertEqual(
            CueListViewController.playheadTarget(selected: [b], previous: [a, b], latest: b), b,
            "click on one of several")
        XCTAssertEqual(CueListViewController.playheadTarget(selected: [a, b], previous: [], latest: nil), b)
        XCTAssertNil(CueListViewController.playheadTarget(selected: [], previous: [a], latest: nil))
    }

    func testKeyCacheIsEvictedWhenAWorkspaceCloses() async throws {
        let second = try await addWorkspace()
        let before = app.keyCacheCount
        XCTAssertGreaterThanOrEqual(before, 2)
        _ = await app.session.close(doc: second, discardChanges: true)
        await assertEventually { app.windows[second] == nil }
        XCTAssertEqual(app.keyCacheCount, before - 1)
    }

    func testHotkeyWarningsAreLoggedWhenTheSettingsArriveNotAtTheFirstKeyPress() async throws {
        // The engine refuses a repeated key as a command; a show file can hold one (a hand edit).
        let hk = Self.hotkey("x")
        let doc = try await openShow(withHotkeys: #"{"go":\#(hk),"pause_all":\#(hk)}"#)
        let store = try XCTUnwrap(app.session.stores[doc])
        await assertEventually { store.logEntries.contains { $0.level == .warn } }
        XCTAssertEqual(store.logEntries.filter { $0.level == .warn }.count, 1)
    }

    /// The cue row menu's command goes to the window that was clicked (`perform(on:)`), whichever
    /// window is in front.
    func testCommandOnATargetWindowUsesThatWindowsSelection() async throws {
        let second = try await addWorkspace()
        let clicked = try XCTUnwrap(app.windows["1"])
        let running: ModelID = "00000000-0000-0000-0000-00000000000a"
        clicked.cueList.select([running])
        keyDoc = second  // the other window is in front, with nothing selected
        await app.perform(.loadSelected).value
        XCTAssertEqual(transports(.load(cue: running, at: 0)), [], "the front window has no selection")
        await app.perform(.loadSelected, on: clicked).value
        XCTAssertEqual(transports(.load(cue: running, at: 0)), ["1"])
    }

    func testSelectedCueCommandsUseTheSelection() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let running: ModelID = "00000000-0000-0000-0000-00000000000a"
        wc.cueList.select([running])
        XCTAssertEqual(wc.cueList.selectedIDs(), [running])
        await app.perform(.pauseResumeSelected).value  // running -> pause
        await app.perform(.startSelected).value
        await app.perform(.stopSelected).value
        await app.perform(.resetSelected).value
        await app.perform(.loadSelected).value
        XCTAssertEqual(transports(.pause(cue: running)), ["1"])
        XCTAssertEqual(transports(.start(cue: running)), ["1"])
        XCTAssertEqual(transports(.hardStop(cue: running)), ["1"])
        XCTAssertEqual(transports(.reset(cue: running)), ["1"])
        XCTAssertEqual(transports(.load(cue: running, at: 0)), ["1"])
        wc.cueList.select([])  // nothing selected: nothing sent
        await app.perform(.startSelected).value
        XCTAssertEqual(transports(.start(cue: running)).count, 1)
    }

    /// Start, Stop and Reset Selected on N cues send one `batch` transport with every cue
    /// in selection order (the engine starts them on one sample, NFR-21), not N transports.
    func testSelectedCuesGoAsOneBatchInSelectionOrder() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        wc.cueList.select(wc.cueList.roots.map(\.id))
        let selected = wc.cueList.selectedIDs()
        XCTAssertGreaterThanOrEqual(selected.count, 2)
        var beeps = 0
        app.beep = { beeps += 1 }
        let before = engine.sent.count
        await app.perform(.startSelected).value
        await app.perform(.stopSelected).value
        await app.perform(.resetSelected).value
        let sent = engine.sent[before...].compactMap { m -> TransportAction? in
            if case .transport(_, let a) = m { return a } else { return nil }
        }
        XCTAssertEqual(
            sent,
            [
                .batch(actions: selected.map { .start(cue: $0) }),
                .batch(actions: selected.map { .hardStop(cue: $0) }),
                .batch(actions: selected.map { .reset(cue: $0) }),
            ])
        XCTAssertEqual(transports(.batch(actions: selected.map { .start(cue: $0) })), ["1"])
        XCTAssertEqual(beeps, 0)
    }

    /// Pause/Resume Selected on a running and a paused cue is one batch too: each cue's own toggle.
    func testPauseResumeSelectedGoesAsOneBatchOfEachCuesToggle() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        // Intro plays; Door slam is started and paused.
        let (a, b) = (intro, TestSnapshots.door)
        _ = await store.transport(.start(cue: b))
        try await advance()
        _ = await store.transport(.pause(cue: b))
        try await advance()
        await assertEventually { store.cueStates[b]?.state == .paused && store.cueStates[a]?.state == .running }
        wc.cueList.reveal(b)
        wc.cueList.select([b, a])
        let order = wc.cueList.selectedIDs()
        await app.perform(.pauseResumeSelected).value
        let toggles = order.map { $0 == a ? TransportAction.pause(cue: a) : .resume(cue: b) }
        XCTAssertEqual(transports(.batch(actions: toggles)), ["1"])
        try await advance()
        await assertEventually("each cue toggled") {
            store.cueStates[a]?.state == .paused && store.cueStates[b]?.state == .running
        }
    }

    func testPauseResumeSelectedResumesACueThatBrokeWhilePaused() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let cue = intro
        _ = await store.transport(.pause(cue: cue))
        try await advance()
        await assertEventually { store.cueStates[cue]?.state == .paused }
        // The audio device goes while it is paused: the engine breaks it.
        guard case .success = await real.request(.loseDevice()) else { return XCTFail("lose_device") }
        await assertEventually { store.cueStates[cue]?.state == .broken }
        wc.cueList.select([cue])
        await app.perform(.pauseResumeSelected).value
        XCTAssertEqual(transports(.resume(cue: cue)), ["1"])
    }

    /// Audio and Network cues selected, V twice: each press sends the message once, and the audio cue's
    /// preview starts on the first press and plays on through the second (QLab check V3).
    func testPreviewSelectedWithAudioAndNetworkCuesSelectedSendsOncePerPress() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let udp = try UDPListener()
        let patch: ModelID = "00000000-0000-0000-0000-0000000000b1"
        var setup = (store.model?.networkPatches ?? []).map {
            Command(.object(["type": .string("remove_network_patch"), "id": .string($0.id.raw)]))
        }
        setup.append(
            .addNetworkPatch(
                .object([
                    "id": .string(patch.raw), "name": .string("Desk"), "host": .string("127.0.0.1"),
                    "port": .int(Int64(udp.port)), "protocol": .string("udp"),
                ]), index: 0))
        guard let all = Command.transaction(setup), case .success = await store.send(command: all) else {
            return XCTFail("patch")
        }
        let added = await wc.editor.add(.network)
        let net = try XCTUnwrap(added)
        await assertEventually { store.model?.cue(net) != nil }
        let cue = try XCTUnwrap(store.model?.cue(net))
        guard case .success(let message) = InspectorEdit.messageCommand(text: "/lights/go 5", cue: cue),
            let command = message, case .success = await store.send(command: command)
        else { return XCTFail("message") }
        await assertEventually { store.model?.cue(net)?.raw["kind"]?["address"]?.stringValue == "/lights/go" }
        wc.cueList.select([intro, net])
        func received() async -> String? {
            var got: String?
            _ = await eventually {
                try? await self.advance(0.1)
                got = got ?? udp.receiveMessage()
                return got != nil
            }
            return got
        }
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        let first = await received()
        XCTAssertEqual(first, "/lights/go i:5")
        await assertEventually("the audio cue previews") { store.previewing == [self.intro] }
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        let second = await received()
        XCTAssertEqual(second, "/lights/go i:5", "the second press sends again")
        XCTAssertTrue(transports(.stopPreview(cue: intro)).isEmpty, "V never stops a preview")
        XCTAssertEqual(store.previewing, [intro], "the audio preview plays on")
        for _ in 0..<3 { try await advance(0.1) }
        XCTAssertNil(udp.receiveMessage(), "one message per press")
    }

    /// V on a cue whose preview a panic is fading out previews it afresh.
    func testPreviewPressedDuringAPanicsFadePreviewsAfresh() async throws {
        keyDoc = "1"
        let store = try XCTUnwrap(app.session.stores["1"])
        try XCTUnwrap(app.windows["1"]).cueList.select([intro])
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        await assertEventually { !transports(.preview(cue: intro)).isEmpty }
        try await advance()
        await assertEventually("the engine previews it") { store.isPreviewing(intro) }
        _ = await store.transport(.panic)
        await assertEventually("it fades, still marked") { store.previewsFading.contains(intro) }
        XCTAssertTrue(store.previewing.contains(intro))
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        await assertEventually("a second preview") { transports(.preview(cue: intro)).count == 2 }
        try await advance()
        await assertEventually { store.isPreviewing(intro) }
    }

    func testPreviewSelectedStartsAudioCuesOfTheKeyWindowOnlyAndNeverStopsThem() async throws {
        let audio = intro
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        XCTAssertEqual(app.frontKeys.chord(for: .previewSelected), KeyChord("v"))
        wc.cueList.select([audio])
        keyDoc = nil  // no workspace window is key: nothing is sent
        await app.perform(.previewSelected).value
        XCTAssertTrue(transports(.preview(cue: audio)).isEmpty)
        keyDoc = "1"
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        await assertEventually { !transports(.preview(cue: audio)).isEmpty }
        XCTAssertEqual(transports(.preview(cue: audio)), ["1"])
        try await advance()
        await assertEventually("the engine previews it") { store.previewing.contains(audio) }
        // A second V on the cue being previewed does nothing (QLab check V3): no stop, no second start.
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        for _ in 0..<3 { try await advance() }
        XCTAssertTrue(transports(.stopPreview(cue: audio)).isEmpty)
        XCTAssertEqual(transports(.preview(cue: audio)), ["1"], "the second press sent nothing")
        XCTAssertTrue(store.previewing.contains(audio), "it plays on")
        wc.cueList.select([fade])
        await app.perform(.previewSelected).value
        XCTAssertTrue(transports(.preview(cue: fade)).isEmpty, "only audio, group and Network cues")
    }

    /// A group holding one audio cue, as a show file holds cues (every field), added to the Demo workspace.
    private func addPreviewGroup(armed: Bool = true) async throws -> (group: ModelID, child: ModelID, other: ModelID) {
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let listID = try XCTUnwrap(wc.cueList.listID)
        func cue(_ id: String, _ kind: JSONValue) -> JSONValue {
            var c = TestSnapshots.cueJSON(id: id, number: nil, name: id, kind: kind)
            c.set("triggers", .object(["hotkey": .null, "osc": .null]))
            c.set("second_trigger", .string("nothing"))
            c.set("second_trigger_on_release", .bool(false))
            return c
        }
        let media = try XCTUnwrap(store.model?.cue(intro)?.raw["kind"]?["media"]?.stringValue)
        let g = ModelID("00000000-0000-0000-0000-0000000000f1")
        let child = ModelID("00000000-0000-0000-0000-0000000000f3")
        let other = ModelID("00000000-0000-0000-0000-0000000000f4")
        var group = cue(
            g.raw,
            TestSnapshots.groupKind([
                cue(child.raw, TestSnapshots.audioKind(media)), cue(other.raw, TestSnapshots.audioKind(media)),
            ]))
        group.set("armed", .bool(armed))
        let added = await store.send(command: .addCue(group, list: listID, parent: nil, index: 0))
        guard case .success = added else {
            XCTFail("add_cue refused: \(added)")
            throw CancellationError()
        }
        await assertEventually { wc.cueList.node(child) != nil }
        wc.cueList.reveal(child)
        return (g, child, other)
    }

    /// The label of the preview mark drawn in `id`'s row, nil when it shows none.
    private func previewMark(_ id: ModelID) -> String? {
        guard let wc = app.windows["1"], let node = wc.cueList.node(id) else { return nil }
        let ov = wc.cueList.outlineView
        let row = ov.row(forItem: node)
        let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        guard row >= 0, col >= 0, let cell = ov.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell,
            !cell.images[2].isHidden
        else { return nil }
        return cell.images[2].accessibilityLabel()
    }

    /// QLab check V1: a Group previews. Its armed audio cues play and the group and its children show as
    /// previewing; a second V changes nothing (check V3).
    func testPreviewSelectedOnAGroupPreviewsItsAudioChildren() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let (g, child, _) = try await addPreviewGroup()
        wc.cueList.select([g])
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        try await advance()
        await assertEventually("the group and its child preview") { store.previewing.isSuperset(of: [g, child]) }
        await assertEventually("both rows draw the mark") {
            self.previewMark(g) == loc("cue.previewing") && self.previewMark(child) == loc("cue.previewing")
        }
        let before = transports(.preview(cue: g)).count
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        for _ in 0..<3 { try await advance() }
        XCTAssertEqual(transports(.preview(cue: g)).count, before, "the second press sent nothing")
        XCTAssertTrue(transports(.stopPreview(cue: g)).isEmpty)
        XCTAssertTrue(store.previewing.isSuperset(of: [g, child]), "it plays on")
    }

    /// V previews a Group, so the row menu's Preview is live on one, and a click on its entry previews it.
    func testRowMenuPreviewIsEnabledOnAGroupAndPreviewsIt() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let (g, child, _) = try await addPreviewGroup()
        wc.cueList.select([g])
        let menu = NSMenu()
        wc.cueList.prepareRowMenu(menu, row: wc.cueList.outlineView.row(forItem: wc.cueList.node(g)))
        let tag = try XCTUnwrap(CueRowMenu.Item.allCases.firstIndex(of: .preview))
        let preview = try XCTUnwrap(menu.items.first { $0.tag == tag })
        XCTAssertTrue(preview.isEnabled, "a group previews")
        wc.cueList.rowCommand(preview)
        try await advance()
        await assertEventually("the group previews") { store.previewing.isSuperset(of: [g, child]) }
    }

    /// A group's stop ends only the previews it started. S and Stop Selected on a group plus a child
    /// previewed on its own stop both; and a child stopped alone is previewed again by V on the pair.
    func testStopSelectedEndsAChildPreviewedOnItsOwnAndVRestartsAStoppedChild() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let (g, c, d) = try await addPreviewGroup()
        wc.cueList.select([c])
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        try await advance()
        await assertEventually("C previews on its own") { store.previewing == [c] }
        wc.cueList.select([g])
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        try await advance()
        await assertEventually("the group starts D") { store.previewing.isSuperset(of: [g, c, d]) }
        wc.cueList.select([g, c])
        XCTAssertNil(app.handleKeyDown(try keyEvent("s")))
        await assertEventually("S ends C as well as the group's previews") { store.previewing.isEmpty }

        // V on the group, D stopped alone, then V on group and D: D plays again.
        wc.cueList.select([g])
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        try await advance()
        await assertEventually { store.previewing.isSuperset(of: [g, c, d]) }
        _ = await store.transport(.stopPreview(cue: d))
        await assertEventually("D stopped alone") { !store.previewing.contains(d) && store.previewing.contains(g) }
        wc.cueList.select([g, d])
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        try await advance()
        await assertEventually("V restarts D") { store.previewing.contains(d) }
        wc.cueList.select([g, d])
        await app.perform(.stopSelected).value
        await assertEventually("Stop Selected ends D too") { !store.previewing.contains(d) }
    }

    /// A Group and its child both selected: V names the group only, so the engine has nothing to refuse.
    /// A child under a disarmed group is named too, as the group's preview leaves it out.
    func testPreviewSelectedWithAGroupAndItsChildWarnsOfNothing() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let (g, child, _) = try await addPreviewGroup()
        wc.cueList.select([g, child])
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        try await advance()
        await assertEventually { store.previewing.isSuperset(of: [g, child]) }
        XCTAssertTrue(transports(.preview(cue: child)).isEmpty, "the group's preview covers the child")
        XCTAssertFalse(store.logEntries.contains { $0.message.contains("already being previewed") })
        _ = await store.transport(.stopPreview(cue: g))
        await assertEventually { store.previewing.isEmpty }
        let disarmed = await store.send(command: .setProperty(g, .armed(false)))
        guard case .success = disarmed else { return XCTFail("armed") }
        await assertEventually { store.model?.cue(g)?.raw["armed"] == .bool(false) }
        XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
        try await advance()
        await assertEventually("the child under the disarmed group previews") { store.previewing.contains(child) }
        XCTAssertFalse(store.previewing.contains(g), "a disarmed group does not preview")
    }

    /// A Basics tab has no Preview button (QLab's has none): an Audio cue's preview is on its Time & Loops
    /// tab, which previews, stops and previews again with the row's mark and the button's tip following.
    func testTimeLoopsPreviewButtonPreviewsStopsAndPreviewsAgain() async throws {
        let audio: ModelID = "00000000-0000-0000-0000-00000000000a"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        wc.cueList.select([audio])
        wc.inspector.setSelection([audio])
        let button = wc.inspector.timeLoops.previewButton
        await assertEventually("enabled for an Audio cue") { button.isEnabled }
        XCTAssertEqual(button.toolTip, loc("timeLoops.preview"))
        for round in 1...2 {
            button.performClick(nil)
            try await advance()
            await assertEventually("round \(round): previewing") { store.previewing.contains(audio) }
            await assertEventually("round \(round): mark") { self.previewMark(audio) == loc("cue.previewing") }
            await assertEventually("round \(round): tip") { button.toolTip == loc("timeLoops.stopPreview") }
            button.performClick(nil)
            try await advance()
            await assertEventually("round \(round): stopped") { store.previewing.isEmpty }
            await assertEventually("round \(round): mark clears") { self.previewMark(audio) == nil }
            await assertEventually("round \(round): tip back") { button.toolTip == loc("timeLoops.preview") }
        }
    }

    /// In Show Mode the inspector button is hidden, so S, Stop Selected and the row's Panic must end a
    /// preview, whether the cue is only previewing (a group) or also playing in the show.
    func testPanicAndStopSelectedEndPreviewsInShowMode() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let (g, child, _) = try await addPreviewGroup()
        wc.setShowMode(true)
        await assertEventually { store.showMode }
        func preview(_ id: ModelID) async throws {
            wc.cueList.select([id])
            XCTAssertNil(app.handleKeyDown(try keyEvent("v")))
            try await advance()
            await assertEventually("previewing \(id.raw)") { store.previewing.contains(id) }
        }
        try await preview(g)
        XCTAssertNil(app.handleKeyDown(try keyEvent("s")), "S")
        await assertEventually("S ends the group's preview") { store.previewing.isEmpty }
        await assertEventually("and its marks") { self.previewMark(g) == nil && self.previewMark(child) == nil }

        try await preview(g)
        await app.perform(.stopSelected).value
        await assertEventually("Stop Selected ends it") { store.previewing.isEmpty }

        try await preview(g)
        await app.perform(.panicSelected).value  // the row menu's Panic runs this command
        await assertEventually("the row's Panic ends it") { store.previewing.isEmpty }

        // A cue both playing in the show and previewing: the batch cannot name it twice, so the stop is apart.
        try await preview(intro)
        XCTAssertNil(app.handleKeyDown(try keyEvent("s")))
        await assertEventually("S ends the preview and panics the cue") {
            !store.previewing.contains(self.intro) && store.cueStates[self.intro]?.state == .stopping
        }
    }

    func testDisconnectClearsPreviewMarksAndInspectorButton() async throws {
        let audio: ModelID = "00000000-0000-0000-0000-00000000000a"
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        wc.cueList.select([audio])
        wc.inspector.setSelection([audio])
        await assertEventually { wc.inspector.timeLoops.previewButton.isEnabled }
        _ = await store.transport(.preview(cue: audio))
        try await advance()
        await assertEventually { store.previewing.contains(audio) }
        engine.dropConnections()
        await assertEventually { store.connectionState != .connected }
        XCTAssertTrue(store.previewing.isEmpty, "nothing is known to be previewing while disconnected")
        XCTAssertFalse(wc.inspector.timeLoops.previewButton.isEnabled, "Preview needs a connection")
    }

    func testSelectingByHandMovesThePlayheadButRestoringDoesNot() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let target: ModelID = "00000000-0000-0000-0000-00000000000a"
        let action = TransportAction.setPlayhead(list: "00000000-0000-0000-0000-000000000001", cue: target)
        wc.cueList.select([target])  // programmatic: no message
        await settle()
        XCTAssertTrue(transports(action).isEmpty)
        wc.cueList.outlineView.deselectAll(nil)
        let row = wc.cueList.outlineView.row(forItem: wc.cueList.node(target))
        wc.cueList.outlineView.selectRowIndexes([row], byExtendingSelection: false)  // as a click does
        await assertEventually { !transports(action).isEmpty }
    }

    func testNoReadOnlyTextViewCanTakeFocusAndSwallowTransportKeys() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        // Masthead notes are typed in Edit Mode; in Show Mode they are read-only and take no focus.
        XCTAssertNotNil(wc.masthead.notesView.placeholder, "a hint while notes can be typed")
        wc.setShowMode(true)
        await assertEventually { wc.masthead.isLocked }
        XCTAssertFalse(wc.masthead.notesView.acceptsFirstResponder)
        XCTAssertNil(wc.masthead.notesView.placeholder, "no hint where none can be typed")
        XCTAssertTrue(wc.window?.initialFirstResponder === wc.cueList.outlineView)
    }

    private func keyEvent(_ chars: String, _ flags: NSEvent.ModifierFlags = [], repeats: Bool = false) throws -> NSEvent
    {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars, isARepeat: repeats, keyCode: 49))
    }

    func testSpaceKeyDownSendsGoForTheKeyWorkspaceAndIsConsumed() async throws {
        let go = TransportAction.go(list: "00000000-0000-0000-0000-000000000001")
        keyDoc = "1"
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ")))
        await assertEventually { !transports(go).isEmpty }
        XCTAssertEqual(transports(go), ["1"])
        // Held down: the repeat is consumed but sends nothing.
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ", repeats: true)))
        await settle()
        XCTAssertEqual(transports(go).count, 1)
    }

    private func spaceUp() throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyUp, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: " ", charactersIgnoringModifiers: " ", isARepeat: false, keyCode: 49))
    }

    private let group: ModelID = "00000000-0000-0000-0000-000000000020"

    /// Checklist: Workspace Settings, General: "key up before the next GO" on → holding Space fires
    /// one GO; a second GO needs the key released first. Seen on the real engine: the standby cue
    /// moves on once for the held key, stays after a press with no release between, and moves
    /// again after the release.
    func testWithKeyUpRequiredASecondGoNeedsTheKeyReleasedFirst() async throws {
        keyDoc = "1"
        let store = try XCTUnwrap(app.session.stores["1"])
        guard case .success = await store.send(command: .setSwitch(.goNeedsKeyUp, true)) else {
            return XCTFail("set switch")
        }
        await assertEventually { store.isOn(.goNeedsKeyUp) == true }
        XCTAssertEqual(store.playheads[list], fade, "standing by on the Fade cue")
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ")))
        await assertEventually("the first press went") { store.engineHeads[self.list] == self.group }
        XCTAssertEqual(store.cueStates[fade]?.state, .running, "the Fade cue started")
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ", repeats: true)), "the held key is taken")
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ")), "a press with no release between is taken too")
        try await advance()
        await settle()
        XCTAssertEqual(store.playheads[list], group, "still standing by on the group: nothing started")
        XCTAssertNotEqual(store.cueStates[group]?.state, .running)
        app.handleKeyUp(try spaceUp())
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ")))
        await assertEventually("the press after the release went") { store.engineHeads[self.list] == nil }
        try await advance()
        await assertEventually("the group started") { store.cueStates[self.group]?.state.isActive == true }
    }

    /// With the box off a fresh press always fires, whether or not a release came (a lost key-up
    /// must not mute GO), and leaving the app forgets a key held with the box on.
    func testWithoutKeyUpRequiredAFreshPressAlwaysFiresAndLeavingTheAppForgetsAHeldKey() async throws {
        keyDoc = "1"
        let store = try XCTUnwrap(app.session.stores["1"])
        XCTAssertEqual(store.playheads[list], fade)
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ")))
        await assertEventually("first press") { store.engineHeads[self.list] == self.group }
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ")))
        await assertEventually("second press, no release between") { store.engineHeads[self.list] == nil }
        guard case .success = await store.send(command: .setSwitch(.goNeedsKeyUp, true)) else {
            return XCTFail("set switch")
        }
        await assertEventually { store.isOn(.goNeedsKeyUp) == true }
        // Back on the Fade cue; a press with the box on, held, then the app is left.
        guard case .success = await store.transport(.setPlayhead(list: list, cue: fade)) else {
            return XCTFail("set_playhead")
        }
        await assertEventually { store.engineHeads[self.list] == self.fade }
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ")))
        await assertEventually("held press went") { store.engineHeads[self.list] == self.group }
        // The release goes to another app: nothing may hold GO shut.
        NotificationCenter.default.post(name: NSApplication.didResignActiveNotification, object: NSApp)
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ")))
        await assertEventually("GO fires after the app was left") { store.engineHeads[self.list] == nil }
    }

    func testSpaceWhileTypingStaysWithTheTextField() async throws {
        keyDoc = "1"
        app.isTextEditing = { true }
        let event = try keyEvent(" ")
        XCTAssertTrue(app.handleKeyDown(event) === event)
        await settle()
        XCTAssertTrue(transports(.go(list: "00000000-0000-0000-0000-000000000001")).isEmpty)
    }

    func testKeysComeFromTheWorkspaceSettingsAndFallBackToDefaults() async throws {
        let list = TransportAction.go(list: "00000000-0000-0000-0000-000000000001")
        keyDoc = "1"
        try await setHotkeys("1", #"{"go":\#(Self.hotkey("g")),"pause_all":null}"#)
        let old = try keyEvent(" ")
        XCTAssertTrue(app.handleKeyDown(old) === old, "Space is no longer GO in this show")
        XCTAssertNil(app.handleKeyDown(try keyEvent("g")))
        await assertEventually { !transports(list).isEmpty }
        let none = try keyEvent("[")
        XCTAssertTrue(app.handleKeyDown(none) === none, "null: no key")
        XCTAssertNil(app.handleKeyDown(try keyEvent("]")), "absent resume_all: QLab default")
    }

    /// A show reopened from its file has the keys the file holds: Load Selected on K, L nothing.
    func testReopenedWorkspaceTakesItsSelectedCueKeysFromTheModel() async throws {
        let doc = try await openShow(
            withHotkeys: #"{"load_selected":\#(Self.hotkey("k")),"pause_resume_selected":null}"#)
        keyDoc = doc
        let wc = try XCTUnwrap(app.windows[doc])
        await assertEventually {
            wc.cueList.select([self.intro])
            return wc.cueList.selectedIDs() == [self.intro]
        }
        XCTAssertEqual(app.frontKeys.chord(for: .loadSelected), KeyChord("k"))
        XCTAssertNil(app.frontKeys.chord(for: .pauseResumeSelected), "null: no key, not the old P")
        XCTAssertNil(app.handleKeyDown(try keyEvent("k")))
        await assertEventually { transports(.load(cue: intro, at: 0)) == [doc] }
        for old in ["l", "p"] {
            let event = try keyEvent(old)
            XCTAssertTrue(app.handleKeyDown(event) === event, "\(old) is no transport key here")
        }
        await settle()
        XCTAssertEqual(transports(.load(cue: intro, at: 0)).count, 1)
        XCTAssertTrue(transports(.pause(cue: intro)).isEmpty)
    }

    /// Typing into a field keeps the remapped key; Show Mode leaves it working, as for every
    /// transport key.
    func testRemappedSelectedCueKeyKeepsTheTypingAndShowModeRules() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        try await setHotkeys("1", #"{"load_selected":\#(Self.hotkey("k"))}"#)
        await assertEventually {
            wc.cueList.select([self.intro])
            return wc.cueList.selectedIDs() == [self.intro]
        }
        await assertEventually { self.app.frontKeys.chord(for: .loadSelected) == KeyChord("k") }
        app.isTextEditing = { true }
        let typed = try keyEvent("k")
        XCTAssertTrue(app.handleKeyDown(typed) === typed, "K types a k")
        await settle()
        XCTAssertTrue(transports(.load(cue: intro, at: 0)).isEmpty)
        app.isTextEditing = { false }
        wc.setShowMode(true)
        await assertEventually { wc.isShowMode }
        XCTAssertNil(app.handleKeyDown(try keyEvent("k")))
        await assertEventually { transports(.load(cue: intro, at: 0)) == ["1"] }
    }

    func testEachWindowUsesItsOwnWorkspacesKeys() async throws {
        let second = try await addWorkspace()
        try await setHotkeys(second, #"{"go":\#(Self.hotkey("g"))}"#)
        keyDoc = second
        XCTAssertEqual(app.frontKeys.chord(for: .go), KeyChord("g"))
        XCTAssertNil(app.handleKeyDown(try keyEvent("g")))
        await assertEventually { !gos().isEmpty }
        keyDoc = "1"
        XCTAssertEqual(app.frontKeys.chord(for: .go), KeyChord(" "))
        let g = try keyEvent("g")
        XCTAssertTrue(app.handleKeyDown(g) === g)
        await settle()
        XCTAssertEqual(gos(), [second])
    }

    /// Save in the menu bar of the real app is wired to this test's engine: a key goes to the key
    /// monitor first, and whatever it leaves goes to the menu, as in the running app.
    @objc func saveWorkspace(_ sender: Any?) {
        guard let store = app.frontController?.store else { return }
        Task { await app.saveWorkspace(store) }
    }

    private func realMenuBar() -> NSMenu {
        let bar = MainMenu.make().bar
        for menu in bar.items.compactMap(\.submenu) {
            for item in menu.items where item.action == #selector(AppDelegate.saveWorkspace(_:)) {
                item.action = #selector(AppControllerTests.saveWorkspace(_:))
                item.target = self
            }
        }
        app.menuChords = { HotkeyRules.menuChords(in: bar) }
        return bar
    }

    private func lostText(_ command: String, _ chord: KeyChord) -> String {
        String(format: loc("hotkeys.warn.menuLost"), loc(command), chord.display)
    }

    /// What the Warnings list holds for the window, as the operator reads it.
    private func tabTitles(_ doc: ModelID) -> [String] {
        app.windows[doc]?.warningsPage.all.map(\.title) ?? []
    }

    /// A workspace whose file maps Go to Cmd-S, opened: the key runs GO and Save does not run, and the
    /// Warnings list says the Save command lost its key, once.
    func testAFileKeyMapNamingAMenuChordRunsTheMapsCommandAndTheWarningsListSaysSo() async throws {
        let bar = realMenuBar()
        let cmdS = KeyChord("s", [.command])
        let doc = try await openShow(withHotkeys: #"{"go":\#(Self.hotkey("s", ["command"]))}"#)
        keyDoc = doc
        let text = lostText("menu.transport.go", cmdS)
        await assertEventually { self.tabTitles(doc).filter { $0 == text }.count == 1 }
        XCTAssertEqual(app.frontKeys.chord(for: .go), cmdS)
        let save = try XCTUnwrap(
            bar.items.compactMap(\.submenu).flatMap(\.items).first { $0.action == #selector(self.saveWorkspace(_:)) })
        XCTAssertEqual(save.keyEquivalent, "s", "the menu still shows its key")
        XCTAssertNil(app.handleKeyDown(try keyEvent("s", [.command])), "the key monitor takes it first")
        await assertEventually { self.gos() == [doc] }
        await settle()
        XCTAssertEqual(saveRequests().save, 0, "Save did not run")
        _ = app.frontKeys
        XCTAssertEqual(tabTitles(doc).filter { $0 == text }.count, 1, "once")
    }

    /// Cmd-S typed into the Keys page's Edit name field is taken, as QLab takes a shortcut that means
    /// something else (manual p. 102): no reason beside the field, the engine holds it, and the Warnings
    /// tab says Save lost its key in this workspace.
    func testTheKeysPageTakesAMenuCommandsKeyAndTheWarningsListSaysTheMenuLostIt() async throws {
        _ = realMenuBar()
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = wc.settingsWindow
        let field = try XCTUnwrap(sc.keyFields[.editName])
        field.keyDown(with: try keyEvent("s", [.command]))
        let cmdS = KeyChord("s", [.command])
        await assertEventually("the engine holds Cmd-S") {
            wc.store.model?.hotkey(.editName).flatMap(KeyChord.init(hotkey:)) == cmdS
        }
        await assertEventually { field.stringValue == cmdS.display }
        XCTAssertTrue(sc.keyReasons[.editName]?.isHidden ?? false, "no reason: the key is taken")
        let text = lostText("keymap.action.edit_name", cmdS)
        await assertEventually("the Warnings list says so") {
            _ = self.app.frontKeys
            return self.tabTitles("1").filter { $0 == text }.count == 1
        }
    }

    /// A peer changes the key map to a menu chord and back: the warning follows each change, once.
    func testAPeerKeyMapChangeToAMenuChordWarnsInTheTabAndClearsWhenItMovesOn() async throws {
        _ = realMenuBar()
        keyDoc = "1"
        let text = lostText("menu.transport.go", KeyChord("s", [.command]))
        try await setHotkeys("1", #"{"go":\#(Self.hotkey("s", ["command"]))}"#)
        await assertEventually { self.tabTitles("1").filter { $0 == text }.count == 1 }
        XCTAssertNil(app.handleKeyDown(try keyEvent("s", [.command])))
        await assertEventually { !gos().isEmpty }
        try await setHotkeys("1", #"{"go":\#(Self.hotkey("g"))}"#)
        await assertEventually { !self.tabTitles("1").contains(text) }
        XCTAssertNil(app.handleKeyDown(try keyEvent("g")))
        await assertEventually { gos().count == 2 }
    }

    /// Editing another setting does not say the key map's warnings again.
    func testEditingAnotherSettingDoesNotRepeatTheKeyWarnings() async throws {
        _ = realMenuBar()
        keyDoc = "1"
        let store = try XCTUnwrap(app.session.stores["1"])
        let text = lostText("menu.transport.go", KeyChord("s", [.command]))
        try await setHotkeys("1", #"{"go":\#(Self.hotkey("s", ["command"])),"pause_all":\#(Self.hotkey("f13"))}"#)
        await assertEventually { store.logEntries.contains { $0.message == text } }
        let logged = store.logEntries.filter { $0.level == .warn }.count
        guard case .success = await store.send(command: .setWorkspaceNumber("panic_duration", 3)) else {
            return XCTFail("setting")
        }
        await assertEventually { store.model?.settings["panic_duration"]?.doubleValue == 3 }
        _ = app.frontKeys
        await settle()
        XCTAssertEqual(store.logEntries.filter { $0.level == .warn }.count, logged)
        XCTAssertEqual(store.logEntries.filter { $0.message == text }.count, 1)
    }

    func testConflictingHotkeysInAShowWarnInTheLogAndDoNotCrash() async throws {
        let hk = Self.hotkey("x")
        let doc = try await openShow(
            withHotkeys: #"{"go":\#(hk),"pause_all":\#(hk),"resume_all":\#(Self.hotkey("f13"))}"#)
        let store = try XCTUnwrap(app.session.stores[doc])
        keyDoc = doc
        let keys = app.frontKeys
        XCTAssertEqual(keys.chord(for: .go), KeyChord("x"))
        XCTAssertNil(keys.chord(for: .pauseAll), "the later field loses")
        XCTAssertNil(keys.chord(for: .resumeAll))
        let warnings = store.logEntries.filter { $0.level == .warn }.map(\.message)
        XCTAssertEqual(warnings.count, 2, "\(warnings)")
        _ = app.frontKeys  // read again: not logged twice
        XCTAssertEqual(store.logEntries.filter { $0.level == .warn }.count, 2)
    }

    func testAHeldKeyFiresOnce() async throws {
        keyDoc = "1"
        await app.perform(.go, isRepeat: true).value
        XCTAssertTrue(transports(.go(list: "00000000-0000-0000-0000-000000000001")).isEmpty)
    }

    func testTypingKeepsCharacterKeysButNotCommandChords() async throws {
        keyDoc = "1"
        var typing = true
        app.isTextEditing = { typing }
        XCTAssertFalse(app.canPerform(.go), "Space types a space")
        XCTAssertFalse(app.canPerform(.pauseAll))
        XCTAssertFalse(app.canPerform(.pauseResumeSelected), "P types a p")
        XCTAssertTrue(app.canPerform(.panic))
        typing = false
        XCTAssertTrue(app.canPerform(.go))
    }

    func testTheKeyWindowsKeysAreTheWorkspacesKeyMap() async throws {
        keyDoc = "1"
        let keys = app.frontKeys
        XCTAssertEqual(keys.chord(for: .go), KeyChord(" "))
        XCTAssertEqual(keys.chord(for: .pauseAll), KeyChord("["))
        XCTAssertEqual(keys.chord(for: .resumeAll), KeyChord("]"))
        // There are no Next / Previous Cue items (format v6) and no Stop All key: Esc is the app-wide panic.
        XCTAssertNil(keys.chord(for: .stopAll), "no Stop All key")
        XCTAssertNil(keys.chord(for: .panic), "Esc is handled app-wide")
        XCTAssertEqual(keys.chord(for: .pauseResumeSelected), KeyChord("p"))
        XCTAssertEqual(keys.chord(for: .panicSelected), KeyChord("s"))
        XCTAssertNil(keys.chord(for: .resetAll), "QLab has no Reset All key")

        try await setHotkeys(
            "1",
            #"{"go":\#(Self.hotkey("g", ["command"]))}"#)
        await assertEventually { self.app.frontKeys.chord(for: .go) == KeyChord("g", [.command]) }
    }

    /// Select Next / Select Previous are fixed View-menu items (Cmd-Down / Cmd-Up), not in the key
    /// map, and they move the selection of the front cue list; the playhead follows it.
    func testSelectNextAndPreviousAreFixedMenuItemsThatMoveTheSelection() async throws {
        keyDoc = "1"
        let menus = MainMenu.make()
        func item(_ title: String) -> NSMenuItem? { menus.view.items.first { $0.title == loc(title) } }
        XCTAssertEqual(item("menu.view.selectNext")?.keyEquivalent, KeyChord.down)
        XCTAssertEqual(item("menu.view.selectNext")?.keyEquivalentModifierMask, [.command])
        XCTAssertEqual(item("menu.view.selectPrevious")?.keyEquivalent, KeyChord.up)
        XCTAssertEqual(item("menu.view.selectPrevious")?.keyEquivalentModifierMask, [.command])
        XCTAssertNotEqual(loc("menu.view.selectNext"), "menu.view.selectNext", "string exists")
        let wc = try XCTUnwrap(app.windows["1"])
        let outline = wc.cueList.outlineView
        XCTAssertGreaterThanOrEqual(outline.numberOfRows, 2)
        outline.selectRowIndexes([0], byExtendingSelection: false)
        app.selectAdjacentCue(by: 1)
        XCTAssertEqual(outline.selectedRow, 1)
        XCTAssertEqual(wc.cueList.selectedIDs().count, 1)
        app.selectAdjacentCue(by: -1)
        XCTAssertEqual(outline.selectedRow, 0)
        app.selectAdjacentCue(by: -1)
        XCTAssertEqual(outline.selectedRow, 0, "no wrap at the top")
        // The playhead follows the selection (the new cue is sent to the engine).
        let list: ModelID = "00000000-0000-0000-0000-000000000001"
        let target = try XCTUnwrap(wc.cueList.selectedIDs().first)
        await assertEventually { !transports(.setPlayhead(list: list, cue: target)).isEmpty }
    }

    func testSuggestedFileNameIsTheFirstLineCappedToASafeLength() {
        XCTAssertEqual(AppController.suggestedFileName("Hamlet"), "Hamlet")
        XCTAssertEqual(AppController.suggestedFileName("Act 1\nsecond line"), "Act 1")
        XCTAssertEqual(AppController.suggestedFileName("  a/b:c  "), "a-b-c")
        XCTAssertEqual(AppController.suggestedFileName("\nonly the second"), "")
        let long = AppController.suggestedFileName(String(repeating: "\u{1F3AD}", count: 1024))
        XCTAssertLessThanOrEqual(long.utf8.count, 200)
        XCTAssertFalse(long.isEmpty)
    }

    func testTransportCommandTitlesAreLocalised() {
        for command in TransportCommand.allCases {
            XCTAssertNotEqual(loc(command.titleKey), command.titleKey)
        }
    }

    // MARK: Show Mode (SM-01, SM-05)

    /// Stops every live cue (Intro plays from the start) so only Show Mode can raise a prompt.
    private func quiet(_ doc: ModelID) async throws {
        let store = try XCTUnwrap(app.session.stores[doc])
        _ = await store.transport(.hardStopAll)
        try await advance()
        await assertEventually("nothing live") { !store.cueStates.values.contains { $0.state.isActive } }
    }

    /// Makes the engine hold `cue` in `state` the way a show would: started then paused; started
    /// with a long pre-wait; a one-shot cue whose post-wait outlasts its file; a stop with a fade.
    private func makeLive(_ state: WireCueState, _ cue: ModelID, _ doc: ModelID = "1") async throws {
        let store = try XCTUnwrap(app.session.stores[doc])
        func send(_ c: Command) async {
            if case .failure(let e) = await store.send(command: c) { XCTFail("\(c): \(e)") }
        }
        switch state {
        case .paused:
            _ = await store.transport(.start(cue: cue))
            try await advance()
            _ = await store.transport(.pause(cue: cue))
        case .preWaiting:
            await send(.setProperty(cue, .preWait(30)))
            _ = await store.transport(.start(cue: cue))
            try await advance()
        case .postWaiting:
            // A post-wait counts only for a top-level cue the list's GO started.
            await send(.setProperty(cue, .postWait(30)))
            await send(.setProperty(cue, .continueMode("auto_continue")))
            _ = await store.transport(.goFrom(list: list, cue: cue))
            try await advance(6)  // past the end of its action
        case .stopping:
            _ = await store.transport(.start(cue: cue))
            try await advance()
            _ = await store.transport(.stop(cue: cue, fadeOut: FadeSpec(duration: 30, curve: "linear")))
        default: return XCTFail("no way to make \(state)")
        }
        try await advance()
        await assertEventually("\(cue) is \(state), not \(String(describing: store.cueStates[cue]))") {
            store.cueStates[cue]?.state == state
        }
    }

    /// SM-05: a paused, waiting or stopping cue is live; closing or quitting would lose it unasked.
    func testQuitAndCloseAskWhenOnlyAPausedOrWaitingCueIsLive() async throws {
        // The 5 s fade can be past its action with its post-wait still counting; Rain gets the long
        // pre-wait, so Intro starts at once for the stop with a fade.
        for (state, cue) in [
            (WireCueState.paused, intro), (.preWaiting, TestSnapshots.rain), (.postWaiting, fade),
            (.stopping, intro),
        ] {
            try await quiet("1")
            try await makeLive(state, cue)
            alerts.quitPlaying = false
            alerts.closePlaying = false
            let quit = await quitApp()
            XCTAssertFalse(quit, "\(state)")
            let closed = await app.closeWorkspace("1")
            XCTAssertFalse(closed, "\(state)")
        }
        XCTAssertEqual(alerts.log, Array(repeating: ["quitPlaying", "closePlaying"], count: 4).flatMap { $0 })
    }

    func testShowModeIsPerWindow() async throws {
        let second = try await addWorkspace()
        let first = try XCTUnwrap(app.windows["1"])
        let other = try XCTUnwrap(app.windows[second])
        first.setShowMode(true)
        XCTAssertTrue(first.inspector.isLocked)
        XCTAssertTrue(first.cueToolbar.segmentedControls.allSatisfy { !$0.isEnabled })
        XCTAssertEqual(first.footer.modeSwitch.selectedSegment, 1)
        XCTAssertFalse(other.isShowMode)
        XCTAssertFalse(other.inspector.isLocked)
        XCTAssertEqual(other.footer.modeSwitch.selectedSegment, 0)
        first.setShowMode(false)
        XCTAssertFalse(first.inspector.isLocked)
        XCTAssertTrue(first.cueToolbar.segmentedControls.allSatisfy(\.isEnabled))
        XCTAssertEqual(first.footer.modeSwitch.selectedSegment, 0)
    }

    /// The `set_show_mode` requests the engine received, in order.
    private func showModeRequests(_ doc: ModelID = "1") -> [Bool] {
        engine.sentOn.compactMap {
            if $0.doc == doc, case .request(_, .setShowMode(let on)) = $0.message { return on }
            return nil
        }
    }

    /// Another client of the engine (its own connection to `doc`), as a second app or OSC peer is.
    private func otherClient(_ doc: ModelID = "1") async throws -> Rig {
        let rig = Rig(engine: real, workspace: doc)
        guard await rig.connect() else { throw TestEngineError.notConnected }
        addTeardownBlock { @MainActor in rig.client.stop() }
        return rig
    }

    /// Whether the engine has `doc` in Show Mode, as a fresh connection's welcome says.
    private func engineShowMode(_ doc: ModelID = "1") async -> Bool {
        guard let rig = try? await otherClient(doc) else { return false }
        defer { rig.client.stop() }
        return rig.store.document?.showMode == true
    }

    /// SM-07: the engine holds off sleep only for a workspace it knows is in Show Mode.
    func testShowModeIsSentToTheEngineAndReadBack() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.setShowMode(true)
        await assertEventually { self.showModeRequests() == [true] && wc.store.document?.showMode == true }
        XCTAssertTrue(wc.isShowMode)
        wc.setShowMode(false)
        await assertEventually { self.showModeRequests() == [true, false] && wc.store.document?.showMode == false }
        XCTAssertFalse(wc.isShowMode)
    }

    /// The engine's word wins when it changes (another client, or an app restarted while the
    /// engine kept the workspace in Show Mode).
    func testTheEnginesShowModeIsTheWindowsMode() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let other = try await otherClient()
        _ = await other.store.setShowMode(true).value
        await assertEventually { wc.isShowMode }
        XCTAssertTrue(wc.inspector.isLocked)
        // A document update that does not change the engine's mode leaves the window alone.
        wc.setShowMode(false)
        await assertEventually { wc.store.document?.showMode == false && other.store.document?.showMode == false }
        _ = await other.store.send(command: .setProperty(intro, .notes("edited elsewhere")))
        await assertEventually { wc.store.model?.cue(self.intro)?.raw["notes"]?.stringValue == "edited elsewhere" }
        await settle()
        XCTAssertFalse(wc.isShowMode)
        // An engine that sends no show_mode (an older one) means Edit Mode.
        let offline = try Rig.offline()
        let doc = #"{"path":null,"dirty":false,"can_undo":false,"can_redo":false}"#
        offline.store.receive(try ServerMessage.decode(#"{"type":"document","document":\#(doc)}"#))
        XCTAssertEqual(offline.store.document?.showMode, false, "absent show_mode is false")
    }

    /// A choice the engine could not be told (connection down) is logged and sent on reconnect.
    func testShowModeChosenWhileDisconnectedIsSentOnReconnect() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        await disconnect()
        await wc.store.setShowMode(true).value
        XCTAssertTrue(wc.isShowMode, "the window locks at once")
        XCTAssertTrue(wc.store.logEntries.contains { $0.level == .warn && $0.message.contains("Show Mode") })
        let before = await engineShowMode()
        XCTAssertFalse(before)
        await assertEventually {
            await self.sessionScheduler.fire()
            return await self.engineShowMode()
        }
        XCTAssertTrue(wc.isShowMode, "the engine's stale false did not unlock the window")
    }

    func testFooterSwitchDrivesShowModeAndKeepsTheWorkspaceNameInTheTitle() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let switcher = wc.footer.modeSwitch
        switcher.selectedSegment = 1
        _ = switcher.target?.perform(switcher.action, with: switcher)
        await assertEventually { wc.isShowMode }
        XCTAssertEqual(wc.window?.title, String(format: loc("window.main.title.showMode"), "Demo — Main"))
        switcher.selectedSegment = 0
        _ = switcher.target?.perform(switcher.action, with: switcher)
        await assertEventually { !wc.isShowMode }
        XCTAssertEqual(wc.window?.title, "Demo — Main")
    }

    func testTransportStillWorksInShowMode() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.setShowMode(true)
        keyDoc = "1"
        let go = TransportAction.go(list: "00000000-0000-0000-0000-000000000001")
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ")))
        await assertEventually { !transports(go).isEmpty }
        let result = await app.panicAll()
        if case .failure = result { XCTFail("panic must work in Show Mode") }
    }

    func testEditMenuLocksEditingItemsInShowMode() {
        let edit = MainMenu.make().edit
        MainMenu.lockEditItems(in: edit, locked: true)
        let enabled = Dictionary(
            uniqueKeysWithValues: edit.items.filter { !$0.isSeparatorItem }.map { ($0.title, $0.isEnabled) })
        for key in [
            "menu.edit.undo", "menu.edit.redo", "menu.edit.cut", "menu.edit.copy", "menu.edit.paste",
            "menu.edit.delete",
        ] {
            XCTAssertEqual(enabled[loc(key)], false, key)
        }
        MainMenu.lockEditItems(in: edit, locked: false)
        XCTAssertTrue(edit.items.filter { !$0.isSeparatorItem }.allSatisfy(\.isEnabled))
    }

    // MARK: Menu bar gaps: each new item reaches the store call or window action it names

    func testCloseAllClosesEveryWorkspaceAndCancelStopsTheRest() async throws {
        keyDoc = "1"
        let second = try await addWorkspace()
        XCTAssertEqual(app.windows.count, 2)
        alerts.closePlaying = false  // workspace 1 plays in the fixture: Cancel on it
        await app.closeAllWorkspaces()
        XCTAssertEqual(alerts.log, ["closePlaying"], "Cancel on the first leaves the rest alone")
        XCTAssertEqual(app.windows.count, 2)
        XCTAssertNotNil(app.windows[second])
        alerts.closePlaying = true
        alerts.saveChoices = [.dontSave]
        await app.closeAllWorkspaces()
        XCTAssertEqual(closeMessages().count, 2)
        XCTAssertTrue(app.windows.isEmpty)
    }

    func testLayoutMenuItemsDriveTheFooterToggles() throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        for area in LayoutArea.allCases {
            let before = wc.isVisible(area)
            app.toggleLayout(area)
            XCTAssertEqual(wc.isVisible(area), !before, "\(area)")
            if area == .toolbar {
                // The footer has no button of its own for the cue toolbar (the GO area's hides both).
                XCTAssertNil(wc.footer.toggles[area])
            } else {
                XCTAssertEqual(wc.footer.toggles[area]?.state, before ? .off : .on, "footer follows \(area)")
            }
            app.toggleLayout(area)
            XCTAssertEqual(wc.isVisible(area), before)
        }
    }

    func testInspectorTabItemsMoveTheTabAndNeedTheInspector() throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let tabs = wc.inspector.tabView
        XCTAssertGreaterThan(tabs.numberOfTabViewItems, 1)
        tabs.selectFirstTabViewItem(nil)
        app.selectAdjacentInspectorTab(by: 1)
        XCTAssertEqual(tabs.indexOfTabViewItem(try XCTUnwrap(tabs.selectedTabViewItem)), 1)
        app.selectAdjacentInspectorTab(by: -1)
        XCTAssertEqual(tabs.indexOfTabViewItem(try XCTUnwrap(tabs.selectedTabViewItem)), 0)
        wc.setVisible(.inspector, false)
        app.selectAdjacentInspectorTab(by: 1)
        XCTAssertEqual(tabs.indexOfTabViewItem(try XCTUnwrap(tabs.selectedTabViewItem)), 0, "hidden: no change")
    }

    func testSelectCueFindsACueByItsNumberAnywhereInTheList() throws {
        let list = try XCTUnwrap(app.windows["1"]).cueList
        let numbered = try XCTUnwrap(list.roots.first { $0.cue.number != nil })
        let number = try XCTUnwrap(numbered.cue.number)
        XCTAssertEqual(list.cue(numbered: number), numbered.id)
        XCTAssertEqual(list.cue(numbered: "  \(number) "), numbered.id, "blanks around it are ignored")
        XCTAssertNil(list.cue(numbered: number + "99x"))
        XCTAssertNil(list.cue(numbered: "  "), "an empty number names no cue")
    }

    func testPlayheadNextAndPreviousSendSetPlayheadForTheAdjacentRow() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let outline = wc.cueList.outlineView
        let list: ModelID = "00000000-0000-0000-0000-000000000001"
        let current = wc.store.playheads[list].flatMap { wc.cueList.node($0) }.map { outline.row(forItem: $0) } ?? -1
        XCTAssertGreaterThan(outline.numberOfRows, current + 2)
        // Each step goes from the cue the one before it asked for, answered or not.
        var asked: [ModelID: Int] = [:]
        for (delta, row) in [(1, current + 1), (1, current + 2), (-1, current + 1)] {
            let target = try XCTUnwrap(outline.item(atRow: row) as? CueNode)
            asked[target.id, default: 0] += 1
            let times = asked[target.id]
            app.movePlayheadAdjacent(by: delta)
            await assertEventually { transports(.setPlayhead(list: list, cue: target.id)).count == times }
        }
    }

    func testRevealTargetFileNeedsAnAudioCueWithAFile() throws {
        let list = try XCTUnwrap(app.windows["1"]).cueList
        let plain = try XCTUnwrap(list.roots.first { $0.cue.kindType != "audio" })
        list.selectAsUser([plain.id])
        XCTAssertFalse(list.canRevealSelectedTarget)
        XCTAssertFalse(list.revealSelectedTarget())
    }

    /// Show Mode (SM-01) greys every item of the locked-edit list wherever it sits in the bar, and
    /// Edit Mode leaves the movers and the number tools on.
    func testShowModeGreysTheToolsAndViewEditItems() async throws {
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        let wc = try XCTUnwrap(app.windows["1"])
        let items = MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items)
        let locked = items.filter { item in MainMenu.LockedEdit.allCases.contains { $0.selector == item.action } }
        XCTAssertFalse(locked.isEmpty)
        wc.setShowMode(false)
        for lock in [MainMenu.LockedEdit.renumber, .moveUp, .moveDown, .deleteNumbers] {
            for item in items where item.action == lock.selector {
                XCTAssertTrue(delegate.validateMenuItem(item), "\(lock) in Edit Mode")
            }
        }
        wc.setShowMode(true)
        for item in locked {
            XCTAssertFalse(delegate.validateMenuItem(item), item.title)
        }
        // Items that are not edits stay available in Show Mode.
        let inspector = try XCTUnwrap(
            items.first {
                MainMenu.layoutArea(of: $0) == .masthead && $0.action == #selector(AppDelegate.toggleLayoutArea(_:))
            })
        XCTAssertTrue(delegate.validateMenuItem(inspector))
        let launcher = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.showLauncherWindow(_:)) })
        XCTAssertTrue(delegate.validateMenuItem(launcher))
    }

    func testCloseInShowModeAsksOnceAndCancelKeepsTheWindow() async throws {
        let second = try await addWorkspace()
        app.windows[second]?.setShowMode(true)
        alerts.closeShowMode = false
        let kept = await app.closeWorkspace(second)
        XCTAssertFalse(kept)
        XCTAssertEqual(alerts.log, ["closeShowMode"])
        XCTAssertNotNil(app.windows[second])
        alerts.closeShowMode = true
        let closed = await app.closeWorkspace(second)
        XCTAssertTrue(closed)
        XCTAssertEqual(alerts.log, ["closeShowMode", "closeShowMode"])
        // Both questions name the workspace in Show Mode, never the other one.
        XCTAssertEqual(alerts.closeNamed.count, 2)
        XCTAssertFalse(alerts.closeNamed.contains("Demo"), "\(alerts.closeNamed)")
        XCTAssertFalse(alerts.closeNamed.contains(""), "\(alerts.closeNamed)")
    }

    func testCloseWhilePlayingInShowModeIsOnePrompt() async throws {
        app.windows["1"]?.setShowMode(true)
        alerts.closePlaying = false
        let closed = await app.closeWorkspace("1")
        XCTAssertFalse(closed)
        XCTAssertEqual(alerts.log, ["closePlaying"])
    }

    func testQuitInShowModeAsksEvenWhenNothingPlays() async throws {
        try await quiet("1")
        app.windows["1"]?.setShowMode(true)
        alerts.quitShowMode = false
        let cancelled = await quitApp()
        XCTAssertFalse(cancelled)
        XCTAssertEqual(alerts.log, ["quitShowMode"])
        XCTAssertFalse(engine.sent.contains { if case .goodbye = $0 { return true } else { return false } })
        alerts.quitShowMode = true
        alerts.saveChoices = [.dontSave]
        let quit = await quitApp()
        XCTAssertTrue(quit)
    }

    /// Quit with notes the engine refuses still being typed: the panel with Copy Text comes up and Quit
    /// goes on without anyone answering it.
    func testQuitWithMastheadNotesTheEngineRefusesGoesOnAndTheNoticeStays() async throws {
        try await quiet("1")
        let wc = try XCTUnwrap(app.windows["1"])
        let window = try XCTUnwrap(wc.window)
        let board = NSPasteboard(name: NSPasteboard.Name("openlab-test-\(UUID().uuidString)"))
        wc.notesPasteboard = board
        let notes = wc.masthead.notesView
        XCTAssertTrue(window.makeFirstResponder(notes))
        let tooLong = String(repeating: "x", count: 64 * 1024 + 1)
        notes.insertText(tooLong, replacementRange: notes.selectedRange())
        let typed = notes.string
        alerts.saveChoices = [.dontSave]
        let quit = await quitApp()
        XCTAssertTrue(quit, "Quit goes on")
        await assertEventually("the panel") { !NotesNoticePanel.open.isEmpty }
        let panel = try XCTUnwrap(NotesNoticePanel.open.last?.panel)
        XCTAssertTrue(sheetText(panel).contains("not saved"))
        XCTAssertTrue(pressButton(loc("alert.copyText"), in: panel))
        XCTAssertEqual(board.string(forType: .string), typed, "Copy Text")
        let kept = try String(contentsOf: NotesKeeper.folder.appendingPathComponent(NotesKeeper.fileName))
        XCTAssertTrue(kept.contains(typed), "the whole refused text is in the file")
    }

    func testQuitWhilePlayingInShowModeIsOnePrompt() async throws {
        app.windows["1"]?.setShowMode(true)
        alerts.quitPlaying = false
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertEqual(alerts.log, ["quitPlaying"])
    }

    func testEnteringShowModeCommitsAValidPendingEditThenLocks() async throws {
        let wc = try typePendingName("Thunder")
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode)
        XCTAssertTrue(engine.sent.contains { isCommand($0) }, "the edit was sent first")
        await assertEventually { wc.inspector.nameField.stringValue == "Thunder" }
        XCTAssertFalse(wc.inspector.nameField.isEnabled)
    }

    func testEnteringShowModeWithAnInvalidPendingEditStaysInEditMode() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.inspector.setSelection([TestSnapshots.fade])
        wc.inspector.preWaitField.stringValue = "abc"
        wc.inspector.controlTextDidChange(
            Notification(name: NSControl.textDidChangeNotification, object: wc.inspector.preWaitField))
        await wc.requestShowMode(true)
        XCTAssertFalse(wc.isShowMode)
        XCTAssertFalse(wc.inspector.isLocked)
        XCTAssertEqual(wc.footer.modeSwitch.selectedSegment, 0)
        XCTAssertFalse(engine.sent.contains { isCommand($0) })
        XCTAssertFalse(wc.inspector.messageLabel.stringValue.isEmpty, "the field's message shows")
    }

    func testLockingDropsStaleTextAndShowsTheModelsText() throws {
        let wc = try typePendingName("Never sent")
        wc.setShowMode(true)  // bypasses the commit: the safety net in the inspector
        XCTAssertEqual(wc.inspector.nameField.stringValue, "Intro")
        XCTAssertFalse(engine.sent.contains { isCommand($0) })
    }

    func testQuitIdleInEditModeAsksNoConfirmation() async throws {
        try await quiet("1")
        alerts.saveChoices = [.dontSave]
        let quit = await quitApp()
        XCTAssertTrue(quit)
        XCTAssertFalse(alerts.log.contains("quitShowMode"))
        XCTAssertFalse(alerts.log.contains("quitPlaying"))
    }

    // MARK: Close

    func testCloseWhilePlayingCancelKeepsTheWindowAndAsksNothingElse() async throws {
        alerts.closePlaying = false
        let closed = await app.closeWorkspace("1")
        XCTAssertFalse(closed)
        XCTAssertEqual(alerts.log, ["closePlaying"])
        XCTAssertNotNil(app.windows["1"])
        XCTAssertEqual(app.windows["1"]?.window?.isVisible, true)
        XCTAssertTrue(closeMessages().isEmpty)
    }

    func testCloseWhilePlayingConfirmThenUnsavedPromptThenClose() async throws {
        alerts.saveChoices = [.dontSave]
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
        XCTAssertEqual(alerts.log, ["closePlaying", "unsaved:Demo"])
        XCTAssertEqual(alerts.closeNamed, ["Demo"], "the question names the workspace being closed")
        XCTAssertEqual(closeMessages().map(\.discard), [true])
        XCTAssertNil(app.windows["1"])
    }

    func testCleanIdleWorkspaceClosesWithoutPrompts() async throws {
        let second = try await addWorkspace()
        let closed = await app.closeWorkspace(second)
        XCTAssertTrue(closed)
        XCTAssertTrue(alerts.log.isEmpty)
        XCTAssertEqual(closeMessages().map(\.discard), [false])
        XCTAssertEqual(app.windows.count, 1)
    }

    func testUnsavedCancelKeepsWindow() async throws {
        let second = try await addWorkspace()
        await makeDirty(second)
        alerts.saveChoices = [.cancel]
        let closed = await app.closeWorkspace(second)
        XCTAssertFalse(closed)
        XCTAssertNotNil(app.windows[second])
        XCTAssertTrue(closeMessages().isEmpty)
    }

    // MARK: File > Save, Save As, Open Recent

    private func saveRequests() -> (save: Int, saveAs: [String]) {
        var paths: [String] = []
        var plain = 0
        for r in engine.sent {
            if case .request(_, .save) = r { plain += 1 }
            if case .request(_, .saveAs(let p)) = r { paths.append(p) }
        }
        return (plain, paths)
    }

    // MARK: Menu audit (every item present, named alike, off when it cannot act)

    private func allMenuItems() -> [NSMenuItem] {
        func flat(_ menu: NSMenu) -> [NSMenuItem] {
            menu.items.flatMap { [$0] + ($0.submenu.map(flat) ?? []) }
        }
        return flat(MainMenu.make().bar)
    }

    private func menuDelegate() -> AppDelegate {
        let delegate = AppDelegate()
        delegate.appController = app
        return delegate
    }

    /// Whether every item of the bar that acts through `action` is on (all must agree).
    private func isOn(_ action: Selector, _ delegate: AppDelegate, _ items: [NSMenuItem]) throws -> Bool {
        let own = items.filter { $0.action == action }
        XCTAssertFalse(own.isEmpty, NSStringFromSelector(action))
        let states = own.map { delegate.validateMenuItem($0) }
        XCTAssertEqual(Set(states).count, 1, "\(NSStringFromSelector(action)) items disagree")
        return states.first ?? false
    }

    /// Flow: app running, no workspace open (launcher only) -> items that need a workspace are off;
    /// New, Open, Open Recent, About, Preferences, Window > launcher and Help are on.
    func testMenusWithOnlyTheLauncherDisableWhatNeedsAWorkspace() async throws {
        _ = await app.session.close(doc: "1", discardChanges: true)
        await assertEventually { app.windows.isEmpty }
        keyDoc = nil
        let delegate = menuDelegate()
        let items = allMenuItems()
        let needWorkspace: [Selector] = [
            #selector(AppDelegate.saveWorkspace(_:)), #selector(AppDelegate.saveWorkspaceAs(_:)),
            #selector(AppDelegate.closeAllWorkspaces(_:)), #selector(AppDelegate.undoEdit(_:)),
            #selector(AppDelegate.redoEdit(_:)), #selector(AppDelegate.cutCues(_:)),
            #selector(AppDelegate.copyCues(_:)), #selector(AppDelegate.pasteCues(_:)),
            #selector(AppDelegate.deleteCues(_:)), #selector(AppDelegate.newCue(_:)),
            #selector(AppDelegate.renumberCues(_:)), #selector(AppDelegate.showFind(_:)),
            #selector(AppDelegate.enterShowMode(_:)), #selector(AppDelegate.showWorkspaceSettings(_:)),
            #selector(AppDelegate.showWorkspaceStatus(_:)), #selector(AppDelegate.loadToTime(_:)),
            #selector(AppDelegate.copyMediaIntoShowFolder(_:)), #selector(AppDelegate.showWorkspaceInFinder(_:)),
        ]
        for action in needWorkspace {
            XCTAssertFalse(try isOn(action, delegate, items), NSStringFromSelector(action))
        }
        let available: [Selector] = [
            #selector(AppDelegate.newWorkspace(_:)), #selector(AppDelegate.openWorkspace(_:)),
            #selector(AppDelegate.showAbout(_:)), #selector(AppDelegate.showLauncherWindow(_:)),
            #selector(AppDelegate.revealCrashReports(_:)), #selector(AppDelegate.newWorkspaceFromQlab(_:)),
        ]
        for action in available { XCTAssertTrue(try isOn(action, delegate, items), NSStringFromSelector(action)) }
        let preferences = try XCTUnwrap(items.first { $0.title == loc("menu.app.preferences") })
        XCTAssertTrue(delegate.validateMenuItem(preferences))
        let recent = NSMenu()
        MainMenu.fillRecent(recent, [URL(fileURLWithPath: "/Shows/A.openlab")])
        XCTAssertEqual(recent.items.first?.title, "A")
        XCTAssertEqual(recent.items.last?.action, #selector(AppDelegate.clearRecents(_:)))
        XCTAssertTrue(recent.items.allSatisfy { $0.isSeparatorItem || $0.isEnabled })
    }

    /// Flow: workspace open, nothing selected, engine ready -> Save is off until a change, on after one;
    /// Undo and Redo are named after the last edit and plain and off when there is none.
    func testSaveIsOffUntilAChangeAndUndoAndRedoAreNamedAfterTheLastEdit() async throws {
        keyDoc = "1"
        let delegate = menuDelegate()
        let items = allMenuItems()
        let save = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.saveWorkspace(_:)) })
        let saveAs = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.saveWorkspaceAs(_:)) })
        let undo = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.undoEdit(_:)) })
        let redo = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.redoEdit(_:)) })
        let store = try XCTUnwrap(app.session.stores["1"])
        let editor = try XCTUnwrap(app.undoController).editor
        func named(_ step: String, redo: Bool) -> String {
            String(format: loc(redo ? "menu.edit.redoNamed" : "menu.edit.undoNamed"), loc("undo.step.\(step)"))
        }

        // The rig's edit is unsaved: Save is on and Undo says what it would undo.
        XCTAssertTrue(delegate.validateMenuItem(save))
        XCTAssertTrue(delegate.validateMenuItem(undo))
        XCTAssertEqual(undo.title, named("edit_cue", redo: false))
        XCTAssertFalse(delegate.validateMenuItem(redo))
        XCTAssertEqual(redo.title, loc("menu.edit.redo"), "nothing to redo: plain title")

        // Saved: Save is off, Save As stays on.
        guard await app.saveWorkspace(store) else { return XCTFail("save") }
        await assertEventually { store.document?.dirty == false }
        XCTAssertFalse(delegate.validateMenuItem(save), "nothing changed since the save")
        XCTAssertTrue(delegate.validateMenuItem(saveAs))
        XCTAssertTrue(delegate.validateMenuItem(undo), "a saved edit can still be undone")

        // A new edit: Save is on again, and Undo names it.
        guard case .success = await store.send(command: .removeCue(fade)) else { return XCTFail("remove") }
        await assertEventually { store.document?.dirty == true && store.document?.undoName == "remove_cue" }
        XCTAssertTrue(delegate.validateMenuItem(save))
        _ = delegate.validateMenuItem(undo)
        XCTAssertEqual(undo.title, named("remove_cue", redo: false))

        // Undo, then Redo: the titles follow the step that moved.
        await editor.undo()
        await assertEventually { store.document?.canRedo == true }
        _ = delegate.validateMenuItem(undo)
        XCTAssertEqual(undo.title, named("edit_cue", redo: false), "the step before it")
        XCTAssertTrue(delegate.validateMenuItem(redo))
        XCTAssertEqual(redo.title, named("remove_cue", redo: true))
        await editor.redo()
        await assertEventually { store.document?.canRedo == false }
        XCTAssertFalse(delegate.validateMenuItem(redo))
        XCTAssertEqual(redo.title, loc("menu.edit.redo"))
        _ = delegate.validateMenuItem(undo)
        XCTAssertEqual(undo.title, named("remove_cue", redo: false))

        // Back to the start of the history: nothing to undo, plain and off.
        await editor.undo()
        await editor.undo()
        await assertEventually { store.document?.canUndo == false }
        XCTAssertFalse(delegate.validateMenuItem(undo))
        XCTAssertEqual(undo.title, loc("menu.edit.undo"))

        // A workspace never saved has a file to make, so Save is on even before a change.
        let second = try await addWorkspace()
        keyDoc = second
        XCTAssertNil(app.session.stores[second]?.document?.path)
        XCTAssertTrue(delegate.validateMenuItem(save), "Save asks where to put a new workspace")
        XCTAssertFalse(delegate.validateMenuItem(undo))
        XCTAssertEqual(undo.title, loc("menu.edit.undo"))
    }

    /// A key of a greyed menu item is taken, so pressing it does nothing and the system does not beep.
    func testTheKeyOfAGreyedMenuItemIsTakenAndNothingBeeps() async throws {
        keyDoc = "1"
        let saved = NSApp.mainMenu
        NSApp.mainMenu = MainMenu.make().bar
        defer { NSApp.mainMenu = saved }
        let delegate = menuDelegate()
        app.isDisabledMenuChord = { delegate.menuItemIsOff(for: $0) }
        // The delegate and the app hold each other through this closure: let go of it.
        defer { app.isDisabledMenuChord = nil }
        let store = try XCTUnwrap(app.session.stores["1"])
        let cmdS = try keyDown("s", .command, code: 1)
        XCTAssertTrue(app.handleKeyDown(cmdS) === cmdS, "unsaved changes: Save is on and the menu takes the key")
        guard await app.saveWorkspace(store) else { return XCTFail("save") }
        await assertEventually { store.document?.dirty == false }
        XCTAssertNil(app.handleKeyDown(cmdS), "nothing to save: the key is taken, no beep")
        app.frontController?.cueList.outlineView.deselectAll(nil)
        let cmdR = try keyDown("r", .command, code: 15)
        XCTAssertNil(app.handleKeyDown(cmdR), "Renumber needs a selection")
        app.frontController?.cueList.selectAsUser([intro])
        XCTAssertTrue(app.handleKeyDown(cmdR) === cmdR)
        // A panel or sheet keeps its own keys.
        let panel = NSPanel()
        defer { panel.close() }
        app.keyWindow = { panel }
        app.frontController?.cueList.outlineView.deselectAll(nil)
        XCTAssertTrue(app.handleKeyDown(cmdR) === cmdR)
    }

    /// Flow: a cue selected -> cue items are on only when they can act; with nothing selected the ones
    /// that act on the selection are off.
    func testACueSelectedEnablesItsItemsOnlyWhenTheyCanAct() async throws {
        keyDoc = "1"
        let delegate = menuDelegate()
        let items = allMenuItems()
        let list = try XCTUnwrap(app.windows["1"]).cueList
        let onSelection: [Selector] = [
            #selector(AppDelegate.renumberCues(_:)), #selector(AppDelegate.deleteCues(_:)),
            #selector(AppDelegate.deleteNumbers(_:)), #selector(AppDelegate.cutCues(_:)),
            #selector(AppDelegate.copyCues(_:)), #selector(AppDelegate.moveCuesUp(_:)),
            #selector(AppDelegate.moveCuesDown(_:)),
        ]
        list.outlineView.deselectAll(nil)
        XCTAssertTrue(list.selectedIDs().isEmpty)
        for action in onSelection { XCTAssertFalse(try isOn(action, delegate, items), "none: \(action)") }
        XCTAssertTrue(try isOn(#selector(AppDelegate.newCue(_:)), delegate, items), "New needs no selection")
        XCTAssertTrue(try isOn(#selector(AppDelegate.showFind(_:)), delegate, items))
        list.selectAsUser([intro])
        for action in onSelection { XCTAssertTrue(try isOn(action, delegate, items), "one: \(action)") }
        list.selectAsUser([fade])
        XCTAssertFalse(try isOn(#selector(AppDelegate.revealTargetFile(_:)), delegate, items), "a Fade has no file")
    }

    /// Flow: a cue playing, then paused -> Pause is on while it plays and Resume while it is paused (as
    /// the sidebar's buttons); Stop and Panic need a live cue; back to idle they revert.
    func testPauseAndResumeFollowAPlayingCueAndStopAndPanicNeedALiveOne() async throws {
        keyDoc = "1"
        let store = try XCTUnwrap(app.session.stores["1"])
        let wc = try XCTUnwrap(app.windows["1"])
        wc.cueList.selectAsUser([intro])
        func on(_ command: TransportCommand) throws -> Bool {
            let selected = wc.cueList.selectedIDs()
            switch command {
            case .pauseAll: return store.anyPlaying()
            case .resumeAll: return store.anyPaused()
            case .stopAll: return store.anyActive()
            case .pauseResumeSelected: return store.anyPlaying(in: selected) || store.anyPaused(in: selected)
            case .stopSelected, .panicSelected: return store.anyActive(in: selected)
            case .panic: return !app.allWindows.isEmpty
            default: return app.canPerform(command)
            }
        }
        func buttons() -> (pause: Bool, resume: Bool) {
            let sidebar = wc.sidebar.transportButtons
            return (sidebar[AX.transportPause]?.isEnabled ?? false, sidebar[AX.transportResume]?.isEnabled ?? false)
        }
        XCTAssertEqual(state(intro), .running)
        XCTAssertTrue(try on(.pauseAll))
        XCTAssertFalse(try on(.resumeAll))
        XCTAssertTrue(try on(.pauseResumeSelected))
        XCTAssertTrue(try on(.stopAll))
        XCTAssertTrue(try on(.stopSelected))
        XCTAssertTrue(try on(.panicSelected))
        XCTAssertTrue(try on(.panic))
        XCTAssertEqual(buttons().pause, true, "the sidebar agrees")
        XCTAssertEqual(buttons().resume, false)

        guard case .success = await store.transport(.pauseAll) else { return XCTFail("pause all") }
        try await advance()
        await assertEventually { self.state(self.intro) == .paused }
        XCTAssertFalse(try on(.pauseAll), "nothing left to pause")
        XCTAssertTrue(try on(.resumeAll), "Resume takes Pause's place")
        XCTAssertTrue(try on(.pauseResumeSelected))
        XCTAssertTrue(try on(.stopSelected), "a paused cue is live")
        XCTAssertEqual(buttons().pause, false)
        XCTAssertEqual(buttons().resume, true)

        guard case .success = await store.transport(.stopAll) else { return XCTFail("stop all") }
        try await advance()
        await assertEventually { self.state(self.intro)?.isActive == false }
        XCTAssertFalse(try on(.pauseAll))
        XCTAssertFalse(try on(.resumeAll))
        XCTAssertFalse(try on(.stopAll), "reverted")
        XCTAssertFalse(try on(.stopSelected))
        XCTAssertFalse(try on(.panicSelected))
        XCTAssertFalse(try on(.pauseResumeSelected))
        XCTAssertTrue(try on(.panic), "Panic stays on while a workspace is open")
        XCTAssertTrue(try on(.go))
        XCTAssertEqual(buttons().resume, false)
    }

    /// Flow: Show Mode on -> editing items are off, playback items stay on; Show Mode off restores them.
    func testShowModeTurnsEditingItemsOffAndLeavesPlaybackOnAndEditModeRestoresThem() async throws {
        keyDoc = "1"
        let delegate = menuDelegate()
        let items = allMenuItems()
        let wc = try XCTUnwrap(app.windows["1"])
        wc.cueList.selectAsUser([intro])
        let editing: [Selector] = [
            #selector(AppDelegate.newCue(_:)), #selector(AppDelegate.deleteCues(_:)),
            #selector(AppDelegate.pasteCues(_:)), #selector(AppDelegate.renumberCues(_:)),
            #selector(AppDelegate.deleteNumbers(_:)), #selector(AppDelegate.cutCues(_:)),
            #selector(AppDelegate.moveCuesUp(_:)),
        ]
        let playback: [TransportCommand] = [.go, .stopAll, .panic, .pauseAll, .resetAll]
        for action in editing { XCTAssertTrue(try isOn(action, delegate, items), "Edit Mode: \(action)") }
        wc.setShowMode(true)
        for action in editing { XCTAssertFalse(try isOn(action, delegate, items), "Show Mode: \(action)") }
        XCTAssertFalse(try isOn(#selector(AppDelegate.pasteCueProperties(_:)), delegate, items))
        for command in playback { XCTAssertTrue(app.canPerform(command), "Show Mode: \(command)") }
        XCTAssertTrue(try isOn(#selector(AppDelegate.selectNextCue(_:)), delegate, items))
        XCTAssertTrue(wc.cueToolbar.isLocked, "the toolbar's buttons agree with New Cue")
        wc.setShowMode(false)
        for action in editing { XCTAssertTrue(try isOn(action, delegate, items), "restored: \(action)") }
        XCTAssertFalse(wc.cueToolbar.isLocked)
    }

    /// Flow: editing text in a field -> Cut, Copy, Paste and Undo act on the text; the cue commands whose
    /// keys clash are off until the field is left.
    func testATextFieldInFocusTakesTheEditItemsAndGivesBackDeleteReturnAndSpace() async throws {
        keyDoc = "1"
        let delegate = menuDelegate()
        let items = allMenuItems()
        let wc = try XCTUnwrap(app.windows["1"])
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }
        let list = wc.cueList
        list.selectAsUser([intro])
        XCTAssertTrue(try isOn(#selector(AppDelegate.deleteCues(_:)), delegate, items), "the list has the keys")
        XCTAssertTrue(list.beginCellEdit(intro, column: "name"))
        app.isTextEditing = { (window.firstResponder as? NSText)?.isEditable == true }
        XCTAssertNotNil(window.firstResponder as? NSText, "a field editor has the focus")
        for action in [
            #selector(AppDelegate.cutCues(_:)), #selector(AppDelegate.copyCues(_:)),
            #selector(AppDelegate.pasteCues(_:)), #selector(AppDelegate.undoEdit(_:)),
        ] {
            XCTAssertTrue(try isOn(action, delegate, items), "text: \(action)")
        }
        for action in [
            #selector(AppDelegate.deleteCues(_:)), #selector(AppDelegate.deleteNumbers(_:)),
            #selector(AppDelegate.selectNextCue(_:)), #selector(AppDelegate.jumpToTargets(_:)),
        ] {
            XCTAssertFalse(try isOn(action, delegate, items), "text: \(action)")
        }
        window.endEditing(for: nil)
        window.makeFirstResponder(list.outlineView)
        XCTAssertTrue(try isOn(#selector(AppDelegate.deleteCues(_:)), delegate, items), "the field was left")
    }

    /// Flow: several cues, or a group, selected -> items that need one cue are off; the others act on all.
    func testSeveralCuesSelectedTurnOffWhatNeedsOneAndKeepWhatActsOnMany() async throws {
        keyDoc = "1"
        let delegate = menuDelegate()
        let items = allMenuItems()
        let list = try XCTUnwrap(app.windows["1"]).cueList
        list.selectAsUser([intro, fade])
        XCTAssertFalse(try isOn(#selector(AppDelegate.revealTargetFile(_:)), delegate, items), "two cues, no one file")
        for action in [
            #selector(AppDelegate.renumberCues(_:)), #selector(AppDelegate.deleteCues(_:)),
            #selector(AppDelegate.copyCues(_:)), #selector(AppDelegate.moveCuesUp(_:)),
            #selector(AppDelegate.deleteNumbers(_:)),
        ] {
            XCTAssertTrue(try isOn(action, delegate, items), "many: \(action)")
        }
        XCTAssertEqual(list.selectedIDs().count, 2)

        // A group and its child, nothing in it playing: no one file; the edits act on all; Stop, Panic
        // and Pause of the selection have nothing live. With Intro (playing) added to the group, they act.
        let (group, child, _) = try await addPreviewGroup()
        list.selectAsUser([group, child])
        XCTAssertEqual(Set(list.selectedIDs()), [group, child])
        XCTAssertFalse(try isOn(#selector(AppDelegate.revealTargetFile(_:)), delegate, items), "a group, no one file")
        for action in [#selector(AppDelegate.deleteCues(_:)), #selector(AppDelegate.copyCues(_:))] {
            XCTAssertTrue(try isOn(action, delegate, items), "group: \(action)")
        }
        list.selectAsUser([group, intro])
    }

    /// Flow: unsaved changes and Close -> closing asks to save; the menu's Close and the window's close
    /// button do the same.
    func testCloseFromTheMenuAndTheCloseButtonAskTheSameQuestion() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let window = try XCTUnwrap(wc.window)
        let close = try XCTUnwrap(allMenuItems().first { $0.action == #selector(NSWindow.performClose(_:)) })
        XCTAssertEqual(close.keyEquivalent, "w")
        alerts.closePlaying = true
        alerts.saveChoices = [.cancel, .cancel]
        // The menu item's action, as AppKit sends it to the key window.
        window.performClose(close)
        await assertEventually { self.alerts.log.contains { $0.hasPrefix("unsaved:") } }
        let viaMenu = alerts.log
        XCTAssertEqual(viaMenu, ["closePlaying", "unsaved:Demo"])
        XCTAssertNotNil(app.windows["1"], "Cancel keeps the workspace")
        window.standardWindowButton(.closeButton)?.performClick(nil)
        await assertEventually { self.alerts.log.count == viaMenu.count * 2 }
        XCTAssertEqual(Array(alerts.log.suffix(viaMenu.count)), viaMenu, "the button asks what the menu asked")
        XCTAssertNotNil(app.windows["1"])
    }

    func testSaveAndSaveAsNeedAFrontWorkspaceAndWorkInShowMode() async throws {
        keyDoc = nil
        XCTAssertFalse(app.canSaveFront)
        keyDoc = "1"
        XCTAssertTrue(app.canSaveFront)
        app.windows["1"]?.setShowMode(true)
        XCTAssertTrue(app.canSaveFront, "saving is allowed in Show Mode")
        let file = try XCTUnwrap(MainMenu.make().bar.items.compactMap(\.submenu).first { $0.title == loc("menu.file") })
        let save = try XCTUnwrap(file.items.first { $0.action == #selector(AppDelegate.saveWorkspace(_:)) })
        let saveAs = try XCTUnwrap(file.items.first { $0.action == #selector(AppDelegate.saveWorkspaceAs(_:)) })
        XCTAssertEqual(save.keyEquivalent, "s")
        XCTAssertEqual(save.keyEquivalentModifierMask, [.command])
        XCTAssertEqual(saveAs.keyEquivalent, "S")
    }

    func testSaveUsesTheStoresSavePathAndSaveAsAsksForAPath() async throws {
        let store = try XCTUnwrap(app.session.stores["1"])
        keyDoc = "1"
        let ok = await app.saveWorkspace(store)
        XCTAssertTrue(ok)
        XCTAssertEqual(saveRequests().save, 1)
        XCTAssertTrue(saveRequests().saveAs.isEmpty)

        saveURL = nil  // Save As cancelled in the panel: nothing is sent
        let cancelled = await app.saveWorkspace(store, asNew: true)
        XCTAssertFalse(cancelled)
        XCTAssertEqual(saveRequests().save, 1)

        saveURL = savePath("Copy")
        let saved = await app.saveWorkspace(store, asNew: true)
        XCTAssertTrue(saved)
        XCTAssertEqual(saveRequests().saveAs, [savePath("Copy").path])
        XCTAssertTrue(FileManager.default.fileExists(atPath: savePath("Copy").path), "the engine wrote it")
        XCTAssertEqual(recents, [saveURL])
    }

    func testSaveOfAnUntitledWorkspaceShowsTheSavePanel() async throws {
        let second = try await addWorkspace()
        let store = try XCTUnwrap(app.session.stores[second])
        saveURL = savePath("Fresh")
        let ok = await app.saveWorkspace(store)
        XCTAssertTrue(ok)
        XCTAssertEqual(saveRequests().saveAs, [savePath("Fresh").path])
        await assertEventually { store.document?.path == self.savePath("Fresh").path }
    }

    /// Flow: a workspace saved as "frozen" is titled "frozen — <list>", and opened again from the file
    /// it is titled the same, not by the name stored inside the show ("Untitled").
    func testTheWindowTitleFollowsTheFilesNameAfterSaveAsAndOnReopen() async throws {
        let second = try await addWorkspace()
        let store = try XCTUnwrap(app.session.stores[second])
        XCTAssertEqual(try XCTUnwrap(app.windows[second]).window?.title, "Untitled \u{2014} Main Cue List")
        saveURL = savePath("frozen")
        let ok = await app.saveWorkspace(store, asNew: true)
        XCTAssertTrue(ok)
        await assertEventually("Save As renames the window") {
            app.windows[second]?.window?.title == "frozen \u{2014} Main Cue List"
        }
        let closed = await app.closeWorkspace(second)
        XCTAssertTrue(closed)
        await app.openWorkspace(url: savePath("frozen"))
        await assertEventually("the reopened file's window") {
            app.windows.values.contains { $0.window?.title == "frozen \u{2014} Main Cue List" }
        }
        XCTAssertEqual(app.windows.values.compactMap { $0.window?.title }.filter { $0.hasPrefix("frozen") }.count, 1)
        let info = try XCTUnwrap(app.session.workspaces.first { $0.path == savePath("frozen").path })
        XCTAssertEqual(info.name, "frozen")
    }

    func testRecentsHideWorkspacesWhoseFileIsGone() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: dir) }
        let here = dir.appendingPathComponent("Here.openlab")
        try Data().write(to: here)
        recents = [dir.appendingPathComponent("Gone.openlab"), here]
        app.recentExists = { FileManager.default.fileExists(atPath: $0.path) }
        XCTAssertEqual(app.existingRecentURLs(), [here])
    }

    func testOpenRecentMenuListsTheRecentWorkspacesAndClearForgetsThem() throws {
        let menu = NSMenu()
        MainMenu.fillRecent(menu, [])
        XCTAssertEqual(menu.items.first?.title, loc("menu.file.openRecent.none"))
        XCTAssertFalse(menu.items[0].isEnabled)
        XCTAssertFalse(menu.items.last?.isEnabled ?? true, "the clear item is off with nothing to clear")
        let urls = [URL(fileURLWithPath: "/Shows/A.openlab"), URL(fileURLWithPath: "/Shows/B.openlab")]
        MainMenu.fillRecent(menu, urls)
        XCTAssertEqual(menu.items.prefix(2).map(\.title), ["A", "B"])
        XCTAssertEqual(menu.items[1].representedObject as? URL, urls[1])
        XCTAssertEqual(menu.items.last?.action, #selector(AppDelegate.clearRecents(_:)))
        var cleared = 0
        app.forgetRecents = { cleared += 1 }
        app.clearRecents()
        XCTAssertEqual(cleared, 1)
    }

    func testUnsavedSaveSavesThenClosesWithoutDiscard() async throws {
        alerts.closePlaying = true
        alerts.saveChoices = [.save]  // doc 1 has a path: plain save
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
        XCTAssertEqual(engine.requestCount { if case .save = $0 { return true } else { return false } }, 1)
        XCTAssertEqual(closeMessages().map(\.discard), [false])
    }

    func testSaveOfUntitledAsksForAPathNotesItAndCancelledPanelAbortsClose() async throws {
        let second = try await addWorkspace()
        await makeDirty(second)
        alerts.saveChoices = [.save]
        saveURL = nil
        let aborted = await app.closeWorkspace(second)
        XCTAssertFalse(aborted)
        XCTAssertNotNil(app.windows[second])

        alerts.saveChoices = [.save]
        saveURL = savePath("New")
        let closed = await app.closeWorkspace(second)
        XCTAssertTrue(closed)
        XCTAssertEqual(recents, [saveURL])
        let saveAs = engine.requestCount {
            if case .saveAs(let p) = $0 { return p == self.savePath("New").path } else { return false }
        }
        XCTAssertEqual(saveAs, 1)
    }

    func testClosingTheLastWorkspaceShowsTheLauncher() async throws {
        alerts.saveChoices = [.dontSave]
        recents = [URL(fileURLWithPath: "/Shows/Hamlet.openlab")]
        XCTAssertFalse(app.launcher.window?.isVisible ?? true)
        _ = await app.closeWorkspace("1")
        XCTAssertTrue(app.windows.isEmpty)
        XCTAssertEqual(app.launcher.window?.isVisible, true)
        let root = try XCTUnwrap(app.launcher.window?.contentView)
        XCTAssertNotNil(find(root, AX.launcherNew))
        XCTAssertNotNil(find(root, AX.launcherOpen))
        XCTAssertEqual(app.launcher.recents.map(\.name), ["Hamlet"])
    }

    func testReopenWithNoWindowsShowsLauncherAndWithWindowsDoesNot() async throws {
        app.reopen()
        XCTAssertFalse(app.launcher.window?.isVisible ?? true)

        alerts.saveChoices = [.dontSave]
        _ = await app.closeWorkspace("1")
        app.launcher.window?.orderOut(nil)
        app.reopen()
        XCTAssertEqual(app.launcher.window?.isVisible, true)
    }

    func testDockReopenGoesThroughTheDelegate() async throws {
        let delegate = AppDelegate()
        XCTAssertFalse(delegate.applicationShouldTerminateAfterLastWindowClosed(NSApp))
        let controller = delegate.appController
        controller.closeAllWindows()
        _ = delegate.applicationShouldHandleReopen(NSApp, hasVisibleWindows: false)
        XCTAssertEqual(controller.launcher.window?.isVisible, true)
        controller.closeAllWindows()
    }

    /// Checklist A3: the app menu's item that opens the settings reads "openLab Preferences…".
    func testTheAppMenuPreferencesItemReadsOpenLabPreferences() throws {
        let items = try XCTUnwrap(MainMenu.make().bar.items.first?.submenu?.items)
        let item = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.showPreferences(_:)) })
        XCTAssertEqual(item.title, "openLab Preferences…")
    }

    /// The colour a transport button draws at its left edge, mid-height (inside its plate, clear of the
    /// picture), read from its own drawing.
    private func plate(_ button: NSButton) throws -> NSColor {
        button.layoutSubtreeIfNeeded()
        let rep = try XCTUnwrap(button.bitmapImageRepForCachingDisplay(in: button.bounds))
        button.cacheDisplay(in: button.bounds, to: rep)
        return try XCTUnwrap(rep.colorAt(x: 6, y: rep.pixelsHigh / 2)?.usingColorSpace(.sRGB))
    }

    /// Checklist A5: nothing playing → Pause and Resume are greyed; a cue plays → Pause is on with a
    /// yellow plate; Pause → Resume is on with a green plate and Pause is off again; Resume → back to
    /// playing. Nothing left playing → both greyed again.
    func testTheSidebarPauseAndResumeButtonsFollowWhatPlaysAndIsPaused() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let store = wc.store
        let strip = wc.sidebar.transportButtons
        let pause = try XCTUnwrap(strip[AX.transportPause] as? TransportButton)
        let resume = try XCTUnwrap(strip[AX.transportResume] as? TransportButton)
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        // The demo show's intro cue is playing.
        XCTAssertTrue(pause.isEnabled)
        XCTAssertFalse(resume.isEnabled)
        let yellow = try plate(pause)
        XCTAssertGreaterThan(yellow.redComponent, 0.6, "yellow: \(yellow)")
        XCTAssertGreaterThan(yellow.greenComponent, 0.45)
        XCTAssertLessThan(yellow.blueComponent, 0.35)
        XCTAssertNil(resume.plate)
        pause.performClick(nil)
        await assertEventually("the cue is held") {
            try? await self.real.advance(seconds: 0.05)
            return store.cueStates[self.intro]?.state == .paused
        }
        XCTAssertFalse(pause.isEnabled, "nothing left to pause")
        XCTAssertTrue(resume.isEnabled)
        let green = try plate(resume)
        XCTAssertGreaterThan(green.greenComponent, green.redComponent + 0.2, "green: \(green)")
        XCTAssertGreaterThan(green.greenComponent, green.blueComponent + 0.2)
        XCTAssertNil(pause.plate)
        resume.performClick(nil)
        await assertEventually("the cue plays again") {
            try? await self.real.advance(seconds: 0.05)
            return store.cueStates[self.intro]?.state == .running
        }
        XCTAssertTrue(pause.isEnabled)
        XCTAssertFalse(resume.isEnabled)
        _ = await store.transport(.stopAll)
        await assertEventually("nothing plays") {
            try? await self.real.advance(seconds: 0.05)
            return !store.cueStates.values.contains { $0.state.isActive }
        }
        XCTAssertFalse(pause.isEnabled)
        XCTAssertFalse(resume.isEnabled)
        XCTAssertNil(pause.plate)
        XCTAssertNil(resume.plate)
    }

    /// Checklist A1: Open Workspace's panel (any open or save panel, any alert) is up → Command-Q → it
    /// closes and the quit goes on; the app is never left waiting. The quit walk is queued on the main
    /// queue, which a modal run started from a task on it never serves, so the delegate ends the modal
    /// first and asks to quit again once it has returned. The guard timer is a deadline, not a wait: it
    /// ends the modal if the quit left it up.
    func testQuitWithAPanelOpenClosesItAndQuitsInsteadOfHanging() async throws {
        let delegate = AppDelegate()
        delegate.appController = app
        var asked = 0
        delegate.terminateAgain = { asked += 1 }
        func alert() -> NSAlert {
            let alert = NSAlert()
            alert.messageText = "Question"
            alert.addButton(withTitle: "OK")
            return alert
        }
        let modals: [(String, @MainActor () -> NSApplication.ModalResponse)] = [
            ("open panel", { StandBack.runModal(NSOpenPanel()) }),
            ("save panel", { StandBack.runModal(NSSavePanel()) }),
            ("alert", { StandBack.runModal(alert()) }),
        ]
        for (what, run) in modals {
            asked = 0
            final class Seen: @unchecked Sendable {
                var reply: NSApplication.TerminateReply?
                var hung = false
                nonisolated(unsafe) var delegate: AppDelegate?
            }
            let seen = Seen()
            seen.delegate = delegate
            let quit = Timer(timeInterval: 0, repeats: false) { _ in
                MainActor.assumeIsolated { seen.reply = seen.delegate?.applicationShouldTerminate(NSApp) }
            }
            let deadline = Timer(timeInterval: 10, repeats: false) { _ in
                MainActor.assumeIsolated {
                    seen.hung = true
                    NSApp.stopModal()
                }
            }
            for timer in [quit, deadline] {
                RunLoop.main.add(timer, forMode: .common)
                RunLoop.main.add(timer, forMode: .modalPanel)
            }
            let answer = run()
            deadline.invalidate()
            XCTAssertFalse(seen.hung, "\(what): the quit left the modal up")
            XCTAssertEqual(answer, .abort, "\(what) is ended as the quit's own")
            XCTAssertEqual(seen.reply, .terminateCancel, "\(what): this ask is cancelled, the next one quits")
            await assertEventually("\(what): the quit is asked again") { asked == 1 }
            XCTAssertNil(NSApp.modalWindow)
            XCTAssertFalse(StandBack.shared.isAsking)
        }
    }

    /// Modals nested (the import's notes window, then its Save panel) and Command-Q pressed twice: each
    /// modal is ended in turn, and the quit is asked again once, after the last one has returned.
    func testQuitWithNestedModalsEndsEachInTurnAndAsksOnce() async throws {
        let delegate = AppDelegate()
        delegate.appController = app
        var asked = 0
        var modalLeftWhenAsked = false
        delegate.terminateAgain = {
            asked += 1
            modalLeftWhenAsked = modalLeftWhenAsked || NSApp.modalWindow != nil
        }
        final class Seen: @unchecked Sendable {
            var replies: [NSApplication.TerminateReply] = []
            var inner: NSApplication.ModalResponse?
            var hung = false
            nonisolated(unsafe) var delegate: AppDelegate?
        }
        let seen = Seen()
        seen.delegate = delegate
        let notes = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 100), styleMask: [.titled], backing: .buffered,
            defer: false)
        notes.isReleasedWhenClosed = false
        addTeardownBlock { @MainActor in notes.close() }
        @discardableResult
        func on(_ delay: TimeInterval, _ work: @escaping @MainActor () -> Void) -> Timer {
            let timer = Timer(timeInterval: delay, repeats: false) { _ in MainActor.assumeIsolated { work() } }
            RunLoop.main.add(timer, forMode: .common)
            RunLoop.main.add(timer, forMode: .modalPanel)
            return timer
        }
        on(0) { seen.inner = StandBack.runModal(NSSavePanel()) }
        on(0.2) {
            for _ in 0..<2 {
                if let reply = seen.delegate?.applicationShouldTerminate(NSApp) { seen.replies.append(reply) }
            }
        }
        let deadline = on(10) {
            seen.hung = true
            NSApp.stopModal()
        }
        let outer = StandBack.runModal(notes)
        deadline.invalidate()  // it holds the delegate, and with it the app's windows
        XCTAssertFalse(seen.hung, "a modal was left up")
        XCTAssertEqual(outer, .abort)
        XCTAssertEqual(seen.inner, .abort)
        XCTAssertEqual(seen.replies, [.terminateCancel, .terminateCancel], "neither ask quits by itself")
        await assertEventually("the quit is asked again") { asked >= 1 }
        for _ in 0..<5 { try await real.advance(seconds: 0.05) }  // a second, wrongly queued ask would show
        XCTAssertEqual(asked, 1, "one quit, not one per Command-Q")
        XCTAssertFalse(modalLeftWhenAsked, "asked only once no modal is left")
        XCTAssertNil(NSApp.modalWindow)
    }

    // MARK: Launcher flows

    private func click(_ id: String) throws {
        let root = try XCTUnwrap(app.launcher.window?.contentView)
        let button = try XCTUnwrap(find(root, id) as? NSButton, id)
        button.performClick(nil)
    }

    /// Makes the recents seams behave like the system's list: newest first, one forgotten at a time.
    private func newestFirstRecents() {
        app.noteRecent = { [unowned self] url in
            recents.removeAll { $0 == url }
            recents.insert(url, at: 0)
        }
        app.forgetRecents = { [unowned self] in recents = [] }
    }

    /// Checklist: Launcher showing → double-click (or select and press Return on) a recent show → it
    /// opens in a workspace window and the launcher closes; the recents list now has that show first.
    func testDoubleClickOrReturnOnARecentShowOpensItAndMovesItToTheTopOfTheList() async throws {
        newestFirstRecents()
        let a = try showFile("Alpha")
        let b = try showFile("Beta")
        recents = [a, b]
        app.showLauncher()
        XCTAssertEqual(app.launcher.recents.map(\.name), ["Alpha", "Beta"])
        XCTAssertEqual(app.launcher.selectedRow, 0, "the newest is selected, so Return opens it")
        // Return in the list, as typed.
        let table = app.launcher.recentsTable
        app.launcher.select(row: 1)
        let ret = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36))
        table.keyDown(with: ret)
        await assertEventually { app.windows.values.contains { $0.window?.title.hasPrefix("Beta") == true } }
        await assertEventually { !(app.launcher.window?.isVisible ?? true) }
        // The show is noted as recent once its open returns, just after its window appears.
        await assertEventually("Beta is now first") { self.recents.first == b }
        // A double-click on a row: the table's own action.
        app.showLauncher()
        XCTAssertEqual(app.launcher.recents.map(\.name), ["Beta", "Alpha"])
        let before = app.windows.count
        app.launcher.select(row: 1)
        let action = try XCTUnwrap(table.doubleAction)
        _ = table.target?.perform(action)
        // clickedRow is -1 without a real click: nothing opens on a stray action.
        await settle()
        XCTAssertEqual(app.windows.count, before)
        app.launcher.openSelected()
        await assertEventually { app.windows.count == before + 1 }
        await assertEventually("Alpha is now first") { self.recents.first == a }
    }

    /// The launcher comes up while the engine starts (its list disabled), is ready later, and Return
    /// typed into the window then opens the selected show: the list must hold the keys by then.
    func testReturnSentThroughTheWindowAfterTheEngineBecomesReadyOpensTheSelectedRecent() async throws {
        newestFirstRecents()
        let a = try showFile("Alpha")
        recents = [a]
        app.launcher.apply(state: .starting)
        app.showLauncher()
        app.launcher.apply(state: .ready)
        let window = try XCTUnwrap(app.launcher.window)
        XCTAssertTrue(window.firstResponder === app.launcher.recentsTable, "the list holds the keys")
        let ret = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil,
                characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36))
        window.sendEvent(ret)
        await assertEventually { app.windows.values.contains { $0.window?.title.hasPrefix("Alpha") == true } }
        await assertEventually { !(app.launcher.window?.isVisible ?? true) }
    }

    /// Checklist: Launcher showing → click New → an untitled workspace opens and the launcher closes;
    /// click Open → the standard open panel appears, choosing a show opens it, Cancel leaves the
    /// launcher as it was.
    func testNewOpensAnUntitledWorkspaceAndOpenAsksForAFileAndCancelLeavesTheLauncher() async throws {
        let a = try showFile("Opened")
        let before = app.windows.count
        app.showLauncher()
        // Open: Cancel leaves the launcher as it was.
        openURL = nil
        var panels = 0
        app.pickOpenURL = { [unowned self] in
            panels += 1
            return openURL
        }
        try click(AX.launcherOpen)
        await settle()
        XCTAssertEqual(panels, 1)
        XCTAssertEqual(app.launcher.window?.isVisible, true)
        XCTAssertEqual(app.windows.count, before)
        // Open: a show chosen opens it.
        openURL = a
        try click(AX.launcherOpen)
        await assertEventually { app.windows.count == before + 1 }
        await assertEventually { !(app.launcher.window?.isVisible ?? true) }
        // New: an untitled workspace.
        app.showLauncher()
        try click(AX.launcherNew)
        await assertEventually { app.windows.count == before + 2 }
        await assertEventually { !(app.launcher.window?.isVisible ?? true) }
        await assertEventually("the untitled workspace is listed") {
            app.session.workspaces.contains { $0.path == nil }
        }
    }

    private func recentsMenuFor(row: Int) throws -> NSMenu? {
        let table = app.launcher.recentsTable
        table.layoutSubtreeIfNeeded()
        let rect = table.convert(table.rect(ofRow: row), to: nil)
        let event = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .rightMouseDown, location: NSPoint(x: rect.midX, y: rect.midY), modifierFlags: [], timestamp: 0,
                windowNumber: app.launcher.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
        return table.menu(for: event)
    }

    /// Checklist: A recent workspace whose file is missing (moved or deleted) is not shown, in the
    /// launcher or in File > Open Recent; once the file is back it shows again.
    func testAMissingRecentIsNotShownAnywhereAndShowsAgainOnceTheFileIsBack() async throws {
        newestFirstRecents()
        let good = try showFile("Present")
        let gone = URL(fileURLWithPath: "/Shows/Moved Away.openlab")
        let other = try showFile("Other")
        recents = [gone, good, other]
        app.recentExists = { $0 != gone }
        app.showLauncher()
        XCTAssertEqual(app.launcher.recents.map(\.name), ["Present", "Other"])
        XCTAssertEqual(app.existingRecentURLs(), [good, other])
        // The system list drops the deleted file; the launcher keeps it hidden.
        recents = [good, other]
        app.showLauncher()
        XCTAssertEqual(app.launcher.recents.map(\.name), ["Present", "Other"])
        // The file is back.
        app.recentExists = { _ in true }
        app.showLauncher()
        XCTAssertEqual(app.launcher.recents.map(\.name), ["Present", "Other", "Moved Away"])
        XCTAssertEqual(app.existingRecentURLs(), [good, other, gone], "Open Recent lists it again too")
    }

    /// Checklist: Several recents -> File > Open Recent ends with a separator and the clear item -> choose
    /// it -> Open Recent is empty (the clear item off) and the launcher list is empty with its
    /// empty-state text; still empty after a relaunch (the stored lists read again).
    func testOpenRecentClearEmptiesOpenRecentAndTheLauncherAndStaysEmpty() throws {
        newestFirstRecents()
        recents = [try showFile("Alpha"), try showFile("Beta")]
        app.showLauncher()
        XCTAssertEqual(app.launcher.recents.count, 2)
        let menu = NSMenu()
        MainMenu.fillRecent(menu, app.existingRecentURLs())
        XCTAssertTrue(menu.items[menu.items.count - 2].isSeparatorItem)
        let clear = try XCTUnwrap(menu.items.last)
        XCTAssertEqual(clear.title, loc("menu.file.openRecent.clear"))
        XCTAssertEqual(clear.title, "Clear Recent Workspaces")
        let delegate = menuDelegate()
        XCTAssertTrue(delegate.validateMenuItem(clear), "on with recents listed")
        app.clearRecents()
        XCTAssertFalse(delegate.validateMenuItem(clear), "off once nothing is listed")
        XCTAssertEqual(app.existingRecentURLs(), [])
        MainMenu.fillRecent(menu, app.existingRecentURLs())
        XCTAssertEqual(menu.items.first?.title, loc("menu.file.openRecent.none"))
        XCTAssertFalse(try XCTUnwrap(menu.items.last).isEnabled)
        XCTAssertTrue(app.launcher.recents.isEmpty)
        let root = try XCTUnwrap(app.launcher.window?.contentView)
        XCTAssertEqual(find(root, AX.launcherEmpty)?.isHidden, false, "the empty-state text shows")
        XCTAssertEqual(app.rememberedRecents, [], "the launcher's own list, so a relaunch finds none")
        app.showLauncher()
        XCTAssertTrue(app.launcher.recents.isEmpty)
    }

    /// Checklist: Right-click a row -> Clear Recent Show -> only that row leaves the launcher and Open
    /// Recent, also after a relaunch; the others stay and nothing opens.
    func testRightClickClearRecentShowRemovesOnlyThatRow() throws {
        newestFirstRecents()
        let a = try showFile("Alpha")
        let b = try showFile("Beta")
        let c = try showFile("Gamma")
        recents = [a, b, c]
        app.showLauncher()
        let menu = try XCTUnwrap(try recentsMenuFor(row: 1))
        XCTAssertEqual(menu.items.map(\.title), [loc("launcher.recent.clearOne")])
        XCTAssertEqual(menu.items.first?.title, "Clear Recent Show")
        let before = app.windows.count
        menu.performActionForItem(at: 0)
        XCTAssertEqual(app.launcher.recents.map(\.url), [a, c])
        XCTAssertEqual(app.existingRecentURLs(), [a, c], "Open Recent too")
        XCTAssertEqual(app.rememberedRecents, [a, c], "also after a relaunch")
        XCTAssertEqual(app.windows.count, before, "nothing opened")
    }

    /// Checklist: Right-click the list's empty area -> no menu.
    func testRightClickOnTheListsEmptyAreaShowsNoMenu() throws {
        newestFirstRecents()
        recents = [try showFile("Alpha")]
        app.showLauncher()
        let table = app.launcher.recentsTable
        XCTAssertNotNil(try recentsMenuFor(row: 0))
        let below = table.convert(NSPoint(x: 20, y: table.rect(ofRow: 0).maxY + 200), to: nil)
        let event = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .rightMouseDown, location: below, modifierFlags: [], timestamp: 0,
                windowNumber: app.launcher.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
        XCTAssertNil(table.menu(for: event))
    }

    /// A show moved or renamed in Finder is followed by the system's list to its new place: the
    /// launcher shows it once, at its new place. A deleted one is not shown.
    func testAMovedShowIsListedOnceAtItsNewPlaceAndADeletedOneIsHidden() async throws {
        newestFirstRecents()
        app.recentExists = { FileManager.default.fileExists(atPath: $0.path) }
        let dir = real.folder.appendingPathComponent("moves-\(UUID().uuidString)", isDirectory: true)
        let a = dir.appendingPathComponent("A", isDirectory: true)
        let b = dir.appendingPathComponent("B", isDirectory: true)
        for d in [a, b] { try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true) }
        let hamlet = a.appendingPathComponent("Hamlet.openlab")
        let lear = a.appendingPathComponent("Lear.openlab")
        for u in [hamlet, lear] { try "x".write(to: u, atomically: true, encoding: .utf8) }
        recents = [hamlet, lear]
        app.showLauncher()
        XCTAssertEqual(app.launcher.recents.count, 2)
        // Hamlet is moved (the system follows it); Lear is deleted (the system drops it).
        let moved = b.appendingPathComponent("Hamlet.openlab")
        try FileManager.default.moveItem(at: hamlet, to: moved)
        try FileManager.default.removeItem(at: lear)
        recents = [moved]
        app.showLauncher()
        XCTAssertEqual(app.launcher.recents.map(\.name), ["Hamlet"])
        XCTAssertEqual(app.launcher.recents.first?.url.path, moved.path)
    }

    /// A show moved to the Trash is a deleted one: not listed, whether the system list
    /// dropped it or follows it into the Trash.
    func testAShowMovedToTheTrashIsNotListedWhetherOrNotTheSystemFollowsIt() async throws {
        newestFirstRecents()
        app.recentExists = { FileManager.default.fileExists(atPath: $0.path) }
        let dir = real.folder.appendingPathComponent("trash-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let kept = dir.appendingPathComponent("Kept.openlab")
        let dropped = dir.appendingPathComponent("Dropped.openlab")
        let followed = dir.appendingPathComponent("Followed.openlab")
        for u in [kept, dropped, followed] { try "x".write(to: u, atomically: true, encoding: .utf8) }
        recents = [kept, dropped, followed]
        app.showLauncher()
        var inTrash: [URL] = []
        addTeardownBlock { for u in inTrash { try? FileManager.default.removeItem(at: u) } }
        for u in [dropped, followed] {
            var result: NSURL?
            try FileManager.default.trashItem(at: u, resultingItemURL: &result)
            inTrash.append(try XCTUnwrap(result as URL?))
        }
        // The system list drops one and follows the other into the Trash.
        recents = [kept, inTrash[1]]
        app.showLauncher()
        XCTAssertEqual(app.launcher.recents.map(\.name), ["Kept"])
    }

    /// Holds back the check of `stuck`, as a volume that has stopped answering does, and gives the
    /// waits a scheduler a test fires.
    private func holdBack(_ stuck: URL) -> (waits: ManualScheduler, held: Counter) {
        let waits = ManualScheduler()
        let held = Counter()
        app.recentChecker.scheduler = waits
        app.recentChecker.run = { [unowned self] url, work, deliver in
            if url == stuck {
                held.count += 1
                lateAnswer = { deliver(work()) }
            } else {
                deliver(work())
            }
        }
        return (waits, held)
    }

    /// The held-back check's answer, for a volume that comes back.
    private var lateAnswer: (@MainActor () -> Void)?

    private func waitsStarted(_ waits: ManualScheduler) async {
        for _ in 0..<1000 where await waits.waitingCount == 0 { await Task.yield() }
    }

    /// Checklist (#792): A recent show on a volume that does not answer -> the launcher appears and
    /// stays usable at once; that show's row fills in when the check returns, or is marked as not
    /// reachable after a bounded wait.
    func testARecentOnAVolumeThatDoesNotAnswerLeavesTheLauncherUsableAndIsMarkedNotReachable() async throws {
        newestFirstRecents()
        let good = try showFile("Present")
        let stuck = URL(fileURLWithPath: "/Volumes/Dead/Stuck.openlab")
        let gone = URL(fileURLWithPath: "/Shows/Gone.openlab")
        recents = [good, stuck, gone]
        app.recentExists = { $0 != gone }
        let (waits, held) = holdBack(stuck)
        app.showLauncher()
        XCTAssertEqual(held.count, 1, "the stuck check never returned")
        XCTAssertEqual(app.launcher.recents.map(\.name), ["Present", "Stuck"], "there at once, Gone hidden")
        XCTAssertEqual(app.launcher.recents.map(\.unreachable), [false, false])
        XCTAssertFalse(app.isMissingRecent(stuck), "the unanswered row is usable")
        await waitsStarted(waits)
        let requested = await waits.requested
        XCTAssertEqual(Set(requested), [RecentChecker.waitSeconds])
        await waits.fire()
        await assertEventually { app.launcher.recents.map(\.unreachable) == [false, true] }
        app.launcher.select(row: 1)
        app.launcher.openSelected()
        XCTAssertEqual(app.launcher.noticeLabel.stringValue, String(format: loc("launcher.unreachable"), "Stuck"))
        // Asked again while the volume is still silent: no second look starts.
        app.showLauncher()
        XCTAssertEqual(held.count, 1, "one stuck look per file, however often the launcher reloads")
        // The volume answers late: the row fills in.
        let late = try XCTUnwrap(lateAnswer)
        late()
        await assertEventually { app.launcher.recents.map(\.unreachable) == [false, false] }
    }

    /// Checklist (#792): The Open Recent menu opens without waiting on such a volume; it drops the
    /// show once the wait ends.
    func testTheOpenRecentMenuDoesNotWaitOnAVolumeThatDoesNotAnswer() async throws {
        let good = try showFile("Present")
        let stuck = URL(fileURLWithPath: "/Volumes/Dead/Stuck.openlab")
        recents = [good, stuck]
        let (waits, _) = holdBack(stuck)
        let menu = NSMenu()
        app.recentMenuRefill = { [unowned self] in MainMenu.fillRecent(menu, app.openableRecentURLs()) }
        MainMenu.fillRecent(menu, app.existingRecentURLs())
        XCTAssertEqual(Array(menu.items.map(\.title).prefix(2)), ["Present", "Stuck"], "filled without waiting")
        await waitsStarted(waits)
        await waits.fire()
        await assertEventually { !menu.items.contains { $0.title == "Stuck" } && menu.items.first?.title == "Present" }
    }

    /// Checklist (#792): A show in the Trash is not offered as openable in the Open Recent menu.
    func testAShowInTheTrashIsNotOfferedInTheOpenRecentMenu() throws {
        let good = try showFile("Present")
        let trashed = URL(fileURLWithPath: "/Users/op/.Trash/Binned.openlab")
        recents = [trashed, good]
        app.recentExists = { _ in true }
        XCTAssertEqual(app.existingRecentURLs(), [good])
    }

    /// Checklist: A show is already open, then the launcher is brought back from the Window menu →
    /// opening a second show from it opens a second workspace window beside the first; the first
    /// keeps its state (a playing cue keeps playing).
    func testASecondShowOpenedFromTheLauncherBesideAPlayingOneLeavesItPlaying() async throws {
        let store = try XCTUnwrap(app.session.stores["1"])
        XCTAssertEqual(store.cueStates[intro]?.state, .running)
        let second = try showFile("Second Show")
        recents = [second]
        app.showLauncher()
        XCTAssertEqual(app.launcher.window?.isVisible, true)
        app.launcher.select(row: 0)
        app.launcher.openSelected()
        await assertEventually { app.windows.count == 2 }
        await assertEventually { !(app.launcher.window?.isVisible ?? true) }
        XCTAssertNotNil(app.windows["1"], "the first workspace's window is still there")
        XCTAssertEqual(store.cueStates[intro]?.state, .running, "its cue keeps playing")
        XCTAssertEqual(store.document?.dirty, true, "its unsaved edits are kept")
    }

    /// Checklist: Launcher showing, a show is opened elsewhere (Finder double-click) → the launcher
    /// closes without a stray empty window.
    func testAShowOpenedFromFinderWhileTheLauncherIsShowingClosesItWithNoStrayWindow() async throws {
        let url = try showFile("From Finder")
        app.launchApplied = true
        let before = app.windows.count
        app.showLauncher()
        app.openFiles([url])
        await assertEventually { app.windows.count == before + 1 }
        await assertEventually { !(app.launcher.window?.isVisible ?? true) }
        await settle()
        XCTAssertEqual(app.windows.count, before + 1, "no second, empty window")
    }

    /// Checklist: App just started, engine still starting → …a click made while starting is not lost
    /// or doubled. A New that gets through while the launch is still being applied waits for it and
    /// opens exactly one workspace.
    func testANewClickDuringLaunchWaitsAndOpensExactlyOneWorkspace() async throws {
        app.awaitingLaunch = true
        app.showLauncher()
        let before = app.windows.count
        try click(AX.launcherNew)
        await settle()
        XCTAssertEqual(app.windows.count, before, "held until the launch has been applied")
        app.awaitingLaunch = false
        let waiting = app.launchWaiters
        app.launchWaiters = []
        for waiter in waiting { waiter.resume() }
        await assertEventually { app.windows.count == before + 1 }
        await settle()
        XCTAssertEqual(app.windows.count, before + 1, "once")
    }

    func testLauncherButtonsDriveNewOpenAndRecent() async throws {
        let url = try showFile("Lear")
        recents = [url]
        app.showLauncher()
        let root = try XCTUnwrap(app.launcher.window?.contentView)
        (find(root, AX.launcherNew) as? NSButton)?.performClick(nil)
        await assertEventually { app.windows.count == 2 }
        app.launcher.select(row: 0)
        app.launcher.openSelected()
        await assertEventually { app.windows.count == 3 }
        await assertEventually { recents.count == 2 }
        // The engine answers `open` before it lists the new doc, so the list may still be on its way.
        await assertEventually { app.session.workspaces.contains { $0.path == url.path } }
        // The title names the shown cue list too, which it learns from the snapshot after the list.
        await assertEventually("the opened show's window") {
            app.windows.values.contains { $0.window?.title.hasPrefix("Lear — ") == true }
        }
        XCTAssertEqual(recents, [url, url])
    }

    // MARK: Quit

    // MARK: Pending inspector edits

    /// Types a name in the inspector of "1" without committing it.
    private func typePendingName(_ text: String = "Typed") throws -> WorkspaceWindowController {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.inspector.setSelection([TestSnapshots.intro])
        wc.inspector.nameField.stringValue = text
        wc.inspector.controlTextDidChange(
            Notification(name: NSControl.textDidChangeNotification, object: wc.inspector.nameField))
        return wc
    }

    /// Types -6 in the master level field of Intro's Levels tab in "1" without committing it.
    private func typePendingLevel() throws -> WorkspaceWindowController {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.inspector.setSelection([TestSnapshots.intro])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "levels")
        let field = wc.inspector.audioLevels.levelField
        wc.inspector.audioLevels.beginTyping(wc.inspector.audioLevels.selection)  // the box opens for typing
        try XCTUnwrap(field.currentEditor()).string = "-6"
        wc.inspector.audioLevels.controlTextDidChange(
            Notification(name: NSControl.textDidChangeNotification, object: field))
        return wc
    }

    /// Types -6 in the master level field of the Fade's Fade tab in "1" without committing it.
    private func typePendingFadeLevel() throws -> WorkspaceWindowController {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.inspector.setSelection([fade])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "fadeLevels")
        let field = wc.inspector.fadeLevels.levelField
        wc.inspector.fadeLevels.beginTyping(wc.inspector.fadeLevels.selection)  // the box opens for typing
        try XCTUnwrap(field.currentEditor()).string = "-6"
        wc.inspector.fadeLevels.controlTextDidChange(
            Notification(name: NSControl.textDidChangeNotification, object: field))
        return wc
    }

    /// The master level of the cue at `index` (0: Intro, 1: the Fade) in the show file the engine wrote.
    private func savedMaster(at path: String, cue index: Int = 0) throws -> JSONValue? {
        let file = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: path, encoding: .utf8)))
        let cues = file["workspace"]?["cue_lists"]?.arrayValue?.first?["cues"]?.arrayValue
        return normalised(cues?[index]["kind"]?["levels"]?["master_db"])
    }

    func testEnteringShowModeWhileTypingALevelCommitsItToTheCue() async throws {
        let wc = try typePendingLevel()
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode)
        await assertEventually("the cue holds the level") {
            wc.store.model?.cue(TestSnapshots.intro)?.raw["kind"]?["levels"]?["master_db"].map { normalised($0) }
                == .double(-6)
        }
        XCTAssertEqual(wc.inspector.audioLevels.levels?.master, -6)
        XCTAssertEqual(wc.inspector.audioLevels.levelField.stringValue, LevelText.format(-6))
        XCTAssertFalse(wc.inspector.audioLevels.levelField.isEnabled)
    }

    func testSaveWhileTypingALevelWritesItToTheFile() async throws {
        _ = try typePendingLevel()
        let store = try XCTUnwrap(app.session.stores["1"])
        let path = try XCTUnwrap(store.document?.path)
        let saved = await app.saveWorkspace(store)
        XCTAssertTrue(saved)
        XCTAssertEqual(try savedMaster(at: path), .double(-6))
    }

    func testSaveWhileTypingALevelForAFadeWritesItToTheFile() async throws {
        _ = try typePendingFadeLevel()
        let store = try XCTUnwrap(app.session.stores["1"])
        let path = try XCTUnwrap(store.document?.path)
        let saved = await app.saveWorkspace(store)
        XCTAssertTrue(saved)
        XCTAssertEqual(try savedMaster(at: path, cue: 1), .double(-6))
    }

    /// A level typed for Intro in "1", then another client removes Intro while the app has not yet heard of it:
    /// the commit finds Intro still there and the engine refuses the write.
    private func typePendingLevelOfARemovedCue() async throws -> WorkspaceWindowController {
        let wc = try typePendingLevel()
        let store = try XCTUnwrap(app.session.stores["1"])
        let other = Rig(engine: real, workspace: "1")
        let connected = await other.connect()
        XCTAssertTrue(connected)
        defer { other.client.stop() }
        engine.holdModel = true
        guard case .success = await other.store.send(command: .removeCue(intro)) else {
            XCTFail("remove")
            return wc
        }
        XCTAssertNotNil(store.model?.cue(intro), "the app has not heard of the removal")
        return wc
    }

    func testARefusedTypedLevelFailsTheCommit() async throws {
        let wc = try await typePendingLevelOfARemovedCue()
        let committed = await wc.commitPendingEdits()
        XCTAssertFalse(committed)
    }

    func testARefusedTypedLevelStopsSave() async throws {
        _ = try await typePendingLevelOfARemovedCue()
        let store = try XCTUnwrap(app.session.stores["1"])
        let saved = await app.saveWorkspace(store)
        XCTAssertFalse(saved)
    }

    func testARefusedTypedLevelStopsClose() async throws {
        _ = try await typePendingLevelOfARemovedCue()
        alerts.saveChoices = [.save]  // if the commit went through, Close would save and finish
        let closed = await app.closeWorkspace("1")
        XCTAssertFalse(closed)
        XCTAssertNotNil(app.windows["1"])
    }

    func testCloseWhileTypingALevelSavesItWithTheWorkspace() async throws {
        _ = try typePendingLevel()
        let store = try XCTUnwrap(app.session.stores["1"])
        let path = try XCTUnwrap(store.document?.path)
        alerts.saveChoices = [.save]
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
        XCTAssertEqual(try savedMaster(at: path), .double(-6))
    }

    /// The settings window open on the General page, `text` typed in the panic time, the caret there.
    private func typePanicTime(_ text: String) async throws -> WorkspaceSettingsWindowController {
        let wc = try XCTUnwrap(app.windows["1"])
        await wc.showSettings(page: .general).value
        let sc = wc.settingsWindow
        sc.window?.makeFirstResponder(sc.panicField)
        let editor = try XCTUnwrap(sc.panicField.currentEditor())
        editor.string = text
        sc.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: sc.panicField))
        return sc
    }

    private func savedPanicTime(at path: String) throws -> Double? {
        let text = try String(contentsOfFile: path, encoding: .utf8)
        return JSONValue.parse(text)?["workspace"]?["settings"]?["panic_duration"]?.doubleValue
    }

    /// Text being typed in the workspace settings goes into the show when its workspace closes.
    func testCloseWhileTypingInTheSettingsSavesItWithTheWorkspace() async throws {
        _ = try await typePanicTime("7")
        let path = try XCTUnwrap(app.session.stores["1"]?.document?.path)
        alerts.saveChoices = [.save]
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
        XCTAssertEqual(try savedPanicTime(at: path), 7)
    }

    /// A name typed in a stage editor or a patch editor, not yet left, goes into the show when the
    /// workspace closes.
    func testCloseWhileTypingInAStageOrPatchEditorSavesItWithTheWorkspace() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let path = try XCTUnwrap(wc.store.document?.path)
        let stage = ModelID("5d0c2a1e-0000-4000-8000-000000000001")
        let add = Command.addStage(id: stage, name: "Stage", width: 640, height: 360, index: 0)
        guard case .success = await wc.store.send(command: add) else { return XCTFail("add stage") }
        await assertEventually { wc.store.model?.stages.count == 1 }
        await wc.showSettings(page: .general).value
        let sc = wc.settingsWindow
        let patch = try XCTUnwrap(sc.model.patches.first?.id)
        let stageEditor = sc.openStageEditor(stage)
        let patchEditor = sc.openPatchEditor(patch)
        await patchEditor.editing?.value
        for (field, editor, text) in [
            (stageEditor.nameField, stageEditor.window, "Cyc"),
            (patchEditor.nameField, patchEditor.window, "Foyer"),
        ] {
            XCTAssertEqual(editor?.makeFirstResponder(field), true)
            let typing = try XCTUnwrap(field.currentEditor() as? NSTextView)
            typing.string = text
            typing.didChangeText()
        }
        alerts.saveChoices = [.save]
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
        let show = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: path, encoding: .utf8)))
        XCTAssertEqual(show["workspace"]?["stages"]?.arrayValue?.first?["name"]?.stringValue, "Cyc")
        XCTAssertEqual(show["workspace"]?["patches"]?.arrayValue?.first?["name"]?.stringValue, "Foyer")
    }

    /// A refused edit in the settings or in an editor stops the close and says why, the settings' reason
    /// also when a patch editor holds a caret; Esc drops what an editor's field holds.
    func testARefusedEditInAnEditorStopsTheCloseAndEscDropsIt() async throws {
        let sc = try await typePanicTime("9999")
        let wc = try XCTUnwrap(app.windows["1"])
        let path = try XCTUnwrap(wc.store.document?.path)
        let patchEditor = sc.openPatchEditor(try XCTUnwrap(sc.model.patches.first?.id))
        await patchEditor.editing?.value
        XCTAssertEqual(patchEditor.window?.makeFirstResponder(patchEditor.nameField), true)
        var closed = await app.closeWorkspace("1")
        XCTAssertFalse(closed)
        XCTAssertEqual(sc.model.message, sc.model.rangeText(0...60))

        let stage = ModelID("5d0c2a1e-0000-4000-8000-000000000001")
        let add = Command.addStage(id: stage, name: "Stage", width: 640, height: 360, index: 0)
        guard case .success = await wc.store.send(command: add) else { return XCTFail("add stage") }
        await assertEventually { wc.store.model?.stages.count == 1 }
        let stageEditor = sc.openStageEditor(stage)
        func type(_ text: String) throws -> NSTextView {
            XCTAssertEqual(stageEditor.window?.makeFirstResponder(stageEditor.nameField), true)
            let typing = try XCTUnwrap(stageEditor.nameField.currentEditor() as? NSTextView)
            typing.string = text
            typing.didChangeText()
            return typing
        }
        _ = try type("")
        closed = await app.closeWorkspace("1")
        XCTAssertFalse(closed)
        XCTAssertEqual(stageEditor.messageLabel.stringValue, loc("settings.video.badName"))

        try type("Cyc").doCommand(by: #selector(NSResponder.cancelOperation(_:)))
        alerts.saveChoices = [.save]
        closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
        let show = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: path, encoding: .utf8)))
        XCTAssertEqual(show["workspace"]?["stages"]?.arrayValue?.first?["name"]?.stringValue, "Stage")
    }

    // MARK: Typed text and Show Mode, Close and Quit

    /// Types `text` over what `field` holds, as the operator does, and leaves the caret there.
    private func typeText(_ text: String, over field: NSTextField, line: UInt = #line) throws {
        let window = try XCTUnwrap(field.window, "the field is in a window", line: line)
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertTrue(field.isEnabled && field.isEditable, "the field takes typing", line: line)
        XCTAssertTrue(window.makeFirstResponder(field), line: line)
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView, line: line)
        editor.insertText(text, replacementRange: NSRange(location: 0, length: (editor.string as NSString).length))
    }

    /// Intro's Start with `text` typed in Time & Loops, not left yet.
    private func typeStart(_ text: String) throws -> WorkspaceWindowController {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.cueList.select([intro])
        wc.inspector.setSelection([intro])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        try typeText(text, over: wc.inspector.timeLoops.startField)
        return wc
    }

    private func savedStart(at path: String) throws -> Double? {
        let file = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: path, encoding: .utf8)))
        let cues = file["workspace"]?["cue_lists"]?.arrayValue?.first?["cues"]?.arrayValue
        return cues?.first?["kind"]?["start_time"]?.doubleValue
    }

    /// A Start typed in Time & Loops without Return, then Show Mode: the cue has it when the show starts; one
    /// that is refused keeps Edit Mode, and the inspector says why.
    func testAStartTypedInTimeAndLoopsIsKeptByShowModeAndARefusalKeepsEditMode() async throws {
        let wc = try typeStart("0.2")
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode)
        XCTAssertEqual(wc.store.model?.cue(intro)?.raw["kind"]?["start_time"]?.doubleValue, 0.2)
        await wc.requestShowMode(false)
        _ = try typeStart("soon")
        await wc.requestShowMode(true)
        XCTAssertFalse(wc.isShowMode)
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.invalid.time"))
    }

    func testAStartTypedInTimeAndLoopsIsSavedByClose() async throws {
        let wc = try typeStart("0.3")
        let path = try XCTUnwrap(wc.store.document?.path)
        alerts.saveChoices = [.save]
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
        XCTAssertEqual(try savedStart(at: path), 0.3)
    }

    func testAStartTypedInTimeAndLoopsIsSavedByQuit() async throws {
        let wc = try typeStart("0.4")
        let path = try XCTUnwrap(wc.store.document?.path)
        alerts.saveChoices = [.save]
        let quit = await quitApp()
        XCTAssertTrue(quit)
        XCTAssertEqual(try savedStart(at: path), 0.4)
    }

    /// Save writes what is typed too, and leaves the caret in the box with the typing, so the next Space is
    /// not GO.
    func testSaveWritesAStartBeingTypedAndLeavesTheCaretThere() async throws {
        let wc = try typeStart("0.25")
        let store = wc.store
        let saved = await app.saveWorkspace(store)
        XCTAssertTrue(saved)
        XCTAssertEqual(try savedStart(at: try XCTUnwrap(store.document?.path)), 0.25)
        XCTAssertNotNil(wc.inspector.timeLoops.startField.currentEditor(), "the caret stays in the box")
    }

    /// Every box of the inspector is covered, whatever tab it is on: a Fade's duration and a cue list's
    /// lookback time, typed and not left, are in the show when Show Mode starts.
    func testTextTypedOnOtherInspectorTabsIsKeptByShowMode() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.inspector.setSelection([fade])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "curve")
        try typeText("3.5", over: wc.inspector.fadeSettings.durationField)
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode)
        XCTAssertEqual(wc.store.model?.cue(fade)?.raw["kind"]?["duration"]?.doubleValue, 3.5)
        await wc.requestShowMode(false)

        wc.inspector.showCueList(list)
        try typeText("41", over: wc.inspector.cueListView.numberField)
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode)
        XCTAssertEqual(wc.store.model?.cueLists.first { $0.id == list }?.number, "41")
    }

    /// Show Mode set by a remote over OSC while a cue's notes are half typed, in the least window: the inspector
    /// goes and comes back, and the notes hold what was typed. What cannot be stored is kept and named.
    func testOscShowModeKeepsTypedText() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let store = wc.store
        wc.window?.setContentSize(NSSize(width: 800, height: 500))
        guard case .success = await store.send(command: .setOscRights(nil, .all)) else { return XCTFail("rights") }
        let port = try await store.listenOnOwnOscPort()
        let console = try XCTUnwrap(OscTcpClient(port: port))
        wc.cueList.select([intro])
        wc.inspector.setSelection([intro])
        XCTAssertTrue(wc.isVisible(.inspector))
        let notes = wc.inspector.notesView
        func type(_ text: String) throws {
            XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(notes))
            notes.insertText(
                text, replacementRange: NSRange(location: 0, length: (notes.string as NSString).length))
        }
        func stored() -> String? { store.model?.cue(intro)?.raw["notes"]?.stringValue }

        try type("Wait for the soprano")
        console.send("/showMode", int: 1)
        await assertEventually("Show Mode") { wc.isShowMode }
        XCTAssertFalse(wc.isVisible(.inspector), "the inspector goes")
        await assertEventually("the notes are in the show") { stored() == "Wait for the soprano" }
        XCTAssertNil(wc.window?.attachedSheet)
        console.send("/toggleEditShowMode")
        await assertEventually("Edit Mode") { !wc.isShowMode }
        XCTAssertTrue(wc.isVisible(.inspector), "and comes back")
        XCTAssertEqual(notes.string, "Wait for the soprano")

        // Notes the engine refuses go to the notes file, and the footer names it.
        let tooLong = String(repeating: "x", count: 64 * 1024 + 1)
        try type(tooLong)
        console.send("/showMode", int: 1)
        await assertEventually("Show Mode") { wc.isShowMode }
        let file = NotesKeeper.folder.appendingPathComponent(NotesKeeper.fileName)
        await assertEventually("the notes are kept") {
            (try? String(contentsOf: file))?.contains(tooLong) == true
        }
        await assertEventually("and it is said") {
            store.logEntries.contains { $0.message.contains(NotesKeeper.fileName) }
        }
        XCTAssertTrue(NotesNoticePanel.open.isEmpty, "nothing is raised over the show")
        console.send("/toggleEditShowMode")
        await assertEventually("Edit Mode") { !wc.isShowMode }
        XCTAssertEqual(stored(), "Wait for the soprano")

        // A time that is none is not stored either: the footer and the log have the words.
        try typeText("abc", over: wc.inspector.preWaitField)
        console.send("/showMode", int: 1)
        await assertEventually("Show Mode") { wc.isShowMode }
        let said = String(format: loc("showMode.typed.refused"), "\u{201C}abc\u{201D}")
        await assertEventually("the words are said") { store.logEntries.contains { $0.message == said } }
    }

    /// A name open in the cue list and notes typed beside GO as Show Mode comes on over OSC are in the show.
    func testOscShowModeKeepsACellAndTheNotesBesideGo() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let store = wc.store
        guard case .success = await store.send(command: .setOscRights(nil, .all)) else { return XCTFail("rights") }
        let port = try await store.listenOnOwnOscPort()
        let console = try XCTUnwrap(OscTcpClient(port: port))
        let standing = try XCTUnwrap(wc.standingByCue)
        let notes = wc.masthead.notesView
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(notes))
        notes.insertText("Lights first", replacementRange: NSRange(location: 0, length: 0))
        let typed = notes.string
        console.send("/showMode", int: 1)
        await assertEventually("the notes are in the show") {
            store.model?.cue(standing)?.raw["notes"]?.stringValue == typed
        }
        XCTAssertTrue(wc.isShowMode)
        console.send("/toggleEditShowMode")
        await assertEventually("Edit Mode") { !wc.isShowMode }

        XCTAssertTrue(wc.cueList.beginCellEdit(intro, column: "name"))
        try XCTUnwrap(wc.cueList.cellEditor.currentEditor() as? NSTextView)
            .insertText("Thunder", replacementRange: NSRange(location: 0, length: 0))
        let name = wc.cueList.cellEditor.stringValue
        XCTAssertTrue(name.contains("Thunder"))
        console.send("/showMode", int: 1)
        await assertEventually("the name is in the show") {
            store.model?.cue(self.intro)?.raw["name"]?.stringValue == name
        }
        XCTAssertTrue(wc.isShowMode)
    }

    /// A box on each settings page that is a pane of its own, the text typed there, and what the show then
    /// holds. A text the page refuses comes last.
    private func panePages(_ sc: WorkspaceSettingsWindowController) async throws -> [(
        page: SettingsPage, field: () -> NSTextField?, text: String, held: () -> String?
    )] {
        let store = sc.model.store
        for (command, count) in [
            (
                Command.addMidiPatch(MidiSettingsPane.patchJSON(name: "Desk", device: nil), index: 0),
                { store.model?.midiPatches.count }
            ),
            (
                Command.addInputPatch(InputPatchDevice.none.newPatchJSON(among: []).1, index: 0),
                { store.model?.inputPatches.count }
            ),
        ] as [(Command, () -> Int?)] {
            guard case .success = await store.send(command: command) else {
                XCTFail("add a patch")
                break
            }
            await assertEventually { count() == 1 }
        }
        sc.templatesPane.select(.audio)
        return [
            (
                .midi, { sc.midiPane.nameFields.first }, "Lights",
                { store.model?.midiPatches.first?.raw["name"]?.stringValue }
            ),
            (
                .midiControls, { sc.midiControlsPane.mscDeviceField }, "17",
                { MidiControlsSpec(json: store.model?.settings["midi_controls"]).mscDeviceID.description }
            ),
            (
                .audioInputs, { sc.inputsPane.nameFields.first }, "Vocal",
                { store.model?.inputPatches.first?.raw["name"]?.stringValue }
            ),
            (
                .cueTemplates, { sc.templatesPane.inspector.nameField }, "Sound",
                { store.model.flatMap { CueTemplates.stored("audio", in: $0) }?["name"]?.stringValue }
            ),
        ]
    }

    /// A name or number typed on the MIDI, MIDI controls, Audio Inputs and Cue Templates pages and not left is
    /// in the show when Show Mode starts, and when the workspace closes.
    func testTextTypedOnThePanesOfTheSettingsIsKeptByShowModeAndClose() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = wc.settingsWindow
        let store = wc.store
        for typed in try await panePages(sc) {
            await wc.showSettings(page: typed.page).value
            await assertEventually("\(typed.page) has the box") { typed.field() != nil }
            try typeText(typed.text, over: try XCTUnwrap(typed.field()))
            await wc.requestShowMode(true)
            XCTAssertTrue(wc.isShowMode, "\(typed.page)")
            XCTAssertEqual(typed.held(), typed.text, "\(typed.page)")
            await wc.requestShowMode(false)
        }
        await wc.showSettings(page: .midi).value
        try typeText("Closing", over: try XCTUnwrap(sc.midiPane.nameFields.first))
        let path = try XCTUnwrap(store.document?.path)
        alerts.saveChoices = [.save]
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
        let show = try XCTUnwrap(JSONValue.parse(try String(contentsOfFile: path, encoding: .utf8)))
        XCTAssertEqual(show["workspace"]?["midi_patches"]?.arrayValue?.first?["name"]?.stringValue, "Closing")
    }

    /// What such a page refuses stops Show Mode, Close and Quit once: the settings window is up with the reason.
    func testARefusedEntryOnAPaneOfTheSettingsStopsShowModeCloseAndQuit() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = wc.settingsWindow
        alerts.saveChoices = [.dontSave]
        for (what, leave) in [
            (
                "Show Mode",
                {
                    await wc.requestShowMode(true)
                    return wc.isShowMode
                }
            ),
            ("Close", { await self.app.closeWorkspace("1") }),
            ("Quit", { await self.quitApp() }),
        ] as [(String, () async -> Bool)] {
            await wc.showSettings(page: .midiControls).value
            await assertEventually("the page is drawn") { sc.midiControlsPane.mscDeviceField.isEnabled }
            try typeText("900", over: sc.midiControlsPane.mscDeviceField)
            let left = await leave()
            XCTAssertFalse(left, what)
            XCTAssertTrue(sc.window?.isVisible == true, what)
            XCTAssertEqual(
                sc.midiControlsPane.messageLabel.stringValue, loc("settings.midiControls.badDevice"), what)
        }
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed, "the next one goes on")
    }

    /// Every box that can be typed in, on every page of the settings, belongs to the window or to a pane that
    /// it waits for, so a page added later cannot lose what is typed on it.
    func testEveryBoxOfTheSettingsBelongsToSomethingTheWindowWaitsFor() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = wc.settingsWindow
        _ = try await panePages(sc)
        func boxes(_ view: NSView) -> [NSTextField] {
            ((view as? NSTextField).map { $0.isEditable ? [$0] : [] } ?? []) + view.subviews.flatMap(boxes)
        }
        var seen = 0
        for item in sc.tabs.tabViewItems {
            let id = try XCTUnwrap(item.identifier as? String)
            await wc.showSettings(page: try XCTUnwrap(SettingsPage(rawValue: id))).value
            let pane = sc.panes.first { $0.messageLabel.isDescendant(of: item.view ?? NSView()) }
            for box in boxes(try XCTUnwrap(item.view)) {
                seen += 1
                XCTAssertTrue(
                    box is SettingsField || pane != nil,
                    "\(id): \(box.accessibilityIdentifier())")
            }
        }
        XCTAssertGreaterThan(seen, 20)
    }

    /// A box typed in on a pane of the settings, or in a patch editor, does not bring its window back once that
    /// is closed: whatever is drawn afterwards (the box is off in Show Mode, a name changes) stays out of sight.
    func testAClosedSettingsOrPatchWindowStaysClosedWhenItsPagesAreDrawnAgain() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = wc.settingsWindow
        let window = try XCTUnwrap(sc.window)
        let patch = try XCTUnwrap(wc.store.model?.patches.first?.id)
        // AppKit orders a closed window in again when a box last typed in has `enabled` set, the same value too;
        // a test host's window may not come, so a set that changes nothing counts as well.
        var sets = 0
        func watch(_ box: NSTextField) -> NSKeyValueObservation {
            sets = 0
            return box.observe(\.isEnabled) { _, _ in MainActor.assumeIsolated { sets += 1 } }
        }
        var edits = 0
        func redraw() async {
            edits += 1
            let name = "Changed \(edits)"
            _ = await wc.store.send(command: .setProperty(intro, .name(name)))
            await settle()
            XCTAssertEqual(sets, 0, "nothing was set again")
            for on in [true, false] {
                wc.setShowMode(on)
                await assertEventually { wc.isShowMode == on }
                await settle()
            }
        }
        for typed in try await panePages(sc) {
            await wc.showSettings(page: typed.page).value
            await assertEventually("\(typed.page) has the box") { typed.field()?.isEnabled == true }
            let box = try XCTUnwrap(typed.field())
            try typeText(typed.text, over: box)
            let watching = watch(box)
            sc.doneButton.performClick(nil)
            XCTAssertFalse(window.isVisible)
            await redraw()
            watching.invalidate()
            XCTAssertFalse(window.isVisible, "\(typed.page)")
            XCTAssertEqual(typed.held(), typed.text, "\(typed.page): what was typed is kept")
        }
        let editor = sc.openPatchEditor(patch)
        await editor.editing?.value
        try typeText("Foyer", over: editor.nameField)
        let watching = watch(editor.nameField)
        editor.window?.close()
        await redraw()
        watching.invalidate()
        XCTAssertFalse(editor.window?.isVisible == true, "the patch editor")
    }

    /// Return in a box of a pane takes the entry and leaves the settings open: it never reaches Done.
    func testReturnInAPaneOfTheSettingsTakesTheEntryAndLeavesTheWindowOpen() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = wc.settingsWindow
        let window = try XCTUnwrap(sc.window)
        for typed in try await panePages(sc) {
            await wc.showSettings(page: typed.page).value
            window.makeKeyAndOrderFront(nil)
            await assertEventually("\(typed.page) has the box") { typed.field()?.isEnabled == true }
            try typeText(typed.text, over: try XCTUnwrap(typed.field()))
            window.sendEvent(
                try XCTUnwrap(
                    NSEvent.keyEvent(
                        with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                        windowNumber: window.windowNumber, context: nil, characters: "\r",
                        charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36)))
            XCTAssertTrue(window.isVisible, "\(typed.page)")
            await assertEventually("\(typed.page) took it") { typed.held() == typed.text }
        }
    }

    /// Edit > Undo while a patch editor is in front takes back the workspace's last edit.
    func testUndoIsOnWhileAPatchEditorIsInFront() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = wc.settingsWindow
        let editor = sc.openPatchEditor(try XCTUnwrap(wc.store.model?.patches.first?.id))
        await editor.editing?.value
        guard case .success = await wc.store.send(command: .setProperty(intro, .name("Changed"))) else {
            return XCTFail("rename")
        }
        await assertEventually { wc.store.document?.undoName != nil }
        app.keyWindow = { editor.window }
        let delegate = menuDelegate()
        let undo = try XCTUnwrap(allMenuItems().first { $0.action == #selector(AppDelegate.undoEdit(_:)) })
        XCTAssertTrue(delegate.validateMenuItem(undo))
        delegate.undoEdit(undo)
        await assertEventually("undone") { wc.store.model?.cue(self.intro)?.name != "Changed" }
    }

    func testQuitWhileTypingInTheSettingsSavesItWithTheWorkspace() async throws {
        _ = try await typePanicTime("7")
        let path = try XCTUnwrap(app.session.stores["1"]?.document?.path)
        alerts.saveChoices = [.save]
        let quit = await quitApp()
        XCTAssertTrue(quit)
        XCTAssertEqual(try savedPanicTime(at: path), 7)
    }

    /// Save never commits what is being typed in the settings: it takes effect when the operator leaves
    /// the field, not at a Cmd-S (a cue may be running, whatever the mode).
    func testSaveDoesNotCommitWhatIsTypedInTheSettings() async throws {
        let sc = try await typePanicTime("7")
        let store = try XCTUnwrap(app.session.stores["1"])
        let saved = await app.saveWorkspace(store)
        XCTAssertTrue(saved)
        XCTAssertEqual(try savedPanicTime(at: try XCTUnwrap(store.document?.path)), 0.5)
        XCTAssertEqual(sc.panicField.currentEditor()?.string, "7", "the typing goes on")
        sc.window?.makeFirstResponder(nil)
        await assertEventually("left: sent") { sc.model.panicDuration == 7 }
    }

    /// Refused text stops the close once: the settings window says why and shows the engine's value,
    /// and the next close goes on.
    func testRefusedTextInTheSettingsStopsTheCloseOnceAndSaysWhy() async throws {
        let sc = try await typePanicTime("sixty")
        let before = sc.model.panicDuration
        alerts.saveChoices = [.dontSave]
        let stopped = await app.closeWorkspace("1")
        XCTAssertFalse(stopped)
        XCTAssertTrue(sc.window?.isVisible == true)
        XCTAssertEqual(sc.messageLabel.stringValue, sc.model.rangeText(0...60))
        XCTAssertEqual(Double(sc.panicField.stringValue), before)
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
    }

    // MARK: The settings window and a running show

    private func settingsSent() -> Int {
        engine.commands.filter { $0.json["type"]?.stringValue == "set_workspace_setting" }.count
    }

    /// How many of the app's windows are in front of `window`.
    private func inFront(of window: NSWindow?) -> Int? {
        window.flatMap { w in NSApp.orderedWindows.firstIndex { $0 === w } }
    }

    /// Entering Show Mode commits what is typed in the settings, as it does in the inspector; a refusal
    /// keeps Edit Mode, with the reason in the settings window.
    func testEnteringShowModeCommitsWhatIsTypedInTheSettingsAndARefusalKeepsEditMode() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = try await typePanicTime("sixty")
        await wc.requestShowMode(true)
        XCTAssertFalse(wc.isShowMode)
        XCTAssertEqual(sc.messageLabel.stringValue, sc.model.rangeText(0...60))
        XCTAssertTrue(sc.window?.isVisible == true)
        _ = try await typePanicTime("7")
        await wc.requestShowMode(true)
        XCTAssertTrue(wc.isShowMode)
        XCTAssertEqual(sc.model.panicDuration, 7)
    }

    /// A settings edit refused once the show runs (its answer was slow, the window is closed): the
    /// settings window stays away, the footer and the show log say why, and it says so at its next
    /// opening, whichever page that is.
    func testASettingsRefusalInShowModeKeepsTheWindowAwayAndIsKeptForTheNextOpening() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let sc = try await typePanicTime("8")
        engine.holdResults = true
        sc.window?.makeFirstResponder(sc.goIntervalField)  // its answer holds the next one
        sc.goIntervalField.currentEditor()?.string = "eleventy"
        sc.doneButton.performClick(nil)
        XCTAssertFalse(sc.window?.isVisible == true)
        wc.setShowMode(true)
        await settle()
        engine.holdResults = false
        engine.releaseResults()
        await sc.edits.answered()
        let why = sc.model.rangeText(0...10)
        await assertEventually("the footer says why") { wc.footer.noticeLabel.stringValue == why }
        XCTAssertTrue(wc.store.logEntries.contains { $0.message == why }, "and the show log")
        XCTAssertFalse(sc.window?.isVisible == true, "the window stays away")
        await wc.showSettings(page: .audio).value
        XCTAssertEqual(sc.messageLabel.stringValue, why, "said at the next opening")
    }

    /// Text left in a settings field while the show runs is committed by leaving the field only: never by
    /// Save, a cancelled Close or a cancelled Quit, none of which it stops or brings a window up for.
    func testTextLeftInTheSettingsDuringAShowIsCommittedOnlyByLeavingTheField() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.setShowMode(true)
        await assertEventually { wc.isShowMode && wc.store.document?.showMode == true }
        for text in ["7", "sixty"] {
            let sc = try await typePanicTime(text)
            wc.window?.orderFront(nil)
            let before = inFront(of: sc.window)
            let sent = settingsSent()
            let saved = await app.saveWorkspace(wc.store)
            XCTAssertTrue(saved, text)
            guard case .success = await wc.store.send(command: .setProperty(fade, .notes("unsaved \(text)"))) else {
                return XCTFail("edit")
            }
            await assertEventually { wc.store.document?.dirty == true }
            alerts.saveChoices = [.cancel, .cancel]
            let closed = await app.closeWorkspace("1")
            XCTAssertFalse(closed, text)
            let quit = await quitApp()
            XCTAssertFalse(quit, text)
            await settle()
            XCTAssertEqual(settingsSent(), sent, "\(text): nothing sent")
            XCTAssertEqual(sc.panicField.currentEditor()?.string, text, "the typing goes on")
            XCTAssertEqual(inFront(of: sc.window), before, "\(text): not brought forward")
            alerts.saveChoices = []
            sc.window?.makeFirstResponder(nil)
            await sc.edits.answered()
        }
        XCTAssertEqual(wc.existingSettingsWindow?.model.panicDuration, 7, "sent on leaving")
    }

    /// A workspace closed in Show Mode with text left in its settings drops it: the close goes on and the
    /// file does not have it.
    func testClosingInShowModeDropsTextLeftInTheSettings() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let path = try XCTUnwrap(wc.store.document?.path)
        wc.setShowMode(true)
        await assertEventually { wc.store.document?.showMode == true }
        _ = try await typePanicTime("7")
        let sent = settingsSent()
        alerts.saveChoices = [.save]
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
        XCTAssertEqual(try savedPanicTime(at: path), 0.5)
        await settle()
        XCTAssertEqual(settingsSent(), sent)
    }

    /// Quit cancelled at its first question (a cue plays) commits nothing typed in the settings.
    func testQuitCancelledAtThePlayingQuestionCommitsNothingTypedInTheSettings() async throws {
        let sc = try await typePanicTime("7")
        alerts.quitPlaying = false
        let quit = await quitApp()
        XCTAssertFalse(quit)
        await settle()
        XCTAssertEqual(sc.model.panicDuration, 0.5)
        XCTAssertEqual(sc.panicField.currentEditor()?.string, "7")
    }

    /// A saved workspace's typed settings text makes it unsaved: Close and Quit ask.
    func testTypedSettingsTextOfASavedWorkspaceIsAskedAboutAtCloseAndQuit() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let saved = await app.saveWorkspace(wc.store)
        XCTAssertTrue(saved)
        await assertEventually { wc.store.document?.dirty == false }
        _ = try await typePanicTime("7")
        alerts.saveChoices = [.cancel]
        let closed = await app.closeWorkspace("1")
        XCTAssertFalse(closed)
        XCTAssertTrue(alerts.log.contains("unsaved:Demo"), "\(alerts.log)")
        let again = await app.saveWorkspace(wc.store)
        XCTAssertTrue(again)
        await assertEventually { wc.store.document?.dirty == false }
        let asked = alerts.log.filter { $0 == "unsaved:Demo" }.count
        _ = try await typePanicTime("8")
        alerts.saveChoices = [.cancel]
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertEqual(alerts.log.filter { $0 == "unsaved:Demo" }.count, asked + 1, "\(alerts.log)")
    }

    /// Another workspace runs a show: closing this one brings no settings window up, and its OSC port is
    /// not changed by text left in the field.
    func testClosingAWorkspaceWhileAnotherRunsAShowTouchesNothingOfTheMachine() async throws {
        let showing = try XCTUnwrap(app.windows["1"])
        let doc = try await addWorkspace()
        let wc = try XCTUnwrap(app.windows[doc])
        showing.setShowMode(true)
        await assertEventually { showing.store.document?.showMode == true }
        await wc.showSettings(page: .osc).value
        let sc = wc.settingsWindow
        sc.model.oscListening = OscListening(port: 53010, open: true, error: nil)
        sc.redraw()
        await assertEventually { sc.oscPortField.isEnabled }
        sc.window?.makeFirstResponder(sc.oscPortField)
        sc.oscPortField.currentEditor()?.string = "53007"
        let editsBefore = engine.sent.filter { isCommand($0) }.count
        let closed = await app.closeWorkspace(doc)
        XCTAssertTrue(closed)
        await settle()
        XCTAssertEqual(engine.sent.filter { isCommand($0) }.count, editsBefore, "the typed port was not sent")

        // A refusal of a workspace that runs no show does not come in front of the one that does.
        let second = try await addWorkspace()
        let other = try XCTUnwrap(app.windows[second])
        await other.showSettings(page: .general).value
        let settings = other.settingsWindow
        settings.window?.makeFirstResponder(settings.panicField)
        settings.panicField.currentEditor()?.string = "sixty"
        settings.doneButton.performClick(nil)
        await settings.edits.answered()
        XCTAssertFalse(settings.window?.isVisible == true)
        XCTAssertEqual(other.footer.noticeLabel.stringValue, settings.model.rangeText(0...60))

        // Nor does a stage editor's.
        let stage = ModelID("5d0c2a1e-0000-4000-8000-000000000001")
        let add = Command.addStage(id: stage, name: "Stage", width: 640, height: 360, index: 0)
        guard case .success = await other.store.send(command: add) else { return XCTFail("add stage") }
        await assertEventually { other.store.model?.stages.contains { $0.id == stage } == true }
        let editor = settings.openStageEditor(stage)
        XCTAssertEqual(editor.window?.makeFirstResponder(editor.nameField), true)
        editor.nameField.currentEditor()?.string = ""
        let refused = await app.closeWorkspace(second)
        XCTAssertFalse(refused)
        XCTAssertEqual(other.footer.noticeLabel.stringValue, loc("settings.video.badName"))
    }

    private func index(of match: (ClientMessage) -> Bool) -> Int? { engine.sent.firstIndex(where: match) }
    private func isCommand(_ m: ClientMessage) -> Bool {
        if case .command = m { return true } else { return false }
    }

    func testCloseSendsThePendingEditFirst() async throws {
        _ = try typePendingName()
        alerts.saveChoices = [.dontSave]
        let closed = await app.closeWorkspace("1")
        XCTAssertTrue(closed)
        let edit = try XCTUnwrap(index { self.isCommand($0) })
        let close = try XCTUnwrap(index { if case .close = $0 { return true } else { return false } })
        XCTAssertLessThan(edit, close)
    }

    func testSaveFromThePromptSendsThePendingEditBeforeTheSave() async throws {
        _ = try typePendingName()
        await makeDirty("1")
        alerts.saveChoices = [.save]
        saveURL = savePath("x")
        _ = await app.closeWorkspace("1")
        let edit = try XCTUnwrap(index { self.isCommand($0) })
        let save = try XCTUnwrap(
            index {
                switch $0 {
                case .request(_, .save), .request(_, .saveAs): return true
                default: return false
                }
            })
        XCTAssertLessThan(edit, save)
    }

    func testQuitSendsThePendingEditBeforeGoodbye() async throws {
        _ = try typePendingName()
        alerts.saveChoices = [.dontSave]  // the edit made the workspace dirty
        let quit = await quitApp()
        XCTAssertTrue(quit, "\(alerts.log) \(alerts.errors)")
        await assertEventually { self.index { if case .goodbye = $0 { return true } else { return false } } != nil }
        let edit = try XCTUnwrap(index { self.isCommand($0) })
        let bye = try XCTUnwrap(index { if case .goodbye = $0 { return true } else { return false } })
        XCTAssertLessThan(edit, bye)
    }

    func testInvalidPendingEditStopsCloseAndQuit() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.inspector.setSelection([TestSnapshots.fade])
        func typeBadTime() {
            wc.inspector.preWaitField.stringValue = "abc"
            wc.inspector.controlTextDidChange(
                Notification(name: NSControl.textDidChangeNotification, object: wc.inspector.preWaitField))
        }
        typeBadTime()
        let closed = await app.closeWorkspace("1")
        XCTAssertFalse(closed)
        XCTAssertNotNil(app.windows["1"])
        typeBadTime()
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertFalse(engine.sent.contains { if case .goodbye = $0 { return true } else { return false } })
        XCTAssertFalse(engine.sent.contains { isCommand($0) })
        XCTAssertEqual(wc.inspector.messageLabel.stringValue, loc("inspector.invalid.time"))
    }

    func testQuitWalksEveryDirtyWorkspaceThenSaysGoodbye() async throws {
        let b = try await addWorkspace()
        let c = try await addWorkspace()
        await makeDirty(b)
        _ = c  // clean: no prompt
        alerts.saveChoices = [.dontSave, .dontSave]
        let quit = await quitApp()
        XCTAssertTrue(quit)
        XCTAssertEqual(alerts.log, ["quitPlaying", "unsaved:Demo", "unsaved:Untitled"])
        let goodbyes = engine.sent.filter { if case .goodbye(true) = $0 { return true } else { return false } }
        XCTAssertEqual(goodbyes.count, 1)
    }

    /// Don't Save at quit drops the edits on the engine too: otherwise its shutdown writes a
    /// recovery file for the workspace and File > Recover Autosaves lists it later (#333).
    func testQuitDontSaveClosesWithDiscardBeforeGoodbyeAndASavedOneIsNotClosed() async throws {
        let b = try await addWorkspace()
        await makeDirty(b)  // the demo show is dirty already
        saveURL = savePath("x")
        alerts.saveChoices = [.dontSave, .save]
        let quit = await quitApp()
        XCTAssertTrue(quit)
        let sent = engine.sent
        let closes = sent.enumerated().compactMap { i, m -> (Int, ModelID, Bool)? in
            if case .close(_, let doc?, let discard) = m { return (i, doc, discard) }
            return nil
        }
        XCTAssertEqual(closes.count, 1, "only the workspace answered Don't Save")
        XCTAssertEqual(closes.first?.2, true)
        let goodbye = sent.firstIndex { if case .goodbye(true) = $0 { return true } else { return false } }
        XCTAssertNotNil(goodbye)
        XCTAssertLessThan(closes.first?.0 ?? .max, goodbye ?? 0)
    }

    /// A close that fails ends the discarding: each further one would wait out its own bound on a
    /// stalled engine, and the quit still says goodbye.
    func testQuitStopsDiscardingAfterTheFirstCloseFails() async throws {
        let b = try await addWorkspace()
        await makeDirty(b)
        alerts.saveChoices = [.dontSave, .dontSave]
        engine.garbleResults = true
        let quit = await quitApp()
        XCTAssertTrue(quit)
        let closes = engine.sent.filter { if case .close = $0 { return true } else { return false } }
        XCTAssertEqual(closes.count, 1)
        XCTAssertTrue(engine.sent.contains { if case .goodbye(true) = $0 { return true } else { return false } })
    }

    func testQuitCancelOnASecondWorkspaceAbortsAndSendsNoGoodbye() async throws {
        let b = try await addWorkspace()
        await makeDirty(b)
        alerts.saveChoices = [.dontSave, .cancel]
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("unsaved") }.count, 2)
        XCTAssertFalse(engine.sent.contains { if case .goodbye = $0 { return true } else { return false } })
        XCTAssertFalse(engine.sent.contains { if case .close = $0 { return true } else { return false } })
        XCTAssertEqual(app.windows.count, 2)
    }

    func testQuitWhilePlayingAsksFirstAndCancelAsksNothingMore() async throws {
        alerts.quitPlaying = false
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertEqual(alerts.log, ["quitPlaying"])
        XCTAssertFalse(engine.sent.contains { if case .goodbye = $0 { return true } else { return false } })
    }

    func testSaveFailureDuringQuitAbortsWithALocalisedAlertAndNoGoodbye() async throws {
        alerts.saveChoices = [.save]
        engine.garbleResults = true
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertEqual(alerts.errors.count, 1)
        XCTAssertFalse(alerts.errors[0].contains("encoding("))
        XCTAssertFalse(engine.sent.contains { if case .goodbye = $0 { return true } else { return false } })
    }

    func testHungSaveTimesOutAndAbortsQuit() async throws {
        alerts.saveChoices = [.save]
        engine.holdResults = true
        let done = Counter()
        let task = Task {
            let result = await app.prepareToQuit()
            done.count = 1
            return result
        }
        // Fired until it ends: a finished bound's sleeper stays on the scheduler, so one fire can land on it.
        await assertEventually("the quit ended when its bound fired") {
            await self.quitScheduler.fire()
            return done.count == 1
        }
        let quit = await task.value
        XCTAssertFalse(quit)
        XCTAssertEqual(alerts.errors.count, 1)
        XCTAssertFalse(app.quitting)
        engine.releaseResults()
    }

    func testHungGoodbyeFlushStillQuits() async throws {
        alerts.saveChoices = [.dontSave]
        engine.holdFlush = true
        let done = Counter()
        let task = Task {
            let result = await app.prepareToQuit()
            done.count = 1
            return result
        }
        await assertEventually {
            self.engine.sent.contains { if case .goodbye = $0 { return true } else { return false } }
        }
        await assertEventually("the quit ended when its bound fired") {
            await self.quitScheduler.fire()
            return done.count == 1
        }
        let quit = await task.value
        XCTAssertTrue(quit)
    }

    /// A quit stuck on a wait only a test can end fails by name, and the test goes on to its end.
    func testAQuitThatNeverFinishesFailsByNameInsteadOfHolding() async throws {
        alerts.saveChoices = [.dontSave]
        engine.holdFlush = true
        let options = XCTExpectedFailure.Options()
        options.issueMatcher = { $0.compactDescription.contains("the quit did not finish") }
        XCTExpectFailure("the flush is held", options: options)
        let quit = await quitApp(within: 0.5)
        XCTAssertTrue(quit, "the bound ended it")
    }

    private func disconnect() async {
        engine.dropConnections()
        await assertEventually { app.session.connectionState != .connected }
    }

    func testQuitWhileDisconnectedCancelKeepsRunning() async throws {
        await disconnect()
        alerts.quitDisconnected = false
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertEqual(alerts.log, ["quitDisconnected"])
    }

    /// Notes being typed when the engine is lost: Quit anyway writes them whole to the notes file and
    /// quits, with no panel, sheet or other prompt.
    func testQuitWithTheEngineLostKeepsTheNotesBeingTyped() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.masthead.notesView))
        let typed = "private line one\n" + String(repeating: "y", count: 5000)
        wc.masthead.notesView.insertText(typed, replacementRange: wc.masthead.notesView.selectedRange())
        await disconnect()
        alerts.quitDisconnected = true
        let quit = await app.prepareToQuit()
        XCTAssertTrue(quit, "quits")
        XCTAssertEqual(alerts.log, ["quitDisconnected"])
        XCTAssertTrue(NotesNoticePanel.open.isEmpty)
        let kept = try String(contentsOf: NotesKeeper.folder.appendingPathComponent(NotesKeeper.fileName))
        XCTAssertTrue(kept.contains(typed), "the whole text is in the file")
    }

    /// Notes being typed in the inspector are kept the same way.
    func testQuitWithTheEngineLostKeepsTheInspectorNotesBeingTyped() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.inspector.setSelection([TestSnapshots.intro])
        let notes = wc.inspector.notesView
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(notes))
        let typed = "inspector words " + String(repeating: "z", count: 100)
        notes.insertText(typed, replacementRange: notes.selectedRange())
        await disconnect()
        alerts.quitDisconnected = true
        let quit = await app.prepareToQuit()
        XCTAssertTrue(quit)
        let kept = try String(contentsOf: NotesKeeper.folder.appendingPathComponent(NotesKeeper.fileName))
        XCTAssertTrue(kept.contains(typed))
    }

    /// Quit cancelled at the disconnected prompt keeps typing going: nothing is written.
    func testCancellingQuitWithTheEngineLostWritesNothing() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.masthead.notesView))
        wc.masthead.notesView.insertText("still typing", replacementRange: wc.masthead.notesView.selectedRange())
        await disconnect()
        alerts.quitDisconnected = false
        let quit = await app.prepareToQuit()
        XCTAssertFalse(quit)
        XCTAssertFalse(
            FileManager.default.fileExists(atPath: NotesKeeper.folder.appendingPathComponent(NotesKeeper.fileName).path)
        )
    }

    /// A notes folder that cannot be written (a file stands where the folder should be) is logged and
    /// Quit still goes on.
    func testQuitWithTheEngineLostGoesOnWhenTheNotesFileCannotBeWritten() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let blocker = real.folder.appendingPathComponent("not-a-folder-\(UUID().uuidString)")
        try Data().write(to: blocker)
        NotesKeeper.folder = blocker
        XCTAssertTrue(try XCTUnwrap(wc.window).makeFirstResponder(wc.masthead.notesView))
        wc.masthead.notesView.insertText("lost", replacementRange: wc.masthead.notesView.selectedRange())
        await disconnect()
        alerts.quitDisconnected = true
        let quit = await app.prepareToQuit()
        XCTAssertTrue(quit, "a failed write does not stop Quit")
    }

    func testQuitWhileDisconnectedQuitAnywayQuitsWithoutPrompts() async throws {
        await disconnect()
        alerts.quitDisconnected = true
        let quit = await quitApp()
        XCTAssertTrue(quit)
        XCTAssertEqual(alerts.log, ["quitDisconnected"])
    }

    /// #386: the engine began its shutdown (a SIGTERM, a logout) and dropped the app. No save or
    /// commit can reach it and it autosaves the dirty workspace itself: the quit asks nothing and
    /// sends nothing.
    func testQuitWhileTheEngineIsShuttingDownAsksNoSavePrompts() async throws {
        let doc = try XCTUnwrap(app.session.order.first)
        await makeDirty(doc)
        engineStopping = true
        engine.dropConnections()
        let refused = await eventually {
            await self.sessionScheduler.fire()  // the reconnect backoff
            return self.app.session.connectionState == .retrying(.engineStopping)
        }
        XCTAssertTrue(refused)
        let quit = await quitApp()
        XCTAssertTrue(quit)
        XCTAssertEqual(alerts.log, [])
        XCTAssertFalse(engine.sent.contains { if case .goodbye = $0 { return true } else { return false } })
    }

    // MARK: Re-entrancy, single-workspace engine, reconnect

    func testDoubleCloseRequestIsIgnored() async throws {
        let second = try await addWorkspace()
        let firstTask = Task { await app.closeWorkspace(second) }
        let againTask = Task { await app.closeWorkspace(second) }
        let results = [await firstTask.value, await againTask.value]
        XCTAssertEqual(results.filter { $0 }.count, 1)
        XCTAssertEqual(closeMessages().count, 1)
        XCTAssertTrue(alerts.errors.isEmpty)
    }

    func testQuitDuringACloseFlowIsIgnoredAndCloseDuringQuitIsIgnored() async throws {
        let second = try await addWorkspace()
        engine.holdResults = true
        let closeTask = Task { await app.closeWorkspace(second) }
        await assertEventually { closeMessages().count == 1 }
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertTrue(alerts.log.isEmpty)
        engine.holdResults = false
        engine.releaseResults()
        _ = await closeTask.value
    }

    func testHungCloseTimesOutClearsTheGuardAndALaterQuitProceeds() async throws {
        let second = try await addWorkspace()
        engine.holdResults = true
        let task = Task { await app.closeWorkspace(second) }
        await assertEventually { closeMessages().count == 1 }
        await assertEventually { await quitScheduler.waitingCount > 0 }
        await quitScheduler.fire()
        let closed = await task.value
        XCTAssertFalse(closed)
        XCTAssertEqual(alerts.errors.count, 1)

        engine.holdResults = false
        alerts.saveChoices = [.dontSave]
        let quit = await quitApp()
        XCTAssertTrue(quit)
        engine.releaseResults()
    }

    func testKeyMonitorIsInstalledOnce() {
        app.installKeyMonitor()
        app.installKeyMonitor()
        XCTAssertEqual(app.keyMonitorInstalls, 1)
    }

    func testReconnectDoesNotDuplicateWindows() async throws {
        let before = try XCTUnwrap(app.windows["1"])
        await disconnect()
        await assertEventually {
            await self.sessionScheduler.fire()
            let session = self.app.session
            return session.connectionState == .connected && session.stores["1"]?.connectionState == .connected
        }
        await settle()
        XCTAssertEqual(app.windows.count, 1)
        XCTAssertTrue(app.windows["1"] === before)
    }

    /// A file that is not a workspace: the alert says which workspace was not opened and what to do,
    /// with a Dismiss button, and none of the engine's own text (paths, parser messages).
    func testOpeningADamagedShowSaysItWasNotOpenedAndWhatToDo() async throws {
        let url = real.folder.appendingPathComponent("Broken.openlab")
        try "this is not a show".write(to: url, atomically: true, encoding: .utf8)
        guard case .failure(.engine(.badShowFile, let engineText)) = await app.session.open(path: url.path) else {
            return XCTFail("the engine should call it a bad show file")
        }
        let windows = app.windows.count
        await app.openWorkspace(url: url)
        XCTAssertEqual(alerts.errors.count, 1, "\(alerts.errors)")
        let shown = alerts.errors[0]
        let spec = AlertSpec.notice(shown)
        XCTAssertEqual(spec.title, "“Broken” was not opened.")
        XCTAssertEqual(spec.message, loc("error.open.damaged"))
        XCTAssertEqual(spec.buttons, ["Dismiss"])
        XCTAssertFalse(shown.contains(engineText), "the engine's own text is for the log: \(shown)")
        XCTAssertFalse(shown.contains(url.path), shown)
        XCTAssertEqual(app.windows.count, windows, "nothing was opened")
    }

    /// A show saved by a newer openLab is not opened, and the alert says to update, not that it is damaged.
    func testOpeningAShowFromANewerOpenLabSaysToUpdateOpenLab() async throws {
        let url = try showFile("Newer")
        var show = try XCTUnwrap(JSONValue.parse(try String(contentsOf: url, encoding: .utf8)))
        show.set("format_version", .int(1_000_000))
        try show.text().write(to: url, atomically: true, encoding: .utf8)
        let windows = app.windows.count
        await app.openWorkspace(url: url)
        XCTAssertEqual(alerts.errors.count, 1, "\(alerts.errors)")
        let spec = AlertSpec.notice(alerts.errors[0])
        XCTAssertEqual(spec.title, "“Newer” was not opened.")
        XCTAssertEqual(spec.message, loc("error.open.tooNew"))
        XCTAssertEqual(spec.buttons, ["Dismiss"])
        XCTAssertFalse(spec.message.contains("damaged"))
        XCTAssertEqual(app.windows.count, windows)
    }

    /// A refused edit keeps the engine's own reason, which says what is wrong with that edit; the
    /// app adds no generic line over it.
    func testARefusedEditKeepsTheEnginesReason() async throws {
        let store = try XCTUnwrap(app.session.stores["1"])
        guard
            case .failure(let e) = await store.send(
                command: .setProperty(intro, .notes(String(repeating: "n", count: 70_000))))
        else { return XCTFail("notes over the limit should be refused") }
        guard case .engine(.commandRefused, let reason) = e else { return XCTFail("\(e)") }
        let shown = app.describe(e)
        XCTAssertTrue(shown.contains("longer than"), "the engine says what is wrong: \(shown)")
        XCTAssertEqual(shown, e.detailText)
        XCTAssertFalse(shown.contains("invalid:"), "no lead-in: \(shown)")
        XCTAssertFalse(shown.contains(intro.raw), "no id: \(shown) from \(reason)")
    }

    /// What the close and quit confirmations say: the workspace by name, what is stopped or lost, and
    /// Cancel first (the Return key) wherever a stray key could stop a show.
    func testCloseAndQuitConfirmationsNameWhatIsStoppedAndDefaultToCancel() {
        let close = AlertSpec.closePlaying(workspace: "Hamlet")
        XCTAssertEqual(close.title, "Close “Hamlet” and stop its cues?")
        XCTAssertEqual(close.buttons, ["Cancel", "Close and Stop Cues"])
        XCTAssertEqual(AlertSpec.quitPlaying.buttons, ["Cancel", "Quit and Stop Cues"])
        XCTAssertEqual(AlertSpec.closeShowMode(workspace: "Hamlet").buttons.first, "Cancel")
        XCTAssertTrue(AlertSpec.closeShowMode(workspace: "Hamlet").title.contains("Hamlet"))
        XCTAssertEqual(AlertSpec.quitShowMode.buttons.first, "Cancel")
        XCTAssertEqual(AlertSpec.quitDisconnected.buttons, ["Cancel", "Quit Anyway"])
        XCTAssertEqual(AlertSpec.deleteAutosave(name: "Hamlet").buttons.first, "Cancel")
        let unsaved = AlertSpec.unsaved(workspace: "Hamlet")
        XCTAssertEqual(unsaved.title, "Do you want to save changes to “Hamlet”?")
        XCTAssertTrue(unsaved.message.contains("lost"), "it says what is lost: \(unsaved.message)")
        XCTAssertEqual(unsaved.buttons, ["Save", "Cancel", "Don’t Save"])
        let alert = AppKitAlerts.alert(close)
        XCTAssertEqual(alert.messageText, close.title)
        XCTAssertEqual(alert.informativeText, close.message)
        XCTAssertEqual(alert.buttons.map(\.title), close.buttons)
        for spec in [close, AlertSpec.quitPlaying, AlertSpec.quitShowMode, AlertSpec.quitDisconnected] {
            XCTAssertFalse(spec.buttons.contains("OK"), "buttons say the action: \(spec)")
            XCTAssertFalse(spec.message.isEmpty)
        }
    }

    func testAnErrorAlertsHeadlineAndNextStepAreSeparateAndItsButtonSaysDismiss() {
        let text = FailureText.message(.save, name: "Hamlet", .engine(code: .io, message: "os error 28 /Volumes/x"))
        let spec = AlertSpec.notice(text)
        XCTAssertEqual(spec.title, "“Hamlet” was not saved.")
        XCTAssertEqual(spec.message, loc("error.save.unreadable"))
        XCTAssertEqual(spec.buttons, ["Dismiss"])
        XCTAssertFalse(text.contains("os error"))
        XCTAssertFalse(FailureText.oneLine(text).contains("\n"), "the footer and the log take one line")
        XCTAssertEqual(AlertSpec.notice("Plain sentence.").message, "")
    }

    func testAlreadyOpenFromTheLauncherFrontsTheExistingWindowWithoutAnError() async throws {
        let url = try showFile("A")
        await app.openWorkspace(url: url)
        await assertEventually { app.windows.count == 2 }
        recents = [url]
        app.showLauncher()
        app.launcher.select(row: 0)
        app.launcher.openSelected()
        // The launcher closes once the engine has answered the open, which a fixed settle() can miss.
        await assertEventually { !(app.launcher.window?.isVisible ?? true) }
        XCTAssertEqual(app.windows.count, 2)
        XCTAssertTrue(alerts.errors.isEmpty)
    }

    // MARK: Sidebar

    /// Adds a second list "Second" to `doc` through the engine.
    private func addSecondList(_ doc: ModelID) async throws -> ModelID {
        let store = try XCTUnwrap(app.session.stores[doc])
        let id: ModelID = "00000000-0000-0000-0000-000000000002"
        guard case .success = await store.send(command: .addCueList(id: id, name: "Second", index: 1)) else {
            XCTFail("add_cue_list")
            return id
        }
        await assertEventually { store.model?.cueLists.count == 2 }
        return id
    }

    func testGoAndPlayheadKeysAddressTheListPickedInTheSidebar() async throws {
        let second = try await addSecondList("1")
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        wc.sidebar.listTable.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: false)
        XCTAssertEqual(wc.cueList.listID, second)
        await app.perform(.go).value
        XCTAssertEqual(transports(.go(list: second)), ["1"])
        XCTAssertTrue(transports(.go(list: "00000000-0000-0000-0000-000000000001")).isEmpty)
        wc.masthead.goButton.performClick(nil)  // the GO button follows the same list
        await assertEventually { transports(.go(list: second)).count == 2 }
    }

    func testActiveCuePanicGoesToTheWindowsOwnWorkspace() async throws {
        let other = try await addWorkspace()
        let wc = try XCTUnwrap(app.windows["1"])
        let intro: ModelID = "00000000-0000-0000-0000-00000000000a"
        await assertEventually { wc.sidebar.activeCues.contains(intro) }
        let row = try XCTUnwrap(wc.sidebar.activeCues.firstIndex(of: intro))
        let cell = try XCTUnwrap(
            wc.sidebar.activeTable.view(atColumn: 0, row: row, makeIfNecessary: true) as? ActiveCueCell)
        cell.panicButton.performClick(nil)
        await assertEventually { !transports(.panicCue(cue: intro)).isEmpty }
        XCTAssertEqual(transports(.panicCue(cue: intro)), ["1"])
        XCTAssertNotEqual(other, "1")
        cell.pauseButton.performClick(nil)
        await assertEventually { !transports(.pause(cue: intro)).isEmpty }
        XCTAssertEqual(transports(.pause(cue: intro)), ["1"])
    }

    // MARK: Helpers

    private func find(_ root: NSView, _ id: String) -> NSView? {
        if root.accessibilityIdentifier() == id { return root }
        for sub in root.subviews { if let hit = find(sub, id) { return hit } }
        return nil
    }

    // MARK: Find Missing Files (WS-03)

    /// A folder holding a copy of a.wav at each of `files` (paths relative to it).
    private func mediaFolder(_ files: [String]) throws -> URL {
        let dir = real.folder.appendingPathComponent("relink-\(UUID().uuidString)", isDirectory: true)
        let wav = try XCTUnwrap(
            Bundle(for: AppControllerTests.self).url(forResource: "TestShows", withExtension: nil)?
                .appendingPathComponent("Demo/media/a.wav"))
        for f in files {
            let to = dir.appendingPathComponent(f)
            try FileManager.default.createDirectory(
                at: to.deletingLastPathComponent(), withIntermediateDirectories: true)
            try FileManager.default.copyItem(at: wav, to: to)
        }
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private func searchRequests() -> [String] {
        engine.sent.compactMap {
            if case .request(_, .relink(let folder, let preview)) = $0, preview { return folder }
            return nil
        }
    }

    private var demo: WorkspaceWindowController { openWindow(app?.windows["1"]) }

    /// Door slam and Rain lose their files too (Radio's is missing in the test show): three cues
    /// broken by a missing file.
    private func breakDoorAndRain() async throws {
        let store = demo.store
        for (cue, file) in [(TestSnapshots.door, "media/gone-door.wav"), (TestSnapshots.rain, "media/gone-rain.wav")] {
            guard case .success = await store.send(command: .setProperty(cue, .media(file))) else {
                return XCTFail("media")
            }
        }
        await assertEventually("three cues are missing their file") {
            try? await self.advance()
            return MissingFilesWindowController.missingCues(in: store).map(\.id)
                == [TestSnapshots.door, TestSnapshots.rain, TestSnapshots.radio]
        }
    }

    private func toolsItem() throws -> NSMenuItem {
        try XCTUnwrap(MainMenu.make().tools.items.first { $0.action == #selector(AppDelegate.findMissingFiles(_:)) })
    }

    /// Tools > Find Missing Files as the menu bar runs it, `folder` chosen in the folder panel; the
    /// tool once its search has answered.
    @discardableResult
    private func chooseFindMissingFiles(_ folder: URL) async throws -> MissingFilesWindowController {
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        let item = try toolsItem()
        XCTAssertTrue(delegate.validateMenuItem(item), "the item is on")
        app.pickFolderURL = { folder }
        let tool = demo.missingFiles
        tool.presentSheet = { _ in }
        let before = searchRequests().count
        delegate.findMissingFiles(item)
        await assertEventually("the search answered") { searchRequests().count == before + 1 && !tool.isBusy }
        return tool
    }

    /// What the tool's table draws in `column` of `row`.
    private func toolCell(_ tool: MissingFilesWindowController, _ column: String, _ row: Int) -> NSView? {
        let col = tool.table.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
        return tool.table.view(atColumn: col, row: row, makeIfNecessary: true)
    }

    private func toolRows(_ tool: MissingFilesWindowController) -> [(cue: String, found: String, ticked: Bool)] {
        (0..<tool.table.numberOfRows).map { row in
            (
                (toolCell(tool, "cue", row) as? TextLineCell)?.label.stringValue ?? "",
                (toolCell(tool, "found", row) as? MissingFileFoundCell)?.label.stringValue ?? "",
                (toolCell(tool, "use", row) as? MissingFileTickCell)?.box.state == .on
            )
        }
    }

    /// The cue list's row for `cue`: its state icon says broken, and its Target cell draws the
    /// missing-file glyph (else the file glyph).
    private func listShowsMissing(_ cue: ModelID) -> (broken: Bool, missingGlyph: Bool)? {
        let ov = demo.cueList.outlineView
        guard let node = demo.cueList.node(cue) else { return nil }
        let row = ov.row(forItem: node)
        func cell(_ id: String) -> CueCell? {
            let col = ov.column(withIdentifier: NSUserInterfaceItemIdentifier(id))
            return row >= 0 && col >= 0 ? ov.view(atColumn: col, row: row, makeIfNecessary: true) as? CueCell : nil
        }
        guard let status = cell("status"), let target = cell("target") else { return nil }
        return (
            !status.images[1].isHidden && status.images[1].accessibilityLabel() == loc("cue.state.broken"),
            !target.chooseButton.isHidden
                && target.chooseButton.accessibilityLabel() == loc("cuelist.target.fileMissing")
        )
    }

    private func media(_ cue: ModelID) -> String? { demo.store.model?.cue(cue)?.raw["kind"]?["media"]?.stringValue }

    /// Flow: three cues with missing files, the Tools menu command, a folder chosen: the matches are
    /// listed, each ticked; one is unticked; Relink: the ticked cues lose their broken mark and their
    /// Target cell shows the file, the unticked one stays broken, and the summary counts both.
    func testThreeMissingFilesAreListedWithTickBoxesAndRelinkFixesTheTickedCues() async throws {
        try await breakDoorAndRain()
        await assertEventually {
            self.listShowsMissing(TestSnapshots.door).map { $0.broken && $0.missingGlyph } == true
        }
        let folder = try mediaFolder(["gone-door.wav", "deep/er/gone-rain.wav", "o.wav"])
        let tool = try await chooseFindMissingFiles(folder)
        XCTAssertEqual(searchRequests(), [folder.path])
        XCTAssertTrue(tool.window?.isVisible == true, "the tool's window is up")
        XCTAssertNil(tool.choiceSheet, "one file each: nothing to ask")
        let rows = toolRows(tool)
        XCTAssertEqual(rows.map(\.cue), ["2.1  Door slam", "2.2  Rain", "2.3  Radio"])
        XCTAssertEqual(
            rows.map(\.found), ["gone-door.wav", "deep/er/gone-rain.wav", "o.wav"],
            "shown from the searched folder down, which the tool names above the list")
        XCTAssertEqual(tool.folderLabel.stringValue, folder.path)
        XCTAssertEqual(
            (toolCell(tool, "found", 1) as? MissingFileFoundCell)?.label.toolTip,
            folder.appendingPathComponent("deep/er/gone-rain.wav").standardizedFileURL.path, "the full path")
        XCTAssertEqual(rows.map(\.ticked), [true, true, true])
        XCTAssertEqual(
            tool.summaryLabel.stringValue,
            MissingFilesWindowController.searchSummary(found: 3, missing: 3, truncated: false, capped: false))
        XCTAssertTrue(tool.summaryLabel.stringValue.contains("3 of 3"), tool.summaryLabel.stringValue)
        XCTAssertNil(media(TestSnapshots.door).flatMap { $0.contains("relink-") ? $0 : nil }, "nothing changed yet")

        // Rain is unticked, as the operator clicks its box.
        let rainBox = try XCTUnwrap((toolCell(tool, "use", 1) as? MissingFileTickCell)?.box)
        rainBox.performClick(nil)
        XCTAssertEqual(toolRows(tool).map(\.ticked), [true, false, true])
        XCTAssertTrue(tool.relinkButton.isEnabled)
        tool.relinkButton.performClick(nil)
        await assertEventually("Door slam and Radio lose their broken mark and show the file") {
            try? await self.advance()
            return self.listShowsMissing(TestSnapshots.door).map { !$0.broken && !$0.missingGlyph } == true
                && self.listShowsMissing(TestSnapshots.radio).map { !$0.broken && !$0.missingGlyph } == true
        }
        XCTAssertEqual(listShowsMissing(TestSnapshots.rain).map { $0.broken && $0.missingGlyph }, true)
        XCTAssertEqual(media(TestSnapshots.rain), "media/gone-rain.wav", "the unticked cue is left alone")
        // The list can redraw from the model change before the tool has the engine's answer, so the
        // tool's rows and summary are waited for too.
        let summary = MissingFilesWindowController.relinkSummary(relinked: 2, left: 1)
        await assertEventually("the tool shows the answer") { !tool.isBusy && tool.summaryLabel.stringValue == summary }
        XCTAssertEqual(toolRows(tool).map(\.cue), ["2.2  Rain"], "the relinked rows leave the list")
        XCTAssertTrue(demo.store.logEntries.contains { $0.message == summary })
    }

    /// The Find Missing Files summaries count files (a cue's or a stage mask's), one or many, never "file(s)".
    func testFindMissingFilesSummariesUseSingularAndPlural() {
        XCTAssertEqual(
            MissingFilesWindowController.relinkSummary(relinked: 2, left: 1),
            "Relinked 2 files. 1 file is still missing.")
        XCTAssertEqual(
            MissingFilesWindowController.relinkSummary(relinked: 1, left: 3),
            "Relinked 1 file. 3 files are still missing.")
        XCTAssertEqual(
            MissingFilesWindowController.relinkSummary(relinked: 3, left: 0),
            "Relinked 3 files. No file is missing now.")
        XCTAssertEqual(
            MissingFilesWindowController.searchSummary(found: 1, missing: 1, truncated: false, capped: false),
            "Found 1 of 1 missing file.")
        XCTAssertEqual(
            MissingFilesWindowController.searchSummary(found: 2, missing: 3, truncated: false, capped: false),
            "Found 2 of 3 missing files. 1 not found.")
    }

    /// Flow: two files of the same name found for one cue: a sheet asks which one; the one picked is
    /// listed ticked and Relink uses it.
    func testTwoFilesOfTheSameNameForOneCueAskWhichOne() async throws {
        let folder = try mediaFolder(["x/o.wav", "y/o.wav"])
        let tool = try await chooseFindMissingFiles(folder)
        let sheet = try XCTUnwrap(tool.choiceSheet, "a sheet asks")
        XCTAssertTrue(sheet.questionLabel.stringValue.contains("Radio"), sheet.questionLabel.stringValue)
        XCTAssertTrue(sheet.questionLabel.stringValue.contains("o.wav"), sheet.questionLabel.stringValue)
        let x = folder.appendingPathComponent("x/o.wav").standardizedFileURL.path
        let y = folder.appendingPathComponent("y/o.wav").standardizedFileURL.path
        XCTAssertEqual(sheet.table.numberOfRows, 2)
        XCTAssertEqual(
            (0..<2).map {
                (sheet.table.view(atColumn: 0, row: $0, makeIfNecessary: true) as? TextLineCell)?.label
                    .stringValue
            }, ["x/o.wav", "y/o.wav"])
        XCTAssertEqual(
            (sheet.table.view(atColumn: 0, row: 0, makeIfNecessary: true) as? TextLineCell)?.label.toolTip, x)
        // Until the operator picks, the row says how many were found and is not ticked.
        XCTAssertEqual(toolRows(tool).first?.found, String(format: loc("missingFiles.found.several"), 2))
        XCTAssertEqual(toolRows(tool).first?.ticked, false)
        XCTAssertFalse(tool.relinkButton.isEnabled)
        sheet.table.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: false)
        sheet.useButton.performClick(nil)
        XCTAssertNil(tool.choiceSheet)
        XCTAssertEqual(toolRows(tool).first?.found, "y/o.wav")
        XCTAssertEqual(toolRows(tool).first?.ticked, true)
        tool.relinkButton.performClick(nil)
        await assertEventually { self.media(TestSnapshots.radio) == y }
        await assertEventually("Radio is no longer broken") {
            try? await self.advance()
            return self.listShowsMissing(TestSnapshots.radio).map { !$0.broken } == true
        }
    }

    /// Skip leaves the cue as it is; its row offers the choice again.
    func testSkippingTheChoiceLeavesTheCueAndItsRowCanAskAgain() async throws {
        let tool = try await chooseFindMissingFiles(try mediaFolder(["x/o.wav", "y/o.wav"]))
        try XCTUnwrap(tool.choiceSheet).skipButton.performClick(nil)
        XCTAssertNil(tool.choiceSheet)
        XCTAssertEqual(toolRows(tool).first?.ticked, false)
        XCTAssertFalse(tool.relinkButton.isEnabled)
        let pick = try XCTUnwrap((toolCell(tool, "found", 0) as? MissingFileFoundCell)?.pickButton)
        XCTAssertFalse(pick.isHidden)
        pick.performClick(nil)
        XCTAssertNotNil(tool.choiceSheet, "the row's button asks again")
    }

    /// Flow: no cue is missing a file: the menu item is off. A cue whose file goes missing turns it
    /// on; Show Mode turns it off.
    func testNoMissingFileDisablesTheMenuItem() async throws {
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        let item = try toolsItem()
        let tools = MainMenu.make().tools.items
        XCTAssertEqual(
            tools.firstIndex { $0.action == #selector(AppDelegate.findMissingFiles(_:)) },
            tools.firstIndex { $0.action == #selector(AppDelegate.revealTargetFile(_:)) }.map { $0 + 1 },
            "after Reveal Target File, as QLab places its file search")
        XCTAssertEqual(item.title, loc("menu.tools.findMissingFiles"))
        XCTAssertFalse(
            MainMenu.make().bar.items.compactMap(\.submenu).first { $0.title == "File" }!.items.contains {
                $0.title == loc("menu.tools.findMissingFiles")
            })
        XCTAssertTrue(delegate.validateMenuItem(item), "Radio's file is missing")
        guard case .success = await demo.store.send(command: .setProperty(TestSnapshots.radio, .media("media/r.wav")))
        else { return XCTFail("media") }
        await assertEventually("no cue is missing a file") {
            try? await self.advance()
            return MissingFilesWindowController.missingCues(in: self.demo.store).isEmpty
        }
        XCTAssertFalse(delegate.validateMenuItem(item))
        // Chosen anyway (a stale menu), it opens nothing and asks for no folder.
        var asked = false
        app.pickFolderURL = {
            asked = true
            return nil
        }
        await app.findMissingFiles(on: demo.store)
        XCTAssertFalse(asked)
        XCTAssertNil(demo.existingMissingFiles)

        guard case .success = await demo.store.send(command: .setProperty(TestSnapshots.radio, .media("media/o.wav")))
        else { return XCTFail("media") }
        await assertEventually {
            try? await self.advance()
            return delegate.validateMenuItem(item)
        }
        demo.setShowMode(true)
        await assertEventually { self.demo.isShowMode }
        XCTAssertFalse(delegate.validateMenuItem(item), "not in Show Mode")
        await app.findMissingFiles(on: demo.store)
        XCTAssertFalse(asked)
    }

    /// Show Mode puts the tool away, a question it was asking included, and its Relink sends nothing.
    func testShowModeClosesTheToolAndItsQuestion() async throws {
        let tool = try await chooseFindMissingFiles(try mediaFolder(["x/o.wav", "y/o.wav"]))
        let sheet = try XCTUnwrap(tool.choiceSheet)
        demo.setShowMode(true)
        await assertEventually { self.demo.isShowMode }
        XCTAssertNil(tool.choiceSheet)
        XCTAssertNil(sheet.onDone)
        XCTAssertFalse(tool.window?.isVisible == true)
        let edits = engine.sent.filter { if case .command = $0 { return true } else { return false } }.count
        await tool.relink()
        await tool.chooseFolderAndSearch()
        XCTAssertEqual(engine.sent.filter { if case .command = $0 { return true } else { return false } }.count, edits)
        XCTAssertEqual(searchRequests().count, 1)
    }

    /// Flow: a folder too large to walk in full: the summary says the search was cut short.
    func testAFolderTooLargeToWalkSaysTheSearchWasCutShort() async throws {
        // Deeper than the engine walks (16 levels): the walk stops there and says so.
        let deep = (1...18).map { "d\($0)" }.joined(separator: "/")
        let tool = try await chooseFindMissingFiles(try mediaFolder(["\(deep)/o.wav"]))
        XCTAssertTrue(
            tool.summaryLabel.stringValue.contains(loc("missingFiles.summary.truncated")), tool.summaryLabel.stringValue
        )
        XCTAssertTrue(
            tool.summaryLabel.stringValue.contains(String(format: loc("missingFiles.summary.notFound"), 1)),
            tool.summaryLabel.stringValue)
        XCTAssertEqual(tool.table.numberOfRows, 0)
        XCTAssertFalse(tool.relinkButton.isEnabled)
    }

    /// Flow: one undo step puts every relinked cue back on its old reference.
    func testOneUndoStepRestoresTheOldReferences() async throws {
        try await breakDoorAndRain()
        let before = [TestSnapshots.door, TestSnapshots.rain, TestSnapshots.radio].map(media)
        let tool = try await chooseFindMissingFiles(try mediaFolder(["gone-door.wav", "gone-rain.wav", "o.wav"]))
        XCTAssertEqual(toolRows(tool).map(\.ticked), [true, true, true])
        tool.relinkButton.performClick(nil)
        await assertEventually {
            [TestSnapshots.door, TestSnapshots.rain, TestSnapshots.radio].allSatisfy {
                self.media($0)?.contains("relink-") == true
            }
        }
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        delegate.undoEdit(nil)
        await assertEventually("one undo step puts all three back") {
            [TestSnapshots.door, TestSnapshots.rain, TestSnapshots.radio].map(self.media) == before
        }
        await assertEventually("broken again") {
            try? await self.advance()
            return self.listShowsMissing(TestSnapshots.door)?.broken == true
                && self.listShowsMissing(TestSnapshots.radio)?.broken == true
        }
    }

    /// A cue edited to another file after the search keeps the edit: Relink leaves it alone.
    func testACueEditedAfterTheSearchKeepsItsEdit() async throws {
        let tool = try await chooseFindMissingFiles(try mediaFolder(["o.wav"]))
        guard case .success = await demo.store.send(command: .setProperty(TestSnapshots.radio, .media("media/r.wav")))
        else { return XCTFail("media") }
        await assertEventually { self.media(TestSnapshots.radio) == "media/r.wav" }
        let edits = engine.sent.filter { if case .command = $0 { return true } else { return false } }.count
        await tool.relink()
        XCTAssertEqual(media(TestSnapshots.radio), "media/r.wav")
        XCTAssertEqual(
            engine.sent.filter { if case .command = $0 { return true } else { return false } }.count, edits,
            "nothing left to send")
    }

    /// A search that fails says so in the tool and changes nothing.
    func testAFailedSearchSaysSo() async throws {
        let tool = try await chooseFindMissingFiles(real.folder.appendingPathComponent("no-such-folder"))
        XCTAssertTrue(
            tool.summaryLabel.stringValue.hasPrefix(
                String(format: loc("missingFiles.failed"), "").trimmingCharacters(
                    in: .whitespaces)), tool.summaryLabel.stringValue)
        XCTAssertEqual(tool.table.numberOfRows, 0)
        XCTAssertTrue(alerts.errors.isEmpty, "not modal")
    }

    /// A relink whose answer cannot be read says so in the tool and keeps the rows to try again.
    func testARelinkThatFailsSaysSoAndKeepsTheRows() async throws {
        let tool = try await chooseFindMissingFiles(try mediaFolder(["o.wav"]))
        engine.garbleResults = true
        await tool.relink()
        engine.garbleResults = false
        XCTAssertTrue(
            tool.summaryLabel.stringValue.hasPrefix(
                String(format: loc("missingFiles.relinkFailed"), "").trimmingCharacters(in: .whitespaces)),
            tool.summaryLabel.stringValue)
        XCTAssertNotEqual(
            loc("missingFiles.relinkFailed"), "missingFiles.relinkFailed", "the message is in the strings")
        XCTAssertFalse(
            tool.summaryLabel.stringValue.hasPrefix(
                String(format: loc("missingFiles.failed"), "").trimmingCharacters(in: .whitespaces)),
            "a failed relink is not called a failed search")
        XCTAssertEqual(toolRows(tool).map(\.cue), ["2.3  Radio"])
        XCTAssertTrue(tool.relinkButton.isEnabled, "it can be tried again")
        XCTAssertTrue(alerts.errors.isEmpty, "not modal")
    }

    func testCancellingTheFolderPanelSearchesNothing() async throws {
        keyDoc = "1"
        app.pickFolderURL = { nil }
        await app.findMissingFiles(on: demo.store)
        XCTAssertTrue(searchRequests().isEmpty)
        XCTAssertTrue(demo.missingFiles.window?.isVisible == true, "the tool stays up to choose a folder")
    }

    func testTheWarningsRowButtonOpensTheTool() async throws {
        let folder = try mediaFolder([])
        app.pickFolderURL = { folder }
        demo.warningsPage.onRelink?()
        await assertEventually { self.searchRequests() == [folder.path] }
        await assertEventually { !self.demo.missingFiles.isBusy }
        XCTAssertEqual(
            demo.missingFiles.summaryLabel.stringValue,
            MissingFilesWindowController.searchSummary(found: 0, missing: 1, truncated: false, capped: false))
    }

    /// Flow: a cue plays while the search walks a folder: no dropout (the engine's xrun and disk
    /// underrun counters stay at zero) and the cue plays on in time.
    func testPlaybackHasNoDropoutWhileTheSearchRuns() async throws {
        let store = demo.store
        let tone = real.folder.appendingPathComponent("tone-\(UUID().uuidString).wav")
        try writeWAV(tone, seconds: 20, rate: 48_000)
        guard case .success = await store.send(command: .setProperty(TestSnapshots.door, .media(tone.path))) else {
            return XCTFail("media")
        }
        await assertEventually("probed") {
            try? await self.advance()
            return store.mediaDurations[TestSnapshots.door]?.file != nil
        }
        guard case .success = await store.transport(.start(cue: TestSnapshots.door)) else { return XCTFail("start") }
        try await advance(0.5)
        await assertEventually { store.cueStates[TestSnapshots.door]?.state == .running }
        let startXruns = store.status?.xruns ?? 0
        let startUnderrun = store.status?.disk.underrunFrames ?? 0
        let startPosition = try XCTUnwrap(store.progress[TestSnapshots.door]?.position)
        // A folder with many files to walk, and Radio's file deep inside it.
        var files = (0..<1500).map { "bulk/\($0 / 100)/f\($0).txt" }
        files.append("bulk/9/o.wav")
        let folder = try mediaFolder([])
        for f in files.dropLast() {
            let url = folder.appendingPathComponent(f)
            try FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            FileManager.default.createFile(atPath: url.path, contents: Data())
        }
        try FileManager.default.copyItem(at: tone, to: folder.appendingPathComponent(files.last!))
        keyDoc = "1"
        app.pickFolderURL = { folder }
        let tool = demo.missingFiles
        let search = Task { await app.findMissingFiles(on: store) }
        // The show goes on while the walk runs: two seconds of device time, a tenth at a time.
        for _ in 0..<20 { try await advance(0.1) }
        await search.value
        await assertEventually { !tool.isBusy }
        XCTAssertEqual(toolRows(tool).map(\.cue), ["2.3  Radio"])
        await assertEventually("a status after the search") {
            try? await self.advance(0.1)
            return store.status != nil
        }
        try await advance(1)
        let status = try XCTUnwrap(store.status)
        XCTAssertEqual(status.xruns, startXruns, "no dropout")
        XCTAssertEqual(status.disk.underrunFrames, startUnderrun, "no disk underrun")
        XCTAssertEqual(store.cueStates[TestSnapshots.door]?.state, .running)
        let position = try XCTUnwrap(store.progress[TestSnapshots.door]?.position)
        // 2.1 s or more of device time went by: the cue moved on with it, never held up.
        XCTAssertGreaterThanOrEqual(position - startPosition, 2.0, "\(startPosition) -> \(position)")
    }

    // MARK: Crash reports (DX-04)

    func testRevealCrashReportsShowsOnlyTheFoldersThatExist() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let present = root.appendingPathComponent("Crashes")
        try FileManager.default.createDirectory(at: present, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        var revealed: [[URL]] = []
        app.revealInFinder = { revealed.append($0) }
        app.crashFolders = { [present, root.appendingPathComponent("DiagnosticReports")] }
        app.revealCrashReports()
        XCTAssertEqual(revealed, [[present]])
        XCTAssertFalse(alerts.log.contains { $0.hasPrefix("info:") })
    }

    func testRevealCrashReportsSaysSoWhenThereAreNone() {
        var revealed = 0
        app.revealInFinder = { _ in revealed += 1 }
        app.crashFolders = { [URL(fileURLWithPath: "/nonexistent/openLab-crashes")] }
        app.revealCrashReports()
        XCTAssertEqual(revealed, 0)
        XCTAssertTrue(alerts.log.contains("info:" + loc("crash.none")))
    }

    func testHelpMenuHasTheCrashReportsItem() {
        let titles = MainMenu.make().help.items.map(\.title)
        XCTAssertTrue(titles.contains(loc("menu.help.crashReports")))
    }

    func testHelpMenuLicencesItemOpensTheBundledTexts() throws {
        let help = MainMenu.make().help
        let item = try XCTUnwrap(help.items.first { $0.title == loc("menu.help.licences") })
        XCTAssertEqual(item.action, #selector(AppDelegate.showLicences(_:)))
        let bundle = Bundle(for: AppController.self)
        var opened: [URL] = []
        app.licenceBundle = bundle
        app.openLicences = { opened = $0 }
        let delegate = AppDelegate()
        delegate.appController = app
        delegate.showLicences(item)
        XCTAssertEqual(opened.map(\.lastPathComponent), ["LICENSE", "THIRD-PARTY-NOTICES.txt"])
        for url in opened { XCTAssertTrue(FileManager.default.fileExists(atPath: url.path)) }
    }

    func testHelpLicencesSaysSoWhenTheBundleLacksTheTexts() {
        var opened = 0
        app.licenceBundle = Bundle(path: NSTemporaryDirectory()) ?? .main
        app.openLicences = { _ in opened += 1 }
        app.showLicences()
        XCTAssertEqual(opened, 0)
        XCTAssertTrue(alerts.log.contains("info:" + loc("licences.missing")))
    }

    func testAnUncleanPreviousRunIsAnnouncedInTheFooterAndACleanOneIsNot() async throws {
        let wc = try XCTUnwrap(app.allWindows.first)
        // This engine is the first to run in its folder: nothing to announce.
        await app.announcePreviousRun(on: wc.store)
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, "")
        // In another folder the app's own launch path starts an engine, which is killed, and
        // starts the next one there: its log says the run before it did not end cleanly.
        let dir = real.folder.appendingPathComponent("crashed", isDirectory: true)
        let info = dir.appendingPathComponent("openLab/engine.json")
        let processes = SystemEngineProcesses(
            infoURL: info, watchStderr: false,
            arguments: TestEngineOptions(clock: .stepped, appSupport: dir).engineArguments, watchStdin: true)
        func started(_ pid: Int32) async -> Bool {
            await eventually {
                if case .success(let i) = processes.readInfo() { return i.pid == pid } else { return false }
            }
        }
        let first = try processes.spawnEngine()
        let up = await started(first)
        XCTAssertTrue(up)
        processes.signal(first, .kill)
        await assertEventually { !processes.isEngine(first) }
        let second = try processes.spawnEngine()
        addTeardownBlock { @MainActor in
            processes.signal(second, .kill)
            _ = await eventually { !processes.isEngine(second) }
        }
        let upAgain = await started(second)
        XCTAssertTrue(upAgain)
        try await moveToANewEngineRun(info)
        let rebound = try XCTUnwrap(app.allWindows.first)
        await app.announcePreviousRun(on: rebound.store)
        XCTAssertEqual(rebound.footer.noticeLabel.stringValue, loc("crash.previousRun"))
    }

    // MARK: Window order and engine restarts

    func testWindowsAreInOpenOrderWithTenOrMoreWorkspaces() async throws {
        // The engine holds at most 8 docs and never reuses an id: open and close some first.
        for _ in 0..<7 {
            let doc = try await addWorkspace()
            _ = await app.session.close(doc: doc, discardChanges: true)
            await assertEventually { app.windows[doc] == nil }
        }
        for _ in 0..<3 { _ = try await addWorkspace() }
        XCTAssertEqual(app.allWindows.count, 4)
        let order = app.allWindows.compactMap { wc in app.session.doc(of: wc.store)?.raw }
        XCTAssertEqual(order, ["1", "9", "10", "11"], "\"10\" after \"9\", not after \"1\"")
    }

    func testANewEngineRunKeepsEveryWindowAndRebindsItByReopeningItsFile() async throws {
        let a = try showFile("A")
        await app.openWorkspace(url: a)
        await assertEventually { app.windows.count == 2 && app.session.stores.values.allSatisfy { $0.model != nil } }
        await settle()
        let demoPath = try XCTUnwrap(app.session.stores["1"]?.document?.path)
        let before = app.allWindows.map(ObjectIdentifier.init)
        try await moveToANewEngineRun()
        XCTAssertEqual(
            app.allWindows.map(ObjectIdentifier.init), before,
            "the same windows, none made twice: \(app.windows.mapValues { $0.store.model?.name ?? "-" })")
        XCTAssertEqual(Set(app.windows.keys), ["0", "1"], "under the new run's doc ids")
        XCTAssertEqual(app.windows["0"]?.store.model?.name, "Demo")
        XCTAssertEqual(app.windows["1"]?.store.model?.name, "A")
        let reopened = engine.sentOn.compactMap { m -> String? in
            if case .request(_, .open(let path, _, _)) = m.message { return path }
            return nil
        }
        XCTAssertEqual(reopened, [a.path, demoPath, a.path], "\(alerts.log) \(alerts.errors)")
    }

    /// The engine the app talks to is killed and a new one (a new run, its own engine.json) is the one
    /// it finds when it reconnects; returns once every window is reattached.
    private func moveToANewEngineRun(_ info: URL? = nil) async throws {
        if let info {
            infoURL = info
        } else {
            let next = try await TestEngine.start()
            addTeardownBlock { @MainActor in next.stop() }
            infoURL = next.infoURL
        }
        real.kill()
        var reattached = false
        let sub = app.session.events.sink { if case .reattached = $0 { reattached = true } }
        defer { sub.cancel() }
        let done = await eventually {
            await self.sessionScheduler.fire()
            return reattached
        }
        XCTAssertTrue(done)
        await assertEventually { app.session.stores.values.allSatisfy { $0.connectionState == .connected } }
    }

    // MARK: Find (ED-09) and the Network cue key

    private func findMenuItems() throws -> [NSMenuItem] {
        let edit = MainMenu.make().edit
        return try XCTUnwrap(edit.items.first { $0.title == loc("menu.edit.find") }?.submenu).items
    }

    private func keyDown(_ chars: String, _ flags: NSEvent.ModifierFlags, code: UInt16) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
                characters: chars, charactersIgnoringModifiers: chars.lowercased(), isARepeat: false, keyCode: code))
    }

    func testFindMenuHasQLabsKeysAndDrivesTheKeyWindowsWorkspace() async throws {
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        let wc = try XCTUnwrap(app.windows["1"])
        let items = try findMenuItems()
        XCTAssertEqual(
            items.map { [$0.action.map(NSStringFromSelector) ?? "", $0.keyEquivalent] },
            [["showFind:", "f"], ["findNextCue:", "g"], ["findPreviousCue:", "G"]])
        XCTAssertTrue(items.allSatisfy { $0.keyEquivalentModifierMask == [.command] }, "AppKit reads G as Shift-G")
        XCTAssertTrue(items.allSatisfy { delegate.validateMenuItem($0) })

        delegate.showFind(items[0])
        XCTAssertTrue(wc.find.isOpen)
        wc.findBar.field.stringValue = "a.wav"
        wc.setFindQuery("a.wav")
        delegate.findNextCue(items[1])
        XCTAssertEqual(wc.cueList.selectedIDs(), [TestSnapshots.intro])
        delegate.findPreviousCue(items[2])
        XCTAssertEqual(wc.cueList.selectedIDs(), [TestSnapshots.intro], "one match: Previous wraps onto it")

        // Cmd-G with the bar closed opens it, as Cmd-F does.
        wc.closeFind()
        delegate.findNextCue(items[1])
        XCTAssertTrue(wc.find.isOpen)

        // Off in Show Mode, in the menu and in the window.
        wc.setShowMode(true)
        XCTAssertTrue(items.allSatisfy { !delegate.validateMenuItem($0) })
        delegate.showFind(items[0])
        XCTAssertFalse(wc.find.isOpen)
    }

    func testFindKeysAreNotTakenByTheKeyMonitor() async throws {
        keyDoc = "1"
        let saved = NSApp.mainMenu
        NSApp.mainMenu = MainMenu.make().bar
        defer { NSApp.mainMenu = saved }
        for (chars, flags, code) in [
            ("f", NSEvent.ModifierFlags.command, UInt16(3)), ("g", .command, 5), ("G", [.command, .shift], 5),
        ] {
            let event = try keyDown(chars, flags, code: code)
            XCTAssertTrue(app.handleKeyDown(event) === event, "\(chars) reaches the menu")
        }
        await settle()
        XCTAssertTrue(panics().isEmpty)
    }

    func testEscPanicsWhetherOrNotTheFindFieldHasTheFocus() async throws {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }
        wc.openFind()
        // The cursor is in the field: the app-wide monitor panics and passes Esc on; the field then closes the bar.
        XCTAssertTrue(wc.findBar.fieldHasFocus)
        let esc = try escEvent()
        XCTAssertTrue(app.handleKeyDown(esc) === esc)
        await assertEventually { panics().count == 1 }
        XCTAssertTrue(wc.find.isOpen, "the monitor itself leaves the bar to the field")
        _ = wc.findBar.control(
            wc.findBar.field, textView: NSTextView(), doCommandBy: #selector(NSResponder.cancelOperation(_:)))
        XCTAssertFalse(wc.find.isOpen)
        // Bar open, cursor in the cue list: Esc still panics, and does not close the bar.
        wc.openFind()
        window.makeFirstResponder(wc.cueList.outlineView)
        XCTAssertFalse(wc.findBar.fieldHasFocus)
        _ = app.handleKeyDown(try escEvent())
        await assertEventually { panics().count == 2 }
        await settle()
        XCTAssertEqual(panics().count, 2)
        XCTAssertTrue(wc.find.isOpen)
    }

    func testNetworkCueFromTheCuesMenuAndCmd8() async throws {
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        let bar = MainMenu.make().bar
        let items = bar.items.compactMap(\.submenu).flatMap(\.items)
        let entry = try XCTUnwrap(items.first { $0.keyEquivalent == "8" && $0.keyEquivalentModifierMask == [.command] })
        XCTAssertEqual(entry.representedObject as? String, "network")
        XCTAssertTrue(delegate.validateMenuItem(entry))
        func added() -> [JSONValue] {
            engine.sentOn.compactMap {
                if case .command(_, let c, _) = $0.message, c.json["type"]?.stringValue == "add_cue" { return c.json }
                return nil
            }
        }
        delegate.newCue(entry)
        await assertEventually { added().count == 1 }
        let kind = try XCTUnwrap(added().first?["cue"]?["kind"])
        XCTAssertEqual(kind["type"]?.stringValue, "network")
        let desk = try XCTUnwrap(app.session.stores["1"]?.model?.networkPatches.first)
        XCTAssertEqual(kind["destination"]?.stringValue, desk.id.raw)
        app.windows["1"]?.setShowMode(true)
        XCTAssertFalse(delegate.validateMenuItem(entry), "no new cues in Show Mode")
    }

    // MARK: Show Mode layout and quiet (SM-01, SM-03, NFR-10)

    func testShowModeHidesToolbarAndInspectorAndEditModeBringsBackTheChoice() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.setVisible(.inspector, false)
        XCTAssertTrue(wc.isVisible(.toolbar))
        wc.setShowMode(true)
        XCTAssertFalse(wc.isVisible(.toolbar), "hidden, not just disabled")
        XCTAssertFalse(wc.isVisible(.inspector))
        XCTAssertTrue(wc.isVisible(.masthead), "the masthead toggle is independent of Show Mode")
        XCTAssertTrue(wc.cueList.view.superview != nil && !wc.cueList.view.isHidden)
        XCTAssertNil(wc.footer.toggles[.toolbar], "the footer has one button for the GO area and toolbar")
        XCTAssertFalse(wc.footer.toggles[.inspector]?.isEnabled ?? true)
        wc.setVisible(.inspector, true)
        XCTAssertFalse(wc.isVisible(.inspector), "a toggle cannot bring it back in Show Mode")
        wc.setShowMode(false)
        XCTAssertTrue(wc.isVisible(.toolbar))
        XCTAssertFalse(wc.isVisible(.inspector), "the choice made before Show Mode is back")
        XCTAssertEqual(wc.footer.toggles[.inspector]?.state, .off)
    }

    func testViewMenuGreysTheAreasShowModeHidesAndTheModeItemThatDoesNotApply() async throws {
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        let wc = try XCTUnwrap(app.windows["1"])
        let items = MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items)
        func layout(_ area: LayoutArea) throws -> NSMenuItem {
            try XCTUnwrap(
                items.first {
                    $0.action == #selector(AppDelegate.toggleLayoutArea(_:)) && MainMenu.layoutArea(of: $0) == area
                })
        }
        let enterShow = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.enterShowMode(_:)) })
        let enterEdit = try XCTUnwrap(items.first { $0.action == #selector(AppDelegate.enterEditMode(_:)) })
        XCTAssertTrue(delegate.validateMenuItem(enterShow))
        XCTAssertFalse(delegate.validateMenuItem(enterEdit))
        XCTAssertTrue(delegate.validateMenuItem(try layout(.inspector)))
        wc.setShowMode(true)
        XCTAssertFalse(delegate.validateMenuItem(enterShow))
        XCTAssertTrue(delegate.validateMenuItem(enterEdit))
        XCTAssertFalse(delegate.validateMenuItem(try layout(.inspector)))
        XCTAssertFalse(delegate.validateMenuItem(try layout(.toolbar)))
        XCTAssertTrue(delegate.validateMenuItem(try layout(.masthead)))
        XCTAssertTrue(delegate.validateMenuItem(try layout(.sidebar)))
        app.toggleLayout(.inspector)
        XCTAssertFalse(wc.isVisible(.inspector))
    }

    /// Command-I (the View menu's Inspector chord) toggles the inspector and is not a key nobody handled:
    /// the key monitor lets it on to the menu and the system does not beep.
    func testCommandITogglesTheInspectorWithNoBeep() async throws {
        keyDoc = "1"
        var beeps = 0
        app.beep = { beeps += 1 }
        let delegate = AppDelegate()
        delegate.appController = app
        let wc = try XCTUnwrap(app.windows["1"])
        let item = try menuItem(#selector(AppDelegate.toggleLayoutArea(_:)), titled: loc("menu.view.inspector"))
        let event = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [.command], timestamp: 0, windowNumber: 0,
                context: nil, characters: "i", charactersIgnoringModifiers: "i", isARepeat: false, keyCode: 34))
        XCTAssertEqual(item.keyEquivalent, event.charactersIgnoringModifiers)
        XCTAssertEqual(item.keyEquivalentModifierMask, event.modifierFlags.intersection(.deviceIndependentFlagsMask))
        XCTAssertTrue(delegate.validateMenuItem(item))
        let before = wc.isVisible(.inspector)
        XCTAssertTrue(app.handleKeyDown(event) === event, "the monitor passes it on to the menu")
        delegate.toggleLayoutArea(item)
        XCTAssertNotEqual(wc.isVisible(.inspector), before)
        delegate.toggleLayoutArea(item)
        XCTAssertEqual(wc.isVisible(.inspector), before)
        XCTAssertEqual(beeps, 0)
    }

    // MARK: View > Warnings and Tools > Jump to Targets

    private func menuItem(_ action: Selector, titled title: String? = nil) throws -> NSMenuItem {
        try XCTUnwrap(
            MainMenu.make().bar.items.compactMap(\.submenu).flatMap(\.items).first {
                $0.action == action && (title == nil || $0.title == title)
            },
            NSStringFromSelector(action))
    }

    /// Cmd-B opens the status window on its Warnings page with the broken cue listed, in Show Mode too;
    /// the sidebar is not touched.
    func testWarningsFromTheViewMenu() async throws {
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        let wc = try XCTUnwrap(app.windows["1"])
        let item = try menuItem(#selector(AppDelegate.showWorkspaceStatus(_:)), titled: loc("menu.view.warnings"))
        XCTAssertEqual(item.keyEquivalent, "b")
        XCTAssertEqual(item.keyEquivalentModifierMask, [.command])
        for showMode in [false, true] {
            wc.setShowMode(showMode)
            wc.existingStatusWindow?.close()
            wc.setVisible(.sidebar, false)
            XCTAssertTrue(delegate.validateMenuItem(item))
            delegate.showWorkspaceStatus(item)
            let status = try XCTUnwrap(wc.existingStatusWindow)
            XCTAssertTrue(status.window?.isVisible == true)
            XCTAssertEqual(status.page, .warnings)
            XCTAssertFalse(wc.isVisible(.sidebar), "the sidebar has no Warnings list to open")
            await assertEventually { !status.warnings.rows.isEmpty }
        }
        keyDoc = nil
        XCTAssertFalse(delegate.validateMenuItem(item), "no workspace in front")
    }

    private func jumpCue(_ id: String, _ kind: JSONValue) -> JSONValue {
        var c = TestSnapshots.cueJSON(id: id, number: nil, name: id, kind: kind)
        c.set("triggers", .object(["hotkey": .null, "osc": .null]))
        c.set("second_trigger", .string("nothing"))
        c.set("second_trigger_on_release", .bool(false))
        return c
    }

    /// A Fade cue targets Intro: with the Fade selected, the item selects Intro as a click would
    /// (inspector and playhead follow). An Audio cue has no cue target: the item is off. Several
    /// selected cues: every target is selected, the first scrolled into view, through two collapsed
    /// groups, in a list taller than the window. Show Mode allows it; a cell being edited does not.
    func testJumpToTargets() async throws {
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let lst = try XCTUnwrap(wc.cueList.listID)
        let item = try menuItem(#selector(AppDelegate.jumpToTargets(_:)))
        XCTAssertEqual(item.keyEquivalent, "j")
        XCTAssertEqual(item.keyEquivalentModifierMask, [.command, .option])
        let list = wc.cueList
        list.selectAsUser([TestSnapshots.door])
        XCTAssertFalse(delegate.validateMenuItem(item), "an audio cue's file is not a cue target")

        for showMode in [false, true] {
            wc.setShowMode(showMode)
            list.selectAsUser([intro])
            list.selectAsUser([fade])
            await assertEventually { store.engineHeads[lst] == self.fade }
            XCTAssertTrue(delegate.validateMenuItem(item))
            delegate.jumpToTargets(item)
            XCTAssertEqual(list.selectedIDs(), [intro])
            await assertEventually { wc.inspector.selection == [self.intro] && store.engineHeads[lst] == self.intro }
        }
        wc.setShowMode(false)

        // A tall list: a group inside a group (both collapsed) holds the first target, a cue far
        // below the window the second; two Start cues target them.
        let (gO, gI, gc, far, s1, s2) = (
            "00000000-0000-0000-0000-0000000000e1", "00000000-0000-0000-0000-0000000000e2",
            "00000000-0000-0000-0000-0000000000e3", "00000000-0000-0000-0000-0000000000e4",
            "00000000-0000-0000-0000-0000000000e5", "00000000-0000-0000-0000-0000000000e6"
        )
        let audio = TestSnapshots.audioKind("media/a.wav")
        let inner = jumpCue(gI, TestSnapshots.groupKind([jumpCue(gc, audio)]))
        _ = await store.send(
            command: .addCue(jumpCue(gO, TestSnapshots.groupKind([inner])), list: lst, parent: nil, index: 0))
        for n in 0..<40 {
            _ = await store.send(
                command: .addCue(
                    jumpCue(String(format: "00000000-0000-0000-0000-0000000001%02d", n), audio), list: lst, parent: nil,
                    index: 1))
        }
        _ = await store.send(command: .addCue(jumpCue(far, audio), list: lst, parent: nil, index: 41))
        for (id, target) in [(s1, gc), (s2, far)] {
            let kind = JSONValue.object(["type": .string("start"), "target": .string(target)])
            _ = await store.send(command: .addCue(jumpCue(id, kind), list: lst, parent: nil, index: 42))
        }
        await assertEventually { list.node(ModelID(s2)) != nil && list.node(ModelID(far)) != nil }
        wc.window?.setContentSize(NSSize(width: 800, height: 300))
        wc.window?.contentView?.layoutSubtreeIfNeeded()
        let outline = list.outlineView
        outline.collapseItem(list.node(ModelID(gI)))
        outline.collapseItem(list.node(ModelID(gO)))
        XCTAssertLessThan(outline.visibleRect.height, outline.rect(ofRow: outline.numberOfRows - 1).maxY)

        list.selectAsUser([ModelID(s1), ModelID(s2)])
        XCTAssertTrue(delegate.validateMenuItem(item))
        delegate.jumpToTargets(item)
        XCTAssertEqual(list.selectedIDs(), [ModelID(gc), ModelID(far)], "both targets, in row order")
        let row = outline.row(forItem: list.node(ModelID(gc)))
        XCTAssertTrue(row >= 0 && outline.rows(in: outline.visibleRect).contains(row), "the first target is in view")
        await assertEventually { Set(wc.inspector.selection) == [ModelID(gc), ModelID(far)] }
        await assertEventually { store.engineHeads[lst] == ModelID(far) }  // the last selected row

        // A cell being edited keeps its focus: the item waits.
        list.selectAsUser([ModelID(s1)])
        XCTAssertTrue(list.beginCellEdit(ModelID(s1), column: "name"))
        app.isTextEditing = { (wc.window?.firstResponder as? NSText)?.isEditable == true }
        XCTAssertFalse(delegate.validateMenuItem(item), "not during a cell edit")
    }

    /// A target in another cue list: the item is on and shows that list with the target selected.
    func testJumpToATargetInAnotherList() async throws {
        keyDoc = "1"
        let delegate = AppDelegate()
        delegate.appController = app
        let wc = try XCTUnwrap(app.windows["1"])
        let store = try XCTUnwrap(app.session.stores["1"])
        let lst = try XCTUnwrap(wc.cueList.listID)
        let item = try menuItem(#selector(AppDelegate.jumpToTargets(_:)))
        let other = ModelID(UUID().uuidString.lowercased())
        let (tgt, st) = ("00000000-0000-0000-0000-0000000000f1", "00000000-0000-0000-0000-0000000000f2")
        _ = await store.send(command: .addCueList(id: other, name: "Other", index: 1))
        _ = await store.send(
            command: .addCue(jumpCue(tgt, TestSnapshots.audioKind("media/a.wav")), list: other, parent: nil, index: 0))
        let kind = JSONValue.object(["type": .string("start"), "target": .string(tgt)])
        _ = await store.send(command: .addCue(jumpCue(st, kind), list: lst, parent: nil, index: 2))
        await assertEventually { wc.cueList.node(ModelID(st)) != nil }
        wc.cueList.selectAsUser([ModelID(st)])
        XCTAssertTrue(delegate.validateMenuItem(item))
        delegate.jumpToTargets(item)
        XCTAssertEqual(wc.cueList.listID, other)
        XCTAssertEqual(wc.cueList.selectedIDs(), [ModelID(tgt)])
    }

    func testMastheadIsLargerAndHighContrastInShowModeAndFollowsTheWindowSize() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        let edit = wc.masthead.metrics
        wc.setShowMode(true)
        let show = wc.masthead.metrics
        XCTAssertTrue(wc.masthead.isShowMode)
        XCTAssertGreaterThan(show.goSize.width, edit.goSize.width)
        XCTAssertGreaterThan(show.goSize.height, edit.goSize.height)
        XCTAssertEqual(
            wc.masthead.goButton.constraints.first { $0.firstAttribute == .width }?.constant, show.goSize.width)
        wc.setShowMode(false)
        XCTAssertEqual(wc.masthead.metrics, edit)
        XCTAssertFalse(wc.masthead.isShowMode)
        wc.window?.setContentSize(NSSize(width: 1600, height: 1000))
        wc.setShowMode(true)
        XCTAssertEqual(
            wc.masthead.metrics,
            MastheadMetrics.make(showMode: true, window: wc.window?.contentView?.bounds.size ?? .zero))
    }

    /// Errors and notices that would be a modal in Edit Mode become a log record and a footer line.
    func testShowModeSuppressesTheNoticeSheetAndLogsIt() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.setShowMode(true)
        wc.showNotice("Could not do that")
        XCTAssertNil(wc.window?.attachedSheet)
        XCTAssertTrue(wc.store.logEntries.contains { $0.level == .warn && $0.message == "Could not do that" })
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, "Could not do that")
    }

    func testShowModeSuppressesTheCrashReportsInfoAlert() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        app.crashFolders = { [URL(fileURLWithPath: "/nonexistent/openLab-crashes")] }
        wc.setShowMode(true)
        app.revealCrashReports()
        XCTAssertFalse(alerts.log.contains { $0.hasPrefix("info:") })
        XCTAssertTrue(wc.store.logEntries.contains { $0.message == loc("crash.none") })
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, loc("crash.none"))
    }

    /// Another workspace is in Show Mode while this one is closed: a failed close must not put a
    /// modal over the show.
    func testCloseTimeoutNamingNoWindowGoesToTheShowModeFooter() async throws {
        let second = try await addWorkspace()
        let show = try XCTUnwrap(app.windows["1"])
        show.setShowMode(true)
        engine.holdResults = true
        let task = Task { await app.closeWorkspace(second) }
        await assertEventually { closeMessages().count == 1 }
        // The engine closed it (its window is gone); only the answer is held back.
        await assertEventually { app.windows[second] == nil }
        await assertEventually { await quitScheduler.waitingCount > 0 }
        await quitScheduler.fire()
        let closed = await task.value
        XCTAssertFalse(closed)
        XCTAssertTrue(alerts.errors.isEmpty, "no modal about the failure: \(alerts.errors)")
        let failure = try XCTUnwrap(
            reportedError(show.store),
            "\(show.store.logEntries.map(\.message)) footer \(show.footer.noticeLabel.stringValue)")
        XCTAssertEqual(show.footer.noticeLabel.stringValue, failure.message)
        engine.releaseResults()
    }

    func testShowModeSuppressesTheSaveFailedAlertOnQuitButKeepsTheQuitConfirmation() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.setShowMode(true)
        alerts.saveChoices = [.save]
        engine.garbleResults = true
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertEqual(alerts.log.first, "quitPlaying", "the one quit confirmation stays (playing outranks Show Mode)")
        XCTAssertTrue(alerts.errors.isEmpty)
        XCTAssertNotNil(reportedError(wc.store))
    }

    func testEditModeStillShowsErrorsAsAlerts() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        app.crashFolders = { [URL(fileURLWithPath: "/nonexistent/openLab-crashes")] }
        app.revealCrashReports()
        XCTAssertTrue(alerts.log.contains("info:" + loc("crash.none")))
        XCTAssertTrue(wc.footer.noticeLabel.stringValue.isEmpty)
    }

    func testShowModeSuppressesTheOpenFailedAlert() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.setShowMode(true)
        engine.garbleResults = true
        await app.openWorkspace(url: try showFile("X"))
        XCTAssertTrue(alerts.errors.isEmpty)
        let failure = try XCTUnwrap(reportedError(wc.store))
        XCTAssertEqual(wc.footer.noticeLabel.stringValue, failure.message)
    }

    func testCloseRefusalNamingNoWindowGoesToTheShowModeFooter() async throws {
        let second = try await addWorkspace()
        let show = try XCTUnwrap(app.windows["1"])
        show.setShowMode(true)
        engine.garbleResults = true
        engine.holdResults = true
        let task = Task { await app.closeWorkspace(second) }
        // The engine closed it (its window is gone); only then does the unreadable answer come, for
        // a failure that names no window. The engine sends the answer first, so without the hold
        // which of the two the app takes first is a matter of scheduling.
        await assertEventually { app.windows[second] == nil }
        // The two come on different connections: the answer may still be on its way.
        engine.holdResults = false
        engine.releaseResults()
        let closed = await task.value
        XCTAssertFalse(closed)
        XCTAssertTrue(alerts.errors.isEmpty)
        let failure = try XCTUnwrap(reportedError(show.store))
        XCTAssertEqual(show.footer.noticeLabel.stringValue, failure.message)
    }

    func testShowModeSuppressesTheSaveTimeoutAlert() async throws {
        let wc = try XCTUnwrap(app.windows["1"])
        wc.setShowMode(true)
        engine.holdResults = true
        let task = Task { await app.saveWorkspace(wc.store) }
        await assertEventually { await quitScheduler.waitingCount > 0 }
        await quitScheduler.fire()
        let saved = await task.value
        XCTAssertFalse(saved)
        XCTAssertTrue(alerts.errors.isEmpty)
        XCTAssertNotNil(reportedError(wc.store))
        engine.releaseResults()
    }

    /// An Edit Mode workspace's failure shows on its own window while another is in Show Mode: as a
    /// sheet there (which blocks nothing else), logged once, and nothing lands on the Show Mode window.
    func testSaveFailureOfAnEditWorkspaceIsASheetOnItAndLeavesTheShowModeWindowAlone() async throws {
        let second = try await addWorkspace()
        let show = try XCTUnwrap(app.windows[second])
        let edit = try XCTUnwrap(app.windows["1"])
        show.setShowMode(true)
        engine.garbleResults = true
        _ = await app.saveWorkspace(edit.store)
        XCTAssertTrue(alerts.errors.isEmpty, "no app-level modal")
        let sheet = try XCTUnwrap(edit.window?.attachedSheet, "a sheet on the failing workspace's window")
        edit.window?.endSheet(sheet)
        XCTAssertEqual(edit.store.logEntries.filter { $0.level == .error }.count, 1, "logged once")
        XCTAssertTrue(show.footer.noticeLabel.stringValue.isEmpty)
        XCTAssertFalse(show.store.logEntries.contains { $0.level == .error })
    }

    func testFooterNoticeClearsAfterItsLifetimeAndARepeatIsNotClearedEarly() {
        let footer = FooterBar()
        var timers: [@MainActor () -> Void] = []
        footer.scheduleClear = { _, work in timers.append(work) }
        footer.showNotice("Save failed", error: true)
        footer.showNotice("Save failed", error: true)  // the same text again, later
        timers[0]()
        XCTAssertEqual(footer.noticeLabel.stringValue, "Save failed", "the first timer is stale")
        timers[1]()
        XCTAssertEqual(footer.noticeLabel.stringValue, "")
        footer.showNotice("Other")
        XCTAssertEqual(footer.noticeLabel.stringValue, "Other")
    }

    func testTheAlarmCoordinatorsAlertsAreTheQuietOnesInShowMode() async throws {
        let delegate = AppDelegate()
        delegate.appController = app
        let wc = try XCTUnwrap(app.windows["1"])
        wc.setShowMode(true)
        delegate.alarmAlerts.showError("boom")
        XCTAssertTrue(alerts.errors.isEmpty)
        XCTAssertTrue(wc.store.logEntries.contains { $0.message == "boom" })
    }

    // MARK: Esc without the system beep

    /// The front workspace window, key, with `focus` the first responder.
    private func keyWindow(focus: (WorkspaceWindowController) -> NSResponder) throws -> (
        WorkspaceWindowController, NSWindow
    ) {
        keyDoc = "1"
        let wc = try XCTUnwrap(app.windows["1"])
        let window = try XCTUnwrap(wc.window)
        window.makeKeyAndOrderFront(nil)
        let target = focus(wc)
        XCTAssertTrue(window.makeFirstResponder(target), "\(target) takes the focus")
        XCTAssertTrue(window.firstResponder === target)
        return (wc, window)
    }

    /// Esc through the app's key path: the key monitor's body, then the window's own dispatch to the
    /// first responder, as AppKit does for a key the monitor passes on.
    private func pressEsc(in window: NSWindow) throws {
        let event = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: "\u{1b}", charactersIgnoringModifiers: "\u{1b}", isARepeat: false,
                keyCode: 53))
        if let passed = app.handleKeyDown(event) { window.sendEvent(passed) }
    }

    private func statusIcon(_ wc: WorkspaceWindowController, row: Int) throws -> NSImageView {
        let outline = wc.cueList.outlineView
        let column = outline.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
        let cell = try XCTUnwrap(outline.view(atColumn: column, row: row, makeIfNecessary: true) as? CueCell)
        return cell.images[1]
    }

    private func beeps() -> Counter {
        let counter = Counter()
        app.beep = { counter.count += 1 }
        return counter
    }

    private func assertNoBeep(_ tap: CancelTap, _ presses: Int, _ beeps: Counter, _ message: String) {
        XCTAssertEqual(
            tap.taken, presses, "every Esc that reached the window found a handler (no system beep): \(message)")
        XCTAssertEqual(beeps.count, 0, "the app did not beep either: \(message)")
    }

    func testEscOnTheCueListWithACueRunningPanicsItWithoutABeep() async throws {
        let tap = try CancelTap()
        defer { tap.restore() }
        let beeps = beeps()
        let (wc, window) = try keyWindow { $0.cueList.outlineView }
        let store = wc.store
        XCTAssertEqual(store.cueStates[intro]?.state, .running)
        XCTAssertEqual(try statusIcon(wc, row: 0).accessibilityLabel(), loc("cue.state.running"))
        try pressEsc(in: window)
        await assertEventually { panics().count == 1 }
        try await real.advance(seconds: 0.1)
        // The new state reaches the store as its own message, after the advance returns.
        await assertEventually("fading out over the panic time") { store.cueStates[self.intro]?.state != .running }
        try await real.advance(seconds: 1)  // past the show's 0.5 s panic time
        await assertEventually { store.cueStates[self.intro] == nil || store.cueStates[self.intro]?.state == .idle }
        XCTAssertTrue(try statusIcon(wc, row: 0).isHidden, "the running icon clears")
        assertNoBeep(tap, 1, beeps, "cue list")
    }

    func testEscWithNothingRunningChangesNothingAndDoesNotBeep() async throws {
        let tap = try CancelTap()
        defer { tap.restore() }
        let beeps = beeps()
        let (wc, window) = try keyWindow { $0.cueList.outlineView }
        let store = wc.store
        _ = await store.transport(.hardStopAll)
        try await real.advance(seconds: 0.1)
        await assertEventually { store.cueStates[self.intro]?.state ?? .idle == .idle }
        let (states, selection, playhead) = (store.cueStates, wc.cueList.selectedIDs(), store.playheads[list])
        try pressEsc(in: window)
        await assertEventually { panics().count == 1 }
        try await real.advance(seconds: 1)
        await settle()
        XCTAssertEqual(store.cueStates, states)
        XCTAssertEqual(wc.cueList.selectedIDs(), selection)
        XCTAssertEqual(store.playheads[list], playhead)
        XCTAssertTrue(try statusIcon(wc, row: 0).isHidden)
        assertNoBeep(tap, 1, beeps, "nothing running")
    }

    /// Esc with an alert up that a task opened (a save that failed, with cues playing): the main queue then
    /// serves nothing until the alert closes, so the panic, and the end of the guides, are sent by the press
    /// itself. Esc leaves the alert, whose one button is not a Cancel, where it is.
    func testEscPanicsWhileAnAlertOpenedByATaskIsUp() async throws {
        let (wc, _) = try keyWindow { $0.cueList.outlineView }
        final class Seen: @unchecked Sendable {
            var panics = 0
            var pressed = false
        }
        let seen = Seen()
        nonisolated(unsafe) let test = self
        // Each turn of the run loop until the alert is up.
        let esc = Timer(timeInterval: 0.01, repeats: true) { _ in
            MainActor.assumeIsolated {
                guard !seen.pressed, let window = NSApp.modalWindow else { return }
                seen.pressed = true
                try? test.pressEsc(in: window)
                seen.panics = test.panics().count
                NSApp.stopModal()  // the alert's one button, as the operator presses it later
            }
        }
        let deadline = Timer(timeInterval: 5, repeats: false) { _ in
            MainActor.assumeIsolated { NSApp.stopModal() }
        }
        await Task { @MainActor in
            for timer in [esc, deadline] {
                RunLoop.main.add(timer, forMode: .common)
                RunLoop.main.add(timer, forMode: .modalPanel)
            }
            app.alerts = AppKitAlerts()
            saveURL = URL(fileURLWithPath: "/no-such-folder/Show.openlab")
            _ = await app.saveWorkspace(wc.store, asNew: true)
        }.value
        esc.invalidate()
        deadline.invalidate()
        XCTAssertTrue(seen.pressed, "the alert was up")
        XCTAssertEqual(seen.panics, 1, "the panic was sent by the press, with the alert still up")
        await assertEventually("the panic is answered") { !app.session.appClient.awaitsPress }
        try await real.advance(seconds: 1)  // past the show's 0.5 s panic time
        await assertEventually { wc.store.cueStates[self.intro]?.state ?? .idle == .idle }
    }

    /// GO in two workspaces, the engine having read neither, then Esc: neither cue plays on. The panic goes
    /// again behind the GO the engine carried out after the Esc, and behind no other: a second panic during
    /// the fade would stop that show hard.
    func testEscStopsTheUnansweredGosOfTwoWorkspaces() async throws {
        let (first, window) = try keyWindow { $0.cueList.outlineView }
        let doc = try await addWorkspace()
        let other = try XCTUnwrap(app.windows[doc])
        let long = CueProperty.preWait(30)
        guard case .success = await first.store.transport(.hardStopAll),
            case .success = await first.store.transport(.setPlayhead(list: list, cue: intro)),
            case .success = await first.store.setProperty(intro, long)
        else { return XCTFail("setup") }
        _ = await other.editor.add(.memo)
        let memo = try XCTUnwrap(other.cueList.roots.first?.id)
        guard case .success = await other.store.setProperty(memo, long) else { return XCTFail("setup") }
        await assertEventually { other.store.playheads.values.contains(memo) }
        try await advance()
        engine.forgetSent()
        var left = 0
        // The front one is the first to read its GO: the other's comes long after every panic.
        for (wc, cue, count) in [(first, intro, 100), (other, memo, 600)] {
            left += count
            for n in 0..<count {
                wc.store.client.sendNow(
                    { .command(id: $0, .setProperty(cue, .notes("\(n)")), coalesce: "flood") },
                    completion: { _ in left -= 1 })
            }
            app.perform(.go, on: wc)
        }
        await assertEventually { self.gos().count == 2 }
        XCTAssertTrue(first.store.client.awaitsPress && other.store.client.awaitsPress, "neither is answered")
        try pressEsc(in: window)
        await assertEventually { left == 0 }
        for wc in [first, other] { _ = await wc.store.client.send { .request(id: $0, .listPatchMappings) } }
        await assertEventually("every press is answered, a panic behind one too") {
            !([self.app.session.appClient, first.store.client, other.store.client].contains { $0.awaitsPress })
        }
        try await advance(1.5)
        await settle()
        for (wc, cue) in [(first, intro), (other, memo)] {
            await assertEventually { wc.store.played.contains(cue) }
            await assertEventually("the GO's cue does not play on") {
                wc.store.cueStates[cue]?.state.isActive != true
            }
        }
        XCTAssertEqual(panics(), [nil])
        let esc = engine.places.filter { if case .panic = $0.message { return true } else { return false } }
        let gos = engine.places.filter { if case .transport(_, .go) = $0.message { return true } else { return false } }
        XCTAssertEqual(Set(gos.map(\.doc)), ["1", doc])
        XCTAssertEqual(Set(esc.map(\.doc)), ["1", doc], "one Esc, in both")
        let overtaken = gos.filter { go in esc.contains { $0.doc == go.doc && $0.seq <= go.seq } }.map(\.doc)
        XCTAssertTrue(overtaken.contains(doc), "the other's GO, behind 600 edits, came after the Esc")
        XCTAssertEqual(Set(transports(.panic)), Set(overtaken))
        XCTAssertEqual(transports(.panic).count, overtaken.count, "once each")
    }

    func testDoubleEscStopsAtOnceWithoutABeep() async throws {
        let tap = try CancelTap()
        defer { tap.restore() }
        let beeps = beeps()
        let (wc, window) = try keyWindow { $0.cueList.outlineView }
        let store = wc.store
        try pressEsc(in: window)
        try pressEsc(in: window)
        await assertEventually { panics().count == 2 }
        try await real.advance(seconds: 0.05)  // far inside the 0.5 s panic time: only a hard stop is over by now
        await assertEventually { store.cueStates[self.intro] == nil || store.cueStates[self.intro]?.state == .idle }
        XCTAssertTrue(try statusIcon(wc, row: 0).isHidden)
        assertNoBeep(tap, 2, beeps, "double Esc")
    }

    /// Up and Down after a click in the waveform or a fade graph move the selection, as after a click on any
    /// other control of the inspector; the keys these views use themselves stay theirs.
    func testUpAndDownAfterAClickInAWaveformOrFadeGraphMoveTheSelection() async throws {
        let (wc, window) = try keyWindow { $0.cueList.outlineView }
        func press(_ code: UInt16, _ character: Int) throws {
            let text = String(UnicodeScalar(UInt16(character))!)
            let event = try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [.numericPad, .function], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, characters: text,
                    charactersIgnoringModifiers: text, isARepeat: false, keyCode: code))
            if let passed = app.handleKeyDown(event) { window.sendEvent(passed) }
        }
        wc.cueList.select([intro])
        wc.inspector.setSelection([intro])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "timeLoops")
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.timeLoops.waveform))
        try press(125, NSDownArrowFunctionKey)
        XCTAssertEqual(wc.cueList.selectedIDs(), [fade])
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "curve")
        wc.inspector.fadeSettings.risingView.isEditable = true  // as with a custom curve
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.fadeSettings.risingView))
        try press(126, NSUpArrowFunctionKey)
        XCTAssertEqual(wc.cueList.selectedIDs(), [intro])
    }

    func testEscFromTheInspectorPanicsWithoutABeep() async throws {
        let tap = try CancelTap()
        defer { tap.restore() }
        let beeps = beeps()
        let (wc, window) = try keyWindow { $0.cueList.outlineView }
        wc.cueList.selectAsUser([intro])
        await assertEventually { wc.inspector.cueForEdit?.id == self.intro }
        XCTAssertTrue(window.makeFirstResponder(wc.inspector.tabView), "focus in the inspector, not editing")
        XCTAssertFalse(window.firstResponder is NSText, "no field is being edited")
        try pressEsc(in: window)
        await assertEventually { panics().count == 1 }
        try await real.advance(seconds: 1.2)
        await assertEventually {
            wc.store.cueStates[self.intro] == nil || wc.store.cueStates[self.intro]?.state == .idle
        }
        assertNoBeep(tap, 1, beeps, "inspector")
    }

    func testEscFromTheMastheadSidebarAndFooterPanicsWithoutABeep() async throws {
        let tap = try CancelTap()
        defer { tap.restore() }
        let beeps = beeps()
        var presses = 0
        let targets: [(String, (WorkspaceWindowController) -> NSResponder)] = [
            ("GO button", { $0.masthead.goButton }),
            (
                "sidebar list",
                {
                    $0.setVisible(.sidebar, true)
                    return $0.sidebar.listTable
                }
            ),
            ("footer control", { $0.footer.settingsButton }),
        ]
        for (name, focus) in targets {
            let (_, window) = try keyWindow(focus: focus)
            try pressEsc(in: window)
            presses += 1
            await assertEventually { panics().count == presses }
            assertNoBeep(tap, presses, beeps, name)
        }
        try await real.advance(seconds: 1.2)
        let store = try XCTUnwrap(app.windows["1"]).store
        await assertEventually { store.cueStates[self.intro] == nil || store.cueStates[self.intro]?.state == .idle }
    }

    // MARK: Open cue and close cue

    private var waitCue: ModelID { "00000000-0000-0000-0000-0000000000c0" }

    /// A copy of the demo show, a new workspace, with a 3 s Wait cue (number 9) after the Fade, `settings`
    /// set on it and `edit` given its cues (the file as the operator saved it).
    private func demoCopy(
        _ settings: [String: JSONValue] = [:], name: String = "Demo", edit: ((inout [JSONValue]) -> Void)? = nil
    ) throws -> URL {
        let source = try XCTUnwrap(
            Bundle(for: AppControllerTests.self).url(forResource: "TestShows", withExtension: nil))
        let dir = real.folder.appendingPathComponent("start-cues-\(UUID().uuidString)")
        try FileManager.default.copyItem(at: source.appendingPathComponent("Demo"), to: dir)
        let url = dir.appendingPathComponent("\(name).openlab")
        try FileManager.default.moveItem(at: dir.appendingPathComponent("Demo.openlab"), to: url)
        var show = try XCTUnwrap(JSONValue.parse(try String(contentsOf: url, encoding: .utf8)))
        var ws = try XCTUnwrap(show["workspace"])
        ws.set("id", .string(UUID().uuidString.lowercased()))
        ws.set("name", .string(name))
        var lists = try XCTUnwrap(ws["cue_lists"]?.arrayValue)
        var cues = try XCTUnwrap(lists[0]["cues"]?.arrayValue)
        var wait = cues[1]
        wait.set("id", .string(waitCue.raw))
        wait.set("number", .string("9"))
        wait.set("kind", .object(["type": .string("wait"), "duration": .double(3)]))
        cues.insert(wait, at: 2)
        edit?(&cues)
        lists[0].set("cues", .array(cues))
        ws.set("cue_lists", .array(lists))
        var all = try XCTUnwrap(ws["settings"])
        for (key, value) in settings { all.set(key, value) }
        ws.set("settings", all)
        show.set("workspace", ws)
        try show.text().write(to: url, atomically: true, encoding: .utf8)
        return url
    }

    /// Opens `url` as the operator's Open does and returns its doc, its window up and its model in.
    private func openCopy(_ url: URL) async throws -> ModelID {
        let before = Set(app.windows.keys)
        await app.openWorkspace(url: url)
        await assertEventually("the window opened") { app.windows.count == before.count + 1 }
        let doc = try XCTUnwrap(Set(app.windows.keys).subtracting(before).first)
        await assertEventually { app.session.stores[doc]?.model != nil }
        await app.openCueChain?.value
        return doc
    }

    /// How many times the app asked the engine to start `cue`.
    private func starts(of cue: ModelID) -> Int {
        engine.sent.filter {
            if case .transport(_, .start(let c, _)) = $0 { return c == cue } else { return false }
        }.count
    }

    private func footerText(_ doc: ModelID) -> String { app.windows[doc]?.footer.noticeLabel.stringValue ?? "" }

    /// Open cue 1 ticked, a saved workspace closed and opened → the cue starts by itself as soon as the
    /// workspace is up, the playhead stays on the first cue and the selection is as a plain open leaves it;
    /// opening and closing another workspace does not start it again, and the next open of the first does.
    func testOpenCueStartsWhenTheWorkspaceOpensAndThePlayheadStaysPut() async throws {
        let url = try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)])
        let plain = try await openCopy(try demoCopy())
        let selected = app.windows[plain]?.keyList.selectedIDs()
        engine.forgetSent()
        let doc = try await openCopy(url)
        let store = try XCTUnwrap(app.session.stores[doc])
        XCTAssertEqual(starts(of: intro), 1, "one start, for the open cue")
        try await real.advance(seconds: 0.05)
        await assertEventually("the cue runs") { store.cueStates[intro]?.state == .running }
        XCTAssertEqual(store.playheads[list], intro, "the playhead stays on the first cue")
        XCTAssertEqual(app.windows[doc]?.keyList.selectedIDs(), selected, "the selection is as a plain open's")
        XCTAssertNil(app.session.stores[plain]?.cueStates[intro]?.state, "the other workspace did not start")
        // Close it, open a workspace without an open cue: nothing starts. The first one opens again: it starts.
        alerts.saveChoices = [.dontSave]
        let closed = await app.closeWorkspace(doc)
        XCTAssertTrue(closed)
        _ = try await openCopy(try demoCopy(name: "Other"))
        XCTAssertEqual(starts(of: intro), 1, "no other open starts the first one's cue")
        _ = try await openCopy(url)
        XCTAssertEqual(starts(of: intro), 2, "the next open starts it again")
    }

    /// The app's own open paths each start the open cue once: the launch's reopen of the files open at the
    /// last quit, and Open Recent from the launcher. A new engine run under the app, which reopens each file
    /// to give its window back its workspace, does not start it again.
    func testTheOpenCueStartsFromTheLaunchReopenAndOpenRecentButNotFromAnEngineRestart() async throws {
        let url = try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)])
        try await quiet("1")
        alerts.saveChoices = [.dontSave]
        let closedDemo = await app.closeWorkspace("1")
        XCTAssertTrue(closedDemo)
        await assertEventually { app.session.stores.isEmpty && app.session.workspaces.isEmpty }
        engine.forgetSent()
        // The launch, set to reopen what was open: nothing else is open yet.
        app.launchPreferences.behavior = .restore
        app.launchPreferences.openFiles = [url.path]
        await app.applyLaunchBehavior()
        await assertEventually("reopened") { app.windows.count == 1 }
        await app.openCueChain?.value
        XCTAssertEqual(starts(of: intro), 1, "the launch reopen started it")
        let reopened = try XCTUnwrap(app.windows.keys.first)
        // Open Recent from the launcher, the workspace closed first.
        alerts.saveChoices = [.dontSave]
        let closed = await app.closeWorkspace(reopened)
        XCTAssertTrue(closed)
        await assertEventually { app.windows.isEmpty }
        app.launcher.onOpenRecent?(url)
        await assertEventually("opened from the recent list") { app.windows.count == 1 }
        await assertEventually { app.session.stores.values.first?.model != nil }
        await app.openCueChain?.value
        XCTAssertEqual(starts(of: intro), 2, "Open Recent started it")
        // The engine restarts under the app: the window is rebound to its file, and nothing starts.
        try await moveToANewEngineRun()
        await assertEventually { app.session.stores.values.allSatisfy { $0.model != nil } }
        await app.openCueChain?.value
        await settle()
        XCTAssertEqual(starts(of: intro), 2, "rebinding to a new engine run is not an open")
    }

    /// Control and Option held while opening: the workspace opens, the cue does not start and the footer
    /// says why; Control alone does not skip; a file asked for with the keys held (a double-click while the
    /// app starts) is skipped when it opens later.
    func testHoldingControlAndOptionWhileOpeningKeepsTheOpenCueFromStarting() async throws {
        let url = try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)])
        engine.forgetSent()
        app.heldModifiers = { [.control, .option] }
        let held = try await openCopy(url)
        XCTAssertEqual(starts(of: intro), 0)
        XCTAssertNotNil(app.windows[held], "the workspace opened")
        XCTAssertTrue(footerText(held).contains("Control and Option"), footerText(held))
        app.heldModifiers = { [.control] }
        _ = try await openCopy(try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)]))
        XCTAssertEqual(starts(of: intro), 1, "Control alone does not skip")
        // Asked for with the keys held, opened after the launch is done and the keys are up.
        app.heldModifiers = { [.control, .option] }
        let late = try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)])
        app.openFiles([late])
        app.heldModifiers = { [] }
        XCTAssertTrue(app.skipOpenCuePaths.contains(late.path))
        await app.applyLaunchBehavior()
        await assertEventually("it opened") { app.windows.count == 4 }
        await app.openCueChain?.value
        XCTAssertEqual(starts(of: intro), 1, "the file asked for with the keys held did not start its cue")
        XCTAssertTrue(app.skipOpenCuePaths.isEmpty)
    }

    /// The reopened-at-launch workspaces take the keys held as the app started.
    func testControlAndOptionHeldAsTheAppStartsSkipTheOpenCuesOfTheWorkspacesItReopens() async throws {
        app.heldModifiers = { [.control, .option] }
        app.beginLaunch()
        XCTAssertTrue(app.skipOpenCuesAtLaunch)
        app.heldModifiers = { [] }
        let url = try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)])
        engine.forgetSent()
        await app.openNow(url: url, skipOpenCue: app.skipOpenCuesAtLaunch)
        await assertEventually { app.windows.count == 2 }
        await app.openCueChain?.value
        XCTAssertEqual(starts(of: intro), 0)
    }

    /// "Ask before running a workspace's open cue" on: a question names the cue and the workspace; Don't Run
    /// leaves it silent, Run starts it; several workspaces opened one after another ask in order; off, the
    /// cue runs without asking.
    func testTheAskBeforeRunningPreferenceAsksFirstAndOffRunsWithoutAsking() async throws {
        XCTAssertFalse(app.launchPreferences.askBeforeOpenCue, "off until chosen")
        _ = try await openCopy(try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)]))
        XCTAssertFalse(alerts.log.contains { $0.hasPrefix("openCue:") }, "off: nothing is asked")
        XCTAssertEqual(starts(of: intro), 1)
        app.launchPreferences.askBeforeOpenCue = true
        engine.forgetSent()
        alerts.runOpenCue = false
        _ = try await openCopy(
            try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)], name: "First"))
        XCTAssertEqual(alerts.log.last, "openCue:First:1")
        XCTAssertEqual(starts(of: intro), 0, "Don't Run leaves it silent")
        alerts.runOpenCue = true
        let a = try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)], name: "Second")
        let b = try demoCopy(["open_cue": .string(waitCue.raw), "open_cue_on": .bool(true)], name: "Third")
        await app.openWorkspace(url: a)
        await app.openWorkspace(url: b)
        await app.openCueChain?.value
        XCTAssertEqual(
            alerts.log.filter { $0.hasPrefix("openCue:") }.suffix(2), ["openCue:Second:1", "openCue:Third:9"])
        XCTAssertEqual(starts(of: intro), 1)
        XCTAssertEqual(starts(of: waitCue), 1)
        XCTAssertEqual(app.windows.count, 5, "no question held up an open")
    }

    /// The preference is app-wide: ticked in the Preferences window it is kept.
    func testTheAskBeforeRunningPreferenceIsTickedInThePreferencesWindowAndKept() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "openlab-tests-\(UUID().uuidString)"))
        let prefs = LaunchPreferences(defaults: defaults)
        let window = PreferencesWindowController(preferences: prefs)
        window.reload()
        XCTAssertEqual(window.askOpenCueCheck.state, .off)
        window.askOpenCueCheck.performClick(nil)
        XCTAssertTrue(prefs.askBeforeOpenCue)
        window.reload()
        XCTAssertEqual(window.askOpenCueCheck.state, .on)
    }

    /// What the app asked of the system, in place of it: this Mac's Dock and keys stay as they are.
    @MainActor private final class AskedOfTheSystem {
        var options: [NSApplication.PresentationOptions] = []
        var activities = 0
        var fullScreen = FullScreen.nowhere
        lazy var system = ShowHoldSystem(
            present: { [unowned self] in options.append($0) },
            fullScreen: { [unowned self] in fullScreen },
            begin: { [unowned self] in
                activities += 1
                return NSObject()
            }, end: { [unowned self] _ in activities -= 1 })
    }

    /// The show of `build` with its cue stopped, asking `AskedOfTheSystem`.
    private func quietShow() async throws -> (AskedOfTheSystem, WorkspaceWindowController) {
        let asked = AskedOfTheSystem()
        app.showHoldSystem = asked.system
        let wc = try XCTUnwrap(app.windows["1"])
        // A cue runs since before: only a change is asked for, so what is held already is asked for now.
        XCTAssertEqual(app.showHold, ShowHold(keys: false, awake: true))
        asked.system.apply(app.showHold)
        XCTAssertEqual(asked.activities, 1, "a cue runs")
        if case .failure(let e) = await wc.store.transport(.hardStopAll) { XCTFail("\(e)") }
        try await real.advance(seconds: 0.1)
        await assertEventually("nothing runs") { asked.activities == 0 }
        return (asked, wc)
    }

    /// Flow the_tick_in_preferences: Show Mode -> the keyboard stays here; unticked it is given back at once and
    /// the app is still not slowed down; the choice is kept for the next start; ticked again it stays at once.
    func testTheTickInPreferences() async throws {
        let (asked, wc) = try await quietShow()
        let window = app.preferencesWindow
        window.reload()
        XCTAssertEqual(window.holdKeysCheck.state, .on, "on until unticked")
        XCTAssertTrue(asked.options.isEmpty)
        await wc.requestShowMode(true)
        await assertEventually { wc.isShowMode }
        XCTAssertEqual(asked.options, [ShowHold(keys: true).presentation(fullScreen: false)])
        XCTAssertEqual(asked.activities, 1)
        // Command-H does nothing, as a hidden app takes no GO.
        let delegate = AppDelegate()
        delegate.appController = app
        let hide = NSMenuItem(title: "", action: #selector(AppDelegate.hideApp(_:)), keyEquivalent: "h")
        XCTAssertFalse(delegate.validateMenuItem(hide))

        window.holdKeysCheck.performClick(nil)
        XCTAssertEqual(asked.options.last, [])
        XCTAssertTrue(delegate.validateMenuItem(hide))
        XCTAssertEqual(asked.activities, 1, "the tick is about the keyboard alone")
        XCTAssertFalse(LaunchPreferences(defaults: app.launchDefaults).holdKeysInShowMode)
        window.reload()
        XCTAssertEqual(window.holdKeysCheck.state, .off)

        window.holdKeysCheck.performClick(nil)
        XCTAssertEqual(asked.options.last, ShowHold(keys: true).presentation(fullScreen: false))
        XCTAssertTrue(LaunchPreferences(defaults: app.launchDefaults).holdKeysInShowMode)
    }

    // MARK: Whether a newer openLab is out

    /// The show of `build` with its cue stopped, version 0.1.0 of the app over it, the time and the list of releases
    /// the test's own; what the menus send goes to the delegate.
    private func quietShowWithReleases(
        tick: Bool, _ releases: ReleasesStandIn
    ) async throws -> (wc: WorkspaceWindowController, time: ManualScheduler, delegate: AppDelegate) {
        let (_, wc) = try await quietShow()
        // It goes with this function.
        app.showHoldSystem = nil
        let time = ManualScheduler()
        app.updates.scheduler = time
        app.updates.source = releases
        app.updates.own = "0.1.0"
        app.updates.day = { 20_000 }
        app.updates.open = { _ in }
        wc.updateStrip.scheduleSettled = { _, _ in }
        app.presentUpdate = { _ in }
        app.preferencesWindow.reload()
        if tick { app.preferencesWindow.tellOfUpdatesCheck.performClick(nil) }
        let delegate = AppDelegate()
        delegate.appController = app
        return (wc, time, delegate)
    }

    /// The app has started; `seconds` later is up to the caller (`time.fire`).
    private func start(_ time: ManualScheduler) async {
        let before = await time.requested.count
        await app.applyLaunchBehavior()
        await assertEventually("it waits") { await time.requested.count == before + 1 }
        let asked = await time.requested.last
        XCTAssertEqual(asked, UpdateCheck.afterStart, "some seconds, not at once")
    }

    /// Lets what the app does by itself after `time.fire` run its course.
    private func letItLook() async { for _ in 0..<200 { await Task.yield() } }

    private let updateItem = NSMenuItem(
        title: "", action: #selector(AppDelegate.lookForUpdate(_:)), keyEquivalent: "")

    private func updateWords() -> [String] {
        (app.updateAlert?.window.contentView).map(launcherTexts) ?? []
    }

    private func pressInUpdateWindow(_ title: String, line: UInt = #line) throws {
        XCTAssertTrue(pressButton(title, in: try XCTUnwrap(app.updateAlert).window), line: line)
    }

    /// Flow off_until_chosen (U1): a fresh install, a new release out -> start and wait: nothing is asked, nothing
    /// shown, and the box in Preferences is off. Ticked, it is kept.
    func testOffUntilChosen() async throws {
        let releases = ReleasesStandIn()  // with no answer ready a request fails the test
        let (wc, time, _) = try await quietShowWithReleases(tick: false, releases)
        let box = app.preferencesWindow.tellOfUpdatesCheck
        XCTAssertEqual(box.state, .off)
        await start(time)
        await time.fire()
        await letItLook()
        let asked = await releases.asked
        XCTAssertEqual(asked, 0)
        XCTAssertTrue(wc.updateStrip.isHidden)
        XCTAssertTrue(app.launcher.updateStrip.isHidden)
        XCTAssertNil(app.updateAlert)
        box.performClick(nil)
        XCTAssertTrue(LaunchPreferences(defaults: app.launchDefaults).tellOfUpdates)
        app.preferencesWindow.reload()
        XCTAssertEqual(box.state, .on)
    }

    /// Flow on_it_says_so_once (U2): ticked, a newer release -> some seconds after the start a line over the footer
    /// names it; the caret stays where it is and Space is GO. Its page is opened by its button. Left out, it is not
    /// told of again, but the next one is.
    func testOnItSaysSoOnce() async throws {
        let releases = ReleasesStandIn(ReleasesStandIn.list("v0.2.0", "v0.1.0"))
        let (wc, time, _) = try await quietShowWithReleases(tick: true, releases)
        var pages: [String] = []
        app.updates.open = { pages.append($0.absoluteString) }
        var settled: [@MainActor () -> Void] = []
        wc.updateStrip.scheduleSettled = { _, work in settled.append(work) }
        let strip = wc.updateStrip
        let window = try XCTUnwrap(wc.window)
        XCTAssertTrue(window.makeFirstResponder(wc.masthead.notesView))
        let (caret, front) = (window.firstResponder, NSApp.keyWindow)

        await start(time)
        await time.fire()
        await assertEventually("the line") { !strip.isHidden }
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(strip.line.stringValue, "openLab 0.2.0 is out")
        XCTAssertGreaterThan(strip.line.frame.width, 0)
        XCTAssertEqual(app.launcher.updateStrip.version, AppVersion("0.2.0"))
        XCTAssertTrue(window.firstResponder === caret, "typing goes on")
        XCTAssertTrue(NSApp.keyWindow === front)
        XCTAssertTrue(window.attachedSheet == nil && app.updateAlert == nil, "no dialog")
        XCTAssertTrue(strip.buttons.allSatisfy { !$0.isEnabled }, "a click meant for what was there does nothing")
        for work in settled { work() }
        XCTAssertTrue(strip.buttons.allSatisfy { $0.isEnabled && $0.refusesFirstResponder })
        strip.buttons[0].performClick(nil)
        await assertEventually("the page") {
            pages == ["https://github.com/jamiejcole/openLab/releases/tag/v0.2.0"]
        }
        XCTAssertTrue(strip.isHidden)
        XCTAssertTrue(app.launcher.updateStrip.isHidden, "put away in every window")

        // The same day it is not asked again; the next day it is, and told, until it is left out.
        await start(time)
        await time.fire()
        await letItLook()
        var asked = await releases.asked
        XCTAssertEqual(asked, 1)
        func nextDay(_ day: Int, _ tags: String...) async {
            app.updates.day = { day }
            await releases.give(.given(ReleasesStandIn.data(tags)))
            let before = asked
            await start(time)
            await time.fire()
            await assertEventually("asked") { await releases.asked == before + 1 }
            asked = before + 1
            await letItLook()
        }
        await nextDay(20_001, "v0.2.0")
        await assertEventually("told again") { !strip.isHidden }
        for work in settled { work() }
        strip.buttons[1].performClick(nil)
        XCTAssertTrue(strip.isHidden)
        await nextDay(20_002, "v0.2.0")
        await assertEventually("answered") { !self.app.updates.isAsking }
        XCTAssertTrue(strip.isHidden, "left out")
        await nextDay(20_003, "v0.2.1", "v0.2.0")
        await assertEventually("the one after it") { strip.version == AppVersion("0.2.1") }

        // Space is GO with the line up, and the show it starts takes the line away.
        XCTAssertTrue(window.makeFirstResponder(wc.cueList.outlineView))
        keyDoc = "1"
        if case .failure(let e) = await wc.store.transport(.setPlayhead(list: list, cue: intro)) { XCTFail("\(e)") }
        await assertEventually("standing by") { wc.store.engineHeads[self.list] == self.intro }
        XCTAssertNil(app.handleKeyDown(try keyEvent(" ")), "taken as GO")
        await assertEventually("a cue plays") { wc.store.cueStates[self.intro]?.state == .running }
        await assertEventually { strip.isHidden }
    }

    /// Flow asked_by_hand (U3): the box off -> the menu item says that a newer one is out, that this is the newest,
    /// or that it could not look. The app is usable meanwhile, and chosen twice it asks once.
    func testAskedByHand() async throws {
        let releases = ReleasesStandIn(.late)
        let (wc, time, delegate) = try await quietShowWithReleases(tick: false, releases)
        var pages: [String] = []
        app.updates.open = { pages.append($0.absoluteString) }
        XCTAssertTrue(delegate.validateMenuItem(updateItem))
        let front = NSApp.keyWindow
        delegate.lookForUpdate(nil)
        XCTAssertTrue(updateWords().contains(loc("update.looking")), "\(updateWords())")
        await assertEventually("asked") { await releases.isWaiting }
        delegate.lookForUpdate(nil)
        // The app is usable: a cue is added while it looks.
        guard case .success = await wc.store.send(command: .setProperty(fade, .notes("while it looks"))) else {
            return XCTFail("edit")
        }
        XCTAssertTrue(NSApp.keyWindow === front)
        XCTAssertNil(wc.window?.attachedSheet)
        await releases.answerLate(ReleasesStandIn.data(["v0.2.0"]))
        await assertEventually("newer") { self.updateWords().contains("openLab 0.2.0 is out") }
        var asked = await releases.asked
        XCTAssertEqual(asked, 1, "chosen twice it asks once")
        try pressInUpdateWindow(loc("update.openPage"))
        await assertEventually { pages.count == 1 }
        XCTAssertNil(app.updateAlert)

        func look(_ answer: ReleasesStandIn.Answer, says words: String) async throws {
            await releases.give(answer)
            delegate.lookForUpdate(nil)
            await assertEventually(words) { self.updateWords().contains(words) }
            try pressInUpdateWindow(loc("alert.dismiss"))
            XCTAssertNil(app.updateAlert)
        }
        try await look(ReleasesStandIn.list("v0.1.0"), says: loc("update.newest"))
        try await look(.offline, says: loc("update.unknown"))

        // No answer for ten seconds is none.
        await time.fire()
        await letItLook()
        await releases.give(.late)
        delegate.lookForUpdate(nil)
        await assertEventually { await time.waitingCount == 1 }
        let limit = await time.requested.last
        XCTAssertEqual(limit, UpdateCheck.giveUp)
        await time.fire()
        await assertEventually("given up") { self.updateWords().contains(loc("update.unknown")) }
        await releases.answerLate(ReleasesStandIn.data(["v0.2.0"]))
        await letItLook()
        XCTAssertTrue(updateWords().contains(loc("update.unknown")), "too late")
        try pressInUpdateWindow(loc("alert.dismiss"))

        // Closed while it looks, it stays closed.
        await releases.give(.late)
        delegate.lookForUpdate(nil)
        await assertEventually { await releases.isWaiting }
        try pressInUpdateWindow(loc("alert.dismiss"))
        await releases.answerLate(ReleasesStandIn.data(["v0.2.0"]))
        await letItLook()
        XCTAssertNil(app.updateAlert)
        asked = await releases.asked
        XCTAssertEqual(asked, 5)

        // A browser that does not open is said, in the same window.
        app.updates.open = { _ in throw URLError(.unsupportedURL) }
        await releases.give(ReleasesStandIn.list("v0.2.0"))
        delegate.lookForUpdate(nil)
        await assertEventually { self.updateWords().contains(loc("update.openPage")) }
        try pressInUpdateWindow(loc("update.openPage"))
        await assertEventually("said") { self.updateWords().contains(loc("update.notOpened")) }
        app.updates.closeWindow()
    }

    /// Flow never_in_a_show (U4): ticked -> Show Mode, or a cue that plays, before it is due: nothing is asked or
    /// shown, also once the show is over. An answer that comes after the show began shows nothing. The menu item is
    /// off in Show Mode.
    func testNeverInAShow() async throws {
        let releases = ReleasesStandIn()
        let (wc, time, delegate) = try await quietShowWithReleases(tick: true, releases)
        func show(_ on: Bool) async {
            await wc.requestShowMode(on)
            await assertEventually { wc.isShowMode == on && self.app.isShowOn == on }
        }
        await start(time)
        await show(true)
        XCTAssertFalse(delegate.validateMenuItem(updateItem))
        delegate.lookForUpdate(nil)
        XCTAssertNil(app.updateAlert)
        await show(false)
        await time.fire()
        await letItLook()
        var asked = await releases.asked
        XCTAssertEqual(asked, 0, "left for the next start")
        XCTAssertNil(app.launchPreferences.updateDay)

        // A show in Show Mode is open already as the app starts.
        await show(true)
        await start(time)
        await time.fire()
        await letItLook()
        await show(false)

        // A cue that plays.
        await start(time)
        guard case .success = await wc.store.go(list: list) else { return XCTFail("go") }
        await assertEventually { self.app.isShowOn }
        await time.fire()
        await letItLook()
        asked = await releases.asked
        XCTAssertEqual(asked, 0)
        if case .failure(let e) = await wc.store.transport(.hardStopAll) { XCTFail("\(e)") }
        try await real.advance(seconds: 0.1)
        await assertEventually { !self.app.isShowOn }

        // The answer comes after the show began.
        await releases.give(.late)
        await start(time)
        await time.fire()
        await assertEventually { await releases.isWaiting }
        await show(true)
        await releases.answerLate(ReleasesStandIn.data(["v0.2.0"]))
        await letItLook()
        XCTAssertTrue(wc.updateStrip.isHidden)
        await show(false)
        XCTAssertTrue(wc.updateStrip.isHidden)

        // What is up goes as the show comes on.
        await releases.give(ReleasesStandIn.list("v0.2.0"))
        delegate.lookForUpdate(nil)
        await assertEventually { self.updateWords().contains("openLab 0.2.0 is out") }
        let window = try XCTUnwrap(app.updateAlert?.window)
        await show(true)
        XCTAssertNil(app.updateAlert)
        XCTAssertFalse(window.isVisible)
    }

    /// Flow odd_answers (U5): whatever comes back there is no notice and the app goes on; asked for by hand it says
    /// that it could not look, or that no newer version is out.
    func testOddAnswers() async throws {
        let endless = Data(repeating: 0x20, count: ReleaseList.mostBytes + 1)
        let releases = ReleasesStandIn(.given(endless))
        let (wc, time, delegate) = try await quietShowWithReleases(tick: true, releases)
        await start(time)
        await time.fire()
        await assertEventually { await releases.asked == 1 }
        await assertEventually { !self.app.updates.isAsking }
        XCTAssertTrue(wc.updateStrip.isHidden)
        var odd = 0
        for one in try UpdateCases.answers() where one.says != "newer" {
            odd += 1
            app.updates.own = one.own
            await releases.give(.given(one.answer))
            delegate.lookForUpdate(nil)
            let words = loc(one.says == "newest" ? "update.newest" : "update.unknown")
            await assertEventually(one.name) { self.updateWords().contains(words) }
            XCTAssertFalse(updateWords().contains(loc("update.openPage")), one.name)
            try pressInUpdateWindow(loc("alert.dismiss"))
        }
        XCTAssertGreaterThan(odd, 10)
        XCTAssertTrue(wc.updateStrip.isHidden)
    }

    /// The line gives way to a computer that asks to join, and comes back after it.
    func testTheLineOfANewerVersionGivesWayToAComputerThatAsks() async throws {
        let (wc, _, _) = try await quietShowWithReleases(tick: false, ReleasesStandIn())
        let least = try XCTUnwrap(wc.window?.minSize.height)
        wc.show(update: AppVersion("0.2.0"))
        XCTAssertEqual(wc.window?.minSize.height, least + QuietStrip.height)
        func asks(_ guests: String) throws {
            let state = #"{"sharing":true,"guests":[],"addresses":[],"ask_first":true,"asking":[\#(guests)]}"#
            let message = try ServerMessage.decode(#"{"type":"collaboration","state":\#(state)}"#)
            XCTAssertEqual(wc.store.receive(message), .applied)
        }
        try asks(#"{"key":"k","name":"Laptop","address":"10.0.0.2"}"#)
        XCTAssertTrue(wc.updateStrip.isHidden)
        XCTAssertFalse(wc.askStrip.isHidden)
        XCTAssertEqual(wc.window?.minSize.height, least + QuietStrip.height)
        try asks("")
        XCTAssertFalse(wc.updateStrip.isHidden)
    }

    /// Two workspaces in Show Mode: the keyboard is given back when the last leaves it, and the same as a workspace
    /// in Show Mode closes with one in Edit Mode still open.
    func testTheKeyboardIsGivenBackWithTheLastShowMode() async throws {
        let (asked, first) = try await quietShow()
        let doc = try await addWorkspace()
        let second = try XCTUnwrap(app.windows[doc])
        for wc in [first, second] {
            await wc.requestShowMode(true)
            await assertEventually { wc.isShowMode }
        }
        let held = ShowHold(keys: true).presentation(fullScreen: false)
        XCTAssertEqual(asked.options, [held], "asked for once")
        await first.requestShowMode(false)
        await assertEventually { !first.isShowMode }
        XCTAssertEqual(asked.options, [held])
        guard case .success = await app.session.close(doc: doc, discardChanges: true) else { return XCTFail("close") }
        await assertEventually { self.app.windows[doc] == nil }
        XCTAssertEqual(asked.options, [held, []])
        XCTAssertEqual(asked.activities, 0)
    }

    /// Another space than the full screen window's: the keys are the system's there, as a hold would come along into
    /// the full screen space and outlast Show Mode in it. Back there they are held again.
    func testTheKeysAreNotHeldBesideAFullScreenSpace() async throws {
        let (asked, wc) = try await quietShow()
        func spaceChanged(_ to: FullScreen) async {
            asked.fullScreen = to
            let count = asked.options.count
            NSWorkspace.shared.notificationCenter.post(
                name: NSWorkspace.activeSpaceDidChangeNotification, object: nil)
            await assertEventually { asked.options.count == count + 1 }
        }
        await wc.requestShowMode(true)
        await assertEventually { wc.isShowMode }
        await spaceChanged(.elsewhere)
        XCTAssertEqual(asked.options.last, [])
        await spaceChanged(.here)
        XCTAssertEqual(asked.options.last, ShowHold(keys: true).presentation(fullScreen: true))
    }

    /// A real window in full screen, AppKit asked itself: the menu bar comes to the pointer in Show Mode and after
    /// it, the keys are given back as Show Mode ends there, and nothing is left on, whichever of Show Mode and full
    /// screen came first.
    func testTheMenuBarStaysWithinReachInFullScreen() async throws {
        let window = NSWindow(
            contentRect: NSRect(x: 100, y: 100, width: 400, height: 300),
            styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.collectionBehavior = .fullScreenPrimary
        let system = ShowHoldSystem(begin: { NSObject() }, end: { _ in })
        addTeardownBlock { @MainActor in
            system.apply(ShowHold())
            window.close()
            NSApp.presentationOptions = []
        }
        window.makeKeyAndOrderFront(nil)
        func options(_ keys: Bool, fullScreen: Bool, _ when: String, line: UInt = #line) async {
            let wanted = ShowHold(keys: keys).presentation(fullScreen: fullScreen)
            let done = await eventually {
                window.styleMask.contains(.fullScreen) == fullScreen && NSApp.presentationOptions == wanted
            }
            let has = "\(window.styleMask.contains(.fullScreen)), \(NSApp.presentationOptions), \(FullScreen.now)"
            XCTAssertTrue(done, "\(when): \(has)", line: line)
        }
        system.apply(ShowHold(keys: true))
        await options(true, fullScreen: false, "Show Mode")
        // A window still on its way in ignores being asked out again.
        let isIn = expectation(description: "in full screen")
        let sub = NotificationCenter.default.publisher(for: NSWindow.didEnterFullScreenNotification)
            .sink { _ in isIn.fulfill() }
        window.toggleFullScreen(nil)
        await fulfillment(of: [isIn], timeout: 15)
        sub.cancel()
        await options(true, fullScreen: true, "full screen in Show Mode")
        system.apply(ShowHold())
        await options(false, fullScreen: true, "Show Mode over in full screen")
        system.apply(ShowHold(keys: true))
        await options(true, fullScreen: true, "Show Mode again there")
        system.apply(ShowHold())
        window.toggleFullScreen(nil)
        await options(false, fullScreen: false, "all over")
        XCTAssertEqual(NSApp.presentationOptions, [])
    }

    /// When the keyboard and the app's pace are held; the Windows app decides the same.
    func testWhatIsHeldForWhichShows() {
        func show(_ mode: Bool, _ running: Bool, remote: Bool = false) -> ShowHold.Show {
            ShowHold.Show(isRemote: remote, showMode: mode, running: running)
        }
        func wanted(_ shows: [ShowHold.Show], tick: Bool = true) -> [Bool] {
            let hold = ShowHold.wanted(for: shows, tick: tick)
            return [hold.keys, hold.awake]
        }
        XCTAssertEqual(wanted([]), [false, false])
        XCTAssertEqual(wanted([show(false, false)]), [false, false])
        XCTAssertEqual(wanted([show(false, true)]), [false, true])
        XCTAssertEqual(wanted([show(true, false)]), [true, true])
        XCTAssertEqual(wanted([show(false, false), show(true, false)]), [true, true])
        XCTAssertEqual(wanted([show(true, false)], tick: false), [false, true])
        XCTAssertEqual(wanted([show(true, true, remote: true)]), [false, false], "a guest's keys are their own")
    }

    /// AppKit throws on a combination it does not allow, which would end the app as Show Mode comes on: each fixed
    /// one is asked of AppKit itself here, and what gets an operator out of trouble is in none.
    func testTheSystemAllowsEachFixedCombination() {
        addTeardownBlock { @MainActor in NSApp.presentationOptions = [] }
        var fixed = [ShowHold.keyOptions, ShowHold.keyOptionsInFullScreen, ShowHold.fullScreenOptions]
        if #available(macOS 27.0, *) {
            fixed += [ShowHold.keyOptionsAndCorners, ShowHold.keyOptionsAndCornersInFullScreen]
        }
        for keys in [true, false] {
            for fullScreen in [true, false] {
                let options = ShowHold(keys: keys).presentation(fullScreen: fullScreen)
                XCTAssertTrue(options.isEmpty || fixed.contains(options))
            }
        }
        for options in fixed {
            NSApp.presentationOptions = options
            // AppKit takes the ones with full screen only there: `testTheMenuBarStaysWithinReachInFullScreen`.
            if !options.contains(.fullScreen) { XCTAssertEqual(NSApp.presentationOptions, options) }
            XCTAssertTrue(
                options.isDisjoint(with: [.disableForceQuit, .disableSessionTermination, .disableAppleMenu]))
        }
        NSApp.presentationOptions = []
        XCTAssertEqual(NSApp.presentationOptions, [])
    }

    /// An open cue that is disarmed is not started and the footer says so; a stored reference to a cue the
    /// file lacks loads cleared with a warning; the workspace opens either way.
    func testAnOpenCueThatIsDisarmedOrNotInTheFileNeverStopsTheOpen() async throws {
        engine.forgetSent()
        let disarmed = try await openCopy(
            try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)]) { cues in
                cues[0].set("armed", .bool(false))
            })
        XCTAssertEqual(starts(of: intro), 0)
        XCTAssertTrue(footerText(disarmed).contains("disarmed"), footerText(disarmed))
        let missing = try await openCopy(
            try demoCopy(["open_cue": .string("00000000-0000-0000-0000-00000000dead"), "open_cue_on": .bool(true)]))
        let store = try XCTUnwrap(app.session.stores[missing])
        XCTAssertEqual(store.startCue(.open), .off, "the reference was cleared")
        XCTAssertTrue(
            store.warnings.contains {
                $0.json["code"]?.stringValue == "load_repair"
                    && ($0.json["message"]?.stringValue ?? "").contains("the open cue was turned off and cleared")
            }, "the load said so: \(store.warnings)")
        XCTAssertEqual(starts(of: intro), 0)
    }

    /// A cue whose media file is gone is broken: opening the workspace still works and the cue plays nothing.
    func testAnOpenCueThatIsBrokenLeavesTheWorkspaceOpenAndRunsNothing() async throws {
        let url = try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)])
        try FileManager.default.removeItem(at: url.deletingLastPathComponent().appendingPathComponent("media"))
        engine.forgetSent()
        let doc = try await openCopy(url)
        let store = try XCTUnwrap(app.session.stores[doc])
        try await real.advance(seconds: 0.05)
        await settle()
        XCTAssertNotNil(app.windows[doc])
        XCTAssertNotEqual(store.cueStates[intro]?.state, .running, "a broken cue plays nothing")
    }

    /// A workspace saved without the settings has neither cue, and nothing is asked or started at open or close.
    func testAWorkspaceWithoutStartCuesAsksNothingAtOpenOrClose() async throws {
        engine.forgetSent()
        let doc = try await openCopy(try demoCopy())
        XCTAssertEqual(starts(of: intro), 0)
        XCTAssertEqual(app.session.stores[doc]?.startCue(.close), .off)
        let closed = await app.closeWorkspace(doc)
        XCTAssertTrue(closed)
        XCTAssertFalse(alerts.log.contains { $0.hasPrefix("closeCue") || $0.hasPrefix("openCue") })
    }

    /// Close cue 9 ticked, File > Close: a question offers run, don't run and cancel. Cancel keeps the window
    /// with nothing started; Don't Run goes on to the usual save question; Run starts the cue, then asks to save,
    /// and the window closes once the cue has ended.
    func testCloseCueQuestionOffersRunDontRunAndCancel() async throws {
        let doc = try await openCopy(try demoCopy(["close_cue": .string(waitCue.raw), "close_cue_on": .bool(true)]))
        await makeDirty(doc)
        engine.forgetSent()
        alerts.closeCueChoice = .cancel
        let kept = await app.closeWorkspace(doc)
        XCTAssertFalse(kept)
        XCTAssertEqual(alerts.log.suffix(1), ["closeCue:Demo:9"])
        XCTAssertNotNil(app.windows[doc])
        XCTAssertEqual(starts(of: waitCue), 0, "Cancel starts nothing")
        XCTAssertFalse(alerts.log.contains { $0.hasPrefix("unsaved") })
        alerts.closeCueChoice = .closeWithout
        alerts.saveChoices = [.cancel]
        let stillOpen = await app.closeWorkspace(doc)
        XCTAssertFalse(stillOpen)
        XCTAssertEqual(
            alerts.log.suffix(2), ["closeCue:Demo:9", "unsaved:Demo"], "Don't Run goes on to the save question")
        XCTAssertEqual(starts(of: waitCue), 0)
        // Run: the cue starts after the save question is answered, and the window waits for it to end.
        alerts.closeCueChoice = .run
        alerts.saveChoices = [.cancel]
        let cancelled = await app.closeWorkspace(doc)
        XCTAssertFalse(cancelled)
        XCTAssertEqual(starts(of: waitCue), 0, "a close cancelled at the save question ran nothing")
        alerts.saveChoices = [.dontSave]
        let closing = Task { await app.closeWorkspace(doc) }
        await assertEventually("the cue was started") { starts(of: waitCue) == 1 }
        XCTAssertNotNil(app.windows[doc], "the window waits for the cue")
        try await real.advance(seconds: 4)
        let closed = await closing.value
        XCTAssertTrue(closed)
        XCTAssertNil(app.windows[doc])
    }

    /// A close cue that outlasts the app's wait does not hold the window: it closes when the bound passes,
    /// and the wait on the cue ends with it, so the closed workspace's store is not held afterwards.
    func testCloseWhileTheCloseCueRunsStillClosesWhenTheBoundPasses() throws {
        weak var heldStore: WorkspaceStore?
        drained { [self] in
            let doc = try await openCopy(
                try demoCopy(["close_cue": .string(waitCue.raw), "close_cue_on": .bool(true)]))
            heldStore = app.session.stores[doc]
            alerts.closeCueChoice = .run
            // The engine's word that the cue runs never comes: nothing the store is told ends the wait.
            engine.holdRuntime = true
            // Other waits sleep on the same scheduler (the engine watch); the close's own bound is the one
            // asked for after the close began.
            let asked = await quitScheduler.requested.count
            let closing = Task { await self.app.closeWorkspace(doc) }
            await assertEventually("the cue was started") { self.starts(of: self.waitCue) == 1 }
            await assertEventually("the app is waiting on its bound") {
                await self.quitScheduler.requested.count > asked
            }
            await quitScheduler.fire()
            let closed = await closing.value
            XCTAssertTrue(closed, "a cue that runs on cannot hold the close for ever")
            XCTAssertNil(app.windows[doc])
            engine.holdRuntime = false
            engine.releaseResults()
        }
        for _ in 0..<500 where heldStore != nil {
            autoreleasepool { _ = RunLoop.current.run(mode: .default, before: Date(timeIntervalSinceNow: 0.01)) }
        }
        XCTAssertNil(heldStore, "the wait on the cue let go of the closed workspace")
    }

    /// A workspace with an open cue is closed before its show arrives: the wait for the show ends with the
    /// close, without its bound passing, and lets go of the workspace's store and of the app's windows
    /// at once; nothing is started.
    func testAWorkspaceClosedBeforeItsShowArrivesIsReleasedAtOnce() throws {
        weak var heldStore: WorkspaceStore?
        weak var heldWindow: NSWindow?
        drained { [self] in
            let url = try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)])
            engine.forgetSent()
            engine.holdSnapshots = true
            let before = Set(app.windows.keys)
            await app.openWorkspace(url: url)
            await assertEventually("the window opened") { self.app.windows.count == before.count + 1 }
            let doc = try XCTUnwrap(Set(app.windows.keys).subtracting(before).first)
            heldStore = app.session.stores[doc]
            heldWindow = app.windows[doc]?.window
            XCTAssertNil(heldStore?.model, "the show has not arrived")
            XCTAssertEqual(app.openCueWaits.count, 1, "the open cue waits for the show")
            let closed = await app.closeWorkspace(doc)
            XCTAssertTrue(closed)
            XCTAssertTrue(app.openCueWaits.isEmpty, "the close ended the wait")
            let chain = app.openCueChain
            let done = Counter()
            Task {
                await chain?.value
                done.count = 1
            }
            // No bound is fired: the close alone ends the wait.
            await assertEventually("the wait ended without its bound") { done.count == 1 }
            engine.holdSnapshots = false
            engine.releaseResults()
            await settle()
            XCTAssertEqual(starts(of: intro), 0, "nothing was started")
        }
        for _ in 0..<500 where heldStore != nil || heldWindow != nil {
            autoreleasepool { _ = RunLoop.current.run(mode: .default, before: Date(timeIntervalSinceNow: 0.01)) }
        }
        XCTAssertNil(heldStore, "the closed workspace's store is let go")
        XCTAssertNil(heldWindow, "and its window")
    }

    /// The engine never sends the show of a workspace just opened: the wait for its open cue gives up at
    /// the bound, and the footer and the log say no open cue was started.
    func testAnOpenCueWhoseShowNeverArrivesIsGivenUpWithANotice() async throws {
        let url = try demoCopy(["open_cue": .string(intro.raw), "open_cue_on": .bool(true)])
        engine.forgetSent()
        engine.holdSnapshots = true
        let before = Set(app.windows.keys)
        await app.openWorkspace(url: url)
        await assertEventually("the window opened") { app.windows.count == before.count + 1 }
        let doc = try XCTUnwrap(Set(app.windows.keys).subtracting(before).first)
        let store = try XCTUnwrap(app.session.stores[doc])
        XCTAssertNil(store.model)
        let done = Counter()
        let chain = app.openCueChain
        Task {
            await chain?.value
            done.count = 1
        }
        await assertEventually("the wait gives up at its bound") {
            await self.quitScheduler.fire()
            return done.count == 1
        }
        XCTAssertEqual(footerText(doc), loc("openCue.noModel"))
        XCTAssertEqual(store.logEntries.last { $0.level == .error }?.message, loc("openCue.noModel"))
        engine.holdSnapshots = false
        engine.releaseResults()
        await assertEventually("the show arrives late") { store.model != nil }
        await settle()
        XCTAssertEqual(starts(of: intro), 0, "a show that came after the bound starts nothing")
    }

    /// The close cue's number is still being typed in the settings when Quit is chosen while a cue plays:
    /// the number is taken first, and the quit asks the one close-cue question for it, carrying the
    /// warning that cues play, instead of the quit's own playing question as well.
    func testQuitWithACloseCueNumberStillBeingTypedAsksOnceForThatCue() async throws {
        try await quiet("1")
        let doc = try await openCopy(try demoCopy(name: "Alpha"))
        let wc = try XCTUnwrap(app.windows[doc])
        await wc.showSettings().value
        let sc = try XCTUnwrap(wc.existingSettingsWindow)
        sc.closeCueCheck.performClick(nil)
        let editor = try XCTUnwrap(sc.closeCueField.currentEditor(), "the tick put the caret in the field")
        editor.string = "9"
        sc.closeCueField.markTyped()
        guard case .success = await wc.store.transport(.start(cue: intro)) else { return XCTFail("start") }
        try await real.advance(seconds: 0.05)
        await assertEventually { wc.store.cueStates[self.intro]?.state == .running }
        alerts.closeCueChoice = .cancel
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertEqual(alerts.log, ["closeCue:Alpha:9"], "one question, for the typed cue")
        XCTAssertEqual(alerts.closeCueContexts.last, CloseCueContext(playing: true, showMode: false))
        XCTAssertEqual(wc.store.startCue(.close), .cue(id: waitCue, number: "9"))
    }

    /// In Show Mode, or with cues playing, the close-cue question is the only one: it says so, and the
    /// separate confirmations are not asked.
    func testCloseCueQuestionInShowModeAndWhilePlayingIsOneQuestion() async throws {
        let doc = try await openCopy(try demoCopy(["close_cue": .string(waitCue.raw), "close_cue_on": .bool(true)]))
        app.windows[doc]?.setShowMode(true)
        alerts.closeCueChoice = .cancel
        let kept = await app.closeWorkspace(doc)
        XCTAssertFalse(kept)
        XCTAssertEqual(alerts.log, ["closeCue:Demo:9"], "one question")
        XCTAssertEqual(alerts.closeCueContexts.last, CloseCueContext(playing: false, showMode: true))
        // Playing in Show Mode: still one question, and it says both.
        let playing = try XCTUnwrap(app.session.stores[doc])
        guard case .success = await playing.transport(.start(cue: intro)) else { return XCTFail("start") }
        try await real.advance(seconds: 0.05)
        await assertEventually { playing.cueStates[intro]?.state == .running }
        let again = await app.closeWorkspace(doc)
        XCTAssertFalse(again)
        XCTAssertEqual(alerts.log, ["closeCue:Demo:9", "closeCue:Demo:9"])
        XCTAssertEqual(alerts.closeCueContexts.last, CloseCueContext(playing: true, showMode: true))
    }

    /// Quit with two workspaces holding close cues: each asks in turn (its window in front), Cancel on any
    /// stops the quit with nothing started, and a workspace with no close cue asks nothing.
    func testQuitWithTwoWorkspacesHoldingCloseCuesAsksEachInTurnAndCancelStopsTheQuit() async throws {
        try await quiet("1")
        let a = try await openCopy(
            try demoCopy(["close_cue": .string(waitCue.raw), "close_cue_on": .bool(true)], name: "Alpha"))
        let b = try await openCopy(
            try demoCopy(["close_cue": .string(intro.raw), "close_cue_on": .bool(true)], name: "Beta"))
        _ = try await openCopy(try demoCopy(name: "Gamma"))
        engine.forgetSent()
        alerts.closeCueChoice = .run
        alerts.onAsk = { [alerts] in
            guard let alerts, alerts.log.last == "closeCue:Beta:1" else { return }
            alerts.closeCueChoice = .cancel
        }
        let quit = await quitApp()
        XCTAssertFalse(quit)
        XCTAssertEqual(alerts.log.filter { $0.hasPrefix("closeCue") }, ["closeCue:Alpha:9", "closeCue:Beta:1"])
        XCTAssertEqual(starts(of: waitCue), 0, "nothing started: the Cancel came before any run")
        XCTAssertEqual(starts(of: intro), 0)
        XCTAssertFalse(engine.sent.contains { if case .goodbye = $0 { return true } else { return false } })
        XCTAssertNotNil(app.windows[a])
        XCTAssertNotNil(app.windows[b])
    }

    /// Quit with Run chosen: the cue is started after the questions and save prompts, then the app quits.
    func testQuitRunsTheChosenCloseCuesThenSaysGoodbye() async throws {
        try await quiet("1")
        _ = try await openCopy(
            try demoCopy(["close_cue": .string(waitCue.raw), "close_cue_on": .bool(true)], name: "Alpha"))
        engine.forgetSent()
        alerts.closeCueChoice = .run
        alerts.saveChoices = [.dontSave, .dontSave]
        let app = app!
        let quitting = Task { await app.prepareToQuit() }
        await assertEventually("the cue was started: \(alerts.log)") { starts(of: waitCue) == 1 }
        XCTAssertFalse(engine.sent.contains { if case .goodbye = $0 { return true } else { return false } })
        await assertEventually("the app is waiting on its bound") { await quitScheduler.waitingCount >= 1 }
        let finished = Counter()
        let waiter = Task {
            let result = await quitting.value
            finished.count = 1
            return result
        }
        await assertEventually("the quit ends once its bounds fire") {
            await quitScheduler.fire()
            return finished.count == 1
        }
        let quit = await waiter.value
        XCTAssertTrue(quit)
        XCTAssertTrue(engine.sent.contains { if case .goodbye(true) = $0 { return true } else { return false } })
    }
}
