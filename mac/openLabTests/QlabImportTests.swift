// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// New Workspace from QLab File: the unsupported-cues step's buttons, the outputs step's pre-fill,
/// a refused file's alert, and one real-engine import of a QLab-saved workspace.
@MainActor
final class QlabImportTests: XCTestCase {
    private var engine: TestEngine?
    private var app: AppController?
    private var alerts: ScriptedAlerts?

    override func tearDown() async throws {
        app?.closeAllWindows()
        app = nil
        engine?.stop()
        engine = nil
    }

    // MARK: Helpers

    private func unsupported(_ id: String, _ number: String = "1") -> String {
        """
        {"qlab_id":"\(id)","number":"\(number)","name":"cue \(id)","qlab_type":"Light","reason":"cue_type"}
        """
    }

    private func patch(_ id: String, name: String, outputs: Int = 2, system: Bool = false) -> String {
        """
        {"qlab_id":"\(id)","name":"\(name)","outputs":\(outputs),"system":\(system),"device_uid":"u","device_name":"\(name)","device_outputs":\(outputs)}
        """
    }

    private func report(
        unsupported: [String] = [], patches: [String] = [], outputs: [String] = [], notes: [String] = [],
        cues: Int = 10
    ) throws -> QlabReport {
        let json = """
            {"workspace_name":"Show","qlab_version":"5.0","cue_count":\(cues),"unsupported":[\(unsupported.joined(separator: ","))],
             "notes":[\(notes.joined(separator: ","))],"audio_patches":[\(patches.joined(separator: ","))],"video_outputs":[\(outputs.joined(separator: ","))],"stages":[]}
            """
        return try JSONDecoder().decode(QlabReport.self, from: Data(json.utf8))
    }

    private func device(_ name: String, channels: Int = 2) -> DeviceEntry {
        let json = """
            {"name":"\(name)","output_channels":\(channels),"is_default":false,"buffer_frames":512}
            """
        return try! JSONDecoder().decode(DeviceEntry.self, from: Data(json.utf8))
    }

    private func find(_ id: String, in view: NSView?) -> NSView? {
        guard let view else { return nil }
        if view.accessibilityIdentifier() == id { return view }
        for s in view.subviews { if let hit = find(id, in: s) { return hit } }
        return nil
    }

    // MARK: Unsupported-cues step

    func testAllDeleteIsDeleteAllWithOtherCuesDelete() throws {
        let r = try report(unsupported: [unsupported("a"), unsupported("b", "2")])
        let choices = QlabUnsupportedChoices(rows: r.unsupported)
        XCTAssertEqual(choices.primary, .deleteAll)
        XCTAssertEqual(choices.secondary, .leaveAll)
        let req = choices.request(pressing: choices.primary)
        XCTAssertEqual(req.other, .delete)
        XCTAssertTrue(req.cues.isEmpty)
    }

    func testAllPlaceholderSendsOtherCuesPlaceholder() throws {
        let r = try report(unsupported: [unsupported("a"), unsupported("b", "2")])
        var choices = QlabUnsupportedChoices(rows: r.unsupported)
        for row in r.unsupported { choices.set(.placeholder, for: row) }
        XCTAssertEqual(choices.primary, .leaveAll)
        let req = choices.request(pressing: choices.primary)
        XCTAssertEqual(req.other, .placeholder)
        XCTAssertTrue(req.cues.isEmpty)
    }

    func testMixedRowsReadContinueAndSendAPerCueList() throws {
        let r = try report(unsupported: [unsupported("a"), unsupported("b", "2"), unsupported("c", "3")])
        var choices = QlabUnsupportedChoices(rows: r.unsupported)
        choices.set(.placeholder, for: r.unsupported[1])
        XCTAssertEqual(choices.primary, .proceed)
        XCTAssertNil(choices.secondary)
        let req = choices.request(pressing: .proceed)
        XCTAssertEqual(req.other, .delete)
        XCTAssertEqual(req.cues, [QlabCueChoice(qlabId: "b", action: .placeholder)])
        let counts = choices.counts(pressing: .proceed)
        XCTAssertEqual(counts.deleted, 2)
        XCTAssertEqual(counts.placeholders, 1)
    }

