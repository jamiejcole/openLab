// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import Darwin
import XCTest

@testable import openLab

/// The line in `column` beside each group of workspace controls (the selected cue's, then the whole
/// workspace's) is as tall as the group's rows, and the note after it starts at the group's top.
@MainActor
func assertGroupLines(in grid: NSGridView, column: Int, rowsAbove: Int, line: UInt = #line) throws {
    grid.window?.layoutIfNeeded()
    let actions = OscControlAction.allCases
    for wide in [false, true] {
        let first = try XCTUnwrap(actions.firstIndex { $0.isWorkspaceWide == wide }) + rowsAbove
        let last = try XCTUnwrap(actions.lastIndex { $0.isWorkspaceWide == wide }) + rowsAbove
        let (top, bottom) = try (
            XCTUnwrap(grid.cell(atColumnIndex: 0, rowIndex: first).contentView),
            XCTUnwrap(grid.cell(atColumnIndex: 0, rowIndex: last).contentView)
        )
        let rule = try XCTUnwrap(grid.cell(atColumnIndex: column, rowIndex: first).contentView)
        let note = try XCTUnwrap(grid.cell(atColumnIndex: column + 1, rowIndex: first).contentView)
        func box(_ v: NSView) -> NSRect { v.convert(v.bounds, to: grid) }
        let rows = box(top).union(box(bottom))
        XCTAssertGreaterThanOrEqual(box(rule).height, rows.height, "the line covers its rows", line: line)
        XCTAssertLessThanOrEqual(box(rule).height, rows.height + 24, "and not the next group's", line: line)
        let (noteTop, rowTop) = grid.isFlipped ? (box(note).minY, box(top).minY) : (box(top).maxY, box(note).maxY)
        XCTAssertEqual(noteTop, rowTop, accuracy: 8, "the note starts at the group's top", line: line)
    }
}

/// Workspace Settings, Controls, OSC: an address of the user's own for each workspace action,
/// typed or captured from the next message, against the real engine with the workspace listening on
/// a port of its own (given through the OSC Access page). A console is an `OscTcpClient` on that
/// port. One test per flow of the page.
@MainActor
final class SettingsOscControlsTests: XCTestCase {
    typealias H = CueListHarness
    var engine: TestEngine!
    var port: UInt16 = 0

    override func setUp() async throws {
        port = freeOscPort()
        engine = try await TestEngine.start(osc: true)
    }

    override func tearDown() async throws { engine?.stop() }

    /// Types `text` in `field`, leaves it and waits for the engine's answer.
    private func commit(_ text: String, in field: SettingsField, _ sc: WorkspaceSettingsWindowController) async throws {
        sc.window?.makeFirstResponder(field)
        try XCTUnwrap(field.currentEditor()).string = text
        sc.window?.makeFirstResponder(nil)
        await sc.edits.answered()
    }

    private func field(_ action: OscControlAction, _ sc: WorkspaceSettingsWindowController) throws -> SettingsField {
        try XCTUnwrap(sc.oscControlFields[action])
    }

    private func capture(_ action: OscControlAction, _ sc: WorkspaceSettingsWindowController) throws -> NSButton {
        try XCTUnwrap(sc.oscCaptureButtons[action])
    }

    /// The settings of `store` with the workspace on its own OSC port, shown on the Controls OSC page.
    private func settings(of rig: Rig) async throws -> WorkspaceSettingsWindowController {
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        sc.show(page: .osc)
        try await commit(String(port), in: sc.oscPortField, sc)
        sc.show(page: .oscControls)
        return sc
    }

    /// The thin line beside each group of addresses runs the height of the group's rows.
    func testTheLinesBesideTheOscControlsRunTheHeightOfTheirGroups() async throws {
        let (_, sc) = try await open()
        let button = try capture(.go, sc)
        var above: NSView? = button.superview
        while let v = above, !(v is NSGridView) { above = v.superview }
        try assertGroupLines(in: try XCTUnwrap(above as? NSGridView), column: 3, rowsAbove: 0)
    }

