// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// One computer of a test on two: an engine of its own that may share and join shows, and the app on it.
@MainActor
private final class Computer {
    let name: String
    let engine: TestEngine
    let wire = WireTap()
    let app: AppController
    let alerts = ScriptedAlerts()
    /// Which of the app's windows has the keys.
    var key: NSWindow?
    /// What the app put up saying why another computer's show closed.
    private(set) var ended: [NSWindow] = []
    /// The engine started after a crash of the first.
    private var next: (processes: SystemEngineProcesses, pid: Int32)?

    /// `finder`: the loopback port by which it finds the shows of the computers that have the same one.
    /// `displays`: its virtual displays, with which it has a stage host.
    init(_ name: String, finder: UInt16? = nil, displays: String? = nil) async throws {
        self.name = name
        engine = try await TestEngine.start(displays: displays, collaboration: name, finder: finder)
        let url = engine.infoURL
        let session = EngineSession(transport: wire, infoProvider: { EngineConnectionInfo.load(from: url) })
        app = AppController(session: session)
        app.launching = true  // never the launcher
        app.alerts = alerts
        app.noteRecent = { _ in }
        app.recentURLs = { [] }
        app.beep = {}
        // Weak: the app can live on for a moment after its test, and may still ask.
        app.keyWindow = { [weak self] in self?.key }
        app.presentEnded = { [weak self] in self?.ended.append($0) }
        session.start()
        guard await eventually({ session.connectionState == .connected }) else { throw TestEngineError.notConnected }
    }

    /// Opens a copy of the test show; its window, with the keys.
    func open(_ show: String) async throws -> WorkspaceWindowController {
        let doc = try await engine.open(show)
        guard await eventually({ self.app.windows[doc]?.store.model != nil }), let wc = app.windows[doc] else {
            throw TestEngineError.refused("no window for \(show)")
        }
        key = wc.window
        return wc
    }

    /// Ticks the box that lets others join; the address and code to type on them.
    func share(_ wc: WorkspaceWindowController) async throws -> (address: String, code: String) {
        let pane = wc.settingsWindow.collaborationPane
        await pane.refresh()
        pane.shareCheck.performClick(nil)
        await pane.pending?.value
        // Being asked first has tests of its own.
        pane.askCheck.performClick(nil)
        await pane.pending?.value
        var port: Substring?
        let marker = "can join on port "
        let ready = await eventually {
            port =
                wc.store.logEntries.compactMap { entry in
                    entry.message.range(of: marker).map { entry.message[$0.upperBound...] }
                }.last
            return port != nil && wc.store.collaboration?.code != nil && wc.store.collaboration?.askFirst == false
        }
        guard ready, let port, let code = wc.store.collaboration?.code?.code else {
            throw TestEngineError.refused("nothing is shared: \(engine.logText)")
        }
        return ("127.0.0.1:\(port)", code)
    }

    /// Types into Connect to Show and presses Connect.
    func connect(_ address: String, _ code: String) async {
        let window = app.connectWindow
        window.addressField.stringValue = address
        window.codeField.stringValue = code
        window.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: window.codeField))
        window.connectButton.performClick(nil)
        await window.joining?.value
    }

    /// The window on another computer's show, once it is there, with the keys.
    func remoteWindow() async throws -> WorkspaceWindowController {
        guard
            await eventually({
                self.app.allWindows.contains { $0.store.model != nil && $0.store.remote?.link == .connected }
            }), let wc = app.allWindows.first(where: { $0.store.isRemote })
        else { throw TestEngineError.refused("no show was joined: \(app.connectWindow.messageLabel.stringValue)") }
        key = wc.window
        return wc
    }

    func press(_ character: String, _ code: UInt16) throws {
        let event = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                characters: character, charactersIgnoringModifiers: character, isARepeat: false, keyCode: code))
        _ = app.handleKeyDown(event)
        app.handleKeyUp(event)
    }
    func pressSpace() throws { try press(" ", 49) }
    func pressEscape() throws { try press("\u{1b}", 53) }

    /// Transport actions the app sent since `wire.forgetSent()`.
    var transports: [TransportAction] {
        wire.sent.compactMap { if case .transport(_, let action) = $0 { return action } else { return nil } }
    }

    /// Its engine crashes and another takes its place, as the app's supervisor would start it.
    func crashAndRestartEngine() async throws {
        engine.kill()
        let support = engine.infoURL.deletingLastPathComponent().deletingLastPathComponent()
        let processes = SystemEngineProcesses(
            infoURL: engine.infoURL, watchStderr: false,
            arguments: TestEngineOptions(clock: .stepped, appSupport: support, collaboration: name).engineArguments,
            watchStdin: true)
        let pid = try processes.spawnEngine()
        next = (processes, pid)
        let ready = await eventually {
            if case .success(let info) = processes.readInfo() { return info.pid == pid }
            return false
        }
        guard ready else { throw TestEngineError.notConnected }
    }

    func endRestartedEngine() {
        if let next { next.processes.signal(next.pid, .kill) }
        next = nil
    }

    func end() {
        app.closeAllWindows()
        app.session.stop()
        wire.releaseResults()
        endRestartedEngine()
        engine.stopInBackground()
    }
}

/// Collaboration (NET-06) by what the operators do: the app on two computers, each with a real engine, the second
/// joined to the first one's show over the loopback.
@MainActor
final class RemoteShowTests: XCTestCase {
    private var booth: Computer!
    private var laptop: Computer!
    private let intro: ModelID = "00000000-0000-0000-0000-00000000000a"
    private let act: ModelID = "00000000-0000-0000-0000-000000000020"
    private let list: ModelID = "00000000-0000-0000-0000-000000000001"

    override func setUp() async throws {
        booth = try await Computer("Booth")
        laptop = try await Computer("Laptop")
        NotesKeeper.folder = laptop.engine.folder.appendingPathComponent("kept-notes", isDirectory: true)
    }

    override func tearDown() async throws {
        booth?.end()
        laptop?.end()
        (booth, laptop) = (nil, nil)
    }

    /// The show open on Booth and joined from Laptop with `rights`: both windows.
    private func joined(_ show: String = "Demo", edit: Bool = false, control: Bool = false) async throws -> (
        host: WorkspaceWindowController, remote: WorkspaceWindowController
    ) {
        let host = try await booth.open(show)
        let (address, code) = try await booth.share(host)
        await laptop.connect(address, code)
        let remote = try await laptop.remoteWindow()
        await assertEventually("the host lists the computer") { host.store.collaboration?.guests.count == 1 }
        if edit || control { try await give(host, edit: edit, control: control, seenBy: remote) }
        laptop.wire.forgetSent()
        return (host, remote)
    }

    /// Ticks the rights of the one computer in Booth's list.
    private func give(
        _ host: WorkspaceWindowController, edit: Bool, control: Bool, seenBy remote: WorkspaceWindowController
    ) async throws {
        let pane = host.settingsWindow.collaborationPane
        await assertEventually("the computer is listed") { pane.nameLabels.count == 1 }
        for (box, on) in [(pane.editBoxes[0], edit), (pane.controlBoxes[0], control)] where (box.state == .on) != on {
            box.performClick(nil)
            await pane.pending?.value
        }
        // The two computers hear of it in either order.
        let given = CollabRights(view: true, edit: edit, control: control)
        await assertEventually("the rights arrive") { remote.store.remote?.rights == given }
        await assertEventually("the host hears of them") { host.store.collaboration?.guests.first?.rights == given }
    }

    private func name(_ cue: ModelID, _ wc: WorkspaceWindowController) -> String? { wc.store.model?.cue(cue)?.name }

    private func refusal(_ wc: WorkspaceWindowController) -> String { wc.remoteStrip.refusalLabel.stringValue }

    /// Hands a store what its engine would send.
    private func receive(_ store: WorkspaceStore, _ message: String) throws {
        XCTAssertEqual(store.receive(try ServerMessage.decode(message)), .applied)
    }

    /// The link to Booth as the remote window's engine would tell it, with every right while it is up.
    private func link(_ remote: WorkspaceWindowController, up: Bool) throws {
        let link = up ? "connected" : "retrying"
        try receive(
            remote.store,
            """
            {"type": "remote_show", "state": {"host": "Booth", "key": "f0", "address": "127.0.0.1:53100",
            "rights": {"view": true, "edit": \(up), "control": \(up)}, "link": {"type": "\(link)"}}}
            """)
    }

    // MARK: Joining

    func testSharingIsOffUntilItsBoxIsTickedAndNobodyIsListed() async throws {
        let host = try await booth.open("Demo")
        let pane = host.settingsWindow.collaborationPane
        await pane.refresh()
        XCTAssertTrue(pane.shareCheck.isEnabled)
        XCTAssertEqual(pane.shareCheck.state, .off)
        XCTAssertFalse(pane.emptyLabel.isHidden)
        XCTAssertEqual(pane.codeLabel.stringValue, "")
        XCTAssertFalse(booth.engine.logText.contains("can join on port"), "nothing listens")
    }

    private func boxes(_ pane: CollaborationPane) -> [Bool] {
        [pane.viewBoxes[0], pane.editBoxes[0], pane.controlBoxes[0]].map { $0.state == .on }
    }

    /// What the engine itself holds, asked for now.
    private func held(_ store: WorkspaceStore) async -> CollabRights? {
        _ = await store.refreshCollaboration()
        return store.collaboration?.guests.first?.rights
    }

    /// Tells `store`, as its engine would, that `guest` is the one computer known, with its rights or `rights`.
    private func tell(_ store: WorkspaceStore, _ guest: GuestEntry, rights: CollabRights? = nil) throws {
        let r = rights ?? guest.rights
        try receive(
            store,
            """
            {"type": "collaboration", "state": {"sharing": true, "guests": [{
            "key": "\(guest.key)", "name": "\(guest.name)",
            "rights": {"view": \(r.view), "edit": \(r.edit), "control": \(r.control)}}]}}
            """)
    }

    /// Edit is taken away, the engine's word from before that comes after its answer, and Control is given: each
    /// click says its own right alone, so both hold. A right taken away elsewhere between two clicks stays away.
    func testEachClickOnARightChangesThatRightAloneHoweverLateTheNews() async throws {
        let (host, remote) = try await joined(edit: true)
        let store = host.store
        let pane = host.settingsWindow.collaborationPane
        let before = try XCTUnwrap(store.collaboration?.guests.first)
        XCTAssertEqual(before.rights, CollabRights(view: true, edit: true, control: false))
        pane.editBoxes[0].performClick(nil)
        XCTAssertEqual(boxes(pane), [true, false, false], "as clicked")
        await pane.answered()
        try tell(store, before)
        pane.controlBoxes[0].performClick(nil)
        await pane.answered()
        let wanted = CollabRights(view: true, edit: false, control: true)
        var now = await held(store)
        XCTAssertEqual(now, wanted)
        await assertEventually { self.boxes(pane) == [true, false, true] }
        await assertEventually("the rights arrive") { remote.store.remote?.rights == wanted }

        booth.wire.holdSnapshots = true  // the engine is slow to be heard
        pane.editBoxes[0].performClick(nil)
        async let elsewhere = store.setGuestRights(before.key, RightsChange(control: false))
        await settle()
        booth.wire.holdSnapshots = false
        booth.wire.releaseResults()
        _ = await elsewhere
        pane.editBoxes[0].performClick(nil)
        await pane.answered()
        now = await held(store)
        XCTAssertEqual(now, CollabRights(view: true, edit: false, control: false))
        await assertEventually { self.boxes(pane) == [true, false, false] }
    }

    /// Without View nothing is left, and Edit clicked then ticks View too. A right the engine refuses, of a
    /// computer just forgotten or whose View was just taken away, goes from its box, and the page says why; so does a click with no word after its answer.
    func testViewGoesWithTheRestAndARefusedRightGoesFromItsBox() async throws {
        let (host, _) = try await joined(edit: true, control: true)
        let store = host.store
        let pane = host.settingsWindow.collaborationPane
        pane.viewBoxes[0].performClick(nil)
        await pane.answered()
        var now = await held(store)
        XCTAssertEqual(now, CollabRights(view: false, edit: false, control: false))
        await assertEventually { self.boxes(pane) == [false, false, false] && self.laptop.app.allWindows.isEmpty }
        // The page still shows View, as with the word on its way.
        let gone = try XCTUnwrap(store.collaboration?.guests.first)
        try tell(store, gone, rights: CollabRights(view: true, edit: false, control: false))
        pane.editBoxes[0].performClick(nil)
        await pane.answered()
        XCTAssertEqual(pane.messageLabel.stringValue, loc("settings.collab.refused.needsView"))
        now = await held(store)
        XCTAssertEqual(now, CollabRights(view: false, edit: false, control: false))
        pane.editBoxes[0].performClick(nil)
        await pane.answered()
        now = await held(store)
        XCTAssertEqual(now, CollabRights(view: true, edit: true, control: false))

        let guest = try XCTUnwrap(store.collaboration?.guests.first)
        guard case .success = await store.forgetGuest(guest.key) else { return XCTFail("forget") }
        await assertEventually { store.collaboration?.guests.isEmpty == true }
        // The page still lists it, as with the word on its way.
        try tell(store, guest)
        pane.controlBoxes[0].performClick(nil)
        XCTAssertEqual(boxes(pane), [true, true, true])
        await pane.answered()
        XCTAssertEqual(pane.refusals, 2)
        XCTAssertEqual(pane.messageLabel.stringValue, loc("settings.collab.refused.forgotten"))
        XCTAssertEqual(boxes(pane), [true, true, false])
    }

    func testTypingTheAddressAndCodeOpensTheShowMarkedRemoteWithViewOnlyOnItsStrip() async throws {
        let (host, remote) = try await joined()
        XCTAssertFalse(remote.remoteStrip.isHidden)
        XCTAssertEqual(
            remote.remoteStrip.stateLabel.stringValue, String(format: loc("collab.strip.connected"), "Booth"))
        XCTAssertEqual(remote.window?.title.contains("Booth"), true, remote.window?.title ?? "")
        XCTAssertEqual(rights(remote), loc("collab.rights.view"))
        XCTAssertFalse(remote.footer.modeSwitch.isEnabled)
        XCTAssertTrue(remote.footer.settingsButton.isEnabled, "the settings can be read")
        XCTAssertFalse(laptop.app.connectWindow.window?.isVisible == true, "it closes once the show is open")
        let pane = host.settingsWindow.collaborationPane
        await assertEventually { pane.nameLabels.first?.stringValue == "Laptop" }
        XCTAssertEqual(
            [pane.viewBoxes[0].state, pane.editBoxes[0].state, pane.controlBoxes[0].state], [.on, .off, .off])
        XCTAssertTrue(host.remoteStrip.isHidden, "the show computer's own window is as ever")
        XCTAssertNil(rights(host))
    }

    /// A guest who may control drags a running cue's row and both computers show it; one who may only watch has
    /// no line and a press does nothing.
    func testFlow12AGuestWhoMayControlScrubsAndOneWhoMayOnlyWatchHasNoLine() async throws {
        let (host, remote) = try await joined()
        let wait = ModelID("00000000-0000-0000-0000-0000000005c1")
        var cue = TestSnapshots.cueJSON(
            id: wait.raw, number: "99", name: "Hold",
            kind: .object(["type": .string("wait"), "duration": .double(60)]))
        cue.set("triggers", .object(["hotkey": .null, "osc": .null]))
        cue.set("second_trigger", .string("nothing"))
        cue.set("second_trigger_on_release", .bool(false))
        guard case .success = await host.store.send(command: .addCue(cue, list: list, parent: nil, index: 0)) else {
            return XCTFail("add")
        }
        guard case .success = await host.store.transport(.start(cue: wait)) else { return XCTFail("start") }
        // A cue with nothing left but its post-wait.
        let tail = ModelID("00000000-0000-0000-0000-0000000005c2")
        var memo = TestSnapshots.cueJSON(
            id: tail.raw, number: "98", name: "Tail", kind: .object(["type": .string("memo")]), postWait: 40,
            continueMode: "auto_continue")
        memo.set("triggers", .object(["hotkey": .null, "osc": .null]))
        memo.set("second_trigger", .string("nothing"))
        memo.set("second_trigger_on_release", .bool(false))
        guard case .success = await host.store.send(command: .addCue(memo, list: list, parent: nil, index: 1)),
            case .success = await host.store.transport(.start(cue: tail))
        else { return XCTFail("tail") }
        func row(_ wc: WorkspaceWindowController, _ cue: ModelID? = nil) throws -> ActiveCueCell {
            let cue = cue ?? wait
            wc.setVisible(.sidebar, true)
            wc.sidebar.showTab(1)
            wc.window?.layoutIfNeeded()
            let index = try XCTUnwrap(wc.sidebar.activeCues.firstIndex(of: cue))
            let cell = try XCTUnwrap(
                wc.sidebar.activeTable.view(atColumn: 0, row: index, makeIfNecessary: true) as? ActiveCueCell)
            cell.layoutSubtreeIfNeeded()
            return cell
        }
        func gone(_ wc: WorkspaceWindowController) -> Double { wc.store.progress[wait]?.elapsed ?? -1 }
        func soon(_ message: String, _ condition: @MainActor () -> Bool) async {
            let ok = await eventually {
                try? await self.booth.engine.advance(seconds: 0)
                return condition()
            }
            XCTAssertTrue(ok, message)
        }
        try await booth.engine.advance(seconds: 5)
        await soon("the guest sees it run") { remote.sidebar.activeCues.contains(wait) && gone(remote) > 4.5 }
        let watched = try row(remote)
        watched.mouseEntered(with: try watched.mouse(.mouseMoved, at: 0.5))
        XCTAssertTrue(watched.line.isHidden, "no line for one who may only watch")
        watched.mouseDown(with: try watched.mouse(.leftMouseDown, at: 0.5))
        watched.enclosingScrollView?.mouseUp(with: try watched.mouse(.leftMouseUp, at: 0.5))
        XCTAssertNil(remote.sidebar.scrubHold)
        await soon("the guest sees the post-wait") {
            remote.sidebar.activeCues.contains(tail) && remote.store.waits[tail]?[.postWait] != nil
        }
        let waiting = try row(remote, tail)
        XCTAssertTrue(waiting.line.isHidden)
        XCTAssertTrue(waiting.times.stringValue.contains("-00:3"), "its times: \(waiting.times.stringValue)")
        XCTAssertGreaterThan(waiting.bar.doubleValue, 0.05, "and its bar")
        try await booth.engine.advance(seconds: 1)
        await soon("the press did nothing") { gone(host) > 5.5 }
        XCTAssertLessThan(gone(host), 7)
        try await give(host, edit: false, control: true, seenBy: remote)
        try await booth.engine.advance(seconds: 0.2)
        await soon("the guest may control") { remote.sidebar.scrubSpan(wait) != nil }
        let cell = try row(remote)
        cell.mouseDown(with: try cell.mouse(.leftMouseDown, at: 0.5))
        cell.enclosingScrollView?.mouseDragged(with: try cell.mouse(.leftMouseDragged, at: 0.75))
        cell.layoutSubtreeIfNeeded()
        XCTAssertEqual(cell.line.frame.midX / cell.bounds.width, 0.75, accuracy: 0.01)
        cell.enclosingScrollView?.mouseUp(with: try cell.mouse(.leftMouseUp, at: 0.75))
        let there = await eventually {
            try? await self.booth.engine.advance(seconds: 0.05)
            return gone(host) >= 44.5 && gone(remote) >= 44.5
        }
        XCTAssertTrue(there, "host \(gone(host)), guest \(gone(remote))")
        XCTAssertLessThan(gone(host), 50)
        XCTAssertEqual(try row(host).times.stringValue.hasPrefix(CueTime.running(45).prefix(3).description), true)
    }

