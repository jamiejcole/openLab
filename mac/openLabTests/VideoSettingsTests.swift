// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import XCTest

@testable import openLab

/// VID-01, VID-12 (#642): the Video page of the workspace settings against the real engine and
/// its real stage host, drawn offscreen on two virtual displays (V1 1920 x 1080, V2 1280 x 720), so
/// no window opens on this Mac's displays. Each test has an engine of its own: the display choices
/// are the engine's machine settings.
@MainActor
final class VideoSettingsTests: XCTestCase {
    static let displays = "V1:1920x1080,V2:1280x720"
    var engine: TestEngine!

    override func setUp() async throws {
        engine = try await TestEngine.start(displays: Self.displays)
    }

    override func tearDown() async throws { engine?.stop() }

    /// The Demo show with `stages` added (each `[id, name, width, height]`), its settings window
    /// open with the stage lists read.
    private func open(stages: [(String, String, Int, Int)] = []) async throws
        -> (Rig, WorkspaceSettingsWindowController)
    {
        let rig = try await openShow(stages: stages, on: engine)
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        return (rig, sc)
    }

    /// The Demo show with `stages` added, opened on `engine` (no settings window).
    private func openShow(stages: [(String, String, Int, Int)], on engine: TestEngine) async throws -> Rig {
        try await Rig.open("Demo", on: engine) { folder in
            guard !stages.isEmpty else { return }
            let file = folder.appendingPathComponent("Demo.openlab")
            var root = try XCTUnwrap(
                JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
            var ws = try XCTUnwrap(root["workspace"] as? [String: Any])
            // Each stage has one region covering it, on an output route of its own id and size.
            ws["routes"] = stages.enumerated().map { n, s in
                ["id": s.0, "name": "Output \(n + 1)", "width": s.2, "height": s.3] as [String: Any]
            }
            ws["stages"] = stages.map { s in
                [
                    "id": s.0, "name": s.1, "width": s.2, "height": s.3, "keep_black": false, "layer": 1,
                    "regions": [["id": s.0, "route": s.0, "x": 0, "y": 0, "width": s.2, "height": s.3]],
                ] as [String: Any]
            }
            root["workspace"] = ws
            try JSONSerialization.data(withJSONObject: root).write(to: file)
        }
    }

    /// Waits until the page shows what the engine holds (the lists are read and pushes applied).
    private func settled(_ sc: WorkspaceSettingsWindowController, _ ok: @escaping @MainActor () -> Bool) async {
        await assertEventually("the Video page caught up") {
            await sc.videoPane.pending?.value
            await sc.videoPane.refresh()
            return ok()
        }
    }

    /// Whether the engine has listed every route as shown on no display on this Mac.
    private func noDisplayReported(_ rig: Rig) -> Bool {
        let routes = rig.store.model?.routes ?? []
        return !routes.isEmpty
            && routes.allSatisfy {
                let entry = rig.store.videoOutputs.route($0.id)
                return entry != nil && entry?.mapping == nil
            }
    }

    private let stageA = "00000000-0000-0000-0000-00000000a001"
    private let stageB = "00000000-0000-0000-0000-00000000a002"

    /// The Video category is split into Video Outputs (the stages), Output Routing (the display
    /// each is shown on) and Output Devices (the displays), as QLab 5's are, with no Video Inputs;
    /// the page bar lists the three and the stages page has no display choice.
    func testTheVideoCategoryHasStagesRoutingAndDevicePages() async throws {
        let (_, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let video = try XCTUnwrap(SettingsCategory.allCases.firstIndex(of: .video))
        sc.categoryTable.selectRowIndexes(IndexSet(integer: video), byExtendingSelection: false)
        XCTAssertEqual(sc.shownPage, .video, "a category shows its first page")
        XCTAssertFalse(sc.pageBar.isHidden)
        XCTAssertEqual(
            (0..<sc.pageBar.segmentCount).compactMap { sc.pageBar.label(forSegment: $0) },
            ["Video Outputs", "Output Routing", "Output Devices"])
        XCTAssertEqual(SettingsCategory.video.pages, [.video, .videoRouting, .videoDevices])
        await settled(sc) { sc.videoPane.nameFields.count == 1 }
        XCTAssertFalse(sc.videoPane.cols.contains(.display), "the stages page chooses no display")
        XCTAssertEqual(
            sc.videoRoutingPane.cols, [.handle, .name, .size, .display, .layout, .guides, .edit, .remove])
        XCTAssertEqual(sc.videoPane.cols, [.handle, .name, .size, .devices, .edit, .monitor, .remove])
        XCTAssertEqual(sc.videoDevicesPane.cols, [.device, .name, .resolution, .rate])
        sc.pageBar.selectedSegment = 1
        _ = sc.pageBar.target?.perform(sc.pageBar.action, with: sc.pageBar)
        XCTAssertEqual(sc.shownPage, .videoRouting)
    }

    /// The Output Devices page is a table of the Mac's displays, one row each: "Device N:", the
    /// display's name, its size in pixels and its refresh rate, with no stage column.
    func testTheDevicesPageListsEachDisplayWithItsNameResolutionAndRate() async throws {
        let (_, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let devices = sc.videoDevicesPane
        await settled(sc) { devices.deviceLabels.count == 2 }
        XCTAssertEqual(
            devices.deviceLabels.map { $0.map(\.stringValue) },
            [
                ["Device 1:", "Virtual V1", "1920 × 1080", "60 fps"],
                ["Device 2:", "Virtual V2", "1280 × 720", "60 fps"],
            ])
        XCTAssertTrue(devices.emptyLabel.isHidden)
        XCTAssertEqual(
            devices.cols.map { loc("settings.video.col.\($0.key)") }, ["", "Name", "Resolution", "Refresh rate"])
    }

    /// A display's refresh rate reads as the system gave it (120 and 240 on a laptop and a gaming
    /// monitor), and nothing where the stage host did not know it.
    func testDeviceRowsShowTheRefreshRateTheDisplayReports() {
        let rows = [
            StageDisplay(id: "A", name: "Built-in Retina Display", width: 3024, height: 1964, fps: 120),
            StageDisplay(id: "B", name: "GO27Q24", width: 2560, height: 1440, fps: 240),
            StageDisplay(id: "C", name: "Old", width: 1024, height: 768),
        ]
        XCTAssertEqual(
            rows.enumerated().map { VideoSettingsPane.deviceTexts(number: $0.offset + 1, display: $0.element) },
            [
                ["Device 1:", "Built-in Retina Display", "3024 × 1964", "120 fps"],
                ["Device 2:", "GO27Q24", "2560 × 1440", "240 fps"],
                ["Device 3:", "Old", "1024 × 768", ""],
            ])
    }

    /// The monitor button says what it does: its title and tooltip name a monitor window and a live
    /// copy of the stage, not a bare "Watch".
    func testTheMonitorButtonSaysItOpensALiveCopyOfTheStage() async throws {
        let (_, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let pane = sc.videoPane
        await settled(sc) { pane.monitorButtons.count == 1 }
        let button = pane.monitorButtons[0]
        XCTAssertEqual(button.title, "Monitor")
        XCTAssertTrue(try XCTUnwrap(button.toolTip).contains("live copy"), "\(button.toolTip ?? "")")
        XCTAssertTrue(try XCTUnwrap(button.accessibilityLabel()).contains("monitor window"))
    }

    /// Flow 2: a stage's display pop-up changed: the stage goes to that display at once (its state
    /// says shown on it), and the choice is kept for this machine.
    func testChangingAStagesDisplayPopUpMovesItToThatDisplay() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.displayPopups.count == 1 }
        let popup = routing.displayPopups[0]
        XCTAssertEqual(popup.titleOfSelectedItem, loc("settings.video.displayNone"))
        popup.selectItem(withTitle: "Virtual V2 (1280 × 720)")
        _ = popup.sendAction(popup.action, to: popup.target)
        await settled(sc) { routing.shown?.first?.display == "V2" }
        XCTAssertEqual(routing.displayPopups.first?.titleOfSelectedItem, "Virtual V2 (1280 × 720)")
        XCTAssertEqual(rig.store.videoOutputs.routes.first?.mapping?.display, "V2")
    }

    /// Flow 3: New Stage adds a stage (with no output route in the workspace, it reaches no
    /// display); its name is typed in place; it is removed; each is one undo step.
    func testNewStageRenameInPlaceAndRemoveAreOneUndoStepEach() async throws {
        let (rig, sc) = try await open()
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        await settled(sc) { pane.shown?.isEmpty == true }
        XCTAssertFalse(pane.emptyLabel.isHidden, "an empty table says so")
        choose(loc("settings.video.addEmpty"), in: pane.addPopup)
        await settled(sc) { pane.nameFields.count == 1 }
        XCTAssertEqual(pane.nameFields[0].stringValue, String(format: loc("settings.video.newName"), 1))
        XCTAssertEqual(routing.shown, [], "no output route")
        XCTAssertEqual(routing.emptyLabel.isHidden, false)
        let field = pane.nameFields[0]
        field.stringValue = "Cyc"
        pane.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: field))
        await settled(sc) { pane.shown?.first?.name == "Cyc" }
        pane.removeButtons[0].performClick(nil)
        await settled(sc) { pane.shown?.isEmpty == true }
        // Undo: back, renamed; then the name as it was; then no stage.
        _ = await rig.store.undo()
        await settled(sc) { pane.shown?.first?.name == "Cyc" }
        _ = await rig.store.undo()
        await settled(sc) { pane.shown?.first?.name == String(format: loc("settings.video.newName"), 1) }
        _ = await rig.store.undo()
        await settled(sc) { pane.shown?.isEmpty == true }
    }