    private func open() async throws -> (Rig, WorkspaceSettingsWindowController) {
        let rig = try await Rig.open("Demo", on: engine)
        return (rig, try await settings(of: rig))
    }

    /// Sends `address` (an int argument that differs each try, as a repeat within 100 ms is
    /// dropped) until the playhead of `rig` leaves the cue it is on: the address fired GO.
    private func assertFiresGo(_ address: String, _ client: OscTcpClient, _ rig: Rig, _ what: String) async {
        let head: () -> ModelID? = { rig.store.playheads[ModelID(H.list)] }
        let before = head()
        var n: Int32 = 0
        await assertEventually(what) {
            n += 1
            client.send(address, int: n)
            try? await rig.advance(0.02)
            return head() != before
        }
    }

    /// The answer `address` gets (its JSON in the text), sent with no argument.
    private func answer(_ address: String, _ client: OscTcpClient) -> String {
        client.send(address)
        return client.reply() ?? ""
    }

    private static func view(_ id: String, in root: NSView) -> NSView? {
        if root.accessibilityIdentifier() == id { return root }
        for sub in root.subviews { if let found = view(id, in: sub) { return found } }
        return nil
    }

    /// Checklist 1: the Controls category's page bar has an OSC page after Keyboard, with a row
    /// per action (an empty address field and a Capture box), the line saying OSC must be allowed
    /// on the OSC Access page, and a button that goes there.
    func testTheOscPageListsEveryActionWithAnEmptyFieldACaptureBoxAndTheWayToOscAccess() async throws {
        let (_, sc) = try await open()
        sc.show(page: .keys)
        XCTAssertEqual(
            (0..<sc.pageBar.segmentCount).compactMap { sc.pageBar.label(forSegment: $0) },
            [
                loc(SettingsPage.keys.titleKey), loc(SettingsPage.oscControls.titleKey),
                loc(SettingsPage.midiControls.titleKey),
            ])
        sc.pageBar.selectedSegment = 1
        _ = sc.pageBar.target?.perform(sc.pageBar.action, with: sc.pageBar)
        XCTAssertEqual(sc.shownPage, .oscControls)
        XCTAssertEqual(Set(sc.oscControlFields.keys), Set(OscControlAction.allCases))
        for action in OscControlAction.allCases {
            let field = try field(action, sc)
            XCTAssertEqual(field.stringValue, "", "\(action) starts empty")
            XCTAssertTrue(field.isEnabled && field.isEditable)
            let button = try capture(action, sc)
            XCTAssertEqual(button.state, .off)
            XCTAssertEqual(button.title, loc("settings.oscControls.capture"))
            XCTAssertFalse(field.isHiddenOrHasHiddenAncestor)
        }
        let page = try XCTUnwrap(sc.tabs.selectedTabViewItem?.view)
        let access = String(format: loc("settings.oscControls.access"), loc("settings.osc.enabled"))
        XCTAssertNotNil(WorkspaceSettingsTests.find(access, in: page), "the line names the OSC Access switch")
        let button = try XCTUnwrap(Self.view(AX.settingsOscControlsToAccess, in: page) as? NSButton)
        button.performClick(nil)
        XCTAssertEqual(sc.shownPage, .osc, "the button goes to the OSC Access page")
        XCTAssertEqual(sc.oscEnabledCheck.state, .on)
    }