    /// Flow `guests_and_the_app_work_with_input_off`: all network input off on Booth, and GO and the panic of both
    /// computers act. Laptop's window says that input is off there, and cannot switch it.
    func testGuestsAndTheAppWorkWithInputOff() async throws {
        let (host, remote) = try await joined(control: true)
        await booth.app.setNetworkInputOverrides(NetworkInputOverrides(externalDisabled: true, localDisabled: true))
        let words = loc("inputOff.short.external") + " · " + loc("inputOff.short.local")
        await assertEventually("both windows say so") {
            try? await self.booth.engine.advance(seconds: 0.3)
            return [host, remote].allSatisfy {
                !$0.footer.inputOffMark.isHidden && $0.footer.overrideLabel.stringValue == words
            }
        }
        for computer in [laptop!, booth!] {
            try computer.pressSpace()
            await assertEventually("\(computer.name)'s GO plays") {
                try? await self.booth.engine.advance(seconds: 0.05)
                return host.store.anyPlaying() && remote.store.anyPlaying()
            }
            try computer.pressEscape()
            await assertEventually("\(computer.name)'s panic stops it") {
                try? await self.booth.engine.advance(seconds: 0.3)
                return !host.store.anyActive() && !remote.store.anyActive()
            }
            guard case .success = await booth.app.run(.resetAll, on: host.store).value else { return XCTFail("reset") }
        }
        // Laptop's switches are its own engine's: with only Booth's show open they cannot be used.
        laptop.app.showOverrideControls()
        XCTAssertFalse(laptop.app.overrides.externalInputSwitch.isEnabled)
        XCTAssertFalse(laptop.app.overrides.localInputSwitch.isEnabled)
        laptop.app.overrides.panel?.close()
        XCTAssertFalse(host.footer.inputOffMark.isHidden)
    }

    func testAWrongCodeIsRefusedInTheWindowFiveMakeItWaitAndTheHostInShowModeSeesNothing() async throws {
        let host = try await booth.open("Demo")
        let (address, _) = try await booth.share(host)
        await host.requestShowMode(true)
        // Both computers' windows are this process's: the one the guest types in is up before they are counted.
        await laptop.app.showConnect()?.value
        let connect = laptop.app.connectWindow
        XCTAssertEqual(connect.window?.isVisible, true)
        let up = { NSApp.windows.filter { $0.isVisible && isAppWindow($0) }.map(\.title).sorted() }
        let before = up()
        for _ in 0..<5 {
            await laptop.connect(address, "00000000")
            XCTAssertEqual(connect.messageLabel.stringValue, loc("collab.refused.wrong_code"))
        }
        await laptop.connect(address, "00000000")
        XCTAssertEqual(connect.messageLabel.stringValue, loc("collab.refused.join_locked"))
        XCTAssertTrue(laptop.app.allWindows.isEmpty)
        XCTAssertEqual(up(), before, "nothing came up")
        XCTAssertNil(host.window?.attachedSheet)
        XCTAssertEqual(booth.alerts.log + booth.alerts.errors, [])
    }

    /// After a wrong code the caret is in the code's box, where macOS may put a window of its own beside it.
    func testTheConnectWindowClosedAfterAWrongCodeStaysClosedAndLeavesTheKeysToTheShow() async throws {
        let host = try await booth.open("Demo")
        let (address, code) = try await booth.share(host)
        await laptop.app.showConnect()?.value
        let connect = laptop.app.connectWindow
        for _ in 0..<2 { await laptop.connect(address, "00000000") }
        XCTAssertEqual(connect.messageLabel.stringValue, loc("collab.refused.wrong_code"))
        connect.closeButton.performClick(nil)
        await connect.readHosts()  // an answer that comes late draws the closed window again
        XCTAssertEqual(connect.window?.isVisible, false, "closed")

        await laptop.app.showConnect()?.value
        await laptop.connect(address, "00000000")
        await laptop.connect(address, code)
        let remote = try await laptop.remoteWindow()
        await connect.readHosts()
        XCTAssertEqual(connect.window?.isVisible, false, "the show is open")
        XCTAssertEqual(remote.window?.isVisible, true)
    }

    func testPickingAComputerJoinedBeforeOpensItsShowWithNoCode() async throws {
        let (_, remote) = try await joined()
        let left = await laptop.app.closeWorkspace(remote.store)
        XCTAssertTrue(left)
        let connect = laptop.app.connectWindow
        await connect.readHosts()
        XCTAssertEqual(connect.hosts.map(\.name), ["Booth"])
        connect.hostsTable.selectRowIndexes([0], byExtendingSelection: false)
        connect.hostActivated()
        await connect.joining?.value
        let again = try await laptop.remoteWindow()
        XCTAssertEqual(name(intro, again), "Intro")
    }

    // MARK: Rights ticked one after another

    /// What Booth's engine could have said of who may join: one computer with these rights.
    private func tellJoiners(
        _ host: WorkspaceWindowController, key: String, edit: Bool, control: Bool, sharing: Bool = true,
        askFirst: Bool = false
    ) throws {
        try receive(
            host.store,
            """
            {"type": "collaboration", "state": {"sharing": \(sharing), "ask_first": \(askFirst), "guests": [
            {"key": "\(key)", "name": "Laptop", "address": "127.0.0.1",
            "rights": {"view": true, "edit": \(edit), "control": \(control)}}]}}
            """)
    }

    /// Two clicks one after the other, with old news between them: the second leaves the first as it was asked,
    /// on the page meanwhile too, and what is said elsewhere counts after them.
    func testATickIsKeptByTheNextOneWithOldNewsBetweenThem() async throws {
        let (host, _) = try await joined()
        let pane = host.settingsWindow.collaborationPane
        await assertEventually("the computer is listed") { pane.nameLabels.count == 1 }
        let key = try XCTUnwrap(host.store.collaboration?.guests.first?.key)
        func ticks() -> [Bool] { [pane.editBoxes[0], pane.controlBoxes[0]].map { $0.state == .on } }
        // Both ticked; then both taken away; then Control, and Edit.
        let rounds: [(clicks: [Int], want: Bool)] = [([0, 1], true), ([0, 1], false), ([1, 0], true)]
        for (clicks, want) in rounds {
            let old = ticks()
            var shown = old
            for i in clicks {
                [pane.editBoxes[0], pane.controlBoxes[0]][i].performClick(nil)
                shown[i].toggle()
                try tellJoiners(host, key: key, edit: old[0], control: old[1])
                XCTAssertEqual(ticks(), shown, "as clicked, whatever comes between")
            }
            await pane.answered()
            XCTAssertEqual(
                host.store.collaboration?.guests.first?.rights,
                CollabRights(view: true, edit: want, control: want), "the engine has both")
            XCTAssertEqual(ticks(), [want, want])
        }
        // Taken away elsewhere: nothing asked here holds against it.
        try tellJoiners(host, key: key, edit: false, control: true)
        XCTAssertEqual(ticks(), [false, true])
        // One the engine does not know is refused: its box goes back and the reason is said.
        let unknown = String(repeating: "a", count: 64)
        try tellJoiners(host, key: unknown, edit: false, control: false)
        pane.editBoxes[0].performClick(nil)
        XCTAssertEqual(ticks(), [true, false])
        await pane.answered()
        XCTAssertEqual(ticks(), [false, false])
        XCTAssertNotEqual(pane.messageLabel.stringValue, "")
    }

    /// The two boxes above the list stay as they were clicked when old news comes before the engine has it.
    func testSharingAndAskingFirstStayAsClickedWithOldNewsBefore() async throws {
        let (host, _) = try await joined()
        let pane = host.settingsWindow.collaborationPane
        let key = try XCTUnwrap(host.store.collaboration?.guests.first?.key)
        XCTAssertEqual([pane.askCheck.state, pane.shareCheck.state], [.off, .on])
        pane.askCheck.performClick(nil)
        try tellJoiners(host, key: key, edit: false, control: false)
        XCTAssertEqual(pane.askCheck.state, .on)
        await pane.answered()
        XCTAssertEqual(pane.askCheck.state, .on)
        XCTAssertEqual(host.store.collaboration?.askFirst, true)
        pane.shareCheck.performClick(nil)
        try tellJoiners(host, key: key, edit: false, control: false, askFirst: true)
        XCTAssertEqual(pane.shareCheck.state, .off)
        await pane.answered()
        XCTAssertEqual(pane.shareCheck.state, .off)
        XCTAssertEqual(host.store.collaboration?.sharing, false)
    }

    // MARK: Asking before a new computer joins

    /// Booth asks first, as from the start; Laptop has typed the right code and waits.
    private func asking(_ host: WorkspaceWindowController) async throws -> (address: String, code: String) {
        host.askStrip.scheduleSettled = { _, work in work() }
        let shared = try await booth.share(host)
        let pane = host.settingsWindow.collaborationPane
        XCTAssertEqual(pane.askCheck.state, .off)
        pane.askCheck.performClick(nil)
        await pane.pending?.value
        await assertEventually("asked first") { host.store.collaboration?.askFirst == true }
        try await ask(host, shared.address, shared.code)
        return shared
    }

    /// Types into Connect to Show and presses Connect, until Booth is asked and Laptop says that it waits.
    private func ask(_ host: WorkspaceWindowController, _ address: String, _ code: String) async throws {
        let connect = laptop.app.connectWindow
        connect.addressField.stringValue = address
        connect.codeField.stringValue = code
        connect.connectClicked()
        await assertEventually("the question") { host.askStrip.asker?.name == "Laptop" }
        await assertEventually("it says that it waits") {
            connect.messageLabel.stringValue == String(format: loc("connect.waiting"), "Booth")
        }
    }

    func testAsk1ANewComputerIsLetInWithTheRightsTheOperatorChose() async throws {
        let host = try await booth.open("Demo")
        _ = try await asking(host)
        XCTAssertFalse(host.askStrip.isHidden)
        XCTAssertNil(host.window?.attachedSheet, "no dialog")
        XCTAssertEqual(host.store.collaboration?.guests, [])
        XCTAssertEqual(
            host.askStrip.askLabel.toolTip?.hasPrefix(
                String(format: loc("collab.ask.who"), "Laptop", "127.0.0.1")), true)
        XCTAssertTrue(laptop.app.allWindows.isEmpty)
        host.askStrip.answerButtons[2].performClick(nil)
        let remote = try await laptop.remoteWindow()
        await assertEventually("Edit") {
            remote.store.remote?.rights == CollabRights(view: true, edit: true, control: false)
        }
        await assertEventually("the question goes") { host.askStrip.isHidden }
        // Back later nobody is asked.
        let left = await laptop.app.closeWorkspace(remote.store)
        XCTAssertTrue(left)
        await assertEventually("it left") { host.store.collaboration?.guests.first?.address == nil }
        let connect = laptop.app.connectWindow
        await connect.readHosts()
        connect.hostsTable.selectRowIndexes([0], byExtendingSelection: false)
        connect.hostActivated()
        await connect.joining?.value
        _ = try await laptop.remoteWindow()
        XCTAssertNil(host.askStrip.asker)
    }

    func testAsk2TheShowRunsOnWhateverIsAsked() async throws {
        let host = try await booth.open("Demo")
        _ = try await asking(host)
        await host.requestShowMode(true)
        await assertEventually("Show Mode") { host.store.document?.showMode == true }
        XCTAssertTrue(host.askStrip.answerButtons.allSatisfy { !$0.acceptsFirstResponder && $0.keyEquivalent.isEmpty })
        try booth.press("\r", 36)
        let standing = try XCTUnwrap(host.store.playheads[list])
        try booth.pressSpace()
        await assertEventually("GO") { host.store.cueStates[standing]?.state == .running }
        try booth.pressEscape()
        await assertEventually("Esc") {
            host.store.cueStates[standing].map { $0.state == .stopping || $0.state == .idle } ?? true
        }
        XCTAssertEqual(host.askStrip.asker?.name, "Laptop", "nothing answered it")
        XCTAssertEqual(host.store.collaboration?.guests, [])
        host.askStrip.answerButtons[3].performClick(nil)
        let remote = try await laptop.remoteWindow()
        await assertEventually("view only in Show Mode") { remote.store.controlRefusal == .showModeViewOnly }
    }

    func testAsk3WhoeverIsNotLetInLeavesNothingBehind() async throws {
        let host = try await booth.open("Demo")
        let (address, code) = try await asking(host)
        let connect = laptop.app.connectWindow
        host.askStrip.answerButtons[0].performClick(nil)
        await connect.joining?.value
        XCTAssertEqual(connect.messageLabel.stringValue, loc("collab.refused.not_let_in"))
        await assertEventually("a new code") {
            host.askStrip.isHidden && host.store.collaboration?.code.map { $0.code != code } == true
        }
        XCTAssertEqual(host.store.collaboration?.guests, [])
        let next = try XCTUnwrap(host.store.collaboration?.code?.code)
        try await ask(host, address, next)
        XCTAssertEqual(connect.connectButton.title, loc("connect.cancel"))
        connect.connectButton.performClick(nil)
        await connect.joining?.value
        XCTAssertEqual(connect.messageLabel.stringValue, "")
        XCTAssertEqual(connect.connectButton.title, loc("connect.connect"))
        await assertEventually("the question goes") { host.askStrip.isHidden }
        await connect.readHosts()
        XCTAssertEqual(connect.hosts, [])
        XCTAssertEqual(host.store.collaboration?.guests, [])
        connect.window?.close()
    }

    /// Several computers wait, one with a very long name, in the least window; an answer to one is none to the next.
    func testAsk4ManyAskInANarrowWindowAndEachIsAnsweredForItself() async throws {
        let host = try await booth.open("Demo")
        var settled: [@MainActor () -> Void] = []
        host.askStrip.scheduleSettled = { _, work in settled.append(work) }
        host.window?.setContentSize(NSSize(width: 800, height: 600))
        let long = "The rehearsal room's computer \(String(repeating: "very ", count: 20))old"
        func tell(_ names: [String]) throws {
            let asking = names.map { name in
                let key = String(repeating: name == long ? "a" : name == "Laptop" ? "b" : "c", count: 64)
                return #"{"key": "\#(key)", "name": "\#(name)", "address": "192.0.2.20"}"#
            }.joined(separator: ", ")
            try receive(
                host.store,
                """
                {"type": "collaboration", "state": {"sharing": true, "guests": [], "ask_first": true,
                "asking": [\(asking)]}}
                """
            )
            host.window?.layoutIfNeeded()
        }
        try tell([long, "Laptop", "Desk"])
        let strip = host.askStrip
        XCTAssertTrue(strip.askLabel.stringValue.hasPrefix("The rehearsal"), strip.askLabel.stringValue)
        XCTAssertTrue(
            strip.askLabel.stringValue.hasSuffix(
                String(format: loc("collab.ask.who.short"), "old") + String(format: loc("collab.ask.more"), 2)),
            strip.askLabel.stringValue)
        XCTAssertLessThan(strip.askLabel.frame.maxX, strip.answerButtons[0].frame.minX)
        XCTAssertLessThanOrEqual(strip.answerButtons[3].frame.maxX, strip.bounds.maxX)
        XCTAssertFalse(strip.answerButtons[3].isEnabled, "a click under way answers nothing")
        settled[0]()
        XCTAssertTrue(strip.answerButtons[3].isEnabled)
        try tell(["Laptop", "Desk"])
        XCTAssertFalse(strip.answerButtons[3].isEnabled)
        settled[0]()
        XCTAssertFalse(strip.answerButtons[3].isEnabled, "the first one's time is not the second's")
        settled[1]()
        XCTAssertTrue(strip.answerButtons[3].isEnabled)
        try tell([])
        XCTAssertTrue(strip.isHidden)
    }

    func testAsk5TheQuestionIsOnThePageWithTheCodeToo() async throws {
        let host = try await booth.open("Demo")
        let pane = host.settingsWindow.collaborationPane
        pane.askStrip.scheduleSettled = { _, work in work() }
        _ = try await asking(host)
        XCTAssertEqual(pane.askStrip.asker?.name, "Laptop")
        pane.askStrip.answerButtons[1].performClick(nil)
        await pane.pending?.value
        let remote = try await laptop.remoteWindow()
        XCTAssertEqual(remote.store.remote?.rights, CollabRights(view: true, edit: false, control: false))
        await assertEventually("the question goes") { pane.askStrip.isHidden }
    }

    // MARK: Finding shows on the network

    /// A window whose search is in the test's hands: what is found now, and what was asked for with it.
    @MainActor private final class Search {
        var found = FoundShows()
        var asked: [(address: String, code: String?, found: String?)] = []
        private(set) var connect: ConnectWindowController!

        init() {
            connect = ConnectWindowController(
                join: { [weak self] address, code, _, found in
                    self?.asked.append((address, code, found))
                    return .failure(.engine(code: .codeNeeded, message: ""))
                },
                findShows: { [weak self] _ in .success(self?.found ?? FoundShows()) },
                listHosts: { .success([]) }, forgetHost: { _ in .success(()) })
        }

        func find(_ shows: [FoundShow], _ state: ShowFindState = .looking) async {
            found = FoundShows(shows: shows, state: state)
            await connect.lookOnce()
        }
    }

    private func shared(_ tag: String, _ name: String, at address: String, known: Bool = false, old: Bool = false)
        -> FoundShow
    {
        FoundShow(tag: tag, name: name, computer: "Booth", address: address, known: known, otherVersion: old)
    }

    func testASharedShowIsListedWithNothingTypedAndOpensWithItsCodeAndLaterWithNone() async throws {
        booth.end()
        laptop.end()
        // A UDP port nobody has now: both engines share it.
        let port = try UDPListener().port
        booth = try await Computer("Booth", finder: port)
        laptop = try await Computer("Laptop", finder: port)
        let host = try await booth.open("Demo")
        let connect = laptop.app.connectWindow
        // Before the show is shared: nothing yet.
        await connect.lookOnce()
        XCTAssertEqual(connect.found.shows, [])
        let (address, code) = try await booth.share(host)
        let typed = host.settingsWindow.collaborationPane.addressLabel
        await assertEventually("the page says what to type") { typed.stringValue == address }
        func listed(known: Bool) async -> Bool {
            await eventually {
                await connect.lookOnce()
                return connect.found.shows.count == 1 && connect.found.shows[0].known == known
            }
        }
        let found = await listed(known: false)
        XCTAssertTrue(found, booth.engine.logText)
        XCTAssertEqual(connect.found.shows.map(\.computer), ["Booth"])
        XCTAssertEqual(connect.found.shows.map(\.address), [address])
        connect.foundTable.selectRowIndexes([0], byExtendingSelection: false)
        XCTAssertEqual(connect.addressField.stringValue, address)
        connect.codeField.stringValue = code
        connect.connectButton.performClick(nil)
        await connect.joining?.value
        let remote = try await laptop.remoteWindow()
        XCTAssertEqual(name(intro, remote), "Intro")

        let left = await laptop.app.closeWorkspace(remote.store)
        XCTAssertTrue(left)
        let again = await listed(known: true)
        XCTAssertTrue(again)
        connect.foundTable.selectRowIndexes([0], byExtendingSelection: false)
        connect.foundActivated()
        await connect.joining?.value
        _ = try await laptop.remoteWindow()
    }

    func testRefreshLooksForShowsAtOnce() async throws {
        booth.end()
        laptop.end()
        let port = try UDPListener().port
        booth = try await Computer("Booth", finder: port)
        laptop = try await Computer("Laptop", finder: port)
        // Not up, the window asks nothing by itself.
        let connect = laptop.app.connectWindow
        _ = try await booth.share(try await booth.open("Demo"))
        XCTAssertEqual(connect.found.shows, [])
        await assertEventually("the show is listed") {
            connect.refreshButton.performClick(nil)
            return connect.found.shows.map(\.name) == ["Demo"]
        }
        let asked = laptop.wire.sent.contains {
            if case .request(_, .findShows(again: true)) = $0 { return true } else { return false }
        }
        XCTAssertTrue(asked, "the network is asked, not only what was found")
    }