    /// Flow 4: the stage editor's keep-black box sets the stage's keep-black; its black comes only
    /// with the first picture played on it (#708; black between cues itself: the engine's
    /// video_cues.rs).
    func testTheKeepBlackBoxSetsTheStagesBlackWhichComesOnlyWithItsFirstPicture() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let editor = sc.openStageEditor(ModelID(stageA))
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.displayPopups.count == 1 }
        let popup = routing.displayPopups[0]
        popup.selectItem(withTitle: "Virtual V1 (1920 × 1080)")
        _ = popup.sendAction(popup.action, to: popup.target)
        await settled(sc) { rig.store.videoOutputs.routes.first?.state?.state == "hidden" }
        editor.blackCheck.performClick(nil)
        await settled(sc) { rig.store.model?.stages.first?.raw["keep_black"] == .bool(true) }
        await editor.editing?.value
        XCTAssertEqual(editor.blackCheck.state, .on)
        // #708: no picture has played on the stage since the show opened, so its black is not up yet:
        // ticking the box never covers a display.
        await settled(sc) { rig.store.videoOutputs.stages.first?.panicked == true }
        XCTAssertEqual(rig.store.videoOutputs.routes.first?.state?.state, "hidden")
        editor.blackCheck.performClick(nil)
        await settled(sc) { rig.store.model?.stages.first?.raw["keep_black"] == .bool(false) }
        XCTAssertEqual(rig.store.videoOutputs.routes.first?.state?.state, "hidden")
    }

    /// What `stage`'s monitor window shows at a content size of `width` x `height` pixels, read back
    /// from the stage host: the test card's frame and the colours at `points` (none: no window).
    private func monitorShows(
        _ rig: Rig, _ stage: String, _ width: UInt32, _ height: UInt32, _ points: [[Double]]
    ) async -> (UInt16?, [[UInt8]])? {
        guard
            case .success(let ok) = await rig.store.client.send({
                .request(
                    id: $0, .monitorProbe(stage: ModelID(stage), width: width, height: height, points: points))
            }),
            case .stageProbe(let frame, let colours)? = ok.data
        else { return nil }
        return (frame, colours)
    }

    /// #648 flow 1 (the settings page's button): the watch button beside a stage → a window shows
    /// that stage scaled to fit, black bars where the shapes differ. The window is the stage host's
    /// (drawn offscreen here on virtual displays), read back as the operator would see it: the
    /// stage's test card in a square window, black above and below it. The page itself is
    /// unchanged and says nothing.
    func testTheMonitorButtonBesideAStageInSettingsOpensAWindowShowingTheStageScaledToFitWithBlackBars()
        async throws
    {
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let pane = sc.videoPane
        await settled(sc) { pane.monitorButtons.count == 1 }
        let button = pane.monitorButtons[0]
        XCTAssertEqual(button.title, loc("settings.video.monitor"))
        XCTAssertTrue(button.isEnabled)
        _ = await rig.store.client.send { .request(id: $0, .stageTestCard(stage: ModelID(self.stageA), frame: 77)) }
        let closed = await monitorShows(rig, stageA, 400, 400, [[0.5, 0.5]])
        XCTAssertEqual(closed?.1, [], "no window before the click")
        button.performClick(nil)
        await settled(sc) { rig.store.videoOutputs.stages.first?.monitor == true }
        // A square window: the 16:9 stage across its width, its four quadrants inside, bars above
        // and below.
        let inside = [[0.25, 0.21875 + 0.3 * 0.5625], [0.75, 0.21875 + 0.8 * 0.5625]]
        let shown = await monitorShows(rig, stageA, 400, 400, inside + [[0.5, 0.1], [0.5, 0.9]])
        XCTAssertEqual(shown?.0, 77, "the stage's picture")
        XCTAssertEqual(shown?.1, [[255, 0, 0, 255], [255, 255, 0, 255], [0, 0, 0, 255], [0, 0, 0, 255]])
        XCTAssertEqual(pane.messageLabel.stringValue, "")
        // Clicked again on an open window: brought to the front, still open.
        button.performClick(nil)
        await settled(sc) { pane.pending == nil || rig.store.videoOutputs.stages.first?.monitor == true }
        XCTAssertEqual(rig.store.videoOutputs.stages.first?.monitor, true)
        XCTAssertEqual(pane.messageLabel.stringValue, "")
    }

    /// Flow 7: a show whose stage has no display on this Mac loads; the stage carries a warning in
    /// its row and in the workspace's Warnings list; choosing a display once clears both.
    func testAStageWithoutADisplayWarnsInItsRowAndTheWarningsUntilOneIsChosen() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        await settled(sc) { self.noDisplayReported(rig) }
        XCTAssertEqual(routing.warningLabels.map(\.stringValue), [""], "no line under a route without a display")
        let warnings = WarningRows.make(store: rig.store)
        XCTAssertTrue(
            warnings.contains {
                $0.title == String(format: loc("warnings.stage"), "Output 1")
                    && $0.detail == loc("warnings.stage.noDisplay")
            }, "\(warnings)")
        let popup = routing.displayPopups[0]
        popup.selectItem(withTitle: "Virtual V1 (1920 × 1080)")
        _ = popup.sendAction(popup.action, to: popup.target)
        await settled(sc) { !WarningRows.make(store: rig.store).contains { $0.id == "v:\(self.stageA)" } }
    }

    /// The table redrawn through every row shape (plain, with a warning line, added, removed,
    /// reordered), twice over: no AppKit exception (a grid row with a merged warning cell cannot
    /// be removed), and the table holds exactly the controls of the rows shown.
    func testTheTableRedrawsThroughEveryRowShapeWithoutLeftovers() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Mary", 1920, 1080), (stageB, "Angelica", 1920, 1080)])
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        func check(_ why: String) {
            let rows = pane.shown ?? []
            let routes = routing.shown ?? []
            let warned = routes.filter { $0.warning != nil }.count
            let stagesWarned = rows.filter { $0.warning != nil }.count
            XCTAssertEqual(pane.holder.subviews.filter { $0 is NSGridView }, [pane.grid], "\(why): one table")
            XCTAssertEqual(pane.grid.numberOfRows, rows.count + stagesWarned, why)
            let controls: [NSView] =
                pane.handles + pane.sizeLabels + pane.deviceCells + pane.editButtons + pane.monitorButtons
                + pane.removeButtons
            // Per row its seven cells (the grip first, the name with its icon one; the titles are not
            // in the rows' grid), and a line per warning.
            XCTAssertEqual(pane.grid.subviews.count, 7 * rows.count + stagesWarned, why)
            XCTAssertTrue(controls.allSatisfy { $0.superview === pane.grid }, why)
            XCTAssertEqual(pane.nameFields.map(\.stringValue), rows.map(\.name), why)
            // The routing page: its row's eight cells (the grip first), and a line for each warning.
            XCTAssertEqual(routing.holder.subviews.filter { $0 is NSGridView }, [routing.grid], "\(why): one table")
            XCTAssertEqual(routing.grid.numberOfRows, routes.count + warned, why)
            XCTAssertEqual(routing.grid.subviews.count, 8 * routes.count + warned, why)
            XCTAssertTrue(routing.displayPopups.allSatisfy { $0.superview === routing.grid }, why)
        }
        for round in 1...2 {
            await settled(sc) { pane.shown?.count == 2 && self.noDisplayReported(rig) }
            check("round \(round): two stages, each with a warning")
            let popup = routing.displayPopups[0]
            popup.selectItem(withTitle: "Virtual V1 (1920 × 1080)")
            _ = popup.sendAction(popup.action, to: popup.target)
            await settled(sc) { !WarningRows.make(store: rig.store).contains { $0.id == "v:\(self.stageA)" } }
            check("round \(round): a warning line gone")
            choose(loc("settings.video.addEmpty"), in: pane.addPopup)
            await settled(sc) { pane.shown?.count == 3 }
            check("round \(round): a stage added")
            _ = await rig.store.send(
                command: Command(
                    .object(["type": .string("move_stage"), "id": .string(stageA), "index": .int(2)])))
            await settled(sc) { pane.shown?.last?.id.raw == self.stageA }
            check("round \(round): reordered")
            pane.removeButtons[1].performClick(nil)
            await settled(sc) { pane.shown?.count == 2 }
            check("round \(round): a stage removed")
            // Back to the start: the stage removed and the added one undone, the display unchosen.
            _ = await rig.store.undo()
            _ = await rig.store.undo()
            _ = await rig.store.undo()
            _ = await rig.store.setRouteDisplay(ModelID(stageA), display: nil)
            await sc.videoPane.refresh()
        }
    }

    /// A push that comes while a stage's name is typed in is drawn at once, and the name being
    /// typed stays as typed, caret and all, uncommitted; ending the typing commits it.
    func testWhatChangesWhileANameIsTypedIsDrawnAtOnceAndTheTypingGoesOn() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        await settled(sc) { self.noDisplayReported(rig) }
        try startTyping("Cyclo", in: pane.nameFields[0], sc)
        let caret = NSRange(location: 2, length: 2)
        pane.nameFields[0].currentEditor()?.selectedRange = caret
        guard case .success = await rig.store.setRouteDisplay(ModelID(stageA), display: "V1") else {
            return XCTFail("mapping")
        }
        await caughtUp(rig, sc, "drawn while the name is typed") { routing.warningLabels.first?.stringValue == "" }
        let field = pane.nameFields[0]
        XCTAssertEqual(field.currentEditor()?.string, "Cyclo", "still typing, as typed")
        XCTAssertEqual(field.currentEditor()?.selectedRange, caret, "the selection where it was")
        XCTAssertEqual(rig.store.model?.stages.first?.raw["name"]?.stringValue, "Cyc", "nothing committed")
        XCTAssertTrue(try XCTUnwrap(sc.window).makeFirstResponder(nil))
        await caughtUp(rig, sc, "the name is committed") { pane.shown?.first?.name == "Cyclo" }
    }

    /// A stage or route name typed and left there is sent when the window goes (Done), and the next
    /// opening sends nothing.
    func testANameTypedOnAVideoPageIsSentWhenTheWindowGoes() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        await settled(sc) { sc.videoPane.nameFields.count == 1 && sc.videoRoutingPane.nameFields.count == 1 }
        for (page, pane) in [(SettingsPage.video, sc.videoPane), (.videoRouting, sc.videoRoutingPane)] {
            sc.show(page: page)
            let field = try XCTUnwrap(pane.nameFields.first)
            XCTAssertTrue(try XCTUnwrap(sc.window).makeFirstResponder(field))
            field.currentEditor()?.string = "Typed"
            sc.doneButton.performClick(nil)
            await assertEventually("\(page): sent") {
                let items = page == .video ? rig.store.model?.stages : rig.store.model?.routes
                return items?.first?.raw["name"]?.stringValue == "Typed"
            }
            await pane.pending?.value
            await settle()
            XCTAssertFalse(sc.window?.isVisible == true, "\(page): closed")
            let sent = rig.wire.commands.count
            await sc.present().value
            await pane.pending?.value
            XCTAssertEqual(rig.wire.commands.count, sent, "\(page): the opening sends nothing")
        }
    }

    /// A size typed in a stage editor is committed as its window goes, not at its next opening.
    func testASizeTypedInTheStageEditorIsSentWhenItsWindowGoes() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        await settled(sc) { sc.videoPane.nameFields.count == 1 }
        let editor = sc.openStageEditor(ModelID(stageA))
        let window = try XCTUnwrap(editor.window)
        window.makeFirstResponder(editor.layerField)
        editor.layerField.currentEditor()?.string = "5"
        window.performClose(nil)
        await assertEventually("sent") { rig.store.model?.stages.first?.raw["layer"]?.doubleValue == 5 }
        let sent = rig.wire.commands.count
        sc.openStageEditor(ModelID(stageA))
        await settle()
        XCTAssertEqual(rig.wire.commands.count, sent, "the opening sends nothing")
    }

    /// Starts typing `text` in `field` of the shown Video page (not committed).
    private func startTyping(_ text: String, in field: NSTextField, _ sc: WorkspaceSettingsWindowController) throws {
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        XCTAssertTrue(try XCTUnwrap(sc.window).makeFirstResponder(field))
        try XCTUnwrap(field.currentEditor()).string = text
    }

    /// Waits for the page's edits and the engine's answers, moving the stepped engine on (its
    /// pushes wait for its clock), without asking the engine again: what is drawn must come by
    /// itself.
    private func caughtUp(
        _ rig: Rig, _ sc: WorkspaceSettingsWindowController, _ why: String,
        _ ok: @escaping @MainActor () -> Bool
    ) async {
        await assertEventually(why) {
            await sc.videoPane.pending?.value
            try? await rig.advance(0.2)
            return ok()
        }
    }

    /// While a stage's name is typed in, New Stage and a remove are drawn at once: the typed name
    /// is committed first, and the rows are the workspace's, never the ones before; a stage added
    /// by another client while a name is typed is drawn at once too.
    func testAddAndRemoveWhileANameIsTypedAreDrawnAtOnce() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Mary", 1920, 1080), (stageB, "Angelica", 1920, 1080)])
        let pane = sc.videoPane
        await settled(sc) { pane.nameFields.count == 2 }
        try startTyping("Cyc", in: pane.nameFields[0], sc)
        pane.removeButtons[1].performClick(nil)
        await caughtUp(rig, sc, "the remove is drawn") { pane.nameFields.map(\.stringValue) == ["Cyc"] }
        XCTAssertEqual(rig.store.model?.stages.map { $0.raw["name"]?.stringValue }, ["Cyc"])
        try startTyping("Cyc 2", in: pane.nameFields[0], sc)
        choose(loc("settings.video.addEmpty"), in: pane.addPopup)
        await caughtUp(rig, sc, "the add is drawn") { pane.nameFields.count == 2 }
        XCTAssertEqual(pane.nameFields.first?.stringValue, "Cyc 2")
        // Another client adds a stage while a name is typed: drawn at once, the typing committed.
        try startTyping("Cyc 3", in: pane.nameFields[0], sc)
        _ = await rig.store.send(
            command: .addStage(id: ModelID(stageB), name: "Elsewhere", width: 640, height: 480, index: 2))
        await caughtUp(rig, sc, "the other client's add is drawn") { pane.nameFields.count == 3 }
        // The new stage is "Stage N", one past the highest such number in use (none here).
        XCTAssertEqual(pane.nameFields.map(\.stringValue), ["Cyc 3", "Stage 1", "Elsewhere"])
        XCTAssertEqual(pane.messageLabel.stringValue, "")
    }

    /// A layer typed out of range in the stage editor and then left by clicking the keep-black
    /// box: the box's edit is made, and the layer's reason stays shown (the box's edit does not
    /// clear it).
    func testABadLayerLeftByClickingTheBoxKeepsItsReason() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Mary", 1920, 1080)])
        let editor = sc.openStageEditor(ModelID(stageA))
        XCTAssertTrue(try XCTUnwrap(editor.window).makeFirstResponder(editor.layerField))
        try XCTUnwrap(editor.layerField.currentEditor()).string = "1500"
        editor.blackCheck.performClick(nil)
        await editor.editing?.value
        await settled(sc) { rig.store.model?.stages.first?.raw["keep_black"] == .bool(true) }
        XCTAssertEqual(editor.messageLabel.stringValue, loc("settings.video.badLayer"))
        XCTAssertEqual(editor.layerField.stringValue, "1")
    }

    /// A name the engine refuses, left by clicking the stage's Monitor button: the button's
    /// request is made, and the engine's reason for the name is shown when it comes (the click
    /// does not outrun it).
    func testANameTheEngineRefusesLeftByClickingMonitorShowsWhy() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Mary", 1920, 1080)])
        let pane = sc.videoPane
        await settled(sc) { pane.nameFields.count == 1 }
        try startTyping(String(repeating: "n", count: 1025), in: pane.nameFields[0], sc)
        pane.monitorButtons[0].performClick(nil)
        await caughtUp(rig, sc, "the monitor is opened") { rig.store.videoOutputs.stages.first?.monitor == true }
        XCTAssertFalse(pane.messageLabel.stringValue.isEmpty, "the engine's reason for the name")
        XCTAssertNotEqual(pane.messageLabel.stringValue, loc("settings.video.badName"))
        XCTAssertEqual(pane.nameFields[0].stringValue, "Mary")
        XCTAssertEqual(rig.store.model?.stages.first?.raw["name"]?.stringValue, "Mary")
    }

    /// A remove of a stage already gone says so in words, never with the stage's internal id.
    func testRemovingAStageAlreadyGoneSaysSoWithoutAnId() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Mary", 1920, 1080)])
        let pane = sc.videoPane
        await settled(sc) { pane.removeButtons.count == 1 }
        // Twice before the page is drawn again: the second finds the stage gone.
        let remove = pane.removeButtons[0]
        remove.performClick(nil)
        remove.performClick(nil)
        await caughtUp(rig, sc, "both answered") { pane.nameFields.isEmpty }
        XCTAssertEqual(pane.messageLabel.stringValue, loc("settings.video.gone"))
        XCTAssertFalse(pane.messageLabel.stringValue.contains("0000"))
    }

    /// Every refused value says why in the same place and goes back: a layer out of range (also
    /// right after another edit that was accepted), a layer that is not a number, an empty name,
    /// and a name the engine refuses.
    func testEveryRefusedValueSaysWhyAndGoesBack() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Mary", 1920, 1080), (stageB, "Angelica", 1920, 1080)])
        let pane = sc.videoPane
        await settled(sc) { pane.nameFields.count == 2 }
        let editor = sc.openStageEditor(ModelID(stageA))
        func type(_ text: String, into field: NSTextField) {
            field.stringValue = text
            let note = Notification(name: NSControl.textDidEndEditingNotification, object: field)
            if field.window === editor.window {
                editor.controlTextDidEndEditing(note)
            } else {
                pane.controlTextDidEndEditing(note)
            }
        }
        // An accepted edit still on its way does not wipe the refusal typed after it.
        type("0", into: editor.layerField)
        type("1001", into: editor.layerField)
        await editor.editing?.value
        await settled(sc) { rig.store.model?.stages.first?.raw["layer"]?.doubleValue == 0 }
        XCTAssertEqual(editor.messageLabel.stringValue, loc("settings.video.badLayer"))
        XCTAssertEqual(editor.layerField.stringValue, loc("stageEditor.layer.bottom"))
        type("abc", into: editor.layerField)
        XCTAssertEqual(editor.messageLabel.stringValue, loc("settings.video.badLayer"))
        XCTAssertEqual(editor.layerField.stringValue, loc("stageEditor.layer.bottom"))
        type("", into: pane.nameFields[1])
        XCTAssertEqual(pane.messageLabel.stringValue, loc("settings.video.badName"))
        XCTAssertEqual(pane.nameFields[1].stringValue, "Angelica")
        // A name over the length limit: the engine's reason, and the name as it was.
        type(String(repeating: "n", count: 1025), into: pane.nameFields[1])
        await caughtUp(rig, sc, "the engine's refusal is shown") {
            !pane.messageLabel.stringValue.isEmpty && pane.messageLabel.stringValue != loc("settings.video.badName")
        }
        XCTAssertEqual(pane.nameFields[1].stringValue, "Angelica")
        XCTAssertEqual(rig.store.model?.stages.last?.raw["name"]?.stringValue, "Angelica")
    }

    /// The column titles stay above the rows however far they scroll, lined up with them; the
    /// display column takes the room there is, so a display's whole name and "not connected"
    /// read at the window's first size, and a wide window widens the display and name columns.
    func testTheTitlesStayAndTheDisplayColumnTakesTheRoom() async throws {
        let (rig, sc) = try await open(
            stages: (1...12).map { n in
                (String(format: "00000000-0000-0000-0000-0000000a%04d", n), "Stage \(n)", 1920, 1080)
            })
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        await settled(sc) { pane.nameFields.count == 12 }
        let window = try XCTUnwrap(sc.window)
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        XCTAssertFalse(pane.header.isDescendant(of: pane.scroll), "the titles do not scroll")
        // Scrolled to the end: the titles are still where they were.
        window.contentView?.layoutSubtreeIfNeeded()
        let titlesAt = pane.header.convert(pane.header.bounds, to: nil)
        pane.scroll.contentView.scroll(to: NSPoint(x: 0, y: pane.holder.frame.height))
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(pane.header.convert(pane.header.bounds, to: nil), titlesAt)
        // A display chosen, at the window's first size: its choice reads whole.
        let first = try XCTUnwrap(pane.shown?.first?.id)
        let chosen = await rig.store.setStageDisplay(first, display: "V1")
        guard case .success = chosen else { return XCTFail("\(chosen)") }
        await caughtUp(rig, sc, "the choice is drawn \(rig.store.videoOutputs)") {
            routing.shown?.first?.display == "V1"
        }
        window.contentView?.layoutSubtreeIfNeeded()
        for c in 0..<pane.cols.count {
            XCTAssertEqual(pane.header.column(at: c).width, pane.grid.column(at: c).width, "column \(c)")
        }
        // The routing page's display choice reads whole, and its titles line up with its columns.
        sc.tabs.selectTabViewItem(withIdentifier: "videoRouting")
        window.contentView?.layoutSubtreeIfNeeded()
        for popup in routing.displayPopups + routing.layoutPopups {
            XCTAssertLessThanOrEqual(
                popup.intrinsicContentSize.width, popup.frame.width, popup.titleOfSelectedItem ?? "")
        }
        for c in 0..<routing.cols.count {
            XCTAssertEqual(routing.header.column(at: c).width, routing.grid.column(at: c).width, "column \(c)")
        }
        // At the window's least size too, with overlay scroll bars and with always-shown (legacy)
        // ones, whose 17 pt scroller takes room from the page.
        let styles: [(NSScroller.Style, String)] = [(.overlay, "overlay"), (.legacy, "legacy")]
        for (style, name) in styles {
            routing.scroll.scrollerStyle = style
            window.setContentSize(window.contentMinSize)
            window.contentView?.layoutSubtreeIfNeeded()
            for popup in routing.displayPopups + routing.layoutPopups {
                XCTAssertLessThanOrEqual(
                    popup.intrinsicContentSize.width, popup.frame.width,
                    "least size, \(name) scroll bars: \(popup.titleOfSelectedItem ?? "")")
            }
        }
        routing.scroll.scrollerStyle = NSScroller.preferredScrollerStyle
        window.setContentSize(window.contentMinSize)
        window.contentView?.layoutSubtreeIfNeeded()
        let least = routing.displayWidth
        window.setContentSize(NSSize(width: 1400, height: 1000))
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertGreaterThanOrEqual(routing.displayWidth, least)
        XCTAssertEqual(routing.displayWidth, VideoSettingsPane.mostDisplayWidth)
        XCTAssertGreaterThan(routing.nameWidth, VideoSettingsPane.Col.name.width)
        for c in 0..<routing.cols.count {
            XCTAssertEqual(routing.header.column(at: c).width, routing.grid.column(at: c).width, "column \(c)")
        }
    }

    /// A long stage name is cut with an ellipsis in its field, and a long output route name in the
    /// Warnings list, whose reason is a short line of its own.
    func testALongStageNameIsShortenedAndTheReasonStays() async throws {
        let long = "A very long stage name for the upstage cyclorama projector left half"
        let (rig, sc) = try await open(stages: [(stageA, long, 1920, 1080)])
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        let renamed = await rig.store.send(
            command: Command(
                .object([
                    "type": .string("set_route_property"), "id": .string(stageA),
                    "property": .object(["type": .string("name"), "value": .string(long)]),
                ])))
        guard case .success = renamed else { return XCTFail("\(renamed)") }
        await settled(sc) {
            pane.nameFields.count == 1 && routing.shown?.first?.name == long
        }
        XCTAssertEqual(pane.nameFields[0].lineBreakMode, .byTruncatingTail)
        let row = try XCTUnwrap(WarningRows.make(store: rig.store).first { $0.id == "v:\(stageA)" })
        XCTAssertEqual(row.detail, loc("warnings.stage.noDisplay"), "the reason whole, on a line of its own")
        XCTAssertTrue(row.title.contains("…"), row.title)
        XCTAssertFalse(row.title.contains(long), row.title)
    }

    /// Flow 7 without the settings window: a show whose stage has no display on this Mac is
    /// opened and its main window alone shows the stage's warning (the Warnings list and the
    /// footer's count), from what the engine sends on connecting; and again on a new engine (an
    /// engine relaunched under the app: a fresh connection and store).
    func testAStageWithoutADisplayWarnsInTheMainWindowWithoutTheSettingsWindow() async throws {
        // The warning names the stage's output route.
        let warning = String(format: loc("warnings.stage"), "Output 1")
        var engines = [engine!]
        for round in 1...2 {
            let rig = try await openShow(stages: [(stageA, "Cyc", 1920, 1080)], on: engines[round - 1])
            let wc = WorkspaceWindowController(store: rig.store)
            wc.window?.contentView?.layoutSubtreeIfNeeded()
            await assertEventually("round \(round): the stage's warning is listed") {
                // The stepped engine's clock moves only when the test moves it.
                try? await rig.advance(0.2)
                return WarningRows.make(store: rig.store).contains {
                    $0.title == warning && $0.detail == loc("warnings.stage.noDisplay")
                }
            }
            let rows = WarningRows.make(store: rig.store).count
            XCTAssertEqual(wc.footer.warningsButton.title, "\(rows)", "round \(round)")
            XCTAssertFalse(wc.footer.warningsButton.isHiddenOrHasHiddenAncestor, "round \(round)")
            wc.close()
            if round == 1 {
                engine.stop()
                engine = try await TestEngine.start(displays: Self.displays)
                engines.append(engine)
            }
        }
    }

    /// Flow 8: two stages on the same display: the layer typed for each orders them, as the
    /// display shows (each stage carries its own test card frame, read back from the display);
    /// swapping the layers swaps the picture; a layer outside 0 to 1000 is refused with a line and
    /// sends nothing.
    func testTheLayerFieldOrdersStagesOnOneDisplayAndRefusesOutOfRangeValues() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Mary", 1920, 1080), (stageB, "Angelica", 1920, 1080)])
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        await settled(sc) { pane.nameFields.count == 2 && routing.displayPopups.count == 2 }
        let editors = [sc.openStageEditor(ModelID(stageA)), sc.openStageEditor(ModelID(stageB))]
        for (i, stage) in [stageA, stageB].enumerated() {
            let popup = routing.displayPopups[i]
            popup.selectItem(withTitle: "Virtual V1 (1920 × 1080)")
            _ = popup.sendAction(popup.action, to: popup.target)
            await settled(sc) { routing.shown?[i].display == "V1" }
            editors[i].blackCheck.performClick(nil)
            await settled(sc) { rig.store.model?.stages[i].raw["keep_black"] == .bool(true) }
            let frame: UInt16 = i == 0 ? 111 : 222
            guard
                case .success = await rig.client.send({
                    .request(id: $0, .stageTestCard(stage: ModelID(stage), frame: frame))
                })
            else { return XCTFail("test card") }
        }
        func onTop() async -> UInt16? {
            guard case .success(let ok) = await engine.request(.displayProbe(display: "V1", points: [[0.5, 0.5]])),
                case .stageProbe(let frame, _)? = ok.data
            else { return nil }
            return frame
        }
        func type(_ layer: String, into row: Int) {
            let field = editors[row].layerField
            field.stringValue = layer
            editors[row].controlTextDidEndEditing(
                Notification(name: NSControl.textDidEndEditingNotification, object: field))
        }
        func layer(_ row: Int) -> Double? { rig.store.model?.stages[row].raw["layer"]?.doubleValue }
        // Angelica raised to layer 100: Angelica's picture is on top.
        type("100", into: 1)
        await settled(sc) { layer(1) == 100 }
        await assertEventually("Angelica on top") { await onTop() == 222 }
        // The layers swapped: Mary's picture is on top.
        type("200", into: 0)
        await settled(sc) { layer(0) == 200 }
        await assertEventually("Mary on top") { await onTop() == 111 }
        // Out of range: refused in the editor, nothing sent, the picture as it was.
        type("1001", into: 1)
        XCTAssertEqual(editors[1].messageLabel.stringValue, loc("settings.video.badLayer"))
        XCTAssertEqual(editors[1].layerField.stringValue, "100")
        let onTopNow = await onTop()
        XCTAssertEqual(onTopNow, 111)
    }

    // MARK: A stage's pixel size (#674)

    /// Types `text` into `field` and leaves it, as the operator's Tab or Return does.
    private func type(_ text: String, into field: NSTextField, _ pane: VideoSettingsPane) {
        field.stringValue = text
        pane.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: field))
    }

    /// As `type(_:into:_:)`, in a stage editor's field.
    private func type(_ text: String, into field: NSTextField, _ editor: StageEditorWindowController) {
        field.stringValue = text
        editor.controlTextDidEndEditing(Notification(name: NSControl.textDidEndEditingNotification, object: field))
    }

    /// Picks `title` from `popup` (a pull-down's item too), as the operator's choice in its menu.
    private func choose(_ title: String, in popup: NSPopUpButton, line: UInt = #line) {
        guard let item = popup.menu?.items.first(where: { $0.title == title && !$0.isSeparatorItem }) else {
            return XCTFail("no item \"\(title)\" in \(popup.itemTitles)", line: line)
        }
        popup.select(item)
        _ = popup.sendAction(popup.action, to: popup.target)
    }

    /// The colours display `display` shows at `points`.
    private func displayColours(_ display: String, _ points: [[Double]]) async -> [[UInt8]] {
        guard case .success(let ok) = await engine.request(.displayProbe(display: display, points: points)),
            case .stageProbe(_, let colours)? = ok.data
        else { return [] }
        return colours
    }

    /// Opens `editor`'s resize dialog (off screen) and types `width` (and `height` when given) with the
    /// shape box set to `keepShape`, regions handled by `mode`; OK when `ok`.
    @discardableResult
    private func resize(
        _ editor: StageEditorWindowController, width: String, height: String? = nil, keepShape: Bool = false,
        mode: ResizeStageDialog.Mode = .scale, ok: Bool = true
    ) throws -> ResizeStageDialog {
        editor.resizeClicked()
        let dialog = try XCTUnwrap(editor.resizeDialog, "the dialog is up")
        dialog.keepShapeCheck.state = keepShape ? .on : .off
        dialog.modePopup.selectItem(at: mode == .scale ? 0 : 1)
        dialog.widthField.stringValue = width
        dialog.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: dialog.widthField))
        if let height {
            dialog.heightField.stringValue = height
            dialog.controlTextDidChange(
                Notification(name: NSControl.textDidChangeNotification, object: dialog.heightField))
        }
        if ok { dialog.okClicked() }
        return dialog
    }

    /// #674 flow 1, #813 G6 and #860 B7: a stage's size is changed from its editor's resize dialog,
    /// regions scaled: its row and the editor's size text show the new size, its region follows it
    /// (still the whole stage) and still fills its route on V1, and one undo puts both back.
    func testStageEditorResizeScalesRegionsOneUndo() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        await settled(sc) { pane.sizeLabels.count == 1 && routing.displayPopups.count == 1 }
        let editor = sc.openStageEditor(ModelID(stageA))
        XCTAssertEqual(editor.sizeLabel.stringValue, "1920 × 1080")
        let popup = routing.displayPopups[0]
        popup.selectItem(withTitle: "Virtual V1 (1920 × 1080)")
        _ = popup.sendAction(popup.action, to: popup.target)
        await settled(sc) { routing.shown?.first?.display == "V1" }
        guard
            case .success = await rig.client.send({ .request(id: $0, .stageTestCard(stage: ModelID(stageA), frame: 7)) }
            )
        else { return XCTFail("test card") }
        let red: [UInt8] = [255, 0, 0, 255]
        let black: [UInt8] = [0, 0, 0, 255]
        // Near V1's left edge, then a little further in: the card's red quadrant both, the
        // stage filling the display.
        let points: [[Double]] = [[0.05, 0.3], [0.3, 0.3]]
        await assertEventually("the card fills V1") { await self.displayColours("V1", points) == [red, red] }
        // The shape kept: the height follows the width typed; unticked it does not.
        let kept = try resize(editor, width: "960", keepShape: true, ok: false)
        XCTAssertEqual(kept.heightField.stringValue, "540", "the height follows with the shape kept")
        kept.cancelButton.performClick(nil)
        XCTAssertNil(editor.resizeDialog, "Cancel takes it down")
        await editor.editing?.value
        XCTAssertEqual(rig.store.document?.canUndo, false, "Cancel sent nothing")
        try resize(editor, width: "1080")
        await settled(sc) { pane.shown?.first?.width == 1080 }
        await editor.editing?.value
        editor.render()
        XCTAssertEqual(pane.sizeLabels[0].stringValue, "1080 × 1080")
        XCTAssertEqual(editor.sizeLabel.stringValue, "1080 × 1080")
        XCTAssertEqual(editor.messageLabel.stringValue, "")
        XCTAssertEqual(editor.regions.map(\.bounds), [RegionBounds(x: 0, y: 0, width: 1080, height: 1080)])
        XCTAssertEqual(editor.canvas.regionFrames, [editor.canvas.stageFrame], "the region still covers the stage")
        await assertUndoNames("resize_stage", rig.store)
        await assertEventually("the square stage's region still fills V1") {
            await self.displayColours("V1", points + [[0.5, 0.05]]) == [red, red, black]
        }
        _ = await rig.store.undo()
        await settled(sc) { pane.shown?.first?.width == 1920 }
        editor.render()
        XCTAssertEqual(editor.sizeLabel.stringValue, "1920 × 1080")
        XCTAssertEqual(editor.regions.map(\.bounds), [RegionBounds(x: 0, y: 0, width: 1920, height: 1080)])
        await assertEventually("back across V1") { await self.displayColours("V1", points) == [red, red] }
    }

    /// #674 flow 2 and #860 B6: the resize dialog has the width and height, the shape box ticked,
    /// the regions' choice and a picture; a size of 0, above the limit, or not a number keeps it up
    /// with the reason and nothing is sent; Cancel changes nothing; the largest size is taken.
    func testStageEditorResizeDialogControls() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let pane = sc.videoPane
        await settled(sc) { pane.sizeLabels.count == 1 }
        let editor = sc.openStageEditor(ModelID(stageA))
        editor.resizeClicked()
        let dialog = try XCTUnwrap(editor.resizeDialog)
        let window = try XCTUnwrap(dialog.window)
        XCTAssertNil(window.sheetParent, "a window of its own, not a sheet")
        XCTAssertEqual(window.title, loc("resize.title"))
        XCTAssertEqual([dialog.widthField.stringValue, dialog.heightField.stringValue], ["1920", "1080"])
        XCTAssertEqual(dialog.keepShapeCheck.state, .on, "the shape is kept by default")
        XCTAssertEqual(dialog.modePopup.itemTitles, [loc("resize.mode.scale"), loc("resize.mode.cropOrPad")])
        XCTAssertEqual(dialog.preview.newSize, NSSize(width: 1920, height: 1080))
        XCTAssertEqual([dialog.cancelButton.title, dialog.okButton.title], ["Cancel", "OK"])
        XCTAssertEqual(window.defaultButtonCell, dialog.okButton.cell, "Return is OK")
        XCTAssertEqual(dialog.messageLabel.stringValue, "")
        for (text, wide) in [("0", "1920"), ("99999", "1920"), ("abc", "1920")] {
            dialog.widthField.stringValue = text
            dialog.controlTextDidChange(
                Notification(name: NSControl.textDidChangeNotification, object: dialog.widthField))
            XCTAssertEqual(dialog.messageLabel.stringValue, loc("settings.video.badSize"), "\(text) as typed")
            dialog.widthField.stringValue = wide
            dialog.controlTextDidChange(
                Notification(name: NSControl.textDidChangeNotification, object: dialog.widthField))
            XCTAssertEqual(dialog.messageLabel.stringValue, "", "valid again: \(text) cleared")
        }
        dialog.cancelButton.performClick(nil)
        XCTAssertNil(editor.resizeDialog)
        for (text, width) in [("0", true), ("16385", false), ("abc", true), ("-5", false), ("", true)] {
            let d = try resize(editor, width: width ? text : "1920", height: width ? "1080" : text)
            XCTAssertEqual(d.messageLabel.stringValue, loc("settings.video.badSize"), text)
            XCTAssertTrue(editor.resizeDialog === d, "\(text): the dialog stays up")
            d.cancelButton.performClick(nil)
        }
        await editor.editing?.value
        XCTAssertEqual(rig.store.model?.stages.first?.raw["width"]?.doubleValue, 1920)
        XCTAssertEqual(rig.store.document?.canUndo, false, "nothing was sent")
        try resize(editor, width: "1920", height: "16384")
        await settled(sc) { pane.shown?.first?.height == 16384 }
        await editor.editing?.value
        XCTAssertEqual(editor.messageLabel.stringValue, "")
    }

    /// #860 B8: a stage 1920 x 1080 with region A on its left half and B partly past its right
    /// edge once shrunk; resized to 1280 x 720 keeping the regions' size (crop or pad): each keeps
    /// its pixel size and its place about the centre, cut at the new edges; one undo restores both.
    func testStageEditorResizeCropPadKeepsRegions() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920,
            regions: [(regionA, route1, 0, 960), (regionB, nil, 1500, 400)])
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { editor.regionRows.count == 2 }
        let before = editor.regions
        try resize(editor, width: "1280", height: "720", mode: .cropOrPad)
        await editorSettled(sc, editor) { editor.sizeLabel.stringValue == "1280 × 720" }
        // The stage loses 320 a side and 180 above and below: A (0..960 x 0..1080) becomes
        // -320..640 x -180..900, cut to 0..640 x 0..720; B (1500..1900) becomes 1180..1580, cut to 1180..1280.
        XCTAssertEqual(
            editor.regions.map(\.bounds),
            [RegionBounds(x: 0, y: 0, width: 640, height: 720), RegionBounds(x: 1180, y: 0, width: 100, height: 720)])
        XCTAssertEqual(editor.regions.map(\.route), [ModelID(route1), nil], "routes kept")
        await assertUndoNames("resize_stage", rig.store)
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.sizeLabel.stringValue == "1920 × 1080" }
        XCTAssertEqual(editor.regions, before, "one undo restores the size and the regions exactly")
    }

    /// Crop or pad never drops a region: one left wholly outside the smaller stage comes in to the
    /// nearest edge with its size; a larger stage pads round each region, which keeps its place
    /// about the centre.
    func testCropOrPadClampsARegionWhollyOutsideAndPadsAroundTheCentre() {
        let a = RegionRow(id: "a", route: nil, bounds: RegionBounds(x: 1800, y: 0, width: 100, height: 100))
        let b = RegionRow(id: "b", route: nil, bounds: RegionBounds(x: 0, y: 980, width: 100, height: 100))
        let shrunk = ResizeStageDialog.cropOrPad([a, b], from: (1920, 1080), to: (1000, 600))
        XCTAssertEqual(
            shrunk.map(\.bounds),
            [RegionBounds(x: 900, y: 0, width: 100, height: 100), RegionBounds(x: 0, y: 500, width: 100, height: 100)])
        let grown = ResizeStageDialog.cropOrPad([a], from: (1920, 1080), to: (3840, 2160))
        XCTAssertEqual(grown.map(\.bounds), [RegionBounds(x: 2760, y: 540, width: 100, height: 100)])
    }

    /// A layer typed in the stage editor and committed with Return, then undone: the field shows the
    /// layer the undo put back, and a click on another control sends no layer (the undone one stays).
    func testALayerUndoneAfterReturnIsShownAndAClickElsewhereNeverSendsItAgain() async throws {
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080), (stageB, "Side", 1280, 720)])
        let pane = sc.videoPane
        await settled(sc) { pane.sizeLabels.count == 2 }
        let stageEditor = sc.openStageEditor(ModelID(stageA))
        let window = try XCTUnwrap(stageEditor.window)
        XCTAssertTrue(window.makeFirstResponder(stageEditor.layerField))
        try XCTUnwrap(stageEditor.layerField.currentEditor()).string = "400"
        let editor = try XCTUnwrap(stageEditor.layerField.currentEditor() as? NSTextView)
        editor.insertNewline(nil)
        await settled(sc) { rig.store.model?.stages.first?.raw["layer"]?.doubleValue == 400 }
        await stageEditor.editing?.value
        _ = await rig.store.undo()
        await settled(sc) { rig.store.model?.stages.first?.raw["layer"]?.doubleValue == 1 }
        await assertEventually("the undone layer is shown") { stageEditor.layerField.stringValue == "1" }
        XCTAssertNotEqual(stageEditor.layerField.currentEditor()?.string, "400")
        stageEditor.blackCheck.performClick(nil)
        await stageEditor.editing?.value
        await settled(sc) { rig.store.model?.stages.first?.raw["keep_black"] == .bool(true) }
        XCTAssertEqual(rig.store.model?.stages.first?.raw["layer"]?.doubleValue, 1, "no layer sent again")
        XCTAssertEqual(stageEditor.layerField.stringValue, "1")
        XCTAssertEqual(stageEditor.messageLabel.stringValue, "")
    }

    /// In a wide window the name column takes the room the display column leaves, so a long name
    /// reads whole.
    func testALongNameShowsWholeInAWideWindow() async throws {
        let long = "Upstage cyclorama projector for the second act"
        let (_, sc) = try await open(stages: [(stageA, long, 1920, 1080)])
        let pane = sc.videoPane
        await settled(sc) { pane.nameFields.count == 1 }
        let window = try XCTUnwrap(sc.window)
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        window.setContentSize(NSSize(width: 1600, height: 1000))
        window.contentView?.layoutSubtreeIfNeeded()
        window.contentView?.layoutSubtreeIfNeeded()
        let field = pane.nameFields[0]
        XCTAssertLessThanOrEqual(
            try XCTUnwrap(field.cell).cellSize(forBounds: NSRect(x: 0, y: 0, width: 10_000, height: 100)).width,
            field.frame.width, "the whole name fits")
        XCTAssertEqual(pane.header.column(at: 0).width, pane.grid.column(at: 0).width)
        let right = pane.grid.convert(pane.grid.bounds, to: pane.scroll.contentView).maxX
        XCTAssertGreaterThan(right, pane.scroll.contentView.bounds.width - 40, "the table takes the page's width")
    }

    /// At the least window size route names that start alike still read apart: each is drawn whole.
    func testShortRouteNamesReadWholeAtTheLeastSize() async throws {
        let names = ["Main left", "Main L", "Main R"]
        let (_, sc) = try await openRouted(
            routes: [(route1, names[0], 1920, 1080), (route2, names[1], 1280, 720), (stageB, names[2], 1280, 720)],
            width: 1920, regions: [(regionA, route1, 0, 1920)])
        let window = try XCTUnwrap(sc.window)
        sc.tabs.selectTabViewItem(withIdentifier: "videoRouting")
        window.setContentSize(window.contentMinSize)
        window.contentView?.layoutSubtreeIfNeeded()
        window.contentView?.layoutSubtreeIfNeeded()
        let pane = sc.videoRoutingPane
        await settled(sc) { pane.nameFields.count == 3 }
        window.contentView?.layoutSubtreeIfNeeded()
        for (field, name) in zip(pane.nameFields, names) {
            XCTAssertEqual(field.stringValue, name)
            let needed = try XCTUnwrap(field.cell).cellSize(forBounds: NSRect(x: 0, y: 0, width: 10_000, height: 100))
            XCTAssertLessThanOrEqual(needed.width, field.frame.width, "\(name) is cut")
        }
    }

    // MARK: Output routes and stage regions (#813)

    private let route1 = "00000000-0000-0000-0000-00000000b001"
    private let route2 = "00000000-0000-0000-0000-00000000b002"
    private let regionA = "00000000-0000-0000-0000-00000000c001"
    private let regionB = "00000000-0000-0000-0000-00000000c002"
    private let black: [UInt8] = [0, 0, 0, 255]
    private let blue: [UInt8] = [0, 0, 255, 255]
    private let yellow: [UInt8] = [255, 255, 0, 255]

    /// The Demo show with `routes` (`[id, name, width, height]`) and one stage "Stage 1" (id
    /// `stageA`) of `width` x 1080 holding `regions` (`[id, route, x, width]`, each the stage's
    /// whole height), its settings window open; each route in `displays` shown on that display here.
    private func openRouted(
        routes: [(String, String, Int, Int)], width: Int, regions: [(String, String?, Int, Int)],
        displays: [(String, String)] = []
    ) async throws -> (Rig, WorkspaceSettingsWindowController) {
        let stage = stageA
        let rig = try await Rig.open("Demo", on: engine) { folder in
            let file = folder.appendingPathComponent("Demo.openlab")
            var root = try XCTUnwrap(
                JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
            var ws = try XCTUnwrap(root["workspace"] as? [String: Any])
            ws["routes"] = routes.map { ["id": $0.0, "name": $0.1, "width": $0.2, "height": $0.3] as [String: Any] }
            let shapes = regions.map { r -> [String: Any] in
                var d: [String: Any] = ["id": r.0, "x": r.2, "y": 0, "width": r.3, "height": 1080]
                if let route = r.1 { d["route"] = route }
                return d
            }
            ws["stages"] = [
                [
                    "id": stage, "name": "Stage 1", "width": width, "height": 1080, "keep_black": false,
                    "layer": 1, "regions": shapes,
                ] as [String: Any]
            ]
            root["workspace"] = ws
            try JSONSerialization.data(withJSONObject: root).write(to: file)
        }
        if !displays.isEmpty { await displaysListed() }
        for (route, display) in displays {
            guard case .success = await rig.store.setRouteDisplay(ModelID(route), display: display) else {
                XCTFail("display \(display) for \(route)")
                break
            }
        }
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        return (rig, sc)
    }

    /// Returns once the stage host, started with the engine, has listed both virtual displays: a
    /// display is chosen only once it is listed.
    private func displaysListed() async {
        await assertEventually("the stage host listed its displays") {
            guard case .success(let ok) = await self.engine.request(.listDisplays),
                case .displays(let list, _)? = ok.data
            else { return false }
            return list.count == 2
        }
    }

    /// The G4 workspace: Stage 1 at 3840 x 1080, region A (its left half) on Output 1 shown on V1
    /// and region B (its right half) on Output 2 shown on V2; the stage shows its test card.
    private func openG4() async throws -> (Rig, WorkspaceSettingsWindowController) {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080), (route2, "Output 2", 1280, 720)], width: 3840,
            regions: [(regionA, route1, 0, 1920), (regionB, route2, 1920, 1920)],
            displays: [(route1, "V1"), (route2, "V2")])
        guard
            case .success = await rig.client.send({
                .request(id: $0, .stageTestCard(stage: ModelID(self.stageA), frame: 5))
            })
        else {
            XCTFail("test card")
            return (rig, sc)
        }
        return (rig, sc)
    }

    /// AppKit gives a title it is about to cut a frame as much as a fraction of a point narrower than
    /// the title: that one is cut in the middle too, and one whose frame holds it is left whole.
    func testARouteTitleAFractionWiderThanItsFrameIsCutInTheMiddle() {
        let cell = MiddleCutPopUpCell(textCell: "", pullsDown: false)
        let title = NSAttributedString(
            string: "Output (1920 × 1111)", attributes: [.font: NSFont.systemFont(ofSize: 11)])
        let view = NSView(frame: NSRect(x: 0, y: 0, width: 300, height: 22))
        let image = NSImage(size: view.frame.size)
        image.lockFocus()
        defer { image.unlockFocus() }
        let width = title.size().width
        for (room, whole) in [(width + 1, true), (width, true), (width - 0.5, false)] {
            _ = cell.drawTitle(title, withFrame: NSRect(x: 0, y: 0, width: room, height: 16), in: view)
            XCTAssertEqual(cell.drawnTitle == title.string, whole, "\(room - width) pt to spare: \(cell.drawnTitle)")
        }
    }

    /// At the stage editor's least width the route column shows a region with no route, and a short route
    /// with its display, whole, so the two routes' menus read apart; wider too.
    func testTheStageEditorsRouteMenusReadApartAtItsLeastWidth() async throws {
        let (_, sc) = try await openG4()
        let editor = sc.openStageEditor(ModelID(stageA))
        let window = try XCTUnwrap(editor.window)
        await assertEventually { editor.regionRoutePopups.count == 2 }
        for width in [1100, window.contentMinSize.width] {
            window.setContentSize(NSSize(width: width, height: window.contentMinSize.height))
            window.contentView?.layoutSubtreeIfNeeded()
            for popup in editor.regionRoutePopups {
                _ = try renderView(popup)
                XCTAssertEqual(
                    (popup.cell as? MiddleCutPopUpCell)?.drawnTitle, popup.titleOfSelectedItem, "whole at \(width)")
                let none = NSPopUpButton(frame: .zero, pullsDown: false)
                none.controlSize = popup.controlSize
                none.font = popup.font
                none.addItem(withTitle: loc("stageEditor.noRoute"))
                XCTAssertLessThanOrEqual(none.cell?.cellSize.width ?? 0, popup.bounds.width, "at \(width)")
            }
        }
        let drawn = try editor.regionRoutePopups.map { popup in
            let image = try renderView(popup)
            return try XCTUnwrap(image.representation(using: .png, properties: [:]))
        }
        XCTAssertNotEqual(drawn[0], drawn[1], "\(editor.regionRoutePopups.map { $0.titleOfSelectedItem ?? "" })")
        XCTAssertEqual(
            editor.regionRoutePopups.map(\.toolTip), ["Output 1 (Virtual V1)", "Output 2 (Virtual V2)"],
            "the whole title on a hover")
    }

    /// What V1 and V2 show low in their middle: the card's lower-left (blue) quadrant on V1 and
    /// its lower-right (yellow) on V2 while each shows its half of the G4 stage; black where a
    /// display shows nothing.
    private func lowerMiddles() async -> [[UInt8]] {
        let v1 = await displayColours("V1", [[0.5, 0.8]])
        let v2 = await displayColours("V2", [[0.5, 0.8]])
        return v1 + v2
    }

    /// Waits until the stage editor shows what the engine holds. A failure names the call's line and
    /// what the first region's warp was at the end (a failed wait is otherwise the same message for
    /// every call).
    private func editorSettled(
        _ sc: WorkspaceSettingsWindowController, _ editor: StageEditorWindowController,
        _ why: String = "the stage editor caught up", line: UInt = #line, _ ok: @escaping @MainActor () -> Bool
    ) async {
        let settled = await eventually {
            await editor.editing?.value
            await sc.videoPane.pending?.value
            await sc.videoRoutingPane.pending?.value
            await sc.videoPane.refresh()
            editor.render()
            return ok()
        }
        if !settled {
            let w = editor.regions.first.flatMap { RegionWarp(json: $0.warp) }
            XCTFail(
                "\(why): the first region's warp was identity \(w?.isIdentity ?? true), corner \(w?.points[3] ?? .zero)",
                line: line)
        }
    }

    /// A press of the mouse at `at` (window coordinates) in `editor`'s window.
    private func press(_ editor: StageEditorWindowController, at: NSPoint = .zero) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown, location: at, modifierFlags: [], timestamp: 0,
                windowNumber: editor.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
    }

    /// The titles of a pop-up's items, separators left out.
    private func titles(_ popup: NSPopUpButton) -> [String] {
        (popup.menu?.items ?? []).filter { !$0.isSeparatorItem }.map(\.title)
    }

    /// #813 N1: a Mac with a main display V1 and a second display V2, a new workspace → Output
    /// Routing lists one route, Output 1, sized as V1, on V1, filling it, not turned; Video Outputs
    /// lists Stage 1, the same size, its displays column naming V1; its editor shows one region A
    /// covering the whole stage, sent to Output 1.
    func testN1ANewWorkspaceHasARouteForEachDisplayAndStage1FillingTheMainOne() async throws {
        await assertEventually("the stage host listed its displays") {
            guard case .success(let ok) = await self.engine.request(.listDisplays),
                case .displays(let list, _)? = ok.data
            else { return false }
            return list.count == 2
        }
        guard case .success(let ok) = await engine.request(.new), case .opened(let doc)? = ok.data else {
            return XCTFail("new")
        }
        let rig = Rig(engine: engine, workspace: doc)
        guard await rig.connect() else { return XCTFail("connect") }
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        await settled(sc) {
            pane.nameFields.count == 1 && routing.displayPopups.count == 2 && !pane.deviceCells.isEmpty
        }
        XCTAssertEqual(routing.nameFields.map(\.stringValue), ["Output 1", "Output 2"], "a route for each display")
        XCTAssertEqual(routing.sizeLabels.map(\.stringValue), ["1920 × 1080", "1280 × 720"])
        XCTAssertEqual(
            routing.displayPopups.map { $0.titleOfSelectedItem },
            ["Virtual V1 (1920 × 1080)", "Virtual V2 (1280 × 720)"])
        XCTAssertEqual(
            routing.layoutPopups.map { $0.title }, Array(repeating: loc("settings.video.layout.full"), count: 2))
        XCTAssertEqual(routing.shown?.map(\.scaling), ["fill", "fill"])
        XCTAssertEqual(routing.warningLabels.map(\.stringValue), ["", ""], "no warning: shown")
        XCTAssertEqual(rig.store.model?.routes.first?.raw["rotation"]?.doubleValue ?? 0, 0, "not turned")
        XCTAssertEqual(pane.nameFields.map(\.stringValue), ["Stage 1"])
        XCTAssertEqual(pane.sizeLabels.map(\.stringValue), ["1920 × 1080"])
        XCTAssertEqual(pane.deviceCells.map(\.stringValue), ["Virtual V1"])
        XCTAssertTrue(pane.emptyLabel.isHidden)
        let stage = try XCTUnwrap(rig.store.model?.stages.first?.id)
        pane.editButtons[0].performClick(nil)
        let editor = try XCTUnwrap(sc.stageEditors[stage])
        XCTAssertEqual(editor.regionChips.map(\.letter), ["A"])
        XCTAssertEqual(editor.regionRoutePopups.map { $0.titleOfSelectedItem }, ["Output 1 (Virtual V1)"])
        XCTAssertEqual(editor.canvas.regionFrames, [editor.canvas.stageFrame], "A covers the whole stage")
        XCTAssertEqual(editor.canvas.regions.map(StageCanvasView.label), ["A → Output 1"])
        XCTAssertEqual(
            [editor.regionWidthField, editor.regionHeightField, editor.lowerLeftXField, editor.lowerLeftYField]
                .map(\.stringValue), ["1920", "1080", "-960", "-540"])
    }

    /// #813 N2 (the app's part): openLab with no video output on this Mac (no displays listed), a
    /// new workspace → Output 1 (1920 x 1080) and Stage 1 with its region exist as in N1; the
    /// route's row says it has no display on this Mac, and the stage's row that it is shown on none.
    func testN2ANewWorkspaceWithNoDisplaysSaysItsRouteHasNoDisplayHere() async throws {
        engine.stop()
        engine = try await TestEngine.start()
        guard case .success(let ok) = await engine.request(.new), case .opened(let doc)? = ok.data else {
            return XCTFail("new")
        }
        let rig = Rig(engine: engine, workspace: doc)
        guard await rig.connect() else { return XCTFail("connect") }
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        await settled(sc) { self.noDisplayReported(rig) && pane.shown?.count == 1 }
        XCTAssertEqual(routing.nameFields.map(\.stringValue), ["Output 1"])
        XCTAssertEqual(routing.sizeLabels.map(\.stringValue), ["1920 × 1080"])
        XCTAssertEqual(routing.displayPopups.map { $0.titleOfSelectedItem }, [loc("settings.video.displayNone")])
        XCTAssertEqual(routing.warningLabels.map(\.stringValue), [""], "the pop-up says none; no line under the row")
        XCTAssertEqual(pane.nameFields.map(\.stringValue), ["Stage 1"])
        XCTAssertEqual(
            pane.deviceCells.map(\.stringValue), [String(format: loc("video.route.noDisplayNamed"), "Output 1")])
        XCTAssertEqual(pane.warningLabels.map(\.stringValue), [loc("settings.video.warn.stageNoDisplay")])
        let editor = sc.openStageEditor(try XCTUnwrap(rig.store.model?.stages.first?.id))
        XCTAssertEqual(editor.regionRoutePopups.map { $0.titleOfSelectedItem }, ["Output 1 (no display)"])
        XCTAssertEqual(editor.canvas.regionFrames, [editor.canvas.stageFrame])
    }

    /// #813 R1: two displays, the N1 workspace → the add-route pop-up offers each display and a
    /// route on none; choosing V2 adds "Output 2", sized as V2, on V2, filling it, not turned.
    /// Undo removes it; redo brings it back, still on V2.
    func testR1ChoosingADisplayFromTheAddRoutePopUpAddsOutput2OnItAndUndoRedoKeepIt() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920, regions: [(regionA, route1, 0, 1920)],
            displays: [(route1, "V1")])
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.nameFields.count == 1 }
        XCTAssertEqual(
            titles(routing.addPopup),
            [
                loc("settings.video.newRoute.key"), loc("settings.video.addRouteWith"), "   Virtual V1 (1920 × 1080)",
                "   Virtual V2 (1280 × 720)", loc("settings.video.addRouteNone"),
            ])
        choose("   Virtual V2 (1280 × 720)", in: routing.addPopup)
        await settled(sc) { routing.shown?.count == 2 && routing.shown?.last?.display == "V2" }
        XCTAssertEqual(routing.nameFields.map(\.stringValue), ["Output 1", "Output 2"])
        XCTAssertEqual(routing.sizeLabels.last?.stringValue, "1280 × 720")
        XCTAssertEqual(routing.displayPopups.last?.titleOfSelectedItem, "Virtual V2 (1280 × 720)")
        XCTAssertEqual(routing.shown?.last?.scaling, "fill")
        XCTAssertEqual(rig.store.model?.routes.last?.raw["rotation"]?.doubleValue ?? 0, 0)
        await assertUndoNames("add_route", rig.store)
        _ = await rig.store.undo()
        await settled(sc) { routing.shown?.count == 1 }
        _ = await rig.store.redo()
        await settled(sc) { routing.shown?.count == 2 && routing.shown?.last?.display == "V2" }
        XCTAssertEqual(routing.displayPopups.last?.titleOfSelectedItem, "Virtual V2 (1280 × 720)", "still on V2")
        // With no display: 1920 x 1080 on none.
        choose(loc("settings.video.addRouteNone"), in: routing.addPopup)
        await settled(sc) { routing.shown?.count == 3 }
        XCTAssertEqual(routing.nameFields.last?.stringValue, "Output 3")
        XCTAssertEqual(routing.sizeLabels.last?.stringValue, "1920 × 1080")
        XCTAssertEqual(routing.displayPopups.last?.titleOfSelectedItem, loc("settings.video.displayNone"))
    }

    /// #887: the layout menu's items each carry a small picture of where they lie on a display: Full
    /// fills it, a layout shows its grid, a part has its cell filled and no other.
    func testLayoutMenuItemsHaveAPictureOfTheirPartOfTheScreen() async throws {
        let (_, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920, regions: [(regionA, route1, 0, 1920)],
            displays: [(route1, "V1")])
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.layoutPopups.count == 1 }
        let items = try XCTUnwrap(routing.layoutPopups.first?.menu?.items)
        let drawn = items.dropFirst().filter { !$0.isSeparatorItem && $0.isEnabled }
        XCTAssertFalse(drawn.isEmpty)
        XCTAssertTrue(drawn.allSatisfy { $0.image?.isTemplate == true }, "every layout item has its picture")
        let grid = try XCTUnwrap(items.first { $0.title == "2 × 2" })
        let parts = try XCTUnwrap(grid.submenu?.items)
        XCTAssertEqual(parts.count, 4)
        XCTAssertTrue(parts.allSatisfy { $0.image != nil }, "each part has one")
        // Which cell is filled: the part's picture differs from every other part's.
        func pixels(_ image: NSImage?) -> Data? { image?.tiffRepresentation }
        XCTAssertEqual(Set(parts.compactMap { pixels($0.image) }).count, 4, "each part is drawn differently")
    }

    /// #887: a route added on a display shows no warning while its display is being chosen: the rows
    /// drawn at every step carry none.
    func testNoWarningFlashesUnderARouteAddedOnADisplay() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920, regions: [(regionA, route1, 0, 1920)],
            displays: [(route1, "V1")])
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.nameFields.count == 1 }
        var warnings: [String] = []
        let watch = rig.store.$model.sink { _ in
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    warnings += (routing.shown ?? []).compactMap { r in r.warning.map { "\(r.name): \($0)" } }
                }
            }
        }
        let watchOutputs = rig.store.$videoOutputs.sink { _ in
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    warnings += (routing.shown ?? []).compactMap { r in r.warning.map { "\(r.name): \($0)" } }
                }
            }
        }
        defer {
            watch.cancel()
            watchOutputs.cancel()
        }
        choose("   Virtual V2 (1280 × 720)", in: routing.addPopup)
        await settled(sc) { routing.shown?.count == 2 && routing.shown?.last?.display == "V2" }
        // The pane clears the route's settling mark on the push that reports the display, so the
        // push has been seen once the row shows it; rows drawn on the way carry no warning.
        await settled(sc) { routing.shown?.last?.display == "V2" && !routing.isSettling }
        XCTAssertEqual(warnings, [], "no warning drawn while the route was added")
        XCTAssertEqual(routing.warningLabels.map(\.stringValue), ["", ""])
    }

    /// #888-adjacent, #887: the route editor's rear projection box is ticked from the route, and OK
    /// sends it as one undo step named for it; unticked and OK again undoes the mirror.
    func testRouteEditorRearProjectionTickIsSavedPerRouteAsOneStep() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920, regions: [(regionA, route1, 0, 1920)],
            displays: [(route1, "V1")])
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.nameFields.count == 1 }
        let editor = try XCTUnwrap(sc.openRouteEditor(try XCTUnwrap(rig.store.model?.routes.first?.id)))
        XCTAssertEqual(editor.rearCheck.state, .off)
        XCTAssertEqual(editor.rearCheck.title, loc("routeEditor.rear"))
        editor.rearCheck.performClick(nil)
        editor.okButton.performClick(nil)
        await editor.saving?.value
        XCTAssertEqual(rig.store.model?.routes.first?.raw["rear_projection"], .bool(true))
        await assertUndoNames("route_rear_projection", rig.store)
        let again = try XCTUnwrap(sc.openRouteEditor(try XCTUnwrap(rig.store.model?.routes.first?.id)))
        XCTAssertEqual(again.rearCheck.state, .on, "shown ticked when it is saved")
        again.cancelButton.performClick(nil)
        _ = await rig.store.undo()
        await settled(sc) { rig.store.model?.routes.first?.raw["rear_projection"] != .bool(true) }
    }

    /// #813 R2: route rows shown → a new name typed in Output 2's name cell and Return: the row and
    /// every region route pop-up of the stage editor show it. An empty name is refused and the old
    /// name comes back. Two routes may share a name.
    func testR2ARouteRenamedInPlaceShowsInTheRowAndTheRegionPopUpsAndAnEmptyNameIsRefused() async throws {
        let (rig, sc) = try await openG4()
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.nameFields.count == 2 }
        let editor = sc.openStageEditor(ModelID(stageA))
        type("Projector", into: routing.nameFields[1], routing)
        await settled(sc) { routing.shown?.last?.name == "Projector" }
        XCTAssertEqual(routing.nameFields[1].stringValue, "Projector")
        await editorSettled(sc, editor) {
            editor.regionRoutePopups.last?.titleOfSelectedItem == "Projector (Virtual V2)"
        }
        XCTAssertEqual(
            titles(editor.regionRoutePopups[0]),
            [loc("stageEditor.noRoute"), "Output 1 (Virtual V1)", "Projector (Virtual V2)"])
        XCTAssertEqual(editor.canvas.regions.map(StageCanvasView.label), ["A → Output 1", "B → Projector"])
        await assertUndoNames("rename_route", rig.store)
        // Empty: refused, the old name back.
        type("  ", into: routing.nameFields[1], routing)
        XCTAssertEqual(routing.messageLabel.stringValue, loc("settings.video.badRouteName"))
        XCTAssertEqual(routing.nameFields[1].stringValue, "Projector")
        // The same name as Output 1: taken.
        type("Output 1", into: routing.nameFields[1], routing)
        await settled(sc) { routing.shown?.last?.name == "Output 1" }
        XCTAssertEqual(routing.nameFields.map(\.stringValue), ["Output 1", "Output 1"])
        XCTAssertEqual(routing.messageLabel.stringValue, "")
        await editorSettled(sc, editor) { self.titles(editor.regionRoutePopups[0]).last == "Output 1 (Virtual V2)" }
        XCTAssertEqual(
            titles(editor.regionRoutePopups[0]),
            [loc("stageEditor.noRoute"), "Output 1 (Virtual V1)", "Output 1 (Virtual V2)"])
    }

    /// #813 R3: two routes → Output 2 dragged by its handle above Output 1: the rows swap, the
    /// region route pop-ups list the routes in the new order, and Undo puts them back.
    func testR3DraggingOutput2AboveOutput1SwapsTheRowsAndThePopUpsAndUndoPutsThemBack() async throws {
        let (rig, sc) = try await openG4()
        let routing = sc.videoRoutingPane
        sc.tabs.selectTabViewItem(withIdentifier: "videoRouting")
        await settled(sc) { routing.handles.count == 2 }
        let window = try XCTUnwrap(sc.window)
        window.contentView?.layoutSubtreeIfNeeded()
        let editor = sc.openStageEditor(ModelID(stageA))
        let handle = routing.handles[1]
        let from = handle.convert(NSPoint(x: handle.bounds.midX, y: handle.bounds.midY), to: nil)
        XCTAssertTrue(window.contentView?.hitTest(from) === handle, "a press there lands on the handle")
        let top = routing.nameFields[0].convert(routing.nameFields[0].bounds, to: routing.holder)
        let to = routing.holder.convert(NSPoint(x: 40, y: top.minY + 1), to: nil)
        func event(_ type: NSEvent.EventType, _ at: NSPoint) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: at, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                    context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
        }
        handle.mouseDown(with: try event(.leftMouseDown, from))
        handle.mouseDragged(with: try event(.leftMouseDragged, to))
        XCTAssertFalse(routing.dropLine.isHidden, "the line shows where it goes")
        XCTAssertLessThanOrEqual(routing.dropLine.frame.maxY, top.minY + 1, "above Output 1")
        handle.mouseUp(with: try event(.leftMouseUp, to))
        XCTAssertTrue(routing.dropLine.isHidden)
        await settled(sc) { routing.shown?.first?.name == "Output 2" }
        XCTAssertEqual(routing.nameFields.map(\.stringValue), ["Output 2", "Output 1"])
        await assertUndoNames("move_route", rig.store)
        await editorSettled(sc, editor) {
            self.titles(editor.regionRoutePopups[0]).dropFirst().first == "Output 2 (Virtual V2)"
        }
        XCTAssertEqual(
            titles(editor.regionRoutePopups[0]),
            [loc("stageEditor.noRoute"), "Output 2 (Virtual V2)", "Output 1 (Virtual V1)"])
        XCTAssertEqual(
            Array(titles(editor.newRegionPopup).dropFirst()),
            ["On Output 2 (Virtual V2)", "On Output 1 (Virtual V1)", loc("stageEditor.newRegionNone")])
        // Let go where it already is: nothing is sent.
        routing.move(from: 0, toGap: 1)
        await routing.pending?.value
        XCTAssertEqual(rig.store.document?.undoName, "move_route")
        _ = await rig.store.undo()
        await settled(sc) { routing.shown?.first?.name == "Output 1" }
        XCTAssertEqual(routing.nameFields.map(\.stringValue), ["Output 1", "Output 2"])
        await editorSettled(sc, editor) {
            self.titles(editor.regionRoutePopups[0]).dropFirst().first == "Output 1 (Virtual V1)"
        }
    }

    /// A route removed while its editor is up (by another client or an undo): OK is refused with
    /// the route named as gone, never by its id.
    func testTheRouteEditorOfARouteRemovedMeanwhileSaysItIsGone() async throws {
        let (rig, sc) = try await openG4()
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.editButtons.count == 2 }
        routing.editButtons[1].performClick(nil)
        let editor = try XCTUnwrap(sc.routeEditor)
        let gone = editor.routeID
        guard case .success = await rig.store.send(command: .removeRoute(gone)) else { return XCTFail("remove") }
        await settled(sc) { rig.store.model?.routes.contains { $0.id == gone } == false }
        editor.widthField.stringValue = "1000"
        editor.okButton.performClick(nil)
        await editor.saving?.value
        XCTAssertEqual(editor.messageLabel.stringValue, loc("settings.video.routeGone"))
        XCTAssertFalse(editor.messageLabel.stringValue.contains(gone.raw), "no id shown")
    }

    /// #813 R8 (the app's part): a route whose display this Mac does not have now → its row names
    /// the display and marks it not connected, with a warning, and the stage's displays column
    /// names it the same way.
    func testR8ARoutesDisplayNotConnectedIsNamedAndMarkedInItsRowWithAWarning() async throws {
        let settings: [String: Any] = [
            "settings_version": 1,
            "workspaces": [
                "00000000-0000-0000-0000-0000000000d1": [
                    "patches": [String: Any](),
                    "routes": [
                        stageA: ["display": "GONE", "name": "Projector", "width": 1920, "height": 1080]
                    ],
                ]
            ],
        ]
        engine.stop()
        engine = try await TestEngine.start(
            displays: Self.displays, settings: try JSONSerialization.data(withJSONObject: settings))
        let (_, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.shown?.first?.warning == loc("settings.video.warn.missing") }
        XCTAssertEqual(routing.displayPopups.first?.titleOfSelectedItem, "Projector (not connected)")
        XCTAssertEqual(routing.warningLabels.map(\.stringValue), [loc("settings.video.warn.missing")])
        XCTAssertEqual(pane.deviceCells.map(\.stringValue), ["Projector (not connected)"])
    }

    /// #813 R9 (the app's part): G4 → Output 2 removed: its row goes; in the stage editor region B
    /// has no route (its pop-up says so, the canvas draws it dashed) and V2 shows nothing while V1
    /// keeps its half. Undo brings Output 2 back on V2 with region B on it.
    func testR9RemovingARouteLeavesItsRegionWithNoneDashedAndUndoPutsItBackOnItsDisplay() async throws {
        let (rig, sc) = try await openG4()
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.removeButtons.count == 2 }
        let editor = sc.openStageEditor(ModelID(stageA))
        await assertEventually("both halves shown") { await self.lowerMiddles() == [self.blue, self.yellow] }
        routing.removeButtons[1].performClick(nil)
        await settled(sc) { routing.shown?.count == 1 }
        XCTAssertEqual(routing.nameFields.map(\.stringValue), ["Output 1"])
        await assertUndoNames("remove_route", rig.store)
        await editorSettled(sc, editor) {
            editor.regionRoutePopups.last?.titleOfSelectedItem == loc("stageEditor.noRoute")
        }
        XCTAssertNil(editor.canvas.regions[1].route, "B drawn dashed")
        XCTAssertEqual(editor.canvas.regions.map(StageCanvasView.label)[1], "B", "the letter alone")
        await assertEventually("V2 freed, V1 plays on") { await self.lowerMiddles() == [self.blue, self.black] }
        _ = await rig.store.undo()
        await settled(sc) { routing.shown?.count == 2 && routing.shown?.last?.display == "V2" }
        XCTAssertEqual(routing.displayPopups.last?.titleOfSelectedItem, "Virtual V2 (1280 × 720)")
        await editorSettled(sc, editor) {
            editor.regionRoutePopups.last?.titleOfSelectedItem == "Output 2 (Virtual V2)"
        }
        XCTAssertNotNil(editor.canvas.regions[1].route)
        await assertEventually("both halves back") { await self.lowerMiddles() == [self.blue, self.yellow] }
    }

    /// A region lies inside a stage only when every pixel of it does; the test never overflows, so
    /// a typed size of any value is judged, not trapped on.
    func testRegionBoundsInsideAtItsEdges() {
        let stage = (3840, 1080)
        func inside(_ x: Int, _ y: Int, _ w: Int, _ h: Int) -> Bool {
            RegionBounds(x: x, y: y, width: w, height: h).inside(width: stage.0, height: stage.1)
        }
        XCTAssertTrue(inside(0, 0, 3840, 1080), "an exact fit")
        XCTAssertTrue(inside(3839, 1079, 1, 1), "the last pixel")
        XCTAssertFalse(inside(0, 0, 3841, 1080), "one past the width")
        XCTAssertFalse(inside(0, 0, 3840, 1081), "one past the height")
        XCTAssertFalse(inside(1, 0, 3840, 1080), "moved one right")
        XCTAssertFalse(inside(0, 1, 3840, 1080), "moved one down")
        XCTAssertFalse(inside(-1, 0, 100, 100), "left of the stage")
        XCTAssertFalse(inside(0, -1, 100, 100), "above the stage")
        XCTAssertFalse(inside(0, 0, 0, 10), "no width")
        XCTAssertFalse(inside(0, 0, 10, 0), "no height")
        XCTAssertFalse(inside(1920, 0, Int.max, 1080), "Int.max wide, which a sum would overflow")
        XCTAssertFalse(inside(0, 540, 1920, Int.max), "Int.max high")
        XCTAssertFalse(inside(Int.max, 0, 1, 1), "at Int.max")
    }

    /// The new-region pop-up keeps its menu through a redraw that changes none of its items (a
    /// region selected, an edit answered), so a pick made while it is open is not dropped; a route
    /// renamed does change it.
    func testTheNewRegionMenuIsKeptUnlessItsItemsChange() async throws {
        let (rig, sc) = try await openG4()
        let editor = sc.openStageEditor(ModelID(stageA))
        let menu = try XCTUnwrap(editor.newRegionPopup.menu)
        let titles = editor.newRegionPopup.itemTitles
        // A redraw for the selection moving, and for an edit.
        editor.regionChips[1].mouseDown(with: try press(editor))
        XCTAssertEqual(editor.canvas.selected, 1)
        type("960", into: editor.regionWidthField, editor)
        await editorSettled(sc, editor) { editor.regions[1].bounds.width == 960 }
        XCTAssertTrue(editor.newRegionPopup.menu === menu, "the same menu after the selection and an edit")
        // A route renamed: the items follow it.
        let renamed = await rig.store.send(
            command: .setRoute(ModelID(route1), .object(["type": .string("name"), "value": .string("Front")])))
        guard case .success = renamed else { return XCTFail("\(renamed)") }
        await editorSettled(sc, editor) { editor.newRegionPopup.itemTitles != titles }
        XCTAssertTrue(
            editor.newRegionPopup.itemTitles.contains(
                String(format: loc("stageEditor.newRegionOn"), "Front (Virtual V1)")))
        // The new menu works: a region on the renamed route.
        choose(String(format: loc("stageEditor.newRegionOn"), "Front (Virtual V1)"), in: editor.newRegionPopup)
        await editorSettled(sc, editor) { editor.regionChips.count == 3 }
        XCTAssertEqual(editor.regions.last?.route, ModelID(route1))
    }

    /// #813 G5 (the app's part): G4 → region B's route pop-up set to none: the canvas draws B
    /// dashed, V2 shows nothing while V1 keeps its half, and Stage 1's displays column names V1
    /// only. Undo puts B back on V2.
    func testG5RegionBSetToNoRouteIsDashedFreesV2AndUndoPutsItBack() async throws {
        let (rig, sc) = try await openG4()
        let pane = sc.videoPane
        let editor = sc.openStageEditor(ModelID(stageA))
        await settled(sc) { pane.deviceCells.first?.stringValue == "Virtual V1, Virtual V2" }
        await assertEventually("both halves shown") { await self.lowerMiddles() == [self.blue, self.yellow] }
        choose(loc("stageEditor.noRoute"), in: editor.regionRoutePopups[1])
        await editorSettled(sc, editor) { editor.canvas.regions[1].route == nil }
        XCTAssertEqual(editor.regionRoutePopups[1].titleOfSelectedItem, loc("stageEditor.noRoute"))
        await assertUndoNames("region_route", rig.store)
        await settled(sc) { pane.deviceCells.first?.stringValue == "Virtual V1" }
        await assertEventually("V2 freed, V1 plays on") { await self.lowerMiddles() == [self.blue, self.black] }
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.canvas.regions[1].route == "Output 2" }
        await settled(sc) { pane.deviceCells.first?.stringValue == "Virtual V1, Virtual V2" }
        await assertEventually("B back on V2") { await self.lowerMiddles() == [self.blue, self.yellow] }
    }

    /// #813 G7 (the app's part): a region removed with its button leaves the list and the canvas;
    /// undo brings it back on its route.
    func testG7RemovingARegionTakesItOffTheListAndCanvasAndUndoBringsItBack() async throws {
        let (rig, sc) = try await openG4()
        let editor = sc.openStageEditor(ModelID(stageA))
        editor.regionRemoveButtons[1].performClick(nil)
        await editorSettled(sc, editor) { editor.regionChips.count == 1 }
        XCTAssertEqual(editor.canvas.regions.count, 1)
        await assertUndoNames("remove_region", rig.store)
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.regionChips.count == 2 }
        XCTAssertEqual(editor.regionRoutePopups[1].titleOfSelectedItem, "Output 2 (Virtual V2)")
    }

    /// A new stage or route is "Stage N" or "Output N", one past the highest number in use; a
    /// typed name whose number the engine would not read, or the largest it reads, never
    /// overflows.
    func testNewNamesTakeTheNextNumberAndNeverOverflow() {
        let routes = loc("settings.video.routeName")
        XCTAssertEqual(VideoSettingsPane.nextName(routes, after: []), "Output 1")
        XCTAssertEqual(VideoSettingsPane.nextName(routes, after: ["Output 1", "Output 4", "Cyc"]), "Output 5")
        XCTAssertEqual(VideoSettingsPane.nextName(routes, after: ["Output 99999999999999999999"]), "Output 1")
        XCTAssertEqual(VideoSettingsPane.nextName(routes, after: ["Output 4294967295"]), "Output 4294967295")
        XCTAssertEqual(VideoSettingsPane.nextName(routes, after: ["Output -3", "Output 2"]), "Output 3")
        XCTAssertEqual(VideoSettingsPane.nextName(loc("settings.video.newName"), after: ["Stage 1"]), "Stage 2")
    }

    /// The Output Routing page's button opens this Mac's Displays settings.
    func testTheDisplaysButtonOpensTheMacsDisplaySettings() async throws {
        let (_, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        var urls: [URL] = []
        sc.videoRoutingPane.openURL = { urls.append($0) }
        sc.videoRoutingPane.displaysButton.performClick(nil)
        XCTAssertEqual(urls, [VideoSettingsPane.displaysSettings].compactMap { $0 })
        XCTAssertEqual(urls.first?.scheme, "x-apple.systempreferences")
    }

    /// #842 V4: the Displays Settings button is on the Output Devices page too, in the top row
    /// beside the caption (as on Output Routing), and opens the same settings; the Video Outputs
    /// page has none.
    func testV4TheDisplaysSettingsButtonIsOnBothOutputRoutingAndOutputDevices() async throws {
        let (_, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let devices = sc.videoDevicesPane
        let routing = sc.videoRoutingPane
        for pane in [routing, devices] {
            XCTAssertEqual(pane.displaysButton.title, loc("settings.video.displaysButton"))
            XCTAssertNotNil(pane.displaysButton.superview, "the button is in the page")
            XCTAssertTrue(pane.displaysButton.isDescendant(of: pane.view))
        }
        XCTAssertFalse(sc.videoPane.displaysButton.isDescendant(of: sc.videoPane.view))
        var urls: [URL] = []
        devices.openURL = { urls.append($0) }
        devices.displaysButton.performClick(nil)
        XCTAssertEqual(urls, [VideoSettingsPane.displaysSettings].compactMap { $0 })
    }
}

// MARK: Output route guides (#821; QLab 5 manual pp. 230, 232-233)

extension VideoSettingsTests {
    /// Output 1's and Output 2's default guide colours (given as they were created).
    static let firstGuide: [UInt8] = [0x00, 0xc8, 0xff, 255]
    static let secondGuide: [UInt8] = [0xff, 0x3c, 0xc8, 255]
    static let orange: [UInt8] = [0xff, 0x82, 0x00, 255]

    /// On a 16:9 route filling its display: the top outline, the centre lines' crossing, and a
    /// point clear of every line.
    static let guidePoints: [[Double]] = [[0.5, 0.001], [0.5, 0.5], [0.3, 0.75]]

    /// G4's routes and stage (Output 1 on V1, Output 2 on V2, each a half of Stage 1), nothing
    /// playing and keep-black off: both displays show nothing.
    private func openGuided() async throws -> (Rig, WorkspaceSettingsWindowController) {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080), (route2, "Output 2", 1280, 720)], width: 3840,
            regions: [(regionA, route1, 0, 1920), (regionB, route2, 1920, 1920)],
            displays: [(route1, "V1"), (route2, "V2")])
        await settled(sc) { sc.videoRoutingPane.guideChecks.count == 2 }
        addTeardownBlock { @MainActor in NSColorPanel.shared.close() }
        return (rig, sc)
    }

    /// Clicks route `n`'s guides box (from 0), as the operator does, and waits for the row to show
    /// what the engine then holds.
    private func clickGuides(_ sc: WorkspaceSettingsWindowController, _ n: Int, line: UInt = #line) async {
        let routing = sc.videoRoutingPane
        let want = routing.guideChecks[n].state != .on
        routing.guideChecks[n].performClick(nil)
        await settled(sc) { routing.shown?[n].guides == want && routing.guideChecks[n].state == (want ? .on : .off) }
    }

    /// Picks `colour` for route `n` as the operator does: a click on its swatch opens the colour
    /// panel on the colour it shows, and the panel's pick goes to the route.
    private func pickGuideColour(
        _ sc: WorkspaceSettingsWindowController, _ n: Int, _ colour: [UInt8], line: UInt = #line
    ) async {
        let routing = sc.videoRoutingPane
        let shown = routing.guideSwatches[n].colour.flatMap(GuideSwatch.hex)
        routing.guideSwatches[n].performClick(nil)
        let panel = NSColorPanel.shared
        XCTAssertTrue(panel.isVisible, "the colour panel is up", line: line)
        XCTAssertEqual(GuideSwatch.hex(panel.color), shown, "on the swatch's colour", line: line)
        panel.color = NSColor(
            srgbRed: CGFloat(colour[0]) / 255, green: CGFloat(colour[1]) / 255, blue: CGFloat(colour[2]) / 255,
            alpha: 1)
        routing.guideColourPicked(panel)
        let hex = String(format: "#%02x%02x%02x", colour[0], colour[1], colour[2])
        await settled(sc) { routing.shown?[n].guideColour == hex }
    }

    /// The colour route `n`'s swatch draws.
    private func swatch(_ sc: WorkspaceSettingsWindowController, _ n: Int) -> [UInt8]? {
        guard let c = sc.videoRoutingPane.guideSwatches[n].colour?.usingColorSpace(.sRGB) else { return nil }
        return [c.redComponent, c.greenComponent, c.blueComponent].map { UInt8(($0 * 255).rounded()) } + [255]
    }

    /// Waits until `display` shows `colours` at the guide points.
    private func showsGuides(
        _ display: String, _ colours: [[UInt8]], _ why: String, line: UInt = #line
    ) async {
        await assertEventually(why, line: line) { await self.displayColours(display, Self.guidePoints) == colours }
    }

    /// #821 GD1: Output 1 on V1, nothing playing → its guides box ticked: V1 shows the outline at
    /// its edge and the centre lines in the colour its swatch shows (black between), and V2 is
    /// untouched; unticked: V1 shows nothing again (its window down: the desktop).
    func testGD1TickingOutput1sGuidesDrawsThemOnItsDisplayOnlyAndUntickingClearsIt() async throws {
        let (rig, sc) = try await openGuided()
        let routing = sc.videoRoutingPane
        XCTAssertEqual(routing.guideChecks.map(\.state), [.off, .off])
        XCTAssertEqual(routing.guideChecks.first?.title, loc("settings.video.guides.show"))
        await showsGuides("V1", [black, black, black], "nothing on V1")
        await clickGuides(sc, 0)
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "Output 1's guides on V1")
        XCTAssertEqual(swatch(sc, 0), Self.firstGuide, "the swatch is the colour drawn")
        await showsGuides("V2", [black, black, black], "V2 untouched")
        XCTAssertEqual(
            rig.store.videoOutputs.route(ModelID(route1))?.state?.state, "guides_only",
            "guides alone: the window is see-through")
        await clickGuides(sc, 0)
        await showsGuides("V1", [black, black, black], "cleared")
        await assertEventually("V1's window down") {
            await sc.videoRoutingPane.refresh()
            return rig.store.videoOutputs.route(ModelID(self.route1))?.state?.state == "hidden"
        }
        XCTAssertEqual(routing.messageLabel.stringValue, "")
    }

    /// #821 GD2: Output 2's box alone → only V2 draws guides; Output 1's too → each display its
    /// own in its own colour; Output 2's off → V2 clears and V1 keeps its guides.
    func testGD2EachRoutesGuidesComeAndGoOnItsOwnDisplayInItsOwnColour() async throws {
        let (_, sc) = try await openGuided()
        await clickGuides(sc, 1)
        await showsGuides("V2", [Self.secondGuide, Self.secondGuide, black], "Output 2's on V2")
        await showsGuides("V1", [black, black, black], "V1 untouched")
        await clickGuides(sc, 0)
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "Output 1's on V1")
        await showsGuides("V2", [Self.secondGuide, Self.secondGuide, black], "V2 keeps its own")
        XCTAssertNotEqual(swatch(sc, 0), swatch(sc, 1))
        await clickGuides(sc, 1)
        await showsGuides("V2", [black, black, black], "V2 clears")
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "V1 keeps its guides")
    }

    /// What the name's part of V1 shows: a grid over the top left quarter of a route filling it.
    private func namePattern() async -> [[UInt8]] {
        var grid: [[Double]] = []
        for i in 0..<32 {
            for j in 0..<6 {
                let x: Double = 0.12 + 0.26 * Double(i) / 31
                let y: Double = 0.225 + 0.05 * Double(j) / 5
                grid.append([x, y])
            }
        }
        // A probe reads at most 64 points.
        var colours: [[UInt8]] = []
        for start in stride(from: 0, to: grid.count, by: 64) {
            colours += await displayColours("V1", Array(grid[start..<min(start + 64, grid.count)]))
        }
        return colours
    }

    /// #821 GD3, #887: Output 1 renamed in place while its guides show → the guides stay up and
    /// the name drawn is unchanged: the guides name the display, never the route.
    func testGD3RenamingARouteWhileItsGuidesShowLeavesTheNameDrawnAsTheDisplaysName() async throws {
        let (_, sc) = try await openGuided()
        let routing = sc.videoRoutingPane
        await clickGuides(sc, 0)
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "guides up")
        let before = await namePattern()
        XCTAssertTrue(before.contains(Self.firstGuide), "the name is drawn")
        type("Projector Left", into: routing.nameFields[0], routing)
        await settled(sc) { routing.shown?.first?.name == "Projector Left" }
        let now = await self.namePattern()
        XCTAssertEqual(now, before, "the display's name is drawn, whatever the route is called")
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "the guides stay")
    }

    /// #821 GD4: Output 1 (1920 x 1080) on a 1280 x 1024 display with guides on: filling it, the
    /// outline's top and bottom lie on the display's edges and its sides are cut off; fitted, the
    /// sides lie on the edges and black bars above and below; turned a quarter in the route editor,
    /// the outline turns with it (its long sides now up the display's left and right).
    func testGD4GuidesShowTheRoutesWholeRasterAsItsScalingAndRotationPlaceIt() async throws {
        engine.stop()
        engine = try await TestEngine.start(displays: "V1:1920x1080,V2:1280x1024")
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920, regions: [(regionA, route1, 0, 1920)],
            displays: [(route1, "V2")])
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.guideChecks.count == 1 }
        await clickGuides(sc, 0)
        let edges: [[Double]] = [[0.3, 0.001], [0.3, 0.999], [0.001, 0.3], [0.999, 0.3]]
        let c = Self.firstGuide
        await assertEventually("fill: top and bottom, sides cut off") {
            await self.displayColours("V2", edges) == [c, c, self.black, self.black]
        }
        routing.editButtons[0].performClick(nil)
        let scalingEditor = try XCTUnwrap(sc.routeEditor)
        scalingEditor.scalingPopup.selectItem(withTitle: loc("settings.video.scaling.fit"))
        scalingEditor.okButton.performClick(nil)
        await scalingEditor.saving?.value
        await settled(sc) { routing.shown?.first?.scaling == "fit" }
        // Fitted: 1280 x 720 in the middle, black bars of 152 rows above and below.
        await assertEventually("fit: the sides on the edges, bars above and below") {
            await self.displayColours("V2", edges + [[0.3, 0.149], [0.3, 0.05]])
                == [self.black, self.black, c, c, c, self.black]
        }
        routing.editButtons[0].performClick(nil)
        let editor = try XCTUnwrap(sc.routeEditor)
        editor.rotationPopup.selectItem(withTitle: "90°")
        editor.okButton.performClick(nil)
        await editor.saving?.value
        await settled(sc) { rig.store.model?.routes.first?.raw["rotation"]?.doubleValue == 90 }
        // Turned and fitted: 576 x 1024 standing in the middle, its outline from x 0.275 to 0.725.
        await assertEventually("the outline turned with the route") {
            await self.displayColours("V2", [[0.276, 0.3], [0.724, 0.3], [0.5, 0.001], [0.1, 0.3]])
                == [c, c, c, self.black]
        }
        XCTAssertEqual(routing.guideChecks.first?.state, .on, "still on")
    }

    /// #821 GD7: the swatch opens the colour panel on its colour; a colour picked there redraws
    /// the guides in it at once and the swatch shows it. Output 1's and 2's defaults differ. A
    /// colour picked while the box is unticked draws nothing, and is the colour when it is ticked.
    func testGD7AColourPickedFromTheSwatchRedrawsTheGuidesAndIsUsedWhenTickedLater() async throws {
        let (_, sc) = try await openGuided()
        XCTAssertEqual(swatch(sc, 0), Self.firstGuide)
        XCTAssertEqual(swatch(sc, 1), Self.secondGuide)
        await clickGuides(sc, 0)
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "in its default colour")
        await pickGuideColour(sc, 0, Self.orange)
        await showsGuides("V1", [Self.orange, Self.orange, black], "redrawn in the colour picked")
        XCTAssertEqual(swatch(sc, 0), Self.orange)
        // Picked while unticked: nothing drawn, then used when ticked.
        let green: [UInt8] = [0x20, 0xe0, 0x40, 255]
        await pickGuideColour(sc, 1, green)
        XCTAssertEqual(swatch(sc, 1), green)
        await showsGuides("V2", [black, black, black], "nothing drawn while unticked")
        await clickGuides(sc, 1)
        await showsGuides("V2", [green, green, black], "drawn in the colour picked before")
    }

    /// The colour panel outlives the settings window: a colour picked there after the window
    /// closed and its pages went changes nothing and crashes nothing.
    func testAColourPickedAfterTheSettingsWindowClosedGoesNowhere() async throws {
        let (rig, sc) = try await openGuided()
        weak var gone: VideoSettingsPane?
        do {
            let page = VideoSettingsPane(store: rig.store, section: .routing)
            gone = page
            await page.refresh()
            page.guideSwatches[0].performClick(nil)
            XCTAssertTrue(GuideColourPick.shared.pane === page)
        }
        await assertEventually("the page went") { gone == nil }
        sc.close()
        let panel = NSColorPanel.shared
        panel.color = NSColor(srgbRed: 1, green: 0, blue: 0, alpha: 1)
        XCTAssertTrue(NSApp.sendAction(#selector(GuideColourPick.picked(_:)), to: GuideColourPick.shared, from: panel))
        await rig.sync()
        XCTAssertEqual(
            rig.store.model?.routes.first?.raw["guide_colour"].flatMap { v -> String? in
                if case .string(let hex) = v { return hex } else { return nil }
            }, "#00c8ff", "nothing changed: still the colour it was given")
    }

    /// #821 GD8: Output 1 renamed (an undo step), then its guides ticked and a colour picked →
    /// neither is an undo step: Edit > Undo still names the rename, and undoing it leaves the
    /// guides showing in the colour picked.
    func testGD8TickingGuidesAndPickingAColourAreNoUndoSteps() async throws {
        let (rig, sc) = try await openGuided()
        let routing = sc.videoRoutingPane
        type("Cyc", into: routing.nameFields[0], routing)
        await settled(sc) { routing.shown?.first?.name == "Cyc" }
        await assertUndoNames("rename_route", rig.store)
        await clickGuides(sc, 0)
        await pickGuideColour(sc, 0, Self.orange)
        await showsGuides("V1", [Self.orange, Self.orange, black], "guides in the colour picked")
        await rig.sync()
        XCTAssertEqual(rig.store.document?.undoName, "rename_route", "Undo still names the rename")
        _ = await rig.store.undo()
        await settled(sc) { routing.shown?.first?.name == "Output 1" }
        XCTAssertEqual(routing.guideChecks.first?.state, .on)
        XCTAssertEqual(swatch(sc, 0), Self.orange)
        await showsGuides("V1", [Self.orange, Self.orange, black], "the guides stay as they were")
    }

    /// #821 GD9: guides ticked on Output 1 with a colour picked, saved, closed and opened again
    /// → no display draws guides and the box is unticked; the colour was saved with the show and
    /// is the colour when the box is ticked again.
    func testGD9AReopenedShowHasItsGuideColourButNoGuidesShowing() async throws {
        let (rig, sc) = try await openGuided()
        await clickGuides(sc, 0)
        await pickGuideColour(sc, 0, Self.orange)
        await showsGuides("V1", [Self.orange, Self.orange, black], "guides up")
        let path = try XCTUnwrap(rig.store.document?.path)
        guard case .success = await rig.store.save() else { return XCTFail("save") }
        XCTAssertTrue(try String(contentsOfFile: path, encoding: .utf8).contains("\"guide_colour\": \"#ff8200\""))
        sc.close()
        guard case .success = await rig.testEngine.app.send({ .close(id: $0, doc: rig.doc, discardChanges: false) })
        else { return XCTFail("close") }
        await showsGuides("V1", [black, black, black], "gone with the workspace")
        let doc = try await engine.open(path: path)
        let again = Rig(engine: engine, workspace: doc)
        guard await again.connect() else { return XCTFail("connect") }
        let reopened = WorkspaceSettingsWindowController(store: again.store)
        addTeardownBlock { @MainActor in reopened.close() }
        await reopened.present().value
        await settled(reopened) { reopened.videoRoutingPane.guideChecks.count == 2 }
        XCTAssertEqual(reopened.videoRoutingPane.guideChecks.first?.state, .off)
        XCTAssertEqual(swatch(reopened, 0), Self.orange, "the colour travelled with the show")
        await showsGuides("V1", [black, black, black], "no guides")
        await clickGuides(reopened, 0)
        await showsGuides("V1", [Self.orange, Self.orange, black], "drawn in the saved colour")
    }

    /// #821 GD10: guides on Output 1 → the route editor's new size and scaling redraw them for the
    /// new route at once, still on; Cancel changes nothing. Output 1 removed: its guides go with
    /// it, and the undo brings it back with them off.
    func testGD10RouteEditsRedrawTheGuidesAndARemovedRouteComesBackWithThemOff() async throws {
        let (rig, sc) = try await openGuided()
        let routing = sc.videoRoutingPane
        await clickGuides(sc, 0)
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "guides up")
        let beside: [[Double]] = [[0.1, 0.5], [0.5, 0.001]]
        let c = Self.firstGuide
        await assertEventually { await self.displayColours("V1", beside) == [c, c] }
        // Cancel: nothing changes.
        routing.editButtons[0].performClick(nil)
        var editor = try XCTUnwrap(sc.routeEditor)
        editor.widthField.stringValue = "1080"
        editor.cancelButton.performClick(nil)
        await assertEventually("the sheet is down") { sc.routeEditor == nil }
        await assertEventually { await self.displayColours("V1", beside) == [c, c] }
        // A square route, fitted: its sides move in, the centre line no longer reaches x 0.1.
        routing.editButtons[0].performClick(nil)
        editor = try XCTUnwrap(sc.routeEditor)
        editor.widthField.stringValue = "1080"
        editor.heightField.stringValue = "1080"
        editor.scalingPopup.selectItem(withTitle: loc("settings.video.scaling.fit"))
        editor.okButton.performClick(nil)
        await editor.saving?.value
        await settled(sc) { routing.shown?.first?.width == 1080 }
        await assertEventually("redrawn for the square route") {
            await self.displayColours("V1", beside + [[0.2193, 0.3]]) == [self.black, c, c]
        }
        XCTAssertEqual(routing.guideChecks.first?.state, .on, "still on")
        // Removed: the guides go; the undo brings the route back without them.
        routing.removeButtons[0].performClick(nil)
        await settled(sc) { routing.shown?.count == 1 }
        await showsGuides("V1", [black, black, black], "gone with the route")
        _ = await rig.store.undo()
        await settled(sc) { routing.shown?.count == 2 }
        XCTAssertEqual(routing.guideChecks.first?.state, .off, "back with its guides off")
        await showsGuides("V1", [black, black, black], "none drawn")
        // Change its display and press OK: the guides, ticked again, draw on V2 in Output 1's own
        // colour and V1 shows none; the box stays ticked.
        await clickGuides(sc, 0)
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "back on V1")
        routing.editButtons[0].performClick(nil)
        editor = try XCTUnwrap(sc.routeEditor)
        choose("Virtual V2 (1280 × 720)", in: editor.displayPopup)
        editor.okButton.performClick(nil)
        await editor.saving?.value
        await settled(sc) { routing.shown?.first?.display == "V2" }
        await showsGuides("V2", [Self.firstGuide, Self.firstGuide, black], "now on V2")
        await showsGuides("V1", [black, black, black], "none left on V1")
        XCTAssertEqual(routing.guideChecks.first?.state, .on, "the box stays ticked")
    }

    /// #821 GD2 (a route's colour is its own): removing Output 1 leaves Output 2's swatch and the
    /// colour its guides are drawn in as they were, and the undo brings Output 1 back in its own.
    func testGD2RemovingOutput1LeavesOutput2sSwatchAndGuideColourAsTheyWere() async throws {
        let (rig, sc) = try await openGuided()
        let routing = sc.videoRoutingPane
        XCTAssertEqual([swatch(sc, 0), swatch(sc, 1)], [Self.firstGuide, Self.secondGuide])
        routing.removeButtons[0].performClick(nil)
        await settled(sc) { routing.shown?.count == 1 && routing.guideSwatches.count == 1 }
        XCTAssertEqual(swatch(sc, 0), Self.secondGuide, "Output 2 keeps its colour")
        await clickGuides(sc, 0)
        await showsGuides("V2", [Self.secondGuide, Self.secondGuide, black], "drawn in Output 2's colour")
        _ = await rig.store.undo()
        await settled(sc) { routing.shown?.count == 2 && routing.guideSwatches.count == 2 }
        await assertEventually("Output 1 back in its own colour") {
            [self.swatch(sc, 0), self.swatch(sc, 1)] == [Self.firstGuide, Self.secondGuide]
        }
    }

    /// A pop-up that is open while another client removes the route above it is torn down with its
    /// row, but AppKit still delivers the choice from it: the choice goes to the route the pop-up
    /// was drawn for, never to the one that now sits at its old place in the list.
    func testAChoiceFromARemovedRowsPopUpGoesToItsOwnRoute() async throws {
        let (rig, sc) = try await openTwoStages()
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.shown?.count == 3 && routing.layoutPopups.count == 3 }
        let route3 = "00000000-0000-0000-0000-00000000b003"
        // Output 2's pop-ups, held as an open menu would hold them.
        let display = routing.displayPopups[1]
        let layout = routing.layoutPopups[1]
        XCTAssertEqual(routing.shown?.first { $0.id.raw == route2 }?.display, "V2")
        // Another client removes Output 1: Output 3 now sits where Output 2 did.
        guard case .success = await rig.store.send(command: .removeRoute(ModelID(route1))) else {
            return XCTFail("remove")
        }
        await settled(sc) { routing.shown?.map(\.id.raw) == [self.route2, route3] }
        // The choices are made from the old pop-ups.
        display.selectItem(withTitle: "Virtual V1 (1920 × 1080)")
        _ = display.sendAction(display.action, to: display.target)
        await settled(sc) { routing.shown?.first?.display == "V1" }
        try pickLayout(layout, "2 wide", part: 2)
        await settled(sc) { routing.shown?.first?.partial?.index == 1 }
        let after = routing.shown ?? []
        XCTAssertEqual(after.map(\.id.raw), [route2, route3])
        XCTAssertNotEqual(after[1].display, "V1", "Output 3 keeps its own display")
        XCTAssertNil(after[1].partial, "Output 3 keeps its own layout")
    }

    /// The stage editor's region route pop-up, open while another client removes the region above
    /// it, delivers its choice to the region it was drawn for, not the one now at its old place.
    func testAChoiceFromARemovedRegionsRoutePopUpGoesToItsOwnRegion() async throws {
        let (rig, sc) = try await openTwoStages()
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { editor.regionRoutePopups.count == 3 }
        let regionC = editor.regions[2].id
        let popup = editor.regionRoutePopups[1]
        guard case .success = await rig.store.send(command: .removeRegion(stage: ModelID(stageA), ModelID(regionA)))
        else { return XCTFail("remove") }
        await editorSettled(sc, editor) { editor.regions.map(\.id.raw) == [self.regionB, regionC.raw] }
        // Region B's pop-up, from before: Output 1.
        popup.selectItem(withTitle: "Output 1 (Virtual V1)")
        _ = popup.sendAction(popup.action, to: popup.target)
        await editorSettled(sc, editor) { editor.regions.first?.route == ModelID(self.route1) }
        XCTAssertNil(editor.regions[1].route, "region C keeps its own route (none)")
    }

    /// Text typed in a region field (the caret still in it) belongs to the region it was drawn for:
    /// when that region goes (an undo of its adding, or another client removing it) and the
    /// selection falls back to another region, committing the field changes no region.
    func testTextTypedForARegionThatGoesIsNotAppliedToTheOneSelectedAfterIt() async throws {
        for byUndo in [true, false] {
            let (rig, sc) = try await openG4()
            let editor = sc.openStageEditor(ModelID(stageA))
            choose(loc("stageEditor.newRegionNone"), in: editor.newRegionPopup)
            await editorSettled(sc, editor) { editor.regionChips.count == 3 && editor.selected == editor.regions[2].id }
            let added = editor.regions[2].id
            let before = editor.regions.map(\.bounds)
            XCTAssertTrue(editor.window?.makeFirstResponder(editor.regionWidthField) == true)
            editor.regionWidthField.currentEditor()?.string = "500"
            if byUndo {
                _ = await rig.store.undo()
            } else {
                _ = await rig.store.send(command: .removeRegion(stage: ModelID(stageA), added))
            }
            await editorSettled(sc, editor) { editor.regionChips.count == 2 }
            _ = editor.window?.makeFirstResponder(nil)
            await editor.editing?.value
            XCTAssertEqual(editor.regions.map(\.bounds), Array(before.prefix(2)), "undo: \(byUndo)")
            XCTAssertEqual(editor.regionWidthField.stringValue, "1920", "the text typed for the gone region is dropped")
        }
    }

    /// A region field typed in and left by clicking another region reaches the region it was typed
    /// for, not the one clicked.
    func testTextTypedInARegionFieldReachesThatRegionWhenAnotherIsClicked() async throws {
        let (_, sc) = try await openG4()
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { editor.regionChips.count == 2 }
        XCTAssertEqual(editor.selected, editor.regions[0].id)
        XCTAssertTrue(editor.window?.makeFirstResponder(editor.regionWidthField) == true)
        editor.regionWidthField.currentEditor()?.string = "500"
        editor.regionChips[1].mouseDown(with: try press(editor))
        await editorSettled(sc, editor) { editor.regions[0].bounds.width == 500 }
        XCTAssertEqual(editor.regions[1].bounds, RegionBounds(x: 1920, y: 0, width: 1920, height: 1080))
        XCTAssertEqual(editor.selected, editor.regions[1].id)
    }

    /// A route dragged by its handle is the route the handle was drawn for: when another client
    /// removes a route above it during the drag, the drop moves that route, not the one that has
    /// taken its place in the list.
    func testADroppedHandleMovesItsOwnRouteWhenARowAboveItGoesDuringTheDrag() async throws {
        let (rig, sc) = try await openTwoStages()
        let routing = sc.videoRoutingPane
        sc.tabs.selectTabViewItem(withIdentifier: "videoRouting")
        await settled(sc) { routing.handles.count == 3 }
        let route3 = "00000000-0000-0000-0000-00000000b003"
        let handle = routing.handles[1]  // Output 2
        guard case .success = await rig.store.send(command: .removeRoute(ModelID(route1))) else {
            return XCTFail("remove")
        }
        await settled(sc) { routing.shown?.map(\.id.raw) == [self.route2, route3] }
        sc.window?.contentView?.layoutSubtreeIfNeeded()
        // Let go below the last row.
        let below = routing.holder.convert(NSPoint(x: 40, y: routing.holder.bounds.maxY), to: nil)
        handle.onDrop?(handle, below)
        await settled(sc) { routing.shown?.map(\.id.raw) == [route3, self.route2] }
    }

    /// The region list takes the views of a row it drops out of the window, and a remove button held
    /// across a redraw (a region above it went) removes the region it was drawn for. (A real held
    /// press then fires no action, the rebuilt list having taken the button out of the window; the
    /// click here is the action as AppKit would still deliver it.)
    func testARemoveButtonFromBeforeARedrawRemovesItsOwnRegionAndNoOldViewsStay() async throws {
        let (rig, sc) = try await openTwoStages()
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { editor.regionRemoveButtons.count == 3 }
        let regionC = editor.regions[2].id
        let held = editor.regionRemoveButtons[1]  // region B
        let removed = await rig.store.send(command: .removeRegion(stage: ModelID(stageA), ModelID(regionA)))
        guard case .success = removed else { return XCTFail("remove") }
        await editorSettled(sc, editor) { editor.regionChips.count == 2 }
        XCTAssertEqual(
            editor.regionList.arrangedSubviews.count, editor.regionRows.count, "no views of dropped rows are left")
        XCTAssertNil(held.superview, "the old button is out of the window")
        held.performClick(nil)
        await editorSettled(sc, editor) { editor.regionChips.count == 1 }
        XCTAssertEqual(editor.regions.map(\.id), [regionC], "region B went, C stayed")
    }

    /// More regions than the table shows: a press on a region's remove button reaches the button, not the scroll
    /// bar, and the Grid title moves in with its boxes.
    func testTheRemoveButtonsOfManyRegionsStandClearOfTheScrollBar() async throws {
        let (_, sc) = try await openTwoStages()
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { editor.regionRemoveButtons.count == 3 }
        func titleOffBoxes() throws -> CGFloat {
            editor.window?.layoutIfNeeded()
            let rows = try XCTUnwrap(editor.listScroll.superview as? NSStackView).arrangedSubviews
            let title = try XCTUnwrap(rows.first as? NSStackView).arrangedSubviews[3]
            let box = try XCTUnwrap(editor.gridChecks.first)
            return title.convert(title.bounds, to: nil).midX - box.convert(box.bounds, to: nil).midX
        }
        let before = try titleOffBoxes()
        for n in 4...6 {
            editor.newRegionPopup.selectItem(at: editor.newRegionPopup.numberOfItems - 1)
            editor.newRegionPopup.sendAction(editor.newRegionPopup.action, to: editor.newRegionPopup.target)
            await editorSettled(sc, editor) { editor.regionRemoveButtons.count == n }
        }
        XCTAssertEqual(try titleOffBoxes(), before, accuracy: 0.5)
        let bar = try XCTUnwrap(editor.listScroll.verticalScroller)
        for button in editor.regionRemoveButtons {
            XCTAssertLessThanOrEqual(editor.listScroll.convert(button.bounds, from: button).maxX, bar.frame.minX)
        }
    }

    /// The GD11 workspace: Stage 1 (G4) with regions A on Output 1 (V1), B on Output 2 (V2) and C on
    /// none; Stage 2 with one region on Output 3 (no display), used by no other stage.
    private func openTwoStages() async throws -> (Rig, WorkspaceSettingsWindowController) {
        let route3 = "00000000-0000-0000-0000-00000000b003"
        let (stage1, stage2) = (stageA, stageB)
        let (rA, rB) = (regionA, regionB)
        let (o1, o2) = (route1, route2)
        let rig = try await Rig.open("Demo", on: engine) { folder in
            let file = folder.appendingPathComponent("Demo.openlab")
            var root = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
            var ws = try XCTUnwrap(root["workspace"] as? [String: Any])
            ws["routes"] = [(o1, "Output 1"), (o2, "Output 2"), (route3, "Output 3")].map {
                ["id": $0.0, "name": $0.1, "width": 1920, "height": 1080] as [String: Any]
            }
            let region = { (id: String, route: String?, x: Int) -> [String: Any] in
                var d: [String: Any] = ["id": id, "x": x, "y": 0, "width": 1280, "height": 1080]
                if let route { d["route"] = route }
                return d
            }
            ws["stages"] = [
                [
                    "id": stage1, "name": "Stage 1", "width": 3840, "height": 1080, "keep_black": false,
                    "regions": [
                        region(rA, o1, 0), region(rB, o2, 1280),
                        region("00000000-0000-0000-0000-00000000c003", nil, 2560),
                    ],
                ] as [String: Any],
                [
                    "id": stage2, "name": "Stage 2", "width": 1920, "height": 1080, "keep_black": false,
                    "regions": [
                        [
                            "id": "00000000-0000-0000-0000-00000000c004", "route": route3, "x": 0, "y": 0,
                            "width": 1920, "height": 1080,
                        ]
                    ],
                ] as [String: Any],
            ]
            root["workspace"] = ws
            try JSONSerialization.data(withJSONObject: root).write(to: file)
        }
        await displaysListed()
        for (route, display) in [(route1, "V1"), (route2, "V2")] {
            guard case .success = await rig.store.setRouteDisplay(ModelID(route), display: display) else {
                XCTFail("display \(display) for \(route)")
                break
            }
        }
        let sc = WorkspaceSettingsWindowController(store: rig.store)
        addTeardownBlock { @MainActor in sc.close() }
        await sc.present().value
        await settled(sc) { sc.videoRoutingPane.guideChecks.count == 3 }
        return (rig, sc)
    }

    /// #821 GD11: Stage 1 in its editor (regions on Output 1 and Output 2, one on none) → its guides
    /// box ticked: V1 and V2 draw their routes' guides, and both routes' boxes on Output Routing
    /// are ticked; Output 3, used only by Stage 2, is untouched; nothing is refused. Unticked:
    /// both clear.
    func testGD11TheStageEditorsGuidesBoxShowsTheGuidesOfEveryRouteTheStageUses() async throws {
        let (_, sc) = try await openTwoStages()
        let routing = sc.videoRoutingPane
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { editor.guidesCheck.isEnabled }
        XCTAssertEqual(editor.guidesCheck.state, .off)
        editor.guidesCheck.performClick(nil)
        await editorSettled(sc, editor) { editor.guidesCheck.state == .on }
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "Output 1's on V1")
        await showsGuides("V2", [Self.secondGuide, Self.secondGuide, black], "Output 2's on V2")
        await settled(sc) { routing.guideChecks.map(\.state) == [.on, .on, .off] }
        XCTAssertEqual(editor.messageLabel.stringValue, "")
        editor.guidesCheck.performClick(nil)
        await editorSettled(sc, editor) { editor.guidesCheck.state == .off }
        await showsGuides("V1", [black, black, black], "V1 clears")
        await showsGuides("V2", [black, black, black], "V2 clears")
        await settled(sc) { routing.guideChecks.map(\.state) == [.off, .off, .off] }
    }

    /// #821 GD12: Output 1's box ticked by hand on Output Routing, Output 2's not, Stage 1 using
    /// both → the stage's box is mixed; a click ticks Output 2 and leaves Output 1 (all on); a
    /// click again clears both.
    func testGD12AStagesGuidesBoxIsMixedWhenSomeOfItsRoutesShowThem() async throws {
        let (_, sc) = try await openTwoStages()
        let routing = sc.videoRoutingPane
        let editor = sc.openStageEditor(ModelID(stageA))
        await clickGuides(sc, 0)
        await editorSettled(sc, editor) { editor.guidesCheck.state == .mixed }
        editor.guidesCheck.performClick(nil)
        await editorSettled(sc, editor) { editor.guidesCheck.state == .on }
        await settled(sc) { routing.guideChecks.map(\.state) == [.on, .on, .off] }
        await showsGuides("V2", [Self.secondGuide, Self.secondGuide, black], "Output 2's on V2")
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "Output 1's stay")
        editor.guidesCheck.performClick(nil)
        await editorSettled(sc, editor) { editor.guidesCheck.state == .off }
        await settled(sc) { routing.guideChecks.map(\.state) == [.off, .off, .off] }
        await showsGuides("V1", [black, black, black], "all cleared")
    }

    /// #821 GD13 (the app's part; the display coming back is the engine's test of the same name):
    /// a route whose display this Mac lacks now → its box ticks with no alert or message, its row
    /// still says the display is not connected, and nothing is drawn anywhere.
    func testGD13GuidesTickedOnARouteWhoseDisplayIsMissingTickWithoutAnAlert() async throws {
        let settings: [String: Any] = [
            "settings_version": 1,
            "workspaces": [
                "00000000-0000-0000-0000-0000000000d1": [
                    "patches": [String: Any](),
                    "routes": [stageA: ["display": "GONE", "name": "Projector", "width": 1920, "height": 1080]],
                ]
            ],
        ]
        engine.stop()
        engine = try await TestEngine.start(
            displays: Self.displays, settings: try JSONSerialization.data(withJSONObject: settings))
        let (_, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.shown?.first?.warning == loc("settings.video.warn.missing") }
        await clickGuides(sc, 0)
        XCTAssertEqual(routing.guideChecks.first?.state, .on)
        XCTAssertEqual(routing.warningLabels.map(\.stringValue), [loc("settings.video.warn.missing")])
        XCTAssertEqual(routing.messageLabel.stringValue, "")
        XCTAssertNil(sc.window?.attachedSheet)
        await showsGuides("V1", [black, black, black], "nothing drawn on V1")
        await showsGuides("V2", [black, black, black], "nor on V2")
    }

    /// #821 GD15: guides showing on V1 and the workspace closed → V1 shows nothing again; the
    /// workspace opened again starts with none.
    func testGD15ClosingTheWorkspaceTakesItsGuidesOffTheDisplay() async throws {
        let (rig, sc) = try await openGuided()
        await clickGuides(sc, 0)
        await showsGuides("V1", [Self.firstGuide, Self.firstGuide, black], "guides up")
        let path = try XCTUnwrap(rig.store.document?.path)
        sc.close()
        guard case .success = await rig.testEngine.app.send({ .close(id: $0, doc: rig.doc, discardChanges: true) })
        else { return XCTFail("close") }
        await showsGuides("V1", [black, black, black], "gone with the workspace")
        _ = try await engine.open(path: path)
        await showsGuides("V1", [black, black, black], "opened again: none")
    }
}