    /// Checklist 2: an address typed in the GO field is kept; one empty after trimming, without its
    /// slash, with a space or an OSC pattern character, or over 255 bytes is refused with the
    /// reason and the field shows what the workspace keeps; an OSC message to the kept address
    /// fires GO as /go does (the playhead cue starts and the playhead moves on).
    func testAnAddressTypedForGoIsKeptABadOneIsRefusedWithItsReasonAndTheAddressFiresGo() async throws {
        let (rig, sc) = try await open()
        let go = try field(.go, sc)
        let long = "/" + String(repeating: "x", count: 255)
        for bad in ["   ", "my/go", "/my go", "/a#b", "/a*", "/a,b", "/a?", "/a[1]", "/a{b}", long] {
            try await commit(bad, in: go, sc)
            let lead = String(format: loc("settings.oscControls.refused"), bad.trimmingCharacters(in: .whitespaces), "")
            XCTAssertTrue(
                sc.messageLabel.stringValue.hasPrefix(lead.trimmingCharacters(in: .whitespaces)),
                "\(bad): \(sc.messageLabel.stringValue)")
            XCTAssertGreaterThan(sc.messageLabel.stringValue.count, 40, "\(bad): the reason is in words")
            XCTAssertEqual(go.stringValue, "", "\(bad): the field shows what the workspace keeps")
        }
        XCTAssertNil(sc.model.oscControl(.go))
        try await commit("  /my/go ", in: go, sc)
        XCTAssertEqual(sc.messageLabel.stringValue, "", "kept")
        XCTAssertEqual(go.stringValue, "/my/go")
        XCTAssertEqual(sc.model.oscControl(.go), "/my/go")

        let client = try XCTUnwrap(OscTcpClient(port: port))
        XCTAssertEqual(rig.store.playheads[ModelID(H.list)], H.intro)
        await assertFiresGo("/my/go", client, rig, "the address fired GO")
        XCTAssertEqual(rig.store.playheads[ModelID(H.list)], H.fade, "the playhead moved on, as /go moves it")
    }

    /// Checklist 3: Capture on Panic All, a device sends /btn/7: the field fills with it, Capture
    /// is off again, and the next message changes nothing. Capture again, then Esc, or the page
    /// left: the wait ends and no message changes the field.
    func testCaptureFillsTheFieldFromOneMessageAndEscOrLeavingThePageCancelsIt() async throws {
        let (rig, sc) = try await open()
        let panic = try field(.panicAll, sc)
        let button = try capture(.panicAll, sc)
        let client = try XCTUnwrap(OscTcpClient(port: port))
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        let width = panic.frame.width
        button.performClick(nil)
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(panic.frame.width, width, "the fields keep their width")
        XCTAssertEqual(button.state, .on)
        XCTAssertEqual(button.title, loc("settings.oscControls.waiting"))
        var n: Int32 = 0
        await assertEventually("the field fills with the message's address") {
            n += 1
            client.send("/btn/7", int: n)
            try? await rig.advance(0.02)
            return panic.stringValue == "/btn/7" && sc.model.oscControl(.panicAll) == "/btn/7"
        }
        XCTAssertEqual(button.state, .off, "Capture ticks itself off")
        XCTAssertEqual(button.title, loc("settings.oscControls.capture"))
        await assertEventually("the engine's wait is over") { rig.store.document?.oscCapture == nil }
        for i in 0..<5 {
            client.send("/btn/8", int: Int32(i))
            try await rig.advance(0.02)
        }
        XCTAssertEqual(panic.stringValue, "/btn/7", "a second message does not change the field")
        XCTAssertEqual(sc.model.oscControl(.panicAll), "/btn/7")

        // Esc ends the wait.
        button.performClick(nil)
        await assertEventually("the engine waits") { rig.store.document?.oscCapture != nil }
        sc.window?.cancelOperation(nil)
        XCTAssertEqual(button.state, .off, "Esc ends the wait")
        await assertEventually("the engine's wait is over") { rig.store.document?.oscCapture == nil }
        for i in 0..<5 {
            client.send("/btn/9", int: Int32(i))
            try await rig.advance(0.02)
        }
        XCTAssertEqual(panic.stringValue, "/btn/7", "after Esc the field is unchanged")

        // Leaving the page ends it too.
        button.performClick(nil)
        await assertEventually("the engine waits") { rig.store.document?.oscCapture != nil }
        sc.show(page: .keys)
        XCTAssertEqual(button.state, .off, "leaving the page ends the wait")
        await assertEventually("the engine's wait is over") { rig.store.document?.oscCapture == nil }
        for i in 0..<5 {
            client.send("/btn/10", int: Int32(i))
            try await rig.advance(0.02)
        }
        sc.show(page: .oscControls)
        XCTAssertEqual(panic.stringValue, "/btn/7", "after leaving the page the field is unchanged")
        XCTAssertEqual(sc.model.oscControl(.panicAll), "/btn/7")
    }