    /// A cart is a cue list, not a cue: the notes' counts leave it out.
    func testTheNotesCountsLeaveOutCarts() throws {
        let cart = """
            {"qlab_id":"k","number":"","name":"Cart","qlab_type":"Cart","reason":"cart"}
            """
        let r = try report(unsupported: [unsupported("a"), cart], cues: 10)
        let choices = QlabUnsupportedChoices(rows: r.unsupported)
        let counts = choices.counts(pressing: .deleteAll)
        XCTAssertEqual(counts.deleted, 1)
        XCTAssertEqual(counts.placeholders, 0)
        XCTAssertEqual(choices.converted(of: Int(r.cueCount)), 9)
    }

    /// The window's own buttons follow the rows: Delete All (default) with Leave All beside it, then
    /// Continue alone once a row differs; Cancel hands back nothing.
    func testTheStepsButtonsFollowTheRows() throws {
        let r = try report(unsupported: [unsupported("a"), unsupported("b", "2")])
        let c = QlabImportController(report: r, devices: [], displays: [])
        XCTAssertEqual(c.step, .unsupported)
        XCTAssertEqual(c.primaryButton.title, loc("qlab.unsupported.deleteAll"))
        XCTAssertEqual(c.secondaryButton.title, loc("qlab.unsupported.leaveAll"))
        XCTAssertEqual(c.primaryButton.keyEquivalent, "\r")
        XCTAssertEqual(c.headingText, String(format: loc("qlab.unsupported.heading"), 2))
        c.window.contentView?.layoutSubtreeIfNeeded()
        let pop = try XCTUnwrap(find("qlab-unsupported-action-1", in: c.window.contentView) as? NSPopUpButton)
        pop.selectItem(at: 1)
        _ = pop.target?.perform(pop.action, with: pop)
        XCTAssertEqual(c.primaryButton.title, loc("qlab.unsupported.continue"))
        XCTAssertTrue(c.secondaryButton.isHidden)
        c.primaryButton.performClick(nil)
        XCTAssertEqual(c.step, .outputs)
        XCTAssertTrue(c.createButton.keyEquivalent == "\r")
        c.createButton.performClick(nil)
        let choice = try XCTUnwrap(c.result)
        // A tie goes to the placeholder, the choice that loses nothing.
        XCTAssertEqual(choice.cues, [QlabCueChoice(qlabId: "a", action: .delete)])
        XCTAssertEqual(choice.otherCues, .placeholder)
        XCTAssertEqual(choice.converted, 8)
        XCTAssertEqual(choice.deleted, 1)
        XCTAssertEqual(choice.placeholders, 1)
    }

    /// Every cell's text and pop-up sits in the middle of its row, not at its top (owner, 2026-11-26).
    func testTheStepsTablesCentreEachCellInItsRow() throws {
        let c = QlabImportController(
            report: try report(unsupported: [unsupported("a"), unsupported("b", "2")]), devices: [], displays: [])
        c.window.contentView?.layoutSubtreeIfNeeded()
        let table = try XCTUnwrap(find("qlab-unsupported-table", in: c.window.contentView) as? NSTableView)
        table.layoutSubtreeIfNeeded()
        var checked = 0
        for row in 0..<table.numberOfRows {
            let rowMid = table.rect(ofRow: row).midY
            for column in 0..<table.numberOfColumns {
                let cell = try XCTUnwrap(table.view(atColumn: column, row: row, makeIfNecessary: true))
                cell.layoutSubtreeIfNeeded()
                // The label or pop-up itself: its own height (a label stretched to the row's height
                // draws its text at the top), in the middle of the row.
                for content in [cell] + cell.subviews where content is NSTextField || content is NSPopUpButton {
                    let frame = table.convert(content.frame, from: content.superview)
                    XCTAssertLessThanOrEqual(
                        frame.height, content.fittingSize.height + 1, "row \(row) column \(column) keeps its height")
                    XCTAssertEqual(frame.midY, rowMid, accuracy: 1, "row \(row) column \(column) is centred")
                    checked += 1
                }
            }
        }
        XCTAssertEqual(checked, table.numberOfRows * table.numberOfColumns)
    }

    func testWithNothingUnsupportedTheOutputsStepComesFirst() throws {
        let c = QlabImportController(report: try report(), devices: [], displays: [])
        XCTAssertEqual(c.step, .outputs)
        XCTAssertTrue(c.createButton.keyEquivalent == "\r")
        XCTAssertFalse(c.backButton.isEnabled)
    }