// MARK: Route layout (#842 V3; QLab 5 manual pp. 232-234: a route can use one part of a display)

extension VideoSettingsTests {
    /// The leaf "Part `part`" of the layout `name` ("2 wide") in a route's layout pop-up.
    private func layoutLeaf(_ popup: NSPopUpButton, _ name: String, part: Int) throws -> NSMenuItem {
        let group = try XCTUnwrap(
            popup.menu?.items.first { $0.title == name && $0.hasSubmenu }, "no layout \"\(name)\"")
        return try XCTUnwrap(
            group.submenu?.items.first { $0.title == String(format: loc("settings.video.layout.part"), part) })
    }

    /// Picks the layout `name`, part `part`, as the operator does from the pop-up's menu.
    func pickLayout(_ popup: NSPopUpButton, _ name: String, part: Int) throws {
        let item = try layoutLeaf(popup, name, part: part)
        XCTAssertTrue(NSApp.sendAction(try XCTUnwrap(item.action), to: item.target, from: item))
    }

    private func openOneRouteWithTheCard() async throws -> (Rig, WorkspaceSettingsWindowController) {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920, regions: [(regionA, route1, 0, 1920)],
            displays: [(route1, "V1")])
        guard
            case .success = await rig.client.send({
                .request(id: $0, .stageTestCard(stage: ModelID(self.stageA), frame: 5))
            })
        else {
            XCTFail("test card")
            return (rig, sc)
        }
        await settled(sc) { sc.videoRoutingPane.layoutPopups.count == 1 }
        return (rig, sc)
    }

    /// V3: Output Routing → each route's row has a Layout column where Scaling was, its pop-up
    /// reading Full and offering the layouts QLab 5 does (2, 3 and 4 wide and high, and the grids by
    /// their rows, each with its parts); the scaling is in the route's editor.
    func testV3TheRoutingTableHasALayoutColumnWhereScalingWasWithQLabsChoices() async throws {
        let (_, sc) = try await openOneRouteWithTheCard()
        let routing = sc.videoRoutingPane
        XCTAssertFalse(routing.cols.contains { $0.key == "scaling" }, "no Scaling column")
        let at = try XCTUnwrap(routing.cols.firstIndex(of: .layout))
        XCTAssertEqual(routing.cols[at - 1], .display, "beside the display, where Scaling was")
        let title = routing.header.cell(atColumnIndex: at, rowIndex: 0).contentView as? NSTextField
        XCTAssertEqual(title?.stringValue, loc("settings.video.col.layout"))
        let popup = try XCTUnwrap(routing.layoutPopups.first)
        XCTAssertTrue(popup.isEnabled)
        XCTAssertEqual(popup.title, loc("settings.video.layout.full"))
        let items = popup.menu?.items ?? []
        XCTAssertEqual(
            items.dropFirst().filter { !$0.isSeparatorItem }.map(\.title),
            [
                "Full", "Horizontal", "2 wide", "3 wide", "4 wide", "Vertical", "2 high", "3 high", "4 high", "2 rows",
                "2 × 2", "3 × 2", "4 × 2", "3 rows", "2 × 3", "3 × 3", "4 × 3", "4 rows", "2 × 4", "3 × 4", "4 × 4",
            ])
        let grid = try XCTUnwrap(items.first { $0.title == "3 × 2" }?.submenu)
        XCTAssertEqual(grid.items.map(\.title), (1...6).map { "Part \($0)" })
        XCTAssertEqual(items.first { $0.title == "Horizontal" }?.isEnabled, false, "a heading")
        // The scaling is in the editor, as QLab keeps it.
        routing.editButtons[0].performClick(nil)
        XCTAssertEqual(sc.routeEditor?.scalingPopup.itemTitles.contains(loc("settings.video.scaling.stretch")), true)
    }

    /// V3: Output 1 on V1 showing the card → pick "2 wide", part 2: the pop-up reads that, the
    /// card fills the right half of V1 and the left half is black; part 1: the other way round;
    /// Full: the whole display again. The choice is this Mac's, not an undo step.
    func testV3PickingAPartShowsTheRouteOnThatPartOfItsDisplayOnly() async throws {
        let (rig, sc) = try await openOneRouteWithTheCard()
        let routing = sc.videoRoutingPane
        let popup = try XCTUnwrap(routing.layoutPopups.first)
        let before = await displayColours("V1", [[0.25, 0.8], [0.75, 0.8]])
        XCTAssertEqual(before, [[0, 0, 255, 255], [255, 255, 0, 255]], "the card across the whole display")
        let undoName = rig.store.document?.undoName
        try pickLayout(popup, "2 wide", part: 2)
        await settled(sc) { routing.shown?.first?.partial == DisplayPart(columns: 2, rows: 1, index: 1) }
        XCTAssertEqual(routing.layoutPopups.first?.title, "2 wide · 2")
        await assertEventually("the card on the right half of V1, black on the left") {
            await self.displayColours("V1", [[0.25, 0.8], [0.625, 0.8], [0.875, 0.8], [0.49, 0.5]])
                == [self.black, [0, 0, 255, 255], [255, 255, 0, 255], self.black]
        }
        XCTAssertEqual(rig.store.document?.undoName, undoName, "no undo step")
        let tick = try layoutLeaf(try XCTUnwrap(routing.layoutPopups.first), "2 wide", part: 2)
        XCTAssertEqual(tick.state, .on, "the chosen part is ticked")
        try pickLayout(try XCTUnwrap(routing.layoutPopups.first), "2 wide", part: 1)
        await settled(sc) { routing.shown?.first?.partial?.index == 0 }
        await assertEventually("the card on the left half") {
            await self.displayColours("V1", [[0.125, 0.8], [0.375, 0.8], [0.75, 0.8]])
                == [[0, 0, 255, 255], [255, 255, 0, 255], self.black]
        }
        let full = try XCTUnwrap(routing.layoutPopups.first?.menu?.items.first { $0.title == "Full" })
        XCTAssertTrue(NSApp.sendAction(try XCTUnwrap(full.action), to: full.target, from: full))
        await settled(sc) { routing.shown?.first?.partial == nil }
        XCTAssertEqual(routing.layoutPopups.first?.title, loc("settings.video.layout.full"))
        await assertEventually("the whole display again") {
            await self.displayColours("V1", [[0.25, 0.8], [0.75, 0.8]]) == before
        }
    }

    /// V3: the part is kept with this Mac's display choice: choosing another display puts the
    /// route on the whole of it, and a route with no display has nothing to lay out (its pop-up is
    /// off).
    func testV3AnotherDisplayTakesTheWholeOfItAndNoDisplayLeavesTheLayoutOff() async throws {
        let (rig, sc) = try await openOneRouteWithTheCard()
        let routing = sc.videoRoutingPane
        try pickLayout(try XCTUnwrap(routing.layoutPopups.first), "3 wide", part: 3)
        await settled(sc) { routing.shown?.first?.partial?.index == 2 }
        choose("Virtual V2 (1280 × 720)", in: routing.displayPopups[0])
        await settled(sc) { routing.shown?.first?.display == "V2" && routing.shown?.first?.partial == nil }
        XCTAssertEqual(routing.layoutPopups.first?.title, loc("settings.video.layout.full"))
        choose(loc("settings.video.displayNone"), in: routing.displayPopups[0])
        await settled(sc) { routing.shown?.first?.display == nil }
        XCTAssertEqual(routing.layoutPopups.first?.isEnabled, false)
        XCTAssertEqual(rig.store.videoOutputs.routes.first?.mapping?.partial, nil)
    }

    /// Another display is chosen and a layout picked at once, before the engine has answered: the layout is on
    /// the display just chosen. One display and the first again at once end on the first.
    func testALayoutPickedJustAfterADisplayGoesWithThatDisplay() async throws {
        let (rig, sc) = try await openOneRouteWithTheCard()
        let routing = sc.videoRoutingPane
        choose("Virtual V2 (1280 × 720)", in: routing.displayPopups[0])
        try pickLayout(try XCTUnwrap(routing.layoutPopups.first), "2 wide", part: 2)
        await routing.answered()
        await settled(sc) { routing.shown?.first?.partial == DisplayPart(columns: 2, rows: 1, index: 1) }
        XCTAssertEqual(rig.store.videoOutputs.routes.first?.mapping?.display, "V2")
        let popup = routing.displayPopups[0]
        choose("Virtual V1 (1920 × 1080)", in: popup)
        choose("Virtual V2 (1280 × 720)", in: popup)
        await routing.answered()
        await settled(sc) { routing.shown?.first?.partial == nil }
        XCTAssertEqual(rig.store.videoOutputs.routes.first?.mapping?.display, "V2")
    }

    /// V3: a route on a part of a display → its editor's Set from Device takes the part's size
    /// (QLab 5 manual p. 234), and the device size line says it.
    func testV3SetFromDeviceTakesThePartsSize() async throws {
        let (_, sc) = try await openOneRouteWithTheCard()
        let routing = sc.videoRoutingPane
        try pickLayout(try XCTUnwrap(routing.layoutPopups.first), "2 high", part: 2)
        await settled(sc) { routing.shown?.first?.partial == DisplayPart(columns: 1, rows: 2, index: 1) }
        routing.editButtons[0].performClick(nil)
        let editor = try XCTUnwrap(sc.routeEditor)
        XCTAssertEqual(editor.displaySizeLabel.stringValue, "1920 × 540")
        editor.fromDisplayButton.performClick(nil)
        XCTAssertEqual(editor.widthField.stringValue, "1920")
        XCTAssertEqual(editor.heightField.stringValue, "540")
    }
}