    /// A capture wait is on and the operator enters Show Mode, then a console sends GO: the GO fires
    /// and the field is unchanged. The app ends the wait before it enters Show Mode, so the engine's
    /// OSC side has dropped the wait before the show runs.
    func testAWaitIsOnTheOperatorEntersShowModeThenAnOscGoFiresAndTheFieldIsUnchanged() async throws {
        let rig = try await Rig.open("Demo", on: engine)
        let wc = WorkspaceWindowController(store: rig.store)
        await wc.showSettings().value
        let sc = wc.settingsWindow
        addTeardownBlock { @MainActor in
            sc.close()
            wc.close()
        }
        sc.show(page: .osc)
        try await commit(String(port), in: sc.oscPortField, sc)
        sc.show(page: .oscControls)
        let go = try field(.go, sc)
        let button = try capture(.go, sc)
        let client = try XCTUnwrap(OscTcpClient(port: port))
        button.performClick(nil)
        await assertEventually("the engine waits") { rig.store.document?.oscCapture != nil }
        // Whether the engine had the wait ended while still in Edit Mode.
        var endedFirst = false
        let watch = rig.store.$document.sink { doc in
            if let doc, doc.oscCapture == nil, !doc.showMode { endedFirst = true }
        }
        defer { watch.cancel() }
        await wc.requestShowMode(true)
        await assertEventually("the engine is in Show Mode") {
            try? await rig.advance(0.02)
            return rig.store.document?.showMode == true
        }
        XCTAssertTrue(endedFirst, "the wait ended before Show Mode began")
        XCTAssertEqual(button.state, .off)
        await assertFiresGo("/go", client, rig, "the GO fired")
        XCTAssertEqual(go.stringValue, "", "the field is unchanged")
        XCTAssertNil(sc.model.oscControl(.go))
    }

    /// A wait is on, the operator enters Show Mode and at once leaves it: the "on" held back while the
    /// wait ends is not sent after the "off", so the engine and the window end in Edit Mode.
    func testAWaitIsOnTheOperatorEntersAndAtOnceLeavesShowModeAndEndsInEditMode() async throws {
        let rig = try await Rig.open("Demo", on: engine)
        let wc = WorkspaceWindowController(store: rig.store)
        await wc.showSettings().value
        let sc = wc.settingsWindow
        addTeardownBlock { @MainActor in
            sc.close()
            wc.close()
        }
        sc.show(page: .osc)
        try await commit(String(port), in: sc.oscPortField, sc)
        sc.show(page: .oscControls)
        try capture(.go, sc).performClick(nil)
        await assertEventually("the engine waits") { rig.store.document?.oscCapture != nil }
        let entering = rig.store.setShowMode(true)
        // Let the entering send reach its wait for the capture to end, then leave.
        for _ in 0..<5 { await Task.yield() }
        let leaving = rig.store.setShowMode(false)
        _ = await entering.value
        _ = await leaving.value
        await rig.sync()
        try await rig.advance(0.1)
        await assertEventually("the engine is in Edit Mode") { rig.store.document?.showMode == false }
        XCTAssertFalse(rig.store.showMode)
        XCTAssertFalse(wc.isShowMode, "the window is in Edit Mode")
    }

    /// Checklist 4: the address of another action is refused naming that action; the first keeps it.
    func testAnAddressAnotherActionHasIsRefusedNamingThatAction() async throws {
        let (_, sc) = try await open()
        try await commit("/my/go", in: try field(.go, sc), sc)
        let panic = try field(.panicAll, sc)
        try await commit("/my/go", in: panic, sc)
        let message = sc.messageLabel.stringValue
        XCTAssertTrue(message.contains("/my/go") && message.contains("GO address"), message)
        XCTAssertEqual(panic.stringValue, "", "the second is not kept")
        XCTAssertEqual(try field(.go, sc).stringValue, "/my/go", "the first keeps it")
        XCTAssertNil(sc.model.oscControl(.panicAll))
        XCTAssertEqual(sc.model.oscControl(.go), "/my/go")
    }