    func testTheChosenShowStaysChosenAsTheListFollowsTheNetwork() async throws {
        let search = Search()
        let connect = search.connect!
        defer { connect.window?.close() }
        await search.find([shared("1", "Hamlet", at: "192.168.1.20"), shared("2", "Hamlet (2)", at: "192.168.1.20")])
        connect.foundTable.selectRowIndexes([1], byExtendingSelection: false)
        let second = shared("2", "Hamlet (2)", at: "192.168.1.20")
        XCTAssertEqual(connect.picked, second.entry)
        // Others come before it and go: its row is another, the show chosen is not.
        let copy = shared("2", "Hamlet (2)", at: "192.168.1.66")
        await search.find([shared("3", "Faust", at: "192.168.1.31"), copy, second])
        XCTAssertEqual(connect.foundTable.selectedRow, 2)
        XCTAssertEqual(connect.addressField.stringValue, "192.168.1.20")
        connect.connectClicked()
        await connect.joining?.value
        XCTAssertEqual(search.asked.map { $0.found }, ["2"])
        // Gone there, a copy elsewhere does not take its place; the address stays as if typed.
        await search.find([copy])
        XCTAssertNil(connect.picked)
        XCTAssertEqual(connect.foundTable.selectedRow, -1)
        XCTAssertEqual(connect.addressField.stringValue, "192.168.1.20")
        connect.foundTable.selectRowIndexes([0], byExtendingSelection: false)
        XCTAssertEqual(connect.picked, copy.entry)
        // Typing an address of ones own still works, and is about no show in the list.
        connect.addressField.stringValue = "192.168.1.77"
        connect.controlTextDidChange(
            Notification(name: NSControl.textDidChangeNotification, object: connect.addressField))
        XCTAssertNil(connect.picked)
        XCTAssertEqual(connect.foundTable.selectedRow, -1)
        connect.connectClicked()
        await connect.joining?.value
        XCTAssertEqual(search.asked.last?.address, "192.168.1.77")
        XCTAssertNil(search.asked.last?.found)
    }

    func testAFoundShowSaysWhenNoCodeIsNeededAndWhenItsVersionDiffers() {
        XCTAssertNil(ConnectWindowController.note(of: shared("1", "Hamlet", at: "192.168.1.20")))
        XCTAssertEqual(
            ConnectWindowController.note(of: shared("1", "Hamlet", at: "192.168.1.20", known: true)),
            loc("connect.found.known"))
        XCTAssertEqual(
            ConnectWindowController.note(of: shared("1", "Hamlet", at: "192.168.1.20", known: true, old: true)),
            loc("connect.found.otherVersion"))
    }

    func testWithNoNetworkAndWithNothingFoundALineSaysSoAndNothingMoves() async throws {
        let search = Search()
        let connect = search.connect!
        defer { connect.window?.close() }
        func addressFrame() -> NSRect {
            connect.window?.layoutIfNeeded()
            return connect.addressField.convert(connect.addressField.bounds, to: nil)
        }
        await search.find([shared("1", "Hamlet", at: "192.168.1.20")])
        XCTAssertTrue(connect.foundLabel.isHidden)
        let before = addressFrame()
        for (state, words) in [
            (.noNetwork, "connect.found.noNetwork"), (.nothingFound, "connect.found.nothing"),
            (.unavailable, "connect.found.unavailable"),
        ] as [(ShowFindState, String)] {
            await search.find([], state)
            XCTAssertFalse(connect.foundLabel.isHidden)
            XCTAssertEqual(connect.foundLabel.stringValue, loc(words))
            XCTAssertEqual(addressFrame(), before)
            XCTAssertLessThanOrEqual(connect.foundLabel.frame.height, ConnectWindowController.foundHeight)
            try assertWhole(connect.foundLabel, over: connect.foundTable)
        }
        // The other list's line, with no computer joined before.
        XCTAssertFalse(connect.emptyLabel.isHidden)
        try assertWhole(connect.emptyLabel, over: connect.hostsTable)
    }

    /// `label` stands in the middle of `table`'s list, as wide as its words need, inside it.
    private func assertWhole(_ label: NSTextField, over table: NSTableView, line: UInt = #line) throws {
        let list = try XCTUnwrap(table.enclosingScrollView, line: line)
        let (words, box) = (label.convert(label.bounds, to: nil), list.convert(list.bounds, to: nil))
        XCTAssertTrue(box.contains(words), "\(words) in \(box)", line: line)
        XCTAssertEqual(words.midX, box.midX, accuracy: 1, line: line)
        XCTAssertEqual(words.midY, box.midY, accuracy: 1, line: line)
        let needed = label.sizeThatFits(NSSize(width: words.width, height: .greatestFiniteMagnitude))
        XCTAssertGreaterThan(words.width, 60, line: line)
        XCTAssertGreaterThanOrEqual(words.height, needed.height - 1, line: line)
    }

    func testTheAppSaysWhatItLooksForOnTheNetwork() {
        let services = Bundle.main.object(forInfoDictionaryKey: "NSBonjourServices") as? [String]
        XCTAssertEqual(services, ["_openlab-show._tcp"])
        XCTAssertNotNil(Bundle.main.object(forInfoDictionaryKey: "NSLocalNetworkUsageDescription"))
    }

    func testAComputerWithAnotherVersionIsRefusedNamingBoth() async throws {
        let connect = ConnectWindowController(
            join: { _, _, _, _ in .failure(.otherVersion("9.8.7")) }, findShows: { _ in .success(FoundShows()) },
            listHosts: { .success([]) }, forgetHost: { _ in .success(()) })
        connect.addressField.stringValue = "192.168.1.20"
        connect.connectClicked()
        await connect.joining?.value
        XCTAssertTrue(connect.messageLabel.stringValue.contains("9.8.7"))
        XCTAssertTrue(connect.messageLabel.stringValue.contains(AboutWindowController.version))
        connect.window?.close()
    }

    func testTheMenuOfSeveralShowsAppearsWithoutMovingOrNarrowingTheFields() async throws {
        let long = "The rehearsal of the second act with the whole company and the band, on the big stage"
        let several = SharedShow(workspaceId: "00000000-0000-0000-0000-0000000000a1", name: long)
        let connect = ConnectWindowController(
            join: { _, _, _, _ in .success(.choose([several])) }, findShows: { _ in .success(FoundShows()) },
            listHosts: { .success([]) }, forgetHost: { _ in .success(()) })
        defer { connect.window?.close() }
        func frames() -> [NSRect] {
            connect.window?.layoutIfNeeded()
            return [connect.addressField, connect.codeField].map { $0.convert($0.bounds, to: nil) }
        }
        connect.addressField.stringValue = "192.168.1.20"
        let before = frames()
        XCTAssertTrue(connect.showsPopup.isHidden)
        connect.connectClicked()
        await connect.joining?.value
        XCTAssertFalse(connect.showsPopup.isHidden)
        XCTAssertEqual(frames(), before)
        XCTAssertGreaterThan(before[0].width, 300)
        let popup = connect.showsPopup.convert(connect.showsPopup.bounds, to: nil)
        XCTAssertEqual(popup.width, before[0].width, accuracy: 12)
        XCTAssertLessThan(popup.maxY, before[1].minY + 2, "under the code")
    }

    func testAComputerThatDoesNotAnswerIsNamedWithWhatToCheck() async throws {
        let connect = ConnectWindowController(
            join: { _, _, _, _ in .failure(.engine(code: .hostUnreachable, message: "")) },
            findShows: { _ in .success(FoundShows()) }, listHosts: { .success([]) }, forgetHost: { _ in .success(()) })
        connect.addressField.stringValue = "192.168.1.77"
        connect.connectClicked()
        await connect.joining?.value
        XCTAssertEqual(connect.messageLabel.stringValue, String(format: loc("connect.noAnswer"), "192.168.1.77"))
        connect.window?.close()
    }