// MARK: #860: Video settings as QLab 5's (UI map `*.demo` surfaces), one test per flow

extension VideoSettingsTests {
    private var stageC: String { "00000000-0000-0000-0000-00000000a003" }

    /// Three stages "Stage 1" to "Stage 3", each on an output route of its own; Stage 1's route on V1.
    private func openThree() async throws -> (Rig, WorkspaceSettingsWindowController) {
        let (rig, sc) = try await open(stages: [
            (stageA, "Stage 1", 1920, 1080), (stageB, "Stage 2", 1920, 1080), (stageC, "Stage 3", 1280, 720),
        ])
        await displaysListed()
        _ = await rig.store.setRouteDisplay(ModelID(stageA), display: "V1")
        await settled(sc) { sc.videoPane.deviceCells.first?.stringValue == "Virtual V1" }
        return (rig, sc)
    }

    /// The frame of `view` in `window`'s content view.
    private func frame(_ view: NSView, in window: NSWindow) -> NSRect {
        view.convert(view.bounds, to: window.contentView)
    }

    /// The view under `view` whose accessibility identifier is `id`.
    private func descendant(of view: NSView, id: String) -> NSView? {
        if view.accessibilityIdentifier() == id { return view }
        for sub in view.subviews {
            if let found = descendant(of: sub, id: id) { return found }
        }
        return nil
    }

    /// A1: three stages → each row has a handle, a stage icon, the name in an editable field, the
    /// size as "W × H", where it goes, Edit, Monitor and remove at the right, in that order; the
    /// titles above name the name, resolution and destinations columns.
    func testVideoOutputsRowLayoutHasAllControls() async throws {
        let (_, sc) = try await openThree()
        let pane = sc.videoPane
        let window = try XCTUnwrap(sc.window)
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(pane.cols, [.handle, .name, .size, .devices, .edit, .monitor, .remove])
        XCTAssertEqual(
            pane.cols.map { loc("settings.video.col.\($0.key)") },
            ["", "Name", "Resolution", "Destinations", "", "", ""])
        XCTAssertEqual(pane.handles.count, 3)
        XCTAssertEqual(pane.nameFields.map(\.stringValue), ["Stage 1", "Stage 2", "Stage 3"])
        XCTAssertTrue(pane.nameFields.allSatisfy(\.isEditable))
        XCTAssertEqual(pane.sizeLabels.map(\.stringValue), ["1920 × 1080", "1920 × 1080", "1280 × 720"])
        XCTAssertEqual(pane.deviceCells.first?.stringValue, "Virtual V1")
        XCTAssertEqual(pane.editButtons.map(\.title), Array(repeating: loc("settings.video.edit"), count: 3))
        XCTAssertEqual(pane.monitorButtons.map(\.title), Array(repeating: loc("settings.video.monitor"), count: 3))
        XCTAssertEqual(pane.removeButtons.count, 3)
        for i in 0..<3 {
            let icon = try XCTUnwrap(descendant(of: pane.view, id: "settings-video-icon-\(i + 1)") as? NSImageView)
            XCTAssertNotNil(icon.image, "a stage icon")
            let row: [NSView] = [
                pane.handles[i], icon, pane.nameFields[i], pane.sizeLabels[i], pane.deviceCells[i],
                pane.editButtons[i], pane.monitorButtons[i], pane.removeButtons[i],
            ]
            let xs = row.map { frame($0, in: window).minX }
            XCTAssertEqual(xs, xs.sorted(), "row \(i + 1) left to right")
            XCTAssertEqual(
                frame(pane.handles[i], in: window).midY, frame(pane.nameFields[i], in: window).midY, accuracy: 2)
        }
    }

    /// A2: a stage none of whose regions goes to a route says it goes nowhere in its destinations
    /// column (no warning line); one whose region goes to a route names that route's display; one
    /// on a route with no display here names the route as having none and warns.
    func testVideoOutputsNoRouteShowsNoDestinations() async throws {
        let (rig, sc) = try await openThree()
        let pane = sc.videoPane
        guard
            case .success = await rig.store.send(
                command: .setRegionRoute(stage: ModelID(stageB), ModelID(stageB), route: nil))
        else { return XCTFail("route none") }
        await settled(sc) {
            pane.deviceCells.count == 3 && pane.deviceCells[1].stringValue == loc("settings.video.noDestinations")
        }
        XCTAssertEqual(pane.deviceCells[0].stringValue, "Virtual V1")
        XCTAssertEqual(pane.deviceCells[2].stringValue, String(format: loc("video.route.noDisplayNamed"), "Output 3"))
        XCTAssertEqual(
            pane.warningLabels.map(\.stringValue), ["", "", loc("settings.video.warn.stageNoDisplay")],
            "only the stage whose routes show nowhere here warns")
    }

    /// A5: the add-stage pop-up → its title names Command-N; an empty stage, then under a heading a
    /// stage on each route named with its display; nothing for partial or multiple outputs.
    func testVideoOutputsAddPopupItems() async throws {
        let (_, sc) = try await openThree()
        let pane = sc.videoPane
        await settled(sc) { self.titles(pane.addPopup).count == 6 }
        XCTAssertEqual(
            titles(pane.addPopup),
            [
                loc("settings.video.add.key"), loc("settings.video.addEmpty"), loc("settings.video.addOnRouteHeader"),
                "   Output 1 (Virtual V1)", "   Output 2 (no display)", "   Output 3 (no display)",
            ])
        XCTAssertTrue(pane.addPopup.title.hasSuffix("⌘N"), pane.addPopup.title)
        let heading = pane.addPopup.menu?.items.first { $0.title == loc("settings.video.addOnRouteHeader") }
        XCTAssertEqual(heading?.isEnabled, false, "the heading is not an item to pick")
    }

    /// The selected row's highlight stays under its controls: after the page is drawn again (a
    /// removal, an undo, another row renamed, a stage added) the table is above the highlight, so the
    /// name, size and buttons of the highlighted row are not hidden by a grey bar.
    func testVideoOutputsSelectedRowKeepsControlsAboveHighlight() async throws {
        let (_, sc) = try await openThree()
        let pane = sc.videoPane
        let id = try XCTUnwrap(pane.shown?.first?.id)
        func highlightIsBelowTable() -> Bool {
            let order = pane.holder.subviews
            guard let box = order.firstIndex(of: pane.selectionBox), let grid = order.firstIndex(of: pane.grid) else {
                return false
            }
            return box < grid
        }
        pane.select(id)
        XCTAssertTrue(highlightIsBelowTable())
        pane.render(forced: true)
        XCTAssertTrue(highlightIsBelowTable(), "a redraw leaves the highlight under the table")
        choose(loc("settings.video.addEmpty"), in: pane.addPopup)
        await settled(sc) { pane.shown?.count == 4 }
        XCTAssertTrue(highlightIsBelowTable(), "a new stage's row is drawn over its highlight")
    }

    /// A6: the empty stage picked → a row "Stage 4", 1920 x 1080, going nowhere, selected, and its
    /// editor opens by itself with no region, nothing selected and a dash in every region field.
    func testVideoOutputsEmptyStageOpensEditor() async throws {
        let (rig, sc) = try await openThree()
        let pane = sc.videoPane
        choose(loc("settings.video.addEmpty"), in: pane.addPopup)
        await settled(sc) { pane.shown?.count == 4 }
        XCTAssertEqual(pane.nameFields.last?.stringValue, "Stage 4")
        XCTAssertEqual(pane.sizeLabels.last?.stringValue, "1920 × 1080")
        XCTAssertEqual(pane.deviceCells.last?.stringValue, loc("settings.video.noDestinations"))
        let id = try XCTUnwrap(pane.shown?.last?.id)
        XCTAssertEqual(pane.selectedRow, id, "the new row is selected")
        XCTAssertFalse(pane.selectionBox.isHidden)
        let editor = try XCTUnwrap(sc.stageEditors[id], "its editor opened by itself")
        XCTAssertTrue(sc.stageEditor === editor)
        XCTAssertEqual(editor.window?.isVisible, true)
        await editorSettled(sc, editor) { editor.window?.title == String(format: loc("stageEditor.title"), "Stage 4") }
        XCTAssertEqual(editor.regionRows.count, 0)
        XCTAssertEqual(editor.regionHeading.stringValue, loc("stageEditor.noRegion"))
        for f in [editor.regionWidthField, editor.regionHeightField, editor.lowerLeftXField, editor.lowerLeftYField] {
            XCTAssertEqual(f.stringValue, StageEditorWindowController.dash)
            XCTAssertFalse(f.isEnabled)
        }
        XCTAssertEqual(
            [editor.upperRightXLabel.stringValue, editor.upperRightYLabel.stringValue],
            [StageEditorWindowController.dash, StageEditorWindowController.dash])
        XCTAssertEqual(rig.store.model?.stages.last?.raw["layer"]?.doubleValue, 1000, "a new stage is on top")
        await assertUndoNames("add_stage", rig.store)
    }

    /// A7: the stage on Output 1 picked → a row sized as Output 1, selected, naming its display; no
    /// editor opens; its editor opened later shows one region A on Output 1 covering the stage.
    func testVideoOutputsStageOnRouteDoesNotOpenEditor() async throws {
        let (_, sc) = try await openThree()
        let pane = sc.videoPane
        choose("   Output 1 (Virtual V1)", in: pane.addPopup)
        await settled(sc) { pane.shown?.count == 4 && pane.deviceCells.last?.stringValue == "Virtual V1" }
        let id = try XCTUnwrap(pane.shown?.last?.id)
        XCTAssertEqual(pane.sizeLabels.last?.stringValue, "1920 × 1080")
        XCTAssertEqual(pane.selectedRow, id)
        XCTAssertNil(sc.stageEditors[id], "no editor opens")
        let editor = sc.openStageEditor(id)
        await editorSettled(sc, editor) { editor.regionRows.count == 1 }
        XCTAssertEqual(editor.regionLetters.map(\.stringValue), ["A"])
        XCTAssertEqual(editor.regionRoutePopups[0].titleOfSelectedItem, "Output 1 (Virtual V1)")
        XCTAssertEqual(editor.regions[0].bounds, RegionBounds(x: 0, y: 0, width: 1920, height: 1080))
    }