    // MARK: Outputs step

    func testOutputsPrefillMatchesAndLeavesAnUnknownDeviceUnmapped() throws {
        let r = try report(
            patches: [patch("p1", name: "Built-in Output"), patch("p2", name: "Studio Interface", outputs: 8)],
            outputs: [
                #"{"qlab_id":"v1","name":"Screen 1","screen":"Studio Display","width":1920,"height":1080}"#,
                #"{"qlab_id":"v2","name":"Screen 2","screen":"Gone Display","width":1280,"height":720}"#,
            ])
        let displays = [StageDisplay(id: "D1", name: "Studio Display", width: 2560, height: 1440)]
        let outputs = QlabOutputChoices(report: r, devices: [device("Built-in Output")], displays: displays)
        XCTAssertEqual(outputs.audio[0].choice, .device("Built-in Output"))
        XCTAssertEqual(outputs.tag(audio: outputs.audio[0]), .matched)
        XCTAssertEqual(outputs.audio[1].choice, QlabAudioChoice.none)
        XCTAssertEqual(outputs.tag(audio: outputs.audio[1]), .notFound)
        XCTAssertEqual(outputs.video[0].choice, "D1")
        XCTAssertEqual(outputs.tag(video: outputs.video[0]), .matched)
        XCTAssertNil(outputs.video[1].choice)
        XCTAssertEqual(outputs.tag(video: outputs.video[1]), .notFound)
        XCTAssertEqual(
            outputs.audioRequest,
            [
                QlabPatchChoice(qlabId: "p1", mapping: PatchMapping(device: "Built-in Output", channels: [0, 1])),
                QlabPatchChoice(qlabId: "p2", mapping: nil),
            ])
        XCTAssertEqual(
            outputs.videoRequest,
            [QlabOutputChoice(qlabId: "v1", display: "D1"), QlabOutputChoice(qlabId: "v2", display: nil)])
    }

    /// A patch with more outputs than its device has maps the first ones only.
    func testAPatchWiderThanItsDeviceMapsTheChannelsTheDeviceHas() throws {
        let r = try report(patches: [patch("p", name: "Small", outputs: 8)])
        let outputs = QlabOutputChoices(report: r, devices: [device("Small", channels: 2)], displays: [])
        XCTAssertEqual(outputs.audioRequest.first?.mapping?.channels, [0, 1])
    }

    /// #838 I3: Video Output 1 shows Not mapped with the orange "Device not found"; choosing a display
    /// turns its Match cell to the green "Matched"; Not mapped again brings the orange text back.
    func testI3ChoosingAnOutputTurnsItsMatchCellGreen() throws {
        let r = try report(outputs: [
            #"{"qlab_id":"v1","name":"Video Output 1","screen":"Gone Display","width":1920,"height":1080}"#
        ])
        let displays = [StageDisplay(id: "D1", name: "Studio Display", width: 2560, height: 1440)]
        let c = QlabImportController(report: r, devices: [], displays: displays)
        c.window.contentView?.layoutSubtreeIfNeeded()
        let table = try XCTUnwrap(find("qlab-outputs-table", in: c.window.contentView) as? NSTableView)
        func match() throws -> NSTextField {
            let cell = try XCTUnwrap(table.view(atColumn: 4, row: 0, makeIfNecessary: true))
            return try XCTUnwrap(cell.subviews.compactMap { $0 as? NSTextField }.first)
        }
        XCTAssertEqual(try match().stringValue, loc("qlab.tag.notFound"))
        XCTAssertEqual(try match().textColor, .systemOrange)
        func choose(_ title: String) throws {
            let cell = try XCTUnwrap(table.view(atColumn: 3, row: 0, makeIfNecessary: true))
            let pop = try XCTUnwrap(cell.subviews.compactMap { $0 as? NSPopUpButton }.first)
            pop.selectItem(withTitle: title)
            _ = pop.target?.perform(pop.action, with: pop)
        }
        try choose("Studio Display")
        XCTAssertEqual(try match().stringValue, loc("qlab.tag.matched"))
        XCTAssertEqual(try match().textColor, .systemGreen)
        try choose(loc("qlab.outputs.notMapped"))
        XCTAssertEqual(try match().stringValue, loc("qlab.tag.notFound"))
        XCTAssertEqual(try match().textColor, .systemOrange)
    }