    func testAPortInUseIsNamedAndTheAddressKeepsItsPlaceWithNoCodeLeftBelowIt() async throws {
        let host = try await booth.open("Demo")
        let settings = host.settingsWindow
        settings.show(page: .collaboration)
        let pane = settings.collaborationPane
        func place() -> NSPoint {
            settings.window?.layoutIfNeeded()
            return pane.addressLabel.convert(NSPoint.zero, to: pane.view)
        }
        let name = "The rehearsal room's old computer beside the piano"
        let key = String(repeating: "a", count: 64)
        let shared = """
            "sharing": true, "addresses": ["192.168.1.20:53100"], "guests": [{"key": "\(key)",
            "name": "\(name)", "rights": {"view": true, "edit": false, "control": false}}]
            """
        try receive(
            host.store,
            #"{"type": "collaboration", "state": {"code": {"code": "40718926", "expires_in": 500}, \#(shared)}}"#)
        let before = place()
        XCTAssertLessThan(before.x, 200, "beside its title at the page's left edge")
        XCTAssertFalse(pane.howTo.row(at: 1).isHidden)
        settings.window?.setContentSize(NSSize(width: 1200, height: 760))
        _ = place()
        XCTAssertGreaterThanOrEqual(pane.nameLabels[0].bounds.width, pane.nameLabels[0].intrinsicContentSize.width)

        let error = "other computers cannot join: port 53100 cannot be used: it is already in use"
        try receive(host.store, #"{"type": "collaboration", "state": {"error": "\#(error)", \#(shared)}}"#)
        XCTAssertEqual(place().x, before.x)
        XCTAssertEqual(pane.problemLabel.stringValue, String(format: loc("settings.collab.portBusy"), "53100"))
        XCTAssertTrue(pane.howTo.row(at: 1).isHidden)
        XCTAssertEqual(pane.codeLabel.stringValue, "")
    }

    func testAShowJoinedWhileOneHereIsInShowModeTakesNoKeys() async throws {
        let host = try await booth.open("Demo")
        let (address, code) = try await booth.share(host)
        let own = try await laptop.open("Second")
        own.setShowMode(true)
        XCTAssertNil(laptop.app.showConnect(), "it is not opened over the show")
        guard case .success(.joined) = await laptop.app.session.joinShow(address: address, code: code) else {
            return XCTFail("join")
        }
        await assertEventually { self.laptop.app.allWindows.contains { $0.store.remote != nil } }
        let remote = try XCTUnwrap(laptop.app.allWindows.first { $0.store.isRemote })
        XCTAssertFalse(remote.window?.isKeyWindow == true)
        XCTAssertNil(own.window?.attachedSheet)
    }

    func testTheShippingEngineIsStartedToShareAndJoinUnderThisMacsName() {
        let arguments = SystemEngineProcesses.shippingArguments("dev.openlab.openLab")
        XCTAssertEqual(arguments.prefix(3), ["--relaunch-app", "dev.openlab.openLab", "--collaboration"])
        XCTAssertEqual(arguments.count, 4)
        XCTAssertFalse(arguments[3].isEmpty)
    }

    // MARK: Rights

    func testACuePlayingOnTheHostPlaysInTheRemoteWindowAndEachSelectsAlone() async throws {
        let (host, remote) = try await joined()
        try booth.pressSpace()
        await assertEventually { host.store.cueStates[self.intro]?.state == .running }
        try await booth.engine.advance(seconds: 0.2)
        await assertEventually { remote.store.cueStates[self.intro]?.state == .running }
        await assertEventually { remote.store.progress[self.intro] != nil }
        XCTAssertEqual(remote.store.playheads[list], host.store.playheads[list])
        let selected = host.cueList.selectedIDs()
        remote.cueList.selectAsUser([act])
        await remote.store.client.sendAndWait()
        XCTAssertEqual(host.cueList.selectedIDs(), selected)
        XCTAssertEqual(remote.cueList.selectedIDs(), [act])
        XCTAssertEqual(laptop.transports, [], "a selection moves no playhead there")
    }

    /// One cue plays, one loops and one is paused in a long, scrolled list when Laptop joins → both windows have
    /// the same rows, states, times, meters and waveforms, and go on alike; each scrolls and selects alone.
    func testAShowJoinedWhileItPlaysHasTheSameRowsStatesTimesMetersAndWaveforms() async throws {
        let host = try await booth.open("Demo")
        let show = URL(fileURLWithPath: try XCTUnwrap(host.store.document?.path)).deletingLastPathComponent()
        var cues: [ModelID] = []
        for (name, seconds) in [("Bed", 60.0), ("Loop", 2), ("Held", 60)] {
            let file = show.appendingPathComponent("media/\(name).wav")
            try writeWAV(file, seconds: seconds)
            let made = await host.editor.add(.audio, after: cues.last.map { [$0] })
            let id = try XCTUnwrap(made)
            _ = await host.store.send(command: .setProperty(id, .media(file.path)))
            cues.append(id)
        }
        let (bed, looped, held) = (cues[0], cues[1], cues[2])
        _ = await host.store.send(
            command: .setProperty(looped, .kindFields(["last_slice_play_count": SlicePlay.endless.json])))
        for _ in 0..<30 { await host.editor.add(.wait, after: [held]) }
        await assertEventually("the lengths") {
            try? await self.booth.engine.advance(seconds: 0)
            return cues.allSatisfy { host.store.mediaDurations[$0]?.file != nil }
        }
        for cue in cues {
            host.cueList.selectAsUser([cue])
            _ = await host.store.transport(.start(cue: cue))
            try await booth.engine.advance(seconds: 0.5)
        }
        _ = await host.store.transport(.pause(cue: held))
        try await booth.engine.advance(seconds: 3)
        let states: [WireCueState] = [.running, .running, .paused]
        func all(_ wc: WorkspaceWindowController) -> [WireCueState?] { cues.map { wc.store.cueStates[$0]?.state } }
        await assertEventually("as set up") { all(host) == states }
        func small(_ wc: WorkspaceWindowController) {
            wc.window?.setFrame(NSRect(x: 0, y: 0, width: 1100, height: 760), display: false)
            wc.window?.layoutIfNeeded()
        }
        func clip(_ wc: WorkspaceWindowController) throws -> NSClipView {
            try XCTUnwrap(wc.cueList.outlineView.enclosingScrollView?.contentView)
        }
        func scroll(_ wc: WorkspaceWindowController, toRow row: Int) throws -> CGFloat {
            wc.cueList.outlineView.scrollRowToVisible(row)
            return try clip(wc).bounds.origin.y
        }
        small(host)
        let top = try clip(host).bounds.origin.y
        let hostPlace = try scroll(host, toRow: host.cueList.outlineView.numberOfRows - 1)
        XCTAssertGreaterThan(hostPlace, top, "the list is longer than its window")

        let (address, code) = try await booth.share(host)
        await laptop.connect(address, code)
        let remote = try await laptop.remoteWindow()
        small(remote)
        await assertEventually("the same states") { all(remote) == states }

        func words(_ wc: WorkspaceWindowController, _ row: Int) -> [String] {
            let ov = wc.cueList.outlineView
            return ["number", "name", "preWait", "duration", "postWait"].map { column in
                let at = ov.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
                let cell = ov.view(atColumn: at, row: row, makeIfNecessary: true) as? CueCell
                return cell?.label.stringValue ?? "none"
            }
        }
        func row(_ wc: WorkspaceWindowController, _ cue: ModelID) -> [String] {
            words(wc, wc.cueList.outlineView.row(forItem: wc.cueList.node(cue)))
        }
        let rows = host.cueList.outlineView.numberOfRows
        XCTAssertEqual(remote.cueList.outlineView.numberOfRows, rows)
        var before: [[String]] = []
        for _ in 0..<2 {
            try await booth.engine.advance(seconds: 0.7)
            // Each has the same words in every row, the times that count among them.
            // The news of the time reaches each by itself: both count on before they are compared.
            if !before.isEmpty {
                await assertEventually("the playing and the looping cue count on in both") {
                    [host, remote].allSatisfy { row($0, bed) != before[0] && row($0, looped) != before[1] }
                }
            }
            await assertEventually("the same rows") { (0..<rows).allSatisfy { words(host, $0) == words(remote, $0) } }
            let now = cues.map { row(remote, $0) }
            if !before.isEmpty { XCTAssertEqual(now[2], before[2], "a paused time stands still") }
            before = now
        }

        // The waveform and the meter of the cue that plays, in both.
        for wc in [host, remote] {
            wc.setVisible(.inspector, true)
            wc.cueList.selectAsUser([bed])
            await assertEventually("the inspector shows the cue") { wc.inspector.cue?.id == bed }
            wc.inspector.tabView.selectTabViewItem(withIdentifier: "timeLoops")
            wc.window?.layoutIfNeeded()
        }
        await assertEventually("its waves in both") {
            [host, remote].allSatisfy { $0.inspector.timeLoops.waveform.peaks != nil }
        }
        XCTAssertEqual(remote.inspector.timeLoops.waveform.peaks, host.inspector.timeLoops.waveform.peaks)
        for wc in [host, remote] { wc.inspector.tabView.selectTabViewItem(withIdentifier: "levels") }
        var loudest: [Float] = [0, 0]
        await assertEventually("the meter moves in both") {
            try? await self.booth.engine.advance(seconds: 0.1)
            for (i, wc) in [host, remote].enumerated() {
                wc.store.meters.tick(0)
                loudest[i] = max(loudest[i], wc.store.meters.level(.cue(bed), channel: 0))
            }
            return loudest.allSatisfy { $0 > 0.05 }
        }
        XCTAssertEqual(loudest[0], loudest[1], accuracy: 0.02)

        // Laptop's list is scrolled and a cue chosen there: Booth's stays as it is, and the other way round.
        _ = try scroll(host, toRow: rows - 1)
        let (bottom, chosen) = (try clip(host).bounds.origin.y, host.cueList.selectedIDs())
        let up = try scroll(remote, toRow: 0)
        remote.cueList.selectAsUser([intro])
        let there = try clip(remote).bounds.origin.y
        await remote.store.client.sendAndWait()
        XCTAssertLessThanOrEqual(up, top)
        XCTAssertEqual(try clip(host).bounds.origin.y, bottom)
        XCTAssertEqual(host.cueList.selectedIDs(), chosen)
        _ = try scroll(host, toRow: 0)
        host.cueList.selectAsUser([looped])
        await host.store.client.sendAndWait()
        XCTAssertEqual(try clip(remote).bounds.origin.y, there)
        XCTAssertEqual(remote.cueList.selectedIDs(), [intro])
        XCTAssertEqual(all(remote), states, "it plays on")
        XCTAssertTrue(remote.inspector.timeLoops.readsLocked)
        host.setShowMode(true)
        await assertEventually("no waves are read in Show Mode") {
            remote.inspector.timeLoops.isLocked && !remote.inspector.timeLoops.readsLocked
        }
    }

    func testRenamingSpaceAndEscapeWithViewOnlyAreRefusedWithTheReasonAndAFlagAndNotesAreTaken() async throws {
        let (host, remote) = try await joined()
        remote.cueList.selectAsUser([intro])
        remote.window?.makeFirstResponder(remote.cueList.outlineView)

        XCTAssertFalse(remote.cueList.beginCellEdit(intro, column: "name"))
        XCTAssertEqual(refusal(remote), loc("collab.refused.needs_edit"))
        XCTAssertFalse(remote.masthead.goButton.isEnabled)
        remote.remoteStrip.showRefusal("")
        try laptop.pressSpace()
        await assertEventually { self.refusal(remote) == loc("collab.refused.needs_control") }
        remote.remoteStrip.showRefusal("")
        try laptop.pressEscape()
        await assertEventually { self.refusal(remote) == loc("collab.refused.needs_control") }
        XCTAssertEqual(laptop.transports, [])

        XCTAssertTrue(remote.inspector.flaggedCheck.isEnabled)
        XCTAssertFalse(remote.inspector.nameField.isEnabled)
        remote.inspector.flaggedCheck.performClick(nil)
        await assertEventually { host.store.model?.cue(self.intro)?.raw["flagged"] == .bool(true) }
        XCTAssertTrue(remote.inspector.beginNotes(of: [intro]))
        remote.inspector.notesView.insertText("Slower", replacementRange: NSRange(location: 0, length: 0))
        remote.window?.makeFirstResponder(remote.cueList.outlineView)
        await assertEventually { host.store.model?.cue(self.intro)?.raw["notes"]?.stringValue == "Slower" }
        XCTAssertEqual(name(intro, host), "Intro")
    }

    func testWithEditAChangeShowsInBothWindowsAndSpaceIsStillRefused() async throws {
        let (host, remote) = try await joined(edit: true)
        XCTAssertEqual(rights(remote), loc("collab.rights.edit"))
        XCTAssertTrue(remote.inspector.nameField.isEnabled)
        let sent = await remote.editor.setCell("name", of: intro, text: "Overture")
        XCTAssertTrue(sent)
        await assertEventually { self.name(self.intro, host) == "Overture" }
        try laptop.pressSpace()
        await assertEventually { self.refusal(remote) == loc("collab.refused.needs_control") }
        XCTAssertNotEqual(host.store.cueStates[intro]?.state, .running)
    }

    /// A list of another computer's show: with View only it is not picked up, with Edit its new place is in both.
    func testARemoteShowsListsArePutInOrderOnlyWithEdit() async throws {
        let (host, remote) = try await joined()
        let second = ModelID(UUID().uuidString.lowercased())
        guard case .success = await host.store.send(command: .addCueList(id: second, name: "Second", index: 1)) else {
            return XCTFail("add list")
        }
        let side = remote.sidebar
        remote.setVisible(.sidebar, true)
        remote.window?.layoutIfNeeded()
        await assertEventually { side.listTable.numberOfRows == 2 }
        XCTAssertNil(side.tableView(side.listTable, pasteboardWriterForRow: 1))
        try await give(host, edit: true, control: false, seenBy: remote)
        await assertEventually { !side.listEditLocked }
        let item = side.tableView(side.listTable, pasteboardWriterForRow: 1) as? NSPasteboardItem
        let drag = ToolbarDrag(
            try XCTUnwrap(item), from: side.listTable, at: side.listTable.convert(NSPoint(x: 40, y: 2), to: nil))
        XCTAssertTrue(side.tableView(side.listTable, acceptDrop: drag, row: 0, dropOperation: .above))
        await assertEventually { host.store.model?.cueLists.first?.id == second }
        await assertEventually { side.lists.first?.id == second }
    }

    /// C5: a cue of another computer's show dragged with Option held: with View only it is not picked up, with Edit its
    /// copy is in both.
    func testARemoteShowsCueIsCopiedByADragOnlyWithEdit() async throws {
        let (host, remote) = try await joined()
        let cueList = remote.cueList
        let node = try XCTUnwrap(cueList.node(intro))
        XCTAssertNil(cueList.outlineView(cueList.outlineView, pasteboardWriterForItem: node))
        XCTAssertNil(cueList.cueDrop([node], item: nil, index: 0, inTargetColumn: false, copying: true))
        try await give(host, edit: true, control: false, seenBy: remote)
        await assertEventually { !cueList.isEditLocked }
        let item = cueList.outlineView(cueList.outlineView, pasteboardWriterForItem: node) as? NSPasteboardItem
        cueList.dragged = [node]
        let drag = ToolbarDrag(try XCTUnwrap(item), from: cueList.outlineView)
        let before = host.cueList.roots.count
        XCTAssertTrue(cueList.outlineView(cueList.outlineView, acceptDrop: drag, item: nil, childIndex: before))
        await assertEventually("the copy in both") {
            host.cueList.roots.count == before + 1 && cueList.roots.count == before + 1
        }
        XCTAssertEqual(host.cueList.roots.last?.cue.name, name(intro, host))
    }

    func testWithControlSpaceStartsTheCueOnTheHostAndEscapeStopsIt() async throws {
        let (host, remote) = try await joined(control: true)
        XCTAssertTrue(remote.masthead.goButton.isEnabled)
        try laptop.pressSpace()
        await assertEventually("GO on the host") { host.store.cueStates[self.intro]?.state == .running }
        await assertEventually("the playhead moves on in both") {
            remote.store.playheads[self.list] == host.store.playheads[self.list]
                && host.store.playheads[self.list] != self.intro
        }
        try laptop.pressEscape()
        await assertEventually("the panic is sent") { self.laptop.transports.contains(.panic) }
        await assertEventually {
            try? await self.booth.engine.advance(seconds: 0.5)
            return host.store.cueStates[self.intro]?.state.isActive != true
        }
    }

    /// Space and Esc in the remote window at once: the GO is called off, and Esc stops both computers' shows.
    /// Space there, then Esc in a window of ours: the GO is not ours to call off, and the next one there does not
    /// wait for our engine's answer to the panic.
    func testEscCallsOffAGoOfTheShowItsWindowIsInAndHoldsUpNoOther() async throws {
        let (host, remote) = try await joined(control: true)
        let own = try await laptop.open("Second")
        func panics() -> [ModelID?] {
            laptop.wire.sentOn.filter { if case .panic = $0.message { return true } else { return false } }.map(\.doc)
        }
        laptop.wire.forgetSent()
        laptop.key = remote.window
        try laptop.pressSpace()
        try laptop.pressEscape()
        await assertEventually("both are stopped") { self.laptop.transports == [.panic] && panics() == [nil] }
        await settle()
        XCTAssertEqual(laptop.transports, [.panic], "no GO")
        XCTAssertNotEqual(host.store.cueStates[intro]?.state, .running)

        laptop.wire.forgetSent()
        laptop.wire.holdResults = true
        try laptop.pressSpace()
        laptop.key = own.window
        try laptop.pressEscape()
        laptop.key = remote.window
        try laptop.pressSpace()
        await assertEventually("both GOs go") { self.goes(self.laptop).count == 2 }
        XCTAssertEqual(laptop.transports.count, 2)
        XCTAssertEqual(panics(), [nil], "ours alone")
        await assertEventually { host.store.cueStates[self.intro]?.state == .running }
        laptop.wire.holdResults = false
        laptop.wire.releaseResults()
    }

    /// A cue playing, View > Select Cue in the remote window and then in a list window of it, Esc with the sheet
    /// up: the show stops as it does without one.
    func testEscWithASheetUpInARemoteWindowStopsItsShow() async throws {
        let (host, remote) = try await joined(control: true)
        let opened = try XCTUnwrap(remote.openListWindow(list))
        for window in [remote.window, opened.window] {
            guard case .success = await host.store.transport(.start(cue: intro)) else { return XCTFail("start") }
            await assertEventually("a cue plays") { host.store.anyActive() }
            laptop.key = window
            remote.promptCue(movePlayhead: false)
            let sheet = try XCTUnwrap(window?.attachedSheet)
            laptop.key = sheet
            laptop.wire.forgetSent()
            try laptop.pressEscape()
            await assertEventually("the panic goes there") { self.laptop.transports == [.panic] }
            await assertEventually("it stops") {
                try? await self.booth.engine.advance(seconds: 0.5)
                return !host.store.anyActive()
            }
            window?.endSheet(sheet)
        }
    }

    /// A Fade's action reverted there with an answer that cannot be read: the strip says it went wrong.
    func testAFailedRevertInARemoteWindowIsSaidOnItsStrip() async throws {
        let (_, remote) = try await joined(control: true)
        remote.cueList.selectAsUser(["00000000-0000-0000-0000-00000000000b"])
        laptop.wire.garbleResults = true
        remote.revertFade()
        await assertEventually { !self.refusal(remote).isEmpty }
        laptop.wire.garbleResults = false
    }

    func testGivingTheMissingRightTakesTheRefusalAwayAtOnceAndAnEventStays() async throws {
        let (host, remote) = try await joined()
        try laptop.pressSpace()
        await assertEventually { self.refusal(remote) == loc("collab.refused.needs_control") }
        remote.remoteStrip.now = { ProcessInfo.processInfo.systemUptime + RemoteStrip.leastShown }  // it was read
        try await give(host, edit: false, control: true, seenBy: remote)
        XCTAssertTrue(remote.masthead.goButton.isEnabled)
        XCTAssertEqual(refusal(remote), "")
        // What happened to one press is as true as before.
        remote.store.tellRefusal(.engine(code: .tooLate, message: ""))
        try await give(host, edit: true, control: true, seenBy: remote)
        XCTAssertEqual(refusal(remote), loc("collab.refused.too_late"))
    }

    func testBothNamingOneCueLeavesTheLastNameInBothWindows() async throws {
        let (host, remote) = try await joined(edit: true)
        _ = await remote.editor.setCell("name", of: intro, text: "First")
        _ = await host.editor.setCell("name", of: intro, text: "Last")
        await assertEventually {
            self.name(self.intro, host) == "Last" && self.name(self.intro, remote) == "Last"
        }
    }

    func testUndoOnTheHostTakesBackItsOwnRenameAndTheMenuNamesIt() async throws {
        let (host, remote) = try await joined(edit: true)
        _ = await host.editor.setCell("name", of: intro, text: "Mine")
        _ = await remote.editor.setCell("name", of: act, text: "Theirs")
        await assertEventually { self.name(self.act, host) == "Theirs" }
        let step = host.store.document?.undoName
        XCTAssertNotNil(step)
        let delegate = AppDelegate()
        delegate.appController = booth.app
        let item = NSMenuItem(title: "", action: #selector(AppDelegate.undoEdit(_:)), keyEquivalent: "")
        XCTAssertTrue(delegate.validateMenuItem(item))
        XCTAssertEqual(item.title, MainMenu.undoTitle(redo: false, step: step))
        await host.editor.undo()
        await assertEventually { self.name(self.intro, host) == "Intro" }
        XCTAssertEqual(name(act, host), "Theirs")
    }

    func testDeletingWhileAnEditorIsJoinedAsksFirstAndCancelKeepsTheCue() async throws {
        let (host, _) = try await joined(edit: true)
        await assertEventually { host.store.sharesEditing }
        var asked: [String] = []
        var answer = NSApplication.ModalResponse.alertFirstButtonReturn
        host.presentAlert = { alert in
            asked.append(alert.informativeText)
            return answer
        }
        host.cueList.selectAsUser([intro])
        await host.editor.deleteSelection()
        XCTAssertEqual(asked, [loc("collab.delete.final")])
        XCTAssertNotNil(host.store.model?.cue(intro))
        answer = .alertSecondButtonReturn
        await host.editor.deleteSelection()
        await assertEventually { host.store.model?.cue(self.intro) == nil }
        XCTAssertEqual(asked.count, 2)
    }

    func testDeletingAListWhileAnEditorIsJoinedHasCancelFirstAndCancelKeepsTheList() async throws {
        let (host, _) = try await joined(edit: true)
        await assertEventually { host.store.sharesEditing }
        let spare: ModelID = "00000000-0000-0000-0000-0000000000f1"
        let added = await host.store.send(command: .addCueList(id: spare, name: "Spare", index: 1))
        guard case .success = added else { return XCTFail("no list: \(added)") }
        await assertEventually { host.sidebar.lists.contains { $0.id == spare } }
        var asked: [[String]] = []
        var answer = NSApplication.ModalResponse.alertFirstButtonReturn
        host.sidebar.presentAlert = { alert in
            asked.append([alert.informativeText] + alert.buttons.map(\.title))
            return answer
        }
        await host.sidebar.confirmAndDelete(list: spare)
        XCTAssertEqual(asked, [[loc("collab.delete.list"), loc("edit.cancel"), loc("sidebar.list.delete.ok")]])
        await host.store.client.sendAndWait()
        XCTAssertNotNil(host.store.model?.cueLists.first { $0.id == spare })
        answer = .alertSecondButtonReturn
        await host.sidebar.confirmAndDelete(list: spare)
        await assertEventually { host.store.model?.cueLists.contains { $0.id == spare } == false }
    }

    func testDeletingWithNoOtherEditorAsksNothing() async throws {
        let (host, _) = try await joined()
        host.presentAlert = { _ in
            XCTFail("asked")
            return .cancel
        }
        host.cueList.selectAsUser([intro])
        await host.editor.deleteSelection()
        await assertEventually { host.store.model?.cue(self.intro) == nil }
        await host.editor.undo()
        await assertEventually { host.store.model?.cue(self.intro) != nil }
    }

    func testShowModeOnTheHostMakesTheRemoteViewOnlyAtOnceWithANameHalfTyped() async throws {
        let (host, remote) = try await joined(edit: true, control: true)
        remote.window?.makeFirstResponder(remote.cueList.outlineView)
        XCTAssertTrue(remote.cueList.beginCellEdit(intro, column: "name"))
        remote.cueList.cellEditor.stringValue = "Half"
        await host.requestShowMode(true)
        await assertEventually { remote.isEditLocked }
        XCTAssertNil(remote.cueList.editingCell)
        await assertEventually { self.rights(remote) == loc("collab.rights.showMode") }
        try laptop.pressSpace()
        await assertEventually { self.refusal(remote) == loc("collab.refused.show_mode_view_only") }
        XCTAssertEqual(name(intro, host), "Intro")
        await host.store.client.sendAndWait()
        XCTAssertFalse(
            host.store.cueStates.values.contains { $0.state == .running }, "the host refused it: nothing runs there")
        await host.requestShowMode(false)
        await assertEventually { self.rights(remote) == loc("collab.rights.all") }
        XCTAssertFalse(remote.isEditLocked)
    }

    // MARK: Who has what selected, and a playhead that follows it

    /// The dots at the end of a cue's row; nil: the column is not there.
    private func dots(_ cue: ModelID, _ wc: WorkspaceWindowController) -> [Other]? {
        let table = wc.cueList.outlineView
        let column = table.column(withIdentifier: OthersCell.column)
        guard column >= 0, let node = wc.cueList.node(cue) else { return nil }
        let cell = table.view(atColumn: column, row: table.row(forItem: node), makeIfNecessary: true)
        return (cell as? OthersCell)?.others
    }

    /// The View menu's command, as the menu shows it, then chosen.
    private func chooseFollow(_ computer: Computer) throws -> (offered: Bool, ticked: Bool) {
        let delegate = AppDelegate()
        delegate.appController = computer.app
        let item = NSMenuItem(
            title: loc("menu.view.followSelection"), action: #selector(AppDelegate.toggleFollowSelection(_:)),
            keyEquivalent: "")
        let offered = delegate.validateMenuItem(item)
        let ticked = item.state == .on
        if offered { delegate.toggleFollowSelection(item) }
        return (offered, ticked)
    }

    func testDots1EachSeesWhatTheOtherHasSelected() async throws {
        let (host, remote) = try await joined()
        await assertEventually("the column is there") { self.dots(self.intro, host) != nil }
        await assertEventually { self.dots(self.intro, remote) != nil }
        let dirty = host.store.document?.dirty
        host.cueList.selectAsUser([act])
        remote.cueList.selectAsUser([intro])
        await assertEventually("Laptop's dot") { self.dots(self.intro, host)?.map(\.name) == ["Laptop"] }
        await assertEventually("Booth's dot") { self.dots(self.act, remote)?.map(\.name) == ["Booth"] }
        XCTAssertEqual(dots(act, host), [], "nobody sees their own")
        XCTAssertEqual(dots(intro, remote), [])
        XCTAssertNotEqual(dots(intro, host)?.first?.colour, dots(act, remote)?.first?.colour)
        await host.requestShowMode(true)
        await assertEventually { remote.isEditLocked }
        try booth.pressSpace()
        remote.cueList.selectAsUser([intro, act])
        await assertEventually("in Show Mode, while a cue plays") {
            self.dots(self.act, host)?.map(\.name) == ["Laptop"]
        }
        XCTAssertEqual(host.store.document?.dirty, dirty)
        let left = await laptop.app.closeWorkspace(remote.store)
        XCTAssertTrue(left)
        await assertEventually("the column goes with it") { self.dots(self.intro, host) == nil }
        XCTAssertEqual(host.cueList.outlineView.tableColumns.count, CueListViewController.columns.count)
    }

    func testDots2ALostNetworkTakesTheDotsAndBringsThemBack() async throws {
        let (host, remote) = try await joined()
        host.cueList.selectAsUser([intro])
        await assertEventually { self.dots(self.intro, remote)?.count == 1 }
        try link(remote, up: false)
        XCTAssertNil(dots(intro, remote), "nothing old is shown")
        try link(remote, up: true)
        XCTAssertNotNil(dots(intro, remote))
        laptop.engine.kill()
        await assertEventually("Laptop is gone") { self.dots(self.intro, host) == nil }
    }

    func testDots3ManyPeopleInANarrowWindow() async throws {
        let host = try await booth.open("Demo")
        host.window?.setContentSize(NSSize(width: 800, height: 521))
        let long = "The rehearsal room's computer \(String(repeating: "very ", count: 20))old"
        let names = [long, "B", "C", "D", "E", "F", "G"]
        func tell(_ many: Int) throws {
            let guests = names.enumerated().map {
                #"{"key": "\#(String(repeating: "\($0.offset + 1)", count: 64))", "name": "\#($0.element)", "#
                    + #""rights": {"view": true, "edit": false, "control": false}, "address": "192.0.2.20"}"#
            }.joined(separator: ", ")
            try receive(
                host.store,
                #"{"type": "collaboration", "state": {"sharing": true, "guests": [\#(guests)]}}"#)
            let people = names.prefix(many).enumerated().map {
                #"{"person": \#($0.offset + 1), "name": "\#($0.element)", "colour": \#($0.offset + 1), "#
                    + #""cues": ["\#(intro.raw)"]}"#
            }.joined(separator: ", ")
            try receive(host.store, #"{"type": "selections", "people": [\#(people)]}"#)
            host.window?.layoutIfNeeded()
        }
        try tell(3)
        let table = host.cueList.outlineView
        let column = table.column(withIdentifier: OthersCell.column)
        XCTAssertEqual(column, table.tableColumns.count - 1, "at the right end")
        let row = table.row(forItem: try XCTUnwrap(host.cueList.node(intro)))
        func cell() throws -> OthersCell {
            try XCTUnwrap(table.view(atColumn: column, row: row, makeIfNecessary: true) as? OthersCell)
        }
        XCTAssertEqual(try cell().shown.dots, 3)
        try tell(7)
        XCTAssertEqual(try cell().shown.dots, 2)
        XCTAssertEqual(try cell().shown.more, 5)
        XCTAssertEqual(try cell().toolTip, RemoteText.selected(by: names.map { Other(colour: 0, name: $0) }))
        let end = try cell().convert(try cell().bounds, to: nil).maxX
        XCTAssertLessThanOrEqual(end, 800, "inside the least window")
    }

    /// Flow `lock_1_a_click_moves_the_playhead_as_on_the_show_computer`.
    func testLock1SelectingMovesThePlayheadAsOnTheShowComputer() async throws {
        let (host, remote) = try await joined(control: true)
        remote.cueList.selectAsUser([act])
        await assertEventually("it stands by on the show computer") { host.store.engineHeads[self.list] == self.act }
        remote.cueList.selectAsUser([intro])
        await assertEventually("and back") { host.store.engineHeads[self.list] == self.intro }
        // Off in the show, off here.
        let off = await host.store.send(command: .setSwitch(.lockPlayhead, false))
        guard case .success = off else { return XCTFail("the setting") }
        await assertEventually { !remote.store.locksPlayhead }
        remote.cueList.selectAsUser([act])
        await remote.store.client.sendAndWait()
        XCTAssertEqual(host.store.engineHeads[list], intro)
        // Told to follow all the same; the tick alone moves nothing.
        let offer = try chooseFollow(laptop)
        XCTAssertTrue(offer.offered && !offer.ticked)
        await remote.store.client.sendAndWait()
        XCTAssertEqual(host.store.engineHeads[list], intro)
        remote.cueList.selectAsUser([intro])
        remote.cueList.selectAsUser([act])
        await assertEventually("it follows") { host.store.engineHeads[self.list] == self.act }
        XCTAssertTrue(try chooseFollow(laptop).ticked)
        remote.cueList.selectAsUser([intro])
        await remote.store.client.sendAndWait()
        XCTAssertEqual(host.store.engineHeads[list], act, "told not to")
    }

    /// Flow `lock_2_a_click_without_control_only_selects_and_the_playhead_stays_drawn_where_it_is`.
    func testLock2SelectingWithoutControlOnlySelectsAndThePlayheadStaysWhereItIs() async throws {
        let (host, remote) = try await joined(edit: true)
        let stands = host.store.engineHeads[list]
        XCTAssertNotEqual(stands, act)
        func stays(_ when: String) async {
            remote.cueList.selectAsUser([act])
            await remote.store.client.sendAndWait()
            XCTAssertEqual(host.store.engineHeads[list], stands, when)
            XCTAssertEqual(remote.store.playheads[list], stands, when)
        }
        XCTAssertFalse(try chooseFollow(laptop).offered, "not without Control")
        await stays("View and Edit")
        try await give(host, edit: true, control: true, seenBy: remote)
        XCTAssertTrue(remote.store.locksPlayhead)
        await remote.store.client.sendAndWait()
        XCTAssertEqual(host.store.engineHeads[list], stands, "and nothing jumps")
        await host.requestShowMode(true)
        await assertEventually("it rests") { !remote.store.locksPlayhead }
        await stays("Show Mode")
        await host.requestShowMode(false)
        await assertEventually("it goes on") { remote.store.locksPlayhead }
        _ = try chooseFollow(laptop)
        try link(remote, up: false)
        try link(remote, up: true)
        await stays("told not to follow")
    }

    // MARK: Fewer rights than were given

    /// What stands at the right of the strip; nil: nothing.
    private func rights(_ wc: WorkspaceWindowController) -> String? {
        let button = wc.remoteStrip.rightsButton
        guard !wc.remoteStrip.isHidden, !button.isHidden else { return nil }
        // Without the arrow, a picture at its end.
        return button.title.trimmingCharacters(in: .whitespaces.union(CharacterSet(charactersIn: "\u{FFFC}")))
    }

    /// Chooses `key` in the strip's menu, as a click on the item does.
    private func choose(_ key: String, _ wc: WorkspaceWindowController) async {
        let button = wc.remoteStrip.rightsButton
        let at = button.menu?.items.dropFirst().firstIndex { $0.title == loc(key) }
        guard let at else { return XCTFail("\(loc(key)) is not offered") }
        button.menu?.performActionForItem(at: at)
        await assertEventually("the strip says so") { self.rights(wc) == loc(key) }
    }

    private func offered(_ wc: WorkspaceWindowController) -> [String] {
        let items = wc.remoteStrip.rightsButton.menu?.items ?? []
        return items.dropFirst().map { $0.title }
    }

    /// Flow `rights_1_fewer_are_chosen_on_the_strip_and_hold_for_every_way_to_act`.
    func testRights1FewerAreChosenOnTheStripAndHoldForEveryWayToAct() async throws {
        let (host, remote) = try await joined(edit: true, control: true)
        XCTAssertEqual(rights(remote), loc("collab.rights.all"))
        let every = [loc("collab.rights.view"), loc("collab.rights.edit"), loc("collab.rights.all")]
        XCTAssertEqual(offered(remote), every)
        remote.window?.layoutIfNeeded()
        let strip = remote.remoteStrip
        XCTAssertGreaterThan(strip.rightsButton.frame.maxX, strip.bounds.width - 20, "at its right end")

        await choose("collab.rights.edit", remote)
        let ticked = strip.rightsButton.menu?.items.filter { $0.state == .on } ?? []
        XCTAssertEqual(ticked.map { $0.title }, [loc("collab.rights.edit")])
        XCTAssertFalse(remote.masthead.goButton.isEnabled)
        try laptop.pressSpace()
        await assertEventually { self.refusal(remote) == loc("collab.gaveUp.control") }
        let stands = host.store.engineHeads[list]
        remote.cueList.selectAsUser([act])
        // What no control here would send is refused by this Mac's engine.
        let past = await remote.store.client.send { .transport(id: $0, .panic) }
        guard case .failure(.engine(code: .needsControl, _)) = past else { return XCTFail("\(past)") }
        let sent = await remote.editor.setCell("name", of: intro, text: "Overture")
        XCTAssertTrue(sent)
        await assertEventually { self.name(self.intro, host) == "Overture" }
        XCTAssertEqual(host.store.engineHeads[list], stands)
        XCTAssertFalse(host.store.cueStates.values.contains { $0.state == .running })
        XCTAssertEqual(host.store.collaboration?.guests.first?.rights.control, true, "the page there is as it was")

        await choose("collab.rights.view", remote)
        XCTAssertTrue(remote.isEditLocked)
        XCTAssertFalse(remote.inspector.nameField.isEnabled)
        await choose("collab.rights.all", remote)
        XCTAssertFalse(remote.isEditLocked)
        try laptop.pressSpace()
        await assertEventually("GO") { host.store.cueStates.values.contains { $0.state == .running } }
    }

    /// Flow `rights_2_the_choice_follows_the_given_rights_down_and_not_up`.
    func testRights2TheChoiceFollowsTheGivenRightsDownAndNotUp() async throws {
        let (host, remote) = try await joined(edit: true, control: true)
        await choose("collab.rights.edit", remote)
        let guest = try XCTUnwrap(host.store.collaboration?.guests.first?.key)
        func give(_ on: Bool) async {
            guard case .success = await host.store.setGuestRights(guest, RightsChange(edit: on, control: on)) else {
                return XCTFail("the rights")
            }
        }
        await give(false)
        await assertEventually { self.rights(remote) == loc("collab.rights.view") }
        XCTAssertEqual(offered(remote), [loc("collab.rights.view")])
        await give(true)
        await assertEventually { self.offered(remote).count == 3 }
        XCTAssertEqual(rights(remote), loc("collab.rights.view"))
        await choose("collab.rights.all", remote)
    }

    /// What `store`'s operator sees stand by; nil too while something they pressed is on its way.
    private func sees(_ store: WorkspaceStore) -> ModelID? {
        if case .goSeen(_, let cue, _, 0, _) = store.go(on: list, audition: false) { return cue }
        return nil
    }

    /// The cues the GOs `actor`'s app sent named; nil: with something pressed before on its way.
    private func goes(_ actor: Computer) -> [ModelID?] {
        actor.transports.compactMap { action -> ModelID?? in
            guard case .goSeen(_, let cue, _, let pending, _) = action else { return nil }
            return .some(pending == 0 ? cue : nil)
        }
    }

    /// Another person's move, as the show computer tells `store` of it.
    private func moved(_ store: WorkspaceStore, to cue: ModelID) throws {
        try receive(
            store,
            #"{"type": "runtime", "seq": \#(store.runtimeSeq + 1), "changes": [{"type": "playhead", "#
                + #""list": "\#(list.raw)", "cue": "\#(cue.raw)", "rev": 9000000000000000, "by": {"person": 9}}]}"#)
    }

    func testLock3GoStartsTheCueTheOperatorSawStandingBy() async throws {
        let (host, remote) = try await joined(control: true)
        var clock: TimeInterval = 100
        host.store.uptime = { clock }
        XCTAssertEqual(host.store.engineHeads[list], intro)
        remote.cueList.selectAsUser([act])
        await assertEventually { host.store.engineHeads[self.list] == self.act }
        clock += 0.2
        booth.wire.forgetSent()
        try booth.pressSpace()
        await assertEventually("the cue it saw") { host.store.cueStates[self.intro]?.state == .running }
        XCTAssertNotEqual(host.store.cueStates[act]?.state, .running)
        XCTAssertEqual(goes(booth), [intro])
        // A moment later the new one is seen, and GO is for that.
        remote.cueList.selectAsUser([intro])
        await assertEventually { host.store.engineHeads[self.list] == self.intro }
        XCTAssertNotEqual(sees(host.store), intro)
        clock += 0.4
        XCTAssertEqual(sees(host.store), intro)
        // Two GOs at once: the second is for what stands by after the first, and says one is on its way.
        booth.wire.forgetSent()
        try booth.pressSpace()
        try booth.pressSpace()
        await assertEventually("both sent") { self.booth.transports.count == 2 }
        XCTAssertEqual(goes(booth), [intro, nil])
        guard case .goSeen(_, let named, _, 1, false)? = booth.transports.last else {
            return XCTFail("\(booth.transports)")
        }
        XCTAssertEqual(named, intro)
        await assertEventually("the one after it went too") {
            host.store.engineHeads[self.list] != self.act && host.store.engineHeads[self.list] != self.intro
        }
    }

    func testLock4GoInARemoteWindowStartsTheCueChosenOrSeenThere() async throws {
        let (host, remote) = try await joined(control: true)
        remote.cueList.selectAsUser([act])
        XCTAssertNil(sees(remote.store), "on its way there")
        XCTAssertEqual(remote.store.stepFrom(list), .known(act))
        await assertEventually("its own move is back") { remote.store.engineHeads[self.list] == self.act }
        await remote.store.client.sendAndWait()
        XCTAssertEqual(sees(remote.store), act)
        try moved(remote.store, to: intro)
        laptop.wire.forgetSent()
        try laptop.pressSpace()
        await assertEventually("somebody else's is not known yet") { self.goes(self.laptop) == [self.act] }
        XCTAssertNotEqual(host.store.cueStates[intro]?.state, .running)
    }

    func testLock5GoAfterQuickChoicesInARemoteWindowIsForTheLast() async throws {
        let (host, remote) = try await joined(control: true)
        laptop.wire.forgetSent()
        for cue in [act, intro, act] { remote.cueList.selectAsUser([cue]) }
        // Another person's move comes before any of them is answered.
        try moved(remote.store, to: intro)
        try laptop.pressSpace()
        await assertEventually { self.goes(self.laptop) == [nil] }
        await assertEventually("the last choice stood by") {
            host.store.engineHeads[self.list] != self.act && host.store.engineHeads[self.list] != self.intro
        }
    }

    func testLock6TwoWhoPressGoForOneCueStartOne() async throws {
        let (host, remote) = try await joined(control: true)
        remote.store.uptime = { 100 }
        let stands = try XCTUnwrap(host.store.engineHeads[list])
        try booth.pressSpace()
        await assertEventually("the news") { remote.store.engineHeads[self.list] != stands }
        // Moved on by hand as well, it was started all the same.
        host.cueList.selectAsUser([act])
        await assertEventually { host.store.engineHeads[self.list] == self.act }
        try laptop.pressSpace()
        await assertEventually("it is told") { self.refusal(remote) == loc("collab.refused.already_started") }
        XCTAssertEqual(host.store.engineHeads[list], act, "the playhead stays")
        XCTAssertEqual(host.store.cueStates[stands]?.state, .running)
    }

    func testLock7WithNobodyElseThereGoNamesNoCue() async throws {
        let host = try await booth.open("Demo")
        XCTAssertEqual(host.store.go(on: list, audition: false), .go(list: list))
        booth.wire.forgetSent()
        try booth.pressSpace()
        await assertEventually { self.booth.transports == [.go(list: self.list)] }
    }

    func testLock8GosInARemoteWindowStartNothingNobodySawThere() async throws {
        let (host, remote) = try await joined(control: true)
        remote.store.uptime = { 100 }
        try booth.pressSpace()
        host.cueList.selectAsUser([act])
        await assertEventually("the news") { remote.store.engineHeads[self.list] == self.act }
        try laptop.pressSpace()
        try laptop.pressSpace()
        await assertEventually("both are told") { self.refusal(remote) == loc("collab.refused.go_outdated") }
        // The host's window may hear of it all later than the remote one.
        await host.store.client.sendAndWait()
        XCTAssertEqual(host.store.engineHeads[list], act)
        XCTAssertNotEqual(host.store.cueStates[act]?.state, .running)
        XCTAssertEqual(host.store.cueStates[intro]?.state, .running, "once, and not stopped")
    }

    func testLock9AStepInARemoteWindowGoesFromTheCueSeenThere() async throws {
        let (host, remote) = try await joined(control: true)
        let next: ModelID = "00000000-0000-0000-0000-00000000000b"
        var clock: TimeInterval = 100
        remote.store.uptime = { clock }
        for step in [{ self.laptop.app.movePlayheadAdjacent(by: 1) }, { remote.cueList.selectAdjacent(by: 1) }] {
            host.cueList.selectAsUser([intro])
            await assertEventually { remote.store.engineHeads[self.list] == self.intro }
            clock += 1
            host.cueList.selectAsUser([act])
            await assertEventually("the news") { remote.store.playheads[self.list] == self.act }
            laptop.wire.forgetSent()
            step()
            await assertEventually { self.laptop.transports == [.setPlayhead(list: self.list, cue: next)] }
            await assertEventually { host.store.engineHeads[self.list] == next }
            await assertEventually { host.store.playheads[self.list] == next }
            clock += 1
        }
    }

    func testLock10AStepRightAfterAGoIsToldAndStartsNothing() async throws {
        let (host, remote) = try await joined(control: true)
        let down = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [.numericPad, .function], timestamp: 0,
                windowNumber: 0, context: nil, characters: "\u{F701}", charactersIgnoringModifiers: "\u{F701}",
                isARepeat: false, keyCode: 125))
        let steps = [
            { self.laptop.app.movePlayheadAdjacent(by: 1) }, { remote.cueList.selectAdjacent(by: 1) },
            { remote.cueList.outlineView.keyDown(with: down) },
        ]
        for (step, cue) in zip(steps, [intro, act, intro]) {
            remote.cueList.selectAsUser([cue])
            await assertEventually { self.sees(remote.store) == cue }
            laptop.wire.forgetSent()
            try laptop.pressSpace()
            step()
            XCTAssertEqual(refusal(remote), loc("collab.notKnown"))
            XCTAssertEqual(remote.cueList.selectedIDs(), [cue], "nothing moves")
            try laptop.pressSpace()
            await remote.store.client.sendAndWait()
            XCTAssertEqual(goes(laptop), [cue], "the first alone was sent")
            XCTAssertEqual(laptop.transports.count, 1)
        }
        await assertEventually { host.store.cueStates[self.intro]?.state == .running }
    }

    func testLock11GoRightAfterResetAllStartsTheFirstCue() async throws {
        let (host, remote) = try await joined(control: true)
        host.cueList.selectAsUser([act])
        await assertEventually { remote.store.engineHeads[self.list] == self.act }
        _ = laptop.app.perform(.resetAll, on: remote)
        try laptop.pressSpace()
        await assertEventually("the first") { host.store.cueStates[self.intro]?.state == .running }
        XCTAssertNotEqual(host.store.cueStates[act]?.state, .running)
        XCTAssertEqual(goes(laptop), [nil])
    }

    func testLock12GoRightAfterAGoToCuesKeyStartsItsTarget() async throws {
        let (host, _) = try await joined(control: true)
        let goTo: ModelID = "00000000-0000-0000-0000-00000000000b"
        let kind = JSONValue.object(["type": .string("go_to"), "target": .string(intro.raw)])
        let triggers = CueProperty.triggers(
            hotkey: KeyChord("g").hotkeyJSON, enabled: true, wallClock: nil, midi: nil, timecode: nil)
        for property in [.kind(kind), triggers] {
            guard case .success = await host.store.send(command: .setProperty(goTo, property)) else {
                return XCTFail("\(property)")
            }
        }
        booth.key = host.window
        host.cueList.selectAsUser([act])
        await host.store.client.sendAndWait()
        await assertEventually { self.sees(host.store) == self.act }
        try booth.press("g", 5)
        XCTAssertNil(sees(host.store), "it may move any playhead")
        try booth.pressSpace()
        await assertEventually("where it goes") { host.store.cueStates[self.intro]?.state == .running }
        XCTAssertEqual(goes(booth), [nil], "sent before the engine told of the move")
    }

    /// The Esc sent again behind a start it overtook counts for the GO pressed after it until it is done.
    func testLock13ThePanicSentAgainCountsForTheGoAfterIt() async throws {
        let (host, _) = try await joined(control: true)
        func pending() -> UInt32? {
            guard case .goSeen(_, _, _, let pending, _)? = host.store.go(on: list, audition: false) else { return nil }
            return pending
        }
        await assertEventually("nothing on its way") { pending() == 0 }
        host.store.panicAgain { _ in }
        XCTAssertEqual(pending(), 1)
        await assertEventually("done") { pending() == 0 }
    }

    // MARK: Losing and ending

    func testALostConnectionGreysTheRemoteWindowSaysSoAndSendsNothingPressedMeanwhile() async throws {
        let (_, remote) = try await joined(edit: true, control: true)
        booth.engine.kill()
        await assertEventually { remote.store.remote?.link == .retrying }
        XCTAssertTrue(remote.remoteStrip.isDown)
        XCTAssertEqual(
            remote.remoteStrip.stateLabel.stringValue, String(format: loc("collab.strip.retrying"), "Booth"))
        XCTAssertNil(rights(remote))
        XCTAssertFalse(remote.masthead.goButton.isEnabled)
        XCTAssertTrue(remote.isEditLocked && remote.isNotesLocked)
        laptop.wire.forgetSent()
        try laptop.pressSpace()
        await assertEventually { self.refusal(remote) == loc("collab.refused.host_unreachable") }
        await remote.editor.setProperty(.flagged(true), of: [intro])
        XCTAssertEqual(laptop.transports, [])
        XCTAssertEqual(laptop.wire.commands, [])
        XCTAssertEqual(laptop.ended.count, 0, "no alarm: it is tried again")
        XCTAssertEqual(laptop.alerts.errors, [])
    }

    func testTheLinkBackTakesItsRefusalAwayAndTheCuesAreDimmedOnlyWhileItIsDown() async throws {
        let (_, remote) = try await joined(control: true)
        try laptop.pressSpace()
        await assertEventually { remote.store.cueStates[self.intro]?.state == .running }
        XCTAssertEqual(remote.store.stateMark(intro).style.tint, .systemGreen)
        let views = [
            remote.cueList.outlineView, remote.masthead.standbyField, remote.sidebar.listTable,
            remote.sidebar.activeTable,
        ]
        XCTAssertEqual(views.map(\.alphaValue), [1, 1, 1, 1])
        // Another cue is being previewed there.
        try receive(
            remote.store,
            #"{"type": "runtime", "seq": \#(remote.store.runtimeSeq + 1), "changes": "#
                + #"[{"type": "preview", "cue": "\#(act.raw)", "active": true}]}"#)
        func previewColour() throws -> NSColor? {
            let table = remote.cueList.outlineView
            let row = table.row(forItem: try XCTUnwrap(remote.cueList.node(act)))
            let status = table.column(withIdentifier: NSUserInterfaceItemIdentifier("status"))
            let cell = table.view(atColumn: status, row: row, makeIfNecessary: true) as? CueCell
            return try XCTUnwrap(cell).drawnMark(2)?.colour
        }
        XCTAssertEqual(try previewColour(), .systemBlue)

        try link(remote, up: false)
        XCTAssertEqual(try previewColour(), .secondaryLabelColor)
        XCTAssertEqual(views.map(\.alphaValue), Array(repeating: RemoteStrip.staleAlpha, count: 4))
        XCTAssertEqual(remote.store.stateMark(intro).style.tint, .secondaryLabelColor, "not green, as if it played")
        try laptop.pressSpace()
        await assertEventually { self.refusal(remote) == loc("collab.refused.host_unreachable") }

        remote.remoteStrip.now = { ProcessInfo.processInfo.systemUptime + RemoteStrip.leastShown }  // it was read
        try link(remote, up: true)
        XCTAssertEqual(refusal(remote), "")
        XCTAssertEqual(views.map(\.alphaValue), [1, 1, 1, 1])
        XCTAssertEqual(remote.store.stateMark(intro).style.tint, .systemGreen)
    }

    /// GO pressed as the link is down, and it is back at once: the operator is told that nothing was done, long
    /// enough to read it, and not for longer than it is so.
    func testARefusalIsReadBeforeItGoesHoweverSoonItsReasonIsOver() async throws {
        let (_, remote) = try await joined(control: true)
        let strip = remote.remoteStrip
        var clock: TimeInterval = 0
        var timers: [(after: TimeInterval, work: @MainActor () -> Void)] = []
        strip.now = { clock }
        strip.scheduleClear = { after, work in timers.append((after: after, work: work)) }
        try link(remote, up: false)
        try laptop.pressSpace()
        let said = loc("collab.refused.host_unreachable")
        await assertEventually { self.refusal(remote) == said }
        clock = 0.5
        try link(remote, up: true)
        XCTAssertEqual(refusal(remote), said)
        let last = try XCTUnwrap(timers.last)
        XCTAssertEqual(last.after, RemoteStrip.leastShown - 0.5)
        last.work()
        XCTAssertEqual(refusal(remote), "")
        // One said meanwhile has its own time.
        strip.showRefusal("first", code: .hostUnreachable)
        strip.refusalIsOver {}
        let first = try XCTUnwrap(timers.last)
        strip.showRefusal("second")
        first.work()
        XCTAssertEqual(refusal(remote), "second")
    }

    func testACrashOfItsOwnEngineDimsTheRemoteWindowUntilTheShowIsJoinedAgain() async throws {
        let (host, remote) = try await joined(edit: true, control: true)
        let lost = String(format: loc("collab.strip.retrying"), "Booth")
        XCTAssertEqual(remote.cueList.outlineView.alphaValue, 1)
        // The new engine's answers wait: the show is still being joined.
        laptop.wire.holdResults = true
        try await laptop.crashAndRestartEngine()
        await assertEventually("the link is down") { remote.store.isLinkDown }
        XCTAssertEqual(remote.cueList.outlineView.alphaValue, RemoteStrip.staleAlpha)
        XCTAssertEqual(remote.remoteStrip.stateLabel.stringValue, lost)
        XCTAssertNil(rights(remote))
        XCTAssertFalse(remote.masthead.goButton.isEnabled)

        laptop.wire.holdResults = false
        laptop.wire.releaseResults()
        await assertEventually("joined again") {
            !remote.store.isLinkDown && remote.store.connectionState == .connected
        }
        XCTAssertEqual(remote.cueList.outlineView.alphaValue, 1)
        XCTAssertEqual(
            remote.remoteStrip.stateLabel.stringValue, String(format: loc("collab.strip.connected"), "Booth"))
        XCTAssertEqual(rights(remote), loc("collab.rights.all"))
        let sent = await remote.editor.setCell("name", of: intro, text: "Overture")
        XCTAssertTrue(sent)
        await assertEventually { self.name(self.intro, host) == "Overture" }

        // The process ends again, and the supervisor sees it before any new engine is there.
        laptop.endRestartedEngine()
        laptop.app.session.engineRunEnded()
        XCTAssertEqual(remote.cueList.outlineView.alphaValue, RemoteStrip.staleAlpha)
        XCTAssertEqual(remote.remoteStrip.stateLabel.stringValue, lost)
    }

    func testALostLinksMessageStandsWholeBesideARefusalAndALongNameIsCutInItsMiddle() {
        func state(_ host: String, _ link: RemoteLink) -> RemoteShowState {
            let none = CollabRights(view: true, edit: false, control: false)
            return RemoteShowState(host: host, key: "f0", address: "192.168.1.20:53100", rights: none, link: link)
        }
        let strip = RemoteStrip(frame: NSRect(x: 0, y: 0, width: 800, height: RemoteStrip.height))
        strip.scheduleClear = { _, _ in }
        strip.show(state("Booth", .retrying))
        strip.showRefusal(loc("collab.refused.outcome_unknown"))
        XCTAssertEqual(strip.stateLabel.stringValue, String(format: loc("collab.strip.retrying"), "Booth"))
        XCTAssertGreaterThanOrEqual(strip.stateLabel.frame.width, strip.stateLabel.intrinsicContentSize.width)
        XCTAssertFalse(strip.refusalLabel.isHidden)
        XCTAssertGreaterThan(strip.refusalLabel.frame.minX, strip.stateLabel.frame.maxX)

        let long = "The rehearsal room's computer " + String(repeating: "very ", count: 30) + "old"
        let words = loc("collab.strip.retrying").components(separatedBy: "%@")
        strip.show(state(long, .retrying))
        let shown = strip.stateLabel.stringValue
        XCTAssertTrue(shown.hasPrefix(words[0] + "The") && shown.hasSuffix("old" + words[1]), shown)
        XCTAssertTrue(shown.contains("…"), shown)
        XCTAssertGreaterThanOrEqual(strip.stateLabel.frame.width, strip.stateLabel.intrinsicContentSize.width)
        XCTAssertTrue(strip.refusalLabel.isHidden, "no room is left for it")
    }

    /// The show computer judges how late a GO is (its engine's tests); the window says what it answered.
    func testALateGoSaysWhyNothingStarted() async throws {
        let (_, remote) = try await joined(control: true)
        remote.store.tellRefusal(.engine(code: .tooLate, message: ""))
        XCTAssertEqual(refusal(remote), loc("collab.refused.too_late"))
        XCTAssertEqual(remote.store.logEntries.last?.message, loc("collab.refused.too_late"))
    }

    /// Laptop has Booth's show open and forgets Booth in Connect to Show: it is asked first. Cancel changes
    /// nothing. Confirmed, the window closes, the link ends and the key is forgotten, while the show plays on.
    func testForgettingTheComputerOfAnOpenShowAsksAndThenClosesIt() async throws {
        let (host, remote) = try await joined(edit: true, control: true)
        try booth.pressSpace()
        func plays() -> Bool { host.store.cueStates[intro]?.state == .running }
        await assertEventually("the cue plays", plays)
        let address = try XCTUnwrap(remote.store.remote?.address)
        let connect = laptop.app.connectWindow
        await connect.readHosts()
        var asked: [NSAlert] = []
        var answer = NSApplication.ModalResponse.alertFirstButtonReturn
        connect.ask = { alert, _, done in
            asked.append(alert)
            done(answer)
        }
        func forget() async {
            connect.hostsTable.selectRowIndexes([0], byExtendingSelection: false)
            connect.forgetButton.performClick(nil)
            await connect.joining?.value
        }
        await forget()
        XCTAssertEqual(asked.first?.messageText, String(format: loc("connect.forget.open.title"), "Booth"))
        XCTAssertEqual(asked.first?.buttons.map(\.title), [loc("alert.cancel"), loc("connect.forget.open.confirm")])
        await connect.readHosts()
        XCTAssertEqual(connect.hosts.count, 1)
        XCTAssertEqual(remote.store.remote?.link, .connected)
        XCTAssertNotNil(host.store.collaboration?.guests.first?.address)

        answer = .alertSecondButtonReturn
        await forget()
        XCTAssertEqual(asked.count, 2)
        XCTAssertTrue(laptop.app.allWindows.isEmpty)
        XCTAssertEqual(connect.hosts, [])
        await assertEventually("the link ends") { host.store.collaboration?.guests.first?.address == nil }
        XCTAssertTrue(plays())
        XCTAssertEqual(booth.app.allWindows.count, 1)
        await laptop.connect(address, "")
        XCTAssertEqual(connect.messageLabel.stringValue, loc("collab.refused.code_needed"))

        // With no show of its open there is nothing to ask.
        let again = try XCTUnwrap(host.store.collaboration?.code?.code)
        await laptop.connect(address, again)
        let window = try await laptop.remoteWindow()
        let left = await laptop.app.closeWorkspace(window.store)
        XCTAssertTrue(left)
        await connect.readHosts()
        await forget()
        XCTAssertEqual(asked.count, 2)
        XCTAssertEqual(connect.hosts, [])
    }

    /// Only another computer's show is open here: the app's preferences are this Mac's own engine's.
    func testPreferencesBesideAJoinedShowAreThisComputersOwn() async throws {
        _ = try await joined()
        let prefs = laptop.app.preferencesWindow
        prefs.reload()
        await assertEventually("the values") { prefs.autosaveField.isEnabled }
        prefs.autosaveField.stringValue = "45"
        prefs.autosaveField.sendAction(prefs.autosaveField.action, to: prefs.autosaveField.target)
        await assertEventually("the new value") { prefs.audio?.autosaveInterval == 45 }
        let theirs = booth.app.preferencesWindow
        theirs.reload()
        await assertEventually("the other's own") { theirs.audio?.autosaveInterval != nil }
        XCTAssertNotEqual(theirs.audio?.autosaveInterval, 45)
    }

    func testForgettingAComputerClosesItsWindowWithTheReasonAndItNeedsACodeAgain() async throws {
        let (host, remote) = try await joined(edit: true)
        let address = try XCTUnwrap(remote.store.remote?.address)
        let pane = host.settingsWindow.collaborationPane
        pane.forgetButtons[0].performClick(nil)
        await assertEventually { self.laptop.app.allWindows.isEmpty }
        XCTAssertEqual(laptop.ended.count, 1)
        XCTAssertEqual(
            laptop.app.endedAlert?.alert.informativeText, String(format: loc("collab.ended.forgotten"), "Booth"))
        await assertEventually { pane.nameLabels.isEmpty }
        await laptop.connect(address, "")
        XCTAssertEqual(laptop.app.connectWindow.messageLabel.stringValue, loc("collab.refused.code_needed"))
    }

    func testClosingTheShowOnTheHostClosesTheRemoteWindowAndSaysSo() async throws {
        let (host, _) = try await joined()
        let closed = await booth.app.closeWorkspace(host.store)
        XCTAssertTrue(closed)
        await assertEventually { self.laptop.app.allWindows.isEmpty }
        XCTAssertEqual(
            laptop.app.endedAlert?.alert.informativeText, String(format: loc("collab.ended.show_closed"), "Booth"))
    }

    func testClosingTheRemoteWindowAsksNothingAndTheHostsShowPlaysOn() async throws {
        let (host, remote) = try await joined(edit: true)
        _ = await remote.editor.setCell("name", of: intro, text: "Unsaved")
        try booth.pressSpace()
        // Each window hears it on a connection of its own.
        await assertEventually {
            remote.store.cueStates[self.intro]?.state == .running && host.store.cueStates[self.intro]?.state == .running
        }
        let left = await laptop.app.closeWorkspace(remote.store)
        XCTAssertTrue(left)
        XCTAssertEqual(laptop.alerts.log + laptop.alerts.errors, [])
        XCTAssertEqual(laptop.ended.count, 0, "the operator closed it")
        XCTAssertTrue(laptop.app.allWindows.isEmpty)
        XCTAssertEqual(host.store.cueStates[intro]?.state, .running)
        XCTAssertEqual(booth.app.allWindows.count, 1)
    }

    /// The answer to an edit is on its way as the operator closes the window: the edit fails with the
    /// link, after the window has gone. Nobody is asked anything, and the stage stays where it is.
    func testAnEditThatFailsAfterItsRemoteWindowClosedAsksNothingAndLeavesTheStage() async throws {
        let (_, remote) = try await joined(edit: true)
        let window = try XCTUnwrap(remote.window)
        laptop.wire.holdResults = true
        let edit = Task { await remote.sidebar.rename(list: list, to: "Late") }
        await assertEventually("its answer is held back") {
            self.laptop.wire.heldResults { if case .command = $0 { return true } else { return false } } == 1
        }
        laptop.wire.holdResults = false  // what the close asks is answered
        laptop.wire.forgetSent()
        let left = await laptop.app.closeWorkspace(remote.store)
        XCTAssertTrue(left)
        await edit.value
        laptop.wire.releaseResults()
        XCTAssertEqual(StandBack.shared.questions, 0)
        XCTAssertEqual(laptop.wire.requestCount { $0 == .setStandBack(on: true) }, 0, "the stage never stood back")
        XCTAssertFalse(laptop.app.backstop.asking)
        XCTAssertNil(window.attachedSheet)
        XCTAssertFalse(window.isVisible)
        XCTAssertTrue(laptop.app.allWindows.isEmpty)
    }

    // MARK: Files

    /// The file of `cue` in the show of `wc`.
    private func file(_ cue: ModelID, _ wc: WorkspaceWindowController) -> String? {
        wc.store.model?.cue(cue)?.raw["kind"]?["media"]?.stringValue
    }

    /// Copies of a sound of the show under other names, in the folder Sound beside it. Gives that folder.
    @discardableResult
    private func addSounds(_ names: [String], to host: WorkspaceWindowController) throws -> URL {
        let show = URL(fileURLWithPath: try XCTUnwrap(host.store.document?.path)).deletingLastPathComponent()
        let folder = show.appendingPathComponent("Sound", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        for name in names {
            try FileManager.default.copyItem(
                at: show.appendingPathComponent("media/a.wav"), to: folder.appendingPathComponent(name))
        }
        return folder
    }

    /// Chooses `cue` in the remote window and presses the inspector's Choose: the window with the list read.
    private func openList(
        _ remote: WorkspaceWindowController, for cue: ModelID
    ) async throws -> ShowFilesWindowController {
        remote.pickFile = { _ in
            XCTFail("the open panel came up")
            return nil
        }
        remote.presentShowFiles = { _ in }
        remote.cueList.selectAsUser([cue])
        await assertEventually("the inspector shows the cue") { remote.inspector.cue?.id == cue }
        XCTAssertTrue(remote.inspector.chooseButton.isEnabled)
        remote.inspector.chooseButton.performClick(nil)
        let window = try XCTUnwrap(remote.showFiles)
        await window.listing?.value
        return window
    }

    private func select(_ path: String, in window: ShowFilesWindowController) throws {
        let row = try XCTUnwrap(window.rows.firstIndex { $0.path == path }, path)
        window.table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
    }

    /// Flow A: Choose lists the sound files of the show computer's folder; one searched for and chosen is the
    /// cue's in both windows, with its waveform, and Undo takes it back.
    func testFlowAAFileOfTheShowsFolderIsSearchedForAndChosenFromTheOtherComputer() async throws {
        let (host, remote) = try await joined(edit: true)
        let folder = try addSounds(["Rain.wav", "Thunder.wav"], to: host)
        try Data("x".utf8).write(to: folder.appendingPathComponent("clip.mov"))
        let cleared = await remote.store.send(command: .setProperty(intro, .media(nil)))
        guard case .success = cleared else { return XCTFail("\(cleared)") }
        await assertEventually { self.file(self.intro, remote) == nil }
        let window = try await openList(remote, for: intro)
        XCTAssertEqual(
            window.rows.map(\.path).filter { $0.hasPrefix("Sound/") }, ["Sound/Rain.wav", "Sound/Thunder.wav"])
        XCTAssertFalse(window.chooseButton.isEnabled)
        // A cue of the show plays this one, so its length is known.
        let known = try XCTUnwrap(window.rows.firstIndex { $0.path == "media/d.wav" })
        let length = window.tableView(window.table, viewFor: window.table.tableColumns.last, row: known)
        XCTAssertEqual((length as? TextLineCell)?.label.stringValue.isEmpty, false)

        window.searchField.stringValue = "thun"
        window.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: window.searchField))
        XCTAssertEqual(window.rows.map(\.name), ["Thunder.wav"])
        try select("Sound/Thunder.wav", in: window)
        XCTAssertTrue(window.chooseButton.isEnabled)
        window.chooseButton.performClick(nil)
        await window.choosing?.value
        XCTAssertNil(remote.showFiles, "the window goes once it is done")
        await assertEventually("the file in both") {
            [host, remote].allSatisfy { self.file(self.intro, $0) == "Sound/Thunder.wav" }
        }
        await assertEventually("its length, read on the show computer") {
            try? await self.booth.engine.advance(seconds: 0)
            return [host, remote].allSatisfy { $0.store.mediaDurations[self.intro]?.file != nil }
        }
        for wc in [host, remote] {
            let waves = await wc.store.client.send {
                .request(id: $0, .waveform(cue: self.intro, start: 0, end: 1, buckets: 8))
            }
            guard case .success(let ok) = waves, case .waveform? = ok.data else { return XCTFail("\(waves)") }
        }
        _ = await remote.store.client.send { .undo(id: $0) }
        await assertEventually("taken back in both") {
            [host, remote].allSatisfy { self.file(self.intro, $0) == nil }
        }
    }

    /// Flow B: a Video cue is offered movies and stills alone, from its Target cell in the list too.
    func testFlowBAVideoCueIsOfferedMoviesAndStillsOnly() async throws {
        let bare: ModelID = "00000000-0000-0000-0000-0000000000a4"
        let (host, remote) = try await joined("Video", edit: true)
        let show = URL(fileURLWithPath: try XCTUnwrap(host.store.document?.path)).deletingLastPathComponent()
        for name in ["storm.mov", "poster.png", "rain.wav"] {
            try Data("x".utf8).write(to: show.appendingPathComponent(name))
        }
        remote.presentShowFiles = { _ in }
        remote.cueList.onChooseFile?(bare)
        let window = try XCTUnwrap(remote.showFiles)
        await window.listing?.value
        XCTAssertEqual(window.rows.map(\.path), ["poster.png", "storm.mov"])
        try select("poster.png", in: window)
        window.choose()
        await window.choosing?.value
        await assertEventually("the picture in both") {
            [host, remote].allSatisfy { self.file(bare, $0) == "poster.png" }
        }
    }

    /// Flow C: a show with no file has no folder: Choose is off and says why, and the Target cell too. A folder
    /// with nothing for the cue says so in one line.
    func testFlowCWithNoFolderChooseIsOffAndWithNothingInItTheListSaysSo() async throws {
        let bare: ModelID = "00000000-0000-0000-0000-0000000000a4"
        let (_, remote) = try await joined("Video", edit: true)
        let window = try await openList(remote, for: bare)
        XCTAssertFalse(window.emptyLabel.isHidden)
        XCTAssertEqual(window.emptyLabel.stringValue, loc("showFiles.none.video"))
        XCTAssertFalse(window.chooseButton.isEnabled)
        window.cancelButton.performClick(nil)
        XCTAssertNil(remote.showFiles)

        try receive(
            remote.store,
            """
            {"type": "document", "document": {"path": null, "dirty": true, "can_undo": false, "can_redo": false,
            "show_mode": false}}
            """)
        XCTAssertFalse(remote.inspector.chooseButton.isEnabled)
        XCTAssertEqual(remote.inspector.chooseButton.toolTip, loc("showFiles.noFolder"))
        remote.cueList.onChooseFile?(bare)
        XCTAssertNil(remote.showFiles)
        XCTAssertEqual(refusal(remote), loc("showFiles.noFolder"))
    }

    /// A search cut short before it found a file says that, not that there is none. Two files whose names differ
    /// only in how an accent is stored are shown alike, and the one selected stays the one that is sent.
    func testAListCutShortSaysSoAndNamesThatLookAlikeAreKeptApart() async throws {
        let (_, remote) = try await joined(edit: true)
        let window = try await openList(remote, for: intro)
        window.take([], cut: true)
        window.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: window.searchField))
        XCTAssertEqual(window.emptyLabel.stringValue, loc("showFiles.none.yet"))
        XCTAssertEqual(window.messageLabel.stringValue, loc("showFiles.cut.none"))

        let names = ["Caf\u{e9}.wav", "Cafe\u{301}.wav"]
        window.take(names, cut: false)
        XCTAssertEqual(window.rows.map { Array($0.name.utf8) }, Array(repeating: Array(names[0].utf8), count: 2))
        for name in names {
            let row = try XCTUnwrap(window.rows.firstIndex { $0.is(name) })
            window.table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
            window.take(names.reversed(), cut: false)
            XCTAssertTrue(window.rows[window.table.selectedRow].is(name))
        }
    }

    /// Flow D: the list greys with the reason while the host is in Show Mode, without Edit and while the link is
    /// down, comes back read anew, and goes with the show. Nothing is changed.
    func testFlowDTheOpenListGreysWithTheReasonAndGoesWithTheShow() async throws {
        let (host, remote) = try await joined(edit: true)
        try addSounds(["Rain.wav"], to: host)
        let window = try await openList(remote, for: intro)
        try select("Sound/Rain.wav", in: window)
        XCTAssertTrue(window.chooseButton.isEnabled)
        func isGreyed(_ code: String) -> Bool {
            !window.chooseButton.isEnabled && !window.table.isEnabled
                && window.messageLabel.stringValue == loc("collab.refused.\(code)")
        }
        await host.requestShowMode(true)
        await assertEventually("greyed by Show Mode") { isGreyed("show_mode_view_only") }
        window.choose()
        try addSounds(["Wind.wav"], to: host)
        await host.requestShowMode(false)
        await assertEventually("read again") {
            window.chooseButton.isEnabled && window.rows.contains { $0.path == "Sound/Wind.wav" }
        }
        try await give(host, edit: false, control: false, seenBy: remote)
        XCTAssertTrue(isGreyed("needs_edit"))
        try await give(host, edit: true, control: false, seenBy: remote)
        await assertEventually("Edit is back") { window.chooseButton.isEnabled }
        try link(remote, up: false)
        XCTAssertTrue(isGreyed("host_unreachable"))
        try link(remote, up: true)
        await assertEventually("the link is back") { window.chooseButton.isEnabled }
        XCTAssertEqual(file(intro, host), "media/a.wav", "nothing was changed")

        _ = await booth.app.closeWorkspace(host.store)
        await assertEventually("the show has gone here") { self.laptop.app.allWindows.isEmpty }
        XCTAssertNil(remote.showFiles)
    }

    /// Flow E: a file taken out of the folder while it stands in the list is refused with the reason in the
    /// window, which reads the folder again, and the cue keeps the file it had.
    func testFlowEAFileGoneSinceItWasListedIsRefusedAndTheCueKeepsItsOwn() async throws {
        let (host, remote) = try await joined(edit: true)
        let folder = try addSounds(["Gone.wav"], to: host)
        let window = try await openList(remote, for: intro)
        try select("Sound/Gone.wav", in: window)
        try FileManager.default.removeItem(at: folder.appendingPathComponent("Gone.wav"))
        window.chooseButton.performClick(nil)
        await window.choosing?.value
        await window.listing?.value
        XCTAssertTrue(remote.showFiles === window)
        XCTAssertEqual(window.messageLabel.stringValue, loc("showFiles.gone"))
        XCTAssertFalse(window.rows.contains { $0.path == "Sound/Gone.wav" })
        for wc in [host, remote] { XCTAssertEqual(file(intro, wc), "media/a.wav") }
    }

    /// Flow F: without Edit Choose is off and says why, and the Target cell opens nothing. A file dropped from
    /// this Mac is refused with every right; one from outside the show's folder is named and cannot be cleared.
    func testFlowFWithoutEditNoFileIsChosenAndADroppedOneNeverIs() async throws {
        let (host, remote) = try await joined(control: true)
        remote.cueList.selectAsUser([intro])
        await assertEventually { remote.inspector.cue?.id == self.intro }
        XCTAssertFalse(remote.inspector.chooseButton.isEnabled)
        XCTAssertEqual(remote.inspector.chooseButton.toolTip, loc("collab.refused.needs_edit"))
        remote.cueList.onChooseFile?(intro)
        XCTAssertNil(remote.showFiles)
        XCTAssertEqual(refusal(remote), loc("collab.refused.needs_edit"))

        try await give(host, edit: true, control: true, seenBy: remote)
        XCTAssertTrue(remote.inspector.chooseButton.isEnabled)
        let mine = laptop.engine.folder.appendingPathComponent("mine.wav")
        await remote.editor.replaceFile(of: intro, with: mine)
        XCTAssertEqual(refusal(remote), loc("collab.files"))
        let made = await remote.editor.addFiles([mine], parent: nil, index: 0)
        XCTAssertEqual(made, [])
        XCTAssertEqual(remote.inspector.targetField.stringValue, "media/a.wav", "named, never looked for here")
        XCTAssertFalse(remote.inspector.revealTargetButton.isEnabled)

        let set = await host.store.send(command: .setProperty(intro, .media("/elsewhere/Far.wav")))
        guard case .success = set else { return XCTFail("\(set)") }
        await assertEventually("its name alone") { self.file(self.intro, remote) == ":/Far.wav" }
        XCTAssertFalse(remote.inspector.clearTargetButton.isEnabled)
        XCTAssertEqual(remote.inspector.clearTargetButton.toolTip, loc("collab.file.outside"))
        remote.inspector.clearTargetClicked()
        XCTAssertEqual(refusal(remote), loc("collab.file.outside"))
        XCTAssertTrue(remote.inspector.chooseButton.isEnabled)
    }

    /// The Video FX tab of a remote show with View alone → another effect can be chosen and read, nothing is on;
    /// Edit given → a value typed is in both windows; taken away → nothing is on again.
    func testTheVideoEffectsOfARemoteShowAreReadWithViewOnlyAndEditedOnceEditIsGiven() async throws {
        let ghost: ModelID = "00000000-0000-0000-0000-0000000fc002"
        let (host, remote) = try await joined("VideoEffects")
        func held(_ wc: WorkspaceWindowController) -> [CueEffect] {
            CueEffect.list(of: wc.store.model?.cue(ghost), .picture)
        }
        let was = held(host)
        XCTAssertEqual(held(remote), was)
        remote.cueList.selectAsUser([ghost])
        let inspector = remote.inspector
        await assertEventually("the inspector shows the cue") { inspector.cue?.id == ghost }
        let tab = try XCTUnwrap(inspector.tabView.tabViewItems.first { $0.identifier as? String == "videoFx" })
        inspector.tabView.selectTabViewItem(tab)
        let fx = inspector.videoFx
        func on() throws -> [Bool] {
            let row = try XCTUnwrap(fx.list.rowViews.first)
            let field = try XCTUnwrap(fx.controls.controls.values.first?.field)
            return [
                field.isEnabled, fx.blendPopup.isEnabled, row.check.isEnabled, row.remove.isEnabled,
                fx.controls.reset.isEnabled,
            ]
        }
        XCTAssertEqual(try on(), Array(repeating: false, count: 5))
        fx.list.onChoose?(was[1].id)
        XCTAssertEqual(fx.controls.title.stringValue, was[1].title, "another can be read")
        fx.list.onChoose?(was[0].id)
        inspector.effectEdits.send([.remove(was[0].id)], to: ghost, in: .picture)
        XCTAssertEqual(inspector.effectEdits.effects(of: ghost, .picture), was, "nothing is sent")

        try await give(host, edit: true, control: false, seenBy: remote)
        XCTAssertEqual(try on(), Array(repeating: true, count: 5))
        XCTAssertEqual(held(host), was)
        let saturation = try XCTUnwrap(fx.controls.controls["saturation"]?.field)
        XCTAssertTrue(try XCTUnwrap(remote.window).makeFirstResponder(saturation))
        let editor = try XCTUnwrap(saturation.currentEditor() as? NSTextView)
        editor.selectAll(nil)
        editor.insertText("0.25", replacementRange: editor.selectedRange())
        XCTAssertTrue(try XCTUnwrap(remote.window).makeFirstResponder(nil))
        await assertEventually("the number in both") {
            held(host).first?.value("saturation")?.doubleValue == 0.25 && held(remote) == held(host)
        }
        try await give(host, edit: false, control: false, seenBy: remote)
        XCTAssertEqual(try on(), Array(repeating: false, count: 5))
    }

    /// A cue list of a remote show chosen in the sidebar: with View alone its settings are only read, notes and
    /// flag too, as that right is for those of cues; with Edit a key set on its Triggers tab is in both windows,
    /// and pressed here it is a key of the show computer.
    func testARemoteListsOwnTriggersAreReadWithViewOnlyEditedWithEditAndItsKeyIsRefused() async throws {
        let (host, remote) = try await joined()
        func hotkey(_ wc: WorkspaceWindowController) -> JSONValue? {
            wc.store.model?.cueLists.first { $0.id == list }?.settings?["triggers"]?["hotkey"]
        }
        let inspector = remote.inspector
        remote.cueList.selectAsUser([intro])
        await assertEventually { inspector.cue?.id == self.intro }
        XCTAssertTrue(inspector.opens("flagged"), "a cue's")
        remote.sidebar.onSelectList?(list)
        remote.sidebar.onChooseList?(list)
        let view = inspector.cueListView
        XCTAssertFalse(inspector.opens("flagged"), "not a list's")
        XCTAssertFalse(view.notesView.isEditable)
        try XCTUnwrap(view.tabBar.buttons.first { $0.tabID == "triggers" }).performClick(nil)
        let controls: [NSControl] = [
            view.flaggedCheck, view.armedCheck, inspector.hotkeyField, inspector.hotkeyEnableCheck,
            inspector.secondTriggerPopup,
        ]
        for c in controls { XCTAssertFalse(c.isEnabled, c.accessibilityIdentifier()) }
        XCTAssertFalse(inspector.record(KeyChord("k")))

        try await give(host, edit: true, control: false, seenBy: remote)
        for c in controls { XCTAssertTrue(c.isEnabled, c.accessibilityIdentifier()) }
        XCTAssertNil(hotkey(host).flatMap { $0 == .null ? nil : $0 }, "nothing was sent")
        XCTAssertTrue(inspector.record(KeyChord("k")))
        await assertEventually("the key in both") {
            hotkey(host) == KeyChord("k").hotkeyJSON && hotkey(remote) == hotkey(host)
        }
        _ = remote.window?.makeFirstResponder(remote.cueList.outlineView)
        try laptop.press("k", 40)
        await assertEventually { self.refusal(remote) == loc("collab.hotkey") }
        XCTAssertNil(host.store.cueStates[intro].flatMap { $0.state == .running ? $0 : nil })
    }

    func testAFileMissingOnTheHostIsNamedSoAndAnotherCanBeChosenHere() async throws {
        let (host, remote) = try await joined(edit: true)
        let set = await host.store.send(command: .setProperty(intro, .media("media/gone.wav")))
        guard case .success = set else { return XCTFail("\(set)") }
        remote.cueList.selectAsUser([intro])
        let inspector = remote.inspector
        await assertEventually("the show computer finds the file gone") {
            try? await self.booth.engine.advance(seconds: 0)  // its engine looks for the file in the background
            return inspector.targetNote.stringValue == loc("collab.file.missing")
        }
        XCTAssertFalse(inspector.targetNote.isHidden)
        XCTAssertTrue(inspector.chooseButton.isEnabled && inspector.clearTargetButton.isEnabled)
        inspector.clearTargetButton.performClick(nil)
        await assertEventually("cleared in both") {
            [host, remote].allSatisfy { self.file(self.intro, $0) == nil }
        }
    }

    func testCuesWithFilesCopiedFromARemoteShowAreNotPastedIntoOneOfOurs() async throws {
        let (_, remote) = try await joined(edit: true)
        let own = try await laptop.open("Second")
        let board = NSPasteboard.withUniqueName()
        remote.cuePasteboard = board
        own.cuePasteboard = board
        remote.cueList.selectAsUser([intro])
        let copied = await remote.editor.copySelection()
        XCTAssertTrue(copied)
        var told: [String] = []
        own.editor.notify = { told.append($0) }
        let before = own.store.model?.cueCount
        await own.editor.paste()
        XCTAssertEqual(told, [loc("collab.paste.files")])
        XCTAssertEqual(own.store.model?.cueCount, before)
    }

    func testSavingInTheRemoteWindowWritesTheHostsFileAndClearsBothMarks() async throws {
        let (host, remote) = try await joined(edit: true)
        _ = await remote.editor.setCell("name", of: intro, text: "Overture")
        await assertEventually { host.store.document?.dirty == true && remote.store.document?.dirty == true }
        XCTAssertTrue(laptop.app.canSaveFrontAgain)
        XCTAssertFalse(laptop.app.canSaveFront, "Save As is the show computer's")
        let saved = await laptop.app.saveWorkspace(remote.store)
        XCTAssertTrue(saved)
        await assertEventually { host.store.document?.dirty == false && remote.store.document?.dirty == false }
        let path = try XCTUnwrap(host.store.document?.path)
        XCTAssertTrue(try String(contentsOfFile: path, encoding: .utf8).contains("Overture"))
    }

    // MARK: Workspace Settings of the show from the other computer

    /// Opens Workspace Settings of `wc` on `page`, as the gear does, read from the engine.
    private func settings(
        _ wc: WorkspaceWindowController, _ page: SettingsPage
    ) async -> WorkspaceSettingsWindowController {
        await wc.showSettings(page: page).value
        return wc.settingsWindow
    }

    /// The lines shown in the settings window that speak of this computer, as if the show were on it.
    private func saysThis(_ sc: WorkspaceSettingsWindowController) -> [String] {
        func lines(_ view: NSView) -> [String] {
            if view.isHidden { return [] }
            return ((view as? NSTextField).map { [$0.stringValue] } ?? []) + view.subviews.flatMap { lines($0) }
        }
        let shown = sc.window?.contentView.map { lines($0) } ?? []
        XCTAssertFalse(shown.isEmpty)
        return shown.filter { line in
            ["this mac", "this computer", "this engine"].contains { line.lowercased().contains($0) }
        }
    }

    /// Types into a field of the settings window; the caret stays in it.
    private func type(_ text: String, _ field: SettingsField, in sc: WorkspaceSettingsWindowController) {
        sc.window?.makeFirstResponder(field)
        field.currentEditor()?.string = text
        sc.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: field))
    }