    /// A8: Command-N on Video Outputs (nothing being typed) opens its add pop-up; on Output Routing
    /// that page's; on another page it goes on to the menu.
    func testVideoOutputsCommandNOpensAddPopup() async throws {
        let (_, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        var opened: [NSPopUpButton] = []
        sc.videoPane.openAddMenu = { opened.append($0) }
        sc.videoRoutingPane.openAddMenu = { opened.append($0) }
        let window = try XCTUnwrap(sc.window)
        let key = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 0,
                windowNumber: window.windowNumber, context: nil, characters: "n", charactersIgnoringModifiers: "n",
                isARepeat: false, keyCode: 45))
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        XCTAssertTrue(window.contentView?.performKeyEquivalent(with: key) == true)
        XCTAssertTrue(opened.last === sc.videoPane.addPopup)
        sc.tabs.selectTabViewItem(withIdentifier: "videoRouting")
        XCTAssertTrue(window.contentView?.performKeyEquivalent(with: key) == true)
        XCTAssertTrue(opened.last === sc.videoRoutingPane.addPopup)
        XCTAssertTrue(sc.videoRoutingPane.addPopup.title.hasSuffix("⌘N"))
        sc.tabs.selectTabViewItem(withIdentifier: "general")
        XCTAssertFalse(window.contentView?.performKeyEquivalent(with: key) == true)
        XCTAssertEqual(opened.count, 2)
    }

    /// A9: a row's Edit → that stage's editor window opens; a second Edit brings the same window
    /// forward (no second one); Monitor opens the stage's monitor window.
    func testVideoOutputsEditAndMonitorButtons() async throws {
        let (rig, sc) = try await openThree()
        let pane = sc.videoPane
        pane.editButtons[1].performClick(nil)
        let editor = try XCTUnwrap(sc.stageEditors[ModelID(stageB)])
        XCTAssertEqual(editor.window?.isVisible, true)
        XCTAssertEqual(editor.window?.title, String(format: loc("stageEditor.title"), "Stage 2"))
        XCTAssertEqual(pane.selectedRow, ModelID(stageB))
        pane.editButtons[1].performClick(nil)
        XCTAssertTrue(sc.stageEditors[ModelID(stageB)] === editor, "the same window")
        XCTAssertEqual(sc.stageEditors.count, 1)
        pane.monitorButtons[1].performClick(nil)
        await settled(sc) {
            rig.store.videoOutputs.stages.first { $0.stage == ModelID(self.stageB) }?.monitor == true
        }
    }

    /// A11: Show Mode on → the list, the add pop-up, a reorder, a rename and a remove all work.
    func testVideoOutputsEditableInShowMode() async throws {
        let (rig, sc) = try await openThree()
        let pane = sc.videoPane
        _ = await rig.store.setShowMode(true).value
        await settled(sc) { rig.store.showMode }
        XCTAssertTrue(pane.addPopup.isEnabled)
        XCTAssertTrue(pane.nameFields.allSatisfy(\.isEditable))
        XCTAssertTrue(pane.handles.allSatisfy(\.isEnabled))
        choose("   Output 2 (no display)", in: pane.addPopup)
        await settled(sc) { pane.shown?.count == 4 }
        pane.move(from: 3, toGap: 0)
        await settled(sc) { pane.shown?.first?.name == "Stage 4" }
        type("Front", into: pane.nameFields[0], pane)
        await settled(sc) { pane.shown?.first?.name == "Front" }
        pane.removeButtons[0].performClick(nil)
        await settled(sc) { pane.shown?.count == 3 }
        XCTAssertEqual(pane.nameFields.map(\.stringValue), ["Stage 1", "Stage 2", "Stage 3"])
        XCTAssertEqual(pane.messageLabel.stringValue, "")
    }

    /// A12: the settings window at its least size → the name and destinations columns give way;
    /// Edit, Monitor and remove stay whole inside the table, where a click reaches them.
    func testVideoOutputsNarrowWindowKeepsButtons() async throws {
        let (_, sc) = try await openThree()
        let pane = sc.videoPane
        let window = try XCTUnwrap(sc.window)
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        window.setContentSize(NSSize(width: 1300, height: 800))
        window.contentView?.layoutSubtreeIfNeeded()
        pane.fitColumns()
        let wideName = pane.nameWidth
        window.setContentSize(window.contentMinSize)
        window.contentView?.layoutSubtreeIfNeeded()
        pane.fitColumns()
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertLessThan(pane.nameWidth, wideName, "the name gave way")
        let visible = pane.scroll.contentView.bounds
        for button in pane.editButtons + pane.monitorButtons + pane.removeButtons {
            let f = button.convert(button.bounds, to: pane.scroll.contentView)
            XCTAssertTrue(visible.contains(f), "\(button.accessibilityIdentifier()) \(f) in \(visible)")
            let mid = button.convert(NSPoint(x: button.bounds.midX, y: button.bounds.midY), to: nil)
            XCTAssertTrue(window.contentView?.hitTest(mid)?.isDescendant(of: button) == true, "a click reaches it")
        }
    }

    // MARK: B. The stage editor

    /// B1: a stage's editor → a window of its own (not a sheet) titled for the stage, with the
    /// name, layer, keep-black box, size text and its button at the top; the region table, the
    /// region box, the new-region pop-up and the canvas below; the guides box and the scale pop-up
    /// at the foot.
    func testStageEditorOpensAsWindowWithAllAreas() async throws {
        let (_, sc) = try await openG4()
        await settled(sc) { sc.videoPane.editButtons.count == 1 }
        sc.videoPane.editButtons[0].performClick(nil)
        let editor = try XCTUnwrap(sc.stageEditors[ModelID(stageA)])
        let window = try XCTUnwrap(editor.window)
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertTrue(window.isVisible)
        XCTAssertNil(window.sheetParent, "not a sheet")
        XCTAssertTrue(window.styleMask.contains(.resizable))
        XCTAssertEqual(window.title, String(format: loc("stageEditor.title"), "Stage 1"))
        func y(_ v: NSView) -> CGFloat { frame(v, in: window).midY }
        // Top to bottom (AppKit counts y upwards).
        let column: [NSView] = [
            editor.nameField, editor.sizeLabel, editor.regionList, editor.newRegionPopup, editor.canvasScroll,
            editor.guidesCheck,
        ]
        let ys = column.map(y)
        XCTAssertEqual(ys, ys.sorted(by: >), "name, size, regions, new region, canvas, foot")
        XCTAssertEqual(y(editor.layerField), y(editor.nameField), accuracy: 3)
        XCTAssertEqual(y(editor.blackCheck), y(editor.nameField), accuracy: 3)
        XCTAssertEqual(y(editor.resizeButton), y(editor.sizeLabel), accuracy: 3)
        XCTAssertEqual(y(editor.scalePopup), y(editor.guidesCheck), accuracy: 3)
        XCTAssertGreaterThan(frame(editor.scalePopup, in: window).minX, frame(editor.guidesCheck, in: window).maxX)
        XCTAssertGreaterThan(
            frame(editor.regionWidthField, in: window).minX, frame(editor.regionList, in: window).maxX,
            "the region box beside the table")
    }

    /// B3: a new stage's layer reads the top's word; the stepper down gives 999, 998; 1000 typed
    /// shows the top's word again; 0 typed or stepped to shows the bottom's word; a non-number or
    /// one above 1000 is refused and the old value stays.
    func testStageEditorLayerFieldWordsAndStepper() async throws {
        let (rig, sc) = try await openThree()
        choose(loc("settings.video.addEmpty"), in: sc.videoPane.addPopup)
        await settled(sc) { sc.videoPane.shown?.count == 4 }
        let editor = try XCTUnwrap(sc.stageEditor)
        func layer() -> Double? { rig.store.model?.stages.last?.raw["layer"]?.doubleValue }
        await editorSettled(sc, editor) { editor.layerField.stringValue == loc("stageEditor.layer.top") }
        XCTAssertEqual(editor.layerStepper.integerValue, 1000)
        for expected in [999, 998] {
            editor.layerStepper.integerValue -= 1
            _ = editor.layerStepper.sendAction(editor.layerStepper.action, to: editor.layerStepper.target)
            await editorSettled(sc, editor) { layer() == Double(expected) }
            XCTAssertEqual(editor.layerField.stringValue, String(expected))
        }
        type("1000", into: editor.layerField, editor)
        await editorSettled(sc, editor) { layer() == 1000 }
        XCTAssertEqual(editor.layerField.stringValue, loc("stageEditor.layer.top"))
        type("0", into: editor.layerField, editor)
        await editorSettled(sc, editor) { layer() == 0 }
        XCTAssertEqual(editor.layerField.stringValue, loc("stageEditor.layer.bottom"))
        type("1", into: editor.layerField, editor)
        await editorSettled(sc, editor) { layer() == 1 }
        editor.layerStepper.integerValue = 0
        _ = editor.layerStepper.sendAction(editor.layerStepper.action, to: editor.layerStepper.target)
        await editorSettled(sc, editor) { layer() == 0 }
        XCTAssertEqual(editor.layerField.stringValue, loc("stageEditor.layer.bottom"))
        for bad in ["abc", "1001", "-1", "2.5"] {
            type(bad, into: editor.layerField, editor)
            XCTAssertEqual(editor.messageLabel.stringValue, loc("settings.video.badLayer"), bad)
            XCTAssertEqual(editor.layerField.stringValue, loc("stageEditor.layer.bottom"), "\(bad): the old value")
        }
        await editor.editing?.value
        XCTAssertEqual(layer(), 0)
        // The words typed are taken too.
        type(loc("stageEditor.layer.top"), into: editor.layerField, editor)
        await editorSettled(sc, editor) { layer() == 1000 }
    }

    /// B4: a new stage's keep-black box is ticked; unticking it sets the stage's keep-black off at
    /// once (one undo step), ticking it puts it back (the black itself: Q819, engine video tests).
    func testStageEditorKeepBlackBox() async throws {
        let (rig, sc) = try await openThree()
        choose(loc("settings.video.addEmpty"), in: sc.videoPane.addPopup)
        await settled(sc) { sc.videoPane.shown?.count == 4 }
        let editor = try XCTUnwrap(sc.stageEditor)
        await editorSettled(sc, editor) { editor.blackCheck.state == .on }
        editor.blackCheck.performClick(nil)
        await editorSettled(sc, editor) { rig.store.model?.stages.last?.raw["keep_black"] == .bool(false) }
        XCTAssertEqual(editor.blackCheck.state, .off)
        await assertUndoNames("stage_keep_black", rig.store)
        editor.blackCheck.performClick(nil)
        await editorSettled(sc, editor) { rig.store.model?.stages.last?.raw["keep_black"] == .bool(true) }
        XCTAssertEqual(editor.blackCheck.state, .on)
    }

    /// B5: the size is plain text with a button beside it: it cannot be typed in or selected, and a
    /// click on it does nothing.
    func testStageEditorSizeIsReadOnlyText() async throws {
        let (rig, sc) = try await openG4()
        let editor = sc.openStageEditor(ModelID(stageA))
        let window = try XCTUnwrap(editor.window)
        window.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(editor.sizeLabel.stringValue, "3840 × 1080")
        XCTAssertFalse(editor.sizeLabel.isEditable)
        XCTAssertFalse(editor.sizeLabel.isSelectable)
        XCTAssertEqual(editor.resizeButton.title, loc("stageEditor.resize"))
        XCTAssertLessThan(frame(editor.sizeLabel, in: window).maxX, frame(editor.resizeButton, in: window).minX)
        editor.sizeLabel.mouseDown(with: try press(editor))
        XCTAssertFalse(window.firstResponder is NSText, "no caret")
        XCTAssertNil(editor.resizeDialog)
        XCTAssertEqual(rig.store.document?.canUndo, false)
    }

    /// B9: the region table: each row has its letter, colour dot, a thumbnail with its region lit,
    /// its route pop-up and a remove button; a click on a row selects its region, the row drawn
    /// selected and the canvas drawing it darker.
    func testStageEditorRegionTableRows() async throws {
        let (_, sc) = try await openG4()
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { editor.regionRows.count == 2 }
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        XCTAssertEqual(editor.regionLetters.map(\.stringValue), ["A", "B"])
        XCTAssertEqual(editor.regionChips.map(\.colour), [RegionColour.of(0), RegionColour.of(1)])
        XCTAssertEqual(editor.regionThumbnails.map(\.colour), editor.regionChips.map(\.colour))
        XCTAssertEqual(
            editor.regionThumbnails.map(\.regionBounds), editor.regions.map(\.bounds),
            "each thumbnail lights its region")
        let thumb = editor.regionThumbnails[1]
        XCTAssertEqual(thumb.regionFrame.minX, thumb.stageFrame.midX, accuracy: 0.5, "B: the right half")
        XCTAssertEqual(editor.regionRoutePopups.count, 2)
        XCTAssertEqual(editor.regionRemoveButtons.count, 2)
        XCTAssertEqual(editor.canvas.selected, 0)
        XCTAssertEqual(editor.regionRows.map(\.isSelected), [true, false])
        editor.regionRows[1].mouseDown(with: try press(editor))
        XCTAssertEqual(editor.canvas.selected, 1, "the canvas draws B darker")
        XCTAssertEqual(editor.regionRows.map(\.isSelected), [false, true])
        XCTAssertEqual(editor.regionHeading.stringValue, String(format: loc("stageEditor.regionHeading"), "B"))
        // The thumbnail is part of its row.
        editor.regionThumbnails[0].mouseDown(with: try press(editor))
        XCTAssertEqual(editor.canvas.selected, 0)
    }

    /// B10: a region's route pop-up lists none, a separator, then every route named with its
    /// display and its rotation, the current one chosen; picking another moves the canvas label to
    /// it and undo moves it back.
    func testStageEditorRoutePopupNamesAndPick() async throws {
        let (rig, sc) = try await openG4()
        let editor = sc.openStageEditor(ModelID(stageA))
        guard
            case .success = await rig.store.send(
                command: .setRoute(ModelID(route2), .object(["type": .string("rotation"), "value": .int(90)])))
        else { return XCTFail("rotate") }
        await editorSettled(sc, editor) {
            self.titles(editor.regionRoutePopups[0]).last == "Output 2 (Virtual V2, 90°)"
        }
        let popup = editor.regionRoutePopups[0]
        XCTAssertEqual(
            titles(popup), [loc("stageEditor.noRoute"), "Output 1 (Virtual V1)", "Output 2 (Virtual V2, 90°)"])
        XCTAssertTrue(popup.menu?.items[1].isSeparatorItem == true, "a separator after none")
        XCTAssertEqual(popup.titleOfSelectedItem, "Output 1 (Virtual V1)")
        XCTAssertEqual(popup.selectedItem?.state, .on, "the current one ticked")
        choose("Output 2 (Virtual V2, 90°)", in: popup)
        await editorSettled(sc, editor) { editor.canvas.regions[0].route == "Output 2" }
        XCTAssertEqual(StageCanvasView.label(editor.canvas.regions[0]), "A → Output 2")
        await assertUndoNames("region_route", rig.store)
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.canvas.regions[0].route == "Output 1" }
        XCTAssertEqual(editor.regionRoutePopups[0].titleOfSelectedItem, "Output 1 (Virtual V1)")
    }

    /// B11 and #813 G2: the new-region pop-up → a route picked: region B covers the whole stage on
    /// that route, selected; undo removes it. On a stage with no route a region with none can still
    /// be added.
    func testStageEditorNewRegionCoversStage() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080), (route2, "Output 2", 1280, 720)], width: 1920,
            regions: [(regionA, route1, 0, 1920)], displays: [(route1, "V1"), (route2, "V2")])
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { self.titles(editor.newRegionPopup).count == 4 }
        XCTAssertEqual(
            titles(editor.newRegionPopup),
            [
                loc("stageEditor.newRegion"), "On Output 1 (Virtual V1)", "On Output 2 (Virtual V2)",
                loc("stageEditor.newRegionNone"),
            ])
        choose("On Output 2 (Virtual V2)", in: editor.newRegionPopup)
        await editorSettled(sc, editor) { editor.regionRows.count == 2 }
        XCTAssertEqual(editor.regionLetters.map(\.stringValue), ["A", "B"])
        XCTAssertEqual(editor.regionRoutePopups.last?.titleOfSelectedItem, "Output 2 (Virtual V2)")
        XCTAssertEqual(editor.regions.last?.bounds, RegionBounds(x: 0, y: 0, width: 1920, height: 1080))
        XCTAssertEqual(editor.canvas.selected, 1, "B selected")
        await assertUndoNames("add_region", rig.store)
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.regionRows.count == 1 }
        // A stage with no route at all still takes a region on none.
        for id in [route1, route2] { _ = await rig.store.send(command: .removeRoute(ModelID(id))) }
        await editorSettled(sc, editor) { self.titles(editor.newRegionPopup).count == 2 }
        XCTAssertEqual(titles(editor.newRegionPopup), [loc("stageEditor.newRegion"), loc("stageEditor.newRegionNone")])
        choose(loc("stageEditor.newRegionNone"), in: editor.newRegionPopup)
        await editorSettled(sc, editor) { editor.regionRows.count == 2 }
        XCTAssertNil(editor.regions.last?.route)
    }

    /// B12: region B (the whole of a 1920 x 1080 stage) selected → its box shows its size with the
    /// lock between, its lower left from the stage's centre (y up) and its upper right, read only.
    func testStageEditorRegionBoxValues() async throws {
        let (_, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920,
            regions: [(regionA, route1, 0, 960), (regionB, route1, 0, 1920)])
        let editor = sc.openStageEditor(ModelID(stageA))
        let window = try XCTUnwrap(editor.window)
        editor.regionRows[1].mouseDown(with: try press(editor))
        XCTAssertEqual(editor.regionHeading.stringValue, String(format: loc("stageEditor.regionHeading"), "B"))
        XCTAssertEqual(
            [editor.regionWidthField, editor.regionHeightField, editor.lowerLeftXField, editor.lowerLeftYField]
                .map(\.stringValue), ["1920", "1080", "-960", "-540"])
        XCTAssertEqual([editor.upperRightXLabel.stringValue, editor.upperRightYLabel.stringValue], ["960", "540"])
        XCTAssertFalse(editor.upperRightXLabel.isEditable)
        window.contentView?.layoutSubtreeIfNeeded()
        let lock = frame(editor.aspectLock, in: window)
        XCTAssertGreaterThan(lock.minX, frame(editor.regionWidthField, in: window).maxX, "the lock between")
        XCTAssertLessThan(lock.maxX, frame(editor.regionHeightField, in: window).minX)
        XCTAssertNotNil(editor.aspectLock.image)
    }

    /// B13: the lock off, region B (the whole stage) → width 960: B keeps its lower-left corner
    /// (-960, -540), its upper right becomes 0, 540 and the canvas hatches its overlap with A;
    /// height 540 then gives an upper right of 0, 0. One undo per field.
    func testStageEditorTypingSizeKeepsLowerLeft() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920,
            regions: [(regionA, route1, 0, 1920), (regionB, route1, 0, 1920)])
        let editor = sc.openStageEditor(ModelID(stageA))
        editor.regionRows[1].mouseDown(with: try press(editor))
        XCTAssertEqual(editor.aspectLock.state, .off, "off at first")
        type("960", into: editor.regionWidthField, editor)
        await editorSettled(sc, editor) { editor.regions[1].bounds.width == 960 }
        XCTAssertEqual([editor.lowerLeftXField.stringValue, editor.lowerLeftYField.stringValue], ["-960", "-540"])
        XCTAssertEqual([editor.upperRightXLabel.stringValue, editor.upperRightYLabel.stringValue], ["0", "540"])
        XCTAssertEqual(editor.canvas.blendAreas, [], "B inside A blends neither: nothing hatched")
        await assertUndoNames("resize_region", rig.store)
        type("540", into: editor.regionHeightField, editor)
        await editorSettled(sc, editor) { editor.regions[1].bounds.height == 540 }
        XCTAssertEqual(editor.regions[1].bounds, RegionBounds(x: 0, y: 540, width: 960, height: 540))
        XCTAssertEqual([editor.lowerLeftXField.stringValue, editor.lowerLeftYField.stringValue], ["-960", "-540"])
        XCTAssertEqual([editor.upperRightXLabel.stringValue, editor.upperRightYLabel.stringValue], ["0", "0"])
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.regions[1].bounds.height == 1080 }
        XCTAssertEqual(editor.regions[1].bounds.width, 960, "one field undone")
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.regions[1].bounds.width == 1920 }
    }

    /// B14: the lock on, a 1920 x 1080 region → width 960 sets the height to 540 too, one step; the
    /// lock is the window's own (not saved, no undo step).
    func testStageEditorAspectLockLinksSize() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920, regions: [(regionA, route1, 0, 1920)])
        let editor = sc.openStageEditor(ModelID(stageA))
        editor.aspectLock.performClick(nil)
        XCTAssertEqual(editor.aspectLock.state, .on)
        XCTAssertEqual(rig.store.document?.canUndo, false, "the lock is no edit")
        type("960", into: editor.regionWidthField, editor)
        await editorSettled(sc, editor) { editor.regions[0].bounds.width == 960 }
        XCTAssertEqual(editor.regions[0].bounds, RegionBounds(x: 0, y: 540, width: 960, height: 540))
        XCTAssertEqual(editor.regionHeightField.stringValue, "540")
        type("270", into: editor.regionHeightField, editor)
        await editorSettled(sc, editor) { editor.regions[0].bounds.height == 270 }
        XCTAssertEqual(editor.regions[0].bounds.width, 480)
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.regions[0].bounds.width == 960 }
        XCTAssertEqual(editor.regions[0].bounds.height, 540, "width and height were one step")
    }

    /// B15 and #813 G3: a corner or size that would put the region past the stage's edge is refused
    /// with a message and the field shows the old value; the region is unchanged and nothing sent.
    func testStageEditorCornerOutsideStageRefused() async throws {
        let (rig, sc) = try await openG4()
        let editor = sc.openStageEditor(ModelID(stageA))
        editor.regionRows[1].mouseDown(with: try press(editor))
        let outside = String(format: loc("stageEditor.outside"), 3840, 1080)
        let b = RegionBounds(x: 1920, y: 0, width: 1920, height: 1080)
        for (field, text) in [
            (editor.lowerLeftXField, "1000"), (editor.lowerLeftXField, "-1921"), (editor.lowerLeftYField, "1"),
            (editor.regionWidthField, "4000"), (editor.regionHeightField, "1081"),
            (editor.regionWidthField, "9223372036854775807"),
        ] {
            let before = field.stringValue
            type(text, into: field, editor)
            XCTAssertEqual(editor.messageLabel.stringValue, outside, text)
            XCTAssertEqual(field.stringValue, before, "\(text): the old value")
            XCTAssertEqual(editor.regions[1].bounds, b)
        }
        type("abc", into: editor.lowerLeftXField, editor)
        XCTAssertEqual(editor.messageLabel.stringValue, loc("stageEditor.badNumber"))
        type("0", into: editor.regionWidthField, editor)
        XCTAssertEqual(editor.messageLabel.stringValue, loc("stageEditor.badNumber"), "0 is no size")
        await editor.editing?.value
        XCTAssertEqual(rig.store.document?.canUndo, false, "nothing was sent")
        // Inside is taken, and the message goes.
        type("-1920", into: editor.lowerLeftXField, editor)
        await editorSettled(sc, editor) { editor.regions[1].bounds.x == 0 }
        XCTAssertEqual(editor.messageLabel.stringValue, "")
        await assertUndoNames("move_region", rig.store)
    }

    /// B16: no region selected (its last region removed) → every region field a dash and off, the
    /// box's heading saying none is chosen.
    func testStageEditorNoSelectionShowsDashes() async throws {
        let (_, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920, regions: [(regionA, route1, 0, 1920)])
        let editor = sc.openStageEditor(ModelID(stageA))
        XCTAssertEqual(editor.regionHeading.stringValue, String(format: loc("stageEditor.regionHeading"), "A"))
        XCTAssertTrue(editor.regionWidthField.isEnabled)
        editor.regionRemoveButtons[0].performClick(nil)
        await editorSettled(sc, editor) { editor.regionRows.isEmpty }
        XCTAssertEqual(editor.regionHeading.stringValue, loc("stageEditor.noRegion"))
        for f in [editor.regionWidthField, editor.regionHeightField, editor.lowerLeftXField, editor.lowerLeftYField] {
            XCTAssertEqual(f.stringValue, StageEditorWindowController.dash)
            XCTAssertFalse(f.isEnabled)
        }
        XCTAssertFalse(editor.aspectLock.isEnabled)
        XCTAssertEqual(editor.upperRightXLabel.stringValue, StageEditorWindowController.dash)
        XCTAssertNil(editor.canvas.selected)
    }

    /// A long stage name is cut with an ellipsis so the canvas label still shows, size kept.
    func testStageCanvasLongNameIsCutKeepingSize() {
        let canvas = StageCanvasView()
        canvas.stageName = String(repeating: "Long stage name ", count: 8)
        canvas.stageSize = NSSize(width: 1920, height: 1080)
        let label = canvas.stageLabel(fitting: 200)
        let lines = label.components(separatedBy: "\n")
        XCTAssertEqual(lines.last, "1920 × 1080")
        XCTAssertTrue(lines[0].hasSuffix("…"), label)
        XCTAssertLessThan(lines[0].count, canvas.stageName.count)
        canvas.stageName = "Cyc"
        XCTAssertEqual(canvas.stageLabel(fitting: 200), canvas.stageLabel)
    }

    /// B17: the canvas: the stage outline with its name and size in the middle; each routed region
    /// in its colour labelled "A → Output 1"; the selected one darker; a click on a region selects
    /// it and its row.
    func testStageEditorCanvasDrawsRegionsAndLabels() async throws {
        let (_, sc) = try await openG4()
        let editor = sc.openStageEditor(ModelID(stageA))
        let window = try XCTUnwrap(editor.window)
        window.contentView?.layoutSubtreeIfNeeded()
        editor.layoutCanvas()
        XCTAssertEqual(editor.canvas.stageLabel, "Stage 1\n3840 × 1080")
        XCTAssertEqual(editor.canvas.regions.map(StageCanvasView.label), ["A → Output 1", "B → Output 2"])
        XCTAssertEqual(editor.canvas.regions.map(\.colour), editor.regionChips.map(\.colour))
        let stage = editor.canvas.stageFrame
        let frames = editor.canvas.regionFrames
        XCTAssertEqual(frames[0].minX, stage.minX, accuracy: 0.5)
        XCTAssertEqual(frames[0].width, stage.width / 2, accuracy: 0.5)
        XCTAssertEqual(frames[1].maxX, stage.maxX, accuracy: 0.5)
        XCTAssertTrue(editor.canvas.blendAreas.isEmpty, "side by side: nothing hatched")
        XCTAssertEqual(editor.canvas.selected, 0)
        let atB = editor.canvas.convert(NSPoint(x: frames[1].midX, y: frames[1].midY), to: nil)
        XCTAssertTrue(window.contentView?.hitTest(atB) === editor.canvas)
        editor.canvas.mouseDown(with: try press(editor, at: atB))
        XCTAssertEqual(editor.canvas.selected, 1)
        XCTAssertEqual(editor.regionRows.map(\.isSelected), [false, true], "its row too")
        XCTAssertEqual(editor.lowerLeftXField.stringValue, "0", "B's lower left: the stage's centre")
    }

    /// B18: a region with no route is drawn lighter with a dashed outline, labelled by its letter
    /// alone.
    func testStageEditorNoRouteRegionDashedLetterOnly() async throws {
        let (_, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 3840,
            regions: [(regionA, route1, 0, 1920), (regionB, nil, 1920, 1920)])
        let editor = sc.openStageEditor(ModelID(stageA))
        XCTAssertNil(editor.canvas.regions[1].route, "drawn dashed and lighter")
        XCTAssertEqual(editor.canvas.regions.map(StageCanvasView.label), ["A → Output 1", "B"])
        XCTAssertEqual(editor.regionRoutePopups[1].titleOfSelectedItem, loc("stageEditor.noRoute"))
    }

    /// B19: the scale pop-up at the foot lists fit, then percentages up to 400; 50 draws the
    /// stage at half its pixels, scrolled when it is larger than the pane; fit fills the pane again.
    func testStageEditorScalePopupFitAndPercent() async throws {
        let (_, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 3840, regions: [(regionA, route1, 0, 3840)])
        let editor = sc.openStageEditor(ModelID(stageA))
        let window = try XCTUnwrap(editor.window)
        window.contentView?.layoutSubtreeIfNeeded()
        editor.layoutCanvas()
        XCTAssertEqual(editor.scalePopup.itemTitles.first, loc("stageEditor.scale.fit"))
        XCTAssertEqual(editor.scalePopup.itemTitles.last, "400%")
        XCTAssertEqual(editor.scalePopup.titleOfSelectedItem, loc("stageEditor.scale.fit"))
        let room = editor.canvasScroll.contentView.bounds.size
        XCTAssertEqual(editor.canvas.frame.size, room, "fit fills the pane")
        choose("50%", in: editor.scalePopup)
        XCTAssertEqual(editor.canvas.stageFrame.width, 1920, accuracy: 0.5, "half of 3840 pixels")
        XCTAssertEqual(editor.canvas.stageFrame.height, 540, accuracy: 0.5)
        XCTAssertGreaterThan(editor.canvas.frame.width, editor.canvasScroll.contentView.bounds.width, "it scrolls")
        choose(loc("stageEditor.scale.fit"), in: editor.scalePopup)
        XCTAssertEqual(editor.canvas.frame.size, editor.canvasScroll.contentView.bounds.size)
        XCTAssertLessThanOrEqual(editor.canvas.stageFrame.width, room.width)
    }

    /// B20: the guides box at the foot is off and unticked while no region has a route; one routed
    /// region turns it on, and a click shows that route's guides as its row's box does.
    func testStageEditorGuidesBoxDisabledWithoutRoutes() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920, regions: [(regionA, nil, 0, 1920)],
            displays: [(route1, "V1")])
        let editor = sc.openStageEditor(ModelID(stageA))
        XCTAssertFalse(editor.guidesCheck.isEnabled)
        XCTAssertEqual(editor.guidesCheck.state, .off)
        await editorSettled(sc, editor) { self.titles(editor.regionRoutePopups[0]).last == "Output 1 (Virtual V1)" }
        choose("Output 1 (Virtual V1)", in: editor.regionRoutePopups[0])
        await editorSettled(sc, editor) { editor.guidesCheck.isEnabled }
        editor.guidesCheck.performClick(nil)
        await editorSettled(sc, editor) { rig.store.videoOutputs.route(ModelID(self.route1))?.guides == true }
        XCTAssertEqual(editor.guidesCheck.state, .on)
        await settled(sc) { sc.videoRoutingPane.guideChecks.first?.state == .on }
    }

    /// B22: a stage's editor open, the stage removed on Video Outputs → the editor closes; undo
    /// brings the stage back without opening it again.
    func testStageEditorClosesWhenStageRemoved() async throws {
        let (rig, sc) = try await openThree()
        let pane = sc.videoPane
        pane.editButtons[1].performClick(nil)
        let editor = try XCTUnwrap(sc.stageEditors[ModelID(stageB)])
        XCTAssertEqual(editor.window?.isVisible, true)
        pane.removeButtons[1].performClick(nil)
        await settled(sc) { pane.shown?.count == 2 }
        await assertEventually("the editor went") { editor.window?.isVisible == false }
        XCTAssertNil(sc.stageEditors[ModelID(stageB)])
        _ = await rig.store.undo()
        await settled(sc) { pane.shown?.count == 3 }
        await settle()
        XCTAssertEqual(editor.window?.isVisible, false, "the undo does not reopen it")
        XCTAssertNil(sc.stageEditors[ModelID(stageB)])
    }

    /// B23: Show Mode on → the editor opens and edits as in Edit mode.
    func testStageEditorEditableInShowMode() async throws {
        let (rig, sc) = try await openG4()
        _ = await rig.store.setShowMode(true).value
        await settled(sc) { rig.store.showMode }
        let editor = sc.openStageEditor(ModelID(stageA))
        XCTAssertEqual(editor.window?.isVisible, true)
        for c in [editor.nameField, editor.layerField, editor.blackCheck, editor.resizeButton, editor.newRegionPopup]
            as [NSControl]
        {
            XCTAssertTrue(c.isEnabled, "\(c.accessibilityIdentifier())")
        }
        type("Cyc", into: editor.nameField, editor)
        await editorSettled(sc, editor) { editor.window?.title == String(format: loc("stageEditor.title"), "Cyc") }
        type("1000", into: editor.regionWidthField, editor)
        await editorSettled(sc, editor) { editor.regions[0].bounds.width == 1000 }
        try resize(editor, width: "1920", height: "1080")
        await editorSettled(sc, editor) { editor.sizeLabel.stringValue == "1920 × 1080" }
    }

    /// B24: the editor at its least size: the region box, the canvas and the foot stay inside the
    /// window, no control is cut, and the canvas fits the stage under "fit".
    func testStageEditorNarrowWindowNoClipping() async throws {
        let (_, sc) = try await openG4()
        let editor = sc.openStageEditor(ModelID(stageA))
        let window = try XCTUnwrap(editor.window)
        window.setContentSize(StageEditorWindowController.minSize)
        window.contentView?.layoutSubtreeIfNeeded()
        editor.layoutCanvas()
        let content = try XCTUnwrap(window.contentView).bounds
        let controls: [NSView] =
            [
                editor.nameField, editor.layerField, editor.layerStepper, editor.blackCheck, editor.sizeLabel,
                editor.resizeButton, editor.regionWidthField, editor.aspectLock, editor.regionHeightField,
                editor.lowerLeftXField, editor.lowerLeftYField, editor.upperRightYLabel, editor.newRegionPopup,
                editor.canvasScroll, editor.guidesCheck, editor.scalePopup, editor.maskText,
            ] + editor.regionRoutePopups + editor.regionRemoveButtons
        XCTAssertEqual(editor.maskText.stringValue, loc("stageEditor.mask.hint"), "no mask: the hint, whole")
        for v in controls {
            let f = frame(v, in: window)
            XCTAssertTrue(content.contains(f), "\(v.accessibilityIdentifier()) \(f) inside \(content)")
            if let c = v as? NSControl, !(c is NSPopUpButton) {
                XCTAssertGreaterThanOrEqual(
                    f.width + 0.5, c.fittingSize.width, "\(v.accessibilityIdentifier()) not cut")
            }
        }
        XCTAssertGreaterThan(frame(editor.scalePopup, in: window).minX, frame(editor.guidesCheck, in: window).maxX)
        XCTAssertTrue(editor.canvas.bounds.contains(editor.canvas.stageFrame), "the stage fits its canvas")
        XCTAssertGreaterThan(editor.canvas.stageFrame.width, 100)
    }

    // MARK: C. The route editor

    /// Opens Output Routing row `n`'s editor (off screen).
    private func routeEditor(_ sc: WorkspaceSettingsWindowController, _ n: Int = 0) throws -> RouteEditorController {
        sc.videoRoutingPane.editButtons[n].performClick(nil)
        return try XCTUnwrap(sc.routeEditor)
    }

    /// C1: a route row's Edit → a dialog window of its own (not a sheet on the settings window),
    /// titled for editing the route: name, size with the take-the-display's-size button, rotation,
    /// scaling with one line under it, the display and its size, Cancel and OK.
    func testRouteEditorOpensAsModalWindow() async throws {
        let (_, sc) = try await openG4()
        await settled(sc) { sc.videoRoutingPane.editButtons.count == 2 }
        let editor = try routeEditor(sc)
        let window = try XCTUnwrap(editor.window)
        XCTAssertNil(window.sheetParent, "not a sheet")
        XCTAssertNil(sc.window?.attachedSheet)
        XCTAssertTrue(window.styleMask.contains(.titled))
        XCTAssertEqual(window.title, loc("routeEditor.title"))
        XCTAssertEqual(editor.nameField.stringValue, "Output 1")
        XCTAssertEqual([editor.widthField.stringValue, editor.heightField.stringValue], ["1920", "1080"])
        XCTAssertEqual(editor.fromDisplayButton.title, loc("routeEditor.fromDisplay"))
        XCTAssertEqual(editor.rotationPopup.itemTitles, ["0°", "90°", "180°", "270°"])
        XCTAssertEqual(editor.scalingNote.stringValue, loc("routeEditor.scaling.note.fill"))
        XCTAssertEqual(editor.displayPopup.titleOfSelectedItem, "Virtual V1 (1920 × 1080)")
        XCTAssertFalse(editor.displaySizeLabel.isEditable)
        XCTAssertEqual([editor.cancelButton.title, editor.okButton.title], ["Cancel", "OK"])
        XCTAssertEqual(window.defaultButtonCell, editor.okButton.cell, "Return is OK")
        XCTAssertTrue(sc.owns(window), "Edit > Undo acts on this workspace from it")
        editor.cancelButton.performClick(nil)
        XCTAssertNil(sc.routeEditor)
    }

    /// What a dialog run for real showed while it was up (read inside its modal run).
    private final class Seen: @unchecked Sendable {
        var modal = false
        var standingBack = false
    }

    /// Runs `body` from inside the modal run about to start: a test's body is itself a main-queue job,
    /// so the main queue does not drain in a nested modal run, but a run-loop timer in the common
    /// modes fires there. A run `body` did not end is aborted, so a failure cannot hang the test.
    private func insideModalRun(_ body: @escaping @MainActor () -> Void) {
        let timer = Timer(timeInterval: 0.2, repeats: false) { _ in
            MainActor.assumeIsolated {
                body()
                if NSApp.modalWindow != nil { NSApp.abortModal() }
            }
        }
        RunLoop.main.add(timer, forMode: .common)
    }

    /// C1, B6 on screen: the route editor and the resize dialog run modally over the app, the stage on
    /// the menu-bar display standing back meanwhile; Cancel ends the run at once and the stage covers
    /// again. (Other tests drive these dialogs off screen.)
    func testRouteEditorAndResizeDialogRunModallyWithTheStageStoodBack() async throws {
        let (rig, sc) = try await openG4()
        await settled(sc) { sc.videoRoutingPane.editButtons.count == 2 }
        WorkspaceSettingsWindowController.runsDialogs = true
        defer { WorkspaceSettingsWindowController.runsDialogs = false }

        let route = Seen()
        insideModalRun {
            let window = sc.routeEditor?.window
            route.modal = window != nil && NSApp.modalWindow === window
            route.standingBack = StandBack.shared.isAsking
            sc.routeEditor?.cancelButton.performClick(nil)
        }
        sc.videoRoutingPane.editButtons[0].performClick(nil)  // returns once the modal run has ended
        XCTAssertTrue(route.modal, "the route editor is the app's modal window")
        XCTAssertTrue(route.standingBack, "the stage stands back while it is up")
        XCTAssertNil(sc.routeEditor)
        XCTAssertNil(NSApp.modalWindow)
        XCTAssertFalse(StandBack.shared.isAsking, "covering again once it is down")

        let stage = try XCTUnwrap(rig.store.model?.stages.first?.id)
        sc.videoPane.editButtons[0].performClick(nil)
        let editor = try XCTUnwrap(sc.stageEditors[stage])
        let resize = Seen()
        insideModalRun {
            let window = editor.resizeDialog?.window
            resize.modal = window != nil && NSApp.modalWindow === window
            resize.standingBack = StandBack.shared.isAsking
            editor.resizeDialog?.cancelButton.performClick(nil)
        }
        editor.resizeClicked()
        XCTAssertTrue(resize.modal, "the resize dialog is the app's modal window")
        XCTAssertTrue(resize.standingBack)
        XCTAssertNil(editor.resizeDialog)
        XCTAssertNil(NSApp.modalWindow)
        XCTAssertFalse(StandBack.shared.isAsking)
    }

    /// C2: a 3840 x 2160 display chosen → the take-the-display's-size button makes the size 3840 x
    /// 2160; Cancel leaves the route as it was.
    func testRouteEditorSetSizeFromDisplay() async throws {
        engine.stop()
        engine = try await TestEngine.start(displays: "V1:1920x1080,V2:3840x2160")
        let (rig, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        await displaysListed()
        await settled(sc) { sc.videoRoutingPane.editButtons.count == 1 }
        let editor = try routeEditor(sc)
        choose("Virtual V2 (3840 × 2160)", in: editor.displayPopup)
        XCTAssertEqual(editor.displaySizeLabel.stringValue, "3840 × 2160")
        editor.fromDisplayButton.performClick(nil)
        XCTAssertEqual([editor.widthField.stringValue, editor.heightField.stringValue], ["3840", "2160"])
        editor.cancelButton.performClick(nil)
        await settle()
        XCTAssertEqual(rig.store.model?.routes.first?.raw["width"]?.doubleValue, 1920)
        XCTAssertNil(rig.store.videoOutputs.route(ModelID(stageA))?.mapping, "no display chosen")
        XCTAssertEqual(rig.store.document?.canUndo, false)
    }

    /// C3: rotation 0 and 1920 x 1080 → 90 makes the size 1080 x 1920; 270 from 90 leaves it; 0 from
    /// 270 swaps it back; 180 from 0 leaves it.
    func testRouteEditorRotation90Swaps() async throws {
        let (_, sc) = try await openG4()
        await settled(sc) { sc.videoRoutingPane.editButtons.count == 2 }
        let editor = try routeEditor(sc)
        func size() -> [String] { [editor.widthField.stringValue, editor.heightField.stringValue] }
        for (degrees, expected) in [
            ("90°", ["1080", "1920"]), ("270°", ["1080", "1920"]), ("0°", ["1920", "1080"]),
            ("180°", ["1920", "1080"]), ("270°", ["1080", "1920"]), ("180°", ["1920", "1080"]),
        ] {
            choose(degrees, in: editor.rotationPopup)
            XCTAssertEqual(size(), expected, degrees)
        }
        editor.cancelButton.performClick(nil)
    }

    /// C4: OK on a turned route → its stage's regions are as they were (sizes and places), and the
    /// stage editor names the route with its rotation.
    func testRouteEditorRotationDoesNotChangeRegions() async throws {
        let (rig, sc) = try await openG4()
        await settled(sc) { sc.videoRoutingPane.editButtons.count == 2 }
        let stageEditor = sc.openStageEditor(ModelID(stageA))
        let before = stageEditor.regions
        let editor = try routeEditor(sc)
        choose("90°", in: editor.rotationPopup)
        editor.okButton.performClick(nil)
        await editor.saving?.value
        await editorSettled(sc, stageEditor) {
            stageEditor.regionRoutePopups[0].titleOfSelectedItem == "Output 1 (Virtual V1, 90°)"
        }
        XCTAssertEqual(stageEditor.regions, before, "the regions are unchanged")
        XCTAssertEqual(rig.store.model?.routes.first?.raw["width"]?.doubleValue, 1080)
        XCTAssertEqual(rig.store.model?.routes.first?.raw["rotation"]?.doubleValue, 90)
    }

    /// C5: the scaling pop-up lists centre, fit, stretch and fill (fill for a new route); each
    /// choice has its own line under it, our own words.
    func testRouteEditorScalingPopupAndExplanation() async throws {
        let (_, sc) = try await openG4()
        let routing = sc.videoRoutingPane
        choose(loc("settings.video.addRouteNone"), in: routing.addPopup)
        await settled(sc) { routing.editButtons.count == 3 }
        let editor = try routeEditor(sc, 2)
        XCTAssertEqual(
            editor.scalingPopup.itemTitles,
            ["centre", "fit", "stretch", "fill"].map { loc("settings.video.scaling.\($0)") })
        XCTAssertEqual(editor.scalingPopup.titleOfSelectedItem, loc("settings.video.scaling.fill"), "a new route fills")
        var lines: Set<String> = []
        for s in ["centre", "fit", "stretch", "fill"] {
            choose(loc("settings.video.scaling.\(s)"), in: editor.scalingPopup)
            XCTAssertEqual(editor.scalingNote.stringValue, loc("routeEditor.scaling.note.\(s)"))
            lines.insert(editor.scalingNote.stringValue)
        }
        XCTAssertEqual(lines.count, 4, "a line of its own each")
        editor.cancelButton.performClick(nil)
    }

    /// C6: the display pop-up and its size, read only: a display picked shows its size; none shows
    /// none chosen and the route's own size.
    func testRouteEditorDisplayPopupAndReadOnlySize() async throws {
        let (_, sc) = try await openG4()
        await settled(sc) { sc.videoRoutingPane.editButtons.count == 2 }
        let editor = try routeEditor(sc, 1)
        XCTAssertEqual(
            editor.displayPopup.itemTitles,
            [loc("settings.video.displayNone"), "Virtual V1 (1920 × 1080)", "Virtual V2 (1280 × 720)"])
        XCTAssertEqual(editor.displaySizeLabel.stringValue, "1280 × 720")
        choose("Virtual V1 (1920 × 1080)", in: editor.displayPopup)
        XCTAssertEqual(editor.displaySizeLabel.stringValue, "1920 × 1080")
        choose(loc("settings.video.displayNone"), in: editor.displayPopup)
        XCTAssertEqual(editor.displaySizeLabel.stringValue, "1280 × 720", "the route's own size")
        XCTAssertFalse(editor.fromDisplayButton.isEnabled)
        XCTAssertFalse(editor.displaySizeLabel.isEditable)
        editor.cancelButton.performClick(nil)
    }

    /// C7: OK with the name, size, rotation and scaling changed → one undo step; the display picked
    /// is this Mac's and no undo step; Cancel (and Esc, its key) applies nothing.
    func testRouteEditorOkOneUndoCancelNothing() async throws {
        let (rig, sc) = try await openG4()
        let routing = sc.videoRoutingPane
        await settled(sc) { routing.editButtons.count == 2 }
        let cancelled = try routeEditor(sc)
        XCTAssertEqual(cancelled.cancelButton.keyEquivalent, "\u{1b}", "Esc is Cancel")
        cancelled.nameField.stringValue = "Nope"
        cancelled.cancelButton.performClick(nil)
        await settle()
        XCTAssertEqual(rig.store.model?.routes.first?.raw["name"]?.stringValue, "Output 1")
        XCTAssertEqual(rig.store.document?.canUndo, false, "Cancel sent nothing")
        let editor = try routeEditor(sc)
        editor.nameField.stringValue = "Front"
        choose("90°", in: editor.rotationPopup)
        editor.widthField.stringValue = "1000"
        choose(loc("settings.video.scaling.fit"), in: editor.scalingPopup)
        choose("Virtual V2 (1280 × 720)", in: editor.displayPopup)
        editor.okButton.performClick(nil)
        await editor.saving?.value
        await settled(sc) { routing.shown?.first?.name == "Front" && routing.shown?.first?.display == "V2" }
        XCTAssertNil(sc.routeEditor, "OK takes it down")
        let raw = try XCTUnwrap(rig.store.model?.routes.first?.raw)
        XCTAssertEqual(raw["width"]?.doubleValue, 1000)
        XCTAssertEqual(raw["height"]?.doubleValue, 1920)
        XCTAssertEqual(raw["rotation"]?.doubleValue, 90)
        XCTAssertEqual(raw["scaling"]?.stringValue, "fit")
        await assertUndoNames("edit_route", rig.store)
        _ = await rig.store.undo()
        await settled(sc) { routing.shown?.first?.name == "Output 1" }
        let back = try XCTUnwrap(rig.store.model?.routes.first?.raw)
        XCTAssertEqual(
            [back["width"]?.doubleValue, back["height"]?.doubleValue, back["rotation"]?.doubleValue], [1920, 1080, 0])
        XCTAssertEqual(back["scaling"]?.stringValue, "fill")
        XCTAssertEqual(rig.store.document?.canUndo, false, "one step for all four")
        XCTAssertEqual(routing.shown?.first?.display, "V2", "the display is this Mac's, not undone")
    }

    /// C8: an empty name, or a size outside 1 to 30000 → the dialog stays up saying why; OK does
    /// not take it down.
    func testRouteEditorInvalidInputKeepsDialog() async throws {
        let (rig, sc) = try await openG4()
        await settled(sc) { sc.videoRoutingPane.editButtons.count == 2 }
        let editor = try routeEditor(sc)
        editor.nameField.stringValue = "  "
        editor.okButton.performClick(nil)
        XCTAssertEqual(editor.messageLabel.stringValue, loc("settings.video.badRouteName"))
        XCTAssertTrue(sc.routeEditor === editor)
        editor.nameField.stringValue = "Output 1"
        for (w, h) in [("0", "1080"), ("1920", "30001"), ("wide", "1080"), ("-1", "1")] {
            editor.widthField.stringValue = w
            editor.heightField.stringValue = h
            editor.okButton.performClick(nil)
            XCTAssertEqual(editor.messageLabel.stringValue, loc("routeEditor.badSize"), "\(w) x \(h)")
            XCTAssertTrue(sc.routeEditor === editor, "still up")
        }
        await settle()
        XCTAssertEqual(rig.store.document?.canUndo, false, "nothing sent")
        editor.cancelButton.performClick(nil)
    }

    /// C9: Show Mode on → the route editor opens and OK applies.
    func testRouteEditorWorksInShowMode() async throws {
        let (rig, sc) = try await openG4()
        _ = await rig.store.setShowMode(true).value
        await settled(sc) { rig.store.showMode && sc.videoRoutingPane.editButtons.count == 2 }
        XCTAssertTrue(sc.videoRoutingPane.editButtons[0].isEnabled)
        let editor = try routeEditor(sc)
        editor.nameField.stringValue = "Show"
        editor.okButton.performClick(nil)
        await editor.saving?.value
        await settled(sc) { sc.videoRoutingPane.shown?.first?.name == "Show" }
        XCTAssertNil(sc.routeEditor)
    }

    // MARK: E. Removing a route

    /// E1: Stage 1 with regions A and B on Output 1 → Output 1 removed (no question): the stage's
    /// row says it goes nowhere; its open editor shows both route pop-ups at none, the regions
    /// dashed and labelled by letter only, the guides box off.
    func testRoutesRemoveLeavesRegionsWithNoRoute() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 3840,
            regions: [(regionA, route1, 0, 1920), (regionB, route1, 1920, 1920)], displays: [(route1, "V1")])
        let pane = sc.videoPane
        let routing = sc.videoRoutingPane
        let editor = sc.openStageEditor(ModelID(stageA))
        await settled(sc) { pane.deviceCells.first?.stringValue == "Virtual V1" && routing.removeButtons.count == 1 }
        XCTAssertTrue(editor.guidesCheck.isEnabled)
        routing.removeButtons[0].performClick(nil)
        await settled(sc) { routing.shown?.isEmpty == true }
        XCTAssertEqual(pane.deviceCells.first?.stringValue, loc("settings.video.noDestinations"))
        await editorSettled(sc, editor) {
            editor.regionRoutePopups.allSatisfy { $0.titleOfSelectedItem == loc("stageEditor.noRoute") }
        }
        XCTAssertEqual(editor.canvas.regions.map(StageCanvasView.label), ["A", "B"])
        XCTAssertTrue(editor.canvas.regions.allSatisfy { $0.route == nil }, "dashed")
        XCTAssertFalse(editor.guidesCheck.isEnabled)
        await assertUndoNames("remove_route", rig.store)
    }

    /// E2: undo after the removal → the route is back on its display and both regions on it.
    func testRoutesUndoRestoresRegions() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 3840,
            regions: [(regionA, route1, 0, 1920), (regionB, route1, 1920, 1920)], displays: [(route1, "V1")])
        let routing = sc.videoRoutingPane
        let editor = sc.openStageEditor(ModelID(stageA))
        await settled(sc) { routing.removeButtons.count == 1 }
        routing.removeButtons[0].performClick(nil)
        await settled(sc) { routing.shown?.isEmpty == true }
        _ = await rig.store.undo()
        await settled(sc) { routing.shown?.first?.display == "V1" }
        XCTAssertEqual(routing.displayPopups.first?.titleOfSelectedItem, "Virtual V1 (1920 × 1080)")
        await editorSettled(sc, editor) {
            editor.regionRoutePopups.allSatisfy { $0.titleOfSelectedItem == "Output 1 (Virtual V1)" }
        }
        XCTAssertEqual(editor.regions.map(\.route), [ModelID(route1), ModelID(route1)])
        XCTAssertEqual(sc.videoPane.deviceCells.first?.stringValue, "Virtual V1")
    }
}