    /// #838 I4: the outputs table has a Type column saying Audio or Video for each row, and the device
    /// column is headed "openLab Output".
    func testI4TheOutputsTableHasATypeColumnAndAnOpenLabOutputHeading() throws {
        let r = try report(
            patches: [patch("p1", name: "Main")],
            outputs: [#"{"qlab_id":"v1","name":"Screen","screen":"","width":1920,"height":1080}"#])
        let c = QlabImportController(report: r, devices: [device("Main")], displays: [])
        c.window.contentView?.layoutSubtreeIfNeeded()
        let table = try XCTUnwrap(find("qlab-outputs-table", in: c.window.contentView) as? NSTableView)
        XCTAssertEqual(table.tableColumns.map(\.title), ["QLab output", "Type", "Size", "openLab Output", "Match"])
        let typeColumn = try XCTUnwrap(table.tableColumns.firstIndex { $0.title == "Type" })
        func text(_ row: Int) throws -> String {
            let cell = try XCTUnwrap(table.view(atColumn: typeColumn, row: row, makeIfNecessary: true))
            return try XCTUnwrap(cell.subviews.compactMap { $0 as? NSTextField }.first).stringValue
        }
        XCTAssertEqual(try text(0), "Audio")
        XCTAssertEqual(try text(1), "Video")
    }

    // MARK: Through the app

    private func startApp() async throws -> AppController {
        let engine = try await TestEngine.start()
        self.engine = engine
        let url = engine.infoURL
        let session = EngineSession(
            transport: WebSocketTransport(), infoProvider: { EngineConnectionInfo.load(from: url) },
            scheduler: ManualScheduler())
        let app = AppController(session: session, scheduler: ManualScheduler())
        let alerts = ScriptedAlerts()
        app.alerts = alerts
        self.alerts = alerts
        self.app = app
        session.start()
        await assertEventually { session.appClient.state == .connected }
        return app
    }

    func testAFileThatIsNotAQlabWorkspaceShowsAnAlert() async throws {
        let app = try await startApp()
        let file = try XCTUnwrap(engine).folder.appendingPathComponent("plain.qlab5")
        try Data("not a property list".utf8).write(to: file)
        app.pickQlabURL = { file }
        var asked = false
        app.chooseQlabImport = { _, _, _ in
            asked = true
            return nil
        }
        await app.newWorkspaceFromQlab()
        XCTAssertEqual(try XCTUnwrap(alerts).errors, [loc("qlab.error.notQlab")])
        XCTAssertFalse(asked)
        XCTAssertTrue(app.windows.isEmpty)
    }

    func testCancellingTheStepsOpensNothing() async throws {
        let app = try await startApp()
        let file = try fixture("cue-types")
        app.pickQlabURL = { file }
        app.chooseQlabImport = { _, _, _ in nil }
        await app.newWorkspaceFromQlab()
        XCTAssertTrue(app.windows.isEmpty)
        XCTAssertEqual(try XCTUnwrap(alerts).errors, [])
    }

    /// Show Mode turned on while the engine reads the file: the steps never show (they are modal)
    /// and nothing is imported; the Mac beeps.
    func testShowModeOnWhileTheFileIsReadShowsNoStepsAndImportsNothing() async throws {
        let app = try await startApp()
        await app.newWorkspace()
        await assertEventually { app.windows.count == 1 }
        let wc = try XCTUnwrap(app.windows.values.first)
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent()
        let seed = root.appendingPathComponent("engine/fuzz/qlab-seeds/shaped-like-qlab.bin")
        let file = try XCTUnwrap(engine).folder.appendingPathComponent("seed.qlab5")
        try FileManager.default.copyItem(at: seed, to: file)
        app.pickQlabURL = {
            wc.setShowMode(true)
            return file
        }
        var asked = false
        app.chooseQlabImport = { _, _, _ in
            asked = true
            return QlabImportChoice()
        }
        var beeps = 0
        app.beep = { beeps += 1 }
        await app.newWorkspaceFromQlab()
        XCTAssertFalse(asked, "no steps window in Show Mode")
        XCTAssertEqual(beeps, 1)
        XCTAssertEqual(app.windows.count, 1, "nothing imported")
        XCTAssertEqual(try XCTUnwrap(alerts).errors, [])
    }

    /// The QLab-saved fixtures are local only (never committed): without them the test skips.
    private func fixture(_ name: String) throws -> URL {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent()
        let file = root.appendingPathComponent("engine/fixtures/qlab/\(name)/\(name).qlab5")
        guard FileManager.default.fileExists(atPath: file.path) else {
            throw XCTSkip("needs the local QLab-saved fixtures in engine/fixtures/qlab (not committed)")
        }
        return file
    }

    /// File > New Workspace from QLab File… with a workspace QLab saved: the new, unsaved workspace
    /// opens with each unsupported cue a red Memo placeholder, and the notes follow.
    func testImportingAQlabSavedWorkspaceOpensItWithRedPlaceholders() async throws {
        let app = try await startApp()
        let file = try fixture("cue-types")
        app.pickQlabURL = { file }
        var seen: QlabReport?
        app.chooseQlabImport = { report, devices, displays in
            seen = report
            var unsupported = QlabUnsupportedChoices(rows: report.unsupported)
            unsupported.setAll(.placeholder)
            let outputs = QlabOutputChoices(report: report, devices: devices, displays: displays)
            var choice = QlabImportChoice()
            choice.otherCues = unsupported.request(pressing: .leaveAll).other
            choice.audioPatches = outputs.audioRequest
            choice.videoOutputs = outputs.videoRequest
            choice.placeholders = report.unsupported.count
            choice.converted = Int(report.cueCount) - report.unsupported.count
            return choice
        }
        var notes: QlabNotesInfo?
        app.showQlabNotes = { notes = $0 }
        await app.newWorkspaceFromQlab()
        let report = try XCTUnwrap(seen)
        XCTAssertFalse(report.unsupported.isEmpty, "the fixture has cues openLab lacks")
        await assertEventually { app.windows.count == 1 }
        let wc = try XCTUnwrap(app.windows.values.first)
        await assertEventually { wc.store.model != nil && wc.cueList.listID != nil }
        XCTAssertNil(wc.store.document?.path, "the new workspace is unsaved")
        XCTAssertEqual(wc.store.document?.dirty, true)
        let model = try XCTUnwrap(wc.store.model)
        func all(_ cues: [Cue]) -> [Cue] { cues.flatMap { [$0] + all($0.children) } }
        let cues = model.cueLists.flatMap { all($0.cues) }
        let placeholders = cues.filter { $0.kindType == "memo" && $0.raw["color"]?.stringValue == "red" }
        XCTAssertGreaterThanOrEqual(placeholders.count, report.unsupported.count)
        for u in report.unsupported where !u.number.isEmpty {
            XCTAssertTrue(placeholders.contains { $0.number == u.number }, "placeholder for cue \(u.number)")
        }
        let info = try XCTUnwrap(notes)
        XCTAssertEqual(info.fileName, "cue-types.qlab5")
        XCTAssertEqual(info.placeholders, report.unsupported.count)
        XCTAssertTrue(info.plainText.contains(String(format: loc("qlab.notes.title"), "cue-types.qlab5")))
    }

    /// A small workspace written by the test builder (committed, unlike the QLab-saved fixtures).
    private func syntheticFile(_ name: String = "outputs-and-notes") -> URL {
        URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("engine/fixtures/qlab-synthetic/\(name).qlab5")
    }

    /// Issue #1010, X6: a workspace whose Start, Fade and Target cues name a list and a cart: they arrive aimed at them,
    /// as the Target column shows, and the notes say nothing of it.
    func testX6CuesThatNameAListAndACartArriveAimedAtThem() async throws {
        let app = try await startApp()
        app.pickQlabURL = { self.syntheticFile("list-targets") }
        app.chooseQlabImport = { report, devices, displays in
            let c = QlabImportController(report: report, devices: devices, displays: displays)
            c.window.contentView?.layoutSubtreeIfNeeded()
            c.createButton.performClick(nil)
            return c.result
        }
        var notes: QlabNotesInfo?
        app.showQlabNotes = { notes = $0 }
        await app.newWorkspaceFromQlab()
        await assertEventually { app.windows.count == 1 }
        let wc = try XCTUnwrap(app.windows.values.first)
        await assertEventually { wc.store.model != nil && wc.cueList.roots.count >= 3 }
        let words = notes?.plainText.replacingOccurrences(of: "list-targets", with: "") ?? ""
        XCTAssertFalse(words.lowercased().contains("target"), words)
        let lists = try XCTUnwrap(wc.store.model?.cueLists)
        XCTAssertEqual(lists.count, 3)
        let outline = wc.cueList.outlineView
        func cell(_ row: Int, _ column: String) throws -> CueCell {
            let at = outline.column(withIdentifier: NSUserInterfaceItemIdentifier(column))
            return try XCTUnwrap(outline.view(atColumn: at, row: row, makeIfNecessary: true) as? CueCell)
        }
        let kinds = wc.cueList.roots.map { $0.cue.raw["kind"] }
        XCTAssertEqual(kinds[0]?["target"]?.stringValue, lists[1].id.raw)
        XCTAssertEqual(kinds[1]?["target"]?.stringValue, lists[2].id.raw)
        XCTAssertEqual(kinds[2]?["new_target"]?.stringValue, lists[1].id.raw)
        XCTAssertEqual(try cell(0, "target").label.stringValue, "E")
        XCTAssertEqual(try cell(1, "target").label.stringValue, "S")
        for row in [0, 2] { XCTAssertTrue(try cell(row, "status").images[1].isHidden, "row \(row) is not broken") }
    }

    /// A QLab workspace with Mic cues opens with them: each on its input patch, channels and levels, the first
    /// playable, the notes saying what of the inputs is to be looked at.
    func testAQlabWorkspaceWithMicCuesOpensWithThem() async throws {
        let app = try await startApp()
        let engine = try XCTUnwrap(engine)
        guard case .success = await engine.request(.inputPlug(name: "Desk Interface", channels: 8)) else {
            return XCTFail("input")
        }
        let made = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().appendingPathComponent("engine/fuzz/qlab-seeds/mic-cues.bin")
        let file = engine.folder.appendingPathComponent("mics.qlab5")
        try FileManager.default.copyItem(at: made, to: file)
        app.pickQlabURL = { file }
        app.chooseQlabImport = { report, devices, displays in
            let c = QlabImportController(report: report, devices: devices, displays: displays)
            c.window.contentView?.layoutSubtreeIfNeeded()
            let table = self.find("qlab-outputs-table", in: c.window.contentView) as? NSTableView
            let cell = table?.view(atColumn: 3, row: 0, makeIfNecessary: true)
            let pop = cell?.subviews.compactMap { $0 as? NSPopUpButton }.first
            pop?.selectItem(at: 1)
            _ = pop?.target?.perform(pop?.action, with: pop)
            c.createButton.performClick(nil)
            return c.result
        }
        var notes: QlabNotesInfo?
        app.showQlabNotes = { notes = $0 }
        await app.newWorkspaceFromQlab()
        await assertEventually { app.windows.count == 1 }
        let wc = try XCTUnwrap(app.windows.values.first)
        await assertEventually { wc.store.model != nil && wc.cueList.roots.count >= 3 }
        XCTAssertTrue(notes?.plainText.contains("input channels") == true, notes?.plainText ?? "no notes")
        let kinds = wc.cueList.roots.prefix(3).map { $0.cue.raw["kind"] }
        let patches = try XCTUnwrap(wc.store.model?.inputPatches)
        XCTAssertEqual(kinds[0]?["type"]?.stringValue, "mic")
        XCTAssertEqual(kinds[0]?["input_patch"]?.stringValue, patches[0].id.raw)
        XCTAssertEqual(kinds[1]?["input_patch"]?.stringValue, patches[1].id.raw)
        XCTAssertNil(kinds[2]?["input_patch"]?.stringValue, "a patch the workspace does not have")
        XCTAssertEqual(kinds[0]?["levels"]?["master_db"]?.doubleValue ?? 0, -6.02, accuracy: 0.01)
        let first = wc.cueList.roots[0].cue.id
        wc.cueList.selectAsUser([first])
        await assertEventually { wc.inspector.cue?.id == first }
        wc.inspector.tabView.selectTabViewItem(withIdentifier: "io")
        await assertEventually("its two channels from the third") {
            wc.inspector.micIO.channelsPopup.titleOfSelectedItem == "2"
                && wc.inspector.micIO.firstPopup.titleOfSelectedItem == "3"
        }
        await assertEventually("it can play") {
            try? await engine.advance(seconds: 0.1)
            return wc.store.cueStates[first]?.state != .broken
        }
        _ = await wc.store.transport(.start(cue: first))
        await assertEventually("it plays") {
            try? await engine.advance(seconds: 0.1)
            return wc.store.cueStates[first]?.state == .running
        }
    }

    /// #838 I3, I4 and I5 through the real engine: the report, devices and displays the engine
    /// sends fill the outputs step (Type column, "openLab Output" heading, a not-found row turning
    /// to a green Matched once a device is chosen) and the notes sheet (icons, taller wrapped rows).
    func testTheOutputsStepAndNotesSheetDrawTheEnginesReport() async throws {
        let app = try await startApp()
        app.pickQlabURL = { self.syntheticFile() }
        var checked = false
        app.chooseQlabImport = { report, devices, displays in
            let c = QlabImportController(report: report, devices: devices, displays: displays)
            c.window.contentView?.layoutSubtreeIfNeeded()
            XCTAssertEqual(c.step, .outputs)
            let table = try! XCTUnwrap(self.find("qlab-outputs-table", in: c.window.contentView) as? NSTableView)
            XCTAssertEqual(table.tableColumns.map(\.title), ["QLab output", "Type", "Size", "openLab Output", "Match"])
            func text(_ column: Int, _ row: Int) -> NSTextField? {
                table.view(atColumn: column, row: row, makeIfNecessary: true)?.subviews
                    .compactMap { $0 as? NSTextField }.first
            }
            XCTAssertEqual(text(1, 0)?.stringValue, "Audio")
            XCTAssertEqual(text(1, 1)?.stringValue, "Video")
            // Neither the audio device nor the display exists here: both rows read not found.
            XCTAssertEqual(text(4, 0)?.stringValue, loc("qlab.tag.notFound"))
            XCTAssertEqual(text(4, 0)?.textColor, .systemOrange)
            let cell = table.view(atColumn: 3, row: 0, makeIfNecessary: true)
            let pop = cell?.subviews.compactMap { $0 as? NSPopUpButton }.first
            let titles = pop?.itemTitles.filter { $0 != loc("qlab.outputs.notMapped") } ?? []
            XCTAssertFalse(titles.isEmpty, "the engine lists an output device to choose")
            if let title = titles.first {
                pop?.selectItem(withTitle: title)
                _ = pop?.target?.perform(pop?.action, with: pop)
            }
            XCTAssertEqual(text(4, 0)?.stringValue, loc("qlab.tag.matched"))
            XCTAssertEqual(text(4, 0)?.textColor, .systemGreen)

            // The notes the engine reported, as the sheet draws them.
            let info = QlabNotesInfo(
                fileName: "outputs-and-notes.qlab5", report: report, converted: 2, placeholders: 0, deleted: 0)
            let sheet = QlabNotesController(info: info)
            sheet.window.contentView?.layoutSubtreeIfNeeded()
            XCTAssertEqual(sheet.table.numberOfRows, 3)
            let icons = (0..<3).map { try? self.notesRow(sheet, $0).icon }
            XCTAssertEqual(
                icons,
                [
                    loc("qlab.notes.severity.warning"), loc("qlab.notes.severity.error"),
                    loc("qlab.notes.severity.error"),
                ])
            let heights = (0..<3).map { sheet.table.rect(ofRow: $0).height }
            XCTAssertGreaterThan(heights[1], heights[2], "the long cue name wraps to a taller row")
            checked = true
            return nil
        }
        await app.newWorkspaceFromQlab()
        XCTAssertTrue(checked)
        XCTAssertEqual(try XCTUnwrap(alerts).errors, [])
    }

    // MARK: Notes

    private func note(_ number: String, _ name: String, _ kind: String, _ severity: String, _ detail: String) -> String
    {
        """
        {"qlab_id":"q\(number)","number":"\(number)","name":"\(name)","kind":"\(kind)","severity":"\(severity)","detail":"\(detail)"}
        """
    }

    /// The notes table's row `row`: its text and the icon's accessibility label (nil: no icon).
    private func notesRow(_ sheet: QlabNotesController, _ row: Int) throws -> (text: String, icon: String?) {
        let textCell = try XCTUnwrap(sheet.table.view(atColumn: 1, row: row, makeIfNecessary: true))
        let label = try XCTUnwrap(textCell.subviews.compactMap { $0 as? NSTextField }.first)
        let iconCell = try XCTUnwrap(sheet.table.view(atColumn: 0, row: row, makeIfNecessary: true))
        return (label.stringValue, iconCell.subviews.compactMap { $0 as? NSImageView }.first?.accessibilityLabel())
    }

    /// #838 I5: the notes are a table, one note a row, each with an icon for error or warning, the
    /// passcode note a warning, and a row as tall as its wrapped text.
    func testI5TheConversionNotesAreATableWithAnIconAndAHeightPerRow() throws {
        let long = String(repeating: "This sentence is long enough to need several lines when it wraps. ", count: 8)
        let notes = [
            note("12", "Storm", "rate", "error", "Its playback rate was not kept."),
            note(
                "", "", "setting", "warning",
                "OSC access passcodes were not kept; the new workspace has a passcode of its own."),
            note("30", "Long", "effects", "error", long),
        ]
        let info = QlabNotesInfo(
            fileName: "Show.qlab5", report: try report(notes: notes), converted: 10, placeholders: 0, deleted: 0)
        let sheet = QlabNotesController(info: info)
        sheet.window.contentView?.layoutSubtreeIfNeeded()
        let table = sheet.table
        XCTAssertEqual(table.numberOfRows, 3, "one note a row")
        XCTAssertLessThan(
            table.rect(ofColumn: 1).minX, 40, "the text sits beside its icon: \(table.tableColumns.map(\.width))")
        XCTAssertEqual(
            table.rect(ofColumn: 1).maxX, table.superview?.bounds.width ?? 0, accuracy: 1, "the text fills the table")
        let first = try notesRow(sheet, 0)
        XCTAssertEqual(first.text, "12 Storm: Its playback rate was not kept.")
        XCTAssertEqual(first.icon, loc("qlab.notes.severity.error"))
        let passcode = try notesRow(sheet, 1)
        XCTAssertEqual(
            passcode.text, "OSC access passcodes were not kept; the new workspace has a passcode of its own.")
        XCTAssertEqual(passcode.icon, loc("qlab.notes.severity.warning"), "the passcode note is a warning")
        XCTAssertEqual(try notesRow(sheet, 2).icon, loc("qlab.notes.severity.error"))
        let heights = (0..<3).map { table.rect(ofRow: $0).height }
        XCTAssertEqual(heights[0], heights[1], accuracy: 0.5, "two short notes are as tall as each other")
        XCTAssertGreaterThan(heights[2], heights[0] * 3, "a long note is as tall as its wrapped text")
        // The long text is drawn whole in its row: the label's wrapped height fits inside the row.
        let cell = try XCTUnwrap(table.view(atColumn: 1, row: 2, makeIfNecessary: true))
        cell.layoutSubtreeIfNeeded()
        let label = try XCTUnwrap(cell.subviews.compactMap { $0 as? NSTextField }.first)
        XCTAssertLessThanOrEqual(label.fittingSize.height + 5, heights[2] + 1)
    }

    func testSaveNotesWritesPlainText() throws {
        let r = try report(unsupported: [unsupported("a")])
        let info = QlabNotesInfo(fileName: "Show.qlab5", report: r, converted: 9, placeholders: 0, deleted: 1)
        let sheet = QlabNotesController(info: info)
        let out = FileManager.default.temporaryDirectory.appendingPathComponent("qlab-notes-\(UUID().uuidString).txt")
        defer { try? FileManager.default.removeItem(at: out) }
        sheet.pickSaveURL = { _ in out }
        sheet.saveButton.performClick(nil)
        let text = try String(contentsOf: out, encoding: .utf8)
        XCTAssertTrue(text.hasPrefix(String(format: loc("qlab.notes.title"), "Show.qlab5")))
        XCTAssertTrue(text.contains(String(format: loc("qlab.notes.deleted"), 1)))
    }
}