    /// Return in the field that has the caret, and the engine's answer.
    private func commit(_ sc: WorkspaceSettingsWindowController) async {
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
    }

    private func panicTime(_ wc: WorkspaceWindowController) -> Double? {
        wc.store.model?.settings["panic_duration"]?.doubleValue
    }

    func testSettings1WithViewOnlyTheyAreReadAndNotChanged() async throws {
        let (host, remote) = try await joined()
        let sc = await settings(remote, .general)
        XCTAssertEqual(sc.window?.isVisible, true)
        XCTAssertEqual(Double(sc.panicField.stringValue), panicTime(host))
        XCTAssertFalse(sc.panicField.isEnabled)
        XCTAssertFalse(sc.lockPlayheadCheck.isEnabled)
        XCTAssertEqual(sc.messageLabel.stringValue, loc("collab.settings.locked.edit"))
        for page in SettingsPage.allCases {
            sc.show(page: page)
            XCTAssertEqual(sc.shownPage, page)
            XCTAssertNil(sc.model.message, page.rawValue)
        }
        XCTAssertTrue(laptop.wire.commands.isEmpty)
        sc.show(page: .general)
        try await give(host, edit: true, control: false, seenBy: remote)
        await assertEventually("the open page can be used at once") {
            sc.panicField.isEnabled && sc.lockPlayheadCheck.isEnabled
        }
    }