// MARK: #869: the Video pages answer a real click and Return

extension VideoSettingsTests {
    /// A key press of Return as the window receives it: key equivalents first, then the responder chain.
    private func pressReturn(in window: NSWindow) throws {
        let event = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber,
                context: nil, characters: "\r", charactersIgnoringModifiers: "\r", isARepeat: false, keyCode: 36))
        if !window.performKeyEquivalent(with: event) { window.sendEvent(event) }
    }

    /// Video Outputs, a row selected or not: a click on Edit opens that stage's editor.
    func testClickingAStageRowsEditButtonOpensItsEditorSelectedOrNot() async throws {
        let (_, sc) = try await openThree()
        let pane = sc.videoPane
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        await settled(sc) { pane.editButtons.count == 3 }
        try userClick(pane.editButtons[1])  // not selected
        XCTAssertNotNil(sc.stageEditors[ModelID(stageB)], "an unselected row's Edit")
        pane.select(ModelID(stageC))
        pane.fitColumns()
        try userClick(pane.editButtons[2])  // selected
        XCTAssertNotNil(sc.stageEditors[ModelID(stageC)], "a selected row's Edit")
    }

    /// A click on a row's text among its controls selects the row (what the row highlight is for).
    func testClickingAStageRowsTextSelectsTheRow() async throws {
        let (_, sc) = try await openThree()
        let pane = sc.videoPane
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        await settled(sc) { pane.sizeLabels.count == 3 }
        try userClick(pane.sizeLabels[1])
        XCTAssertEqual(pane.selectedRow, ModelID(stageB))
    }

    /// A click on Monitor opens the stage's monitor, on a selected row and an unselected one.
    func testClickingAStageRowsMonitorButtonOpensItsMonitorSelectedOrNot() async throws {
        let (rig, sc) = try await openThree()
        let pane = sc.videoPane
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        await settled(sc) { pane.monitorButtons.count == 3 }
        try userClick(pane.monitorButtons[1])
        await settled(sc) { rig.store.videoOutputs.stage(ModelID(self.stageB))?.monitor == true }
        pane.select(ModelID(stageC))
        try userClick(pane.monitorButtons[2])
        await settled(sc) { rig.store.videoOutputs.stage(ModelID(self.stageC))?.monitor == true }
    }

    /// A click on a stage row's remove button removes the stage, selected row or not.
    func testClickingAStageRowsRemoveButtonRemovesItSelectedOrNot() async throws {
        let (rig, sc) = try await openThree()
        let pane = sc.videoPane
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        await settled(sc) { pane.removeButtons.count == 3 }
        try userClick(pane.removeButtons[2])
        await settled(sc) { rig.store.model?.stages.count == 2 && pane.removeButtons.count == 2 }
        pane.select(ModelID(stageB))
        try userClick(pane.removeButtons[1])
        await settled(sc) {
            rig.store.model?.stages.map(\.id) == [ModelID(self.stageA)] && pane.removeButtons.count == 1
        }
    }

    /// Output Routing: Guides' box, Edit and remove each act on a click, selected row or not.
    func testClickingARouteRowsGuidesEditAndRemoveActsSelectedOrNot() async throws {
        let (rig, sc) = try await openG4()
        let routing = sc.videoRoutingPane
        sc.tabs.selectTabViewItem(withIdentifier: "videoRouting")
        await settled(sc) { routing.guideChecks.count == 2 && routing.editButtons.count == 2 }
        try userClick(routing.guideChecks[0])
        await settled(sc) { rig.store.videoOutputs.route(ModelID(self.route1))?.guides == true }
        routing.select(ModelID(route2))
        try userClick(routing.guideChecks[1])
        await settled(sc) { rig.store.videoOutputs.route(ModelID(self.route2))?.guides == true }
        try userClick(routing.editButtons[0])
        XCTAssertNotNil(sc.routeEditor, "an unselected row's Edit")
        sc.endRouteEditor()
        try userClick(routing.editButtons[1])
        XCTAssertNotNil(sc.routeEditor, "a selected row's Edit")
        sc.endRouteEditor()
        try userClick(routing.removeButtons[1])
        await settled(sc) { rig.store.model?.routes.count == 1 }
        routing.select(ModelID(route1))
        try userClick(routing.removeButtons[0])
        await settled(sc) { rig.store.model?.routes.isEmpty == true }
    }

    /// Types `text` in `field` and sends Return as the window dispatches it. Asserts what keeps
    /// Workspace Settings open: Done is the window's default button (so Return would close it),
    /// and the pane takes Return from the field's editor, ending the editing. Once editing has
    /// ended, the same Return reaches Done and closes the window (the control step).
    private func typeNameAndReturn(
        _ field: NSTextField, text: String, pane: VideoSettingsPane, sc: WorkspaceSettingsWindowController
    ) throws {
        let window = try XCTUnwrap(sc.window)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.defaultButtonCell === sc.doneButton.cell, "Return is Done's key")
        XCTAssertTrue(window.makeFirstResponder(field))
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.string = text
        XCTAssertTrue(
            pane.control(field, textView: editor, doCommandBy: #selector(NSResponder.insertNewline(_:))),
            "the pane consumes Return, so it never reaches Done")
        XCTAssertTrue(window.isVisible, "Workspace Settings stays open")
        XCTAssertNil(field.currentEditor(), "the field ended editing")
        try pressReturn(in: window)
        XCTAssertFalse(window.isVisible, "with no field editing, the same Return presses Done")
    }

    /// Type a new name in a stage's name field and press Return: the name is saved, the field
    /// ends editing and the settings window stays open.
    func testReturnInANameFieldSavesItAndKeepsWorkspaceSettingsOpen() async throws {
        let (rig, sc) = try await openThree()
        let pane = sc.videoPane
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        await settled(sc) { pane.nameFields.count == 3 }
        try typeNameAndReturn(pane.nameFields[1], text: "Cyclorama", pane: pane, sc: sc)
        await settled(sc) {
            rig.store.model?.stages.first { $0.id == ModelID(self.stageB) }?.raw["name"]?.stringValue == "Cyclorama"
        }
    }

    /// The same for a route's name on Output Routing.
    func testReturnInARouteNameFieldSavesItAndKeepsWorkspaceSettingsOpen() async throws {
        let (rig, sc) = try await openG4()
        let routing = sc.videoRoutingPane
        sc.tabs.selectTabViewItem(withIdentifier: "videoRouting")
        await settled(sc) { routing.nameFields.count == 2 }
        try typeNameAndReturn(routing.nameFields[0], text: "Front", pane: routing, sc: sc)
        await settled(sc) {
            rig.store.model?.routes.first { $0.id == ModelID(self.route1) }?.raw["name"]?.stringValue == "Front"
        }
    }

    /// Esc in a stage's name field drops what was typed: the old name shows, editing ends and
    /// nothing is saved, then or when the field is left later.
    func testEscInAStageNameFieldDropsTheTypedName() async throws {
        let (rig, sc) = try await openThree()
        let pane = sc.videoPane
        sc.tabs.selectTabViewItem(withIdentifier: "video")
        await settled(sc) { pane.nameFields.count == 3 }
        let window = try XCTUnwrap(sc.window)
        let field = pane.nameFields[1]
        XCTAssertTrue(window.makeFirstResponder(field))
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.string = "Typed"
        XCTAssertTrue(pane.control(field, textView: editor, doCommandBy: #selector(NSResponder.cancelOperation(_:))))
        XCTAssertNil(field.currentEditor(), "editing ended")
        XCTAssertEqual(field.stringValue, "Stage 2")
        let rename: JSONValue = .object(["type": .string("name"), "value": .string("Other")])
        _ = await rig.store.send(command: .setStage(ModelID(stageC), rename))
        await settled(sc) { pane.nameFields.contains { $0.stringValue == "Other" } }
        XCTAssertEqual(
            rig.store.model?.stages.first { $0.id == ModelID(stageB) }?.raw["name"]?.stringValue, "Stage 2",
            "the typed name was never saved")
    }

    /// The same for a route's name on Output Routing.
    func testEscInARouteNameFieldDropsTheTypedName() async throws {
        let (rig, sc) = try await openG4()
        let routing = sc.videoRoutingPane
        sc.tabs.selectTabViewItem(withIdentifier: "videoRouting")
        await settled(sc) { routing.nameFields.count == 2 }
        let window = try XCTUnwrap(sc.window)
        let field = routing.nameFields[0]
        let old = field.stringValue
        XCTAssertTrue(window.makeFirstResponder(field))
        let editor = try XCTUnwrap(field.currentEditor() as? NSTextView)
        editor.string = "Typed"
        XCTAssertTrue(
            routing.control(field, textView: editor, doCommandBy: #selector(NSResponder.cancelOperation(_:))))
        XCTAssertNil(field.currentEditor())
        XCTAssertEqual(field.stringValue, old)
        XCTAssertEqual(
            rig.store.model?.routes.first { $0.id == ModelID(route1) }?.raw["name"]?.stringValue, old)
    }

    /// A selected row's highlight spans the row's width at every window size: after the window
    /// grows, it reaches the holder's right edge less its margin, on both pages.
    func testTheSelectedRowsHighlightFollowsTheRowsWidthWhenTheWindowGrows() async throws {
        let (_, sc) = try await openG4()
        let window = try XCTUnwrap(sc.window)
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil) }
        for (tab, pane) in [("video", sc.videoPane), ("videoRouting", sc.videoRoutingPane)] {
            sc.tabs.selectTabViewItem(withIdentifier: tab)
            await settled(sc) { !pane.nameFields.isEmpty }
            let id = try XCTUnwrap(pane.shown?.first?.id)
            pane.select(id)
            let before = pane.selectionBox.frame.width
            var frame = window.frame
            frame.size.width += 300
            window.setFrame(frame, display: true)
            window.contentView?.layoutSubtreeIfNeeded()
            pane.holder.layoutSubtreeIfNeeded()
            let box = pane.selectionBox.frame
            XCTAssertGreaterThan(box.width, before + 200, "\(tab): the highlight grew with the window")
            XCTAssertEqual(box.maxX, pane.holder.bounds.width - VideoSettingsPane.inset / 2, accuracy: 1, tab)
            frame.size.width -= 300
            window.setFrame(frame, display: true)
        }
    }

    /// A click on a route's warning line (a display that is not connected), inside its block,
    /// selects the route.
    func testClickingARouteRowsWarningLineSelectsTheRow() async throws {
        let settings: [String: Any] = [
            "settings_version": 1,
            "workspaces": [
                "00000000-0000-0000-0000-0000000000d1": [
                    "patches": [String: Any](),
                    "routes": [
                        stageA: ["display": "GONE", "name": "Projector", "width": 1920, "height": 1080]
                    ],
                ]
            ],
        ]
        engine.stop()
        engine = try await TestEngine.start(
            displays: Self.displays, settings: try JSONSerialization.data(withJSONObject: settings))
        let (_, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let routing = sc.videoRoutingPane
        sc.tabs.selectTabViewItem(withIdentifier: "videoRouting")
        await settled(sc) { routing.warningLabels.first?.stringValue == loc("settings.video.warn.missing") }
        routing.select(nil)
        let label = try XCTUnwrap(routing.warningLabels.first)
        try userClick(label)
        XCTAssertNotNil(routing.selectedRow, "the warning line is part of the row")
    }

    // MARK: C. Region grids, canvas modes, resize anchor (#889 part 1)

    /// Stage 1 at 3840 x 1080: A (960 wide at the left) on Output 1 on V1, B (the right half) on
    /// Output 2 on V2, the stage showing its test card; the editor's canvas laid out.
    private func openModes() async throws -> (Rig, StageEditorWindowController, WorkspaceSettingsWindowController) {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080), (route2, "Output 2", 1280, 720)], width: 3840,
            regions: [(regionA, route1, 0, 960), (regionB, route2, 1920, 1920)],
            displays: [(route1, "V1"), (route2, "V2")])
        _ = await rig.client.send({ .request(id: $0, .stageTestCard(stage: ModelID(self.stageA), frame: 5)) })
        let editor = sc.openStageEditor(ModelID(stageA))
        editor.presentsDialogs = false
        await editorSettled(sc, editor) { editor.regionRows.count == 2 }
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        editor.layoutCanvas()
        return (rig, editor, sc)
    }

    /// One drag on the canvas from stage pixel `from` to `to` in `steps` moves, with Command held
    /// (no snapping) when `snapping` is false.
    private func dragCanvas(
        _ editor: StageEditorWindowController, from: (Double, Double), to: (Double, Double), steps: Int = 3,
        snapping: Bool = true
    ) {
        let c = editor.canvas
        c.pointerDown(at: c.viewPoint(x: from.0, y: from.1))
        for i in 1...steps {
            let f = Double(i) / Double(steps)
            c.pointerDragged(
                to: c.viewPoint(x: from.0 + (to.0 - from.0) * f, y: from.1 + (to.1 - from.1) * f), snapping: snapping)
        }
        c.pointerUp(at: c.viewPoint(x: to.0, y: to.1), snapping: snapping)
    }

    private func arrow(_ code: UInt16, _ flags: NSEvent.ModifierFlags = []) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
                characters: "", charactersIgnoringModifiers: "", isARepeat: false, keyCode: code))
    }

    /// Grid box: A's box ticked → the canvas draws the grid over A only and V1 shows it over A's
    /// place while V2 (B's) stays as it was; unticked → both as before; neither click is an undo
    /// step. A region on no route has a box whose grid is on the canvas only.
    func testStageEditorGridBox() async throws {
        let (rig, editor, sc) = try await openModes()
        let undo = rig.store.document?.undoName
        let probe: [[Double]] = [[0.0005, 0.3], [0.3, 0.3]]
        let before = await displayColours("V1", probe)
        let otherBefore = await displayColours("V2", probe)
        XCTAssertEqual(editor.gridChecks.map(\.state), [.off, .off])
        editor.gridChecks[0].performClick(nil)
        await editorSettled(sc, editor) { editor.canvas.regions[0].grid }
        XCTAssertEqual(editor.canvas.regions.map(\.grid), [true, false])
        let grid = await displayColours("V1", probe)
        XCTAssertEqual(Array(grid[0].prefix(3)), [255, 255, 255], "the grid's outline on V1")
        XCTAssertNotEqual(grid[1], grid[0])
        let otherShown = await displayColours("V2", probe)
        XCTAssertEqual(otherShown, otherBefore, "B's place has none")
        XCTAssertEqual(rig.store.document?.undoName, undo, "no undo step")
        editor.gridChecks[0].performClick(nil)
        await editorSettled(sc, editor) { !editor.canvas.regions[0].grid }
        let after = await displayColours("V1", probe)
        XCTAssertEqual(after, before, "the output is as before")
        // A region on no route: the box works, nothing on any display.
        let id = ModelID(UUID().uuidString.lowercased())
        _ = await rig.store.send(
            command: .addRegion(
                stage: ModelID(stageA), index: 2, id: id, route: nil,
                bounds: RegionBounds(x: 0, y: 0, width: 500, height: 500)
            ))
        await editorSettled(sc, editor) { editor.gridChecks.count == 3 }
        editor.gridChecks[2].performClick(nil)
        await editorSettled(sc, editor) { editor.canvas.regions.count == 3 && editor.canvas.regions[2].grid }
        let still = await displayColours("V1", probe)
        XCTAssertEqual(still, before)
    }

    /// Grid options: show every grid ticks every box and draws them all, hide every grid clears
    /// them; with some ticked both still work; the light shade draws black lines on the canvas and
    /// the displays; the edge-blends switch starts on (its flow is `testBlendsGridAndEdgeBlends`).
    func testStageEditorGridOptionsShowHideAllAndShade() async throws {
        let (_, editor, sc) = try await openModes()
        XCTAssertTrue(editor.edgeBlendsSwitch.isEnabled)
        XCTAssertEqual(editor.edgeBlendsSwitch.state, .on)
        XCTAssertEqual(
            editor.gridTitle.stringValue, String(format: loc("stageEditor.gridOptions.title"), "Stage 1"))
        editor.gridChecks[1].performClick(nil)
        await editorSettled(sc, editor) { editor.canvas.regions[1].grid }
        editor.showAllGridsButton.performClick(nil)
        await editorSettled(sc, editor) { editor.gridChecks.allSatisfy { $0.state == .on } }
        XCTAssertEqual(editor.canvas.regions.map(\.grid), [true, true])
        let on = await displayColours("V1", [[0.0005, 0.3]]) + displayColours("V2", [[0.0005, 0.3]])
        XCTAssertEqual(on.map { Array($0.prefix(3)) }, [[255, 255, 255], [255, 255, 255]])
        editor.gridShadeControl.selectedSegment = 1
        editor.gridShadeChanged()
        await editorSettled(sc, editor) { editor.canvas.gridLight }
        let light = await displayColours("V1", [[0.0005, 0.3]])
        XCTAssertEqual(Array(light[0].prefix(3)), [0, 0, 0], "black lines")
        editor.hideAllGridsButton.performClick(nil)
        await editorSettled(sc, editor) { editor.gridChecks.allSatisfy { $0.state == .off } }
        XCTAssertEqual(editor.canvas.regions.map(\.grid), [false, false])
        editor.gridChecks[0].performClick(nil)
        await editorSettled(sc, editor) { editor.canvas.regions[0].grid }
        editor.hideAllGridsButton.performClick(nil)
        await editorSettled(sc, editor) { !editor.canvas.regions[0].grid }
    }

    /// Export grid image: Save writes a PNG of the stage's size in the chosen shade; a folder that
    /// will not take it says so in the editor, which stays open; a stage too large for one image
    /// says so and writes nothing.
    func testStageEditorExportGridImage() async throws {
        let (_, editor, _) = try await openModes()
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("grid-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let url = dir.appendingPathComponent("Stage 1 grid.png")
        editor.gridShadeControl.selectedSegment = 1
        editor.exportGrid(to: url)
        let image = try XCTUnwrap(NSBitmapImageRep(data: Data(contentsOf: url)))
        XCTAssertEqual([image.pixelsWide, image.pixelsHigh], [3840, 1080])
        XCTAssertEqual(image.colorAt(x: 100, y: 100)?.whiteComponent, 1, "light: white between")
        XCTAssertEqual(image.colorAt(x: 0, y: 500)?.whiteComponent, 0, "black outline")
        XCTAssertEqual(editor.messageLabel.stringValue, "")
        editor.exportGrid(to: dir.appendingPathComponent("missing/inside.png"))
        XCTAssertTrue(
            editor.messageLabel.stringValue.hasPrefix(
                String(format: loc("stageEditor.grid.exportFailed"), "").prefix(10)))
        XCTAssertEqual(editor.window?.isVisible, true)
        XCTAssertNil(StageGrid.png(stageWidth: 16384, stageHeight: 16384, light: false), "too large")
    }

    /// Move regions: A dragged by its middle → it moves, its fields follow, its edge snaps to B's
    /// left edge (no gap) unless Command is held, it cannot leave the stage, V1 follows with the
    /// card's other part, one undo restores it exactly and redo repeats; A's right edge dragged
    /// resizes it. Selection stays on A.
    func testStageEditorMoveRegionsMode() async throws {
        let (rig, editor, sc) = try await openModes()
        XCTAssertFalse(editor.drawing)
        let original = editor.regions[0].bounds
        // 950 pixels right with Command held: exactly there.
        dragCanvas(editor, from: (480, 540), to: (1430, 540), snapping: false)
        await editorSettled(sc, editor) { editor.regions[0].bounds.x == 950 }
        XCTAssertEqual(editor.regions[0].bounds, RegionBounds(x: 950, y: 0, width: 960, height: 1080))
        XCTAssertEqual(editor.lowerLeftXField.stringValue, "-970", "the fields follow")
        await assertUndoNames("move_region", rig.store)
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.regions[0].bounds == original }
        _ = await rig.store.redo()
        await editorSettled(sc, editor) { editor.regions[0].bounds.x == 950 }
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.regions[0].bounds == original }
        // The same drag with snapping: A's right edge (1910) joins B's left (1920), no gap.
        dragCanvas(editor, from: (480, 540), to: (1430, 540))
        await editorSettled(sc, editor) { editor.regions[0].bounds.x == 960 }
        XCTAssertEqual(editor.regions[0].bounds.x + editor.regions[0].bounds.width, 1920)
        XCTAssertEqual(editor.canvas.selected, 0, "selection stays on A")
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.regions[0].bounds == original }
        // Far past the stage's side: held inside it.
        dragCanvas(editor, from: (480, 540), to: (-3000, -3000), snapping: false)
        await editorSettled(sc, editor) {
            editor.regions[0].bounds == RegionBounds(x: 0, y: 0, width: 960, height: 1080)
        }
        _ = await rig.store.undo()
        // Its right edge dragged: the region is resized, not moved.
        dragCanvas(editor, from: (960, 540), to: (1260, 540), snapping: false)
        await editorSettled(sc, editor) { editor.regions[0].bounds.width == 1260 }
        XCTAssertEqual(editor.regions[0].bounds.x, 0)
        // The output (the card's left half's red top) followed: V1 now reaches further right.
        let v1 = await displayColours("V1", [[0.9, 0.3]])
        XCTAssertEqual(v1.first?.prefix(3).map { Int($0) }, [255, 0, 0])
    }

    /// Region keys: arrows move the selected region one pixel, Shift ten, Option resizes, Option-Shift
    /// ten; at the stage's edge nothing happens (no edit, no message); each press is one undo step.
    func testStageEditorRegionKeys() async throws {
        let (rig, editor, sc) = try await openModes()
        let c = editor.canvas
        c.keyDown(with: try arrow(124))
        await editorSettled(sc, editor) { editor.regions[0].bounds.x == 1 }
        c.keyDown(with: try arrow(124, .shift))
        await editorSettled(sc, editor) { editor.regions[0].bounds.x == 11 }
        c.keyDown(with: try arrow(124, .option))
        await editorSettled(sc, editor) { editor.regions[0].bounds.width == 961 }
        c.keyDown(with: try arrow(124, [.option, .shift]))
        await editorSettled(sc, editor) { editor.regions[0].bounds.width == 971 }
        XCTAssertEqual(editor.regions[0].bounds, RegionBounds(x: 11, y: 0, width: 971, height: 1080))
        XCTAssertEqual(editor.lowerLeftXField.stringValue, "-1909")
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.regions[0].bounds.width == 961 }
        // At the stage's edge: the press does nothing.
        c.keyDown(with: try arrow(123, .shift))
        c.keyDown(with: try arrow(123, .shift))
        await editorSettled(sc, editor) { editor.regions[0].bounds.x == 0 }
        let stopped = editor.regions[0].bounds
        c.keyDown(with: try arrow(123))
        await editorSettled(sc, editor) { true }
        XCTAssertEqual(editor.regions[0].bounds, stopped)
        XCTAssertEqual(editor.messageLabel.stringValue, "")
    }

    /// Draw regions: a rectangle dragged over empty stage → a new region (next letter) on no route,
    /// selected, dashed and labelled by its letter alone; a drag from or past the stage's side is
    /// cut to the stage; a click or a drag under a pixel adds nothing; at 16 regions another says
    /// why; one undo removes it and redo brings it back; the new region moves in Move mode.
    func testStageEditorDrawRegionsMode() async throws {
        let (rig, editor, sc) = try await openModes()
        editor.modeControl.selectedSegment = 1
        editor.modeControl.performClick(nil)
        XCTAssertTrue(editor.drawing)
        dragCanvas(editor, from: (1000, 100), to: (1500, 400))
        await editorSettled(sc, editor) { editor.regionRows.count == 3 }
        XCTAssertEqual(editor.regions[2].bounds, RegionBounds(x: 1000, y: 100, width: 500, height: 300))
        XCTAssertNil(editor.regions[2].route)
        XCTAssertEqual(editor.regionLetters.map(\.stringValue), ["A", "B", "C"])
        XCTAssertEqual(editor.canvas.selected, 2)
        XCTAssertEqual(StageCanvasView.label(editor.canvas.regions[2]), "C")
        await assertUndoNames("add_region", rig.store)
        // Out of the stage: cut to it.
        dragCanvas(editor, from: (3700, 900), to: (9000, 5000))
        await editorSettled(sc, editor) { editor.regionRows.count == 4 }
        XCTAssertEqual(editor.regions[3].bounds, RegionBounds(x: 3700, y: 900, width: 140, height: 180))
        // A click and a drag too small add nothing.
        let c = editor.canvas
        let p = c.viewPoint(x: 200, y: 200)
        c.pointerDown(at: p)
        c.pointerUp(at: p, snapping: true)
        let tiny = NSPoint(x: p.x + 0.1, y: p.y + 0.1)
        c.pointerDown(at: p)
        c.pointerUp(at: tiny, snapping: true)
        await editorSettled(sc, editor) { true }
        XCTAssertEqual(editor.regionRows.count, 4)
        let drawnID = editor.regions[3].id
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.regionRows.count == 3 }
        XCTAssertEqual(editor.selected, editor.regions[0].id, "the undo leaves the first region selected")
        _ = await rig.store.redo()
        await editorSettled(sc, editor) { editor.regionRows.count == 4 }
        XCTAssertEqual(editor.selected, drawnID, "the redo selects the restored region")
        // Up to 16, then a further drag says why.
        while editor.regions.count < 16 {
            let n = editor.regions.count
            dragCanvas(editor, from: (Double(n * 50), 700), to: (Double(n * 50 + 40), 760))
            await editorSettled(sc, editor) { editor.regionRows.count == n + 1 }
        }
        dragCanvas(editor, from: (10, 10), to: (90, 90))
        await editorSettled(sc, editor) { true }
        XCTAssertEqual(editor.regionRows.count, 16)
        XCTAssertEqual(editor.messageLabel.stringValue, String(format: loc("stageEditor.tooManyRegions"), 16))
        // The last region drawn is the selected row, scrolled into the table.
        XCTAssertEqual(editor.selected, editor.regions[15].id)
        let lastRow = editor.regionRows[15]
        XCTAssertGreaterThan(lastRow.visibleRect.height, lastRow.bounds.height - 1, "the row is in view")
        // Back to Move: the message goes and the new region moves.
        editor.modeControl.selectedSegment = 0
        editor.modeControl.performClick(nil)
        XCTAssertEqual(editor.messageLabel.stringValue, "")
        XCTAssertFalse(editor.drawing)
        c.pointerDown(at: c.viewPoint(x: 1250, y: 250))
        c.pointerDragged(to: c.viewPoint(x: 1350, y: 250), snapping: false)
        c.pointerUp(at: c.viewPoint(x: 1350, y: 250), snapping: false)
        await editorSettled(sc, editor) { editor.regions[2].bounds.x == 1100 }
    }

    /// Flow "Narrow window, save and reopen": at the editor's least size the Draw/Move switch, the
    /// Grid options button, the region grid boxes and the canvas stay inside the window and apart; a
    /// region moved and one drawn, with a grid box ticked, are saved; opened afresh the regions are
    /// as left and the grid box is off (a grid is never saved).
    func testStageEditorNarrowWindowSaveAndReopen() async throws {
        let (rig, editor, sc) = try await openModes()
        let window = try XCTUnwrap(editor.window)
        window.setContentSize(StageEditorWindowController.minSize)
        window.contentView?.layoutSubtreeIfNeeded()
        editor.layoutCanvas()
        let content = try XCTUnwrap(window.contentView).bounds
        let reach: [NSView] = [editor.modeControl, editor.gridOptionsButton, editor.canvasScroll] + editor.gridChecks
        for v in reach {
            let f = frame(v, in: window)
            XCTAssertTrue(content.contains(f), "\(v.accessibilityIdentifier()) \(f) inside \(content)")
            if let c = v as? NSControl {
                XCTAssertGreaterThanOrEqual(
                    f.width + 0.5, c.fittingSize.width, "\(v.accessibilityIdentifier()) not cut")
            }
        }
        let modeFrame = frame(editor.modeControl, in: window)
        XCTAssertFalse(modeFrame.intersects(frame(editor.gridOptionsButton, in: window)), "switch and button apart")
        XCTAssertFalse(modeFrame.intersects(frame(editor.canvasScroll, in: window)), "the switch is off the canvas")
        editor.gridOptionsButton.performClick(nil)
        XCTAssertTrue(editor.gridPopover.isShown, "Grid options opens at the least size")
        editor.gridPopover.close()
        // Move A, draw C, tick A's grid.
        dragCanvas(editor, from: (480, 540), to: (1430, 540), snapping: false)
        await editorSettled(sc, editor) { editor.regions[0].bounds.x == 950 }
        editor.modeControl.selectedSegment = 1
        editor.modeControl.performClick(nil)
        dragCanvas(editor, from: (1000, 100), to: (1500, 400))
        await editorSettled(sc, editor) { editor.regionRows.count == 3 }
        editor.gridChecks[0].performClick(nil)
        await editorSettled(sc, editor) { editor.canvas.regions[0].grid }
        let left = editor.regions
        XCTAssertEqual(left[2].bounds, RegionBounds(x: 1000, y: 100, width: 500, height: 300))
        // Save, open a copy, look at it in an editor of its own.
        let saved = FileManager.default.temporaryDirectory.appendingPathComponent("narrow-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: saved, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: saved) }
        let first = saved.appendingPathComponent("A.openlab")
        guard case .success = await rig.store.saveAs(path: first.path) else { return XCTFail("save") }
        let copy = saved.appendingPathComponent("B.openlab")
        try FileManager.default.copyItem(at: first, to: copy)
        let reopened = Rig(engine: engine, workspace: try await engine.open(path: copy.path))
        let connected = await reopened.connect()
        XCTAssertTrue(connected)
        let sc2 = WorkspaceSettingsWindowController(store: reopened.store)
        addTeardownBlock { @MainActor in
            sc2.close()
            reopened.client.stop()
        }
        await sc2.present().value
        let again = sc2.openStageEditor(ModelID(stageA))
        again.presentsDialogs = false
        await editorSettled(sc2, again) { again.regionRows.count == 3 }
        XCTAssertEqual(again.regions.map(\.bounds), left.map(\.bounds), "moved and drawn regions as left")
        XCTAssertEqual(again.regions.map(\.route), left.map(\.route))
        XCTAssertEqual(again.gridChecks.map(\.state), [.off, .off, .off], "a grid is not saved")
    }

    /// A stage with no region opens in Draw mode.
    func testStageEditorEmptyStageOpensInDrawMode() async throws {
        let (_, sc) = try await open(stages: [(stageA, "Cyc", 1920, 1080)])
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { editor.window?.isVisible == true }
        let rows = editor.regionRows.count
        XCTAssertEqual(editor.drawing, rows == 0)
    }

    /// The region table and the region box beside it fill the window's width, with regions and with none.
    func testTheRegionTableKeepsItsWidthWithNoRegions() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920, regions: [(regionA, route1, 0, 960)])
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { editor.regionRows.count == 1 }
        let window = try XCTUnwrap(editor.window)
        let content = try XCTUnwrap(window.contentView)
        func table() throws -> NSRect {
            window.layoutIfNeeded()
            let scroll = try XCTUnwrap(editor.regionList.enclosingScrollView)
            return scroll.convert(scroll.bounds, to: content)
        }
        for width in [window.contentMinSize.width, 1300] {
            window.setContentSize(NSSize(width: width, height: 900))
            let with = try table()
            let filled = content.bounds.width - 32 - 12 - StageEditorWindowController.regionBoxWidth
            XCTAssertEqual(with.width, filled, accuracy: 1, "one region, \(width) pt wide")
            _ = await rig.store.send(command: .removeRegion(stage: ModelID(stageA), ModelID(regionA)))
            await editorSettled(sc, editor) { editor.regionRows.isEmpty }
            XCTAssertEqual(try table(), with, "no region, \(width) pt wide")
            _ = await rig.store.undo()
            await editorSettled(sc, editor) { editor.regionRows.count == 1 }
        }
    }

    /// Resize with an anchor: regions kept at their size show the 3 x 3 picker (not for Scale),
    /// the centre chosen; top left keeps the stage's left and top edges and the regions' places
    /// there, the new space added right and below; bottom right keeps the other corner; a shrink
    /// cuts at the new edges; Cancel changes nothing; one undo restores size and regions.
    func testStageEditorResizeAnchor() async throws {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080)], width: 1920,
            regions: [(regionA, route1, 0, 960), (regionB, nil, 960, 960)])
        let editor = sc.openStageEditor(ModelID(stageA))
        await editorSettled(sc, editor) { editor.regionRows.count == 2 }
        let before = editor.regions
        editor.resizeClicked()
        let dialog = try XCTUnwrap(editor.resizeDialog)
        XCTAssertTrue(dialog.anchorRow.isHidden, "not shown for Scale")
        dialog.modePopup.selectItem(at: 1)
        dialog.modePopup.sendAction(dialog.modePopup.action, to: dialog.modePopup.target)
        XCTAssertFalse(dialog.anchorRow.isHidden)
        XCTAssertEqual(
            dialog.anchorButtons.map { $0.state == .on },
            [false, false, false, false, true, false, false, false, false])
        dialog.anchorChosen(dialog.anchorButtons[0])
        XCTAssertEqual(dialog.anchorButtons.filter { $0.state == .on }.count, 1)
        dialog.widthField.stringValue = "2560"
        dialog.heightField.stringValue = "1440"
        dialog.keepShapeCheck.state = .off
        dialog.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: dialog.widthField))
        dialog.okClicked()
        await editorSettled(sc, editor) { editor.sizeLabel.stringValue == "2560 × 1440" }
        XCTAssertEqual(editor.regions.map(\.bounds), before.map(\.bounds), "kept in the top left")
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.sizeLabel.stringValue == "1920 × 1080" }
        XCTAssertEqual(editor.regions, before)
        // Bottom right grows the other way: regions move down and right by the growth.
        editor.resizeClicked()
        let second = try XCTUnwrap(editor.resizeDialog)
        second.modePopup.selectItem(at: 1)
        second.modePopup.sendAction(second.modePopup.action, to: second.modePopup.target)
        second.anchorChosen(second.anchorButtons[8])
        second.keepShapeCheck.state = .off
        second.widthField.stringValue = "2560"
        second.heightField.stringValue = "1440"
        second.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: second.widthField))
        second.okClicked()
        await editorSettled(sc, editor) { editor.sizeLabel.stringValue == "2560 × 1440" }
        XCTAssertEqual(editor.regions[0].bounds, RegionBounds(x: 640, y: 360, width: 960, height: 1080))
        // Cancel changes nothing.
        editor.resizeClicked()
        editor.resizeDialog?.cancel()
        await editorSettled(sc, editor) { editor.resizeDialog == nil }
        XCTAssertEqual(editor.sizeLabel.stringValue, "2560 × 1440")
    }

    /// The anchor rule on its own: the centre is the even rule; a corner keeps its edges; a shrink
    /// cuts at the new edges and moves a wholly outside region in at its size.
    func testCropOrPadAnchorRules() {
        let a = RegionRow(id: "a", route: nil, bounds: RegionBounds(x: 100, y: 200, width: 300, height: 400))
        let grow = (2560, 1440)
        XCTAssertEqual(
            ResizeStageDialog.cropOrPad([a], from: (1920, 1080), to: grow).map(\.bounds),
            ResizeStageDialog.cropOrPad([a], from: (1920, 1080), to: grow, anchor: .centre).map(\.bounds))
        XCTAssertEqual(
            ResizeStageDialog.cropOrPad([a], from: (1920, 1080), to: grow, anchor: .init(column: 0, row: 0)).map(
                \.bounds),
            [a.bounds])
        XCTAssertEqual(
            ResizeStageDialog.cropOrPad([a], from: (1920, 1080), to: grow, anchor: .init(column: 2, row: 2)).map(
                \.bounds),
            [RegionBounds(x: 740, y: 560, width: 300, height: 400)])
        let far = RegionRow(id: "f", route: nil, bounds: RegionBounds(x: 1700, y: 900, width: 200, height: 100))
        XCTAssertEqual(
            ResizeStageDialog.cropOrPad([far], from: (1920, 1080), to: (1000, 600), anchor: .init(column: 0, row: 0))
                .map(\.bounds), [RegionBounds(x: 800, y: 500, width: 200, height: 100)])
    }

    /// The gesture rules: snapping to the stage's sides, centre and a neighbour, held inside the
    /// stage, a draw cut to the stage and refused under a pixel, the arrows' steps held inside.
    func testRegionGestureRules() {
        let b = RegionBounds(x: 100, y: 100, width: 200, height: 200)
        let other = RegionBounds(x: 500, y: 0, width: 300, height: 1080)
        let moved = RegionGesture.move(
            b, dx: 195, dy: -97, stageWidth: 1920, stageHeight: 1080, others: [other], within: 10, snapping: true)
        XCTAssertEqual(moved, RegionBounds(x: 300, y: 0, width: 200, height: 200), "right edge on 500, top on 0")
        let free = RegionGesture.move(
            b, dx: 195, dy: -97, stageWidth: 1920, stageHeight: 1080, others: [other], within: 10, snapping: false)
        XCTAssertEqual(free, RegionBounds(x: 295, y: 3, width: 200, height: 200))
        XCTAssertEqual(
            RegionGesture.move(
                b, dx: 9999, dy: 9999, stageWidth: 1920, stageHeight: 1080, others: [], within: 0, snapping: false),
            RegionBounds(x: 1720, y: 880, width: 200, height: 200))
        XCTAssertEqual(
            RegionGesture.resize(
                b, edges: .right, dx: 195, dy: 0, stageWidth: 1920, stageHeight: 1080, others: [other], within: 10,
                snapping: true), RegionBounds(x: 100, y: 100, width: 400, height: 200))
        XCTAssertEqual(
            RegionGesture.resize(
                b, edges: .left, dx: 900, dy: 0, stageWidth: 1920, stageHeight: 1080, others: [], within: 0,
                snapping: false
            ).width, 1, "an edge cannot pass the other")
        XCTAssertNil(RegionGesture.drawn(from: (5, 5), to: (5.4, 90), stageWidth: 100, stageHeight: 100))
        XCTAssertEqual(
            RegionGesture.drawn(from: (-50, 20), to: (500, 70), stageWidth: 100, stageHeight: 100),
            RegionBounds(x: 0, y: 20, width: 100, height: 50))
        XCTAssertEqual(
            RegionGesture.nudge(b, dx: -200, dy: 0, resize: false, stageWidth: 1920, stageHeight: 1080).x, 0)
        XCTAssertEqual(
            RegionGesture.nudge(b, dx: 5000, dy: 0, resize: true, stageWidth: 1920, stageHeight: 1080).width, 1820)
    }

    /// Esc takes every grid off with the guides: a grid covers a display and must never lock the
    /// operator out.
    func testEscTurnsRegionGridsOff() async throws {
        let (rig, editor, sc) = try await openModes()
        editor.showAllGridsButton.performClick(nil)
        await editorSettled(sc, editor) { editor.gridChecks.allSatisfy { $0.state == .on } }
        await AppController.hideGuides(on: rig.store)?.value
        await editorSettled(sc, editor) { editor.gridChecks.allSatisfy { $0.state == .off } }
        XCTAssertEqual(rig.store.videoOutputs.stage(ModelID(stageA))?.grids, [])
        let v1 = await displayColours("V1", [[0.0005, 0.3]])
        XCTAssertNotEqual(Array(v1[0].prefix(3)), [255, 255, 255])
    }

    // MARK: D. The Warping tab (#889 part 2, VID-08)

    /// Stage 1 at 3840 x 1080 with A (its left half) on Output 1 shown on V1 and B (its right half)
    /// on `bRoute` (default Output 2 on V2), the stage showing its test card; the editor open on its
    /// Warping tab with its canvas laid out.
    private func openWarping(bRoute: String? = nil) async throws
        -> (Rig, StageEditorWindowController, WorkspaceSettingsWindowController)
    {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080), (route2, "Output 2", 1280, 720)], width: 3840,
            regions: [(regionA, route1, 0, 1920), (regionB, bRoute ?? route2, 1920, 1920)],
            displays: [(route1, "V1"), (route2, "V2")])
        _ = await rig.client.send({ .request(id: $0, .stageTestCard(stage: ModelID(self.stageA), frame: 5)) })
        let editor = sc.openStageEditor(ModelID(stageA))
        editor.presentsDialogs = false
        await editorSettled(sc, editor) { editor.regionRows.count == 2 }
        editor.tabControl.selectedSegment = 1
        editor.tabChosen()
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        editor.layoutCanvas()
        await editorSettled(sc, editor) { editor.warping.canvas.regions.count == (bRoute == self.route1 ? 2 : 1) }
        return (rig, editor, sc)
    }

    /// Region `i`'s warp as the engine holds it.
    private func warp(_ editor: StageEditorWindowController, _ i: Int) -> RegionWarp {
        RegionWarp(json: editor.regions[i].warp) ?? .identity()
    }

    /// One drag on the Warping canvas from route pixel `from` to `to`.
    private func dragWarp(
        _ editor: StageEditorWindowController, from: (Double, Double), to: (Double, Double), snapping: Bool = false,
        fine: Bool = false, option: Bool = false
    ) {
        let c = editor.warping.canvas
        c.pointerDown(at: c.viewPoint(x: from.0, y: from.1), option: option)
        for i in 1...3 {
            let f = Double(i) / 3
            c.pointerDragged(
                to: c.viewPoint(x: from.0 + (to.0 - from.0) * f, y: from.1 + (to.1 - from.1) * f), snapping: snapping,
                fine: fine)
        }
        c.pointerUp(at: c.viewPoint(x: to.0, y: to.1), snapping: snapping, fine: fine)
    }

    /// A one-cell warp with its corners at these route fractions.
    private func quad(_ tl: CGPoint, _ tr: CGPoint, _ bl: CGPoint, _ br: CGPoint) -> RegionWarp {
        var w = RegionWarp.identity()
        for (i, p) in [(0, tl), (3, tr), (12, bl), (15, br)] { w = WarpGesture.move(w, .perspective, point: i, to: p) }
        return w
    }

    private func setWarp(_ rig: Rig, _ region: String, _ w: RegionWarp) async {
        guard
            case .success = await rig.store.send(
                command: .setRegionWarp(stage: ModelID(stageA), ModelID(region), w.json))
        else { return XCTFail("warp refused") }
    }

    /// The colour the Warping canvas draws at route pixel `(x, y)`.
    private func canvasColour(_ editor: StageEditorWindowController, _ x: Double, _ y: Double) throws -> NSColor {
        let c = editor.warping.canvas
        let rep = try XCTUnwrap(c.bitmapImageRepForCachingDisplay(in: c.bounds))
        c.cacheDisplay(in: c.bounds, to: rep)
        let p = c.viewPoint(x: x, y: y)
        let scale = CGFloat(rep.pixelsWide) / c.bounds.width
        return try XCTUnwrap(rep.colorAt(x: Int(p.x * scale), y: Int(p.y * scale))?.usingColorSpace(.sRGB))
    }

    /// Probes over V1: the four corners just inside, the middle and a 3 x 3 grid between.
    private var warpProbes: [[Double]] {
        [[0.02, 0.02], [0.98, 0.02], [0.02, 0.98], [0.98, 0.98], [0.5, 0.5]]
            + [0.3, 0.5, 0.7].flatMap { y in [0.3, 0.5, 0.7].map { [$0, y] } }
    }

    /// Open the tab: Warping keeps the region table; the box shows the middle, no point (dashes)
    /// and a 1 x 1 mesh; both resets; the type pop-up (Perspective, Linear, Bézier), the links menu,
    /// the guide lines (1x1 to 4x4, 4x4 chosen) and the scale; the canvas draws the route grey,
    /// A in its colour outlined yellow with four corner points. Layout and back keeps the region;
    /// a region on no route says so and takes no edit.
    func testWarpingOpenTheTab() async throws {
        let (rig, editor, sc) = try await openWarping()
        let tab = editor.warping
        XCTAssertEqual(editor.regionRows.count, 2, "the table stays")
        XCTAssertTrue(editor.canvasScroll.isHidden)
        XCTAssertFalse(tab.scroll.isHidden)
        XCTAssertEqual(tab.heading.stringValue, String(format: loc("stageEditor.regionHeading"), "A"))
        XCTAssertEqual([tab.centreXField.stringValue, tab.centreYField.stringValue], ["0", "0"])
        XCTAssertEqual([tab.pointXField.stringValue, tab.pointYField.stringValue], ["—", "—"])
        XCTAssertEqual([tab.columnsLabel.stringValue, tab.rowsLabel.stringValue], ["1", "1"])
        XCTAssertEqual(
            [tab.stageSizeButton.title, tab.routeSizeButton.title],
            [loc("stageEditor.warp.stageSize"), loc("stageEditor.warp.routeSize")])
        XCTAssertEqual(
            tab.kindPopup.itemTitles,
            [
                loc("stageEditor.warp.kind.perspective"), loc("stageEditor.warp.kind.linear"),
                loc("stageEditor.warp.kind.bezier"),
            ])
        XCTAssertEqual(tab.kindPopup.indexOfSelectedItem, 0)
        XCTAssertEqual(
            Array(tab.linkMenu.itemTitles.dropFirst()), [loc("stageEditor.warp.link"), loc("stageEditor.warp.unlink")])
        XCTAssertEqual(tab.guidesPopup.itemTitles.count, 16)
        XCTAssertEqual(tab.guidesPopup.itemTitles.first, "1×1")
        XCTAssertEqual(tab.guidesPopup.titleOfSelectedItem, "4×4")
        XCTAssertEqual(editor.scalePopup.titleOfSelectedItem, loc("stageEditor.scale.fit"))
        XCTAssertEqual(tab.routeLabel.stringValue.hasPrefix("Output 1"), true)
        XCTAssertEqual(tab.canvas.routeSize, NSSize(width: 1920, height: 1080))
        XCTAssertEqual(tab.canvas.shownPoints.count, 4, "four corner points")
        // Drawn: A in its colour over the route; the top-left point, picked by W, filled yellow.
        tab.canvas.keyDown(
            with: try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil,
                    characters: "w", charactersIgnoringModifiers: "w", isARepeat: false, keyCode: 13)))
        XCTAssertEqual(tab.selectedPoint, 0)
        let middle = try canvasColour(editor, 700, 700)
        XCTAssertGreaterThan(middle.blueComponent, middle.redComponent + 0.2, "A's blue")
        let corner = try canvasColour(editor, 2, 2)
        XCTAssertGreaterThan(corner.redComponent, 0.8)
        XCTAssertGreaterThan(corner.greenComponent, 0.6)
        XCTAssertLessThan(corner.blueComponent, 0.3, "yellow")
        // Pinned in, the route's raster shows grey where A no longer is.
        await setWarp(
            rig, regionA, quad(.init(x: 0, y: 0), .init(x: 0.5, y: 0.3), .init(x: 0, y: 1), .init(x: 1, y: 1)))
        await editorSettled(sc, editor) { !self.warp(editor, 0).isIdentity }
        let raster = try canvasColour(editor, 1800, 60)
        XCTAssertEqual(raster.redComponent, raster.blueComponent, accuracy: 0.02, "grey")
        // B chosen, Layout and back: B stays chosen, on Output 2.
        editor.selectRegion(index: 1)
        editor.tabControl.selectedSegment = 0
        editor.tabChosen()
        XCTAssertFalse(editor.canvasScroll.isHidden)
        XCTAssertEqual(editor.canvas.selected, 1)
        editor.tabControl.selectedSegment = 1
        editor.tabChosen()
        await editorSettled(sc, editor) { tab.canvas.routeSize == NSSize(width: 1280, height: 720) }
        XCTAssertEqual(tab.heading.stringValue, String(format: loc("stageEditor.regionHeading"), "B"))
        // A region on no route: the canvas says so, nothing is editable.
        let id = ModelID(UUID().uuidString.lowercased())
        _ = await rig.store.send(
            command: .addRegion(
                stage: ModelID(stageA), index: 2, id: id, route: nil,
                bounds: RegionBounds(x: 0, y: 0, width: 500, height: 500)))
        await editorSettled(sc, editor) { editor.regionRows.count == 3 }
        editor.selectRegion(index: 2)
        await editorSettled(sc, editor) { tab.canvas.message != nil }
        XCTAssertEqual(tab.canvas.message, String(format: loc("stageEditor.warp.noRoute"), "C"))
        for c in [
            tab.centreXField, tab.columnsStepper, tab.rowsStepper, tab.stageSizeButton, tab.kindPopup, tab.linkMenu,
            tab.guidesPopup,
        ] as [NSControl] {
            XCTAssertFalse(c.isEnabled, "\(c.accessibilityIdentifier())")
        }
        XCTAssertEqual(tab.columnsLabel.textColor, .disabledControlTextColor, "the mesh counts greyed too")
        let undo = rig.store.document?.undoName
        dragWarp(editor, from: (10, 10), to: (500, 500))
        await editorSettled(sc, editor) { true }
        XCTAssertEqual(rig.store.document?.undoName, undo, "no edit")
        XCTAssertNil(editor.regions[2].warp)
    }

    /// Corner pin: A's top-right point dragged in → V1 shows the picture pinched there (black
    /// beyond it) and the other corners as before; the point's fields show it and typing moves it;
    /// it snaps to a guideline unless Command is held; Shift moves a tenth; one undo restores the
    /// output exactly and redo repeats it.
    func testWarpingCornerPin() async throws {
        let (rig, editor, sc) = try await openWarping()
        let tab = editor.warping
        let before = await displayColours("V1", warpProbes)
        dragWarp(editor, from: (1920, 0), to: (1500, 300))
        await editorSettled(sc, editor) { self.warp(editor, 0).points[3] == CGPoint(x: 0.78125, y: 0.277778) }
        await assertUndoNames("warp_region", rig.store)
        XCTAssertEqual([tab.pointXField.stringValue, tab.pointYField.stringValue], ["540", "240"])
        let pinned = await displayColours("V1", warpProbes)
        XCTAssertEqual(Array(pinned[1].prefix(3)), [0, 0, 0], "beyond the pinned corner: black")
        XCTAssertEqual([pinned[0], pinned[2], pinned[3]], [before[0], before[2], before[3]], "the other corners stay")
        XCTAssertNotEqual(pinned, before)
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { self.warp(editor, 0).isIdentity }
        await assertEventually("the unwarped picture back") {
            await self.displayColours("V1", self.warpProbes) == before
        }
        _ = await rig.store.redo()
        await editorSettled(sc, editor) { !self.warp(editor, 0).isIdentity }
        await assertEventually("redone") { await self.displayColours("V1", self.warpProbes) == pinned }
        // Typed: x 800 from the centre is 1760 from the left.
        tab.pointXField.stringValue = "800"
        tab.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: tab.pointXField))
        await editorSettled(sc, editor) { abs(self.warp(editor, 0).points[3].x - 1760.0 / 1920) < 1e-6 }
        // Snapping: near the 3/4 guideline across (1440) and the 1/4 one down (270) it lands on both; with
        // Command held it does not. The snap reach is in screen points, so the drop is a few pixels from
        // the guidelines: a drop 30 pixels off one snapped or not by the canvas's size on the screen.
        func at(_ x: Double, _ y: Double) -> Bool {
            let p = self.warp(editor, 0).points[3]
            return abs(p.x - x / 1920) < 1e-6 && abs(p.y - y / 1080) < 1e-6
        }
        dragWarp(editor, from: (1760, 300), to: (1446, 274), snapping: true)
        await editorSettled(sc, editor) { at(1440, 270) }
        dragWarp(editor, from: (1440, 270), to: (1446, 274), snapping: false)
        await editorSettled(sc, editor) { at(1446, 274) }
        // Shift: a 100-pixel drag moves the point 10.
        dragWarp(editor, from: (1446, 274), to: (1346, 274), fine: true)
        await editorSettled(sc, editor) { at(1436, 274) }
    }

    /// Move and edge drags on a region pinned inside its route: inside moves it whole and the
    /// middle follows; Option on a point moves it whole by that point; an edge moves both its
    /// points, just inside an edge only across it; W A S D pick points; arrows step one pixel,
    /// Shift ten; a typed middle moves the region; a drag past the raster is held at its edge.
    func testWarpingMoveAndEdgeDrags() async throws {
        let (rig, editor, sc) = try await openWarping()
        let tab = editor.warping
        let inset = quad(
            .init(x: 0.25, y: 0.25), .init(x: 0.75, y: 0.25), .init(x: 0.25, y: 0.75), .init(x: 0.75, y: 0.75))
        await setWarp(rig, regionA, inset)
        await editorSettled(sc, editor) { self.warp(editor, 0) == inset }
        func corners() -> [CGPoint] { [0, 3, 12, 15].map { self.warp(editor, 0).points[$0] } }
        // Inside: the whole region moves 192 x 108 pixels (a tenth each way).
        dragWarp(editor, from: (960, 540), to: (1152, 648))
        await editorSettled(sc, editor) { abs(corners()[0].x - 0.35) < 1e-6 }
        XCTAssertEqual(corners()[1].y, 0.35, accuracy: 1e-6)
        XCTAssertEqual([tab.centreXField.stringValue, tab.centreYField.stringValue], ["192", "-108"])
        // Option on the top-left point: the whole region moves by it.
        dragWarp(editor, from: (672, 378), to: (480, 270), option: true)
        await editorSettled(sc, editor) { abs(corners()[0].x - 0.25) < 1e-6 }
        XCTAssertEqual(corners()[3].x, 0.75, accuracy: 1e-6, "the shape kept")
        // The top edge dragged on it: both its points move, both ways.
        dragWarp(editor, from: (960, 270), to: (1056, 162))
        await editorSettled(sc, editor) { abs(corners()[0].y - 0.15) < 1e-6 }
        XCTAssertEqual(corners()[0].x, 0.3, accuracy: 1e-6)
        XCTAssertEqual(corners()[1].x, 0.8, accuracy: 1e-6)
        XCTAssertEqual(corners()[2].y, 0.75, accuracy: 1e-6, "the bottom stays")
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { abs(corners()[0].y - 0.25) < 1e-6 }
        // Just inside the left edge: only across it.
        dragWarp(editor, from: (480 + 40, 540), to: (480 - 56, 540 + 200))
        await editorSettled(sc, editor) { abs(corners()[0].x - 0.2) < 1e-6 }
        XCTAssertEqual(corners()[0].y, 0.25, accuracy: 1e-6)
        XCTAssertEqual(corners()[2].x, 0.2, accuracy: 1e-6)
        // Keys: W picks the top left first, D the top right, S the bottom right; arrows step it.
        let c = tab.canvas
        func key(_ chars: String, _ code: UInt16, _ flags: NSEvent.ModifierFlags = []) throws {
            c.keyDown(
                with: try XCTUnwrap(
                    NSEvent.keyEvent(
                        with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0,
                        context: nil, characters: chars, charactersIgnoringModifiers: chars, isARepeat: false,
                        keyCode: code)))
        }
        try key("w", 13)
        XCTAssertEqual(tab.selectedPoint, 0)
        try key("d", 2)
        try key("s", 1)
        XCTAssertEqual(tab.selectedPoint, 15)
        try key("a", 0)
        XCTAssertEqual(tab.selectedPoint, 12)
        try key("w", 13)
        XCTAssertEqual(tab.selectedPoint, 0)
        let x0 = corners()[0].x
        try key("", 124)
        await editorSettled(sc, editor) { abs(corners()[0].x - (x0 + 1.0 / 1920)) < 2e-6 }
        try key("", 124, .shift)
        await editorSettled(sc, editor) { abs(corners()[0].x - (x0 + 11.0 / 1920)) < 2e-6 }
        // A typed middle moves the region.
        tab.centreXField.stringValue = "0"
        tab.controlTextDidEndEditing(
            Notification(name: NSControl.textDidEndEditingNotification, object: tab.centreXField))
        await editorSettled(sc, editor) { tab.centreXField.stringValue == "0" }
        // Far past the raster: held inside it, nothing refused.
        dragWarp(editor, from: (960, 540), to: (-5000, -5000))
        await editorSettled(sc, editor, "held at the raster's corner") {
            let w = self.warp(editor, 0)
            return w.points.map(\.x).min() == 0 && w.points.map(\.y).min() == 0
        }
        XCTAssertTrue(warp(editor, 0).points.allSatisfy { (0...1).contains($0.x) && (0...1).contains($0.y) })
        XCTAssertEqual(editor.messageLabel.stringValue, "")
    }

    /// Mesh splits: the across arrow steps 1, 2, 4, 8, 16, 32 and stops; each step leaves V1 as it
    /// was; an inner point moved bends only its part; a step down keeps the shape's corners.
    func testWarpingMeshSplits() async throws {
        let (rig, editor, sc) = try await openWarping()
        let tab = editor.warping
        let before = await displayColours("V1", warpProbes)
        let lineBefore = await displayColours("V1", [[0.5, 0.58]])
        for n in [2, 4, 8, 16, 32] {
            tab.columnsStepper.integerValue += 1
            _ = tab.columnsStepper.sendAction(tab.columnsStepper.action, to: tab.columnsStepper.target)
            await editorSettled(sc, editor) { self.warp(editor, 0).columns == n }
            XCTAssertEqual(tab.columnsLabel.stringValue, String(n))
            await assertEventually("the picture is as it was at \(n)") {
                await self.displayColours("V1", self.warpProbes) == before
            }
        }
        XCTAssertEqual(tab.columnsStepper.integerValue, Int(tab.columnsStepper.maxValue), "stops at 32")
        await assertUndoNames("warp_region", rig.store)
        // Back to 2 x 2, an inner point moved: the far corner's part is as it was.
        tab.columnsStepper.integerValue = 1
        tab.rowsStepper.integerValue = 1
        _ = tab.rowsStepper.sendAction(tab.rowsStepper.action, to: tab.rowsStepper.target)
        await editorSettled(sc, editor) { self.warp(editor, 0).columns == 2 && self.warp(editor, 0).rows == 2 }
        XCTAssertEqual(tab.canvas.shownPoints.count, 9)
        dragWarp(editor, from: (960, 540), to: (1200, 700))
        await editorSettled(sc, editor) { self.warp(editor, 0).points[self.warp(editor, 0).index(3, 3)].x > 0.6 }
        // Just under the card's red-blue line in the middle: blue before, red once the middle is pulled down.
        let bent = await displayColours("V1", warpProbes + [[0.5, 0.58]])
        XCTAssertEqual([bent[0], bent[1], bent[2], bent[3]], [before[0], before[1], before[2], before[3]], "corners")
        XCTAssertEqual(bent.last.map { Array($0.prefix(3)) }, [255, 0, 0], "the middle moved")
        XCTAssertEqual(lineBefore.first.map { Array($0.prefix(3)) }, [0, 0, 255], "blue before")
        // A step down keeps the corners where they were.
        tab.columnsStepper.integerValue = 0
        tab.rowsStepper.integerValue = 0
        _ = tab.rowsStepper.sendAction(tab.rowsStepper.action, to: tab.rowsStepper.target)
        await editorSettled(sc, editor) { self.warp(editor, 0).columns == 1 && self.warp(editor, 0).rows == 1 }
        XCTAssertEqual(tab.columnsStepper.integerValue, 0, "stops at 1")
        XCTAssertTrue(warp(editor, 0).isIdentity)
    }

    /// Warp type: A and B on Output 1, each half its raster, A pinned → Linear redraws V1 and
    /// both regions take it; Bézier shows 16 points a cell; Perspective brings the first picture
    /// back exactly; undo and redo of the type are one step each. Linked points move together.
    func testWarpingWarpType() async throws {
        let (rig, editor, sc) = try await openWarping(bRoute: route1)
        let tab = editor.warping
        let a = quad(.init(x: 0.1, y: 0.15), .init(x: 0.5, y: 0), .init(x: 0, y: 1), .init(x: 0.5, y: 1))
        let b = quad(.init(x: 0.5, y: 0), .init(x: 1, y: 0), .init(x: 0.5, y: 1), .init(x: 0.9, y: 0.8))
        await setWarp(rig, regionA, a)
        await setWarp(rig, regionB, b)
        await editorSettled(sc, editor) { self.warp(editor, 1) == b }
        let perspective = await displayColours("V1", warpProbes)
        choose(loc("stageEditor.warp.kind.linear"), in: tab.kindPopup)
        await editorSettled(sc, editor) { tab.kind == .linear }
        await assertUndoNames("route_warp", rig.store)
        XCTAssertEqual(tab.canvas.kind, .linear, "both regions on the route")
        await assertEventually("redrawn linear") { await self.displayColours("V1", self.warpProbes) != perspective }
        choose(loc("stageEditor.warp.kind.bezier"), in: tab.kindPopup)
        await editorSettled(sc, editor) { tab.kind == .bezier }
        XCTAssertEqual(tab.canvas.shownPoints.count, 16)
        choose(loc("stageEditor.warp.kind.perspective"), in: tab.kindPopup)
        await editorSettled(sc, editor) { tab.kind == .perspective }
        await assertEventually("the first picture back") {
            await self.displayColours("V1", self.warpProbes) == perspective
        }
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { tab.kind == .bezier }
        _ = await rig.store.redo()
        await editorSettled(sc, editor) { tab.kind == .perspective }
        // Linked: A's right edge meets B's left; linked, A's top right drags B's top left with it.
        tab.linkChosen()
        await editorSettled(sc, editor) { !self.warp(editor, 0).linked.isEmpty }
        XCTAssertEqual(warp(editor, 0).linked, [3, 15])
        XCTAssertEqual(warp(editor, 1).linked, [0, 12])
        dragWarp(editor, from: (960, 0), to: (1056, 108))
        await editorSettled(sc, editor) { abs(self.warp(editor, 1).points[0].x - 0.55) < 1e-6 }
        XCTAssertEqual(warp(editor, 0).points[3], warp(editor, 1).points[0])
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { self.warp(editor, 1).points[0] == CGPoint(x: 0.5, y: 0) }
        XCTAssertEqual(warp(editor, 0).points[3], CGPoint(x: 0.5, y: 0), "one step for both")
        tab.unlinkChosen()
        await editorSettled(sc, editor) { self.warp(editor, 0).linked.isEmpty && self.warp(editor, 1).linked.isEmpty }
    }

    /// Resets: A warped on a 4 x 4 mesh → either reset gives one cell filling the route and V1 as
    /// unwarped; one undo brings the warp and mesh back; a Layout resize keeps the warp.
    func testWarpingResets() async throws {
        let (rig, editor, sc) = try await openWarping()
        let tab = editor.warping
        let before = await displayColours("V1", warpProbes)
        guard
            case .success = await rig.store.send(
                command: .setRegionMeshSplits(stage: ModelID(stageA), ModelID(regionA), columns: 4, rows: 4))
        else { return XCTFail("mesh") }
        await editorSettled(sc, editor) { self.warp(editor, 0).columns == 4 }
        dragWarp(editor, from: (1920, 0), to: (1600, 200))
        await editorSettled(sc, editor) { self.warp(editor, 0).points[12].x < 0.9 }
        let warped = warp(editor, 0)
        for button in [tab.stageSizeButton, tab.routeSizeButton] {
            button.performClick(nil)
            await editorSettled(sc, editor) { editor.regions[0].warp == nil }
            XCTAssertEqual(tab.columnsLabel.stringValue, "1")
            await assertEventually("unwarped") { await self.displayColours("V1", self.warpProbes) == before }
            _ = await rig.store.undo()
            await editorSettled(sc, editor) { self.warp(editor, 0) == warped }
            XCTAssertEqual(tab.columnsLabel.stringValue, "4")
        }
        // A Layout resize of A keeps its warp.
        guard
            case .success = await rig.store.send(
                command: .setRegionBounds(
                    stage: ModelID(stageA), ModelID(regionA), RegionBounds(x: 0, y: 0, width: 1000, height: 1080)))
        else { return XCTFail("bounds") }
        await editorSettled(sc, editor) { editor.regions[0].bounds.width == 1000 }
        XCTAssertEqual(warp(editor, 0), warped)
    }

    /// Warp while playing, save and reopen: with the stage's picture up a drag warps it live; the
    /// stage monitor shows the stage unwarped; Show Mode edits as the editor does; saved and
    /// reopened, the warp, mesh and type are as they were on V1; a damaged warp in the file opens
    /// unwarped; a narrow window keeps the canvas and both pop-ups.
    func testWarpingWarpWhilePlayingSaveAndReopen() async throws {
        let (rig, editor, sc) = try await openWarping()
        let tab = editor.warping
        _ = await rig.store.setStageMonitor(ModelID(stageA), open: true)
        let monitorBefore = await monitorShows(rig, stageA, 800, 225, [[0.2, 0.3], [0.45, 0.2], [0.2, 0.8]])
        _ = await rig.store.setShowMode(true).value
        await editorSettled(sc, editor) { rig.store.showMode }
        dragWarp(editor, from: (1920, 0), to: (1500, 300))
        await editorSettled(sc, editor) { !self.warp(editor, 0).isIdentity }
        choose(loc("stageEditor.warp.kind.linear"), in: tab.kindPopup)
        await editorSettled(sc, editor) { tab.kind == .linear }
        let shown = await displayColours("V1", warpProbes)
        XCTAssertEqual(Array(shown[1].prefix(3)), [0, 0, 0], "warped live")
        let monitor = await monitorShows(rig, stageA, 800, 225, [[0.2, 0.3], [0.45, 0.2], [0.2, 0.8]])
        XCTAssertEqual(monitor?.1, monitorBefore?.1, "the monitor shows the stage unwarped")
        _ = await rig.store.setShowMode(false).value
        let saved = warp(editor, 0)
        let path = try XCTUnwrap(rig.store.document?.path)
        guard case .success = await rig.store.save() else { return XCTFail("save") }
        sc.close()
        guard case .success = await rig.testEngine.app.send({ .close(id: $0, doc: rig.doc, discardChanges: false) })
        else { return XCTFail("close") }
        let doc = try await engine.open(path: path)
        let again = Rig(engine: engine, workspace: doc)
        guard await again.connect() else { return XCTFail("connect") }
        _ = await again.client.send({ .request(id: $0, .stageTestCard(stage: ModelID(self.stageA), frame: 5)) })
        let reopened = WorkspaceSettingsWindowController(store: again.store)
        addTeardownBlock { @MainActor in reopened.close() }
        await reopened.present().value
        let editor2 = reopened.openStageEditor(ModelID(stageA))
        await editorSettled(reopened, editor2) { editor2.regionRows.count == 2 }
        editor2.tabControl.selectedSegment = 1
        editor2.tabChosen()
        await editorSettled(reopened, editor2) { editor2.warping.kind == .linear }
        XCTAssertEqual(warp(editor2, 0), saved)
        await assertEventually("the same picture on V1") { await self.displayColours("V1", self.warpProbes) == shown }
        // The narrow window: the canvas and both pop-ups stay inside.
        let window = try XCTUnwrap(editor2.window)
        window.setContentSize(StageEditorWindowController.minSize)
        window.contentView?.layoutSubtreeIfNeeded()
        editor2.layoutCanvas()
        let content = try XCTUnwrap(window.contentView).bounds
        for v in [editor2.warping.scroll, editor2.warping.kindPopup, editor2.warping.guidesPopup, editor2.scalePopup]
            as [NSView]
        {
            XCTAssertTrue(content.contains(frame(v, in: window)), "\(v.accessibilityIdentifier()) inside")
        }
        XCTAssertGreaterThan(editor2.warping.canvas.routeFrame.width, 100)
    }

    /// A damaged warp in a show file opens with the region unwarped (the engine's load repair).
    func testWarpingADamagedWarpInAFileOpensUnwarped() async throws {
        let rig = try await Rig.open("Demo", on: engine) { folder in
            let file = folder.appendingPathComponent("Demo.openlab")
            var root = try XCTUnwrap(
                JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
            var ws = try XCTUnwrap(root["workspace"] as? [String: Any])
            ws["routes"] = [["id": self.route1, "name": "Output 1", "width": 1920, "height": 1080, "warp": "spiral"]]
            ws["stages"] = [
                [
                    "id": self.stageA, "name": "Stage 1", "width": 1920, "height": 1080, "keep_black": false,
                    "layer": 1,
                    "regions": [
                        [
                            "id": self.regionA, "route": self.route1, "x": 0, "y": 0, "width": 1920, "height": 1080,
                            "warp": ["columns": 3, "rows": 1, "points": [[0, 0]]],
                        ] as [String: Any]
                    ],
                ] as [String: Any]
            ]
            root["workspace"] = ws
            try JSONSerialization.data(withJSONObject: root).write(to: file)
        }
        let stage = try XCTUnwrap(rig.store.model?.stages.first)
        let row = try XCTUnwrap(RegionRow.of(stage).first)
        XCTAssertNil(row.warp, "dropped on load")
        XCTAssertEqual(WarpKind(json: rig.store.model?.routes.first?.raw["warp"]), .perspective)
    }

    /// The app's warp math: identity, a corner pin's perspective middle where the diagonals
    /// cross, the linear middle the corners' mean, clamping, Bézier handles following their
    /// node, links, W A S D at the sides, and the JSON the engine takes (null when unwarped).
    func testRegionWarpRules() throws {
        let id = RegionWarp.identity()
        XCTAssertTrue(id.isIdentity)
        XCTAssertEqual(id.json, .null)
        XCTAssertEqual(RegionWarp(json: .null), id)
        XCTAssertNil(RegionWarp(json: .object(["columns": .int(3), "rows": .int(1), "points": .array([])])))
        XCTAssertEqual(id.map(.perspective, 0.3, 0.7).x, 0.3, accuracy: 1e-9)
        let q = quad(.init(x: 0, y: 0), .init(x: 0.6, y: 0.2), .init(x: 0, y: 1), .init(x: 1, y: 1))
        // The diagonals (0,0)-(1,1) and (0.6,0.2)-(0,1) cross at x = y = 3/7.
        let m = q.map(.perspective, 0.5, 0.5)
        XCTAssertEqual(m.x, 3.0 / 7, accuracy: 1e-4)
        XCTAssertEqual(m.y, 3.0 / 7, accuracy: 1e-4)
        let l = q.map(.linear, 0.5, 0.5)
        XCTAssertEqual(l.x, 0.4, accuracy: 1e-6)
        XCTAssertEqual(l.y, 0.55, accuracy: 1e-6)
        XCTAssertEqual(RegionWarp(json: q.json), q, "the engine's JSON round trip")
        // A finer Perspective mesh has no seam: two cells agree along the edge they share.
        var seamless = WarpGesture.move(
            RegionWarp.identity(columns: 2, rows: 2), .perspective, point: 3, to: CGPoint(x: 0.6, y: 0.1))
        seamless = WarpGesture.move(
            seamless, .perspective, point: seamless.index(3, 3), to: CGPoint(x: 0.4, y: 0.6))
        for t in [0.0, 0.3, 0.8, 1.0] {
            let left = seamless.cell(.perspective, 0, 0, 1, t)
            let right = seamless.cell(.perspective, 1, 0, 0, t)
            XCTAssertEqual(left.x, right.x, accuracy: 1e-9)
            XCTAssertEqual(left.y, right.y, accuracy: 1e-9)
        }
        let held = WarpGesture.move(id, .perspective, point: 3, to: CGPoint(x: 2, y: -1))
        XCTAssertEqual(held.points[3], CGPoint(x: 1, y: 0), "kept on the raster")
        let bez = WarpGesture.move(id, .bezier, point: 15, to: CGPoint(x: 0.9, y: 0.9))
        XCTAssertEqual(bez.points[14].x, 2.0 / 3 - 0.1, accuracy: 1e-6, "its handle came along")
        XCTAssertEqual(bez.points[0], id.points[0])
        XCTAssertNil(WarpGesture.neighbour(id, .perspective, of: 0, key: "w"))
        XCTAssertEqual(WarpGesture.neighbour(id, .perspective, of: 0, key: "d"), 3)
        XCTAssertEqual(WarpGesture.neighbour(id, .bezier, of: 0, key: "d"), 1)
        let linked = WarpGesture.linkIdentical([id, id], .perspective)
        XCTAssertEqual(linked.map(\.linked), [[0, 3, 12, 15], [0, 3, 12, 15]])
        let snapped = WarpGesture.snap(
            CGPoint(x: 0.252, y: 0.6), guides: (4, 4), within: CGSize(width: 0.01, height: 0.01))
        XCTAssertEqual(snapped, CGPoint(x: 0.25, y: 0.6))
        // A 32 x 32 Perspective node dragged well past its neighbours: every mesh line stays on
        // the raster (no line shoots off across the canvas).
        var folded = RegionWarp.identity(columns: 32, rows: 32)
        folded = WarpGesture.move(
            folded, .perspective, point: folded.index(48, 48), to: CGPoint(x: 0.56, y: 0.56))
        for p in folded.meshLines(.perspective).joined() {
            XCTAssertTrue((-1e-9...1 + 1e-9).contains(p.x) && (-1e-9...1 + 1e-9).contains(p.y), "\(p)")
        }
        // Points on a fine mesh are drawn smaller so neighbours never touch; full size with room.
        XCTAssertEqual(WarpCanvasView.pointSize(node: true, spacing: 100).radius, 4.5)
        for spacing in [3.0, 5.0, 8.0, 12.0] as [CGFloat] {
            let (radius, line) = WarpCanvasView.pointSize(node: true, spacing: spacing)
            XCTAssertLessThan(2 * radius + line, spacing, "\(spacing)")
        }
        // The commands match the protocol's fixtures.
        let mesh = Command.setRegionMeshSplits(
            stage: ModelID("00000000-0000-0000-0000-000000000080"), ModelID("00000000-0000-0000-0000-0000000000a0"),
            columns: 4, rows: 2)
        XCTAssertEqual(mesh.json, try Fixtures.json("client", "command_set_region_property_mesh_splits")["command"])
        let kind = Command.setRouteWarpKind(ModelID("00000000-0000-0000-0000-000000000090"), .bezier)
        XCTAssertEqual(kind.json, try Fixtures.json("client", "command_set_route_property_warp_kind")["command"])
        // A 32 x 32 Bézier mesh is drawn from a bounded number of places.
        let fine = try XCTUnwrap(RegionWarp(json: nil))
        var big = RegionWarp.identity(columns: 32, rows: 32)
        big = WarpGesture.move(big, .bezier, point: big.index(48, 48), to: CGPoint(x: 0.6, y: 0.6))
        XCTAssertEqual(big.points.count, 97 * 97)
        XCTAssertLessThan(big.meshLines(.bezier).reduce(0) { $0 + $1.count } + big.outline(.bezier).count, 15_000)
        XCTAssertTrue(fine.isIdentity)
    }

    // MARK: D. Edge blends and masks (#889 part 3)

    /// Stage 1 at 3400 x 1080: A (0 to 1920) on Output 1 shown on V1 and B (1480 to 3400) on
    /// Output 2 shown on V2, overlapping 440 px, both blended automatically; the stage showing its
    /// test card (red and blue left of 1700, green and yellow right); the editor open on A.
    private func openBlends() async throws -> (Rig, StageEditorWindowController, WorkspaceSettingsWindowController) {
        let (rig, sc) = try await openRouted(
            routes: [(route1, "Output 1", 1920, 1080), (route2, "Output 2", 1920, 1080)], width: 3400,
            regions: [(regionA, route1, 0, 1920), (regionB, route2, 1480, 1920)],
            displays: [(route1, "V1"), (route2, "V2")])
        _ = await rig.client.send({ .request(id: $0, .stageTestCard(stage: ModelID(self.stageA), frame: 5)) })
        let editor = sc.openStageEditor(ModelID(stageA))
        editor.presentsDialogs = false
        await editorSettled(sc, editor) { editor.regionRows.count == 2 }
        editor.window?.contentView?.layoutSubtreeIfNeeded()
        editor.layoutCanvas()
        return (rig, editor, sc)
    }

    /// The brightness (sum of red, green and blue) the output shows at stage pixel `x`, a third of
    /// the way down: A's on V1, B's on V2.
    private func shownAt(_ x: Double, on region: String) async -> Int {
        let (display, left) = region == regionA ? ("V1", 0.0) : ("V2", 1480.0)
        let c = await displayColours(display, [[(x - left) / 1920, 0.3]])
        return c.first.map { Int($0[0]) + Int($0[1]) + Int($0[2]) } ?? -1
    }

    private func blendFieldTexts(_ editor: StageEditorWindowController) -> [String] {
        editor.blendFields.map(\.stringValue)
    }

    private func modelBlend(_ editor: StageEditorWindowController, _ i: Int) -> EdgeBlend {
        editor.regions.indices.contains(i) ? editor.regions[i].blend : EdgeBlend()
    }

    /// Overlapping regions: with Auto ticked the boxes show the overlap on the side it reaches
    /// (440, read only), the canvas shades both bands, and each output fades towards its edge
    /// across the overlap while the other shows nearly all of the same stage pixels there.
    func testBlendsOverlappingRegions() async throws {
        let (_, editor, sc) = try await openBlends()
        XCTAssertEqual(editor.autoBlendCheck.state, .on)
        XCTAssertEqual(blendFieldTexts(editor), ["0", "0", "440", "0"])
        XCTAssertFalse(editor.blendFields.contains { $0.isEnabled }, "read only while Auto is ticked")
        XCTAssertEqual(editor.canvas.regions.map(\.blend), [[0, 0, 440, 0], [0, 440, 0, 0]])
        XCTAssertTrue(editor.canvas.hatchesOverlaps)
        let frames = editor.canvas.regionFrames
        XCTAssertEqual(editor.canvas.blendAreas, [frames[0].intersection(frames[1])], "the overlap is hatched")
        editor.selectRegion(index: 1)
        await editorSettled(sc, editor) { self.blendFieldTexts(editor) == ["0", "440", "0", "0"] }
        // Near A's right edge A shows almost nothing of the red there, B almost all of it.
        await assertEventually("A fades out towards its edge") {
            let a = await self.shownAt(1910, on: self.regionA)
            let b = await self.shownAt(1910, on: self.regionB)
            let full = await self.shownAt(1200, on: self.regionA)
            return a >= 0 && full > 200 && a < full / 3 && b > full * 2 / 3
        }
        // Outside the overlap both show the card as it is.
        let aFull = await shownAt(400, on: regionA)
        let bFull = await shownAt(3000, on: regionB)
        XCTAssertGreaterThan(aFull, 200)
        XCTAssertGreaterThan(bFull, 200)
    }

    /// Blend curve: the gamma box (0.8 by default) sets the curve: at a quarter of the way into the
    /// overlap a higher gamma darkens both regions' shares and a lower one lightens them; a
    /// non-number, zero or a value out of range is refused with the old value kept; one undo
    /// restores the old gamma.
    func testBlendsBlendCurve() async throws {
        let (rig, editor, sc) = try await openBlends()
        XCTAssertEqual(editor.gammaField.stringValue, "0.8")
        func shares() async -> (Int, Int) {
            (await shownAt(1590, on: regionA), await shownAt(1810, on: regionB))
        }
        func gamma() -> Double? { rig.store.model?.stages.first?.raw["blend_gamma"]?.doubleValue }
        type("1", into: editor.gammaField, editor)
        await editorSettled(sc, editor) { gamma() == 1 }
        var straight = (0, 0)
        await assertEventually("straight ramps drawn") {
            straight = await shares()
            return straight.0 > 0 && straight.1 > 0
        }
        type("3", into: editor.gammaField, editor)
        await editorSettled(sc, editor) { gamma() == 3 }
        await assertEventually("a higher gamma darkens the shares") {
            let s = await shares()
            return s.0 < straight.0 && s.1 < straight.1
        }
        await assertUndoNames("stage_blend_gamma", rig.store)
        for bad in ["x", "0", "5.5", "-1", "0.05"] {
            type(bad, into: editor.gammaField, editor)
            XCTAssertEqual(
                editor.messageLabel.stringValue,
                String(format: loc("stageEditor.gamma.bad"), "0.1", "5"), "\(bad) refused")
            XCTAssertEqual(editor.gammaField.stringValue, "3", "\(bad): the old value shows")
            XCTAssertEqual(gamma(), 3)
        }
        type("0.4", into: editor.gammaField, editor)
        await editorSettled(sc, editor) { gamma() == 0.4 }
        await assertEventually("a lower gamma lightens the shares") {
            let s = await shares()
            return s.0 > straight.0 && s.1 > straight.1
        }
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { gamma() == 3 && editor.gammaField.stringValue == "3" }
    }

    /// Manual blend widths: unticking Auto keeps the widths shown and makes them editable; a typed
    /// right of 200 is stored and drawn; wider than the region or negative is refused with the old
    /// value kept; re-ticking Auto drops the typed widths; undo restores each step.
    func testBlendsManualBlendWidths() async throws {
        let (rig, editor, sc) = try await openBlends()
        editor.autoBlendCheck.state = .off
        editor.autoBlendClicked()
        await editorSettled(sc, editor) { !self.modelBlend(editor, 0).auto }
        XCTAssertEqual(modelBlend(editor, 0), EdgeBlend(auto: false, right: 440))
        XCTAssertTrue(editor.blendFields.allSatisfy(\.isEnabled))
        await assertUndoNames("region_blend", rig.store)
        let before = await shownAt(1780, on: regionA)
        type("200", into: editor.blendFields[2], editor)
        await editorSettled(sc, editor) { self.modelBlend(editor, 0).right == 200 }
        XCTAssertEqual(editor.canvas.regions[0].blend, [0, 0, 200, 0])
        // A's typed band is hatched 200 wide; B (Auto) still blends across the whole overlap.
        let frames = editor.canvas.regionFrames
        let band = editor.canvas.blendBands(editor.canvas.regions[0], frames[0])
        XCTAssertEqual(band.map(\.width).map { ($0 * 3400 / editor.canvas.stageFrame.width).rounded() }, [200])
        XCTAssertEqual(editor.canvas.blendAreas, band + [frames[0].intersection(frames[1])])
        // 1780 is past the 200 px band's start at 1720 but further from A's edge: A shows more of it.
        await assertEventually("the fade is 200 px wide") { await self.shownAt(1780, on: self.regionA) > before }
        for bad in ["1921", "-1", "x"] {
            type(bad, into: editor.blendFields[2], editor)
            XCTAssertEqual(editor.messageLabel.stringValue, String(format: loc("stageEditor.blend.bad"), 1920), bad)
            XCTAssertEqual(editor.blendFields[2].stringValue, "200")
        }
        type("1080", into: editor.blendFields[0], editor)
        await editorSettled(sc, editor) { self.modelBlend(editor, 0).top == 1080 }
        // A typed band on an edge nothing overlaps is hatched too: the whole of A here.
        XCTAssertTrue(editor.canvas.blendAreas.contains(editor.canvas.regionFrames[0]))
        type("1081", into: editor.blendFields[0], editor)
        XCTAssertEqual(editor.messageLabel.stringValue, String(format: loc("stageEditor.blend.bad"), 1080))
        editor.autoBlendCheck.state = .on
        editor.autoBlendClicked()
        await editorSettled(sc, editor) { self.modelBlend(editor, 0) == EdgeBlend() }
        XCTAssertEqual(blendFieldTexts(editor), ["0", "0", "440", "0"])
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { self.modelBlend(editor, 0).top == 1080 }
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { self.modelBlend(editor, 0) == EdgeBlend(auto: false, right: 200) }
        _ = await rig.store.undo()
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { self.modelBlend(editor, 0) == EdgeBlend() }
    }

    /// More than two overlaps: a third region over both gets its own blends and changes theirs;
    /// a move recomputes the bands live; removing it puts them back. (An overlap that runs a
    /// region's whole height blends neither its top nor its bottom.)
    func testBlendsMoreThanTwoOverlaps() async throws {
        let (rig, editor, sc) = try await openBlends()
        let c = ModelID(UUID().uuidString.lowercased())
        _ = await rig.store.send(
            command: .addRegion(
                stage: ModelID(stageA), index: 2, id: c, route: ModelID(route1),
                bounds: RegionBounds(x: 1200, y: 600, width: 1000, height: 480)))
        await editorSettled(sc, editor) { editor.canvas.regions.count == 3 }
        XCTAssertEqual(
            editor.canvas.regions.map(\.blend), [[0, 0, 720, 480], [0, 720, 0, 480], [0, 720, 720, 0]],
            "C runs the stage's height under both: no top band")
        XCTAssertEqual(editor.blendsInForce(editor.regions), editor.canvas.regions.map(\.blend))
        _ = await rig.store.send(
            command: .setRegionBounds(
                stage: ModelID(stageA), c, RegionBounds(x: 1200, y: 800, width: 1000, height: 280)))
        await editorSettled(sc, editor) { editor.canvas.regions[0].blend == [0, 0, 720, 280] }
        XCTAssertEqual(editor.canvas.regions[2].blend, [0, 720, 720, 0])
        _ = await rig.store.send(command: .removeRegion(stage: ModelID(stageA), c))
        await editorSettled(sc, editor) { editor.canvas.regions.count == 2 }
        XCTAssertEqual(editor.canvas.regions.map(\.blend), [[0, 0, 440, 0], [0, 440, 0, 0]])
        // The output still fades A out at its edge.
        await assertEventually("A still blended") {
            let edge = await self.shownAt(1910, on: self.regionA)
            let full = await self.shownAt(1200, on: self.regionA)
            return edge < full / 4
        }
    }

    /// Grid and edge blends: the switch, turned off, does nothing while no grid shows; once a grid
    /// of the stage shows the output's edges are hard and the canvas bands and hatch are gone;
    /// hiding the grids brings the blends back. Neither is an undo step or saved.
    func testBlendsGridAndEdgeBlends() async throws {
        let (rig, editor, sc) = try await openBlends()
        let undo = rig.store.document?.undoName
        XCTAssertTrue(editor.edgeBlendsSwitch.isEnabled)
        XCTAssertEqual(editor.edgeBlendsSwitch.state, .on)
        editor.edgeBlendsSwitch.state = .off
        editor.edgeBlendsSwitched()
        await editorSettled(sc, editor) { rig.store.videoOutputs.stage(ModelID(self.stageA))?.gridBlendsOff == true }
        XCTAssertEqual(editor.canvas.regions[0].blend, [0, 0, 440, 0], "no grid shows: still blended")
        let blended = await shownAt(1910, on: regionA)
        editor.gridChecks[1].performClick(nil)
        await editorSettled(sc, editor) { editor.canvas.regions[1].grid }
        XCTAssertEqual(editor.canvas.regions.map(\.blend), [[0, 0, 0, 0], [0, 0, 0, 0]])
        XCTAssertFalse(editor.canvas.hatchesOverlaps)
        // A's own grid is hidden: its place near the edge shows the whole card again.
        await assertEventually("hard edges") { await self.shownAt(1910, on: self.regionA) > blended + 100 }
        editor.hideAllGridsButton.performClick(nil)
        await editorSettled(sc, editor) { !editor.canvas.regions[1].grid }
        XCTAssertEqual(editor.canvas.regions[0].blend, [0, 0, 440, 0])
        XCTAssertTrue(editor.canvas.hatchesOverlaps)
        await assertEventually("blended again") { await self.shownAt(1910, on: self.regionA) < blended + 30 }
        XCTAssertEqual(rig.store.document?.undoName, undo, "no undo step")
        XCTAssertNil(rig.store.model?.stages.first?.raw["grid_blends"], "not in the show")
        editor.edgeBlendsSwitch.state = .on
        editor.edgeBlendsSwitched()
        await editorSettled(sc, editor) { rig.store.videoOutputs.stage(ModelID(self.stageA))?.gridBlendsOff == false }
    }

    /// A PNG of `width` x `height` at `url`, grey `level(x)` (0 black to 255 white) by column.
    private func writeMask(_ url: URL, width: Int = 340, height: Int = 108, _ level: (Int) -> UInt8) throws {
        var px = [UInt8](repeating: 0, count: width * height)
        for y in 0..<height { for x in 0..<width { px[y * width + x] = level(x) } }
        let provider = try XCTUnwrap(CGDataProvider(data: Data(px) as CFData))
        let image = try XCTUnwrap(
            CGImage(
                width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 8, bytesPerRow: width,
                space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGBitmapInfo(rawValue: 0), provider: provider,
                decode: nil, shouldInterpolate: false, intent: .defaultIntent))
        let rep = NSBitmapImageRep(cgImage: image)
        try XCTUnwrap(rep.representation(using: .png, properties: [:])).write(to: url)
    }

    /// Load a mask: the row shows the file and a clear button; the output shows the picture where
    /// the mask is white and black where it is black (an image of another size, scaled to the
    /// stage); clear makes it whole again; one undo step each.
    func testBlendsLoadAMask() async throws {
        let (rig, editor, sc) = try await openBlends()
        XCTAssertEqual(editor.maskText.stringValue, loc("stageEditor.mask.hint"))
        XCTAssertTrue(editor.clearMaskButton.isHidden)
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: dir) }
        let url = dir.appendingPathComponent("left half.png")
        // White over the stage's left 1000 px (100 of 340 columns), black beyond.
        try writeMask(url) { $0 < 100 ? 255 : 0 }
        let whole = await shownAt(400, on: regionA)
        XCTAssertGreaterThan(whole, 200)
        editor.loadMask(url)
        await editorSettled(sc, editor) { editor.maskText.stringValue == "left half.png" }
        XCTAssertFalse(editor.clearMaskButton.isHidden)
        await assertUndoNames("stage_mask", rig.store)
        await assertEventually("masked: black beyond the white") {
            let a = await self.shownAt(1200, on: self.regionA)
            let b = await self.shownAt(3000, on: self.regionB)
            return a == 0 && b == 0
        }
        let inside = await shownAt(400, on: regionA)
        XCTAssertGreaterThan(inside, whole - 30, "the picture shows where the mask is white")
        // The stage's monitor shows the same masked picture.
        _ = await rig.store.setStageMonitor(ModelID(stageA), open: true)
        await assertEventually("the monitor is masked too") {
            guard
                let shown = await self.monitorShows(
                    rig, self.stageA, 680, 216, [[400.0 / 3400, 0.3], [1200.0 / 3400, 0.3]]),
                shown.1.count == 2
            else { return false }
            let sums = shown.1.map { Int($0[0]) + Int($0[1]) + Int($0[2]) }
            return sums[0] > 200 && sums[1] == 0
        }
        editor.clearMaskClicked()
        await editorSettled(sc, editor) { editor.clearMaskButton.isHidden }
        XCTAssertEqual(editor.maskText.stringValue, loc("stageEditor.mask.hint"))
        await assertEventually("whole again") { await self.shownAt(1200, on: self.regionA) > 200 }
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { editor.maskText.stringValue == "left half.png" }
        await assertEventually("masked after the undo") { await self.shownAt(1200, on: self.regionA) == 0 }
        // A colour image is read as grey: pure red over the left shows part of the picture there.
        let colour = dir.appendingPathComponent("red.png")
        try writeColourMask(colour) { $0 < 100 ? (255, 0, 0) : (0, 0, 0) }
        editor.loadMask(colour)
        await editorSettled(sc, editor) { editor.maskText.stringValue == "red.png" }
        await assertEventually("red reads as a grey between black and white") {
            let partial = await self.shownAt(400, on: self.regionA)
            let outside = await self.shownAt(1200, on: self.regionA)
            return partial > 20 && partial < whole - 40 && outside == 0
        }
        // A stage below on the same display shows through where the mask is black: its own card
        // there is green (the right half of a 1920-wide stage), where stage 1's is red.
        let below = ModelID(UUID().uuidString.lowercased())
        _ = await rig.store.send(
            command: .addStage(
                id: below, name: "Below", width: 1920, height: 1080, index: 1, route: ModelID(route1),
                region: ModelID(UUID().uuidString.lowercased())))
        _ = await rig.store.send(command: .setStage(below, .object(["type": .string("layer"), "value": .int(0)])))
        _ = await rig.client.send({ .request(id: $0, .stageTestCard(stage: below, frame: 9)) })
        await assertEventually("the stage below shows where the mask is black") {
            let c = await self.displayColours("V1", [[1200.0 / 1920, 0.3]])
            guard let px = c.first else { return false }
            return px[1] > 200 && px[0] < 40
        }
    }

    /// A PNG of `width` x `height` at `url`, colour `rgb(x)` by column.
    private func writeColourMask(
        _ url: URL, width: Int = 340, height: Int = 108, _ rgb: (Int) -> (UInt8, UInt8, UInt8)
    ) throws {
        let rep = try XCTUnwrap(
            NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: width, pixelsHigh: height, bitsPerSample: 8, samplesPerPixel: 3,
                hasAlpha: false, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: width * 3, bitsPerPixel: 24))
        let data = try XCTUnwrap(rep.bitmapData)
        for y in 0..<height {
            for x in 0..<width {
                let (r, g, b) = rgb(x)
                let p = (y * width + x) * 3
                (data[p], data[p + 1], data[p + 2]) = (r, g, b)
            }
        }
        try XCTUnwrap(rep.representation(using: .png, properties: [:])).write(to: url)
    }

    /// Mask files that change or fail: a changed file is drawn without any action; a deleted one
    /// keeps the last mask and the row says why; so does a file that is not an image; save and
    /// reopen brings the mask back.
    func testBlendsMaskFilesThatChangeOrFail() async throws {
        let (rig, editor, sc) = try await openBlends()
        let folder = try XCTUnwrap(
            rig.store.document?.path.map { URL(fileURLWithPath: $0).deletingLastPathComponent() })
        let url = folder.appendingPathComponent("mask.png")
        try writeMask(url) { $0 < 100 ? 255 : 0 }
        editor.loadMask(url)
        await editorSettled(sc, editor) { editor.maskText.stringValue == "mask.png" }
        XCTAssertEqual(rig.store.model?.stages.first?.raw["mask"]?.stringValue, "mask.png", "stored beside the show")
        await assertEventually("masked") { await self.shownAt(1200, on: self.regionA) == 0 }
        // The file changed elsewhere: all white.
        try writeMask(url) { _ in 255 }
        await assertEventually("redrawn with the new mask") { await self.shownAt(1200, on: self.regionA) > 200 }
        // Back to the left half, then gone: the last mask read stays and the row says why.
        try writeMask(url) { $0 < 100 ? 255 : 0 }
        await assertEventually("masked again") { await self.shownAt(1200, on: self.regionA) == 0 }
        try FileManager.default.removeItem(at: url)
        await editorSettled(sc, editor) {
            editor.maskText.textColor == .systemRed && editor.maskText.stringValue.hasPrefix("mask.png: ")
        }
        let kept = await shownAt(1200, on: regionA)
        XCTAssertEqual(kept, 0, "the last mask stays")
        // The Warnings list names the stage and offers Relink; Find Missing Files finds the file
        // moved into another folder and points the mask at it, one undo step.
        let warning = try XCTUnwrap(WarningRows.make(store: rig.store).first { $0.id == "mask:\(stageA)" })
        XCTAssertEqual(warning.title, String(format: loc("warnings.mask"), "Stage 1"))
        XCTAssertTrue(warning.canRelink)
        XCTAssertEqual(MissingFilesWindowController.missingMasks(in: rig.store).map(\.id), [ModelID(stageA)])
        let moved = folder.appendingPathComponent("moved-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: moved, withIntermediateDirectories: true)
        try writeMask(moved.appendingPathComponent("mask.png")) { _ in 255 }
        let tool = MissingFilesWindowController(store: rig.store, title: "Demo")
        tool.presentSheet = { _ in }
        addTeardownBlock { @MainActor in tool.close() }
        await tool.search(moved)
        XCTAssertEqual(tool.rows.map(\.title), [String(format: loc("missingFiles.mask"), "Stage 1")])
        XCTAssertEqual(tool.rows.first?.stage, true)
        XCTAssertEqual(tool.rows.first?.ticked, true)
        await tool.relink()
        let relinkedTo = rig.store.model?.stages.first?.raw["mask"]?.stringValue
        XCTAssertEqual(relinkedTo?.hasSuffix("/mask.png"), true)
        XCTAssertNotEqual(relinkedTo, "mask.png")
        await assertEventually("drawn with the relinked mask") { await self.shownAt(1200, on: self.regionA) > 200 }
        await editorSettled(sc, editor, "the warning goes") {
            !WarningRows.make(store: rig.store).contains { $0.id == "mask:\(self.stageA)" }
                && editor.maskText.textColor != .systemRed
        }
        _ = await rig.store.undo()
        await editorSettled(sc, editor) { rig.store.model?.stages.first?.raw["mask"]?.stringValue == "mask.png" }
        await editorSettled(sc, editor, "missing again: the warning is back") {
            WarningRows.make(store: rig.store).contains { $0.id == "mask:\(self.stageA)" }
        }
        // The file comes back: drawn again and the warning clears.
        try writeMask(url) { $0 < 100 ? 255 : 0 }
        await assertEventually("masked again from the file") { await self.shownAt(1200, on: self.regionA) == 0 }
        await editorSettled(sc, editor, "recovered: no warning") {
            !WarningRows.make(store: rig.store).contains { $0.id == "mask:\(self.stageA)" }
        }
        // Not an image: refused by the stage host, the last mask kept, the row says why.
        try Data("not a picture".utf8).write(to: url)
        await editorSettled(sc, editor) {
            rig.store.videoOutputs.stage(ModelID(self.stageA))?.maskProblem?.isEmpty == false
                && editor.maskText.textColor == .systemRed
        }
        let stillMasked = await shownAt(1200, on: regionA)
        XCTAssertEqual(stillMasked, 0, "the last mask stays")
        // The file is there, so the row offers no Find Missing Files, and that tool lists no mask.
        let unreadable = try XCTUnwrap(WarningRows.make(store: rig.store).first { $0.id == "mask:\(stageA)" })
        XCTAssertFalse(unreadable.canRelink)
        XCTAssertTrue(MissingFilesWindowController.missingMasks(in: rig.store).isEmpty)
        // A good file again, then save and reopen: the mask is back.
        try writeMask(url) { $0 < 100 ? 255 : 0 }
        await editorSettled(sc, editor) { rig.store.videoOutputs.stage(ModelID(self.stageA))?.maskProblem == nil }
        let path = try XCTUnwrap(rig.store.document?.path)
        guard case .success = await rig.store.save() else { return XCTFail("save") }
        sc.close()
        guard case .success = await rig.testEngine.app.send({ .close(id: $0, doc: rig.doc, discardChanges: false) })
        else { return XCTFail("close") }
        let doc = try await engine.open(path: path)
        let again = Rig(engine: engine, workspace: doc)
        guard await again.connect() else { return XCTFail("connect") }
        _ = await again.client.send({ .request(id: $0, .stageTestCard(stage: ModelID(self.stageA), frame: 5)) })
        XCTAssertEqual(again.store.model?.stages.first?.raw["mask"]?.stringValue, "mask.png")
        await assertEventually("masked after reopening") { await self.shownAt(1200, on: self.regionA) == 0 }
    }

    /// The app's copy of the engine's auto widths and its limits.
    func testEdgeBlendRules() {
        func row(_ x: Int, _ w: Int, route: Bool = true, blend: EdgeBlend = EdgeBlend()) -> RegionRow {
            RegionRow(
                id: ModelID(UUID().uuidString), route: route ? ModelID("r") : nil,
                bounds: RegionBounds(x: x, y: 0, width: w, height: 1080), blend: blend)
        }
        let two = [row(0, 1920), row(1480, 1920)]
        XCTAssertEqual(EdgeBlend.inForce(two) { $0.route != nil }, [[0, 0, 440, 0], [0, 440, 0, 0]])
        XCTAssertEqual(
            EdgeBlend.inForce([row(0, 1920), row(1480, 1920, route: false)]) { $0.route != nil }[0], [0, 0, 0, 0])
        XCTAssertEqual(
            EdgeBlend.inForce([row(0, 1920), row(100, 200)]) { _ in true }, [[0, 0, 0, 0], [0, 0, 0, 0]], "inside")
        let typed = row(0, 100, blend: EdgeBlend(auto: false, top: 5000, right: 50))
        XCTAssertEqual(EdgeBlend.inForce([typed]) { _ in true }, [[1080, 0, 50, 0]], "cut to the region")
        XCTAssertNil(EdgeBlend().json)
        XCTAssertEqual(EdgeBlend(EdgeBlend(auto: false, left: 3).json), EdgeBlend(auto: false, left: 3))
        XCTAssertEqual(EdgeBlend(.null), EdgeBlend())
        XCTAssertEqual(BlendGamma.typed("0,5"), 0.5)
        XCTAssertNil(BlendGamma.typed("nan"))
        XCTAssertNil(BlendGamma.typed("5.01"))
        XCTAssertEqual(BlendGamma.text(0.8), "0.8")
        XCTAssertEqual(BlendGamma.text(2), "2")
        let entry = try? JSONDecoder().decode(
            StageEntry.self, from: Data(#"{"stage":"s","grid_blends_off":true,"mask_problem":"gone"}"#.utf8))
        XCTAssertEqual(entry?.gridBlendsOff, true)
        XCTAssertEqual(entry?.maskProblem, "gone")
    }
}