    /// Checklist 5: an address of the OSC dictionary (/go for Panic All) is refused as taken by it.
    func testAnAddressOfTheOscDictionaryIsRefusedAsTakenByIt() async throws {
        let (_, sc) = try await open()
        let panic = try field(.panicAll, sc)
        for taken in ["/go", "/cue/1/start", "/workspace/x/my"] {
            try await commit(taken, in: panic, sc)
            let message = sc.messageLabel.stringValue
            XCTAssertTrue(message.contains("OSC dictionary"), "\(taken): \(message)")
            XCTAssertEqual(panic.stringValue, "", taken)
        }
        XCTAssertNil(sc.model.oscControl(.panicAll))
    }

    /// Checklist 6: OSC control off, or No Passcode without Control: a custom address is denied as
    /// /go is; on again (or with Control back) it fires.
    func testACustomAddressIsDeniedAsTheDictionaryOneIsWithAccessOffOrNoControlRight() async throws {
        let (rig, sc) = try await open()
        try await commit("/my/go", in: try field(.go, sc), sc)
        let client = try XCTUnwrap(OscTcpClient(port: port))
        await assertFiresGo("/my/go", client, rig, "it fires with access on")
        sc.show(page: .osc)
        sc.oscEnabledCheck.performClick(nil)
        await assertEventually("denied with OSC control off") {
            try? await rig.advance(0.02)
            return self.answer("/my/go", client).contains("\"status\":\"denied\"")
        }
        XCTAssertTrue(answer("/go", client).contains("\"status\":\"denied\""), "as /go is")
        sc.oscEnabledCheck.performClick(nil)
        await assertEventually { rig.store.isOn(.oscEnabled) == true }
        await assertFiresGo("/my/go", client, rig, "on again: it fires")

        // No Passcode without Control.
        let control = try XCTUnwrap(sc.oscNoneRights.last)
        XCTAssertEqual(control.state, .on)
        control.performClick(nil)
        await sc.edits.answered()
        await assertEventually("denied without the Control right") {
            try? await rig.advance(0.02)
            return self.answer("/my/go", client).contains("\"status\":\"denied\"")
        }
        XCTAssertTrue(answer("/go", client).contains("\"status\":\"denied\""), "as /go is")
        control.performClick(nil)
        await sc.edits.answered()
        await assertFiresGo("/my/go", client, rig, "with Control back it fires")
    }

    /// Checklist 7: saved and reopened, the page has the same addresses and they fire; a show file
    /// with a bad address (a hand edit) opens with a warning and without it, the good ones kept.
    func testAddressesAreSavedAndFireWhenReopenedAndABadOneInTheFileIsDroppedWithAWarning() async throws {
        let (rig, sc) = try await open()
        try await commit("/my/go", in: try field(.go, sc), sc)
        try await commit("/stop/all", in: try field(.panicAll, sc), sc)
        let path = engine.folder.appendingPathComponent("osc-controls-\(UUID().uuidString).openlab").path
        guard case .success = await rig.store.saveAs(path: path) else { return XCTFail("save") }
        await assertEventually("saved") { rig.store.document?.dirty == false }
        sc.close()
        let closed = await rig.testEngine.app.send({ .close(id: $0, doc: rig.doc, discardChanges: false) })
        guard case .success = closed else { return XCTFail("close: \(closed)") }
        // Asked by UDP: a TCP connect in a loop can wait on a listener that is closing.
        await assertEventually("closing the workspace closes its port") {
            try? await self.engine.advance(seconds: 0.02)
            guard let fd = boundSocket(SOCK_DGRAM, self.port, address: "127.0.0.1") else { return false }
            close(fd)
            return true
        }
        let doc = try await engine.open(path: path)
        let reopened = Rig(engine: engine, workspace: doc)
        guard await reopened.connect() else { return XCTFail("reconnect") }
        await assertEventually { reopened.store.model != nil }
        let again = WorkspaceSettingsWindowController(store: reopened.store)
        addTeardownBlock { @MainActor in again.close() }
        await again.present().value
        again.show(page: .oscControls)
        XCTAssertEqual(try field(.go, again).stringValue, "/my/go")
        XCTAssertEqual(try field(.panicAll, again).stringValue, "/stop/all")
        let client = try XCTUnwrap(OscTcpClient(port: port), "the reopened workspace listens on its port")
        await assertFiresGo("/my/go", client, reopened, "the reopened address fires")
        again.close()

        // A hand-edited file: one good address, one without its slash, one of the dictionary.
        let edited = try await Rig.open("Demo", on: engine) { folder in
            let url = folder.appendingPathComponent("Demo.openlab")
            var show = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
            var workspace = try XCTUnwrap(show["workspace"] as? [String: Any])
            var settings = try XCTUnwrap(workspace["settings"] as? [String: Any])
            settings["osc_controls"] = ["go": "/hand/go", "panic_all": "no-slash", "pause_all": "/go"]
            workspace["settings"] = settings
            show["workspace"] = workspace
            try JSONSerialization.data(withJSONObject: show).write(to: url)
        }
        await assertEventually { edited.store.model != nil }
        let warnings = edited.store.warnings.filter { $0.json["code"]?.stringValue == "load_repair" }
            .compactMap { $0.json["message"]?.stringValue }
        XCTAssertEqual(
            warnings.filter { $0.contains("custom OSC address") }.count, 2,
            "one warning per dropped address: \(warnings)")
        let page = WorkspaceSettingsWindowController(store: edited.store)
        addTeardownBlock { @MainActor in page.close() }
        await page.present().value
        page.show(page: .oscControls)
        XCTAssertEqual(try field(.go, page).stringValue, "/hand/go")
        XCTAssertEqual(try field(.panicAll, page).stringValue, "")
        XCTAssertEqual(try field(.pauseAll, page).stringValue, "")
    }