    func testSettings2WithEditAValueShowsOnBothComputersAndTheDiskIsTheShowComputers() async throws {
        let (host, remote) = try await joined(edit: true)
        let sc = await settings(remote, .general)
        type("7", sc.panicField, in: sc)
        await commit(sc)
        XCTAssertNil(sc.model.message)
        await assertEventually { self.panicTime(host) == 7 && self.panicTime(remote) == 7 }
        XCTAssertEqual(Double(sc.panicField.stringValue), 7)
        XCTAssertEqual(sc.messageLabel.stringValue, "", "nothing on this page is about the disk")
        sc.show(page: .files)
        XCTAssertEqual(sc.messageLabel.stringValue, loc("collab.settings.disk"))
        let off: [NSButton] = [
            sc.autosaveCheck, sc.rotateCheck, sc.copyMediaCheck, sc.revealBackupsButton, sc.importButton,
            sc.exportButton,
        ]
        for button in off { XCTAssertFalse(button.isEnabled, button.title) }
        XCTAssertTrue(sc.lockPlayheadCheck.isEnabled)
        let own = await settings(host, .general)
        XCTAssertTrue(own.autosaveCheck.isEnabled, "the show computer's own page is as ever")
        XCTAssertEqual(own.messageLabel.stringValue, "")
    }

    func testSettings3TheLastOfTwoWhoTypeTheSameSettingStays() async throws {
        let (host, remote) = try await joined(edit: true)
        let here = await settings(remote, .general)
        let there = await settings(host, .general)
        type("5", there.panicField, in: there)
        type("6", here.panicField, in: here)
        await commit(there)
        await assertEventually { self.panicTime(remote) == 5 }
        XCTAssertEqual(here.panicField.currentEditor()?.string, "6", "still being typed")
        await commit(here)
        await assertEventually { self.panicTime(host) == 6 && self.panicTime(remote) == 6 }
    }

    func testSettings4EachUndoesTheirOwnSettings() async throws {
        let (host, remote) = try await joined(edit: true)
        let was = panicTime(host)
        let here = await settings(remote, .general)
        let there = await settings(host, .general)
        type("7", here.panicField, in: here)
        await commit(here)
        type("3", there.goIntervalField, in: there)
        await commit(there)
        let gap = { (wc: WorkspaceWindowController) in wc.store.model?.settings["min_go_interval"]?.doubleValue }
        await assertEventually { gap(remote) == 3 && self.panicTime(host) == 7 }
        await remote.editor.undo()
        await assertEventually { self.panicTime(host) == was && self.panicTime(remote) == was }
        XCTAssertEqual(gap(host), 3)
    }

    func testSettings5ShowModeLocksThemAtOnceWithAValueHalfTyped() async throws {
        let (host, remote) = try await joined(edit: true, control: true)
        let was = panicTime(host)
        let sc = await settings(remote, .general)
        type("8", sc.panicField, in: sc)
        await host.requestShowMode(true)
        await assertEventually { !sc.panicField.isEnabled }
        XCTAssertEqual(Double(sc.panicField.stringValue), was)
        XCTAssertEqual(sc.messageLabel.stringValue, loc("collab.settings.locked.showMode"))
        await host.requestShowMode(false)
        await assertEventually { sc.panicField.isEnabled }
        await sc.edits.answered()
        XCTAssertTrue(laptop.wire.commands.isEmpty, "what was typed is not sent")
        XCTAssertEqual(panicTime(host), was)
    }

    /// The mode and the rights it holds back are told one after the other: whichever comes first, and whichever
    /// goes first, the page is locked and says Show Mode, never that Edit is missing.
    func testSettings5TheReasonIsShowModeWhicheverIsToldFirst() async throws {
        let (_, remote) = try await joined(edit: true, control: true)
        let sc = await settings(remote, .general)
        let mode = { (on: Bool) -> String in
            """
            {"type": "document", "document": {"path": null, "dirty": false, "can_undo": false, "can_redo": false,
            "show_mode": \(on)}}
            """
        }
        let rights = { (held: Bool) -> String in
            let given = held ? #", "given": {"view": true, "edit": true, "control": true}"# : ""
            return """
                {"type": "remote_show", "state": {"host": "Booth", "key": "f0", "address": "127.0.0.1:53100",
                "rights": {"view": true, "edit": \(!held), "control": \(!held)}\(given),
                "link": {"type": "connected"}}}
                """
        }
        // What is told, and whether the page can be used after it.
        let told: [(String, Bool)] = [
            (rights(true), false), (mode(true), false), (mode(false), false), (rights(false), true),
            (mode(true), false), (rights(true), false), (rights(false), false), (mode(false), true),
        ]
        for (step, (message, free)) in told.enumerated() {
            try receive(remote.store, message)
            XCTAssertEqual(sc.panicField.isEnabled, free, "step \(step)")
            let line = free ? "" : loc("collab.settings.locked.showMode")
            XCTAssertEqual(sc.messageLabel.stringValue, line, "step \(step)")
        }
    }

    func testSettings6ALostLinkSendsNothingHalfTypedThenOrLater() async throws {
        let (host, remote) = try await joined(edit: true, control: true)
        let was = panicTime(host)
        let sc = await settings(remote, .general)
        type("8", sc.panicField, in: sc)
        try link(remote, up: false)
        XCTAssertFalse(sc.panicField.isEnabled)
        XCTAssertEqual(Double(sc.panicField.stringValue), was)
        XCTAssertEqual(sc.messageLabel.stringValue, loc("collab.settings.locked.link"))
        try link(remote, up: true)
        XCTAssertTrue(sc.panicField.isEnabled)
        await sc.edits.answered()
        XCTAssertTrue(laptop.wire.commands.isEmpty)
        type("9", sc.panicField, in: sc)
        await commit(sc)
        await assertEventually("typed again it counts") { self.panicTime(host) == 9 }
    }

    /// The patch editor open as the link drops: it locks at once, what is typed is dropped, and it can be used
    /// again when the link is back.
    func testSettings6ALostLinkLocksAnOpenPatchEditorAtOnce() async throws {
        let (_, remote) = try await joined(edit: true, control: true)
        let sc = await settings(remote, .audio)
        await assertEventually("the patches are read") { !sc.model.patches.isEmpty }
        let patch = try XCTUnwrap(sc.model.patches.first)
        let editor = sc.openPatchEditor(patch.id)
        editor.render()
        XCTAssertTrue(editor.nameField.isEnabled)
        XCTAssertTrue(editor.mainField.isEnabled)
        editor.window?.makeFirstResponder(editor.nameField)
        let caret = try XCTUnwrap(editor.nameField.currentEditor() as? NSTextView)
        caret.insertText("Half", replacementRange: NSRange(location: 0, length: 0))
        try link(remote, up: false)
        XCTAssertFalse(editor.nameField.isEnabled)
        XCTAssertFalse(editor.mainField.isEnabled)
        XCTAssertEqual(editor.nameField.stringValue, patch.name)
        try link(remote, up: true)
        XCTAssertTrue(editor.nameField.isEnabled)
        await sc.edits.answered()
        XCTAssertTrue(laptop.wire.commands.isEmpty, "what was typed is not sent")
        editor.close()
    }