    /// Checklist 8: an address changed, then undone: the page shows the old one, which answers
    /// again, and the new one no longer does.
    func testAnUndoneEditShowsTheOldAddressWhichAnswersAgain() async throws {
        let (rig, sc) = try await open()
        let go = try field(.go, sc)
        try await commit("/my/go", in: go, sc)
        try await commit("/my/go2", in: go, sc)
        let client = try XCTUnwrap(OscTcpClient(port: port))
        await assertFiresGo("/my/go2", client, rig, "the new address fires")
        guard case .success = await rig.store.undo() else { return XCTFail("undo") }
        await assertEventually("the page shows the old address") { go.stringValue == "/my/go" }
        await assertEventually("the new address no longer answers") {
            try? await rig.advance(0.02)
            return self.answer("/my/go2", client).contains("\"status\":\"error\"")
        }
        await assertFiresGo("/my/go", client, rig, "the old address answers again")
    }

    /// Checklist 9: in Show Mode the page opens as the Keyboard page does, and an address fires its
    /// action as a dictionary one does.
    func testInShowModeThePageOpensAndAnAddressFires() async throws {
        let rig = try await Rig.open("Demo", on: engine)
        let wc = WorkspaceWindowController(store: rig.store)
        addTeardownBlock { @MainActor in wc.settingsWindow.close() }
        let sc = wc.settingsWindow
        await wc.showSettings(page: .osc).value
        try await commit(String(port), in: sc.oscPortField, sc)
        sc.show(page: .oscControls)
        try await commit("/my/go", in: try field(.go, sc), sc)
        sc.close()
        wc.setShowMode(true)
        await assertEventually("Show Mode") { rig.store.document?.showMode == true }
        await wc.showSettings(page: .keys).value
        XCTAssertEqual(sc.shownPage, .keys)
        await wc.showSettings(page: .oscControls).value
        XCTAssertTrue(sc.window?.isVisible == true)
        XCTAssertEqual(sc.shownPage, .oscControls, "reachable as the Keyboard page is")
        XCTAssertEqual(try field(.go, sc).stringValue, "/my/go")
        XCTAssertTrue(try field(.go, sc).isEnabled, "an address can still be typed")
        XCTAssertFalse(try capture(.go, sc).isEnabled, "no Capture in a show: it would take the console's GO")
        let client = try XCTUnwrap(OscTcpClient(port: port))
        await assertFiresGo("/my/go", client, rig, "the address fires in Show Mode")
    }
}