    func testSettings7ADevicePageNamesTheShowComputersDevicesAndOffersNone() async throws {
        let (host, remote) = try await joined(edit: true)
        let there = await settings(host, .audio)
        let row = try XCTUnwrap(there.model.patches.first)
        let device = try XCTUnwrap(there.model.deviceName(of: row))
        let here = await settings(remote, .audio)
        await assertEventually { here.patchDevicePopups.first?.titleOfSelectedItem?.contains(device) == true }
        XCTAssertEqual(here.patchDevicePopups.first?.isEnabled, false)
        XCTAssertTrue(here.model.devices.isEmpty, "none of this Mac's")
        XCTAssertEqual(here.messageLabel.stringValue, loc("collab.settings.devices"))
        let renamed = await here.model.renamePatch(row.id, to: "PA")
        XCTAssertTrue(renamed)
        await assertEventually { host.store.model?.patches.first?.raw["name"]?.stringValue == "PA" }

        // MIDI: a device there, another here.
        for (computer, name) in [(booth!, "Booth Desk"), (laptop!, "Laptop Keys")] {
            guard case .success = await computer.engine.request(.midiPlug(name: name, output: true)) else {
                return XCTFail("\(name) could not be plugged in")
            }
        }
        let patch = MidiSettingsPane.patchJSON(name: "Desk", device: "Booth Desk")
        let added = await host.store.send(command: .addMidiPatch(patch, index: 0))
        guard case .success = added else { return XCTFail("\(added)") }
        let pane = here.midiPane
        here.show(page: .midi)
        await assertEventually { pane.devicePopups.first?.titleOfSelectedItem == "Booth Desk" }
        XCTAssertEqual(pane.devicePopups.first?.isEnabled, false)
        pane.addClicked()
        await pane.answered()
        await assertEventually { host.store.model?.midiPatches.count == 2 }
        XCTAssertNil(host.store.model?.midiPatches.last?.raw["device"]?.stringValue)
        XCTAssertNil(remote.store.midiDevices)
        XCTAssertNil(remote.store.inputDevices)
        for page in [SettingsPage.midi, .audio, .video, .videoRouting, .videoDevices] {
            here.show(page: page)
            XCTAssertEqual(saysThis(here), [], page.rawValue)
        }
        await assertEventually("Output Routing is drawn") { here.videoRoutingPane.addPopup.isEnabled }
        XCTAssertFalse(here.videoRoutingPane.displaysButton.isEnabled, "it opens this Mac's displays")
        XCTAssertFalse(
            laptop.wire.sentOn.contains { doc, message in
                if case .request(_, .listDevices) = message { return doc != nil }
                return false
            }, "this Mac's devices are never asked for the show")
    }

    /// The inspector gives no outputs of this Mac's device to the show's patch, and says when the show
    /// computer's is gone.
    func testSettings7TheInspectorTellsOfTheShowComputersDeviceAndNotOfThisOnes() async throws {
        let (host, remote) = try await joined(edit: true)
        host.cueList.selectAsUser([intro])
        remote.cueList.selectAsUser([intro])
        await assertEventually("the inspectors show the cue") {
            host.inspector.cue?.id == self.intro && remote.inspector.cue?.id == self.intro
        }
        for inspector in [host.inspector, remote.inspector] {
            inspector.tabView.selectTabViewItem(withIdentifier: "io")
        }
        let here = remote.inspector.videoIO.outputFormatLabel
        await assertEventually("said where it plays") {
            !host.inspector.videoIO.outputFormatLabel.stringValue.isEmpty
        }
        await assertEventually("read here") { remote.inspector.patchDevices?.isEmpty == false }
        XCTAssertEqual(here.stringValue, "")
        XCTAssertTrue(remote.inspector.deviceChannels.isEmpty)
        let patch = try XCTUnwrap(host.store.model?.patches.first?.id)
        let stored = await host.store.storePatchMapping(patch, PatchMapping(device: "Gone", channels: [0, 1]))
        guard case .success = stored else { return XCTFail("\(stored)") }
        await assertEventually("it is not connected") {
            here.stringValue == loc("inspector.io.outputFormatNotConnected")
        }
    }

    func testSettings8TheShowComputersOwnPagesAreGreyedAndNoPasscodeComes() async throws {
        let (host, remote) = try await joined(edit: true, control: true)
        let passcode = "86420135"
        let command = Command(
            .object([
                "type": .string("add_osc_passcode"), "index": .int(0), "passcode": .string(passcode),
                "rights": .object(["view": .bool(true), "edit": .bool(true), "control": .bool(true)]),
            ]))
        let added = await host.store.send(command: command)
        guard case .success = added else { return XCTFail("\(added)") }
        _ = await host.editor.setCell("name", of: intro, text: "Overture")
        await assertEventually("what came after it") { self.name(self.intro, remote) == "Overture" }
        let here = await settings(remote, .osc)
        for page in SettingsPage.allCases where page.isTheComputers {
            here.show(page: page)
            XCTAssertEqual(here.messageLabel.stringValue, loc("collab.settings.page"), page.rawValue)
            XCTAssertEqual(saysThis(here), [], page.rawValue)
        }
        for label in [here.oscPortStatus, here.oscTextPortStatus, here.oscAddressesLabel] {
            XCTAssertEqual(label.stringValue, "", "nothing is known of OSC there")
        }
        XCTAssertFalse(here.oscEnabledCheck.isEnabled)
        XCTAssertFalse(here.oscAddButton.isEnabled)
        XCTAssertTrue(here.oscCodeFields.isEmpty)
        XCTAssertFalse(here.collaborationPane.shareCheck.isEnabled)
        let settings = remote.store.model.map { String(describing: $0.settings) } ?? ""
        XCTAssertFalse(settings.contains(passcode))
    }

    /// Displays of another computer are known by their names alone; one that is missing is not offered.
    func testARoutesDisplayOnAnotherComputerIsKnownByItsName() throws {
        let entry = { (route: String, name: String, state: String) throws -> RouteEntry in
            try JSONDecoder().decode(
                RouteEntry.self,
                from: Data(
                    """
                    {"route": "\(route)", "mapping": {"display": "", "name": "\(name)", "width": 800,
                    "height": 600}, "state": {"state": "\(state)", "display": ""}}
                    """.utf8))
        }
        let routes = [try entry("r1", "Projector", "shown"), try entry("r2", "Side", "display_missing")]
        let outputs = WorkspaceStore.remoteOutputs(routes: routes, stages: [])
        XCTAssertEqual(outputs.displays.map(\.name), ["Projector"])
        XCTAssertEqual(outputs.route("r1")?.mapping?.display, outputs.displays.first?.id)
        XCTAssertNotEqual(outputs.route("r2")?.mapping?.display, outputs.displays.first?.id)
    }
}

extension EngineClient {
    /// Returns once the engine has answered something asked now: what was sent before has been.
    fileprivate func sendAndWait() async { _ = await send { .request(id: $0, .listDevices) } }
}

/// The picture of a Video cue's file as a computer that joined the show sees it: the real stage host on the show
/// computer makes it.
extension RemoteShowTests {
    private static let movie: ModelID = "00000000-0000-0000-0000-0000000000a1"
    private static let still: ModelID = "00000000-0000-0000-0000-0000000000a2"
    private static let card: ModelID = "00000000-0000-0000-0000-0000000000a3"

    /// The Video show with its media made, open on Booth and joined from Laptop with View alone.
    private func joinedVideo(control: Bool = false) async throws -> (
        host: WorkspaceWindowController, remote: WorkspaceWindowController, media: URL
    ) {
        booth.end()
        booth = try await Computer("Booth", displays: "V1:1920x1080")
        var files: URL?
        let doc = try await booth.engine.open("Video") { folder in
            let media = folder.appendingPathComponent("media", isDirectory: true)
            files = media
            try writeTestMedia(media.appendingPathComponent("clip.mov"), seconds: 4)
            try writeTestMedia(media.appendingPathComponent("still.png"), seconds: 0)
            try writeTestMedia(media.appendingPathComponent("card.jpg"), seconds: 0)
        }
        await assertEventually { self.booth.app.windows[doc]?.store.model != nil }
        let host = try XCTUnwrap(booth.app.windows[doc])
        booth.key = host.window
        let (address, code) = try await booth.share(host)
        await laptop.connect(address, code)
        let remote = try await laptop.remoteWindow()
        if control { try await give(host, edit: false, control: true, seenBy: remote) }
        await assertEventually("the files are read") {
            try? await self.booth.engine.advance(seconds: 0)
            return [Self.movie, Self.still, Self.card].allSatisfy { remote.store.mediaDurations[$0]?.picture != nil }
        }
        return (host, remote, try XCTUnwrap(files))
    }

    /// Selects the cue in the window and opens its Geometry tab.
    private func geometry(_ cue: ModelID, _ wc: WorkspaceWindowController, tab: String = "geometry") async {
        wc.cueList.selectAsUser([cue])
        await assertEventually("the inspector shows the cue") { wc.inspector.cue?.id == cue }
        wc.inspector.tabBar.buttons.first { $0.tabID == tab }?.performClick(nil)
        XCTAssertEqual(wc.inspector.tabView.selectedTabViewItem?.identifier as? String, tab)
    }

    /// The colours of the picture's quarters, each by the card colour it is nearest to: the test card's top left
    /// is red, then green, blue and yellow.
    private func quarters(_ image: NSImage?) throws -> [String] {
        let whole = try XCTUnwrap(image?.cgImage(forProposedRect: nil, context: nil, hints: nil))
        let rep = NSBitmapImageRep(cgImage: whole)
        return [(0.1, 0.1), (0.9, 0.1), (0.1, 0.9), (0.9, 0.9)].map { x, y in
            let at = (Int(x * Double(rep.pixelsWide)), Int(y * Double(rep.pixelsHigh)))
            guard let c = rep.colorAt(x: at.0, y: at.1)?.usingColorSpace(.sRGB) else { return "none" }
            switch (c.redComponent > 0.6, c.greenComponent > 0.6, c.blueComponent > 0.6) {
            case (true, false, false): return "red"
            case (false, true, false): return "green"
            case (false, false, true): return "blue"
            case (true, true, false): return "yellow"
            default: return "other"
            }
        }
    }

    private static let cardQuarters = ["red", "green", "blue", "yellow"]

    /// Flow 1, still image: the outline named by the file first, then the picture where the host has it.
    func testStills1AStillImagesPictureFollowsItsOutlineWhereTheHostHasIt() async throws {
        let (host, remote, _) = try await joinedVideo()
        await geometry(Self.still, remote)
        let preview = remote.inspector.geometry.thumbnail
        XCTAssertNil(preview.image, "first the outline")
        XCTAssertEqual(preview.label, "still.png")
        await assertEventually("the picture") { preview.image != nil }
        XCTAssertEqual(try quarters(preview.image), Self.cardQuarters)
        await geometry(Self.still, host)
        let own = host.inspector.geometry.thumbnail
        await assertEventually("the host's own") { own.image != nil }
        XCTAssertEqual(preview.picture, own.picture)
        XCTAssertEqual(preview.geometry, own.geometry)
        XCTAssertEqual(preview.stage, own.stage)
    }

    /// Flow 2, movie and Fade: the movie's first frame on its own tab, and on that of a Fade aimed at it.
    func testStills2AMovieAndTheFadeAimedAtItShowItsFirstFrame() async throws {
        let (host, remote, _) = try await joinedVideo()
        await geometry(Self.movie, remote)
        await assertEventually("the first frame") { remote.inspector.geometry.thumbnail.image != nil }
        XCTAssertEqual(try quarters(remote.inspector.geometry.thumbnail.image), Self.cardQuarters)
        host.cueList.selectAsUser([Self.movie])
        let made = await host.editor.add(.fade)
        let id = try XCTUnwrap(made)
        await assertEventually("the Fade aims at the movie") {
            remote.store.model?.cue(id)?.raw["kind"]?["target"]?.stringValue == Self.movie.raw
        }
        await geometry(id, remote, tab: "fadeGeometry")
        await assertEventually("on the Fade's tab") { remote.inspector.fadeGeometry.thumbnail.image != nil }
        XCTAssertEqual(try quarters(remote.inspector.fadeGeometry.thumbnail.image), Self.cardQuarters)
    }

    /// Flow 3, playing: the movie plays on the host's stage; its first frame appears here and stays, and the
    /// host's cue plays on.
    func testStills3APlayingMovieShowsItsFirstFrameAndPlaysOn() async throws {
        let (host, remote, _) = try await joinedVideo()
        let started = await host.store.transport(.start(cue: Self.movie))
        guard case .success = started else { return XCTFail("\(started)") }
        try await booth.engine.advance(seconds: 1)
        await geometry(Self.movie, remote)
        let preview = remote.inspector.geometry.thumbnail
        await assertEventually("the first frame") { preview.image != nil }
        let first = preview.image
        try await booth.engine.advance(seconds: 1)
        XCTAssertTrue(preview.image === first, "it stays still")
        XCTAssertEqual(host.store.cueStates[Self.movie]?.state, .running)
    }

    /// Flow 4, stepping quickly: no cue is shown another's picture, and the last one's appears.
    func testStills4SteppingQuicklyNeverShowsAWrongPicture() async throws {
        let (_, remote, _) = try await joinedVideo()
        await geometry(Self.movie, remote)
        let preview = remote.inspector.geometry.thumbnail
        for _ in 0..<16 {
            for cue in [Self.still, Self.card, Self.movie] {
                let before = remote.inspector.remoteStills.count
                remote.cueList.selectAsUser([cue])
                if before == 0 { XCTAssertNil(preview.image, "nothing of the cue before") }
                XCTAssertLessThanOrEqual(remote.inspector.remoteStills.unanswered, RemoteStills.mostUnanswered)
            }
        }
        remote.cueList.selectAsUser([Self.card])
        await assertEventually("the last cue's picture") {
            preview.image != nil && preview.label == "card.jpg"
        }
    }

    /// Flow 5, a narrow window: the preview hides, and shows its picture again once there is room.
    func testStills5ThePictureReturnsWhenANarrowWindowIsWidened() async throws {
        let (_, remote, _) = try await joinedVideo()
        await geometry(Self.still, remote)
        let preview = remote.inspector.geometry.thumbnail
        await assertEventually("the picture") { preview.image != nil }
        let window = try XCTUnwrap(remote.window)
        let wide = window.frame
        // Narrower than the window's least: only the tab is.
        let tab = try XCTUnwrap(remote.inspector.tabView.selectedTabViewItem?.view)
        let size = tab.frame.size
        tab.setFrameSize(NSSize(width: GeometryControls.leftWidth + GeometryControls.middleWidth, height: size.height))
        tab.layoutSubtreeIfNeeded()
        XCTAssertTrue(preview.isHidden)
        tab.setFrameSize(size)
        window.setFrame(wide, display: false)
        window.contentView?.layoutSubtreeIfNeeded()
        tab.layoutSubtreeIfNeeded()
        XCTAssertFalse(preview.isHidden)
        XCTAssertNotNil(preview.image)
        XCTAssertTrue(preview.bounds.contains(preview.stageRect), "not clipped")
    }

    /// Flows 6 and 7, the file on the host: missing, the outline with its name; put back, the picture; replaced
    /// under its name, the new picture once another cue was selected and this one again.
    func testStills6And7AMissingFileIsAnOutlineAndAReplacedOneItsNewPicture() async throws {
        let (_, remote, media) = try await joinedVideo()
        let (file, away) = (media.appendingPathComponent("still.png"), media.appendingPathComponent("away.png"))
        await geometry(Self.still, remote)
        let preview = remote.inspector.geometry.thumbnail
        await assertEventually("the picture") { preview.image != nil }
        try FileManager.default.moveItem(at: file, to: away)
        await assertEventually("it is missing") {
            try? await self.booth.engine.advance(seconds: 0)
            return (remote.store.problems[Self.still] ?? []).contains { $0.type == "media_missing" }
        }
        await assertEventually("the outline") { preview.image == nil && preview.label == "still.png" }
        try FileManager.default.moveItem(at: away, to: file)
        await assertEventually("it is back") {
            try? await self.booth.engine.advance(seconds: 0)
            return preview.image != nil
        }

        remote.cueList.selectAsUser([Self.card])
        let plain = NSImage(size: NSSize(width: 200, height: 100), flipped: false) { rect in
            NSColor.black.setFill()
            rect.fill()
            return true
        }
        let tiff = try XCTUnwrap(plain.tiffRepresentation)
        let png = try XCTUnwrap(NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:]))
        try png.write(to: file, options: .atomic)
        await assertEventually("the host has seen it") {
            try? await self.booth.engine.advance(seconds: 0)
            return remote.store.mediaDurations[Self.still]?.picture?.width != 288
        }
        remote.cueList.selectAsUser([Self.still])
        await assertEventually("the new picture") {
            (try? self.quarters(preview.image)) == Array(repeating: "other", count: 4)
        }
    }

    /// Flow 8, the link drops: the outline and the usual banner, and the picture once it is back.
    func testStills8ALinkDroppedOnTheWayLeavesNoHalfPicture() async throws {
        let (_, remote, _) = try await joinedVideo()
        await geometry(Self.still, remote)
        let preview = remote.inspector.geometry.thumbnail
        await assertEventually("some of it is there") { remote.inspector.remoteStills.arrived > 0 }
        XCTAssertNil(preview.image, "and not all")
        try link(remote, up: false)
        await assertEventually("the banner") { remote.store.isLinkDown && remote.inspector.mediaFrameTask == nil }
        XCTAssertNil(preview.image)
        XCTAssertEqual(preview.label, "still.png")
        try link(remote, up: true)
        await assertEventually("the picture") { preview.image != nil }
        XCTAssertEqual(try quarters(preview.image), Self.cardQuarters)
    }

    /// Flow 9, Show Mode on the host, the inspector in a window of its own as it is hidden otherwise: a cue seen
    /// before keeps its picture, one never seen shows its outline until Show Mode is left.
    func testStills9InShowModeOnlyPicturesAlreadyThereAreShown() async throws {
        let (host, remote, _) = try await joinedVideo()
        remote.popOutInspector(present: false)
        await geometry(Self.still, remote)
        let preview = remote.inspector.geometry.thumbnail
        await assertEventually("the picture") { preview.image != nil }
        _ = await host.store.client.send { .request(id: $0, .setShowMode(on: true)) }
        await assertEventually { remote.store.isShowModeThere }
        remote.cueList.selectAsUser([Self.card])
        await remote.inspector.mediaFrameTask?.value
        XCTAssertNil(preview.image)
        XCTAssertEqual(preview.label, "card.jpg")
        remote.cueList.selectAsUser([Self.still])
        XCTAssertNotNil(preview.image, "seen before")
        remote.cueList.selectAsUser([Self.card])
        _ = await host.store.client.send { .request(id: $0, .setShowMode(on: false)) }
        await assertEventually("the picture made now") { preview.image != nil }
        XCTAssertEqual(try quarters(preview.image), Self.cardQuarters)
    }

    /// Flow 10, a picture on its way: GO and Stop act at once. How long they wait on a slow network is told in
    /// bytes by the Windows app's test of the same engines.
    func testStills10GoAndStopActWithAPictureOnItsWay() async throws {
        let (host, remote, _) = try await joinedVideo(control: true)
        await geometry(Self.still, remote)
        await assertEventually("some of it is there") { remote.inspector.remoteStills.arrived > 0 }
        XCTAssertNil(remote.inspector.geometry.thumbnail.image, "and not all")
        try laptop.pressSpace()
        await assertEventually("GO") { host.store.cueStates.values.contains { $0.state == .running } }
        try laptop.pressEscape()
        try laptop.pressEscape()
        await assertEventually("Stop") {
            try? await self.booth.engine.advance(seconds: 0.1)
            return !host.store.cueStates.values.contains { $0.state == .running }
        }
        await assertEventually("the picture") { remote.inspector.geometry.thumbnail.image != nil }
    }
}
